use crate::{config::Config, core::handle::Handle};
use anyhow::{Context as _, Result, ensure};
use futures::{StreamExt as _, stream};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_yaml_ng::Value;
use std::sync::LazyLock;
use std::time::Duration;
use tauri_plugin_mihomo::{
    Mihomo,
    models::{Proxies, Proxy, ProxyDelay, ProxyType},
};

// Keep the strict connection probe separate from subscription health checks.
const YOUTUBE_CONNECTION_TEST: &str = "https://www.youtube.com/generate_204?cvr_connection_check=1";
static CONNECTION_SELECTION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const REGIONS: [(&str, &str); 11] = [
    ("HK", r"香港|🇭🇰|\b(?:HK|HKG|Hong[ -]?Kong)\b"),
    ("TW", r"台湾|台灣|臺灣|🇹🇼|\b(?:TW|TWN|Taiwan|Taipei)\b"),
    ("JP", r"日本|东京|東京|大阪|🇯🇵|\b(?:JP|JPN|Japan|Tokyo|Osaka)\b"),
    ("SG", r"新加坡|狮城|獅城|🇸🇬|\b(?:SG|SGP|Singapore)\b"),
    ("US", r"美国|美國|🇺🇸|\b(?:US|USA|United[ -]States)\b"),
    ("KR", r"韩国|韓國|首尔|首爾|🇰🇷|\b(?:KR|KOR|Korea|Seoul)\b"),
    (
        "GB",
        r"英国|英國|伦敦|倫敦|🇬🇧|\b(?:GB|GBR|UK|United[ -]Kingdom|London)\b",
    ),
    ("DE", r"德国|德國|🇩🇪|\b(?:DE|DEU|Germany|Frankfurt)\b"),
    ("FR", r"法国|法國|🇫🇷|\b(?:FR|FRA|France|Paris)\b"),
    ("NL", r"荷兰|荷蘭|🇳🇱|\b(?:NL|NLD|Netherlands|Amsterdam)\b"),
    ("TH", r"泰国|泰國|曼谷|🇹🇭|\b(?:TH|THA|Thailand|Bangkok)\b"),
];

static REGION_PATTERNS: LazyLock<regex::RegexSet> = LazyLock::new(|| {
    regex::RegexSetBuilder::new(REGIONS.iter().map(|(_, pattern)| *pattern))
        .case_insensitive(true)
        .build()
        .unwrap_or_else(|error| {
            clash_verge_logging::logging!(
                error,
                clash_verge_logging::Type::Core,
                "Could not compile region patterns: {error}"
            );
            regex::RegexSet::empty()
        })
});

fn rank(name: &str, preferences: &[String]) -> usize {
    let matches = REGION_PATTERNS.matches(name);
    preferences
        .iter()
        .position(|code| {
            REGIONS
                .iter()
                .enumerate()
                .any(|(index, (region, _))| code == region && matches.matched(index))
        })
        .unwrap_or(preferences.len())
}

fn default_group<'a>(config: &'a serde_yaml_ng::Mapping, live_mode: Option<&str>) -> Option<&'a str> {
    match live_mode.or_else(|| config.get("mode").and_then(Value::as_str)) {
        Some("global") => Some("GLOBAL"),
        None | Some("rule") => config
            .get("rules")?
            .as_sequence()?
            .iter()
            .filter_map(Value::as_str)
            .find_map(|rule| {
                let (kind, target) = rule.split_once(',')?;
                kind.trim().eq_ignore_ascii_case("MATCH").then(|| target.trim())
            }),
        _ => None,
    }
}

fn active_node_name<'a>(proxies: &'a Proxies, mut name: &'a str) -> Option<&'a str> {
    // The path is bounded even if a provider is still reloading or reports a cycle.
    for _ in 0..proxies.proxies.len() {
        let proxy = proxies.proxies.get(name)?;
        match proxy.proxy_type {
            ProxyType::Direct
            | ProxyType::Reject
            | ProxyType::RejectDrop
            | ProxyType::Compatible
            | ProxyType::Pass
            | ProxyType::PassRule
            | ProxyType::Dns => return None,
            _ => {}
        }
        match proxy.now.as_deref() {
            Some(next) if proxy.all.is_some() => name = next,
            None if proxy.all.is_some() => return None,
            _ => return Some(name),
        }
    }
    None
}

fn collect_candidates<'a>(
    proxies: &'a Proxies,
    root: &'a str,
    selected: &[crate::config::PrfSelected],
) -> std::collections::BTreeMap<&'a str, Vec<(&'a str, &'a str)>> {
    use std::collections::{BTreeMap, HashSet};
    let mut candidates = BTreeMap::new();
    let mut visited = HashSet::new();
    let mut pending = vec![(root, Vec::new())];
    while let Some((name, path)) = pending.pop() {
        if !visited.insert(name) {
            continue;
        }
        let Some(proxy) = proxies.proxies.get(name) else {
            continue;
        };
        let Some(members) = proxy.all.as_deref() else {
            if active_node_name(proxies, name).is_some() {
                candidates.entry(name).or_insert(path);
            }
            continue;
        };
        if !matches!(
            proxy.proxy_type,
            ProxyType::Selector | ProxyType::URLTest | ProxyType::Fallback
        ) {
            continue;
        }
        let manual = selected.iter().find_map(|entry| {
            if entry.name.as_deref() != Some(name) {
                return None;
            }
            let node = entry.now.as_deref()?;
            members.iter().find(|member| member.as_str() == node)
        });
        for member in members.iter().rev() {
            if manual.is_some_and(|manual| manual != member) {
                continue;
            }
            let mut next_path = path.clone();
            if manual.is_none() {
                next_path.push((name, member.as_str()));
            }
            pending.push((member.as_str(), next_path));
        }
    }
    candidates
}

fn automatic_group<'a>(proxies: &'a Proxies, root: &'a str) -> &'a str {
    proxies
        .proxies
        .get(root)
        .filter(|group| group.proxy_type == ProxyType::Selector)
        .and_then(|group| group.now.as_deref())
        .filter(|name| {
            proxies
                .proxies
                .get(*name)
                .is_some_and(|group| matches!(group.proxy_type, ProxyType::URLTest | ProxyType::Fallback))
        })
        .unwrap_or(root)
}

pub(crate) fn preferences_enabled(verge: &crate::config::IVerge) -> bool {
    verge
        .preferred_regions
        .as_ref()
        .is_some_and(|regions| !regions.is_empty())
}

pub(crate) fn region_code(name: &str) -> Option<&'static str> {
    REGION_PATTERNS
        .matches(name)
        .into_iter()
        .next()
        .map(|index| REGIONS[index].0)
}

pub(crate) async fn current_default_node() -> Option<String> {
    let runtime = Config::runtime().await.latest_arc();
    let config = runtime.config.as_ref()?;
    let mihomo = Handle::mihomo();
    let (base, proxies) = tokio::try_join!(mihomo.get_base_config(), mihomo.get_proxies()).ok()?;
    let group = default_group(config, Some(&base.mode.to_string()))?;
    active_node_name(&proxies, group).map(str::to_owned)
}

pub(crate) async fn select_before_connect(require_active_proxy: bool) -> Result<()> {
    validate_connection(super::CoreManager::global(), require_active_proxy).await
}

pub(super) async fn select_on_startup(manager: &super::CoreManager) -> Result<()> {
    validate_connection(manager, true).await?;
    clash_verge_logging::logging!(
        info,
        clash_verge_logging::Type::Core,
        "Startup proxy selection verified"
    );
    Ok(())
}

async fn validate_connection(manager: &super::CoreManager, require_active_proxy: bool) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _selection = CONNECTION_SELECTION.lock().await;
        select_for_connection(require_active_proxy, manager).await
    })
    .await
    .context("YouTube connection validation timed out")?
}

fn verified_youtube_delay(proxy: &Proxy, delay: u32) -> Option<u32> {
    let latest = proxy
        .extra
        .get(YOUTUBE_CONNECTION_TEST)
        .filter(|test| test.alive)?
        .history
        .last()?;
    (delay > 0 && u32::from(latest.delay) == delay).then_some(delay)
}

async fn youtube_delay(mihomo: &Mihomo, name: &str) -> Result<u32> {
    let name_encoded = utf8_percent_encode(name, NON_ALPHANUMERIC);
    let path = format!("/proxies/{name_encoded}/delay");
    let response = mihomo
        .load_ctx()
        .build_request(reqwest::Method::GET, &path)?
        .query(&[
            ("url", YOUTUBE_CONNECTION_TEST),
            ("timeout", "3000"),
            ("expected", "204"),
        ])
        .timeout(Duration::from_secs(4))
        .send()
        .await?
        .error_for_status()?
        .json::<ProxyDelay>()
        .await?;
    // Mihomo can return a positive delay even if the HTTP status did not match.
    let proxy = mihomo.get_proxy_by_name(name).await?;
    verified_youtube_delay(&proxy, response.delay).context("The route did not return HTTP 204 from YouTube")
}

async fn wait_for_selection_api<T: Send, Fut>(mut probe: impl FnMut() -> Fut + Send) -> Result<T>
where
    Fut: std::future::Future<Output = Result<T>> + Send,
{
    use crate::utils::retry::{RetryError, RetryPolicy, retry};
    use std::num::NonZeroUsize;

    let attempts = NonZeroUsize::new(15).unwrap_or(NonZeroUsize::MIN);
    tokio::time::timeout(
        Duration::from_secs(3),
        retry(RetryPolicy::fixed(attempts, Duration::from_millis(200)), |_| {
            let probe = probe();
            async move {
                tokio::time::timeout(Duration::from_millis(400), probe)
                    .await
                    .context("Mihomo selection API probe timed out")
                    .and_then(std::convert::identity)
                    .map_err(RetryError::Retry)
            }
        }),
    )
    .await
    .context("Mihomo selection API did not become ready within 3 seconds")?
    .context("Mihomo selection API probe failed")
}

async fn select_for_connection(require_active_proxy: bool, manager: &super::CoreManager) -> Result<()> {
    let verge = Config::verge().await.latest_arc();
    let preferences = verge.preferred_regions.as_deref().unwrap_or_default();
    if require_active_proxy && !crate::core::notify::desktop::proxy_enabled(&verge) {
        return Ok(());
    }

    let generation = manager
        .current_core_readiness_generation()
        .context("No ready core for proxy selection")?;
    let runtime = Config::runtime().await.latest_arc();
    let config = runtime
        .config
        .as_ref()
        .context("No runtime configuration for proxy selection")?;

    let mihomo = Handle::mihomo();
    let (base, proxies) = wait_for_selection_api(|| async {
        let base = mihomo
            .get_base_config()
            .await
            .context("Could not read Mihomo /configs")?;
        let proxies = mihomo.get_proxies().await.context("Could not read Mihomo /proxies")?;
        Ok((base, proxies))
    })
    .await?;
    let root = default_group(config, Some(&base.mode.to_string())).unwrap_or("DIRECT");
    ensure!(proxies.proxies.contains_key(root), "Default proxy route is unavailable");
    let group_name = automatic_group(&proxies, root);
    if !proxies.proxies.get(group_name).is_some_and(|group| {
        matches!(
            group.proxy_type,
            ProxyType::Selector | ProxyType::URLTest | ProxyType::Fallback
        )
    }) {
        youtube_delay(mihomo, root).await?;
        ensure!(
            manager.current_core_readiness_generation() == Some(generation)
                && std::sync::Arc::ptr_eq(&runtime, &Config::runtime().await.latest_arc()),
            "The core or its configuration changed during YouTube validation"
        );
        return Ok(());
    }
    let profiles = Config::profiles().await.latest_arc();
    let current = profiles.current.clone();
    let selected = profiles
        .current
        .as_ref()
        .and_then(|uid| profiles.get_item(uid).ok())
        .and_then(|item| item.selected.as_deref())
        .unwrap_or_default();
    let manual = if preferences.is_empty() { selected } else { &[] };
    let candidates = collect_candidates(&proxies, group_name, manual);
    let scores: Vec<_> = candidates
        .keys()
        .map(|name| ((*name).to_owned(), rank(name, preferences)))
        .collect();
    let best = stream::iter(scores)
        .map(|(member, region)| async move {
            let delay = youtube_delay(mihomo, &member).await.ok()?;
            Some((region, delay, member))
        })
        .buffer_unordered(32)
        .filter_map(std::future::ready)
        .fold(None, |best, candidate| async move {
            Some(match best {
                Some(best) => candidate.min(best),
                None => candidate,
            })
        })
        .await
        .context("No candidate returned HTTP 204 from YouTube")?;
    let (_, _, member) = best;
    {
        let verge = Config::verge().await.data_arc();
        let latest = Config::profiles().await.data_arc();
        ensure!(
            latest.current == current
                && verge.preferred_regions.as_deref().unwrap_or_default() == preferences
                && (!require_active_proxy || crate::core::notify::desktop::proxy_enabled(&verge))
                && (!preferences.is_empty()
                    || latest
                        .current
                        .as_ref()
                        .and_then(|uid| latest.get_item(uid).ok())
                        .and_then(|item| item.selected.as_deref())
                        .unwrap_or_default()
                        == selected),
            "The profile or region preferences changed during proxy selection"
        );
    }
    ensure!(
        manager.current_core_readiness_generation() == Some(generation)
            && std::sync::Arc::ptr_eq(&runtime, &Config::runtime().await.latest_arc()),
        "The core or its configuration changed during proxy selection"
    );
    let path = candidates
        .get(member.as_str())
        .context("The selected proxy path is unavailable")?;
    for (group, node) in path.iter().rev() {
        mihomo.select_node_for_group(group, node).await?;
    }
    let live =
        wait_for_selection_api(|| async { mihomo.get_proxies().await.context("Could not read Mihomo /proxies") })
            .await
            .context("Could not verify the selected YouTube route")?;
    ensure!(
        manager.current_core_readiness_generation() == Some(generation)
            && std::sync::Arc::ptr_eq(&runtime, &Config::runtime().await.latest_arc())
            && active_node_name(&live, root) == Some(member.as_str()),
        "The proxy route that passed the YouTube test was not applied"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{default_group, rank};

    #[test]
    fn positive_delay_alone_does_not_confirm_youtube_reachability() -> anyhow::Result<()> {
        let proxy = serde_json::from_value(serde_json::json!({
            "type": "Http",
            "extra": {
                (super::YOUTUBE_CONNECTION_TEST): {
                    "alive": false,
                    "history": [{"delay": 45}, {"delay": 0}]
                }
            }
        }))?;
        assert_eq!(super::verified_youtube_delay(&proxy, 45), None);
        let proxy = serde_json::from_value(serde_json::json!({
            "type": "Http",
            "extra": {
                (super::YOUTUBE_CONNECTION_TEST): {
                    "alive": true,
                    "history": [{"delay": 0}, {"delay": 45}]
                }
            }
        }))?;
        assert_eq!(super::verified_youtube_delay(&proxy, 45), Some(45));
        assert_eq!(super::verified_youtube_delay(&proxy, 12), None);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn startup_selection_retries_until_the_configuration_endpoint_is_ready() -> anyhow::Result<()> {
        let mut attempts = 0;
        let snapshot = super::wait_for_selection_api(|| {
            attempts += 1;
            std::future::ready(if attempts < 3 {
                Err(anyhow::anyhow!("configuration endpoint is not ready"))
            } else {
                Ok("loaded snapshot")
            })
        })
        .await?;
        assert_eq!(snapshot, "loaded snapshot");
        assert_eq!(attempts, 3);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn startup_selection_stops_waiting_when_the_endpoint_never_responds() {
        let started = tokio::time::Instant::now();
        let result = super::wait_for_selection_api(std::future::pending::<anyhow::Result<()>>).await;
        assert!(result.is_err());
        assert_eq!(started.elapsed(), std::time::Duration::from_secs(3));
    }

    #[test]
    fn preference_rank_uses_selection_order_and_leaves_other_regions_last() {
        let order = ["JP".into(), "US".into()];
        assert_eq!(rank("🇯🇵 Osaka 02", &order), 0);
        assert_eq!(rank("🇺🇸 美国 03", &order), 1);
        assert_eq!(rank("Singapore 01", &order), 2);
        assert_eq!(rank("Bonus 01", &order), 2);
        assert_eq!(rank("🇯🇵 Osaka 02", &[]), 0);
        assert_eq!(rank("🇭🇰 Hong Kong 01", &[]), 0);
    }

    #[test]
    fn nested_groups_expand_candidates_and_keep_manual_routes() -> anyhow::Result<()> {
        let proxies = serde_json::from_value(serde_json::json!({
            "proxies": {
                "Default": { "type": "Selector", "all": ["Nested", "US"] },
                "Nested": { "type": "URLTest", "all": ["Default", "Japan", "France"] },
                "Japan": { "type": "Http" },
                "France": { "type": "Http" },
                "US": { "type": "Http" }
            }
        }))?;
        let nodes = super::collect_candidates(&proxies, "Default", &[]);
        assert_eq!(
            nodes.get("Japan"),
            Some(&vec![("Default", "Nested"), ("Nested", "Japan")])
        );
        let selected = [crate::config::PrfSelected {
            name: Some("Nested".into()),
            now: Some("France".into()),
        }];
        let nodes = super::collect_candidates(&proxies, "Default", &selected);
        assert!(!nodes.contains_key("Japan"));
        assert_eq!(nodes.get("France"), Some(&vec![("Default", "Nested")]));
        Ok(())
    }

    #[test]
    fn selection_stays_inside_the_current_automatic_group() -> anyhow::Result<()> {
        let proxies = serde_json::from_value(serde_json::json!({
            "proxies": {
                "Default": { "type": "Selector", "now": "Automatic", "all": ["Automatic", "Japan"] },
                "Automatic": { "type": "URLTest", "all": ["US", "HK"] },
                "Japan": { "type": "Http" },
                "US": { "type": "Http" },
                "HK": { "type": "Http" }
            }
        }))?;
        let group = super::automatic_group(&proxies, "Default");
        assert_eq!(group, "Automatic");
        let nodes = super::collect_candidates(&proxies, group, &[]);
        assert!(!nodes.contains_key("Japan"));
        assert_eq!(nodes.get("US"), Some(&vec![("Automatic", "US")]));
        Ok(())
    }

    #[test]
    fn rule_mode_uses_only_the_default_group() -> anyhow::Result<()> {
        let yaml = "mode: rule\nrules:\n  - DOMAIN,example.com,DIRECT\n  - MATCH,Default\n";
        let config = serde_yaml_ng::from_str(yaml)?;
        assert_eq!(default_group(&config, None), Some("Default"));
        assert_eq!(default_group(&config, Some("global")), Some("GLOBAL"));
        assert_eq!(default_group(&config, Some("direct")), None);
        assert_eq!(default_group(&serde_yaml_ng::from_str("mode: direct")?, None), None);
        Ok(())
    }
}
