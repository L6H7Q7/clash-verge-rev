use crate::config::{Config, IVerge};
use anyhow::Result;
use clash_verge_draft::SharedDraft;
use serde_yaml_ng::Mapping;
use tokio::sync::MutexGuard;

pub async fn patch_clash(patch: &Mapping) -> Result<()> {
    let config_write = Config::try_lock_config_write()?;
    super::executor::apply(
        &config_write,
        super::executor::Patch::Clash(patch),
        super::effects::clash_effects(patch),
    )
    .await
}

/// Apply a patch, then reconcile TUN when its setting changes.
///
/// TUN patches do not always produce a Run State transition, so reconciliation is explicit.
pub async fn patch_verge(patch: &IVerge, not_save_file: bool) -> Result<()> {
    let config_write = Config::lock_config_write().await;
    #[cfg(windows)]
    let was_connected = proxy_connection_requested(patch).await;
    #[cfg(windows)]
    let connecting = was_connected == Some(false)
        && (patch.enable_system_proxy == Some(true) || patch.enable_tun_mode == Some(true));
    let result = async {
        #[cfg(windows)]
        if connecting {
            Box::pin(crate::core::manager::region_selection::select_before_connect(false)).await?;
            crate::core::notify::announce(crate::core::notify::Refresh::Proxies);
        }
        apply_verge_patch_locked(&config_write, patch, not_save_file).await
    }
    .await;
    #[cfg(windows)]
    if result.is_ok() && patch.preferred_regions.is_some() {
        crate::config::profiles::supersede_selected_activation();
        if !connecting
            && patch
                .preferred_regions
                .as_ref()
                .is_some_and(|regions| !regions.is_empty())
        {
            refresh_proxy_for_preferences().await;
        }
    }
    drop(config_write);
    #[cfg(windows)]
    if result.is_err()
        && was_connected.is_some()
        && (patch.enable_system_proxy == Some(true) || patch.enable_tun_mode == Some(true))
    {
        crate::core::notify::desktop::notify_connection_failed();
    }
    result?;
    if patch.enable_tun_mode.is_some() {
        super::reconcile_tun_availability().await;
    }
    #[cfg(windows)]
    if let Some(before) = was_connected {
        use crate::core::notify::desktop::{
            notify_connected, notify_connection_failed, notify_disconnected, proxy_enabled,
        };
        let after = proxy_enabled(&Config::verge().await.data_arc());
        match (before, after) {
            (false, true) => notify_connected().await,
            (true, false) => notify_disconnected(),
            (false, false) if patch.enable_system_proxy == Some(true) || patch.enable_tun_mode == Some(true) => {
                notify_connection_failed();
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(windows)]
async fn refresh_proxy_for_preferences() {
    use crate::core::notify::{Refresh, announce};
    use clash_verge_logging::{Type, logging_error};

    let result = Box::pin(crate::core::manager::region_selection::select_before_connect(true)).await;
    if result.is_err() {
        crate::core::notify::desktop::notify_connection_failed();
    }
    logging_error!(Type::Core, result);
    announce(Refresh::Proxies);
}

#[cfg(windows)]
async fn proxy_connection_requested(patch: &IVerge) -> Option<bool> {
    if patch.enable_system_proxy.is_some() || patch.enable_tun_mode.is_some() {
        Some(crate::core::notify::desktop::proxy_enabled(
            &Config::verge().await.data_arc(),
        ))
    } else {
        None
    }
}

/// Apply a patch with the shared configuration write lock already held.
/// Callers must pass the guard returned by [`Config::lock_config_write`].
pub(super) async fn apply_verge_patch_locked(
    _config_write: &MutexGuard<'_, ()>,
    patch: &IVerge,
    not_save_file: bool,
) -> Result<()> {
    super::executor::apply(
        _config_write,
        super::executor::Patch::Verge {
            patch,
            persist: !not_save_file,
        },
        super::effects::verge_effects(patch),
    )
    .await
}

pub async fn fetch_verge_config() -> Result<SharedDraft<IVerge>> {
    let draft = Config::verge().await;
    let data = draft.data_arc();
    Ok(data)
}
