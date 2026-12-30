//! Shows what changed between two copies of a game.

use crate::check::{open_place, source_of};
use anyhow::Result;
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{Instance, WeakDom};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptChange {
    /// `ServerScriptService/Main`, as the Studio plugin writes it.
    pub path: String,
    pub class_name: String,
    pub before: Option<String>,
    pub after: Option<String>,
    /// Studio finds objects by name, so a script with a twin can't be told apart.
    pub has_twin: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comparison {
    pub scripts: Vec<ScriptChange>,
    /// Objects that appeared or went away, with how many others are inside each one.
    pub added: Vec<(String, usize)>,
    pub removed: Vec<(String, usize)>,
    /// Objects with the names of the properties that changed.
    pub changed: Vec<(String, Vec<String>)>,
}

pub fn compare_files(old: &Path, new: &Path) -> Result<Comparison> {
    Ok(compare(&open_place(old)?, &open_place(new)?))
}

fn compare(old: &WeakDom, new: &WeakDom) -> Comparison {
    let mut result = Comparison::default();
    compare_children(
        old,
        old.root_ref(),
        new,
        new.root_ref(),
        "",
        false,
        &mut result,
    );
    result
}

fn children(dom: &WeakDom, parent: Ref) -> Vec<&Instance> {
    let parent = dom.get_by_ref(parent);
    parent
        .into_iter()
        .flat_map(|inst| inst.children())
        .filter_map(|child| dom.get_by_ref(*child))
        .collect()
}

fn compare_children(
    old: &WeakDom,
    old_parent: Ref,
    new: &WeakDom,
    new_parent: Ref,
    parent_path: &str,
    parent_has_twin: bool,
    result: &mut Comparison,
) {
    let (before, after) = (children(old, old_parent), children(new, new_parent));
    let mut names: HashMap<&str, usize> = HashMap::new();
    for list in [&before, &after] {
        let mut here: HashMap<&str, usize> = HashMap::new();
        for inst in list {
            *here.entry(&inst.name).or_default() += 1;
        }
        for (name, count) in here {
            let most = names.entry(name).or_default();
            *most = count.max(*most);
        }
    }
    let has_twin = |inst: &Instance| parent_has_twin || names[inst.name.as_str()] > 1;
    let path_of = |inst: &Instance| {
        if parent_path.is_empty() {
            inst.name.clone()
        } else {
            format!("{parent_path}/{}", inst.name)
        }
    };

    // Objects with the same name and type are paired in order.
    let mut unpaired: HashMap<(&str, &str), Vec<&Instance>> = HashMap::new();
    for inst in after.iter().rev() {
        let key = (inst.name.as_str(), inst.class.as_str());
        unpaired.entry(key).or_default().push(inst);
    }
    for inst in before {
        let path = path_of(inst);
        let twin = has_twin(inst);
        let key = (inst.name.as_str(), inst.class.as_str());
        let Some(now) = unpaired.get_mut(&key).and_then(Vec::pop) else {
            list_scripts(old, inst, &path, twin, true, result);
            list_objects(old, inst, path, parent_path.is_empty(), &mut result.removed);
            continue;
        };
        if let (Some(before), Some(after)) = (source_of(inst), source_of(now)) {
            if before != after {
                result.scripts.push(ScriptChange {
                    path: path.clone(),
                    class_name: inst.class.to_string(),
                    before: Some(before.to_string()),
                    after: Some(after.to_string()),
                    has_twin: twin,
                });
            }
        }
        let properties = changed_properties(inst, now);
        if !properties.is_empty() {
            result.changed.push((path.clone(), properties));
        }
        compare_children(
            old,
            inst.referent(),
            new,
            now.referent(),
            &path,
            twin,
            result,
        );
    }
    for inst in after {
        let key = (inst.name.as_str(), inst.class.as_str());
        let is_new = unpaired
            .get(&key)
            .is_some_and(|left| left.iter().any(|other| other.referent() == inst.referent()));
        if is_new {
            let path = path_of(inst);
            list_scripts(new, inst, &path, has_twin(inst), false, result);
            list_objects(new, inst, path, parent_path.is_empty(), &mut result.added);
        }
    }
}

/// Studio creates services by itself, so only what is inside them says something about the game.
fn list_objects(
    dom: &WeakDom,
    inst: &Instance,
    path: String,
    is_service: bool,
    list: &mut Vec<(String, usize)>,
) {
    if is_service {
        for child in children(dom, inst.referent()) {
            let path = format!("{path}/{}", child.name);
            list_objects(dom, child, path, false, list);
        }
        return;
    }
    let inside = dom.descendants_of(inst.referent()).count() - 1;
    list.push((path, inside));
}

/// Scripts inside an object that exists in only one of the copies.
fn list_scripts(
    dom: &WeakDom,
    inst: &Instance,
    path: &str,
    has_twin: bool,
    only_before: bool,
    result: &mut Comparison,
) {
    if let Some(source) = source_of(inst) {
        let source = Some(source.to_string());
        let (before, after) = if only_before {
            (source, None)
        } else {
            (None, source)
        };
        result.scripts.push(ScriptChange {
            path: path.to_string(),
            class_name: inst.class.to_string(),
            before,
            after,
            has_twin,
        });
    }
    let inside = children(dom, inst.referent());
    for child in &inside {
        let twin = has_twin || inside.iter().filter(|c| c.name == child.name).count() > 1;
        let path = format!("{path}/{}", child.name);
        list_scripts(dom, child, &path, twin, only_before, result);
    }
}

fn changed_properties(before: &Instance, after: &Instance) -> Vec<String> {
    // The camera is wherever the author was looking when the copy was saved.
    if before.class == "Camera" {
        return Vec::new();
    }
    let mut names: Vec<String> = before
        .properties
        .iter()
        .filter(|(name, old)| {
            let bookkeeping = matches!(
                name.as_str(),
                "Source" | "ScriptGuid" | "SourceAssetId" | "HistoryId" | "UniqueId"
            );
            // References are numbered again in every file.
            let comparable = !matches!(old, Variant::Ref(_) | Variant::UniqueId(_));
            let new = after.properties.get(name);
            !bookkeeping && comparable && new.is_some_and(|new| new != *old)
        })
        .map(|(name, _)| name.to_string())
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::InstanceBuilder;

    fn script(name: &str, source: &str) -> InstanceBuilder {
        InstanceBuilder::new("Script")
            .with_name(name)
            .with_property("Source", source)
    }

    fn game(inside: Vec<InstanceBuilder>) -> WeakDom {
        let server = InstanceBuilder::new("ServerScriptService")
            .with_name("ServerScriptService")
            .with_children(inside);
        WeakDom::new(InstanceBuilder::new("DataModel").with_child(server))
    }

    fn part(name: &str, transparency: f32) -> InstanceBuilder {
        InstanceBuilder::new("Part")
            .with_name(name)
            .with_property("Transparency", transparency)
    }

    #[test]
    fn services_that_studio_adds_by_itself_are_not_listed() {
        let old = game(vec![]);
        let mut new = game(vec![]);
        let root = new.root_ref();
        new.insert(
            root,
            InstanceBuilder::new("TimerService").with_name("TimerService"),
        );
        let gui = InstanceBuilder::new("StarterGui")
            .with_name("StarterGui")
            .with_child(InstanceBuilder::new("ScreenGui").with_name("Shop"));
        new.insert(root, gui);
        let shop = vec![("StarterGui/Shop".to_string(), 0)];
        assert_eq!(compare(&old, &new).added, shop);
        assert_eq!(compare(&new, &old).removed, shop);
    }

    #[test]
    fn scripts_objects_and_properties_are_compared() {
        let old = game(vec![
            script("Main", "a"),
            script("Same", "s"),
            part("Door", 0.0),
            InstanceBuilder::new("Folder")
                .with_name("Old")
                .with_child(script("Lost", "l")),
        ]);
        let new = game(vec![
            script("Same", "s"),
            script("Main", "b"),
            part("Door", 0.5),
            part("Window", 0.0),
        ]);
        let result = compare(&old, &new);
        let scripts: Vec<_> = result
            .scripts
            .iter()
            .map(|s| (s.path.as_str(), s.before.as_deref(), s.after.as_deref()))
            .collect();
        assert_eq!(
            scripts,
            [
                ("ServerScriptService/Main", Some("a"), Some("b")),
                ("ServerScriptService/Old/Lost", Some("l"), None),
            ]
        );
        assert_eq!(result.added, [("ServerScriptService/Window".into(), 0)]);
        assert_eq!(result.removed, [("ServerScriptService/Old".into(), 1)]);
        assert_eq!(
            result.changed,
            [(
                "ServerScriptService/Door".into(),
                vec!["Transparency".into()]
            )]
        );
        assert_eq!(compare(&new, &new), Comparison::default());
    }

    #[test]
    fn scripts_with_the_same_name_are_marked() {
        let old = game(vec![script("Main", "a"), script("Main", "b")]);
        let new = game(vec![script("Main", "a"), script("Main", "c")]);
        let result = compare(&old, &new);
        assert_eq!(result.scripts.len(), 1);
        assert!(result.scripts[0].has_twin);
        assert_eq!(result.scripts[0].after.as_deref(), Some("c"));
    }
}
