use crate::cdn::{download_verified, ProgressCallback, ProgressEvent};
use crate::config::{AppConfig, Renderer, WineSource};
use crate::gpu::{detect_gpus, gpu_env_overrides, select_gpu};
use crate::i18n::{t, tf};
use crate::paths::{create_private, linux_to_wine_path, AppPaths};
use crate::stuck_buttons;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use tar::Archive;
use xz2::read::XzDecoder;

#[derive(Debug, Clone)]
pub struct WineBins {
    pub wine: PathBuf,
    pub wineboot: PathBuf,
    pub wineserver: PathBuf,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

impl WineBins {
    pub fn from_system() -> Result<Self> {
        let wine = which_bin("wine")
            .context("System `wine` not found on PATH. Install Wine (`sudo pacman -S wine`) or switch Wine Runner to Patched Studio Wine (Kombucha).")?;
        let dir = wine.parent().unwrap_or_else(|| Path::new("/usr/bin"));
        Ok(Self {
            wineboot: dir.join("wineboot"),
            wineserver: dir.join("wineserver"),
            wine,
        })
    }

    pub fn from_root(root: &Path) -> Result<Self> {
        let wine = root.join("bin").join("wine");
        if !wine.exists() {
            bail!("Wine executable not found at {}", wine.display());
        }
        Ok(Self {
            wineboot: root.join("bin").join("wineboot"),
            wineserver: root.join("bin").join("wineserver"),
            wine,
        })
    }

    pub fn version_string(&self) -> String {
        Command::new(&self.wine)
            .arg("--version")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "unknown".to_string())
    }
}

/// Synchronously resolves currently available Wine binaries for the active configuration
/// (falling back to system Wine if Kombucha hasn't been downloaded yet).
pub fn resolve_local_wine_bins(paths: &AppPaths, config: &AppConfig) -> Result<WineBins> {
    match config.wine_source {
        WineSource::System => WineBins::from_system(),
        WineSource::Custom => WineBins::from_root(Path::new(config.custom_wine_root.trim())),
        WineSource::Kombucha => {
            let link = paths.runners_dir.join("kombucha-current");
            if link.join("bin/wine").exists() {
                WineBins::from_root(&link)
            } else {
                WineBins::from_system()
            }
        }
    }
}

fn which_bin(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Resolves Wine binaries (downloading Kombucha patched Wine if configured and not yet cached).
pub async fn resolve_wine_bins(
    client: &reqwest::Client,
    paths: &AppPaths,
    config: &AppConfig,
    on_progress: Option<ProgressCallback>,
) -> Result<(WineBins, Option<String>)> {
    match config.wine_source {
        WineSource::System => Ok((WineBins::from_system()?, None)),
        WineSource::Custom => {
            let root = PathBuf::from(config.custom_wine_root.trim());
            Ok((WineBins::from_root(&root)?, None))
        }
        WineSource::Kombucha => {
            let current = paths.runners_dir.join(CURRENT_WINE);
            if current.join("bin/wine").exists() {
                return Ok((WineBins::from_root(&current)?, linked_name(&current)));
            }
            if let Some(cb) = &on_progress {
                cb(ProgressEvent {
                    stage: "Fetching Patched Wine".into(),
                    detail: t("Querying latest Kombucha Studio Wine release..."),
                    fraction: 0.75,
                });
            }
            let release = match latest_kombucha(client).await {
                Ok(release) => release,
                Err(e) => {
                    tracing::warn!("Could not get Kombucha ({e:#}); falling back to system Wine");
                    return Ok((WineBins::from_system()?, None));
                }
            };
            let dir = install_kombucha(client, paths, &release, on_progress).await?;
            point_link(&current, &dir)?;
            Ok((WineBins::from_root(&current)?, linked_name(&current)))
        }
    }
}

const CURRENT_WINE: &str = "kombucha-current";
const PREVIOUS_WINE: &str = "kombucha-previous";

fn linked_name(link: &Path) -> Option<String> {
    let target = fs::read_link(link).ok()?;
    target
        .join("bin/wine")
        .exists()
        .then(|| {
            target
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .flatten()
}

fn point_link(link: &Path, target: &Path) -> Result<()> {
    // Renaming replaces the old link at once, so there is always a Wine to open Studio with.
    let part = link.with_extension("part");
    let _ = fs::remove_file(&part);
    std::os::unix::fs::symlink(target, &part)?;
    fs::rename(&part, link)?;
    Ok(())
}

/// Release tags of the patched Wine in use and of the one kept to go back to.
pub fn kombucha_tags(paths: &AppPaths) -> (Option<String>, Option<String>) {
    let tag = |link| {
        let name = linked_name(&paths.runners_dir.join(link))?;
        Some(name.trim_start_matches("kombucha-").to_string())
    };
    (tag(CURRENT_WINE), tag(PREVIOUS_WINE))
}

async fn latest_kombucha(client: &reqwest::Client) -> Result<GithubRelease> {
    let answer = client
        .get("https://api.github.com/repos/vinegarhq/kombucha/releases/latest")
        .header("User-Agent", "linblox-studio/0.3")
        .send()
        .await?;
    Ok(answer.error_for_status()?.json().await?)
}

/// Downloads and unpacks a release next to the others, without using it yet.
async fn install_kombucha(
    client: &reqwest::Client,
    paths: &AppPaths,
    release: &GithubRelease,
    on_progress: Option<ProgressCallback>,
) -> Result<PathBuf> {
    let report = |stage: &str, detail: String, fraction: f64| {
        if let Some(cb) = &on_progress {
            cb(ProgressEvent {
                stage: stage.into(),
                detail,
                fraction,
            });
        }
    };
    let dest = paths
        .runners_dir
        .join(format!("kombucha-{}", release.tag_name));
    if dest.join("bin/wine").exists() {
        return Ok(dest);
    }
    let asset = release
        .assets
        .iter()
        .find(|a| a.name.ends_with(".tar.xz"))
        .context("No .tar.xz asset found in Kombucha release")?;
    let archive = paths.cache_dir.join(&asset.name);
    if !archive.exists() {
        report(
            "Downloading Patched Wine",
            tf("Downloading {}...", &[&asset.name]),
            0.80,
        );
        let url = &asset.browser_download_url;
        download_verified(client, url, asset.digest.as_deref(), &archive).await?;
    }
    report(
        "Extracting Patched Wine",
        tf("Unpacking Kombucha {}...", &[&release.tag_name]),
        0.86,
    );
    // An interrupted extraction must never look like a working Wine.
    let part = dest.with_extension("part");
    let _ = fs::remove_dir_all(&part);
    let (from, to) = (archive.clone(), part.clone());
    tokio::task::spawn_blocking(move || extract_tar_xz(&from, &to)).await??;
    if !part.join("bin/wine").exists() {
        bail!("The downloaded Wine is incomplete. Try again");
    }
    let _ = fs::remove_dir_all(&dest);
    fs::rename(&part, &dest)?;
    let _ = fs::remove_file(&archive);
    Ok(dest)
}

fn refuse_while_studio_is_open(paths: &AppPaths) -> Result<()> {
    if studio_among(&programs_in_prefix(&paths.prefix_dir)) {
        bail!("Roblox Studio is open. Save your work, close Studio and try again");
    }
    Ok(())
}

/// Moves to the newest patched Wine, keeping the current one. Returns its tag, or nothing if there is
/// no newer one.
pub async fn update_kombucha(
    client: &reqwest::Client,
    paths: &AppPaths,
    on_progress: Option<ProgressCallback>,
) -> Result<Option<String>> {
    refuse_while_studio_is_open(paths)?;
    let release = latest_kombucha(client)
        .await
        .context("Could not check for a new Wine. Check your internet connection")?;
    if kombucha_tags(paths).0.as_deref() == Some(release.tag_name.as_str()) {
        return Ok(None);
    }
    let dir = install_kombucha(client, paths, &release, on_progress).await?;
    refuse_while_studio_is_open(paths)?;
    use_wine(&paths.runners_dir, &dir)?;
    Ok(Some(release.tag_name))
}

/// Changes places between the current patched Wine and the previous one. Returns the one now in use.
pub fn previous_kombucha(paths: &AppPaths) -> Result<String> {
    refuse_while_studio_is_open(paths)?;
    let previous = fs::read_link(paths.runners_dir.join(PREVIOUS_WINE))
        .ok()
        .filter(|dir| dir.join("bin/wine").exists())
        .context("There is no previous Wine on this computer yet")?;
    use_wine(&paths.runners_dir, &previous)?;
    kombucha_tags(paths).0.context("The previous Wine is gone")
}

/// Only these two are kept: each one takes about 140 MB.
fn use_wine(runners_dir: &Path, dir: &Path) -> Result<()> {
    let (current, previous) = (
        runners_dir.join(CURRENT_WINE),
        runners_dir.join(PREVIOUS_WINE),
    );
    let old = fs::read_link(&current)
        .ok()
        .filter(|old| old.file_name() != dir.file_name());
    point_link(&current, dir)?;
    if let Some(old) = &old {
        point_link(&previous, old)?;
    }
    for entry in fs::read_dir(runners_dir)?.flatten() {
        // Compared by name: the same folder has two paths when the data folder is behind a link.
        let name = entry.file_name();
        let ours = name.to_string_lossy().starts_with("kombucha-2");
        let in_use = [Some(dir), old.as_deref()]
            .into_iter()
            .flatten()
            .any(|kept| kept.file_name() == Some(name.as_os_str()));
        if ours && !in_use {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

/// Brings the prefix to the Wine version now in use, which Wine would otherwise do with its own
/// window in front of Studio.
pub async fn refresh_prefix(
    bins: &WineBins,
    paths: &AppPaths,
    config: &AppConfig,
    on_progress: Option<ProgressCallback>,
) -> Result<()> {
    if !paths.prefix_dir.join("system.reg").exists() {
        return Ok(());
    }
    if let Some(cb) = &on_progress {
        cb(ProgressEvent {
            stage: "Preparing Wine".into(),
            detail: t("Getting ready to use another Wine version..."),
            fraction: 0.9,
        });
    }
    replace_other_wineserver(bins, paths, config)?;
    let env = build_wine_env(paths, config);
    run_wine_tool(&bins.wineboot, &["-u"], &env)
        .await
        .context("Wine could not update its files")?;
    remove_menu_builder_service(bins, &env).await;
    Ok(())
}

/// Without this, every start of Wine logs error 126.
async fn remove_menu_builder_service(bins: &WineBins, env: &BTreeMap<String, String>) {
    let _ = run_wine_tool(
        &bins.wine,
        &[
            "reg",
            "delete",
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\RunServices",
            "/v",
            "winemenubuilder",
            "/f",
        ],
        env,
    )
    .await;
}

fn extract_tar_xz(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir)?;
    let f = File::open(archive_path)?;
    let xz = XzDecoder::new(f);
    let mut archive = Archive::new(xz);

    // Strip top-level folder if tarball wraps `bin/`, `lib/`, `share/` inside a single root dir.
    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw_path = entry.path()?.into_owned();
        let comps: Vec<_> = raw_path.components().collect();
        let rel: PathBuf = if comps.len() > 1
            && !matches!(
                comps[0].as_os_str().to_str(),
                Some("bin" | "lib" | "lib64" | "share")
            ) {
            comps[1..].iter().collect()
        } else {
            comps.iter().collect()
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        entry.unpack(dest_dir.join(rel))?;
    }
    Ok(())
}

/// Builds the complete Wine environment table for running Studio and prefix tools.
pub fn build_wine_env(paths: &AppPaths, config: &AppConfig) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();

    env.insert(
        "WINEPREFIX".to_string(),
        paths.prefix_dir.to_string_lossy().to_string(),
    );
    env.insert("WINEARCH".to_string(), "win64".to_string());

    // Keep `winebrowser.exe` enabled so clicking "Log in via Browser" opens native Linux browser!
    let base_overrides = if config.renderer.uses_dxvk() {
        "d3d11,dxgi,d3d10core,d3d9=n;dxdiagn,winemenubuilder.exe,mscoree,mshtml="
    } else {
        "dxdiagn,winemenubuilder.exe,mscoree,mshtml="
    };
    let merged_overrides = merge_dll_overrides(
        base_overrides,
        config.env.get("WINEDLLOVERRIDES").map(String::as_str),
    );
    env.insert("WINEDLLOVERRIDES".to_string(), merged_overrides);

    if config.debug_logs {
        env.insert(
            "WINEDEBUG".to_string(),
            "warn+all,warn+debugstr".to_string(),
        );
    } else {
        env.insert(
            "WINEDEBUG".to_string(),
            "fixme-all,err-kerberos,err-ntlm,err-combase,warn+debugstr".to_string(),
        );
    }
    env.insert("XR_LOADER_DEBUG".to_string(), "none".to_string());
    // Required for Roblox Studio 0.749+ shipping mimalloc under Wine (matches Kombucha patch 0004).
    env.insert("MIMALLOC_FORCE_REDIRECT".to_string(), "1".to_string());

    match config.renderer {
        Renderer::Dxvk => {
            env.insert(
                "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS".to_string(),
                "--in-process-gpu --disable-gpu-compositing --use-angle=vulkan".to_string(),
            );
            env.insert("WINE_D3D_CONFIG".to_string(), "renderer=vulkan".to_string());
            env.insert(
                "DXVK_STATE_CACHE_PATH".to_string(),
                paths.dxvk_cache_dir.to_string_lossy().to_string(),
            );
            env.insert("DXVK_LOG_PATH".to_string(), "none".to_string());
            // Show Studio the real NVIDIA card. Don't force vertical sync here: it held Studio at 58 FPS
            // with uneven frames, and Wayland compositors already prevent tearing.
            env.insert(
                "DXVK_CONFIG".to_string(),
                "dxgi.hideNvidiaGpu = False".to_string(),
            );
            if !config.debug_logs {
                env.insert("DXVK_LOG_LEVEL".to_string(), "warn".to_string());
            }
        }
        Renderer::Vulkan => {
            env.insert(
                "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS".to_string(),
                "--in-process-gpu --disable-gpu-compositing --use-angle=vulkan".to_string(),
            );
            env.insert("WINE_D3D_CONFIG".to_string(), "renderer=vulkan".to_string());
        }
        Renderer::D3d11 | Renderer::OpenGl => {
            env.insert(
                "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS".to_string(),
                "--in-process-gpu --disable-gpu-compositing --use-angle=gl".to_string(),
            );
            env.insert("WINE_D3D_CONFIG".to_string(), "renderer=gl".to_string());
        }
    }

    // Hybrid GPU PRIME selection (e.g., Intel UHD + NVIDIA RTX 3050).
    let gpus = detect_gpus();
    if let Some(chosen_gpu) = select_gpu(&gpus, &config.gpu_mode) {
        for (k, v) in gpu_env_overrides(chosen_gpu) {
            env.insert(k, v);
        }
    }

    // Native Wine Wayland driver mode (Wine 9+/11+): unset DISPLAY so winewayland.drv activates.
    if config.wine_wayland && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        env.insert("DISPLAY".to_string(), String::new());
    }

    // User custom env vars override defaults, except WINEDLLOVERRIDES which was safely merged above.
    for (k, v) in &config.env {
        if k.eq_ignore_ascii_case("WINEDLLOVERRIDES") {
            continue;
        }
        env.insert(k.clone(), v.clone());
    }

    env
}

/// Safely merges custom `WINEDLLOVERRIDES` rules without dropping required DXVK overrides
/// or disabling `winebrowser.exe` (which is required for Studio's browser OAuth login).
pub fn merge_dll_overrides(base: &str, custom: Option<&str>) -> String {
    let Some(raw) = custom.map(str::trim).filter(|s| !s.is_empty()) else {
        return base.to_string();
    };

    let mut kept = vec![base.to_string()];
    for rule in raw.split(';').map(str::trim).filter(|r| !r.is_empty()) {
        if let Some((dlls, mode)) = rule.split_once('=') {
            let touches_browser = dlls.split(',').any(|d| {
                let d_clean = d.trim().to_ascii_lowercase();
                d_clean == "winebrowser" || d_clean == "winebrowser.exe"
            });
            if touches_browser && mode.trim().is_empty() {
                tracing::warn!(
                    "Ignoring WINEDLLOVERRIDES rule '{rule}' that would disable winebrowser.exe (needed for OAuth login)"
                );
                continue;
            }
        }
        kept.push(rule.to_string());
    }
    kept.join(";")
}

/// Ensures the 64-bit Wine prefix is initialized and Studio shell folders / registry keys are configured.
pub async fn prepare_prefix(
    bins: &WineBins,
    paths: &AppPaths,
    config: &AppConfig,
    on_progress: Option<ProgressCallback>,
) -> Result<()> {
    replace_other_wineserver(bins, paths, config)?;
    release_stuck_buttons(bins, paths, config).await;
    let first_init = !paths.prefix_dir.join("system.reg").exists();
    fs::create_dir_all(&paths.prefix_dir)?;
    fs::create_dir_all(&paths.appdata_dir)?;
    // Ensure Temp and Roblox LocalStorage exist inside redirected Local AppData (required for Publish upload temp files & auth cookies).
    fs::create_dir_all(paths.appdata_dir.join("Temp"))?;
    fs::create_dir_all(paths.appdata_dir.join("Roblox").join("LocalStorage"))?;
    fs::create_dir_all(paths.appdata_dir.join("Roblox").join("logs"))?;

    let env = build_wine_env(paths, config);

    if first_init {
        if let Some(cb) = &on_progress {
            cb(ProgressEvent {
                stage: "Initializing Wine Prefix".into(),
                detail: t("Creating dedicated 64-bit Wine prefix (first-time setup)..."),
                fraction: 0.92,
            });
        }

        run_wine_tool(&bins.wineboot, &["-i"], &env)
            .await
            .context("Failed to initialize Wine prefix via wineboot")?;

        remove_menu_builder_service(bins, &env).await;

        // Map Local AppData, Documents, and Pictures to persistent host XDG folders.
        let appdata_win = linux_to_wine_path(&paths.appdata_dir);
        let _ = reg_add(
            bins,
            &env,
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
            "Local AppData",
            "REG_SZ",
            &appdata_win,
        )
        .await;

        if let Some(docs) = dirs::document_dir() {
            let _ = reg_add(
                bins,
                &env,
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
                "Personal",
                "REG_SZ",
                &linux_to_wine_path(&docs),
            )
            .await;
        }
        if let Some(pics) = dirs::picture_dir() {
            let _ = reg_add(
                bins,
                &env,
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
                "My Pictures",
                "REG_SZ",
                &linux_to_wine_path(&pics),
            )
            .await;
        }

        // Restart wineserver so redirected Local AppData / Temp take effect immediately on first session.
        let _ = run_wine_tool(&bins.wineboot, &["-r"], &env).await;
    }

    // Apply Wine UI polish (ClearType font smoothing, modern font substitutes, Hyprland/XWayland
    // focus fix, dark palette, Wayland driver preference, and legible default DPI) via a single regedit import.
    apply_wine_ui_polish(bins, paths, config, &env).await;

    // Apply idempotent Studio compatibility overrides (WebView2 anti-flicker win8 spoof, font replacement,
    // and native VC++ runtime overrides matching Kombucha) on both new and existing prefixes.
    apply_studio_registry_fixes(bins, &env).await;

    // Undo the channel override written by older releases so Studio follows LIVE again.
    if config.has_legacy_channel_override() {
        let _ = run_wine_tool(
            &bins.wine,
            &[
                "reg",
                "delete",
                r"HKCU\Software\ROBLOX Corporation\Environments\RobloxStudio\Channel",
                "/v",
                "www.roblox.com",
                "/f",
            ],
            &env,
        )
        .await;
    }

    Ok(())
}

/// Applies Wine UI polish in a single `regedit /S` import:
/// 1. ClearType subpixel font smoothing + modern Linux font substitutes (eliminates jagged fonts)
/// 2. Hyprland/XWayland focus & popup fixes (`UseTakeFocus=N`, `Managed=Y`, `Decorated=Y`)
/// 3. Dark Wine palette + Windows `AppsUseLightTheme=0` + Roblox Studio Dark Theme
/// 4. Native Wine Wayland driver (`wayland,x11`) when enabled in config
/// 5. Legible default DPI (`108` if user didn't specify a custom `dpi_scale`)
async fn apply_wine_ui_polish(
    bins: &WineBins,
    paths: &AppPaths,
    config: &AppConfig,
    env: &BTreeMap<String, String>,
) {
    // Use standard Windows 100% DPI (96) by default; fractional DPIs (e.g. 108) trigger a Qt/DXVK
    // 1px resize flicker loop on Studio's Device Emulator toolbar.
    let dpi = config.dpi_scale.unwrap_or(96);
    let graphics_drv = if config.wine_wayland {
        "wayland,x11"
    } else {
        "x11,wayland"
    };

    let mut reg = format!(
        concat!(
            "Windows Registry Editor Version 5.00\r\n\r\n",
            "[HKEY_CURRENT_USER\\Control Panel\\Desktop]\r\n",
            "\"FontSmoothing\"=\"2\"\r\n",
            "\"FontSmoothingType\"=dword:00000002\r\n",
            "\"FontSmoothingOrientation\"=dword:00000001\r\n",
            "\"FontSmoothingGamma\"=dword:00000578\r\n",
            "\"LogPixels\"=dword:{dpi:08x}\r\n\r\n",
            "[HKEY_LOCAL_MACHINE\\Software\\Microsoft\\Windows NT\\CurrentVersion\\FontSubstitutes]\r\n",
            "\"Segoe UI\"=\"Noto Sans\"\r\n",
            "\"MS Shell Dlg\"=\"Noto Sans\"\r\n",
            "\"MS Shell Dlg 2\"=\"Noto Sans\"\r\n",
            "\"Tahoma\"=\"Noto Sans\"\r\n",
            "\"Arial\"=\"Noto Sans\"\r\n",
            "\"Consolas\"=\"DejaVu Sans Mono\"\r\n\r\n",
            "[HKEY_CURRENT_USER\\Software\\Wine\\X11 Driver]\r\n",
            "\"UseTakeFocus\"=\"N\"\r\n",
            "\"Managed\"=\"Y\"\r\n",
            "\"Decorated\"=\"Y\"\r\n\r\n",
            "[HKEY_CURRENT_USER\\Software\\Wine\\Drivers]\r\n",
            "\"Graphics\"=\"{graphics_drv}\"\r\n\r\n",
        ),
        dpi = dpi,
        graphics_drv = graphics_drv,
    );

    if config.studio_dark_theme {
        reg.push_str(concat!(
            "[HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize]\r\n",
            "\"AppsUseLightTheme\"=dword:00000000\r\n",
            "\"SystemUsesLightTheme\"=dword:00000000\r\n\r\n",
            "[HKEY_CURRENT_USER\\Control Panel\\Colors]\r\n",
            "\"ActiveBorder\"=\"34 48 71\"\r\n",
            "\"ActiveTitle\"=\"19 27 42\"\r\n",
            "\"AppWorkSpace\"=\"15 23 42\"\r\n",
            "\"Background\"=\"11 15 23\"\r\n",
            "\"ButtonAlternateFace\"=\"30 41 59\"\r\n",
            "\"ButtonDkShadow\"=\"15 23 42\"\r\n",
            "\"ButtonFace\"=\"30 41 59\"\r\n",
            "\"ButtonHilight\"=\"51 65 85\"\r\n",
            "\"ButtonLight\"=\"41 53 72\"\r\n",
            "\"ButtonShadow\"=\"20 29 46\"\r\n",
            "\"ButtonText\"=\"241 245 249\"\r\n",
            "\"GrayText\"=\"148 163 184\"\r\n",
            "\"Hilight\"=\"14 165 233\"\r\n",
            "\"HilightText\"=\"255 255 255\"\r\n",
            "\"InactiveBorder\"=\"26 37 56\"\r\n",
            "\"InactiveTitle\"=\"15 23 42\"\r\n",
            "\"InactiveTitleText\"=\"148 163 184\"\r\n",
            "\"InfoText\"=\"241 245 249\"\r\n",
            "\"InfoWindow\"=\"19 27 42\"\r\n",
            "\"Menu\"=\"19 27 42\"\r\n",
            "\"MenuBar\"=\"19 27 42\"\r\n",
            "\"MenuHilight\"=\"14 165 233\"\r\n",
            "\"MenuText\"=\"241 245 249\"\r\n",
            "\"Scrollbar\"=\"30 41 59\"\r\n",
            "\"TitleText\"=\"241 245 249\"\r\n",
            "\"Window\"=\"19 27 42\"\r\n",
            "\"WindowFrame\"=\"34 48 71\"\r\n",
            "\"WindowText\"=\"241 245 249\"\r\n\r\n",
            "[HKEY_CURRENT_USER\\Software\\Roblox\\RobloxStudio\\QSettings\\Studio]\r\n",
            "\"Theme\"=\"Dark\"\r\n\r\n",
        ));
    }

    let reg_path = paths.cache_dir.join("linblox-ui-polish.reg");
    if fs::write(&reg_path, reg).is_ok() {
        let win_reg_path = linux_to_wine_path(&reg_path);
        let _ = run_wine_tool(&bins.wine, &["regedit", "/S", &win_reg_path], env).await;
    }
}

async fn reg_add(
    bins: &WineBins,
    env: &BTreeMap<String, String>,
    key: &str,
    value_name: &str,
    reg_type: &str,
    data: &str,
) -> Result<()> {
    run_wine_tool(
        &bins.wine,
        &[
            "reg", "add", key, "/v", value_name, "/t", reg_type, "/d", data, "/f",
        ],
        env,
    )
    .await
}

async fn run_wine_tool(bin: &Path, args: &[&str], env: &BTreeMap<String, String>) -> Result<()> {
    let status = tokio::process::Command::new(bin)
        .args(args)
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .with_context(|| format!("Failed to spawn {}", bin.display()))?;

    if !status.success() {
        bail!("{} {:?} exited with {}", bin.display(), args, status);
    }
    Ok(())
}

/// Translates CLI / `.desktop` arguments (`roblox-studio:...`, `roblox-studio-auth:...`, or local `.rbxl` files)
/// into arguments understood by `RobloxStudioBeta.exe`.
pub fn translate_studio_args(raw_args: &[String]) -> (Vec<String>, bool) {
    let mut out = Vec::with_capacity(raw_args.len());
    let mut is_auth_callback = false;

    for arg in raw_args {
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("roblox-studio-auth:") {
            is_auth_callback = true;
            out.push(trimmed.to_string());
        } else if trimmed.starts_with("roblox-studio:") || trimmed.starts_with('-') {
            out.push(trimmed.to_string());
        } else if let Some(file_uri) = trimmed.strip_prefix("file://") {
            let decoded = url_percent_decode(file_uri);
            out.push(linux_to_wine_path(Path::new(&decoded)));
        } else {
            let p = Path::new(trimmed);
            if p.exists()
                || trimmed.ends_with(".rbxl")
                || trimmed.ends_with(".rbxlx")
                || trimmed.ends_with(".rbxm")
                || trimmed.ends_with(".rbxmx")
            {
                out.push(linux_to_wine_path(p));
            } else {
                out.push(trimmed.to_string());
            }
        }
    }

    (out, is_auth_callback)
}

fn url_percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Launches `RobloxStudioBeta.exe` inside the configured Wine prefix, logging output to `studio-latest.log`.
pub fn spawn_studio_process(
    bins: &WineBins,
    paths: &AppPaths,
    config: &AppConfig,
    guid: &str,
    raw_args: &[String],
) -> Result<std::process::Child> {
    let studio_exe = paths.studio_exe(guid);
    if !studio_exe.exists() {
        bail!(
            "RobloxStudioBeta.exe not found at {}. Run installation first.",
            studio_exe.display()
        );
    }

    replace_other_wineserver(bins, paths, config)?;
    let env = build_wine_env(paths, config);
    let (translated_args, is_auth_callback) = translate_studio_args(raw_args);

    fs::create_dir_all(&paths.logs_dir)?;
    let log_path = if is_auth_callback {
        paths.logs_dir.join("studio-auth.log")
    } else {
        paths.logs_dir.join("studio-latest.log")
    };
    // Logs hold login links and account ids.
    let log_file = create_private(&log_path)?;
    let log_err = log_file.try_clone()?;

    let mut cmd = Command::new(&bins.wine);
    cmd.current_dir(paths.version_dir(guid));
    cmd.envs(&env);

    // On Wayland desktops with XWayland (`DISPLAY` set), unset `WAYLAND_DISPLAY` for Wine so it uses
    // `winex11.drv` instead of Wine 11's experimental `winewayland.drv`, which causes severe viewport/UI flickering in Studio.
    if should_force_xwayland(
        std::env::var_os("DISPLAY").is_some(),
        config.wine_wayland || config.env.contains_key("WAYLAND_DISPLAY"),
    ) {
        cmd.env_remove("WAYLAND_DISPLAY");
    }

    // Do not wrap `roblox-studio-auth:` callbacks in a separate virtual desktop so Wine IPC
    // delivers the OAuth token directly to the running Studio window.
    if config.virtual_desktop && !is_auth_callback {
        let res = if config.virtual_desktop_res.trim().is_empty() {
            "1920x1080"
        } else {
            config.virtual_desktop_res.trim()
        };
        cmd.arg("explorer");
        cmd.arg(format!("/desktop=RobloxStudio,{res}"));
    }

    cmd.arg(&studio_exe);
    cmd.args(&translated_args);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::from(log_file));
    cmd.stderr(Stdio::from(log_err));

    if config.xwayland_camera_fix && !config.wine_wayland && !is_auth_callback {
        crate::camera::keep_turning_in_background();
    }
    if config.hyprland_tile_studio && !is_auth_callback {
        crate::hyprland::tile_studio_in_background();
    }

    let child = cmd
        .spawn()
        .with_context(|| format!("Failed to launch {}", studio_exe.display()))?;

    Ok(child)
}

/// Runs the bundled Microsoft Edge WebView2 Evergreen installer inside the Wine prefix.
pub async fn install_bundled_webview2(
    bins: &WineBins,
    paths: &AppPaths,
    config: &AppConfig,
    guid: &str,
) -> Result<()> {
    let setup_exe = paths
        .version_dir(guid)
        .join("WebView2RuntimeInstaller")
        .join("MicrosoftEdgeWebview2Setup.exe");

    if !setup_exe.exists() {
        bail!(
            "Bundled WebView2 installer not found at {}. Install Roblox Studio first.",
            setup_exe.display()
        );
    }

    let env = build_wine_env(paths, config);
    let status = tokio::process::Command::new(&bins.wine)
        .arg(&setup_exe)
        .args(["/silent", "/install"])
        .envs(&env)
        .status()
        .await
        .context("Failed to execute MicrosoftEdgeWebview2Setup.exe")?;

    if !status.success() {
        bail!(
            "WebView2 installer exited with non-zero status: {status} (Note: browser OAuth login still works without WebView2)"
        );
    }
    Ok(())
}

pub fn spawn_wine_utility(
    bins: &WineBins,
    paths: &AppPaths,
    config: &AppConfig,
    tool: &str,
) -> Result<()> {
    let env = build_wine_env(paths, config);
    Command::new(&bins.wine)
        .arg(tool)
        .envs(&env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Failed to start {tool}"))?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum OtherWine {
    Nothing,
    Stop,
    StudioIsOpen,
}

/// Wine programs refuse to start while a `wineserver` of another version runs in the same prefix.
fn other_wine(running: Option<&str>, ours: &str, studio_open: bool) -> OtherWine {
    match running {
        Some(version) if version != ours && studio_open => OtherWine::StudioIsOpen,
        Some(version) if version != ours => OtherWine::Stop,
        _ => OtherWine::Nothing,
    }
}

/// Stops a server left behind by another Wine version. It can outlive Studio for hours, because
/// Studio's helper programs keep it running, and it would make every launch fail after a Wine update.
fn replace_other_wineserver(bins: &WineBins, paths: &AppPaths, config: &AppConfig) -> Result<()> {
    let version = |server: &Path| {
        let out = Command::new(server).arg("-v").output().ok()?;
        let text = [out.stdout, out.stderr].concat();
        Some(String::from_utf8_lossy(&text).trim().to_string()).filter(|text| !text.is_empty())
    };
    let programs = programs_in_prefix(&paths.prefix_dir);
    // `/proc/<pid>/exe` still runs after an update deleted the file.
    let running = wineserver_among(&programs).and_then(|proc| version(&proc.join("exe")));
    let Some(ours) = version(&bins.wineserver) else {
        return Ok(());
    };
    match other_wine(running.as_deref(), &ours, studio_among(&programs)) {
        OtherWine::Nothing => Ok(()),
        OtherWine::Stop => {
            tracing::info!("Stopping {} left running before using {ours}", running.unwrap_or_default());
            kill_wineserver(bins, paths, config)
        }
        OtherWine::StudioIsOpen => bail!(
            "Roblox Studio is open with another Wine version. Save your work, close Studio and try again."
        ),
    }
}

fn wineserver_among(programs: &[PathBuf]) -> Option<&PathBuf> {
    programs.iter().find(|proc| {
        let exe = fs::read_link(proc.join("exe")).unwrap_or_default();
        exe.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("wineserver"))
    })
}

fn studio_among(programs: &[PathBuf]) -> bool {
    programs.iter().any(|proc| {
        let command = fs::read(proc.join("cmdline")).unwrap_or_default();
        String::from_utf8_lossy(&command).contains("RobloxStudioBeta.exe")
    })
}

/// Studio still opens if this fails, so a problem here is only logged.
async fn release_stuck_buttons(bins: &WineBins, paths: &AppPaths, config: &AppConfig) {
    let programs = programs_in_prefix(&paths.prefix_dir);
    if !stuck_buttons::may_be_stuck(
        wineserver_among(&programs).is_some(),
        studio_among(&programs),
    ) {
        return;
    }
    let release = async {
        let program = paths.cache_dir.join("release-mouse-buttons.exe");
        fs::create_dir_all(&paths.cache_dir)?;
        fs::write(&program, stuck_buttons::release_program())?;
        let env = build_wine_env(paths, config);
        run_wine_tool(&bins.wine, &[&program.to_string_lossy()], &env).await
    };
    match tokio::time::timeout(Duration::from_secs(5), release).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("Mouse buttons may still be held in Wine: {e:#}"),
        Err(_) => tracing::warn!("Mouse buttons may still be held in Wine: no answer in 5 s"),
    }
}

/// The `/proc` folders of the programs that use this Wine prefix.
fn programs_in_prefix(prefix: &Path) -> Vec<PathBuf> {
    let wanted = [b"WINEPREFIX=", prefix.as_os_str().as_encoded_bytes()].concat();
    let processes = fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path());
    processes
        .filter(|proc| {
            let env = fs::read(proc.join("environ")).unwrap_or_default();
            env.split(|byte| *byte == 0).any(|var| var == wanted)
        })
        .collect()
}

pub fn kill_wineserver(bins: &WineBins, paths: &AppPaths, config: &AppConfig) -> Result<()> {
    let env = build_wine_env(paths, config);
    let _ = Command::new(&bins.wineserver).arg("-k").envs(&env).status();
    Ok(())
}

/// Returns true when Wine should run via `winex11.drv` (XWayland) instead of Wine 11's experimental
/// `winewayland.drv`, preventing severe viewport/widget flickering in Roblox Studio.
pub fn should_force_xwayland(has_x11_display: bool, user_explicit_wayland: bool) -> bool {
    has_x11_display && !user_explicit_wayland
}

/// Applies idempotent Studio registry overrides (Kombucha-compatible) in a single fast `regedit /S` pass:
/// - `msedgewebview2.exe -> Version = win8` (fixes WebView2/DirectComposition flickering in Wine Staging)
/// - `Fonts\Replacements -> Arial = Sans`
/// - Native VC++ runtime overrides (`msvcp140`, `vcruntime140`, `concrt140`, etc.) bundled by Studio
async fn apply_studio_registry_fixes(bins: &WineBins, env: &BTreeMap<String, String>) {
    const REG_CONTENT: &str = concat!(
        "Windows Registry Editor Version 5.00\r\n\r\n",
        "[HKEY_CURRENT_USER\\Software\\Wine\\AppDefaults\\msedgewebview2.exe]\r\n",
        "\"Version\"=\"win8\"\r\n\r\n",
        "[HKEY_CURRENT_USER\\Software\\Wine\\Fonts\\Replacements]\r\n",
        "\"Arial\"=\"Sans\"\r\n\r\n",
        "[HKEY_CURRENT_USER\\Software\\Wine\\DllOverrides]\r\n",
        "\"concrt140\"=\"native,builtin\"\r\n",
        "\"msvcp140\"=\"native,builtin\"\r\n",
        "\"msvcp140_1\"=\"native,builtin\"\r\n",
        "\"msvcp140_2\"=\"native,builtin\"\r\n",
        "\"msvcp140_codecvt_ids\"=\"native,builtin\"\r\n",
        "\"vccorlib140\"=\"native,builtin\"\r\n",
        "\"vcruntime140\"=\"native,builtin\"\r\n",
        "\"vcruntime140_1\"=\"native,builtin\"\r\n"
    );

    let tmp_reg =
        std::env::temp_dir().join(format!("linblox_overrides_{}.reg", std::process::id()));
    if fs::write(&tmp_reg, REG_CONTENT).is_ok() {
        let win_reg_path = linux_to_wine_path(&tmp_reg);
        let _ = run_wine_tool(&bins.wine, &["regedit", "/S", &win_reg_path], env).await;
        let _ = fs::remove_file(&tmp_reg);
    }
}

/// Clears stale Roblox Studio auth cookies & temporary upload files (fixing "Could not publish"
/// caused by desynced OAuth/ROBLOSECURITY sessions) without deleting user places or plugins.
pub fn reset_studio_auth_cache(paths: &AppPaths) -> Result<usize> {
    let mut removed = 0usize;
    let local_storage = paths.appdata_dir.join("Roblox").join("LocalStorage");
    for fname in [
        "RobloxCookies.dat",
        "memStorageCache.json",
        "appStorage.json",
    ] {
        let p = local_storage.join(fname);
        if p.exists() && fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }

    let temp_dir = paths.appdata_dir.join("Temp");
    if temp_dir.exists() {
        let _ = fs::remove_dir_all(&temp_dir);
        removed += 1;
    }
    fs::create_dir_all(&temp_dir)?;
    fs::create_dir_all(&local_storage)?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_wine_keeps_only_the_way_back() {
        let dir = std::env::temp_dir().join(format!("linblox_runners_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut paths = AppPaths::resolve().unwrap();
        paths.runners_dir = dir.clone();
        paths.prefix_dir = dir.join("no-prefix");
        let wine = |tag: &str| {
            let root = dir.join(format!("kombucha-{tag}"));
            fs::create_dir_all(root.join("bin")).unwrap();
            fs::write(root.join("bin/wine"), "").unwrap();
            root
        };
        let tags = || {
            let (current, previous) = kombucha_tags(&paths);
            (current.unwrap_or_default(), previous.unwrap_or_default())
        };
        for tag in ["20261", "20262", "20263"] {
            use_wine(&dir, &wine(tag)).unwrap();
        }
        assert_eq!(tags(), ("20263".into(), "20262".into()));
        assert!(!dir.join("kombucha-20261").exists());

        // The same folder, reached through a link.
        let link = dir.with_extension("link");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        wine("20264");
        use_wine(&link, &link.join("kombucha-20264")).unwrap();
        assert_eq!(tags(), ("20264".into(), "20263".into()));
        fs::remove_file(link).unwrap();
        use_wine(&dir, &wine("20262")).unwrap();
        use_wine(&dir, &wine("20263")).unwrap();

        assert_eq!(previous_kombucha(&paths).unwrap(), "20262");
        assert_eq!(tags(), ("20262".into(), "20263".into()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_server_of_another_wine_is_stopped_only_when_studio_is_closed() {
        let ours = "Wine 11.22";
        assert_eq!(other_wine(None, ours, false), OtherWine::Nothing);
        assert_eq!(other_wine(Some(ours), ours, true), OtherWine::Nothing);
        assert_eq!(other_wine(Some("Wine 11.23"), ours, false), OtherWine::Stop);
        assert_eq!(
            other_wine(Some("Wine 11.23"), ours, true),
            OtherWine::StudioIsOpen
        );
    }

    #[test]
    fn programs_are_found_by_their_prefix() {
        let prefix = std::env::temp_dir().join(format!("linblox-prefix-{}", std::process::id()));
        let mut program = Command::new("sleep")
            .arg("30")
            .env("WINEPREFIX", &prefix)
            .spawn()
            .unwrap();
        let found = programs_in_prefix(&prefix);
        program.kill().unwrap();
        program.wait().unwrap();
        assert_eq!(found, [PathBuf::from(format!("/proc/{}", program.id()))]);
        assert!(programs_in_prefix(&prefix.join("other")).is_empty());
    }

    #[test]
    fn translates_auth_and_place_file_arguments() {
        let args = vec![
            "roblox-studio-auth:1+launchmode:auth+token:abc".to_string(),
            "file:///home/developer/My%20Place.rbxl".to_string(),
        ];
        let (out, is_auth) = translate_studio_args(&args);
        assert!(is_auth);
        assert_eq!(out[0], "roblox-studio-auth:1+launchmode:auth+token:abc");
        assert_eq!(out[1], r"Z:\home\developer\My Place.rbxl");
    }

    #[test]
    fn merges_dll_overrides_preserving_dxvk_and_protecting_winebrowser() {
        let merged = merge_dll_overrides(
            "d3d11,dxgi=n;winemenubuilder.exe=",
            Some("winebrowser.exe=;dbghelp=n,b"),
        );
        assert!(merged.starts_with("d3d11,dxgi=n;winemenubuilder.exe="));
        assert!(merged.contains("dbghelp=n,b"));
        assert!(!merged.contains("winebrowser"));
    }

    #[test]
    fn forces_xwayland_unless_user_explicitly_sets_wayland() {
        assert!(should_force_xwayland(true, false));
        assert!(!should_force_xwayland(true, true));
        assert!(!should_force_xwayland(false, false));
    }
}
