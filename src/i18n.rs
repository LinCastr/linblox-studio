//! The app's language. The window's own texts come from the same files, through Slint.

use std::collections::HashMap;
use std::sync::OnceLock;

const PT_BR: &str = include_str!("../lang/pt_BR/LC_MESSAGES/linblox-studio.po");

/// What the settings offer, in the order they are shown.
pub const LANGUAGES: [&str; 3] = ["auto", "en", "pt_BR"];

static TEXTS: OnceLock<HashMap<String, String>> = OnceLock::new();

/// Picks the language for the rest of this run. `auto` follows the system.
pub fn init(setting: &str) {
    let language = resolve(setting, |name| std::env::var(name).ok());
    let texts = match language {
        "pt_BR" => parse_po(PT_BR),
        _ => HashMap::new(),
    };
    let _ = TEXTS.set(texts);
}

/// The language Slint should use, once a window exists.
pub fn window_language(setting: &str) -> &'static str {
    resolve(setting, |name| std::env::var(name).ok())
}

fn resolve(setting: &str, env: impl Fn(&str) -> Option<String>) -> &'static str {
    let system = || {
        ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|name| env(name))
            .find(|value| !value.is_empty())
            .unwrap_or_default()
    };
    let wanted = match setting {
        "auto" | "" => system(),
        other => other.to_string(),
    };
    if wanted.starts_with("pt") {
        "pt_BR"
    } else {
        "en"
    }
}

/// Marks a text to be translated later, where it is shown.
pub const fn mark(text: &'static str) -> &'static str {
    text
}

/// The text in the user's language, or as it is when there is no translation yet.
pub fn t(text: &str) -> String {
    TEXTS
        .get()
        .and_then(|texts| texts.get(text))
        .cloned()
        .unwrap_or_else(|| text.to_string())
}

/// Like [`t`], then puts each value in the place of a `{}`.
pub fn tf(text: &str, values: &[&dyn std::fmt::Display]) -> String {
    let translated = t(text);
    let mut parts = translated.split("{}");
    let mut filled = parts.next().unwrap_or_default().to_string();
    let mut values = values.iter();
    for part in parts {
        if let Some(value) = values.next() {
            filled.push_str(&value.to_string());
        }
        filled.push_str(part);
    }
    filled
}

/// An error with its causes, each one in the user's language when there is a translation.
pub fn error(error: &anyhow::Error) -> String {
    let causes: Vec<String> = error.chain().map(|cause| t(&cause.to_string())).collect();
    causes.join(": ")
}

fn parse_po(po: &str) -> HashMap<String, String> {
    let quoted = |line: &str, key: &str| {
        let text = line.strip_prefix(key)?.strip_prefix('"')?;
        Some(
            text.strip_suffix('"')?
                .replace("\\n", "\n")
                .replace("\\\"", "\"")
                .replace("\\\\", "\\"),
        )
    };
    let mut texts = HashMap::new();
    let mut source = String::new();
    for line in po.lines() {
        if let Some(id) = quoted(line, "msgid ") {
            source = id;
        } else if let Some(text) = quoted(line, "msgstr ") {
            if !source.is_empty() && !text.is_empty() {
                texts.insert(std::mem::take(&mut source), text);
            }
        }
    }
    texts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_system_unless_a_language_is_chosen() {
        let system =
            |value: &'static str| move |name: &str| (name == "LANG").then(|| value.to_string());
        assert_eq!(resolve("auto", system("pt_BR.UTF-8")), "pt_BR");
        assert_eq!(resolve("auto", system("de_DE.UTF-8")), "en");
        assert_eq!(resolve("en", system("pt_BR.UTF-8")), "en");
        assert_eq!(resolve("pt_BR", system("C")), "pt_BR");
    }

    #[test]
    fn reads_translations_and_leaves_missing_ones_in_english() {
        let texts = parse_po(
            "msgid \"\"\nmsgstr \"\"\n\nmsgid \"Open \\\"{}\\\"\"\nmsgstr \"Abrir \\\"{}\\\"\"\n\nmsgid \"Later\"\nmsgstr \"\"\n",
        );
        assert_eq!(texts.len(), 1);
        assert_eq!(texts["Open \"{}\""], "Abrir \"{}\"");
        assert_eq!(tf("{} and {} more", &[&"a", &2]), "a and 2 more");
    }

    #[test]
    fn no_translation_loses_a_value() {
        for (source, text) in parse_po(PT_BR) {
            assert_eq!(
                source.matches("{}").count(),
                text.matches("{}").count(),
                "{source}"
            );
        }
    }
}
