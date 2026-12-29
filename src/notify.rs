use crate::config::AppConfig;
use crate::i18n::{t, tf};
use crate::paths::{self_executable_path, AppPaths};
use crate::updater;
use std::process::Command;
use std::time::Duration;

/// Shows a desktop notification whose click opens the settings window. Never blocks the caller.
pub fn notify(summary: &str, body: &str) {
    let (summary, body) = (t(summary), t(body));
    std::thread::spawn(move || {
        let shown = notify_rust::Notification::new()
            .appname("Linblox Studio")
            .icon("linblox-studio")
            .summary(&summary)
            .body(&body)
            .action("default", &t("Open Settings"))
            .action("settings", &t("Open Settings"))
            .show();
        match shown {
            Ok(handle) => handle.wait_for_action(|action| {
                if action == "default" || action == "settings" {
                    open_settings();
                }
            }),
            Err(e) => tracing::warn!("Could not show a notification: {e}"),
        }
    });
}

pub fn open_settings() {
    if let Ok(exe) = self_executable_path() {
        let _ = Command::new(exe).arg("gui").spawn();
    }
}

/// People who open Studio from its icon never see the settings window, so tell them about updates.
pub async fn announce_update(paths: AppPaths, config: AppConfig) {
    if !config.auto_check_updates {
        return;
    }
    let Ok(info) = updater::check_for_updates().await else {
        return;
    };
    let marker = paths.cache_dir.join("update-notified");
    let a_day = Duration::from_secs(24 * 60 * 60);
    if info.update_available && updater::should_announce(&marker, &info.tag_name, a_day) {
        notify(
            &tf("Linblox Studio {} is available", &[&info.tag_name]),
            &t("Open the settings and press Update Now."),
        );
    }
}
