//! Keeps copies of the user's places and a record of what the AI changed, so nothing is lost for good.

use crate::paths::AppPaths;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use similar::{ChangeTag, TextDiff};
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CHECK_EVERY: Duration = Duration::from_secs(5);
/// Per game: the newest copies are kept, up to this many files and this many bytes.
const MAX_COPIES: usize = 30;
const MAX_COPY_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_CHANGES: usize = 300;

// ---------------------------------------------------------------- places

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceCopy {
    pub game: String,
    pub file: PathBuf,
    pub saved: SystemTime,
    pub bytes: u64,
}

fn places_dir(paths: &AppPaths) -> PathBuf {
    paths.data_dir.join("history").join("places")
}

/// Copies places while Studio is open: the one it opened from disk each time it is saved, and the
/// recovery files Studio writes every few minutes, which it deletes when it closes.
pub fn watch_places(paths: &AppPaths, opened: Option<&Path>) {
    static OPENED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    static STARTED: OnceLock<()> = OnceLock::new();

    if let Some(place) = opened.filter(|p| is_place(p) && p.is_file()) {
        OPENED.lock().unwrap().insert(place.to_path_buf());
    }
    if STARTED.set(()).is_err() {
        return;
    }
    let paths = paths.clone();
    std::thread::spawn(move || loop {
        let opened: Vec<PathBuf> = OPENED.lock().unwrap().iter().cloned().collect();
        if let Err(e) = keep_new_copies(&paths, &opened, SystemTime::now()) {
            tracing::warn!("Could not copy the place to the history: {e:#}");
        }
        std::thread::sleep(CHECK_EVERY);
    });
}

fn is_place(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rbxl") || ext.eq_ignore_ascii_case("rbxlx"))
}

fn keep_new_copies(paths: &AppPaths, opened: &[PathBuf], now: SystemTime) -> Result<usize> {
    let autosaves = paths
        .appdata_dir
        .join("Roblox")
        .join("RobloxStudio")
        .join("AutoSaves");
    let mut kept = 0;
    for place in fs::read_dir(autosaves)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .chain(opened.iter().cloned())
        .filter(|p| is_place(p))
    {
        // Studio may still be writing a file this new.
        let Ok(meta) = fs::metadata(&place) else {
            continue;
        };
        let saved = meta.modified()?;
        if now.duration_since(saved).unwrap_or_default() < Duration::from_secs(2) {
            continue;
        }
        let folder = places_dir(paths).join(game_name(&place));
        let extension = place.extension().unwrap_or_default().to_string_lossy();
        let copy = folder.join(format!("{}.{extension}", unix_ms(saved)));
        if copy.exists() || !is_complete(&place)? {
            continue;
        }
        fs::create_dir_all(&folder)?;
        let part = folder.join(format!("{}.part", std::process::id()));
        fs::copy(&place, &part)?;
        fs::rename(&part, &copy)?;
        remove_oldest(&folder)?;
        kept += 1;
    }
    Ok(kept)
}

/// `123_AutoRecovery_0.rbxl` and `123.rbxl` are the same game.
fn game_name(place: &Path) -> String {
    let stem = place.file_stem().unwrap_or_default().to_string_lossy();
    stem.split("_AutoRecovery_")
        .next()
        .unwrap_or(&stem)
        .to_string()
}

/// Both place formats end with this tag, so a file without it was cut short.
fn is_complete(place: &Path) -> Result<bool> {
    let mut file = fs::File::open(place)?;
    let start = file.metadata()?.len().saturating_sub(64);
    file.seek(SeekFrom::Start(start))?;
    let mut end = Vec::new();
    file.read_to_end(&mut end)?;
    Ok(end.windows(9).any(|w| w == b"</roblox>"))
}

fn copies_in(folder: &Path) -> Vec<PlaceCopy> {
    let game = folder
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut copies: Vec<PlaceCopy> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = entry.path();
            let ms: u64 = file.file_stem()?.to_str()?.parse().ok()?;
            is_place(&file).then_some(())?;
            Some(PlaceCopy {
                game: game.clone(),
                bytes: entry.metadata().ok()?.len(),
                saved: UNIX_EPOCH + Duration::from_millis(ms),
                file,
            })
        })
        .collect();
    copies.sort_by_key(|copy| std::cmp::Reverse(copy.saved));
    copies
}

fn remove_oldest(folder: &Path) -> Result<()> {
    let mut total = 0;
    for (i, copy) in copies_in(folder).into_iter().enumerate() {
        total += copy.bytes;
        if i >= MAX_COPIES || (i > 0 && total > MAX_COPY_BYTES) {
            fs::remove_file(copy.file)?;
        }
    }
    Ok(())
}

/// Every copy, newest first.
pub fn list_copies(paths: &AppPaths) -> Vec<PlaceCopy> {
    let mut copies: Vec<PlaceCopy> = fs::read_dir(places_dir(paths))
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|game| copies_in(&game.path()))
        .collect();
    copies.sort_by_key(|copy| std::cmp::Reverse(copy.saved));
    copies
}

/// Puts a copy next to the user's projects as a new file. The current game is never overwritten.
pub fn restore_copy(paths: &AppPaths, copy: &PlaceCopy) -> Result<PathBuf> {
    let extension = copy.file.extension().unwrap_or_default().to_string_lossy();
    let when = format_time(copy.saved).replace(':', "-");
    let target = paths
        .projects_dir
        .join(format!("{} (copy from {when}).{extension}", copy.game));
    if !target.exists() {
        fs::copy(&copy.file, &target)
            .with_context(|| format!("Could not create {}", target.display()))?;
    }
    Ok(target)
}

// ---------------------------------------------------------------- AI changes

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub time_ms: u64,
    pub action: String,
    pub path: String,
    /// Code that ran or properties that were set, when there is no script to compare.
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub class_name: String,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub undone: bool,
}

pub fn changes_the_game(action: &str) -> bool {
    !matches!(
        action,
        "get_tree"
            | "get_instance"
            | "find_instances"
            | "read_script"
            | "search_scripts"
            | "get_selection"
            | "set_selection"
            | "set_camera"
    )
}

pub fn touches_a_script(action: &str) -> bool {
    matches!(action, "write_script" | "patch_script" | "delete_instance")
}

pub fn leaves_a_script(action: &str, params: &Value) -> bool {
    matches!(action, "write_script" | "patch_script")
        || (action == "create_instance" && params.get("source").is_some())
}

impl Change {
    pub fn new(
        action: &str,
        params: &Value,
        answer: &Value,
        before: Option<&Value>,
        after: Option<&Value>,
    ) -> Self {
        let text = |value: Option<&Value>, key: &str| {
            value
                .and_then(|v| v.get(key))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let path = text(Some(answer), "path")
            .or_else(|| text(Some(answer), "deleted"))
            .or_else(|| text(Some(params), "path"))
            .unwrap_or_default();
        let (before_source, after_source) = (text(before, "source"), text(after, "source"));
        let detail = if before_source.is_some() || after_source.is_some() {
            String::new()
        } else if let Some(code) = text(Some(params), "code") {
            code
        } else {
            serde_json::to_string_pretty(params).unwrap_or_default()
        };
        Self {
            time_ms: unix_ms(SystemTime::now()),
            action: action.to_string(),
            path,
            detail,
            class_name: text(before.or(after), "class_name").unwrap_or_default(),
            before: before_source,
            after: after_source,
            undone: false,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undone && (self.before.is_some() || self.after.is_some())
    }

    /// The Studio command that brings the script back, given its source right now.
    pub fn undo_command(&self, now: Option<&str>) -> Result<(&'static str, Value)> {
        if !self.can_undo() {
            bail!("This change can't be undone from here. Use Undo in Studio.");
        }
        if now != self.after.as_deref() {
            bail!("This script changed again after that. Undo the newer change first.");
        }
        Ok(match &self.before {
            Some(source) => (
                "write_script",
                serde_json::json!({
                    "path": self.path,
                    "source": source,
                    "class_name": self.class_name,
                }),
            ),
            None => ("delete_instance", serde_json::json!({ "path": self.path })),
        })
    }

    pub fn diff(&self) -> Vec<DiffLine> {
        let (Some(before), Some(after)) = (
            self.before.as_deref().or(self.after.as_ref().map(|_| "")),
            self.after.as_deref().or(self.before.as_ref().map(|_| "")),
        ) else {
            return self
                .detail
                .lines()
                .map(|line| DiffLine::new(' ', line))
                .collect();
        };
        let diff = TextDiff::configure()
            .timeout(Duration::from_millis(500))
            .diff_lines(before, after);
        let mut lines = Vec::new();
        for (i, group) in diff.grouped_ops(3).iter().enumerate() {
            if i > 0 {
                lines.push(DiffLine::new('…', ""));
            }
            for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
                let kind = match change.tag() {
                    ChangeTag::Insert => '+',
                    ChangeTag::Delete => '-',
                    ChangeTag::Equal => ' ',
                };
                lines.push(DiffLine::new(kind, change.value().trim_end()));
            }
        }
        lines
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: char,
    pub text: String,
}

impl DiffLine {
    fn new(kind: char, text: &str) -> Self {
        Self {
            kind,
            text: text.to_string(),
        }
    }
}

fn changes_dir(paths: &AppPaths) -> PathBuf {
    paths.data_dir.join("history").join("changes")
}

pub fn record_change(paths: &AppPaths, change: &Change) -> Result<()> {
    let dir = changes_dir(paths);
    fs::create_dir_all(&dir)?;
    let json = serde_json::to_string(change)?;
    // Two changes can land in the same millisecond.
    let file = (0..)
        .map(|n| dir.join(format!("{:015}-{n}.json", change.time_ms)))
        .find(|file| !file.exists())
        .context("no free file name")?;
    fs::write(file, json)?;

    let mut files = change_files(paths);
    while files.len() > MAX_CHANGES {
        if let Some(oldest) = files.pop() {
            fs::remove_file(oldest)?;
        }
    }
    Ok(())
}

/// Newest first.
fn change_files(paths: &AppPaths) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(changes_dir(paths))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files.reverse();
    files
}

pub fn list_changes(paths: &AppPaths) -> Vec<(PathBuf, Change)> {
    change_files(paths)
        .into_iter()
        .filter_map(|file| Some((file.clone(), read_change(&file).ok()?)))
        .collect()
}

pub fn read_change(file: &Path) -> Result<Change> {
    Ok(serde_json::from_str(&fs::read_to_string(file)?)?)
}

pub fn mark_undone(file: &Path) -> Result<()> {
    let mut change = read_change(file)?;
    change.undone = true;
    fs::write(file, serde_json::to_string(&change)?)?;
    Ok(())
}

// ---------------------------------------------------------------- time

fn unix_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Local time, like `2026-12-29 15:33`.
pub fn format_time(time: SystemTime) -> String {
    let seconds = (unix_ms(time) / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&seconds, &mut tm) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_paths(name: &str) -> (PathBuf, AppPaths) {
        let dir =
            std::env::temp_dir().join(format!("linblox_history_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut paths = AppPaths::resolve().unwrap();
        paths.data_dir = dir.join("data");
        paths.appdata_dir = dir.join("appdata");
        paths.projects_dir = dir.join("projects");
        fs::create_dir_all(&paths.projects_dir).unwrap();
        fs::create_dir_all(paths.appdata_dir.join("Roblox/RobloxStudio/AutoSaves")).unwrap();
        (dir, paths)
    }

    fn later() -> SystemTime {
        SystemTime::now() + Duration::from_secs(10)
    }

    #[test]
    fn studio_recovery_files_survive_studio_deleting_them() {
        let (dir, paths) = test_paths("autosave");
        let autosave = paths
            .appdata_dir
            .join("Roblox/RobloxStudio/AutoSaves/42_AutoRecovery_0.rbxl");
        fs::write(&autosave, "<roblox! one </roblox>").unwrap();

        assert_eq!(keep_new_copies(&paths, &[], SystemTime::now()).unwrap(), 0);
        assert_eq!(keep_new_copies(&paths, &[], later()).unwrap(), 1);
        assert_eq!(keep_new_copies(&paths, &[], later()).unwrap(), 0);
        fs::remove_file(&autosave).unwrap();

        let copies = list_copies(&paths);
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].game, "42");
        let restored = restore_copy(&paths, &copies[0]).unwrap();
        assert_eq!(
            fs::read_to_string(restored).unwrap(),
            "<roblox! one </roblox>"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_save_of_an_open_place_is_kept_and_the_original_is_never_touched() {
        let (dir, paths) = test_paths("saves");
        let place = paths.projects_dir.join("obby.rbxlx");
        for (i, text) in ["first</roblox>", "second</roblox>"].iter().enumerate() {
            fs::write(&place, text).unwrap();
            let when = SystemTime::now() - Duration::from_secs(100 - i as u64);
            fs::File::open(&place).unwrap().set_modified(when).unwrap();
            keep_new_copies(&paths, std::slice::from_ref(&place), later()).unwrap();
        }
        let copies = list_copies(&paths);
        assert_eq!(copies.len(), 2);
        assert_eq!(fs::read(&copies[0].file).unwrap(), b"second</roblox>");

        let restored = restore_copy(&paths, &copies[1]).unwrap();
        assert_ne!(restored, place);
        assert_eq!(fs::read(&place).unwrap(), b"second</roblox>");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn half_written_places_are_not_kept() {
        let (dir, paths) = test_paths("partial");
        let place = paths.projects_dir.join("obby.rbxl");
        fs::write(&place, "<roblox! cut sho").unwrap();
        assert_eq!(keep_new_copies(&paths, &[place], later()).unwrap(), 0);
        assert!(list_copies(&paths).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_copies_make_room_for_new_ones() {
        let (dir, paths) = test_paths("room");
        let folder = places_dir(&paths).join("42");
        fs::create_dir_all(&folder).unwrap();
        for i in 0..MAX_COPIES + 5 {
            fs::write(folder.join(format!("{}.rbxl", 1000 + i)), "x").unwrap();
        }
        remove_oldest(&folder).unwrap();
        let copies = list_copies(&paths);
        assert_eq!(copies.len(), MAX_COPIES);
        assert!(copies.last().unwrap().file.ends_with("1005.rbxl"));
        fs::remove_dir_all(dir).unwrap();
    }

    fn script(source: &str) -> Value {
        json!({ "class_name": "LocalScript", "source": source })
    }

    #[test]
    fn a_changed_script_can_be_compared_and_brought_back() {
        let change = Change::new(
            "patch_script",
            &json!({ "path": "StarterGui/Hud" }),
            &json!({ "path": "StarterGui/Hud" }),
            Some(&script("a\nb\nc\n")),
            Some(&script("a\nB\nc\n")),
        );
        let shown: Vec<String> = change
            .diff()
            .iter()
            .map(|l| format!("{}{}", l.kind, l.text))
            .collect();
        assert_eq!(shown, [" a", "-b", "+B", " c"]);

        let (action, params) = change.undo_command(Some("a\nB\nc\n")).unwrap();
        assert_eq!(action, "write_script");
        assert_eq!(params["source"], "a\nb\nc\n");
        assert_eq!(params["class_name"], "LocalScript");
        // The user kept working on it, so going back would lose their part.
        assert!(change.undo_command(Some("a\nB\nc\nmine\n")).is_err());
    }

    #[test]
    fn new_and_deleted_scripts_can_be_undone_too() {
        let created = Change::new(
            "write_script",
            &json!({ "path": "Workspace/New" }),
            &json!({ "path": "Workspace/New" }),
            None,
            Some(&script("x")),
        );
        assert_eq!(
            created.undo_command(Some("x")).unwrap().0,
            "delete_instance"
        );

        let deleted = Change::new(
            "delete_instance",
            &json!({ "path": "Workspace/Old" }),
            &json!({ "deleted": "Workspace/Old" }),
            Some(&script("y")),
            None,
        );
        assert_eq!(deleted.path, "Workspace/Old");
        assert_eq!(deleted.undo_command(None).unwrap().0, "write_script");
    }

    #[test]
    fn other_changes_show_what_ran() {
        let ran = Change::new(
            "run_luau",
            &json!({ "code": "print(1)\nprint(2)" }),
            &json!({}),
            None,
            None,
        );
        assert!(!ran.can_undo());
        assert_eq!(ran.diff().len(), 2);
        assert_eq!(ran.diff()[0].text, "print(1)");
    }

    #[test]
    fn changes_are_listed_newest_first_and_remember_being_undone() {
        let (dir, paths) = test_paths("changes");
        for n in 1..=3 {
            let change = Change {
                time_ms: 5,
                path: n.to_string(),
                before: Some(String::new()),
                ..Default::default()
            };
            record_change(&paths, &change).unwrap();
        }
        let changes = list_changes(&paths);
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[0].1.path, "3");
        mark_undone(&changes[0].0).unwrap();
        assert!(!list_changes(&paths)[0].1.can_undo());
        fs::remove_dir_all(dir).unwrap();
    }
}
