use std::borrow::Cow;

use crate::{core::handle, utils::window_manager::WindowState};
use clash_verge_i18n;
use tauri_plugin_notification::NotificationExt as _;

pub enum NotificationEvent<'a> {
    DashboardToggled,
    ClashModeChanged {
        mode: &'a str,
    },
    SystemProxyToggled(bool),
    /// A proxy change failed while no window could report it.
    SystemProxyFailed,
    /// The system proxy guard stopped.
    SystemProxyGuardStopped,
    TunModeToggled(bool),
    LightweightModeEntered,
    ProfilesReactivated,
    AppQuit,
}

/// Whether no app window can currently show the failure.
pub const fn needs_system_notification(state: WindowState) -> bool {
    match state {
        WindowState::Hidden | WindowState::Minimized | WindowState::NotExist => true,
        WindowState::VisibleFocused | WindowState::VisibleUnfocused => false,
    }
}

fn notify(title: Cow<'_, str>, body: Cow<'_, str>) {
    let app_handle = handle::Handle::app_handle();
    app_handle.notification().builder().title(title).body(body).show().ok();
}

#[cfg(windows)]
pub(crate) enum ScheduledUpdateStatus {
    Updated,
    SavedPending,
    ReconnectFailed,
    UpdateFailed,
}

#[cfg(windows)]
pub(crate) fn notify_scheduled_update(name: &str, status: ScheduledUpdateStatus) {
    let key = match status {
        ScheduledUpdateStatus::Updated => "notifications.scheduledUpdate.updated",
        ScheduledUpdateStatus::SavedPending => "notifications.scheduledUpdate.savedPending",
        ScheduledUpdateStatus::ReconnectFailed => "notifications.scheduledUpdate.reconnectFailed",
        ScheduledUpdateStatus::UpdateFailed => "notifications.scheduledUpdate.updateFailed",
    };
    let title = clash_verge_i18n::t!("notifications.scheduledUpdate.title");
    let body = clash_verge_i18n::t!(key).replace("{name}", name);
    notify(title, body.into());
}

#[cfg(windows)]
pub(crate) fn proxy_enabled(config: &crate::config::IVerge) -> bool {
    config.enable_system_proxy.unwrap_or_default() || config.enable_tun_mode.unwrap_or_default()
}

#[cfg(windows)]
pub(crate) async fn notify_connected() {
    if let Err(error) = notify_connected_if_verified().await {
        clash_verge_logging::logging!(
            warn,
            clash_verge_logging::Type::Core,
            "Connection recheck failed: {error:#}"
        );
        notify_connection_failed();
    }
}

#[cfg(windows)]
pub(crate) async fn notify_connected_if_verified() -> anyhow::Result<()> {
    let verge = crate::config::Config::verge().await.data_arc();
    if !proxy_enabled(&verge) {
        return Ok(());
    }
    let manager = crate::core::CoreManager::global();
    let generation = manager.current_core_readiness_generation();
    let profiles = crate::config::Config::profiles().await.data_arc();
    let profile = profiles
        .current
        .as_ref()
        .and_then(|uid| profiles.get_item(uid).ok())
        .and_then(|item| item.name.as_deref())
        .map_or_else(
            || clash_verge_i18n::t!("notifications.connection.unknownProfile"),
            Cow::Borrowed,
        );
    let result = crate::core::manager::region_selection::recheck_active_route().await;
    let current = crate::config::Config::verge().await.data_arc();
    if current.preferred_regions != verge.preferred_regions
        || current.enable_system_proxy != verge.enable_system_proxy
        || current.enable_tun_mode != verge.enable_tun_mode
        || manager.current_core_readiness_generation() != generation
        || crate::config::Config::profiles().await.data_arc().current != profiles.current
    {
        return Ok(());
    }
    let node = result?;
    let node = node.as_deref().map_or_else(
        || clash_verge_i18n::t!("notifications.connection.noDefaultNode"),
        Cow::Borrowed,
    );
    notify(
        clash_verge_i18n::t!("notifications.connection.connected"),
        format!("{profile} · {node}").into(),
    );
    Ok(())
}

#[cfg(windows)]
pub(crate) fn notify_connection_failed() {
    notify(
        clash_verge_i18n::t!("notifications.connection.failed"),
        clash_verge_i18n::t!("notifications.connection.failedBody"),
    );
}

#[cfg(windows)]
pub(crate) fn notify_disconnected() {
    notify(
        clash_verge_i18n::t!("notifications.connection.disconnected"),
        clash_verge_i18n::t!("notifications.connection.disconnectedBody"),
    );
}

pub async fn notify_event<'a>(event: NotificationEvent<'a>) {
    // Windows reports connection state at the control operation, including UI and hotkeys.
    if cfg!(windows) {
        return;
    }
    match event {
        NotificationEvent::DashboardToggled => {
            let title = clash_verge_i18n::t!("notifications.dashboardToggled.title");
            let body = clash_verge_i18n::t!("notifications.dashboardToggled.body");
            notify(title, body);
        }
        NotificationEvent::ClashModeChanged { mode } => {
            let title = clash_verge_i18n::t!("notifications.clashModeChanged.title");
            let body = clash_verge_i18n::t!("notifications.clashModeChanged.body")
                .replace("{mode}", mode)
                .into();
            notify(title, body);
        }
        NotificationEvent::SystemProxyToggled(enabled) => {
            let title = clash_verge_i18n::t!("notifications.systemProxyToggled.title");
            let key = if enabled {
                "notifications.systemProxyToggled.on"
            } else {
                "notifications.systemProxyToggled.off"
            };

            let body = clash_verge_i18n::t!(key);
            notify(title, body);
        }
        NotificationEvent::SystemProxyFailed => {
            let title = clash_verge_i18n::t!("notifications.systemProxyFailed.title");
            let body = clash_verge_i18n::t!("notifications.systemProxyFailed.body");
            notify(title, body);
        }
        NotificationEvent::SystemProxyGuardStopped => {
            let title = clash_verge_i18n::t!("notifications.systemProxyGuardStopped.title");
            let body = clash_verge_i18n::t!("notifications.systemProxyGuardStopped.body");
            notify(title, body);
        }
        NotificationEvent::TunModeToggled(enabled) => {
            let title = clash_verge_i18n::t!("notifications.tunModeToggled.title");
            let key = if enabled {
                "notifications.tunModeToggled.on"
            } else {
                "notifications.tunModeToggled.off"
            };
            let body = clash_verge_i18n::t!(key);
            notify(title, body);
        }
        NotificationEvent::LightweightModeEntered => {
            let title = clash_verge_i18n::t!("notifications.lightweightModeEntered.title");
            let body = clash_verge_i18n::t!("notifications.lightweightModeEntered.body");
            notify(title, body);
        }
        NotificationEvent::ProfilesReactivated => {
            let title = clash_verge_i18n::t!("notifications.profilesReactivated.title");
            let body = clash_verge_i18n::t!("notifications.profilesReactivated.body");
            notify(title, body);
        }
        NotificationEvent::AppQuit => {
            let title = clash_verge_i18n::t!("notifications.appQuit.title");
            let body = clash_verge_i18n::t!("notifications.appQuit.body");
            notify(title, body);
        }
    }
}
