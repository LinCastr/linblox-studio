//! Looks for common problems in a place file before it is published. Nothing is changed or sent.

use crate::i18n::{mark, tf};
use anyhow::{bail, Context, Result};
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{ustr, Instance, WeakDom};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

/// Our own rule of thumb, not a limit set by Roblox.
const MANY_PARTS: usize = 20_000;
/// A small phone held sideways, in the units Roblox uses for offsets.
const PHONE_SIZE: (i32, i32) = (667, 375);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Problem {
    ScriptError,
    RemoteCode,
    LoadStringEnabled,
    LooseParts,
    TooBigForPhones,
    ManyParts,
    NoSpawn,
}

impl Problem {
    pub fn is_serious(self) -> bool {
        matches!(self, Self::ScriptError | Self::RemoteCode)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::ScriptError => mark("Scripts with errors"),
            Self::RemoteCode => mark("Scripts that load code from outside your game"),
            Self::LoadStringEnabled => mark("LoadStringEnabled is on"),
            Self::LooseParts => mark("Parts that will fall"),
            Self::TooBigForPhones => mark("Screens that may not fit on phones"),
            Self::ManyParts => mark("A lot of parts"),
            Self::NoSpawn => mark("No spawn point"),
        }
    }

    pub fn advice(self) -> &'static str {
        match self {
            Self::ScriptError => mark("They won't run. Open each one and fix the marked line."),
            Self::RemoteCode => mark("Someone else can change that code at any time. Free models use this to hide backdoors. Keep it only if you trust the author."),
            Self::LoadStringEnabled => mark("It lets text run as code on your server. Turn it off in ServerScriptService unless you need it."),
            Self::LooseParts => mark("They are not anchored or attached to anything. Anchor them if they should stay in place."),
            Self::TooBigForPhones => mark("Their size is fixed and larger than a small phone. Use Scale instead of Offset, or add a UIScale."),
            Self::ManyParts => mark("Phones may run slowly. Try the game on a phone, and join small parts into meshes."),
            Self::NoSpawn => mark("Players start at the center of the map. Add a SpawnLocation, unless a script moves them."),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub problem: Problem,
    /// Paths of what was found, with details when there are any.
    pub places: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub parts: usize,
    pub scripts: usize,
    pub findings: Vec<Finding>,
}

pub fn check_file(place: &Path) -> Result<Report> {
    Ok(check(&open_place(place)?))
}

pub fn open_place(place: &Path) -> Result<WeakDom> {
    let reader = BufReader::new(
        File::open(place).with_context(|| format!("Could not open {}", place.display()))?,
    );
    let extension = place
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let dom = match extension.as_str() {
        "rbxl" => rbx_binary::from_reader(reader).context("Could not read this place")?,
        "rbxlx" => rbx_xml::from_reader(
            reader,
            rbx_xml::DecodeOptions::new()
                .property_behavior(rbx_xml::DecodePropertyBehavior::IgnoreUnknown),
        )
        .context("Could not read this place")?,
        _ => bail!("Choose a .rbxl or .rbxlx file"),
    };
    Ok(dom)
}

fn is_part(class: &str) -> bool {
    matches!(
        class,
        "Part"
            | "MeshPart"
            | "WedgePart"
            | "CornerWedgePart"
            | "TrussPart"
            | "UnionOperation"
            | "IntersectOperation"
            | "SpawnLocation"
            | "Seat"
            | "VehicleSeat"
    )
}

fn is_true(inst: &Instance, property: &str) -> bool {
    matches!(
        inst.properties.get(&ustr(property)),
        Some(Variant::Bool(true))
    )
}

pub fn source_of(inst: &Instance) -> Option<&str> {
    if !matches!(
        inst.class.as_str(),
        "Script" | "LocalScript" | "ModuleScript"
    ) {
        return None;
    }
    match inst.properties.get(&ustr("Source")) {
        Some(Variant::String(source)) => Some(source),
        _ => None,
    }
}

fn check(dom: &WeakDom) -> Report {
    let mut found: BTreeMap<Problem, Vec<String>> = BTreeMap::new();
    let mut report = Report::default();
    let path = |inst: &Instance| {
        let full = dom.full_path_of(inst.referent(), ".");
        full.strip_prefix("DataModel.")
            .map(str::to_string)
            .unwrap_or(full)
    };

    let attached = attached_parts(dom);
    let mut has_spawn = false;
    for inst in dom.descendants() {
        let class = inst.class.as_str();
        if let Some(source) = source_of(inst) {
            report.scripts += 1;
            if let Some(error) = syntax_error(source) {
                found
                    .entry(Problem::ScriptError)
                    .or_default()
                    .push(format!("{} ({error})", path(inst)));
            }
            if loads_remote_code(source) {
                found
                    .entry(Problem::RemoteCode)
                    .or_default()
                    .push(path(inst));
            }
        }
        if class == "ServerScriptService" && is_true(inst, "LoadStringEnabled") {
            found
                .entry(Problem::LoadStringEnabled)
                .or_default()
                .push(path(inst));
        }
        if class == "ScreenGui" {
            let too_big = too_big_for_phones(dom, inst);
            if !too_big.is_empty() {
                found
                    .entry(Problem::TooBigForPhones)
                    .or_default()
                    .extend(too_big.into_iter().map(path));
            }
        }
    }

    let workspace = dom
        .root()
        .children()
        .iter()
        .filter_map(|child| dom.get_by_ref(*child))
        .find(|service| service.class == "Workspace");
    if let Some(workspace) = workspace {
        for inst in dom.descendants_of(workspace.referent()) {
            let class = inst.class.as_str();
            has_spawn |= class == "SpawnLocation";
            if !is_part(class) {
                continue;
            }
            report.parts += 1;
            let moves_on_purpose =
                attached.contains(&inst.referent()) || is_part_of_character(dom, inst);
            if !is_true(inst, "Anchored") && !moves_on_purpose {
                found
                    .entry(Problem::LooseParts)
                    .or_default()
                    .push(path(inst));
            }
        }
        if !has_spawn {
            found.entry(Problem::NoSpawn).or_default();
        }
        if report.parts > MANY_PARTS {
            found.entry(Problem::ManyParts).or_default();
        }
    }

    report.findings = found
        .into_iter()
        .map(|(problem, places)| Finding { problem, places })
        .collect();
    report
}

/// Parts held by a weld, a hinge or any other joint, directly or through an attachment.
fn attached_parts(dom: &WeakDom) -> HashSet<Ref> {
    let mut parts = HashSet::new();
    for inst in dom.descendants() {
        // A model points at its main part without holding it.
        if inst.class == "Model" || inst.class == "ObjectValue" {
            continue;
        }
        for value in inst.properties.values() {
            let Variant::Ref(target) = value else {
                continue;
            };
            let Some(target) = dom.get_by_ref(*target) else {
                continue;
            };
            parts.insert(if is_part(&target.class) {
                target.referent()
            } else {
                target.parent()
            });
        }
    }
    parts
}

fn is_part_of_character(dom: &WeakDom, part: &Instance) -> bool {
    dom.ancestors_of(part.referent()).any(|ancestor| {
        ancestor.class == "Tool"
            || ancestor.children().iter().any(|child| {
                dom.get_by_ref(*child)
                    .is_some_and(|c| c.class == "Humanoid" || c.class == "AnimationController")
            })
    })
}

fn too_big_for_phones<'a>(dom: &'a WeakDom, screen: &Instance) -> Vec<&'a Instance> {
    let inside: Vec<&Instance> = dom.descendants_of(screen.referent()).collect();
    if inside.iter().any(|inst| inst.class == "UIScale") {
        return Vec::new();
    }
    inside
        .into_iter()
        .filter(|inst| {
            let Some(Variant::UDim2(size)) = inst.properties.get(&ustr("Size")) else {
                return false;
            };
            // What is inside a scrolling frame can be reached no matter how large it is.
            let scrolls = dom
                .ancestors_of(inst.referent())
                .any(|a| a.class == "ScrollingFrame" && a.referent() != inst.referent());
            !scrolls
                && ((size.x.scale == 0.0 && size.x.offset > PHONE_SIZE.0)
                    || (size.y.scale == 0.0 && size.y.offset > PHONE_SIZE.1))
        })
        .collect()
}

fn syntax_error(source: &str) -> Option<String> {
    let parsed = full_moon::parse_fallible(source, full_moon::LuaVersion::luau());
    let error = parsed.errors().first()?;
    Some(tf(
        "line {}: {}",
        &[&error.range().0.line(), &error.error_message()],
    ))
}

/// `require(123456)` runs a module from the Creator Store, whatever its author put there today.
fn loads_remote_code(source: &str) -> bool {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        regex::Regex::new(r"\brequire\s*\(\s*(0x[0-9a-fA-F]+|\d+)\s*\)").expect("valid pattern")
    });
    source
        .lines()
        .any(|line| pattern.is_match(line.split("--").next().unwrap_or(line)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::types::{UDim, UDim2};
    use rbx_dom_weak::InstanceBuilder as New;

    fn game(services: Vec<New>) -> WeakDom {
        WeakDom::new(New::new("DataModel").with_children(services))
    }

    fn places(dom: &WeakDom, problem: Problem) -> Option<Vec<String>> {
        check(dom)
            .findings
            .into_iter()
            .find(|f| f.problem == problem)
            .map(|f| f.places)
    }

    fn spawn() -> New {
        New::new("SpawnLocation").with_property("Anchored", true)
    }

    #[test]
    fn a_healthy_game_has_nothing_to_report() {
        let dom = game(vec![
            New::new("Workspace").with_child(spawn()),
            New::new("ServerScriptService").with_child(
                New::new("Script")
                    .with_property("Source", "local n: number = 1\nn += 1\nprint(`{n}`)\n"),
            ),
        ]);
        assert_eq!(
            check(&dom),
            Report {
                parts: 1,
                scripts: 1,
                findings: vec![]
            }
        );
    }

    #[test]
    fn only_parts_that_nothing_holds_are_loose() {
        let welded = New::new("Part").with_name("Welded");
        let weld = New::new("WeldConstraint").with_property("Part0Internal", welded.referent());
        let hinge_point = New::new("Attachment");
        let hinge =
            New::new("HingeConstraint").with_property("Attachment0", hinge_point.referent());
        let dom = game(vec![
            New::new("Workspace").with_children([
                spawn(),
                New::new("Part").with_name("Loose"),
                New::new("Part")
                    .with_name("Fixed")
                    .with_property("Anchored", true),
                welded,
                weld,
                New::new("Part").with_name("Wheel").with_child(hinge_point),
                hinge,
                New::new("Model")
                    .with_name("Enemy")
                    .with_children([New::new("Humanoid"), New::new("Part").with_name("Head")]),
            ]),
            New::new("ReplicatedStorage").with_child(New::new("Part").with_name("Template")),
        ]);
        assert_eq!(
            places(&dom, Problem::LooseParts),
            Some(vec!["Workspace.Loose".to_string()])
        );
    }

    #[test]
    fn broken_scripts_say_where() {
        let dom = game(vec![New::new("ServerScriptService").with_child(
            New::new("Script")
                .with_name("Main")
                .with_property("Source", "print(1)\nif true the\nend\n"),
        )]);
        let found = places(&dom, Problem::ScriptError).unwrap();
        assert!(
            found[0].starts_with("ServerScriptService.Main (line 2"),
            "{found:?}"
        );
    }

    #[test]
    fn code_from_outside_is_pointed_out() {
        assert!(loads_remote_code("local m = require( 1234567 )"));
        assert!(loads_remote_code("require(0x1A2B)"));
        assert!(!loads_remote_code("local m = require(script.Module)"));
        assert!(!loads_remote_code("-- require(1234567)"));
    }

    #[test]
    fn screens_larger_than_a_phone_are_pointed_out() {
        let frame = |name: &str, x: UDim, y: UDim| {
            New::new("Frame")
                .with_name(name)
                .with_property("Size", UDim2::new(x, y))
        };
        let dom = game(vec![New::new("StarterGui").with_children([
            New::new("ScreenGui").with_name("Shop").with_children([
                frame("Fixed", UDim::new(0.0, 900), UDim::new(0.0, 200)),
                frame("Scales", UDim::new(0.5, 0), UDim::new(0.5, 0)),
                New::new("ScrollingFrame").with_child(frame(
                    "List",
                    UDim::new(0.0, 200),
                    UDim::new(0.0, 5000),
                )),
            ]),
            New::new("ScreenGui").with_children([
                New::new("UIScale"),
                frame("Handled", UDim::new(0.0, 900), UDim::new(0.0, 900)),
            ]),
        ])]);
        assert_eq!(
            places(&dom, Problem::TooBigForPhones),
            Some(vec!["StarterGui.Shop.Fixed".to_string()])
        );
    }

    #[test]
    fn a_map_without_a_spawn_is_pointed_out() {
        assert!(places(&game(vec![New::new("Workspace")]), Problem::NoSpawn).is_some());
    }
}
