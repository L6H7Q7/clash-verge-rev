use crate::core::notify::NoticeStatus;
use crate::core::notify::{Refresh, announce};
use crate::{
    cmd,
    config::{Config, PrfItem, PrfOption, profiles::profiles_update_item_safe},
    core::{CoreManager, handle, tray, validate::ValidationOutcome},
    utils::help::{mask_err, mask_url},
};
use anyhow::{Result, bail};
use clash_verge_logging::{Type, logging};
use smartstring::alias::String;

static PROFILE_UPDATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(PartialEq, Eq)]
enum ProfileUpdate {
    Skipped,
    Saved,
    Applied,
}

/// Toggle proxy profile
pub async fn toggle_proxy_profile(profile_index: String) {
    if let Err(err) = cmd::patch_profiles_config_by_profile_index(profile_index.clone()).await {
        logging!(
            error,
            Type::Config,
            "toggle proxy profile {profile_index} failed: {err}"
        );
    }
}

/// Tell the profile which node this group is on now.
///
/// The core is already switched by the time this runs, so failing to record is not a reason to
/// report the switch as failed — but it is worth a log line, because what the profile holds is
/// what gets re-applied the next time a core starts.
async fn record_switched_node(group_name: &str, proxy_name: &str) {
    if let Err(error) = crate::config::profiles::record_selected_node(group_name, proxy_name).await {
        logging!(
            warn,
            Type::Config,
            "切换代理成功但未能记录到配置: {} -> {}, 错误: {error:#}",
            group_name,
            proxy_name
        );
    }
}

pub async fn switch_proxy_node(group_name: &str, proxy_name: &str) {
    #[cfg(windows)]
    let previous_region = Config::verge()
        .await
        .data_arc()
        .preferred_regions
        .clone()
        .filter(|regions| !regions.is_empty());
    #[cfg(windows)]
    if previous_region.is_some() {
        use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons};
        let verge = Config::verge().await.data_arc();
        let chinese = verge.language.as_deref().is_some_and(|locale| locale.starts_with("zh"));
        let title = if chinese {
            "关闭偏好地区？"
        } else {
            "Turn off region preference?"
        };
        let message = if chinese {
            format!("要关闭偏好地区并切换到「{proxy_name}」吗？")
        } else {
            format!("Turn off the preferred region and switch to “{proxy_name}”?")
        };
        let (accept, cancel) = if chinese {
            ("关闭并切换", "取消")
        } else {
            ("Turn off and switch", "Cancel")
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        handle::Handle::app_handle()
            .dialog()
            .message(message)
            .title(title)
            .buttons(MessageDialogButtons::OkCancelCustom(accept.into(), cancel.into()))
            .show(move |confirmed| {
                let _ = tx.send(confirmed);
            });
        if !rx.await.unwrap_or(false) {
            let _ = tray::Tray::global().update_menu().await;
            return;
        }
        if let Err(error) = super::patch_verge(
            &crate::config::IVerge {
                preferred_regions: Some(Vec::new()),
                ..Default::default()
            },
            false,
        )
        .await
        {
            logging!(error, Type::Tray, "Could not turn off region preference: {error:#}");
            crate::core::notify::desktop::notify_connection_failed();
            return;
        }
    }
    match handle::Handle::mihomo()
        .select_node_for_group(group_name, proxy_name)
        .await
    {
        Ok(_) => {
            record_switched_node(group_name, proxy_name).await;
            announce(Refresh::Proxies);
            let _ = tray::Tray::global().update_menu().await;
            return;
        }
        Err(err) => {
            logging!(error, Type::Tray, "切换代理失败: {err:?}");
        }
    }

    match handle::Handle::mihomo()
        .select_node_for_group(group_name, proxy_name)
        .await
    {
        Ok(_) => {
            logging!(info, Type::Tray, "代理切换回退成功: {} -> {}", group_name, proxy_name);
            record_switched_node(group_name, proxy_name).await;
            let _ = tray::Tray::global().update_menu().await;
        }
        Err(err) => {
            logging!(error, Type::Tray, "代理切换最终失败: {err:?}");
            #[cfg(windows)]
            if let Some(regions) = previous_region {
                if let Err(error) = super::patch_verge(
                    &crate::config::IVerge {
                        preferred_regions: Some(regions),
                        ..Default::default()
                    },
                    false,
                )
                .await
                {
                    logging!(error, Type::Tray, "Could not restore region preference: {error:#}");
                }
                crate::core::notify::desktop::notify_connection_failed();
            }
        }
    }
}

async fn should_update_profile(uid: &String, ignore_auto_update: bool) -> Result<Option<(String, Option<PrfOption>)>> {
    let profiles = Config::profiles().await;
    let profiles = profiles.latest_arc();
    let item = profiles.get_item(uid)?;
    let is_remote = item.itype.as_ref().is_some_and(|s| s == "remote");

    if !is_remote {
        logging!(info, Type::Config, "[订阅更新] 不是远程订阅，跳过更新");
        Ok(None)
    } else if item.url.is_none() {
        logging!(warn, Type::Config, "[订阅更新] 缺少URL，无法更新");
        bail!("failed to get the profile item url");
    } else if !ignore_auto_update && !item.option.as_ref().and_then(|o| o.allow_auto_update).unwrap_or(true) {
        logging!(info, Type::Config, "[订阅更新] 禁止自动更新，跳过更新");
        Ok(None)
    } else {
        logging!(
            info,
            Type::Config,
            "[订阅更新] 远程订阅，URL: {}",
            mask_url(
                item.url
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Profile URL is None"))?
            )
        );
        Ok(Some((
            item.url.clone().ok_or_else(|| anyhow::anyhow!("Profile URL is None"))?,
            item.option.clone(),
        )))
    }
}

#[tracing::instrument(skip_all, level = "info", fields(uid = %uid, strategy = tracing::field::Empty, configured_elapsed = tracing::field::Empty, clash_elapsed = tracing::field::Empty, system_elapsed = tracing::field::Empty))]
async fn perform_profile_update(
    uid: &String,
    url: &String,
    opt: Option<&PrfOption>,
    option: Option<&PrfOption>,
    is_mannual_trigger: bool,
) -> Result<()> {
    let merged_opt = PrfOption::merge(opt, option);
    let profiles = Config::profiles().await;
    let profiles_arc = profiles.latest_arc();
    let profile_name = profiles_arc
        .get_item(uid)
        .ok()
        .and_then(|item| item.name.clone())
        .unwrap_or_else(|| String::from("UnKnown Profile"));

    #[derive(Clone, Copy)]
    enum Strategy {
        Configured,
        Clash,
        System,
    }

    let result =
        crate::utils::retry::try_strategies(Strategy::Configured, [Strategy::Clash, Strategy::System], |strategy| {
            let mut options = merged_opt.clone();
            async move {
                let (name, success, failure) = match strategy {
                    Strategy::Configured => (
                        "configured",
                        "[订阅更新] 更新订阅配置成功",
                        "[订阅更新] 直接更新失败: {}，尝试使用Clash代理更新",
                    ),
                    Strategy::Clash => (
                        "clash",
                        "[订阅更新] 使用 Clash代理 更新订阅配置成功",
                        "[订阅更新] Clash代理更新失败: {}，尝试使用系统代理更新",
                    ),
                    Strategy::System => (
                        "system",
                        "[订阅更新] 使用 系统代理 更新订阅配置成功",
                        "[订阅更新] 系统代理更新失败: {}，所有重试均已失败",
                    ),
                };
                match strategy {
                    Strategy::Configured => {}
                    Strategy::Clash | Strategy::System => {
                        let option = options.get_or_insert_with(PrfOption::default);
                        option.self_proxy = Some(matches!(strategy, Strategy::Clash));
                        option.with_proxy = Some(matches!(strategy, Strategy::System));
                    }
                }
                tracing::Span::current().record("strategy", name);
                let started = std::time::Instant::now();
                let result = PrfItem::from_url(url, None, None, options.as_ref()).await;
                let elapsed_field = match strategy {
                    Strategy::Configured => "configured_elapsed",
                    Strategy::Clash => "clash_elapsed",
                    Strategy::System => "system_elapsed",
                };
                tracing::Span::current().record(elapsed_field, tracing::field::debug(started.elapsed()));
                match &result {
                    Ok(_) => logging!(info, Type::Config, "{success}"),
                    Err(error) => logging!(
                        warn,
                        Type::Config,
                        "{}",
                        failure.replace("{}", &mask_err(&format!("{error:#}")))
                    ),
                }
                result
            }
        })
        .await;
    let last_err = match result {
        Ok((strategy, mut item)) => {
            #[cfg(windows)]
            validate_downloaded_profile(uid, &item).await?;
            // A persistence error must not replay a successful download with another transport.
            profiles_update_item_safe(uid, &mut item).await?;
            if !matches!(strategy, Strategy::Configured) && (is_mannual_trigger || !cfg!(windows)) {
                handle::Handle::notice(NoticeStatus::UpdateWithClashProxy, profile_name.as_str());
            }
            return Ok(());
        }
        Err(error) => error,
    };

    let last_err = mask_err(&last_err.to_string());
    if is_mannual_trigger {
        handle::Handle::notice(
            NoticeStatus::UpdateFailedEvenWithClash,
            format!("{profile_name} - {last_err}"),
        );
    }
    bail!(last_err)
}

#[cfg(target_os = "windows")]
pub(crate) async fn refresh_current_profile_before_connect() -> Result<()> {
    let verge = Config::verge().await.latest_arc();
    if !(verge.update_profile_before_connect.unwrap_or_default() || verge.auto_connect_at_launch.unwrap_or_default())
        || !(verge.enable_system_proxy.unwrap_or_default() || verge.enable_tun_mode.unwrap_or_default())
    {
        return Ok(());
    }

    let _update = PROFILE_UPDATE_LOCK.lock().await;
    let Some(uid) = Config::profiles().await.latest_arc().current.clone() else {
        return Ok(());
    };
    refresh_profile_for_connection(&uid).await.map(|_| ())
}

#[cfg(windows)]
async fn validate_downloaded_profile(uid: &str, item: &PrfItem) -> Result<()> {
    let candidate = item
        .file_data
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("missing subscription content"))?;
    Config::validate_profile_candidate(uid, candidate)
        .await
        .map_err(|error| anyhow::anyhow!("{}", mask_err(&format!("{error:#}"))))
}

#[cfg(windows)]
async fn refresh_profile_for_connection(uid: &String) -> Result<bool> {
    let Some((url, options)) = should_update_profile(uid, false).await? else {
        return Ok(false);
    };

    let original = options.unwrap_or_default();
    let mut options = original.clone();
    // The application's proxy listener does not exist until the core starts.
    options.self_proxy = Some(false);
    options.timeout_seconds = Some(options.timeout_seconds.unwrap_or(8).min(8));
    let mut item = PrfItem::from_url(&url, None, None, Some(&options))
        .await
        .map_err(|error| anyhow::anyhow!("{}", mask_err(&format!("{error:#}"))))?;
    validate_downloaded_profile(uid, &item).await?;
    if let Some(options) = item.option.as_mut() {
        options.self_proxy = original.self_proxy;
        options.timeout_seconds = original.timeout_seconds;
    }
    if Config::profiles().await.data_arc().current.as_ref() != Some(uid) {
        return Ok(false);
    }
    profiles_update_item_safe(uid, &mut item).await?;
    Ok(true)
}

#[cfg(windows)]
pub(crate) async fn connect_from_local_script() -> Result<serde_json::Value> {
    use crate::core::notify::desktop::{notify_connected, notify_connection_failed, proxy_enabled};
    let _update = PROFILE_UPDATE_LOCK
        .try_lock()
        .map_err(|_| anyhow::anyhow!("A subscription update is already running"))?;
    if proxy_enabled(&Config::verge().await.data_arc()) {
        return Ok(serde_json::json!({ "status": "already-connected" }));
    }
    let uid = Config::profiles()
        .await
        .data_arc()
        .current
        .clone()
        .ok_or_else(|| anyhow::anyhow!("No active profile"))?;
    let mut used_cached_profile = false;
    let subscription_updated = match refresh_profile_for_connection(&uid).await {
        Ok(updated) => updated,
        Err(error) => {
            logging!(
                warn,
                Type::Config,
                "Script connection is using the cached profile: {error:#}"
            );
            used_cached_profile = true;
            false
        }
    };
    let result = async {
        anyhow::ensure!(
            Config::profiles().await.data_arc().current.as_ref() == Some(&uid),
            "Current profile changed during the connection request"
        );
        let outcome = CoreManager::global().update_config_forced().await?;
        anyhow::ensure!(outcome.is_valid(), "The core did not apply the current profile");
        Box::pin(crate::core::manager::region_selection::select_before_connect(false)).await?;
        let config_write = Config::lock_config_write().await;
        anyhow::ensure!(
            Config::profiles().await.data_arc().current.as_ref() == Some(&uid),
            "Current profile changed during the connection request"
        );
        if proxy_enabled(&Config::verge().await.data_arc()) {
            return Ok(false);
        }
        super::apply_verge_patch_locked(
            &config_write,
            &crate::config::IVerge {
                enable_system_proxy: Some(true),
                ..Default::default()
            },
            false,
        )
        .await?;
        Ok(true)
    }
    .await;
    match result {
        Ok(true) => {
            notify_connected().await;
            Ok(serde_json::json!({
                "status": "connected",
                "subscriptionUpdated": subscription_updated,
                "usedCachedProfile": used_cached_profile,
            }))
        }
        Ok(false) => Ok(serde_json::json!({ "status": "already-connected" })),
        Err(error) => {
            notify_connection_failed();
            Err(error)
        }
    }
}

pub async fn update_profile(uid: &String, option: Option<&PrfOption>) -> Result<()> {
    let _update = PROFILE_UPDATE_LOCK.lock().await;
    update_profile_inner(uid, option, true).await.map(|_| ())
}

#[tracing::instrument(skip_all, level = "info", fields(uid = %uid, manual = is_mannual_trigger))]
async fn update_profile_inner(
    uid: &String,
    option: Option<&PrfOption>,
    is_mannual_trigger: bool,
) -> Result<ProfileUpdate> {
    let url_opt = should_update_profile(uid, is_mannual_trigger).await?;

    let profile_persisted = match url_opt {
        Some((url, opt)) => {
            perform_profile_update(uid, &url, opt.as_ref(), option, is_mannual_trigger).await?;
            true
        }
        None => false,
    };
    let profiles = Config::profiles().await;
    let is_current = profiles.latest_arc().current.as_ref() == Some(uid);
    let should_refresh = (is_current && profile_persisted) || (!profile_persisted && is_mannual_trigger);

    if should_refresh {
        logging!(debug, Type::Config, "[订阅更新] 更新内核配置");
        match CoreManager::global().update_config_with_force(is_mannual_trigger).await {
            Ok(outcome) if outcome.is_valid() => {
                announce(Refresh::Clash);
                return Ok(ProfileUpdate::Applied);
            }
            Ok(outcome @ (ValidationOutcome::Skipped { .. } | ValidationOutcome::Busy)) if !is_mannual_trigger => {
                logging!(info, Type::Config, "[订阅更新] 本次配置刷新已跳过: {}", outcome);
            }
            result => {
                let message = match result {
                    Ok(outcome) => outcome.to_string(),
                    Err(err) => err.to_string(),
                };
                let message = mask_err(&message);
                let message = if profile_persisted {
                    format!("订阅已保存，但未能确认已应用到内核: {message}")
                } else {
                    message
                };
                logging!(error, Type::Config, "[订阅更新] 更新失败: {}", message);
                if is_mannual_trigger || !cfg!(windows) {
                    handle::Handle::notice(NoticeStatus::UpdateFailed, message.as_str());
                }
                bail!(message);
            }
        }
    }

    Ok(if profile_persisted {
        ProfileUpdate::Saved
    } else {
        ProfileUpdate::Skipped
    })
}

pub(crate) async fn update_scheduled_profile(uid: &String) -> Result<()> {
    let _update = PROFILE_UPDATE_LOCK.lock().await;
    let result = update_profile_inner(uid, None, false).await;
    #[cfg(windows)]
    {
        use crate::core::notify::desktop::{ScheduledUpdateStatus, notify_scheduled_update};
        let profiles = Config::profiles().await.latest_arc();
        let Ok(profile) = profiles.get_item(uid) else {
            return result.map(|_| ());
        };
        let name = profile.name.as_deref().unwrap_or(uid);
        match result {
            Ok(ProfileUpdate::Skipped) => return Ok(()),
            Ok(ProfileUpdate::Saved) => {
                let status = if profiles.current.as_ref() == Some(uid) {
                    ScheduledUpdateStatus::SavedPending
                } else {
                    ScheduledUpdateStatus::Updated
                };
                notify_scheduled_update(name, status);
            }
            Ok(ProfileUpdate::Applied) => match reconnect_after_update(uid).await {
                Ok(reconnected) => notify_scheduled_update(
                    name,
                    if reconnected {
                        ScheduledUpdateStatus::Reconnected
                    } else {
                        ScheduledUpdateStatus::Updated
                    },
                ),
                Err(error) => {
                    notify_scheduled_update(name, ScheduledUpdateStatus::ReconnectFailed);
                    return Err(error);
                }
            },
            Err(error) => {
                notify_scheduled_update(name, ScheduledUpdateStatus::UpdateFailed);
                return Err(error);
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    result.map(|_| ())
}

#[cfg(windows)]
async fn reconnect_after_update(uid: &str) -> Result<bool> {
    if !is_current_and_connected(uid).await {
        return Ok(false);
    }

    let selection = Box::pin(crate::core::manager::region_selection::select_before_connect(true)).await;
    // The user may have disconnected or switched profiles while nodes were being tested.
    let _config_write = Config::lock_config_write().await;
    if !is_current_and_connected(uid).await {
        return Ok(false);
    }
    selection?;
    handle::Handle::mihomo().close_all_connections().await?;
    announce(Refresh::Proxies);
    Ok(true)
}

#[cfg(windows)]
async fn is_current_and_connected(uid: &str) -> bool {
    use crate::core::manager::RunningMode;
    let verge = Config::verge().await.data_arc();
    (verge.enable_system_proxy.unwrap_or_default() || verge.enable_tun_mode.unwrap_or_default())
        && !matches!(*CoreManager::global().get_running_mode(), RunningMode::NotRunning)
        && Config::profiles().await.data_arc().current.as_deref() == Some(uid)
}

/// 增强配置
pub async fn enhance_profiles() -> Result<ValidationOutcome> {
    CoreManager::global().update_config_forced().await
}
