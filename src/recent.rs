//! The places and projects opened last, for the app icon's menu and the settings window.

use crate::paths::AppPaths;
use crate::rojo::{self, Source};
use anyhow::Result;
use std::fs;
use std::path::{Path, PathBuf};

const KEEP: usize = 8;

fn list_file(paths: &AppPaths) -> PathBuf {
    paths.data_dir.join("recent.json")
}

/// What to pass to `launch`, newest first. Places that were moved or deleted are left out.
pub fn list(paths: &AppPaths) -> Vec<String> {
    let saved: Vec<String> = fs::read_to_string(list_file(paths))
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    saved.into_iter().filter(|item| can_open(item)).collect()
}

fn can_open(item: &str) -> bool {
    let lower = item.to_lowercase();
    ((lower.ends_with(".rbxl") || lower.ends_with(".rbxlx")) && Path::new(item).is_file())
        || Source::parse(item).is_some()
}

/// The project being synced right now or, if there is none, the last one opened.
pub fn current_project(paths: &AppPaths) -> Option<Source> {
    let serving = rojo::serving_project(paths).map(Source::Local);
    serving.or_else(|| list(paths).iter().find_map(|item| Source::parse(item)))
}

/// Remembers a place, folder or link. Anything else, such as a login, is ignored.
pub fn remember(paths: &AppPaths, item: &str) -> Result<()> {
    let item = item.trim();
    if !can_open(item) {
        return Ok(());
    }
    // A path is only useful later if it does not depend on the current folder.
    let item = Path::new(item)
        .canonicalize()
        .map_or_else(|_| item.to_string(), |p| p.to_string_lossy().into_owned());
    let mut items = list(paths);
    items.retain(|old| *old != item);
    items.insert(0, item);
    items.truncate(KEEP);
    fs::write(list_file(paths), serde_json::to_string(&items)?)?;
    Ok(())
}

/// A short name for menus.
pub fn title(item: &str) -> String {
    match Source::parse(item) {
        Some(Source::GitHub { repo, .. }) => repo,
        Some(Source::Local(file)) => file
            .parent()
            .and_then(Path::file_name)
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        None => Path::new(item)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_what_was_opened_last_without_repeating() {
        let dir = std::env::temp_dir().join(format!("linblox_recent_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut paths = AppPaths::resolve().unwrap();
        paths.data_dir = dir.clone();
        let place = dir.join("My Obby.rbxl");
        fs::write(&place, "").unwrap();
        let place = place.canonicalize().unwrap().to_string_lossy().into_owned();
        let link = "https://github.com/someone/game";

        remember(&paths, &place).unwrap();
        remember(&paths, link).unwrap();
        remember(&paths, "roblox-studio-auth:?code=secret").unwrap();
        remember(&paths, &place).unwrap();
        assert_eq!(list(&paths), [place.clone(), link.to_string()]);
        assert_eq!(title(&place), "My Obby");
        assert_eq!(title(link), "game");

        fs::remove_file(&place).unwrap();
        assert_eq!(list(&paths), [link]);
        fs::remove_dir_all(dir).unwrap();
    }
}
