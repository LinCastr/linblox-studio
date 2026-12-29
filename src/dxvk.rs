use crate::cdn::{download_verified, ProgressCallback, ProgressEvent};
use crate::i18n::tf;
use crate::paths::AppPaths;
use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use std::fs::{self, File};
use std::io;
use std::path::Path;
use tar::Archive;

const DXVK_DLLS: &[&str] = &["d3d11.dll", "dxgi.dll", "d3d10core.dll", "d3d9.dll"];

/// Installs 64-bit DXVK DLLs directly into `version_dir` (Studio's executable folder).
pub async fn ensure_dxvk_installed(
    client: &reqwest::Client,
    paths: &AppPaths,
    dxvk_version: &str,
    version_dir: &Path,
    installed_marker: Option<&str>,
    on_progress: Option<ProgressCallback>,
) -> Result<()> {
    let ver = dxvk_version.trim().trim_start_matches('v');
    let all_present = DXVK_DLLS.iter().all(|dll| version_dir.join(dll).exists());
    if all_present && installed_marker == Some(ver) {
        return Ok(());
    }

    let archive_path = paths.cache_dir.join(format!("dxvk-{ver}.tar.gz"));
    if !archive_path.exists() {
        if let Some(cb) = &on_progress {
            cb(ProgressEvent {
                stage: "Installing DXVK".to_string(),
                detail: tf("Downloading DXVK v{} from GitHub...", &[&ver]),
                fraction: 0.90,
            });
        }
        let api = format!("https://api.github.com/repos/doitsujin/dxvk/releases/tags/v{ver}");
        let release: serde_json::Value = client
            .get(api)
            .header("User-Agent", "linblox-studio")
            .send()
            .await?
            .error_for_status()
            .with_context(|| format!("Failed to query DXVK v{ver} release"))?
            .json()
            .await?;
        let name = format!("dxvk-{ver}.tar.gz");
        let asset = release["assets"]
            .as_array()
            .and_then(|a| a.iter().find(|a| a["name"] == name.as_str()))
            .with_context(|| format!("DXVK release v{ver} has no {name}"))?;
        let url = asset["browser_download_url"]
            .as_str()
            .context("DXVK asset has no download URL")?;
        download_verified(client, url, asset["digest"].as_str(), &archive_path)
            .await
            .with_context(|| format!("Failed to download DXVK v{ver}"))?;
    }

    if let Some(cb) = &on_progress {
        cb(ProgressEvent {
            stage: "Installing DXVK".to_string(),
            detail: tf(
                "Extracting x64 Direct3D-to-Vulkan DLLs (DXVK v{})...",
                &[&ver],
            ),
            fraction: 0.94,
        });
    }

    let archive_clone = archive_path.clone();
    let dest_clone = version_dir.to_path_buf();
    tokio::task::spawn_blocking(move || extract_dxvk_x64(&archive_clone, &dest_clone)).await??;

    Ok(())
}

/// Removes local DXVK DLLs from `version_dir` when the user switches away from DXVK
/// so Wine's native D3D11/Vulkan/OpenGL backends are used cleanly.
pub fn remove_local_dxvk_dlls(version_dir: &Path) {
    for dll in DXVK_DLLS {
        let p = version_dir.join(dll);
        if p.exists() {
            let _ = fs::remove_file(p);
        }
    }
}

fn extract_dxvk_x64(tar_gz_path: &Path, version_dir: &Path) -> Result<()> {
    fs::create_dir_all(version_dir)?;
    let f = File::open(tar_gz_path)
        .with_context(|| format!("Cannot open {}", tar_gz_path.display()))?;
    let gz = GzDecoder::new(f);
    let mut archive = Archive::new(gz);

    let mut extracted = 0usize;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let is_x64 = path
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n == "x64")
            .unwrap_or(false);
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };

        if is_x64 && file_name.ends_with(".dll") {
            let out_path = version_dir.join(file_name);
            let mut out = File::create(&out_path)?;
            io::copy(&mut entry, &mut out)?;
            extracted += 1;
        }
    }

    if extracted == 0 {
        anyhow::bail!(
            "No x64 DLLs found inside DXVK archive {}",
            tar_gz_path.display()
        );
    }

    Ok(())
}
