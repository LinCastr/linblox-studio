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

    let bin_escaped = binary_path.to_string_lossy();
    let desktop_contents = format!(
        concat!(
            "[Desktop Entry]\n",
            "Type=Application\n",
            "Name=Linblox Studio\n",
            "GenericName=Roblox Studio & AI Game Creator\n",
            "Comment=Create Roblox games on Linux with Wine, DXVK, and AI\n",
            "Exec=\"{bin}\" %u\n",
            "Icon=linblox-studio\n",
            "Terminal=false\n",
            "Categories=Development;IDE;Game;\n",
            "MimeType=application/x-roblox-place;application/x-roblox-model;x-scheme-handler/roblox-studio;x-scheme-handler/roblox-studio-auth;\n",
            "StartupNotify=true\n",
            "StartupWMClass=linblox-studio\n",
            "Actions=LaunchStudio;\n\n",
            "[Desktop Action LaunchStudio]\n",
            "Name=Launch Roblox Studio Directly\n",
            "Exec=\"{bin}\" launch\n"
        ),
        bin = bin_escaped,
    );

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
