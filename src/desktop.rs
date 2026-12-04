use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DESKTOP_FILE_NAME: &str = "linblox-studio.desktop";

pub const STUDIO_ICON_SVG: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<svg width="256" height="256" viewBox="0 0 256 256" xmlns="http://www.w3.org/2000/svg">
  <defs>
    <linearGradient id="bg" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="#00A2FF"/>
      <stop offset="100%" stop-color="#0044BB"/>
    </linearGradient>
    <linearGradient id="spark" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="#FFE066"/>
      <stop offset="100%" stop-color="#FF9F1C"/>
    </linearGradient>
  </defs>
  <rect x="16" y="16" width="224" height="224" rx="48" fill="url(#bg)"/>
  <g transform="translate(122,132) rotate(14) translate(-68,-68)">
    <path d="M0,0 L136,0 L136,136 L0,136 Z M48,48 L48,88 L88,88 L88,48 Z" fill="#FFFFFF" fill-rule="evenodd"/>
  </g>
  <path d="M196,36 L204,58 L226,66 L204,74 L196,96 L188,74 L166,66 L188,58 Z" fill="url(#spark)"/>
</svg>
"##;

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
    let icons_dir = data_dir
        .join("icons")
        .join("hicolor")
        .join("scalable")
        .join("apps");
    let mime_packages_dir = data_dir.join("mime").join("packages");

    fs::create_dir_all(&apps_dir)?;
    fs::create_dir_all(&icons_dir)?;
    fs::create_dir_all(&mime_packages_dir)?;

    let icon_path = icons_dir.join("linblox-studio.svg");
    fs::write(&icon_path, STUDIO_ICON_SVG)?;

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
            "Exec=\"{bin}\" launch %u\n",
            "Icon={icon}\n",
            "Terminal=false\n",
            "Categories=Development;IDE;Game;\n",
            "MimeType=application/x-roblox-place;application/x-roblox-model;x-scheme-handler/roblox-studio;x-scheme-handler/roblox-studio-auth;\n",
            "StartupNotify=true\n",
            "StartupWMClass=io.github.lincastr.LinbloxStudio\n",
            "Actions=Manager;\n\n",
            "[Desktop Action Manager]\n",
            "Name=Open Linblox Studio Manager & AI Creator\n",
            "Exec=\"{bin}\"\n"
        ),
        bin = bin_escaped,
        icon = icon_path.to_string_lossy(),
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

    Ok(desktop_path)
}
