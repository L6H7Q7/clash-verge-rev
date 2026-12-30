mod ranked_attempts;
use ranked_attempts::{AttemptResult, RankedAttempts};

use crate::{config::Config, core::handle::Handle};
use anyhow::{Context as _, Result, ensure};
use futures::{StreamExt as _, stream};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_yaml_ng::Value;
use std::sync::LazyLock;
use std::time::Duration;
use tauri_plugin_mihomo::{
    Mihomo,
    models::{BaseConfig, Proxies, Proxy, ProxyDelay, ProxyType},
};
use tokio::time::{Instant, timeout_at};

// Keep the strict connection probe separate from subscription health checks.
const CHATGPT_CONNECTION_TEST: &str = "https://api.openai.com/compliance/cookie_requirements";
const SELECTION_DELAY_TIMEOUT: Duration = Duration::from_secs(3);
const DIAGNOSTIC_DELAY_TIMEOUT: Duration = Duration::from_secs(8);
const RECHECK_TIMEOUT: Duration = Duration::from_secs(30);
struct RankedSelection {
    generation: u64,
    profile: Option<String>,
    region: String,
    group: String,
    nodes: Vec<String>,
}

static CONNECTION_SELECTION: tokio::sync::Mutex<Option<RankedSelection>> = tokio::sync::Mutex::const_new(None);

/// Node the user picked for the next manual connection; consumed by `select_for_connection`.
static MANUAL_CONNECTION_NODE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub(crate) fn set_manual_connection_node(node: Option<String>) {
    if let Ok(mut slot) = MANUAL_CONNECTION_NODE.lock() {
        *slot = node;
    }
}

fn take_manual_connection_node() -> Option<String> {
    MANUAL_CONNECTION_NODE.lock().ok().and_then(|mut slot| slot.take())
}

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

fn matches_preference(name: &str, preferred: Option<&str>) -> bool {
    preferred.is_none_or(|region| region_code(name) == Some(region))
}

pub(crate) async fn current_default_node() -> Option<String> {
    let runtime = Config::runtime().await.latest_arc();
    let config = runtime.config.as_ref()?;
    let mihomo = Handle::mihomo();
    let (base, proxies) = tokio::try_join!(mihomo.get_base_config(), mihomo.get_proxies()).ok()?;
    let group = default_group(config, Some(&base.mode.to_string()))?;
    active_node_name(&proxies, group).map(str::to_owned)
}

/// Leaves the manual connection picker can offer before a connection starts.
pub(crate) async fn connection_candidates() -> Result<Vec<String>> {
    let runtime = Config::runtime().await.latest_arc();
    let config = runtime
        .config
        .as_ref()
        .context("No runtime configuration for node candidates")?;
    let mihomo = Handle::mihomo();
    let (base, proxies) = read_ready_route(mihomo).await?;
    let root = default_group(config, Some(&base.mode.to_string())).unwrap_or("DIRECT");
    if !proxies.proxies.contains_key(root) {
        return Ok(Vec::new());
    }
    let group = automatic_group(&proxies, root);
    if !proxies.proxies.contains_key(group) {
        return Ok(Vec::new());
    }
    let candidates = collect_candidates(&proxies, group, &[]);
    Ok(candidates.keys().map(|name| (*name).to_owned()).collect())
}

const PREFERRED_ROUTE: &str = "🌏 Clash Verge preferred region";

fn preferred_route(config: &serde_yaml_ng::Mapping) -> Option<&str> {
    config
        .get("proxy-groups")?
        .as_sequence()?
        .first()?
        .get("name")?
        .as_str()
        .filter(|name| name.starts_with(PREFERRED_ROUTE))
}

/// Targets that carry no proxy traffic and keep their meaning in every mode.
const NON_PROXY_TARGETS: [&str; 7] = [
    "DIRECT",
    "REJECT",
    "REJECT-DROP",
    "PASS",
    "PASS-RULE",
    "COMPATIBLE",
    "DNS",
];
/// A MATCH that deliberately blocks or passes is not redirected to the preferred route.
const PRESERVED_MATCH_TARGETS: [&str; 4] = ["REJECT", "REJECT-DROP", "PASS", "PASS-RULE"];

enum Retarget {
    Changed(String),
    Unchanged,
    Unsupported,
}

fn has_any_target(target: &str, targets: &[&str]) -> bool {
    targets.iter().any(|item| target.eq_ignore_ascii_case(item))
}

/// Rewrite one rule so that its proxy target goes through the preferred route.
/// `Unsupported` means the rule is left alone: logic rules and malformed entries.
fn retarget_rule(rule: &str, route: &str) -> Retarget {
    let mut fields = rule.split(',').collect::<Vec<_>>();
    let kind = fields.first().map_or("", |field| field.trim());
    if kind.eq_ignore_ascii_case("MATCH") {
        let Some(target) = fields.get(1).map(|field| field.trim()) else {
            return Retarget::Unsupported;
        };
        if target == route || has_any_target(target, &PRESERVED_MATCH_TARGETS) {
            return Retarget::Unchanged;
        }
        return Retarget::Changed(format!("MATCH,{route}"));
    }
    // A logic rule keeps commas inside its parenthesised payload, so the third
    // comma-separated field is not the target.
    if fields.len() < 3 || fields[1].contains('(') {
        return Retarget::Unsupported;
    }
    let target = fields[2].trim();
    if target == route || has_any_target(target, &NON_PROXY_TARGETS) {
        return Retarget::Unchanged;
    }
    fields[2] = route;
    Retarget::Changed(fields.join(","))
}

pub(crate) fn restrict_preferred_route(config: &mut serde_yaml_ng::Mapping, region: &str) {
    use serde_yaml_ng::{Mapping, Value};
    let used = ["proxy-groups", "proxies"]
        .into_iter()
        .filter_map(|key| config.get(key).and_then(Value::as_sequence))
        .flatten()
        .filter_map(|entry| entry.get("name").and_then(Value::as_str))
        .collect::<std::collections::HashSet<_>>();
    let route = if used.contains(PREFERRED_ROUTE) {
        (2..)
            .map(|index| format!("{PREFERRED_ROUTE} ({index})"))
            .find(|name| !used.contains(name.as_str()))
            .unwrap_or_else(|| PREFERRED_ROUTE.to_owned())
    } else {
        PREFERRED_ROUTE.to_owned()
    };
    let mut group = Mapping::new();
    group.insert("name".into(), route.clone().into());
    group.insert("type".into(), "select".into());
    group.insert("hidden".into(), true.into());
    group.insert("include-all".into(), true.into());
    group.insert("proxies".into(), Value::Sequence(vec!["REJECT".into()]));
    let filter = REGIONS
        .iter()
        .find_map(|(code, filter)| (*code == region).then_some(*filter))
        .unwrap_or("a^");
    group.insert("filter".into(), format!("(?i){filter}").into());
    let groups = config
        .entry("proxy-groups".into())
        .or_insert(Value::Sequence(Vec::new()));
    if let Some(groups) = groups.as_sequence_mut() {
        if let Some(global) = groups.iter_mut().find_map(|entry| {
            let entry = entry.as_mapping_mut()?;
            (entry.get("name").and_then(Value::as_str) == Some("GLOBAL")).then_some(entry)
        }) {
            global.insert("type".into(), "select".into());
            let entries = global.entry("proxies".into()).or_insert(Value::Sequence(Vec::new()));
            if let Some(entries) = entries.as_sequence_mut() {
                entries.insert(0, route.clone().into());
            }
        }
        groups.insert(0, Value::Mapping(group));
    }
    let rules = config.entry("rules".into()).or_insert(Value::Sequence(Vec::new()));
    if let Some(rules) = rules.as_sequence_mut() {
        let mut rewritten = 0usize;
        let mut skipped = 0usize;
        let mut has_match = false;
        for entry in rules.iter_mut() {
            let Some(rule) = entry.as_str() else { continue };
            if rule
                .split_once(',')
                .is_some_and(|(kind, _)| kind.trim().eq_ignore_ascii_case("MATCH"))
            {
                has_match = true;
            }
            match retarget_rule(rule, &route) {
                Retarget::Changed(next) => {
                    *entry = Value::String(next);
                    rewritten += 1;
                }
                Retarget::Unchanged => {}
                Retarget::Unsupported => skipped += 1,
            }
        }
        if !has_match {
            rules.push(Value::String(format!("MATCH,{route}")));
        }
        if rewritten > 0 || skipped > 0 {
            clash_verge_logging::logging!(
                info,
                clash_verge_logging::Type::Core,
                "Preferred route {route}: retargeted {rewritten} rules, skipped {skipped}"
            );
        }
    }
}

async fn read_ready_route(mihomo: &Mihomo) -> Result<(BaseConfig, Proxies)> {
    wait_for_selection_api(|| async {
        let base = mihomo
            .get_base_config()
            .await
            .context("Could not read Mihomo /configs")?;
        let proxies = mihomo.get_proxies().await.context("Could not read Mihomo /proxies")?;
        Ok((base, proxies))
    })
    .await
}

pub(crate) async fn recheck_active_route() -> Result<Option<String>> {
    let deadline = Instant::now() + RECHECK_TIMEOUT;
    let mut selection = timeout_at(deadline, CONNECTION_SELECTION.lock())
        .await
        .context("Timed out waiting for the active route to recheck")?;
    let ranking = selection.take();
    let manager = super::CoreManager::global();
    let generation = manager
        .current_core_readiness_generation()
        .context("No ready core for ChatGPT validation")?;
    let runtime = Config::runtime().await.latest_arc();
    let config = runtime.config.as_ref().context("No runtime configuration")?;
    let mihomo = Handle::mihomo();
    let (base, proxies) = timeout_at(deadline, read_ready_route(mihomo))
        .await
        .context("Timed out reading the active route before the ChatGPT recheck")??;
    let root = default_group(config, Some(&base.mode.to_string())).unwrap_or("DIRECT");
    let before = active_node_name(&proxies, root);
    let verge = Config::verge().await.latest_arc();
    ensure!(
        !verge.enable_tun_mode.unwrap_or_default() || base.tun.enable,
        "Mihomo has not enabled TUN"
    );
    let preferred = verge.preferred_regions.as_deref().and_then(|regions| regions.first());
    if let Some(region) = preferred {
        ensure!(
            before.is_some_and(|node| matches_preference(node, Some(region.as_str()))),
            "Active node is missing or outside the preferred region"
        );
        if let Some(group) = preferred_route(config).filter(|group| root == *group || root == "GLOBAL") {
            let profiles = Config::profiles().await.latest_arc();
            let members = proxies
                .proxies
                .get(group)
                .and_then(|group| group.all.as_ref())
                .context("Preferred region selector is unavailable")?;
            let ranked = match ranking {
                Some(selection)
                    if selection.generation == generation
                        && selection.region == *region
                        && selection.group == group
                        && selection.profile.as_deref() == profiles.current.as_deref()
                        && selection.nodes.iter().all(|name| members.contains(name)) =>
                {
                    selection.nodes
                }
                _ => {
                    rank_candidates(
                        mihomo,
                        members
                            .iter()
                            .filter(|name| {
                                matches_preference(name, Some(region))
                                    && active_node_name(&proxies, name) == Some(name.as_str())
                            })
                            .cloned()
                            .collect(),
                    )
                    .await
                }
            };
            ensure!(
                !ranked.is_empty(),
                "No node in the preferred region passed the ChatGPT check"
            );
            let mut attempts = RankedAttempts::new(ranked.len());
            let mut expected = before;
            loop {
                let name = ranked[attempts.current()].as_str();
                let check_context = async || {
                    let settings = Config::verge().await.latest_arc();
                    ensure!(
                        manager.current_core_readiness_generation() == Some(generation)
                            && std::sync::Arc::ptr_eq(&runtime, &Config::runtime().await.latest_arc())
                            && settings.preferred_regions == verge.preferred_regions
                            && settings.enable_system_proxy == verge.enable_system_proxy
                            && settings.enable_tun_mode == verge.enable_tun_mode
                            && Config::profiles().await.latest_arc().current == profiles.current,
                        "Connection settings changed during preferred-region validation"
                    );
                    Ok::<_, anyhow::Error>(())
                };
                check_context().await?;
                let live = read_live_proxies(mihomo).await?;
                ensure!(
                    active_node_name(&live, root) == expected,
                    "Active route changed during preferred-region validation"
                );
                if expected != Some(name) {
                    mihomo.select_node_for_group(group, name).await?;
                    let live = read_live_proxies(mihomo).await?;
                    ensure!(
                        active_node_name(&live, root) == Some(name),
                        "Preferred node was not applied"
                    );
                }
                expected = Some(name);
                let result = request_chatgpt(base.mixed_port, Instant::now() + RECHECK_TIMEOUT).await;
                check_context().await?;
                let live = read_live_proxies(mihomo).await?;
                ensure!(
                    active_node_name(&live, root) == expected,
                    "Active route changed during ChatGPT request"
                );
                clash_verge_logging::logging!(
                    info,
                    clash_verge_logging::Type::Core,
                    "Preferred region {region}, rank {}, node {name}, ChatGPT GET: {result:?}",
                    attempts.current() + 1
                );
                match attempts.advance(result.is_ok()) {
                    AttemptResult::Continue => {}
                    AttemptResult::Verified => {
                        crate::core::notify::announce(crate::core::notify::Refresh::Proxies);
                        return Ok(Some(name.to_owned()));
                    }
                    AttemptResult::Exhausted => {
                        crate::core::notify::announce(crate::core::notify::Refresh::Proxies);
                        return result
                            .map(|()| None)
                            .context("All ranked candidates in the preferred region failed ChatGPT validation");
                    }
                }
            }
        }
    }
    let request = request_chatgpt(base.mixed_port, deadline).await;
    if let Err(error) = request {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let budget = remaining.min(DIAGNOSTIC_DELAY_TIMEOUT);
        if !budget.is_zero() {
            let diagnostic = tokio::time::timeout(budget, chatgpt_delay(mihomo, root, budget)).await;
            clash_verge_logging::logging!(
                warn,
                clash_verge_logging::Type::Core,
                "ChatGPT HTTP request failed; diagnostic group delay for {root}: {diagnostic:?}"
            );
        }
        return Err(error).context("ChatGPT HTTP request failed during the recheck");
    }
    let live = timeout_at(
        deadline,
        wait_for_selection_api(|| async { Ok(mihomo.get_proxies().await?) }),
    )
    .await
    .context("Timed out confirming the active route after the ChatGPT recheck")??;
    ensure!(
        manager.current_core_readiness_generation() == Some(generation)
            && std::sync::Arc::ptr_eq(&runtime, &Config::runtime().await.latest_arc())
            && active_node_name(&live, root) == before,
        "The active route changed during ChatGPT validation"
    );
    Ok(before.map(str::to_owned))
}

async fn read_live_proxies(mihomo: &Mihomo) -> Result<Proxies> {
    wait_for_selection_api(|| async { Ok(mihomo.get_proxies().await?) }).await
}

async fn request_chatgpt(mixed_port: u16, deadline: Instant) -> Result<()> {
    timeout_at(deadline, async {
        let proxy = reqwest::Proxy::all(format!("http://127.0.0.1:{}", mixed_port))?;
        let response = reqwest::Client::builder()
            .proxy(proxy)
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .get(CHATGPT_CONNECTION_TEST)
            .send()
            .await?;
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "ChatGPT returned HTTP {}",
            response.status()
        );
        ensure!(
            response.content_length().is_none_or(|length| length <= 8192),
            "Unexpected ChatGPT response length"
        );
        let body = response.json::<serde_json::Value>().await?;
        ensure!(
            body.get("cookie_consent_required")
                .and_then(serde_json::Value::as_bool)
                .is_some(),
            "ChatGPT did not return a valid response"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("ChatGPT HTTP request timed out during the recheck")?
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
        let mut selection = CONNECTION_SELECTION.lock().await;
        *selection = None;
        select_for_connection(require_active_proxy, manager, &mut selection).await
    })
    .await
    .context("ChatGPT connection validation timed out")?
}

fn verified_chatgpt_delay(proxy: &Proxy, delay: u32) -> Option<u32> {
    let latest = proxy
        .extra
        .get(CHATGPT_CONNECTION_TEST)
        .filter(|test| test.alive)?
        .history
        .last()?;
    (delay > 0 && u32::from(latest.delay) == delay).then_some(delay)
}

async fn chatgpt_delay(mihomo: &Mihomo, name: &str, probe_timeout: Duration) -> Result<u32> {
    let name_encoded = utf8_percent_encode(name, NON_ALPHANUMERIC);
    let path = format!("/proxies/{name_encoded}/delay");
    let timeout_ms = probe_timeout.as_millis().to_string();
    let response = mihomo
        .load_ctx()
        .build_request(reqwest::Method::GET, &path)?
        .query(&[
            ("url", CHATGPT_CONNECTION_TEST),
            ("timeout", timeout_ms.as_str()),
            ("expected", "200"),
        ])
        .timeout(probe_timeout + Duration::from_secs(1))
        .send()
        .await?
        .error_for_status()?
        .json::<ProxyDelay>()
        .await?;
    // Mihomo can return a positive delay even if the HTTP status did not match.
    let proxy = mihomo.get_proxy_by_name(name).await?;
    verified_chatgpt_delay(&proxy, response.delay).context("The route did not return HTTP 200 from ChatGPT")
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

async fn select_for_connection(
    require_active_proxy: bool,
    manager: &super::CoreManager,
    selection: &mut Option<RankedSelection>,
) -> Result<()> {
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
    let (base, proxies) = read_ready_route(mihomo).await?;
    let root = default_group(config, Some(&base.mode.to_string())).unwrap_or("DIRECT");
    ensure!(proxies.proxies.contains_key(root), "Default proxy route is unavailable");
    let preferred = preferences.first().map(String::as_str);
    let group_name = if preferred.is_some() && root == "GLOBAL" {
        preferred_route(config).context("The preferred-region selector is missing")?
    } else if preferred.is_some() {
        root
    } else {
        automatic_group(&proxies, root)
    };
    if !proxies.proxies.get(group_name).is_some_and(|group| {
        matches!(
            group.proxy_type,
            ProxyType::Selector | ProxyType::URLTest | ProxyType::Fallback
        )
    }) {
        if let Some(region) = preferred {
            ensure!(
                active_node_name(&proxies, root).is_none_or(|node| region_code(node) == Some(region)),
                "No node matches the preferred region"
            );
        }
        chatgpt_delay(mihomo, root, SELECTION_DELAY_TIMEOUT).await?;
        ensure!(
            manager.current_core_readiness_generation() == Some(generation)
                && std::sync::Arc::ptr_eq(&runtime, &Config::runtime().await.latest_arc()),
            "The core or its configuration changed during ChatGPT validation"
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
    let manual_node = if preferences.is_empty() {
        take_manual_connection_node()
    } else {
        None
    };
    let candidates = collect_candidates(&proxies, group_name, manual);
    let preferred_path = preferred.is_some() && root == "GLOBAL";
    let eligible: Vec<String> = candidates
        .keys()
        .filter(|name| matches_preference(name, preferred))
        .filter(|name| manual_node.as_deref().is_none_or(|node| **name == node))
        .map(|name| (*name).to_owned())
        .collect();
    let ranked = rank_candidates(mihomo, eligible).await;
    let member = ranked.first().context(if preferred.is_some() {
        "No node in the preferred region passed the ChatGPT check"
    } else {
        "No candidate passed the ChatGPT check"
    })?;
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
    if preferred_path {
        mihomo.select_node_for_group(root, group_name).await?;
    }
    let live =
        wait_for_selection_api(|| async { mihomo.get_proxies().await.context("Could not read Mihomo /proxies") })
            .await
            .context("Could not verify the selected ChatGPT route")?;
    ensure!(
        manager.current_core_readiness_generation() == Some(generation)
            && std::sync::Arc::ptr_eq(&runtime, &Config::runtime().await.latest_arc())
            && active_node_name(&live, root) == Some(member.as_str()),
        "The proxy route that passed the ChatGPT test was not applied"
    );
    if let Some(region) = preferred {
        *selection = Some(RankedSelection {
            generation,
            profile: current.as_deref().map(str::to_owned),
            region: region.to_owned(),
            group: group_name.to_owned(),
            nodes: ranked,
        });
    }
    Ok(())
}

async fn rank_candidates(mihomo: &Mihomo, eligible: Vec<String>) -> Vec<String> {
    let mut timed: Vec<_> = stream::iter(eligible)
        .map(|member| async move {
            let delay = chatgpt_delay(mihomo, &member, SELECTION_DELAY_TIMEOUT).await.ok()?;
            Some((delay, member))
        })
        .buffer_unordered(32)
        .filter_map(std::future::ready)
        .collect()
        .await;
    timed.sort_unstable();
    timed.into_iter().map(|(_, name)| name).collect()
}

#[cfg(test)]
mod tests {
    use super::{default_group, matches_preference};

    #[test]
    fn positive_delay_alone_does_not_confirm_youtube_reachability() -> anyhow::Result<()> {
        let proxy = serde_json::from_value(serde_json::json!({
            "type": "Http",
            "extra": {
                (super::CHATGPT_CONNECTION_TEST): {
                    "alive": false,
                    "history": [{"delay": 45}, {"delay": 0}]
                }
            }
        }))?;
        assert_eq!(super::verified_chatgpt_delay(&proxy, 45), None);
        let proxy = serde_json::from_value(serde_json::json!({
            "type": "Http",
            "extra": {
                (super::CHATGPT_CONNECTION_TEST): {
                    "alive": true,
                    "history": [{"delay": 0}, {"delay": 45}]
                }
            }
        }))?;
        assert_eq!(super::verified_chatgpt_delay(&proxy, 45), Some(45));
        assert_eq!(super::verified_chatgpt_delay(&proxy, 12), None);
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
    fn preferred_region_excludes_every_other_node() {
        assert!(matches_preference("🇯🇵 Osaka 02", Some("JP")));
        assert!(!matches_preference("🇺🇸 美国 03", Some("JP")));
        assert!(!matches_preference("Bonus 01", Some("JP")));
        assert!(matches_preference("Singapore 01", None));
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

    #[test]
    fn preferred_route_retargets_every_proxy_rule() -> anyhow::Result<()> {
        let yaml = r#"
mode: rule
proxy-groups:
  - name: 昆仑 Cloud
    type: select
    proxies: [自动选择]
  - name: GLOBAL
    type: select
    proxies: [DIRECT]
rules:
  - DOMAIN-KEYWORD,google,昆仑 Cloud
  - IP-CIDR,91.108.4.0/22,昆仑 Cloud,no-resolve
  - DOMAIN,example.com,DIRECT
  - DOMAIN,ads.example,REJECT
  - DOMAIN,legacy.example,PASS
  - AND,((DOMAIN,a.example),(NETWORK,UDP)),昆仑 Cloud
  - MATCH,昆仑 Cloud
"#;
        let mut config: serde_yaml_ng::Mapping = serde_yaml_ng::from_str(yaml)?;
        super::restrict_preferred_route(&mut config, "JP");
        let route = super::PREFERRED_ROUTE;
        let rules = config
            .get("rules")
            .and_then(|value| value.as_sequence())
            .map(|rules| rules.iter().filter_map(|rule| rule.as_str()).collect::<Vec<_>>())
            .unwrap_or_default();
        assert_eq!(
            rules,
            vec![
                format!("DOMAIN-KEYWORD,google,{route}"),
                format!("IP-CIDR,91.108.4.0/22,{route},no-resolve"),
                "DOMAIN,example.com,DIRECT".to_owned(),
                "DOMAIN,ads.example,REJECT".to_owned(),
                "DOMAIN,legacy.example,PASS".to_owned(),
                "AND,((DOMAIN,a.example),(NETWORK,UDP)),昆仑 Cloud".to_owned(),
                format!("MATCH,{route}"),
            ]
        );
        Ok(())
    }

    #[test]
    fn preferred_route_keeps_blocking_match() -> anyhow::Result<()> {
        let yaml = "proxy-groups:\n  - name: GLOBAL\n    type: select\n    proxies: [DIRECT]\nrules:\n  - MATCH,REJECT\n";
        let mut config: serde_yaml_ng::Mapping = serde_yaml_ng::from_str(yaml)?;
        super::restrict_preferred_route(&mut config, "JP");
        let rules = config
            .get("rules")
            .and_then(|value| value.as_sequence())
            .map(|rules| rules.iter().filter_map(|rule| rule.as_str()).collect::<Vec<_>>())
            .unwrap_or_default();
        assert_eq!(rules, vec!["MATCH,REJECT"]);
        Ok(())
    }

    #[test]
    fn retarget_rule_is_idempotent() {
        let route = super::PREFERRED_ROUTE;
        let first = match super::retarget_rule("DOMAIN,example.com,昆仑 Cloud", route) {
            super::Retarget::Changed(rule) => rule,
            _ => panic!("expected the proxy target to be rewritten"),
        };
        assert!(matches!(
            super::retarget_rule(&first, route),
            super::Retarget::Unchanged
        ));
    }
}
