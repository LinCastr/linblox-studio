use crate::paths::{runs_from_package, self_executable_path, AppPaths};
use crate::recent;
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DESKTOP_FILE_NAME: &str = "linblox-studio.desktop";

pub const STUDIO_ICON_SVG: &str = include_str!("../packaging/linblox-studio.svg");
pub const STUDIO_ICON_PNG: &[u8] = include_bytes!("../packaging/linblox-studio.png");

const MIME_XML: &str = include_str!("../packaging/linblox-studio-mime.xml");

const HANDLED_TYPES: [&str; 4] = [
    "x-scheme-handler/roblox-studio",
    "x-scheme-handler/roblox-studio-auth",
    "application/x-roblox-place",
    "application/x-roblox-model",
];

/// Where a distribution package puts the app menu entry.
fn packaged_entry_path() -> PathBuf {
    Path::new("/usr/share/applications").join(DESKTOP_FILE_NAME)
}

pub fn desktop_entry_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("applications").join(DESKTOP_FILE_NAME))
}

pub fn is_desktop_registered() -> bool {
    let personal = desktop_entry_path().is_some_and(|path| path.exists());
    personal || (runs_from_package() && packaged_entry_path().exists())
}

/// Registers the app menu icon and browser login on first use, and repairs an icon left behind by a
/// moved AppImage or an older release. An icon that belongs to another working copy is left alone.
pub fn ensure_desktop_integration() -> Result<()> {
    let exe = self_executable_path()?;
    let current = desktop_entry_path().and_then(|p| fs::read_to_string(p).ok());
    if runs_from_package() {
        // A login that can't find its way back is the one thing worth checking on every start.
        let handler = Command::new("xdg-mime")
            .args(["query", "default", HANDLED_TYPES[1]])
            .output();
        let handler = handler.map(|out| out.stdout).unwrap_or_default();
        let is_ours = String::from_utf8_lossy(&handler).trim() == DESKTOP_FILE_NAME;
        let hidden_by_old_copy = current.is_some() && entry_needs_refresh(current.as_deref(), &exe);
        if !is_ours || hidden_by_old_copy {
            install_desktop_integration(&exe)?;
        }
        return Ok(());
    }
    if entry_needs_refresh(current.as_deref(), &exe) {
        install_desktop_integration(&exe)?;
    }
    Ok(())
}

fn entry_needs_refresh(current: Option<&str>, exe: &Path) -> bool {
    let Some(current) = current else { return true };
    if current == desktop_entry_contents(exe) {
        return false;
    }
    let command = current
        .lines()
        .find_map(|l| l.strip_prefix("Exec="))
        .unwrap_or("");
    let program = match command.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next(),
        None => command.split_whitespace().next(),
    };
    let program = Path::new(program.unwrap_or(""));
    program == exe || !program.exists()
}

/// Shows the places opened last in the icon's menu. A package's entry belongs to the system, so it
/// stays as it is.
pub fn refresh_recent() {
    let (Some(entry), Ok(exe)) = (desktop_entry_path(), self_executable_path()) else {
        return;
    };
    let current = fs::read_to_string(&entry).ok();
    let is_ours = current.is_some() && entry_needs_refresh(current.as_deref(), &exe);
    if runs_from_package() || !is_ours {
        return;
    }
    if let Err(e) = fs::write(&entry, desktop_entry_contents(&exe)) {
        tracing::warn!("Could not update the icon's menu: {e}");
    }
}

fn desktop_entry_contents(binary_path: &Path) -> String {
    let recent = AppPaths::resolve().map(|paths| recent::list(&paths));
    desktop_entry_with(binary_path, &recent.unwrap_or_default())
}

/// Quotes an argument of `Exec` as the Desktop Entry Specification asks.
fn exec_argument(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            // The value itself is unescaped once before the quotes are read.
            '\\' => quoted.push_str("\\\\\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            c if c.is_control() => {}
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// Renders the `.desktop` entry: the icon starts Roblox Studio, its right-click menu opens the
/// launcher or one of the places opened last.
fn desktop_entry_with(binary_path: &Path, recent: &[String]) -> String {
    let bin_escaped = binary_path.to_string_lossy();
    let recent = &recent[..recent.len().min(4)];
    let mut entry = format!(
        concat!(
            "[Desktop Entry]\n",
            "Type=Application\n",
            "Name=Linblox Studio\n",
            "GenericName=Roblox Studio & AI Game Creator\n",
            "GenericName[pt_BR]=Roblox Studio e criador de jogos com IA\n",
            "Comment=Create Roblox games on Linux with Wine, DXVK, and AI\n",
            "Comment[pt_BR]=Crie jogos de Roblox no Linux com Wine, DXVK e IA\n",
            "Exec=\"{bin}\" launch %u\n",
            "Icon=linblox-studio\n",
            "Terminal=false\n",
            "Categories=Development;IDE;Game;\n",
            "MimeType=application/x-roblox-place;application/x-roblox-model;x-scheme-handler/roblox-studio;x-scheme-handler/roblox-studio-auth;\n",
            "StartupNotify=true\n",
            "StartupWMClass=robloxstudiobeta.exe\n",
            "Actions={actions}Manager;\n\n",
            "[Desktop Action Manager]\n",
            "Name=Open Linblox Studio Settings & AI Creator\n",
            "Name[pt_BR]=Abrir configurações do Linblox Studio\n",
            "Exec=\"{bin}\" gui\n"
        ),
        bin = bin_escaped,
        actions = (1..=recent.len())
            .map(|n| format!("Recent{n};"))
            .collect::<String>(),
    );
    for (i, item) in recent.iter().enumerate() {
        let name: String = recent::title(item)
            .replace('\\', " ")
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        entry.push_str(&format!(
            "\n[Desktop Action Recent{}]\nName={name}\nExec=\"{bin_escaped}\" launch -- {}\n",
            i + 1,
            exec_argument(item)
        ));
    }
    entry
}

/// Installs the `.desktop` entry, scalable SVG icon, MIME file associations (`.rbxl`, `.rbxm`),
/// and registers `roblox-studio://` + `roblox-studio-auth://` OAuth browser callbacks via `xdg-mime`.
///
/// A distribution package already brings the files, so only the choice of default app is made then.
pub fn install_desktop_integration(binary_path: &Path) -> Result<PathBuf> {
    if runs_from_package() {
        // An entry written by an older copy would hide the one from the package.
        if let Some(old) = desktop_entry_path().filter(|path| path.exists()) {
            fs::remove_file(old)?;
        }
        make_default_app();
        return Ok(packaged_entry_path());
    }
    let data_dir = dirs::data_dir().context("Could not locate ~/.local/share")?;
    let apps_dir = data_dir.join("applications");
    let icons_svg_dir = data_dir
        .join("icons")
        .join("hicolor")
        .join("scalable")
        .join("apps");
    let icons_png_dir = data_dir
        .join("icons")
        .join("hicolor")
        .join("256x256")
        .join("apps");
    let mime_packages_dir = data_dir.join("mime").join("packages");

    fs::create_dir_all(&apps_dir)?;
    fs::create_dir_all(&icons_svg_dir)?;
    fs::create_dir_all(&icons_png_dir)?;
    fs::create_dir_all(&mime_packages_dir)?;

    fs::write(icons_svg_dir.join("linblox-studio.svg"), STUDIO_ICON_SVG)?;
    fs::write(icons_png_dir.join("linblox-studio.png"), STUDIO_ICON_PNG)?;

    let mime_file = mime_packages_dir.join("linblox-studio.xml");
    fs::write(&mime_file, MIME_XML)?;

    let desktop_contents = desktop_entry_contents(binary_path);
    let desktop_path = apps_dir.join(DESKTOP_FILE_NAME);
    fs::write(&desktop_path, desktop_contents)?;

    // Remove legacy rblx-studio.desktop if present from earlier dev runs.
    let legacy = apps_dir.join("rblx-studio.desktop");
    if legacy.exists() {
        let _ = fs::remove_file(legacy);
    }

    make_default_app();

    let _ = Command::new("update-desktop-database")
        .arg(&apps_dir)
        .status();
    let _ = Command::new("update-mime-database")
        .arg(data_dir.join("mime"))
        .status();
    let _ = Command::new("gtk-update-icon-cache")
        .args(["-f", "-t"])
        .arg(data_dir.join("icons").join("hicolor"))
        .status();

    Ok(desktop_path)
}

fn make_default_app() {
    for mime in HANDLED_TYPES {
        let _ = Command::new("xdg-mime")
            .args(["default", DESKTOP_FILE_NAME, mime])
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_repaired_only_when_missing_outdated_or_broken() {
        let ours = Path::new("/opt/new/linblox-studio");
        let up_to_date = desktop_entry_contents(ours);
        assert!(entry_needs_refresh(None, ours));
        assert!(!entry_needs_refresh(Some(&up_to_date), ours));

        let older_release = "[Desktop Entry]\nExec=\"/opt/new/linblox-studio\" gui %u\n";
        assert!(entry_needs_refresh(Some(older_release), ours));

        let moved = desktop_entry_contents(Path::new("/nowhere/My Apps/linblox.AppImage"));
        assert!(entry_needs_refresh(Some(&moved), ours));

        let other_copy = desktop_entry_contents(&std::env::current_exe().unwrap());
        assert!(!entry_needs_refresh(Some(&other_copy), ours));
    }

    #[test]
    fn taskbar_groups_studio_under_the_icon() {
        let entry = desktop_entry_contents(Path::new("/opt/linblox-studio"));
        assert!(
            entry.contains("StartupWMClass=robloxstudiobeta.exe\n"),
            "{entry}"
        );
        let packaged = include_str!("../packaging/linblox-studio.desktop");
        assert!(
            packaged.contains("StartupWMClass=robloxstudiobeta.exe\n"),
            "{packaged}"
        );
        assert!(
            packaged.contains(concat!("X-AppImage-Version=", env!("CARGO_PKG_VERSION"))),
            "{packaged}"
        );
    }

    #[test]
    fn icon_launches_studio_and_action_opens_launcher() {
        let entry = desktop_entry_with(Path::new("/opt/My Apps/linblox-studio"), &[]);
        let (main, action) = entry
            .split_once("[Desktop Action Manager]")
            .unwrap_or((&entry, ""));
        assert!(
            main.contains("Exec=\"/opt/My Apps/linblox-studio\" launch %u\n"),
            "{entry}"
        );
        assert!(main.contains("Actions=Manager;\n"), "{entry}");
        assert!(
            action.contains("Exec=\"/opt/My Apps/linblox-studio\" gui\n"),
            "{entry}"
        );

        let packaged = include_str!("../packaging/linblox-studio.desktop");
        let (main, action) = packaged.split_once("[Desktop Action Manager]").unwrap();
        assert!(
            main.contains("Exec=linblox-studio launch %u\n"),
            "{packaged}"
        );
        assert!(main.contains("Actions=Manager;\n"), "{packaged}");
        assert!(action.contains("Exec=linblox-studio gui\n"), "{packaged}");
    }

    #[test]
    fn places_opened_last_are_in_the_icon_menu() {
        let exe = Path::new("/opt/linblox");
        let entry = desktop_entry_with(
            exe,
            &[
                "https://github.com/someone/game".to_string(),
                "/games/100% \"my\" $obby.rbxl".to_string(),
            ],
        );
        assert!(entry.contains("Actions=Recent1;Recent2;Manager;\n"));
        assert!(entry.contains(
            "Name=game\nExec=\"/opt/linblox\" launch -- \"https://github.com/someone/game\"\n"
        ));
        assert!(entry.contains(r#"launch -- "/games/100%% \\"my\\" \\$obby.rbxl""#));
        assert!(!desktop_entry_with(exe, &[]).contains("Recent"));
    }
}
