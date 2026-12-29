//! Packs what is needed to investigate a problem into one ZIP that is safe to attach to an issue.

use crate::config::{AppConfig, InstallState};
use crate::crash::CRASH_LOG;
use crate::gpu::detect_gpus;
use crate::logs::{read_log_tail, redact, redact_names, without_game_output};
use crate::paths::AppPaths;
use crate::wine::resolve_local_wine_bins;
use anyhow::{Context, Result};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use zip::write::SimpleFileOptions;

const LOG_TAIL: u64 = 512 * 1024;
/// The run with the problem and the one before it, for comparison.
const STUDIO_LOGS: usize = 2;
const SAFE_ENV_PREFIXES: [&str; 7] = ["WINE", "DXVK", "VKD3D", "MESA", "VK_", "__", "DRI_"];

/// Writes `linblox-diagnostics-<time>.zip` into `folder` and returns its path.
pub fn save(paths: &AppPaths, config: &AppConfig, folder: &Path) -> Result<PathBuf> {
    save_as(paths, config, folder, &own_names())
}

/// Where people look for a file they just saved.
pub fn default_folder(paths: &AppPaths) -> PathBuf {
    dirs::download_dir()
        .filter(|dir| dir.is_dir())
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| paths.cache_dir.clone())
}

fn save_as(
    paths: &AppPaths,
    config: &AppConfig,
    folder: &Path,
    names: &[String],
) -> Result<PathBuf> {
    let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let target = folder.join(format!("linblox-diagnostics-{time}.zip"));
    let mut files = vec![
        ("report.txt".to_string(), report(paths, config)),
        ("settings.toml".to_string(), shareable_settings(config)?),
    ];
    for name in ["studio-latest.log", "studio-auth.log", CRASH_LOG] {
        if let Ok(text) = read_log_tail(&paths.logs_dir.join(name), LOG_TAIL) {
            files.push((name.to_string(), text));
        }
    }
    let studio_logs = newest_logs(&paths.appdata_dir.join("Roblox").join("logs"), STUDIO_LOGS);
    for (index, log) in studio_logs.iter().enumerate() {
        if let Ok(text) = read_log_tail(log, LOG_TAIL) {
            let name = format!("roblox-studio-{}.log", index + 1);
            files.push((name, without_game_output(&text)));
        }
    }

    let file =
        File::create(&target).with_context(|| format!("Could not create {}", target.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    for (name, text) in files {
        zip.start_file(name, SimpleFileOptions::default())?;
        zip.write_all(redact_names(&redact(&text), names).as_bytes())?;
    }
    zip.finish()?;
    Ok(target)
}

fn newest_logs(folder: &Path, count: usize) -> Vec<PathBuf> {
    let mut logs: Vec<_> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "log"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    logs.sort_by(|a, b| b.cmp(a));
    logs.into_iter().take(count).map(|(_, path)| path).collect()
}

/// The settings without the API key and without variables that could hold a secret.
fn shareable_settings(config: &AppConfig) -> Result<String> {
    let mut config = config.clone();
    if !config.ai.api_key.is_empty() {
        config.ai.api_key = "[removed]".into();
    }
    for (name, value) in &mut config.env {
        if !SAFE_ENV_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            *value = "[removed]".into();
        }
    }
    Ok(toml::to_string_pretty(&config)?)
}

fn report(paths: &AppPaths, config: &AppConfig) -> String {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| "not set".into());
    let state = InstallState::load(paths);
    let wine = match resolve_local_wine_bins(paths, config) {
        Ok(bins) => format!("{} ({})", bins.version_string(), bins.wine.display()),
        Err(e) => format!("not found: {e:#}"),
    };
    let studio = match &state.installed_guid {
        Some(guid) => format!(
            "{} ({guid}), program present: {}",
            state.installed_version.as_deref().unwrap_or("unknown"),
            paths.studio_exe(guid).exists()
        ),
        None => "not installed".into(),
    };
    let install = if crate::updater::is_running_as_appimage() {
        "AppImage"
    } else {
        "binary"
    };
    let os = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let memory = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let cpu = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();

    let mut lines = vec![
        format!(
            "Linblox Studio: {} ({install})",
            crate::updater::CURRENT_VERSION
        ),
        format!("Roblox Studio: {studio}"),
        format!("Wine: {wine}"),
        format!("Renderer: {}", config.renderer.label()),
        format!("System: {}", field(&os, "PRETTY_NAME=").trim_matches('"')),
        format!("Kernel: {}", output("uname", &["-r"])),
        format!(
            "Desktop: {} on {}",
            env("XDG_CURRENT_DESKTOP"),
            env("XDG_SESSION_TYPE")
        ),
        format!(
            "Displays: WAYLAND_DISPLAY {}, DISPLAY {}",
            env("WAYLAND_DISPLAY"),
            env("DISPLAY")
        ),
        format!(
            "CPU: {}",
            field(&cpu, "model name").trim_start_matches([' ', '\t', ':'])
        ),
        format!(
            "Memory: {} total, {} available",
            field(&memory, "MemTotal:"),
            field(&memory, "MemAvailable:")
        ),
        format!(
            "Disk:\n{}",
            output("df", &["-h", &paths.data_dir.to_string_lossy()])
        ),
    ];
    lines.extend(
        detect_gpus()
            .iter()
            .map(|gpu| format!("Graphics card: {}", gpu.display_label())),
    );
    let drivers = ["/usr/share/vulkan/icd.d", "/etc/vulkan/icd.d"];
    lines.push(format!(
        "Vulkan drivers: {}",
        drivers.map(file_names).concat().join(", ")
    ));
    lines.join("\n") + "\n"
}

fn field<'a>(text: &'a str, start: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.strip_prefix(start))
        .unwrap_or("unknown")
        .trim()
}

fn file_names(folder: &str) -> Vec<String> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

fn output(program: &str, args: &[&str]) -> String {
    match Command::new(program).args(args).output() {
        Ok(out) => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        Err(e) => format!("unknown ({e})"),
    }
}

/// The names that identify this computer and its user.
fn own_names() -> Vec<String> {
    let home =
        dirs::home_dir().and_then(|home| Some(home.file_name()?.to_string_lossy().into_owned()));
    [
        std::env::var("USER").ok(),
        home,
        Some(output("uname", &["-n"])),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn the_file_has_the_logs_but_no_secrets_names_or_game_output() {
        let root = std::env::temp_dir().join(format!("linblox-diagnostics-{}", std::process::id()));
        let mut paths = AppPaths::resolve().unwrap();
        paths.data_dir = root.clone();
        paths.logs_dir = root.join("logs");
        paths.appdata_dir = root.join("appdata");
        paths.state_file = root.join("state.json");
        let studio_logs = paths.appdata_dir.join("Roblox/logs");
        fs::create_dir_all(&paths.logs_dir).unwrap();
        fs::create_dir_all(&studio_logs).unwrap();
        fs::write(
            paths.logs_dir.join("studio-latest.log"),
            "wine: page fault, token=LEAK1\n",
        )
        .unwrap();
        fs::write(
            paths.logs_dir.join("studio-crash.log"),
            "vkQueueSubmit2 Exception, token=LEAK5\n",
        )
        .unwrap();
        fs::write(
            studio_logs.join("a_last.log"),
            concat!(
                "2026-12-29T00:00:00.000Z,1,a,6 [FLog::StudioKeyEvents] open place mariapc\n",
                "2026-12-29T00:00:01.000Z,1,a,6 [FLog::Output] LEAK2 plot of my game\n",
            ),
        )
        .unwrap();
        let mut config = AppConfig::default();
        config.ai.api_key = "LEAK3".into();
        config.env.insert("MY_SERVICE".into(), "LEAK4".into());
        config.env.insert("DXVK_HUD".into(), "fps".into());

        let saved = save_as(&paths, &config, &root, &["mariapc".into()]);
        let mut zip = zip::ZipArchive::new(File::open(saved.unwrap()).unwrap()).unwrap();
        let mut all = String::new();
        for index in 0..zip.len() {
            let mut file = zip.by_index(index).unwrap();
            all.push_str(&format!("== {}\n", file.name()));
            file.read_to_string(&mut all).unwrap();
        }
        fs::remove_dir_all(&root).unwrap();

        for expected in [
            "== report.txt",
            "== settings.toml",
            "page fault",
            "vkQueueSubmit2 Exception",
            "open place",
            "DXVK_HUD = \"fps\"",
        ] {
            assert!(all.contains(expected), "{expected} missing in:\n{all}");
        }
        for leaked in ["LEAK", "mariapc"] {
            assert!(!all.contains(leaked), "{leaked} leaked in:\n{all}");
        }
    }
}
