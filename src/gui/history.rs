//! Recent places, copies of games, what the AI changed, and the check before publishing.

use super::{
    open_like_the_icon, show_toast, update_ui, AppWindow, ChangeItem, CopyItem, DiffRow,
    FindingItem, ProblemItem, RecentItem, ScriptChangeItem, SharedGuiState,
};
use crate::bootstrap::build_http_client;
use crate::check::check_file;
use crate::compare::{compare_files, Comparison, ScriptChange};
use crate::game_test::Problem;
use crate::history::{self, Change};
use crate::i18n::{error, mark, t, tf};
use crate::mcp::{test_game, McpContext};
use crate::paths::AppPaths;
use crate::project_files::{self, ScriptEdit};
use crate::rojo::{self, Source};
use crate::{editor, recent};
use anyhow::{Context, Result};
use slint::{ComponentHandle, Model, ModelRc, VecModel, Weak};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tokio::runtime::Runtime;

const MAX_DIFF_LINES: usize = 1000;
const MAX_PLACES_SHOWN: usize = 6;
const MAX_OBJECTS_SHOWN: usize = 25;
const MAX_PROBLEMS: usize = 40;
const TEST_SECONDS: u64 = 15;

pub fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

pub fn wire(ui: &AppWindow, rt: &Arc<Runtime>, shared: &Arc<SharedGuiState>) {
    let paths = &shared.paths;
    refresh_recent(ui, paths);

    ui.on_open_recent({
        let weak = ui.as_weak();
        move |item| open_like_the_icon(&weak, &item)
    });
    ui.on_edit_scripts({
        let (weak, rt, paths) = (ui.as_weak(), rt.clone(), paths.clone());
        move |item| {
            let (weak, paths) = (weak.clone(), paths.clone());
            rt.spawn(async move {
                let result = edit_scripts(&paths, &item).await;
                report(&weak, result.map(|_| t("Opening your scripts.")));
            });
        }
    });
    ui.on_ws_edit_last_error({
        let (weak, rt, shared) = (ui.as_weak(), rt.clone(), shared.clone());
        move || {
            let (weak, shared) = (weak.clone(), shared.clone());
            rt.spawn(async move {
                let result = edit_last_error(&shared).await;
                report(&weak, result.map(|_| t("Opening the script.")));
            });
        }
    });

    ui.on_refresh_history({
        let (weak, paths) = (ui.as_weak(), paths.clone());
        move || {
            if let Some(w) = weak.upgrade() {
                refresh_history(&w, &paths);
            }
        }
    });
    ui.on_open_copy({
        let (weak, paths) = (ui.as_weak(), paths.clone());
        move |file| {
            let copy = history::list_copies(&paths)
                .into_iter()
                .find(|copy| copy.file == Path::new(file.as_str()))
                .context("This copy no longer exists");
            match copy.and_then(|copy| history::restore_copy(&paths, &copy)) {
                Ok(place) => open_like_the_icon(&weak, &place.to_string_lossy()),
                Err(e) => report(&weak, Err(e)),
            }
        }
    });
    ui.on_check_place({
        let (weak, rt) = (ui.as_weak(), rt.clone());
        move |file| start_check(&weak, &rt, PathBuf::from(file.as_str()))
    });
    ui.on_choose_check_file({
        let (weak, rt) = (ui.as_weak(), rt.clone());
        move || {
            let (weak, rt_inner) = (weak.clone(), rt.clone());
            rt.spawn(async move {
                let picked = rfd::AsyncFileDialog::new()
                    .set_title("Choose a Roblox place")
                    .add_filter("Roblox Places", &["rbxl", "rbxlx"])
                    .pick_file()
                    .await;
                if let Some(file) = picked {
                    start_check(&weak, &rt_inner, file.path().to_path_buf());
                }
            });
        }
    });
    ui.on_select_change({
        let weak = ui.as_weak();
        move |id| {
            let (Some(w), Ok(change)) = (weak.upgrade(), history::read_change(Path::new(&id)))
            else {
                return;
            };
            w.set_change_diff(diff_rows(&change));
            w.set_selected_change(id);
        }
    });
    ui.on_test_game({
        let (weak, rt, shared) = (ui.as_weak(), rt.clone(), shared.clone());
        move || start_test(&weak, &rt, &shared)
    });
    ui.on_open_problem({
        let (weak, paths) = (ui.as_weak(), paths.clone());
        move |file, line| {
            let project = recent::current_project(&paths).context("Open the project again first");
            let result = project.and_then(|p| editor::open_line(&paths, &p, &file, line));
            report(&weak, result.map(|_| t("Opening the script.")));
        }
    });
    let compared: Arc<Mutex<Vec<ScriptChange>>> = Arc::default();
    ui.on_compare_copies({
        let (weak, rt, paths) = (ui.as_weak(), rt.clone(), paths.clone());
        let compared = compared.clone();
        move |first, second| start_comparison(&weak, &rt, &paths, &compared, [&first, &second])
    });
    ui.on_select_script({
        let (weak, compared) = (ui.as_weak(), compared.clone());
        move |index| {
            let script = nth(&compared, index);
            if let (Some(w), Some(script)) = (weak.upgrade(), script) {
                w.set_compared_diff(diff_rows(&as_change(&script)));
                w.set_selected_script(index);
            }
        }
    });
    ui.on_recover_script({
        let (weak, rt, shared) = (ui.as_weak(), rt.clone(), shared.clone());
        move |index| {
            let Some(script) = nth(&compared, index) else {
                return;
            };
            let (weak, shared) = (weak.clone(), shared.clone());
            rt.spawn(async move {
                let result = recover_script(&shared, &script).await;
                let paths = shared.paths.clone();
                update_ui(&weak, move |w| refresh_history(&w, &paths));
                report(
                    &weak,
                    result.map(|_| tf("{} was put in the game open in Studio.", &[&script.path])),
                );
            });
        }
    });
    ui.on_undo_change({
        let (weak, rt, shared) = (ui.as_weak(), rt.clone(), shared.clone());
        move |id| {
            let (weak, shared) = (weak.clone(), shared.clone());
            rt.spawn(async move {
                let result = undo_change(&shared, Path::new(id.as_str())).await;
                let paths = shared.paths.clone();
                update_ui(&weak, move |w| refresh_history(&w, &paths));
                report(
                    &weak,
                    result.map(|path| tf("{} is back as it was.", &[&path])),
                );
            });
        }
    });
}

pub fn report(weak: &Weak<AppWindow>, result: Result<String>) {
    update_ui(weak, move |w| match result {
        Ok(message) => show_toast(&w, &message, false),
        Err(e) => show_toast(&w, &error(&e), true),
    });
}

fn diff_rows(change: &Change) -> ModelRc<DiffRow> {
    let lines = change.diff().into_iter().take(MAX_DIFF_LINES);
    model(
        lines
            .map(|line| DiffRow {
                kind: line.kind.to_string().into(),
                text: line.text.replace('\t', "    ").into(),
            })
            .collect(),
    )
}

fn refresh_recent(ui: &AppWindow, paths: &AppPaths) {
    let items = recent::list(paths);
    ui.set_recent_items(model(
        items
            .iter()
            .take(5)
            .map(|item| RecentItem {
                title: recent::title(item).into(),
                is_project: Source::parse(item).is_some(),
                item: item.into(),
            })
            .collect(),
    ));
}

/// Studio names recovery files of online games after their number.
fn game_label(game: &str) -> String {
    if !game.is_empty() && game.chars().all(|c| c.is_ascii_digit()) {
        tf("Online game {}", &[&game])
    } else {
        game.to_string()
    }
}

fn size_label(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn action_label(action: &str) -> &'static str {
    match action {
        "write_script" => mark("Wrote a script"),
        "recover_script" => mark("Recovered from a copy"),
        "patch_script" => mark("Edited a script"),
        "create_instance" => mark("Created an object"),
        "delete_instance" => mark("Deleted an object"),
        "set_properties" => mark("Changed properties"),
        "clone_instance" => mark("Copied an object"),
        "move_instance" => mark("Moved an object"),
        "set_lighting" => mark("Changed the lighting"),
        "insert_asset" => mark("Inserted an asset"),
        "run_luau" => mark("Ran code"),
        "undo" => mark("Undid a change"),
        "redo" => mark("Redid a change"),
        _ => mark("Other change"),
    }
}

fn change_item(file: &Path, change: &Change) -> ChangeItem {
    let is_script = change.before.is_some() || change.after.is_some();
    let lines = if is_script { change.diff() } else { Vec::new() };
    let count = |kind| lines.iter().filter(|line| line.kind == kind).count() as i32;
    ChangeItem {
        id: file.to_string_lossy().as_ref().into(),
        title: t(action_label(&change.action)).into(),
        path: change.path.as_str().into(),
        when: history::format_time(UNIX_EPOCH + Duration::from_millis(change.time_ms)).into(),
        added: count('+'),
        removed: count('-'),
        can_undo: change.can_undo(),
        undone: change.undone,
    }
}

/// Lists are replaced only when they change, so a refresh never moves what the user is reading.
fn refresh_history(ui: &AppWindow, paths: &AppPaths) {
    let copies: Vec<_> = history::list_copies(paths)
        .iter()
        .map(|copy| CopyItem {
            game: game_label(&copy.game).into(),
            details: format!(
                "{} · {}",
                history::format_time(copy.saved),
                size_label(copy.bytes)
            )
            .into(),
            file: copy.file.to_string_lossy().as_ref().into(),
        })
        .collect();
    if !ui.get_place_copies().iter().eq(copies.iter().cloned()) {
        ui.set_place_copies(model(copies));
    }
    let changes: Vec<_> = history::list_changes(paths)
        .iter()
        .take(100)
        .map(|(file, change)| change_item(file, change))
        .collect();
    if !ui.get_ai_changes().iter().eq(changes.iter().cloned()) {
        ui.set_ai_changes(model(changes));
    }
    let selected = ui.get_selected_change();
    if !ui.get_ai_changes().iter().any(|item| item.id == selected) {
        ui.set_selected_change("".into());
    }
}

fn start_check(weak: &Weak<AppWindow>, rt: &Arc<Runtime>, place: PathBuf) {
    update_ui(weak, |w| w.set_checking(true));
    let weak = weak.clone();
    rt.spawn_blocking(move || {
        let result = check_file(&place);
        update_ui(&weak, move |w| {
            w.set_checking(false);
            let report = match result {
                Ok(report) => report,
                Err(e) => return show_toast(&w, &error(&e), true),
            };
            let verdict = match report.findings.len() {
                0 => t("No common problems found."),
                1 => t("1 thing to look at."),
                n => tf("{} things to look at.", &[&n]),
            };
            w.set_check_summary(
                format!(
                    "{verdict} {}",
                    tf("{} parts, {} scripts.", &[&report.parts, &report.scripts])
                )
                .into(),
            );
            w.set_check_findings(model(
                report
                    .findings
                    .iter()
                    .map(|finding| {
                        let mut places: Vec<String> = finding
                            .places
                            .iter()
                            .take(MAX_PLACES_SHOWN)
                            .cloned()
                            .collect();
                        if finding.places.len() > MAX_PLACES_SHOWN {
                            let more = finding.places.len() - MAX_PLACES_SHOWN;
                            places.push(tf("and {} more", &[&more]));
                        }
                        FindingItem {
                            serious: finding.problem.is_serious(),
                            title: t(finding.problem.title()).into(),
                            advice: t(finding.problem.advice()).into(),
                            places: places.join("\n").into(),
                        }
                    })
                    .collect(),
            ));
        });
    });
}

async fn studio(
    shared: &SharedGuiState,
    action: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let answer = shared
        .bridge
        .execute_studio_rpc(action.to_string(), params, Duration::from_secs(10))
        .await
        .map_err(|e| error(&e))?;
    if answer.ok {
        Ok(answer.data)
    } else {
        Err(answer
            .error
            .unwrap_or_else(|| "Studio did not answer".to_string()))
    }
}

fn start_test(weak: &Weak<AppWindow>, rt: &Arc<Runtime>, shared: &Arc<SharedGuiState>) {
    update_ui(weak, |w| {
        w.set_testing(true);
        w.set_test_summary("".into());
        w.set_problems(model(Vec::new()));
    });
    let (weak, shared) = (weak.clone(), shared.clone());
    rt.spawn(async move {
        let config = shared.config.lock().unwrap().clone();
        let result = match McpContext::new(&shared.paths, &config) {
            Ok(ctx) => test_game(&ctx, TEST_SECONDS).await,
            Err(e) => Err(format!("{e:#}")),
        };
        update_ui(&weak, move |w| {
            w.set_testing(false);
            let problems = match result {
                Ok(problems) => problems,
                Err(e) => return show_toast(&w, &error(&anyhow::anyhow!(e)), true),
            };
            let errors = problems.iter().filter(|p| p.is_error).count();
            w.set_test_summary(
                match (errors, problems.len() - errors) {
                    (0, 0) => t("No errors appeared."),
                    (errors, warnings) => tf("Errors: {}. Warnings: {}.", &[&errors, &warnings]),
                }
                .into(),
            );
            w.set_problems(model(
                problems
                    .iter()
                    .take(MAX_PROBLEMS)
                    .map(problem_item)
                    .collect(),
            ));
        });
    });
}

fn problem_item(problem: &Problem) -> ProblemItem {
    let mut details = Vec::new();
    if let (Some(file), Some(line)) = (&problem.file, problem.line) {
        details.push(tf("{}, line {}", &[file, &line]));
    }
    if problem.times > 1 {
        details.push(tf("{} times", &[&problem.times]));
    }
    ProblemItem {
        is_error: problem.is_error,
        message: problem.message.as_str().into(),
        details: details.join(" · ").into(),
        file: problem.file.as_deref().unwrap_or_default().into(),
        line: problem.line.unwrap_or(1) as i32,
    }
}

fn nth(scripts: &Mutex<Vec<ScriptChange>>, index: i32) -> Option<ScriptChange> {
    let scripts = scripts.lock().unwrap();
    scripts.get(usize::try_from(index).ok()?).cloned()
}

fn as_change(script: &ScriptChange) -> Change {
    Change {
        path: script.path.clone(),
        class_name: script.class_name.clone(),
        before: script.before.clone(),
        after: script.after.clone(),
        ..Change::default()
    }
}

fn start_comparison(
    weak: &Weak<AppWindow>,
    rt: &Arc<Runtime>,
    paths: &AppPaths,
    compared: &Arc<Mutex<Vec<ScriptChange>>>,
    chosen: [&str; 2],
) {
    let copies = history::list_copies(paths);
    let mut chosen: Vec<_> = copies
        .into_iter()
        .filter(|copy| chosen.iter().any(|file| copy.file == Path::new(file)))
        .collect();
    chosen.sort_by_key(|copy| copy.saved);
    let Ok([old, new]) = <[_; 2]>::try_from(chosen) else {
        return report(weak, Err(anyhow::anyhow!("This copy no longer exists")));
    };
    let (weak, compared) = (weak.clone(), compared.clone());
    rt.spawn_blocking(move || {
        let result = compare_files(&old.file, &new.file);
        update_ui(&weak, move |w| {
            let result = match result {
                Ok(result) => result,
                Err(e) => return show_toast(&w, &error(&e), true),
            };
            w.set_selected_script(-1);
            w.set_compare_summary(
                tf(
                    "From {} to {}. Scripts: {}. New objects: {}. Removed objects: {}. Objects with other properties: {}.",
                    &[
                        &history::format_time(old.saved),
                        &history::format_time(new.saved),
                        &result.scripts.len(),
                        &result.added.len(),
                        &result.removed.len(),
                        &result.changed.len(),
                    ],
                )
                .into(),
            );
            w.set_compared_objects(objects_text(&result).into());
            w.set_compared_scripts(model(result.scripts.iter().map(script_item).collect()));
            *compared.lock().unwrap() = result.scripts;
        });
    });
}

fn script_item(script: &ScriptChange) -> ScriptChangeItem {
    let lines = as_change(script).diff();
    let count = |kind| lines.iter().filter(|line| line.kind == kind).count() as i32;
    let details = match (&script.before, &script.after) {
        (None, _) => t("New script"),
        (_, None) => t("Removed script"),
        _ => t("Changed script"),
    };
    ScriptChangeItem {
        path: script.path.as_str().into(),
        details: details.into(),
        added: count('+'),
        removed: count('-'),
        can_recover: script.before.is_some() && !script.has_twin,
    }
}

fn objects_text(result: &Comparison) -> String {
    let inside = |(path, count): &(String, usize)| match count {
        0 => path.clone(),
        n => format!("{path} (+{n})"),
    };
    let groups = [
        (t("New objects"), result.added.iter().map(inside).collect()),
        (
            t("Removed objects"),
            result.removed.iter().map(inside).collect(),
        ),
        (
            t("Objects with other properties"),
            result
                .changed
                .iter()
                .map(|(path, names)| format!("{path}: {}", names.join(", ")))
                .collect::<Vec<_>>(),
        ),
    ];
    let mut text = Vec::new();
    for (title, lines) in groups {
        if lines.is_empty() {
            continue;
        }
        text.push(format!("{title}:"));
        text.extend(
            lines
                .iter()
                .take(MAX_OBJECTS_SHOWN)
                .map(|line| format!("  {line}")),
        );
        if lines.len() > MAX_OBJECTS_SHOWN {
            text.push(format!(
                "  {}",
                tf("and {} more", &[&(lines.len() - MAX_OBJECTS_SHOWN)])
            ));
        }
    }
    text.join("\n")
}

/// Puts the older version of a script in the open game. It is recorded like any other change, so it
/// can be undone.
async fn recover_script(shared: &SharedGuiState, script: &ScriptChange) -> Result<()> {
    let source = script
        .before
        .as_deref()
        .context("There is no older version")?;
    let path = serde_json::json!({ "path": script.path });
    let now = match studio(shared, "read_script", path).await {
        Ok(now) => Some(now),
        Err(e) if e.contains("not found") => None,
        Err(e) => anyhow::bail!(e),
    };
    let params = serde_json::json!({
        "path": script.path,
        "source": source,
        "class_name": script.class_name,
    });
    let answer = studio(shared, "write_script", params.clone())
        .await
        .map_err(anyhow::Error::msg)?;
    let after = serde_json::json!({ "source": source, "class_name": script.class_name });
    let change = Change::new(
        "recover_script",
        &params,
        &answer,
        now.as_ref(),
        Some(&after),
    );
    history::record_change(&shared.paths, &change)?;
    let edit = ScriptEdit {
        path: &change.path,
        class_name: &change.class_name,
        before: change.before.as_deref(),
        after: change.after.as_deref(),
    };
    project_files::mirror(&shared.paths, edit, |action, params| {
        studio(shared, action, params)
    })
    .await;
    Ok(())
}

async fn undo_change(shared: &SharedGuiState, file: &Path) -> Result<String> {
    let change = history::read_change(file)?;
    let path = serde_json::json!({ "path": change.path });
    let now = match studio(shared, "read_script", path).await {
        Ok(script) => script["source"].as_str().map(str::to_string),
        Err(e) if e.contains("not found") => None,
        Err(e) => anyhow::bail!(e),
    };
    let (action, params) = change.undo_command(now.as_deref())?;
    studio(shared, action, params)
        .await
        .map_err(anyhow::Error::msg)?;
    history::mark_undone(file)?;
    let edit = ScriptEdit {
        path: &change.path,
        class_name: &change.class_name,
        before: change.after.as_deref(),
        after: change.before.as_deref(),
    };
    project_files::mirror(&shared.paths, edit, |action, params| {
        studio(shared, action, params)
    })
    .await;
    Ok(change.path)
}

async fn edit_scripts(paths: &AppPaths, item: &str) -> Result<()> {
    let source = Source::parse(item).context("This is not a Rojo project")?;
    rojo::ensure_installed(&build_http_client()?, paths).await?;
    editor::open_project(paths, &source)
}

async fn edit_last_error(shared: &SharedGuiState) -> Result<()> {
    let error = shared
        .bridge
        .recent_studio_logs(500, Some("error"))
        .pop()
        .context("Studio reported no errors")?;
    let source = recent::list(&shared.paths)
        .iter()
        .find_map(|item| Source::parse(item))
        .context("Open a project from GitHub or a folder first")?;
    rojo::ensure_installed(&build_http_client()?, &shared.paths).await?;
    editor::open_error(&shared.paths, &source, &error.message)
}
