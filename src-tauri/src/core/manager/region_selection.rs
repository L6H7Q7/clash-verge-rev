use crate::{config::Config, core::handle::Handle};
use anyhow::Result;
use futures::{StreamExt as _, stream};
use serde_yaml_ng::Value;
use std::sync::LazyLock;
use tauri_plugin_mihomo::models::{Proxies, ProxyType};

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
    let verge = Config::verge().await.latest_arc();
    let Some(preferences) = verge.preferred_regions.as_deref().filter(|regions| !regions.is_empty()) else {
        return Ok(());
    };
    if require_active_proxy && !crate::core::notify::desktop::proxy_enabled(&verge) {
        return Ok(());
    }

    let runtime = Config::runtime().await.latest_arc();
    let Some(group_name) = runtime.config.as_ref().and_then(|config| default_group(config, None)) else {
        return Ok(());
    };

    let mihomo = Handle::mihomo();
    let proxies = mihomo.get_proxies().await?;
    let Some(group) = proxies.proxies.get(group_name).filter(|group| {
        matches!(
            group.proxy_type,
            ProxyType::Selector | ProxyType::URLTest | ProxyType::Fallback
        )
    }) else {
        return Ok(());
    };
    let Some(members) = group.all.as_deref() else {
        return Ok(());
    };
    let profiles = Config::profiles().await.latest_arc();
    let current = profiles.current.clone();
    let selected = profiles
        .current
        .as_ref()
        .and_then(|uid| profiles.get_item(uid).ok())
        .and_then(|item| item.selected.as_deref())
        .unwrap_or_default();
    if selected.iter().any(|entry| {
        entry.name.as_deref() == Some(group_name)
            && entry
                .now
                .as_deref()
                .is_some_and(|node| members.iter().any(|member| member == node))
    }) {
        return Ok(());
    }

    let test_url = group
        .test_url
        .as_deref()
        .filter(|url| !url.is_empty())
        .or(verge.default_latency_test.as_deref())
        .filter(|url| !url.is_empty())
        .unwrap_or("https://www.gstatic.com/generate_204");

    let test_url = test_url.to_owned();
    let candidates: Vec<_> = members
        .iter()
        .filter_map(|member| Some((member.clone(), rank(active_node_name(&proxies, member)?, preferences))))
        .collect();
    let best = stream::iter(candidates)
        .map(|(member, region)| {
            let test_url = test_url.clone();
            async move {
                let result = mihomo.delay_proxy_by_name(&member, &test_url, 2_000).await.ok()?;
                (result.delay > 0).then_some((region, result.delay, member))
            }
        })
        .buffer_unordered(32)
        .filter_map(std::future::ready)
        .fold(None, |best, candidate| async move {
            Some(match best {
                Some(best) => candidate.min(best),
                None => candidate,
            })
        })
        .await;
    if let Some((_, _, member)) = best {
        let verge = Config::verge().await.data_arc();
        let latest = Config::profiles().await.data_arc();
        if latest.current == current
            && (!require_active_proxy || crate::core::notify::desktop::proxy_enabled(&verge))
            && latest
                .current
                .as_ref()
                .and_then(|uid| latest.get_item(uid).ok())
                .and_then(|item| item.selected.as_deref())
                .unwrap_or_default()
                == selected
        {
            mihomo.select_node_for_group(group_name, &member).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{default_group, rank};

    #[test]
    fn preference_rank_uses_selection_order_and_leaves_other_regions_last() {
        let order = ["JP".into(), "US".into()];
        assert_eq!(rank("🇯🇵 Osaka 02", &order), 0);
        assert_eq!(rank("🇺🇸 美国 03", &order), 1);
        assert_eq!(rank("Singapore 01", &order), 2);
        assert_eq!(rank("Bonus 01", &order), 2);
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
