//! Saves script changes made in Studio into the files of the synced Rojo project.
//! Rojo only sends files to Studio, so without this the next save of an old file undoes the change.

use crate::paths::AppPaths;
use crate::rojo;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A script before and after a change. `before` is empty for a new script and `after` for a deleted one.
#[derive(Debug, Clone, Copy)]
pub struct ScriptEdit<'a> {
    /// `ServerScriptService/Main`, as the Studio plugin writes it.
    pub path: &'a str,
    pub class_name: &'a str,
    pub before: Option<&'a str>,
    pub after: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Relative to the project's folder.
    Saved(PathBuf),
    /// The file has something else, so writing would throw away someone's work.
    FileDiffers(PathBuf),
    NotInProject,
    /// These containers exist in Studio but not as folders of the project.
    MissingFolders(Vec<String>),
}

impl Outcome {
    /// What the assistant is told, next to Studio's own answer.
    fn describe(&self) -> Value {
        match self {
            Self::Saved(file) => json!({ "saved_in_file": file }),
            Self::FileDiffers(file) => json!({
                "file": file,
                "warning": "Changed only in Studio: this project file has different contents. Read it and merge the change there, or the next sync will undo it.",
            }),
            Self::NotInProject | Self::MissingFolders(_) => json!({
                "warning": "Changed only in Studio: this script is not in a folder of the synced project.",
            }),
        }
    }
}

/// Saves the change if a project is syncing right now. Returns nothing when there is none.
pub async fn mirror<F, Fut>(paths: &AppPaths, edit: ScriptEdit<'_>, studio: F) -> Option<Value>
where
    F: Fn(&'static str, Value) -> Fut,
    Fut: Future<Output = std::result::Result<Value, String>>,
{
    let project = rojo::serving_project(paths)?;
    let (outcome, new_folder) = match save_edit(paths, &project, edit, &studio).await {
        Ok(saved) => saved,
        Err(e) => {
            tracing::warn!("Could not save the change in the project's files: {e:#}");
            return Some(json!({ "warning": format!("Changed only in Studio: {e:#}") }));
        }
    };
    if edit.before.is_none() && matches!(outcome, Outcome::Saved(_)) {
        // Rojo adds its own copy of what is new on disk, next to what is already in Studio.
        let twin = twin_to_drop(edit.path, new_folder.as_deref());
        for _ in 0..8 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let answer = studio("drop_duplicate_script", twin.clone()).await;
            if answer.map_or(true, |a| a["removed"] == json!(true)) {
                break;
            }
        }
    }
    Some(outcome.describe())
}

/// The highest object that Rojo will add again, and where the script is inside it.
fn twin_to_drop(script: &str, new_folder: Option<&str>) -> Value {
    let top = new_folder.unwrap_or(script);
    let inside = script.strip_prefix(top).unwrap_or_default();
    json!({ "path": top, "script": inside.trim_start_matches('/') })
}

/// The outcome, and the highest folder that had to be created for it.
async fn save_edit<F, Fut>(
    paths: &AppPaths,
    project: &Path,
    edit: ScriptEdit<'_>,
    studio: &F,
) -> Result<(Outcome, Option<String>)>
where
    F: Fn(&'static str, Value) -> Fut,
    Fut: Future<Output = std::result::Result<Value, String>>,
{
    let sourcemap = rojo::sourcemap(paths, project)?;
    let outcome = save(project, &sourcemap, edit, false)?;
    let Outcome::MissingFolders(missing) = &outcome else {
        return Ok((outcome, None));
    };
    // A folder on disk becomes a Folder in Studio, so anything else there would be replaced.
    for path in missing {
        let container = studio("get_instance", json!({ "path": path })).await;
        if container.map_or(true, |c| c["class_name"] != json!("Folder")) {
            return Ok((outcome, None));
        }
    }
    let created = missing.first().cloned();
    Ok((save(project, &sourcemap, edit, true)?, created))
}

fn save(
    project: &Path,
    sourcemap: &Value,
    edit: ScriptEdit<'_>,
    create_folders: bool,
) -> Result<Outcome> {
    let root = project.parent().context("the project has no folder")?;
    if let Some(file) = existing_file(sourcemap, edit.path) {
        let full = root.join(&file);
        let on_disk = fs::read_to_string(&full)?;
        // Studio always uses LF.
        let windows_lines = on_disk.contains("\r\n");
        let current = on_disk.replace("\r\n", "\n");
        if Some(current.as_str()) == edit.after {
            return Ok(Outcome::Saved(file));
        }
        if edit.before.map(|text| text.replace("\r\n", "\n")) != Some(current) {
            return Ok(Outcome::FileDiffers(file));
        }
        match edit.after {
            Some(text) if windows_lines => {
                fs::write(&full, text.replace("\r\n", "\n").replace('\n', "\r\n"))?
            }
            Some(text) => fs::write(&full, text)?,
            // Other scripts live in the same folder as an `init` file.
            None if is_init(&file) => return Ok(Outcome::FileDiffers(file)),
            None => fs::remove_file(&full)?,
        }
        return Ok(Outcome::Saved(file));
    }

    let (Some(text), Some((parent, name))) = (edit.after, edit.path.rsplit_once('/')) else {
        return Ok(Outcome::NotInProject);
    };
    let contents: Value = serde_json::from_str(&fs::read_to_string(project)?)?;
    let Some((dir, missing)) = folder_of(root, &contents["tree"], parent) else {
        return Ok(Outcome::NotInProject);
    };
    if !is_plain_name(name) {
        return Ok(Outcome::NotInProject);
    }
    if !missing.is_empty() {
        if !create_folders {
            return Ok(Outcome::MissingFolders(missing));
        }
        fs::create_dir_all(&dir)?;
    }
    let kind = match edit.class_name {
        "Script" => ".server",
        "LocalScript" => ".client",
        "ModuleScript" => "",
        _ => return Ok(Outcome::NotInProject),
    };
    let file = dir.join(format!("{name}{kind}.{}", extension_used_in(sourcemap)));
    if file.exists() {
        return Ok(Outcome::FileDiffers(relative(root, &file)));
    }
    fs::write(&file, text)?;
    Ok(Outcome::Saved(relative(root, &file)))
}

fn relative(root: &Path, file: &Path) -> PathBuf {
    file.strip_prefix(root).unwrap_or(file).to_path_buf()
}

fn is_init(file: &Path) -> bool {
    file.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("init."))
}

/// Rojo gives a meaning to dots and to `init`, and paths must stay inside the project.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name != "init" && !name.contains(['.', '/', '\\', ':', '\0'])
}

fn existing_file(sourcemap: &Value, path: &str) -> Option<PathBuf> {
    let mut node = sourcemap;
    for name in path.split('/') {
        let mut same_name = node["children"]
            .as_array()?
            .iter()
            .filter(|child| child["name"] == json!(name));
        node = same_name.next()?;
        // With twins there is no way to know which one changed.
        if same_name.next().is_some() {
            return None;
        }
    }
    rojo::script_file(node).map(PathBuf::from)
}

/// The folder where scripts of this container live, and the parts of the path it still lacks.
fn folder_of(root: &Path, tree: &Value, container: &str) -> Option<(PathBuf, Vec<String>)> {
    let mut node = Some(tree);
    let mut dir: Option<PathBuf> = None;
    let mut missing = Vec::new();
    let mut walked = String::new();
    for name in container.split('/') {
        if !walked.is_empty() {
            walked.push('/');
        }
        walked.push_str(name);
        node = node.and_then(|n| n.get(name));
        if let Some(node) = node {
            let path = node["$path"]
                .as_str()
                .or_else(|| node["$path"]["optional"].as_str());
            // Without a path it only exists in the project file, and has no folder for scripts.
            dir = path.map(|p| root.join(p));
        } else {
            let inside = dir.take()?.join(name);
            if !is_plain_name(name) {
                return None;
            }
            if !inside.is_dir() {
                missing.push(walked.clone());
            }
            dir = Some(inside);
        }
        // Nested projects have rules of their own.
        if dir
            .as_ref()
            .is_some_and(|d| d.join("default.project.json").exists() || (d.exists() && !d.is_dir()))
        {
            return None;
        }
    }
    let dir = dir?;
    let canonical_root = root.canonicalize().ok()?;
    let existing = dir.ancestors().find(|d| d.exists())?.canonicalize().ok()?;
    existing
        .starts_with(canonical_root)
        .then_some((dir, missing))
}

fn extension_used_in(sourcemap: &Value) -> &'static str {
    fn any_luau(node: &Value) -> Option<bool> {
        let mut found = rojo::script_file(node).map(|file| file.ends_with(".luau"));
        for child in node["children"].as_array().into_iter().flatten() {
            match any_luau(child) {
                Some(true) => return Some(true),
                other => found = found.or(other),
            }
        }
        found
    }
    if any_luau(sourcemap) == Some(false) {
        "lua"
    } else {
        "luau"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Project(PathBuf);

    impl Project {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("linblox_files_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("src/server/Tools")).unwrap();
            fs::write(
                dir.join("default.project.json"),
                json!({ "name": "Game", "tree": {
                    "$className": "DataModel",
                    "ServerScriptService": { "Server": { "$path": "src/server" } },
                    "Workspace": { "Map": { "$className": "Folder" } },
                }})
                .to_string(),
            )
            .unwrap();
            fs::write(dir.join("src/server/Main.server.luau"), "print(1)\n").unwrap();
            fs::write(dir.join("src/server/Old.luau"), "a\r\nb\r\n").unwrap();
            fs::write(dir.join("src/server/Tools/init.luau"), "return {}").unwrap();
            Self(dir)
        }

        fn read(&self, file: &str) -> String {
            fs::read_to_string(self.0.join(file)).unwrap()
        }

        fn save(
            &self,
            path: &str,
            class: &str,
            before: Option<&str>,
            after: Option<&str>,
        ) -> Outcome {
            self.save_with(path, class, before, after, false)
        }

        fn save_with(
            &self,
            path: &str,
            class_name: &str,
            before: Option<&str>,
            after: Option<&str>,
            create_folders: bool,
        ) -> Outcome {
            let sourcemap = json!({ "name": "Game", "children": [
                { "name": "ServerScriptService", "children": [
                    { "name": "Server", "children": [
                        { "name": "Main", "filePaths": ["src/server/Main.server.luau"] },
                        { "name": "Old", "filePaths": ["src/server/Old.luau"] },
                        { "name": "Tools", "filePaths": ["src/server/Tools/init.luau"] },
                        { "name": "Twin", "filePaths": ["src/server/Main.server.luau"] },
                        { "name": "Twin", "filePaths": ["src/server/Old.luau"] },
                    ]},
                ]},
            ]});
            let edit = ScriptEdit {
                path,
                class_name,
                before,
                after,
            };
            let project = self.0.join("default.project.json");
            save(&project, &sourcemap, edit, create_folders).unwrap()
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const SERVER: &str = "ServerScriptService/Server";

    #[test]
    fn an_edit_reaches_the_file_unless_the_file_has_something_else() {
        let project = Project::new("edit");
        let main = format!("{SERVER}/Main");
        let file = PathBuf::from("src/server/Main.server.luau");
        assert_eq!(
            project.save(&main, "Script", Some("print(1)\n"), Some("print(2)\n")),
            Outcome::Saved(file.clone())
        );
        assert_eq!(project.read("src/server/Main.server.luau"), "print(2)\n");

        assert_eq!(
            project.save(&main, "Script", Some("print(1)\n"), Some("print(3)\n")),
            Outcome::FileDiffers(file)
        );
        assert_eq!(project.read("src/server/Main.server.luau"), "print(2)\n");
    }

    #[test]
    fn windows_line_endings_are_kept() {
        let project = Project::new("crlf");
        project.save(
            &format!("{SERVER}/Old"),
            "ModuleScript",
            Some("a\nb\n"),
            Some("a\nc\n"),
        );
        assert_eq!(project.read("src/server/Old.luau"), "a\r\nc\r\n");
    }

    #[test]
    fn a_new_script_gets_a_file_only_inside_the_project() {
        let project = Project::new("new");
        assert_eq!(
            project.save(&format!("{SERVER}/Coins"), "Script", None, Some("x")),
            Outcome::Saved("src/server/Coins.server.luau".into())
        );
        assert_eq!(
            project.save(
                &format!("{SERVER}/Tools/Axe"),
                "ModuleScript",
                None,
                Some("x")
            ),
            Outcome::Saved("src/server/Tools/Axe.luau".into())
        );
        for path in [
            "Workspace/Map/Lava",
            "ReplicatedStorage/Other",
            &format!("{SERVER}/a.b"),
        ] {
            assert_eq!(
                project.save(path, "Script", None, Some("x")),
                Outcome::NotInProject
            );
        }
        assert_eq!(
            project.save(&format!("{SERVER}/Twin"), "Script", Some("x"), None),
            Outcome::NotInProject
        );
    }

    #[test]
    fn a_missing_folder_is_only_created_when_studio_has_a_folder_there() {
        let project = Project::new("folder");
        let path = format!("{SERVER}/Shop/Prices");
        assert_eq!(
            project.save(&path, "ModuleScript", None, Some("x")),
            Outcome::MissingFolders(vec![format!("{SERVER}/Shop")])
        );
        assert!(!project.0.join("src/server/Shop").exists());
        project.save_with(&path, "ModuleScript", None, Some("x"), true);
        assert_eq!(project.read("src/server/Shop/Prices.luau"), "x");
    }

    #[test]
    fn a_script_in_a_new_folder_has_the_whole_folder_as_its_twin() {
        assert_eq!(
            twin_to_drop("A/Shop/Pets/Prices", Some("A/Shop")),
            json!({ "path": "A/Shop", "script": "Pets/Prices" })
        );
        assert_eq!(
            twin_to_drop("A/Prices", None),
            json!({ "path": "A/Prices", "script": "" })
        );
    }

    #[test]
    fn deleting_a_script_deletes_its_file_but_not_a_whole_folder() {
        let project = Project::new("delete");
        project.save(
            &format!("{SERVER}/Main"),
            "Script",
            Some("print(1)\n"),
            None,
        );
        assert!(!project.0.join("src/server/Main.server.luau").exists());
        project.save(
            &format!("{SERVER}/Tools"),
            "ModuleScript",
            Some("return {}"),
            None,
        );
        assert!(project.0.join("src/server/Tools/init.luau").exists());
    }
}
