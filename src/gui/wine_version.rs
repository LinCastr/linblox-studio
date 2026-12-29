//! Updating the patched Wine, and going back when a new one causes trouble.

use super::{
    finish_task_error, make_progress_cb, show_toast, update_ui, AppWindow, SharedGuiState,
};
use crate::bootstrap::build_http_client;
use crate::i18n::{error, t, tf};
use crate::paths::AppPaths;
use crate::wine::{kombucha_tags, previous_kombucha, update_kombucha};
use slint::ComponentHandle;
use std::sync::Arc;
use tokio::runtime::Runtime;

pub fn wire(ui: &AppWindow, rt: &Arc<Runtime>, shared: &Arc<SharedGuiState>) {
    refresh(ui, &shared.paths);

    ui.on_previous_wine({
        let (weak, paths) = (ui.as_weak(), shared.paths.clone());
        move || {
            let Some(w) = weak.upgrade() else { return };
            match previous_kombucha(&paths) {
                Ok(tag) => show_toast(&w, &tf("Wine {} will be used from now on.", &[&tag]), false),
                Err(e) => show_toast(&w, &error(&e), true),
            }
            refresh(&w, &paths);
        }
    });
    ui.on_update_wine({
        let (weak, rt, paths) = (ui.as_weak(), rt.clone(), shared.paths.clone());
        move || {
            let Some(w) = weak.upgrade() else { return };
            w.set_busy(true);
            w.set_progress_stage(t("Wine").into());
            w.set_progress_detail(t("Checking for a new version...").into());
            w.set_progress_value(0.05);
            let (weak, paths) = (weak.clone(), paths.clone());
            rt.spawn(async move {
                let progress = make_progress_cb(weak.clone());
                let result =
                    async { update_kombucha(&build_http_client()?, &paths, Some(progress)).await };
                let message = match result.await {
                    Ok(Some(tag)) => tf("Wine {} will be used from now on.", &[&tag]),
                    Ok(None) => t("You already have the newest Wine."),
                    Err(e) => return finish_task_error(&weak, "Wine was not updated", &error(&e)),
                };
                update_ui(&weak, move |w| {
                    w.set_busy(false);
                    w.set_progress_stage(t("Ready").into());
                    w.set_progress_detail(message.as_str().into());
                    w.set_progress_value(1.0);
                    show_toast(&w, &message, false);
                    refresh(&w, &paths);
                });
            });
        }
    });
}

fn refresh(ui: &AppWindow, paths: &AppPaths) {
    let (current, previous) = kombucha_tags(paths);
    ui.set_wine_tag(current.unwrap_or_default().into());
    ui.set_previous_wine_tag(previous.unwrap_or_default().into());
}
