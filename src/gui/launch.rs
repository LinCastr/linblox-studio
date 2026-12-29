//! What the app icon shows: nothing when Studio is ready, a small progress window when it is not.

use super::LaunchWindow;
use crate::bootstrap::bootstrap_and_launch;
use crate::cdn::{ProgressCallback, ProgressEvent};
use crate::config::{AppConfig, InstallState};
use crate::i18n::{self, t, tf, window_language};
use crate::paths::AppPaths;
use anyhow::{anyhow, Result};
use slint::ComponentHandle;
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Runtime;

/// An installed Studio usually opens sooner than this, so the window never flashes by.
const SHOW_AFTER: Duration = Duration::from_millis(1500);

pub enum LaunchOutcome {
    Started(Child),
    OpenSettings,
    Closed,
}

/// Installs or updates Studio if needed and starts it, keeping the user informed on screen.
pub fn launch_with_window(
    rt: &Runtime,
    paths: &AppPaths,
    config: &AppConfig,
    args: &[String],
) -> Result<LaunchOutcome> {
    let ui = LaunchWindow::new().map_err(|e| anyhow!("Failed to create window: {e}"))?;
    let _ = slint::set_xdg_app_id("linblox-studio");
    let _ = slint::select_bundled_translation(window_language(&config.language));
    let installed = InstallState::load(paths)
        .installed_guid
        .is_some_and(|guid| paths.studio_exe(&guid).exists());
    ui.set_first_time(!installed);

    let outcome = Arc::new(Mutex::new(LaunchOutcome::Closed));
    ui.on_cancel({
        let weak = ui.as_weak();
        move || close(&weak)
    });
    ui.on_open_settings({
        let (weak, outcome) = (ui.as_weak(), outcome.clone());
        move || {
            *outcome.lock().unwrap() = LaunchOutcome::OpenSettings;
            close(&weak);
        }
    });
    ui.window().on_close_requested({
        let weak = ui.as_weak();
        move || {
            close(&weak);
            slint::CloseRequestResponse::HideWindow
        }
    });

    let show_timer = slint::Timer::default();
    show_timer.start(slint::TimerMode::SingleShot, SHOW_AFTER, {
        let (weak, outcome) = (ui.as_weak(), outcome.clone());
        move || {
            let started = matches!(*outcome.lock().unwrap(), LaunchOutcome::Started(_));
            if let (Some(w), false) = (weak.upgrade(), started) {
                let _ = w.show();
            }
        }
    });

    let on_progress: ProgressCallback = Arc::new({
        let weak = ui.as_weak();
        move |ev: ProgressEvent| {
            let _ = weak.upgrade_in_event_loop(move |w| {
                w.set_detail(format!("{}: {}", t(&ev.stage), ev.detail).into());
                w.set_progress(ev.fraction as f32);
            });
        }
    });

    let task = rt.spawn({
        let (paths, config, args) = (paths.clone(), config.clone(), args.to_vec());
        let (weak, outcome) = (ui.as_weak(), outcome.clone());
        async move {
            match bootstrap_and_launch(&paths, &config, &args, Some(on_progress)).await {
                Ok(child) => {
                    *outcome.lock().unwrap() = LaunchOutcome::Started(child);
                    let _ = slint::invoke_from_event_loop(move || close(&weak));
                }
                Err(e) => {
                    tracing::error!("Launch failed: {e:#}");
                    let message = describe(&e);
                    let _ = weak.upgrade_in_event_loop(move |w| {
                        w.set_detail(message.into());
                        w.set_failed(true);
                        let _ = w.show();
                    });
                }
            }
        }
    });

    slint::run_event_loop_until_quit().map_err(|e| anyhow!("Window error: {e}"))?;
    task.abort();
    let result = std::mem::replace(&mut *outcome.lock().unwrap(), LaunchOutcome::Closed);
    Ok(result)
}

/// Hides the window and then ends the event loop. The compositor only learns that the window is gone
/// if the loop keeps running for a moment; quitting right away leaves it on screen.
fn close(window: &slint::Weak<LaunchWindow>) {
    if let Some(w) = window.upgrade() {
        let _ = w.hide();
    }
    slint::Timer::single_shot(Duration::from_millis(100), || {
        let _ = slint::quit_event_loop();
    });
}

/// Explains a failure in plain words when the cause is known, keeping the details for bug reports.
fn describe(error: &anyhow::Error) -> String {
    let offline = error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<reqwest::Error>())
        .any(|e| e.is_connect() || e.is_timeout());
    if offline {
        return tf(
            "Could not connect. Check your internet connection and try again.\n\nDetails: {}",
            &[error],
        );
    }
    i18n::error(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn connection_errors_are_explained_in_plain_words() {
        let failed = reqwest::get("http://127.0.0.1:1/").await.unwrap_err();
        let text = describe(&anyhow::Error::from(failed).context("Failed to reach Roblox"));
        assert!(
            text.starts_with("Could not connect. Check your internet"),
            "{text}"
        );
        assert!(text.contains("Failed to reach Roblox"), "{text}");
        assert_eq!(
            describe(&anyhow!("disk full").context("Extracting")),
            "Extracting: disk full"
        );
    }
}
