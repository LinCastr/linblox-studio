//! Creating projects, sending them to GitHub and drafting update notes.

use super::{
    copy_text_to_clipboard,
    history::{model, report},
    open_like_the_icon, show_toast, update_ui, AppWindow, ProjectFileItem, SharedGuiState,
};
use crate::git::{self, Kind, Status};
use crate::i18n::{t, tf};
use crate::new_project::{self, Template};
use crate::paths::AppPaths;
use crate::recent;
use crate::rojo::Source;
use anyhow::{Context, Result};
use slint::{ComponentHandle, Model, SharedString, Weak};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::runtime::Runtime;

pub fn wire(ui: &AppWindow, rt: &Arc<Runtime>, shared: &Arc<SharedGuiState>) {
    let paths = &shared.paths;
    ui.set_project_templates(model(
        Template::ALL
            .iter()
            .map(|template| t(template.label()).into())
            .collect(),
    ));

    ui.on_create_project({
        let (weak, paths) = (ui.as_weak(), paths.clone());
        move |name, template| {
            let template = usize::try_from(template)
                .ok()
                .and_then(|i| Template::ALL.get(i));
            match new_project::create(&paths, &name, *template.unwrap_or(&Template::Blank)) {
                Ok(folder) => {
                    let folder = folder.to_string_lossy();
                    if let Err(e) = recent::remember(&paths, &folder) {
                        tracing::warn!("Could not remember the new project: {e:#}");
                    }
                    if let Some(w) = weak.upgrade() {
                        w.set_project_index(0);
                        w.invoke_refresh_project();
                    }
                    open_like_the_icon(&weak, &folder);
                }
                Err(e) => report(&weak, Err(e)),
            }
        }
    });
    ui.on_refresh_project({
        let (weak, rt, paths) = (ui.as_weak(), rt.clone(), paths.clone());
        move || refresh(&weak, &rt, &paths)
    });
    ui.on_send_project({
        let (weak, rt, paths) = (ui.as_weak(), rt.clone(), paths.clone());
        move |message| {
            work(&weak, &rt, &paths, move |folder| {
                git::send(&folder, &message)?;
                Ok(t("Your changes are on GitHub."))
            });
        }
    });
    ui.on_publish_project({
        let (weak, rt, paths) = (ui.as_weak(), rt.clone(), paths.clone());
        move || {
            work(&weak, &rt, &paths, |folder| {
                let link = git::publish(&folder)?;
                Ok(tf("Private repository created: {}", &[&link]))
            });
        }
    });
    ui.on_draft_notes({
        let (weak, paths) = (ui.as_weak(), paths.clone());
        move || {
            let Some(w) = weak.upgrade() else { return };
            let notes = selected(&w, &paths).and_then(|folder| git::update_notes(&folder));
            match notes {
                Ok(notes) => w.set_update_notes(notes.into()),
                Err(e) => report(&weak, Err(e)),
            }
        }
    });
    ui.on_copy_notes({
        let weak = ui.as_weak();
        move |notes| {
            let Some(w) = weak.upgrade() else { return };
            if copy_text_to_clipboard(&notes) {
                show_toast(&w, "Copied.", false);
            } else {
                show_toast(
                    &w,
                    "Clipboard tool not found (install wl-clipboard or xclip).",
                    true,
                );
            }
        }
    });
}

/// Projects opened lately, newest first. The list on screen has the same order.
fn projects(paths: &AppPaths) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for item in recent::list(paths) {
        let Some(source) = Source::parse(&item) else {
            continue;
        };
        let folder = source.folder(paths);
        if folder.is_dir() && !found.iter().any(|(_, other)| *other == folder) {
            found.push((recent::title(&item), folder));
        }
    }
    found
}

fn selected(ui: &AppWindow, paths: &AppPaths) -> Result<PathBuf> {
    // The list may have changed since it was drawn, so the choice is found by its name.
    let titles = ui.get_project_titles();
    let index = usize::try_from(ui.get_project_index()).unwrap_or(0);
    let title = titles.row_data(index).unwrap_or_default();
    let mut projects = projects(paths).into_iter();
    projects
        .find(|(name, _)| *name == title.as_str())
        .map(|(_, folder)| folder)
        .context("Choose a project first")
}

fn refresh(weak: &Weak<AppWindow>, rt: &Arc<Runtime>, paths: &AppPaths) {
    let Some(w) = weak.upgrade() else { return };
    let before = w
        .get_project_titles()
        .row_data(usize::try_from(w.get_project_index()).unwrap_or(0));
    let titles: Vec<SharedString> = projects(paths)
        .into_iter()
        .map(|(title, _)| title.into())
        .collect();
    if !w.get_project_titles().iter().eq(titles.iter().cloned()) {
        let index = titles
            .iter()
            .position(|title| Some(title) == before.as_ref());
        w.set_project_titles(model(titles));
        w.set_project_index(index.unwrap_or(0) as i32);
    }
    let Ok(folder) = selected(&w, paths) else {
        w.set_project_files(model(Vec::new()));
        w.set_project_status("".into());
        w.set_project_can_send(false);
        w.set_project_can_publish(false);
        return;
    };
    let (weak, paths) = (weak.clone(), paths.clone());
    rt.spawn_blocking(move || {
        let status = git::status(&folder);
        update_ui(&weak, move |w| {
            // Another project may have been chosen while git was working.
            if selected(&w, &paths).ok().as_ref() == Some(&folder) {
                show(&w, status);
            }
        });
    });
}

fn show(ui: &AppWindow, status: Result<Option<Status>>) {
    let status = match status {
        Ok(status) => status,
        Err(e) => {
            ui.set_project_status(crate::i18n::error(&e).into());
            ui.set_project_can_send(false);
            ui.set_project_can_publish(false);
            return ui.set_project_files(model(Vec::new()));
        }
    };
    let has_remote = status.as_ref().is_some_and(|status| status.has_remote);
    let status = status.unwrap_or_default();
    let count = status.files.len();
    let text = match (has_remote, count, status.unsent) {
        (false, ..) => t("This project is only on this computer. The button creates a private repository in your GitHub account and sends it there."),
        (true, 0, 0) => t("Everything here is already on GitHub."),
        (true, 0, _) => t("Your last changes are saved here but not on GitHub yet. Press Send to try again."),
        (true, 1, _) => t("1 file changed."),
        (true, n, _) => tf("{} files changed.", &[&n]),
    };
    ui.set_project_status(text.into());
    ui.set_project_can_send(has_remote && (count > 0 || status.unsent > 0));
    ui.set_project_can_publish(!has_remote);
    let files: Vec<ProjectFileItem> = status
        .files
        .into_iter()
        .map(|(kind, path)| ProjectFileItem {
            kind: match kind {
                Kind::New => "+",
                Kind::Changed => "~",
                Kind::Deleted => "-",
            }
            .into(),
            path: path.into(),
        })
        .collect();
    if !ui.get_project_files().iter().eq(files.iter().cloned()) {
        ui.set_project_files(model(files));
    }
}

/// Runs something slow with the chosen project and shows how it went.
fn work(
    weak: &Weak<AppWindow>,
    rt: &Arc<Runtime>,
    paths: &AppPaths,
    task: impl FnOnce(PathBuf) -> Result<String> + Send + 'static,
) {
    let Some(w) = weak.upgrade() else { return };
    let folder = match selected(&w, paths) {
        Ok(folder) => folder,
        Err(e) => return report(weak, Err(e)),
    };
    w.set_project_working(true);
    let weak = weak.clone();
    rt.spawn_blocking(move || {
        let result = task(folder);
        let done = result.is_ok();
        update_ui(&weak, move |w| {
            w.set_project_working(false);
            if done {
                w.set_project_message("".into());
            }
            w.invoke_refresh_project();
        });
        report(&weak, result);
    });
}
