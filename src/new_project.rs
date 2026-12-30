//! Creates Rojo projects that open right away and are ready for GitHub.

use crate::i18n::{mark, tf};
use crate::paths::AppPaths;
use crate::{git, rojo};
use anyhow::{bail, Result};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Template {
    Blank,
    Coins,
    Obby,
}

impl Template {
    pub const ALL: [Template; 3] = [Template::Blank, Template::Coins, Template::Obby];

    pub fn label(self) -> &'static str {
        match self {
            Self::Blank => mark("Empty game"),
            Self::Coins => mark("Coin collecting"),
            Self::Obby => mark("Obby with checkpoints"),
        }
    }

    fn scripts(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Blank => &[],
            Self::Coins => &[
                (
                    "Leaderstats.server.luau",
                    include_str!("../templates/Leaderstats.server.luau"),
                ),
                (
                    "Coins.server.luau",
                    include_str!("../templates/Coins.server.luau"),
                ),
            ],
            Self::Obby => &[
                (
                    "Checkpoints.server.luau",
                    include_str!("../templates/Checkpoints.server.luau"),
                ),
                (
                    "Lava.server.luau",
                    include_str!("../templates/Lava.server.luau"),
                ),
            ],
        }
    }

    /// What goes inside Workspace, besides the spawn.
    fn map(self) -> Vec<(&'static str, Value)> {
        let baseplate = part([0.0, -8.0, 0.0], [512.0, 16.0, 512.0], [0.36, 0.6, 0.3]);
        match self {
            Self::Blank => vec![("Baseplate", baseplate)],
            Self::Coins => {
                let mut coins = folder();
                for i in 0..12 {
                    let angle = f64::from(i) * std::f64::consts::TAU / 12.0;
                    let place = [
                        (angle.cos() * 40.0).round(),
                        3.0,
                        (angle.sin() * 40.0).round(),
                    ];
                    let mut coin = part(place, [3.0, 3.0, 0.6], [1.0, 0.8, 0.1]);
                    coin["$properties"]["CanCollide"] = json!(false);
                    coin["$properties"]["Material"] = json!("Neon");
                    coins.insert(format!("Coin{}", i + 1), coin);
                }
                vec![("Baseplate", baseplate), ("Coins", Value::Object(coins))]
            }
            Self::Obby => {
                let (mut steps, mut checkpoints) = (folder(), folder());
                for i in 1..=12 {
                    let place = [0.0, f64::from(i), -10.0 * f64::from(i)];
                    if i % 4 == 0 {
                        let green = part(place, [8.0, 1.0, 8.0], [0.2, 0.9, 0.4]);
                        checkpoints.insert((i / 4).to_string(), green);
                    } else {
                        let step = part(place, [6.0, 1.0, 5.0], [0.3, 0.5, 0.95]);
                        steps.insert(format!("Step{i}"), step);
                    }
                }
                let mut lava = folder();
                let red = part([0.0, -10.0, -60.0], [200.0, 1.0, 260.0], [1.0, 0.25, 0.1]);
                lava.insert("Floor".into(), red);
                vec![
                    ("Steps", Value::Object(steps)),
                    ("Checkpoints", Value::Object(checkpoints)),
                    ("Lava", Value::Object(lava)),
                ]
            }
        }
    }
}

fn folder() -> Map<String, Value> {
    Map::from_iter([("$className".to_string(), json!("Folder"))])
}

fn part([x, y, z]: [f64; 3], size: [f64; 3], color: [f64; 3]) -> Value {
    // Place files store no Position: with one, every part would be at the center of the map.
    let cframe = [x, y, z, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    json!({
        "$className": "Part",
        "$properties": { "Anchored": true, "CFrame": cframe, "Size": size, "Color": color },
    })
}

/// The project that stays in sync. It has only scripts, because Rojo would undo what is changed in
/// Studio to anything else listed here.
fn project_file(name: &str) -> Value {
    json!({
        "name": name,
        "tree": {
            "$className": "DataModel",
            "ServerScriptService": { "Server": { "$path": "src/server" } },
            "ReplicatedStorage": { "Shared": { "$path": "src/shared" } },
            "StarterPlayer": { "StarterPlayerScripts": { "Client": { "$path": "src/client" } } },
        },
    })
}

/// The same project with the starting map, used only to build the place the first time.
fn first_build(name: &str, template: Template) -> Value {
    let mut workspace = Map::new();
    let mut spawn = part([0.0, 0.5, 0.0], [12.0, 1.0, 12.0], [0.8, 0.8, 0.85]);
    spawn["$className"] = json!("SpawnLocation");
    workspace.insert("SpawnLocation".into(), spawn);
    for (name, object) in template.map() {
        workspace.insert(name.into(), object);
    }
    let mut project = project_file(name);
    project["tree"]["Workspace"] = Value::Object(workspace);
    project
}

/// Creates the project and returns its folder.
pub fn create(paths: &AppPaths, name: &str, template: Template) -> Result<PathBuf> {
    let name = name.trim();
    // The same name is used for the folder and, later, for the repository.
    let folder_name = name.split_whitespace().collect::<Vec<_>>().join("-");
    if !rojo::is_safe_name(&folder_name) {
        bail!("Use letters without accents, numbers, spaces, hyphens or underscores in the name");
    }
    let folder = paths.projects_dir.join(&folder_name);
    if folder.exists()
        || folder
            .with_file_name(format!("{folder_name}.rbxl"))
            .exists()
    {
        bail!(tf("You already have a project called {}", &[&folder_name]));
    }
    for part in ["server", "client", "shared"] {
        fs::create_dir_all(folder.join("src").join(part))?;
        // Git does not keep empty folders, and Rojo needs them.
        fs::write(folder.join("src").join(part).join(".gitkeep"), "")?;
    }
    for (file, source) in template.scripts() {
        fs::write(folder.join("src/server").join(file), source)?;
    }
    let project = folder.join("default.project.json");
    for (file, contents) in [
        (
            rojo::first_build_file(&project),
            first_build(name, template),
        ),
        (project, project_file(name)),
    ] {
        fs::write(file, serde_json::to_string_pretty(&contents)? + "\n")?;
    }
    fs::write(
        folder.join(".gitignore"),
        "sourcemap.json\n*.rbxl.lock\n*.rbxlx.lock\n.env\n",
    )?;
    if let Err(e) = git::start(&folder) {
        tracing::warn!("The project was created without its first commit: {e:#}");
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_new_project_is_a_rojo_project_with_valid_scripts() {
        let dir = std::env::temp_dir().join(format!("linblox_new_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut paths = AppPaths::resolve().unwrap();
        paths.projects_dir = dir.clone();
        for template in Template::ALL {
            let name = format!("My game {template:?}");
            let folder = create(&paths, &name, template).unwrap();
            assert_eq!(folder, dir.join(name.replace(' ', "-")));
            let source = rojo::Source::parse(&folder.to_string_lossy()).unwrap();
            assert!(source.project_file(&paths).is_ok());
            assert!(create(&paths, &name, template).is_err(), "never overwrites");

            // Rojo puts back what is in the synced project, so the map can't be there.
            let read = |file: &Path| -> Value {
                serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
            };
            let synced = source.project_file(&paths).unwrap();
            assert!(read(&synced)["tree"].get("Workspace").is_none());
            let first = read(&rojo::first_build_file(&synced));
            assert_eq!(
                first["tree"]["ServerScriptService"],
                read(&synced)["tree"]["ServerScriptService"]
            );
            let spawn = &first["tree"]["Workspace"]["SpawnLocation"]["$properties"];
            assert_eq!(spawn["CFrame"][1], 0.5, "a place file has no Position");
            assert!(spawn.get("Position").is_none());
            for (file, script) in template.scripts() {
                assert!(full_moon::parse(script).is_ok(), "{file}");
            }
        }
        assert!(create(&paths, "../out", Template::Blank).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
