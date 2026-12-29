use crate::cdn::{ProgressCallback, ProgressEvent};
use crate::i18n::{mark, t, tf};
use crate::paths::{runs_from_package, self_executable_path};
use anyhow::{anyhow, bail, Context, Result};
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tar::Archive;

pub const GITHUB_REPO: &str = "LinCastr/linblox-studio";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const TARBALL_ASSET_NAME: &str = "linblox-studio-linux-x86_64.tar.gz";
const APPIMAGE_ASSET_NAME: &str = "Linblox-Studio-x86_64.AppImage";
const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS";

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub tag_name: String,
    pub release_url: String,
    pub release_notes: String,
    pub asset_name: String,
    pub download_url: String,
    pub checksums_url: Option<String>,
    pub update_available: bool,
    pub is_appimage: bool,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

fn build_update_client() -> Result<reqwest::Client> {
    let client = reqwest::Client::builder()
        .user_agent(format!("linblox-studio/{CURRENT_VERSION}"))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(300))
        .build()?;
    Ok(client)
}

/// Detects whether the current process is running from an AppImage bundle.
pub fn is_running_as_appimage() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let appimage = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty());
    if appimage.is_none() {
        return false;
    }
    let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
    appdir
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| exe.starts_with(d))
        .unwrap_or(false)
        || exe.to_string_lossy().contains("/.mount_")
}

/// Checks GitHub Releases for a newer Linblox Studio version.
pub async fn check_for_updates() -> Result<UpdateInfo> {
    let client = build_update_client()?;
    let url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest");
    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("Failed to query GitHub releases API")?;

    if !resp.status().is_success() {
        bail!("GitHub releases API returned HTTP {}", resp.status());
    }

    let release: GithubRelease = resp
        .json()
        .await
        .context("Failed to parse GitHub release JSON")?;

    let latest_version = release.tag_name.trim().trim_start_matches('v').to_string();
    let is_appimage = is_running_as_appimage();

    // Prefer matching packaging format (AppImage vs native tarball), falling back to the other if needed.
    let preferred = if is_appimage {
        [APPIMAGE_ASSET_NAME, TARBALL_ASSET_NAME]
    } else {
        [TARBALL_ASSET_NAME, APPIMAGE_ASSET_NAME]
    };

    let selected_asset = preferred
        .iter()
        .find_map(|wanted| release.assets.iter().find(|a| a.name == *wanted))
        .ok_or_else(|| {
            anyhow!(
                "Release {} does not contain {} or {}",
                release.tag_name,
                TARBALL_ASSET_NAME,
                APPIMAGE_ASSET_NAME
            )
        })?;

    let checksums_url = release
        .assets
        .iter()
        .find(|a| a.name == CHECKSUMS_ASSET_NAME)
        .map(|a| a.browser_download_url.clone());

    let update_available = is_newer_version(CURRENT_VERSION, &latest_version);

    Ok(UpdateInfo {
        current_version: CURRENT_VERSION.to_string(),
        latest_version,
        tag_name: release.tag_name,
        release_url: release.html_url,
        release_notes: release.body,
        asset_name: selected_asset.name.clone(),
        download_url: selected_asset.browser_download_url.clone(),
        checksums_url,
        update_available,
        is_appimage: selected_asset.name == APPIMAGE_ASSET_NAME,
    })
}

/// Downloads, verifies (SHA256), and atomically replaces the current executable.
pub async fn perform_self_update(
    info: &UpdateInfo,
    on_progress: Option<ProgressCallback>,
) -> Result<PathBuf> {
    if runs_from_package() {
        bail!(
            "This copy was installed as a package. Download the new package from {} and install it.",
            info.release_url
        );
    }
    let target_path = self_executable_path()?;
    let target_dir = target_path.parent().ok_or_else(|| {
        anyhow!(
            "Cannot determine parent directory of {}",
            target_path.display()
        )
    })?;

    let client = build_update_client()?;

    let cs_url = info
        .checksums_url
        .as_ref()
        .context("Release has no SHA256SUMS; refusing to install an unverified binary")?;
    report(
        &on_progress,
        mark("Checking checksum"),
        &t("Fetching SHA256SUMS..."),
        0.05,
    );
    let checksums = client
        .get(cs_url)
        .send()
        .await?
        .error_for_status()
        .context("Failed to download SHA256SUMS")?
        .text()
        .await?;
    let expected = find_sha256_for_asset(&checksums, &info.asset_name)
        .with_context(|| format!("SHA256SUMS has no entry for {}", info.asset_name))?;

    report(
        &on_progress,
        mark("Downloading update"),
        &tf(
            "Downloading {} ({})...",
            &[&info.asset_name, &info.tag_name],
        ),
        0.1,
    );

    let resp = client
        .get(&info.download_url)
        .send()
        .await
        .with_context(|| format!("Failed to download {}", info.download_url))?;

    if !resp.status().is_success() {
        bail!("Download failed with HTTP {}", resp.status());
    }

    let total_bytes = resp.content_length().unwrap_or(0);
    let tmp_download = target_dir.join(format!(".linblox-update-{}.tmp", std::process::id()));

    let mut file = fs::File::create(&tmp_download).with_context(|| {
        format!(
            "Cannot write update temp file in {} (check permissions)",
            target_dir.display()
        )
    })?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut stream = resp.bytes_stream();

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.context("Stream error while downloading update")?;
        file.write_all(&bytes)?;
        hasher.update(&bytes);
        downloaded += bytes.len() as u64;

        if total_bytes > 0 {
            let frac = 0.1 + 0.75 * (downloaded as f64 / total_bytes as f64);
            report(
                &on_progress,
                mark("Downloading update"),
                &format!(
                    "{:.1} / {:.1} MB",
                    downloaded as f64 / 1_048_576.0,
                    total_bytes as f64 / 1_048_576.0
                ),
                frac,
            );
        }
    }
    file.flush()?;
    drop(file);

    let actual_sha = format!("{:x}", hasher.finalize());
    if !actual_sha.eq_ignore_ascii_case(&expected) {
        let _ = fs::remove_file(&tmp_download);
        bail!(
            "SHA256 mismatch for {}: expected {}, got {}",
            info.asset_name,
            expected,
            actual_sha
        );
    }

    report(
        &on_progress,
        mark("Installing update"),
        &t("Replacing executable..."),
        0.9,
    );

    let staged_binary = if info.asset_name.ends_with(".tar.gz") {
        let extracted = target_dir.join(format!(".linblox-bin-{}.tmp", std::process::id()));
        extract_binary_from_tarball(&tmp_download, &extracted)?;
        let _ = fs::remove_file(&tmp_download);
        extracted
    } else {
        tmp_download
    };

    fs::set_permissions(&staged_binary, fs::Permissions::from_mode(0o755))?;
    fs::rename(&staged_binary, &target_path).with_context(|| {
        format!(
            "Failed to replace {} with updated binary",
            target_path.display()
        )
    })?;

    report(
        &on_progress,
        mark("Update complete"),
        &tf(
            "Updated to {}! Restart Linblox Studio to use the new version.",
            &[&info.tag_name],
        ),
        1.0,
    );

    Ok(target_path)
}

fn extract_binary_from_tarball(tarball_path: &Path, dest_binary: &Path) -> Result<()> {
    let tar_gz = fs::File::open(tarball_path)?;
    let dec = GzDecoder::new(tar_gz);
    let mut archive = Archive::new(dec);

    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let path = entry.path()?;
        let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if file_name == "linblox-studio" && entry.header().entry_type().is_file() {
            entry.unpack(dest_binary)?;
            return Ok(());
        }
    }

    bail!("Tarball does not contain a 'linblox-studio' executable");
}

fn report(cb: &Option<ProgressCallback>, stage: &str, detail: &str, fraction: f64) {
    if let Some(f) = cb {
        f(ProgressEvent {
            stage: stage.to_string(),
            detail: detail.to_string(),
            fraction: fraction.clamp(0.0, 1.0),
        });
    }
}

/// Decides whether to tell the user about `tag`, remembering the answer in `marker`.
pub fn should_announce(marker: &Path, tag: &str, repeat_after: Duration) -> bool {
    let seen = fs::read_to_string(marker).is_ok_and(|t| t == tag);
    let age = fs::metadata(marker)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok());
    if seen && age.is_some_and(|age| age < repeat_after) {
        return false;
    }
    let _ = fs::write(marker, tag);
    true
}

/// Compares dotted numeric semantic versions (`major.minor.patch`), ignoring optional leading `v` or `-pre` suffixes.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => latest.trim().trim_start_matches('v') != current.trim().trim_start_matches('v'),
    }
}

fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let clean = s.trim().trim_start_matches('v');
    let core = clean.split('-').next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

fn find_sha256_for_asset(checksums_text: &str, asset_name: &str) -> Option<String> {
    for line in checksums_text.lines() {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == asset_name && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_notice_appears_once_a_day_per_version() {
        let marker = std::env::temp_dir().join(format!("linblox-notice-{}", std::process::id()));
        let day = Duration::from_secs(24 * 60 * 60);
        let first = should_announce(&marker, "v1.0.0", day);
        let same_day = should_announce(&marker, "v1.0.0", day);
        let next_day = should_announce(&marker, "v1.0.0", Duration::ZERO);
        let newer = should_announce(&marker, "v1.1.0", day);
        let _ = fs::remove_file(&marker);
        assert_eq!(
            [first, same_day, next_day, newer],
            [true, false, true, true]
        );
    }

    #[test]
    fn compares_semver_versions_accurately() {
        assert!(is_newer_version("0.2.0", "0.3.0"));
        assert!(is_newer_version("0.2.0", "v0.2.1"));
        assert!(is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("0.3.0", "0.3.0"));
        assert!(!is_newer_version("0.3.0", "0.2.9"));
    }

    #[test]
    fn parses_sha256sums_lines() {
        let sample = "\
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  linblox-studio-linux-x86_64.tar.gz
fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210 *Linblox-Studio-x86_64.AppImage
";
        assert_eq!(
            find_sha256_for_asset(sample, "linblox-studio-linux-x86_64.tar.gz").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(
            find_sha256_for_asset(sample, "Linblox-Studio-x86_64.AppImage").as_deref(),
            Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210")
        );
        assert_eq!(find_sha256_for_asset(sample, "missing.tar.gz"), None);
    }
}
