//! Opens a project's scripts in VS Code, or an editor based on it, ready to complete Roblox code.

use crate::paths::AppPaths;
use crate::rojo::{self, Source};
use anyhow::{Context, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// They share the same workspace files and command line.
const EDITORS: [&str; 4] = ["code", "cursor", "codium", "code-oss"];

pub fn find_editor() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    EDITORS
        .iter()
        .flat_map(|editor| dirs.iter().map(move |dir| dir.join(editor)))
        .find(|program| program.is_file())
}

fn workspace_contents(folder: &Path, project: &Path, rojo: &Path) -> Value {
    let project = project.file_name().unwrap_or_default().to_string_lossy();
    json!({
        "folders": [{ "path": folder }],
        "settings": {
            "luau-lsp.platform.type": "roblox",
            "luau-lsp.sourcemap.enabled": true,
            "luau-lsp.sourcemap.autogenerate": true,
            "luau-lsp.sourcemap.rojoPath": rojo,
            "luau-lsp.sourcemap.rojoProjectFile": project,
        },
        "extensions": { "recommendations": ["JohnnyMorganz.luau-lsp"] },
    })
}

/// Writes the editor's settings next to the project, so nothing in the repository changes.
fn prepare_workspace(paths: &AppPaths, source: &Source) -> Result<PathBuf> {
    let project = source.project_file(paths)?;
    let folder = source.folder(paths);
    let workspace = source.place_file(paths).with_extension("code-workspace");
    if !workspace.exists() {
        let contents = workspace_contents(&folder, &project, &rojo::program(paths));
        fs::write(&workspace, serde_json::to_string_pretty(&contents)?)?;
    }
    ignore_sourcemap(&folder)?;
    Ok(workspace)
}

/// The Luau extension writes this file into the project. Git's private list keeps it out of commits
/// without touching the `.gitignore` everyone shares.
fn ignore_sourcemap(folder: &Path) -> Result<()> {
    let info = folder.join(".git").join("info");
    if !info.is_dir() {
        return Ok(());
    }
    let exclude = info.join("exclude");
    let mut rules = fs::read_to_string(&exclude).unwrap_or_default();
    if !rules.lines().any(|line| line == "sourcemap.json") {
        if !rules.is_empty() && !rules.ends_with('\n') {
            rules.push('\n');
        }
        rules.push_str("sourcemap.json\n");
        fs::write(exclude, rules)?;
    }
    Ok(())
}

fn open(args: &[&str]) -> Result<()> {
    let editor = find_editor()
        .context("No code editor found. Install Visual Studio Code or VSCodium and try again.")?;
    Command::new(editor)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Could not open the editor")?;
    Ok(())
}

pub fn open_project(paths: &AppPaths, source: &Source) -> Result<()> {
    let workspace = prepare_workspace(paths, source)?;
    open(&[&workspace.to_string_lossy()])
}

/// Opens the file and line that a Studio error like `ServerScriptService.Main:12: ...` talks about.
pub fn open_error(paths: &AppPaths, source: &Source, message: &str) -> Result<()> {
    let project = source.project_file(paths)?;
    let sourcemap = rojo::sourcemap(paths, &project)?;
    let (script, line) = find_script(&sourcemap, message)
        .context("This error does not come from a script of this project")?;
    open_line(paths, source, &script, line as i32)
}

/// Opens a file of the project, given relative to its folder.
pub fn open_line(paths: &AppPaths, source: &Source, file: &str, line: i32) -> Result<()> {
    let target = format!("{}:{line}", source.folder(paths).join(file).display());
    let workspace = prepare_workspace(paths, source)?;
    open(&[&workspace.to_string_lossy(), "--goto", &target])
}

/// The file and line of the project that a message from Studio talks about.
pub fn find_script(sourcemap: &Value, message: &str) -> Option<(String, u32)> {
    // While playing, client scripts run from copies inside the player.
    let places = [
        (
            r"\bPlayers\.[^.]+\.PlayerScripts\.",
            "StarterPlayer.StarterPlayerScripts.",
        ),
        (r"\bPlayers\.[^.]+\.PlayerGui\.", "StarterGui."),
        (r"\bPlayers\.[^.]+\.Backpack\.", "StarterPack."),
        (
            r"\bWorkspace\.[^.]+\.",
            "StarterPlayer.StarterCharacterScripts.",
        ),
    ];
    find_exact(sourcemap, message).or_else(|| {
        places.iter().find_map(|(copy, original)| {
            let moved = Regex::new(copy).ok()?.replace_all(message, *original);
            find_exact(sourcemap, &moved)
        })
    })
}

/// Names can contain dots and spaces, so every script is tried instead of splitting the message.
fn find_exact(sourcemap: &Value, message: &str) -> Option<(String, u32)> {
    fn walk(node: &Value, parent: &str, message: &str, best: &mut Option<(usize, String, u32)>) {
        for child in node["children"].as_array().into_iter().flatten() {
            let name = child["name"].as_str().unwrap_or_default();
            let path = if parent.is_empty() {
                name.to_string()
            } else {
                format!("{parent}.{name}")
            };
            if let (Some(line), Some(file)) = (line_after(message, &path), rojo::script_file(child))
            {
                if best.as_ref().is_none_or(|(len, ..)| path.len() > *len) {
                    *best = Some((path.len(), file, line));
                }
            }
            walk(child, &path, message, best);
        }
    }
    let mut best = None;
    walk(sourcemap, "", message, &mut best);
    best.map(|(_, file, line)| (file, line))
}

fn line_after(message: &str, path: &str) -> Option<u32> {
    message.match_indices(path).find_map(|(at, _)| {
        let starts_here = !message[..at].ends_with(|c: char| c.is_alphanumeric() || c == '.');
        let rest = message[at + path.len()..].strip_prefix(':')?;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        starts_here.then(|| digits.parse().ok()).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sourcemap() -> Value {
        json!({ "name": "game", "className": "DataModel", "children": [
            { "name": "ServerScriptService", "children": [
                { "name": "Server", "filePaths": ["src/server/init.server.luau"], "children": [
                    { "name": "Rewards", "filePaths": ["src/server/Rewards.luau"] },
                    { "name": "Rewards v2.1", "filePaths": ["src/server/Rewards v2.1.luau"] },
                ]},
            ]},
        ]})
    }

    #[test]
    fn an_error_leads_to_its_file_and_line() {
        let find = |message: &str| find_script(&sourcemap(), message);
        assert_eq!(
            find("ServerScriptService.Server.Rewards:42: attempt to index nil"),
            Some(("src/server/Rewards.luau".into(), 42))
        );
        assert_eq!(
            find("ServerScriptService.Server:7: oops"),
            Some(("src/server/init.server.luau".into(), 7))
        );
        assert_eq!(
            find("Error: ServerScriptService.Server.Rewards v2.1:3: oops"),
            Some(("src/server/Rewards v2.1.luau".into(), 3))
        );
        assert_eq!(find("Workspace.Other.Script:3: oops"), None);
        assert_eq!(find("no script here"), None);
    }

    #[test]
    fn an_error_in_a_players_copy_leads_to_the_original() {
        let map = json!({ "children": [{ "name": "StarterPlayer", "children": [
            { "name": "StarterPlayerScripts", "children": [
                { "name": "Hud", "filePaths": ["src/client/Hud.client.luau"] },
            ]},
        ]}]});
        assert_eq!(
            find_script(&map, "Players.Someone_1.PlayerScripts.Hud:9: oops"),
            Some(("src/client/Hud.client.luau".into(), 9))
        );
    }

    #[test]
    fn the_shared_gitignore_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("linblox_editor_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".git/info")).unwrap();
        fs::write(dir.join(".git/info/exclude"), "mine").unwrap();
        ignore_sourcemap(&dir).unwrap();
        ignore_sourcemap(&dir).unwrap();
        let rules = fs::read_to_string(dir.join(".git/info/exclude")).unwrap();
        assert_eq!(rules, "mine\nsourcemap.json\n");
        assert!(!dir.join(".gitignore").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
