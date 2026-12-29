use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DESKTOP_FILE_NAME: &str = "linblox-studio.desktop";

pub const STUDIO_ICON_SVG: &str = include_str!("../packaging/linblox-studio.svg");
pub const STUDIO_ICON_PNG: &[u8] = include_bytes!("../packaging/linblox-studio.png");

const MIME_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-roblox-place">
    <comment>Roblox Place File</comment>
    <glob pattern="*.rbxl"/>
    <glob pattern="*.rbxlx"/>
  </mime-type>
  <mime-type type="application/x-roblox-model">
    <comment>Roblox Model File</comment>
    <glob pattern="*.rbxm"/>
    <glob pattern="*.rbxmx"/>
  </mime-type>
</mime-info>
"#;

pub fn desktop_entry_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("applications").join(DESKTOP_FILE_NAME))
}

pub fn is_desktop_registered() -> bool {
    desktop_entry_path().map(|p| p.exists()).unwrap_or(false)
}

/// Registers the app menu icon and browser login on first use, and repairs an icon left behind by a
/// moved AppImage or an older release. An icon that belongs to another working copy is left alone.
pub fn ensure_desktop_integration() -> Result<()> {
    let exe = crate::paths::self_executable_path()?;
    let current = desktop_entry_path().and_then(|p| fs::read_to_string(p).ok());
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

/// Renders the `.desktop` entry: the icon starts Roblox Studio, its right-click action opens the launcher.
fn desktop_entry_contents(binary_path: &Path) -> String {
    let bin_escaped = binary_path.to_string_lossy();
    format!(
        concat!(
            "[Desktop Entry]\n",
            "Type=Application\n",
            "Name=Linblox Studio\n",
            "GenericName=Roblox Studio & AI Game Creator\n",
            "Comment=Create Roblox games on Linux with Wine, DXVK, and AI\n",
            "Exec=\"{bin}\" launch %u\n",
            "Icon=linblox-studio\n",
            "Terminal=false\n",
            "Categories=Development;IDE;Game;\n",
            "MimeType=application/x-roblox-place;application/x-roblox-model;x-scheme-handler/roblox-studio;x-scheme-handler/roblox-studio-auth;\n",
            "StartupNotify=true\n",
            "StartupWMClass=robloxstudiobeta.exe\n",
            "Actions=Manager;\n\n",
            "[Desktop Action Manager]\n",
            "Name=Open Linblox Studio Settings & AI Creator\n",
            "Exec=\"{bin}\" gui\n"
        ),
        bin = bin_escaped,
    )
}

/// Installs the `.desktop` entry, scalable SVG icon, MIME file associations (`.rbxl`, `.rbxm`),
/// and registers `roblox-studio://` + `roblox-studio-auth://` OAuth browser callbacks via `xdg-mime`.
pub fn install_desktop_integration(binary_path: &Path) -> Result<PathBuf> {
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

    for mime in [
        "x-scheme-handler/roblox-studio",
        "x-scheme-handler/roblox-studio-auth",
        "application/x-roblox-place",
        "application/x-roblox-model",
    ] {
        let _ = Command::new("xdg-mime")
            .args(["default", DESKTOP_FILE_NAME, mime])
            .status();
    }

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
        let entry = desktop_entry_contents(Path::new("/opt/My Apps/linblox-studio"));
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
    }
}
