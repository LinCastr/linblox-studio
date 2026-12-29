use crate::config::{AppConfig, InstallState};
use crate::i18n::{mark, t, tf};
use crate::paths::AppPaths;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{stream, StreamExt};
use md5::{Digest, Md5};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;

const CLIENT_VERSION_BASE: &str =
    "https://clientsettingscdn.roblox.com/v2/client-version/WindowsStudio64";
const CDN_MIRRORS: &[&str] = &[
    "https://setup.rbxcdn.com",
    "https://roblox-setup.cachefly.net",
    "https://s3.amazonaws.com/setup.roblox.com",
];

const APP_SETTINGS_XML: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n",
    "<Settings>\r\n",
    "        <ContentFolder>content</ContentFolder>\r\n",
    "        <BaseUrl>http://www.roblox.com</BaseUrl>\r\n",
    "</Settings>\r\n",
);

#[derive(Debug, Clone)]
pub struct ProgressEvent {
    pub stage: String,
    pub detail: String,
    pub fraction: f64,
}

pub type ProgressCallback = Arc<dyn Fn(ProgressEvent) + Send + Sync>;

#[derive(Debug, Clone, Deserialize)]
pub struct ClientVersionResponse {
    pub version: String,
    #[serde(rename = "clientVersionUpload")]
    pub client_version_upload: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestPackage {
    pub name: String,
    pub md5: String,
    pub packed_size: u64,
    pub unpacked_size: u64,
}

/// Queries Roblox's live ClientSettings CDN for the active WindowsStudio64 version & GUID.
///
/// Always LIVE: Roblox's terms disallow pinning older builds or using channels the account is not authorized for.
pub async fn fetch_latest_version(client: &reqwest::Client) -> Result<ClientVersionResponse> {
    let url = CLIENT_VERSION_BASE;

    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("Failed to reach {url}"))?
        .error_for_status()
        .with_context(|| format!("Roblox CDN returned error for {url}"))?
        .json::<ClientVersionResponse>()
        .await
        .context("Invalid JSON from clientsettingscdn.roblox.com")?;

    Ok(resp)
}

/// Picks the build to run. When Roblox's version server can't be reached, an installed Studio still opens.
fn choose_build(
    latest: Result<ClientVersionResponse>,
    installed: Option<(String, String)>,
) -> Result<(String, String)> {
    match (latest, installed) {
        (Ok(info), _) => Ok((info.client_version_upload, info.version)),
        (Err(e), Some(build)) => {
            tracing::warn!(
                "Could not check for Studio updates ({e:#}); opening the installed build"
            );
            Ok(build)
        }
        (Err(e), None) => Err(e),
    }
}

/// Puts a completely extracted build in place, so an interrupted install never looks finished.
fn activate_build(staging: &Path, version_dir: &Path) -> Result<()> {
    if !staging.join("RobloxStudioBeta.exe").exists() {
        bail!(
            "Installation finished but RobloxStudioBeta.exe was not found in {}",
            staging.display()
        );
    }
    if version_dir.exists() {
        fs::remove_dir_all(version_dir)?;
    }
    fs::rename(staging, version_dir).with_context(|| {
        format!(
            "Could not move the new Studio build to {}",
            version_dir.display()
        )
    })
}

/// Parses `<guid>-rbxPkgManifest.txt` (`v0` format).
pub fn parse_pkg_manifest(text: &str) -> Result<Vec<ManifestPackage>> {
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();

    let Some(&header) = lines.first() else {
        bail!("Empty rbxPkgManifest.txt");
    };
    if header != "v0" {
        bail!("Unsupported rbxPkgManifest version: {header}");
    }

    let body = &lines[1..];
    if !body.len().is_multiple_of(4) {
        bail!(
            "Malformed rbxPkgManifest.txt: expected multiples of 4 lines, got {}",
            body.len()
        );
    }

    let mut packages = Vec::with_capacity(body.len() / 4);
    for chunk in body.as_chunks::<4>().0 {
        let name = chunk[0].to_string();
        let md5 = chunk[1].to_lowercase();
        let packed_size = chunk[2]
            .parse::<u64>()
            .with_context(|| format!("Invalid packed size for {name}: {}", chunk[2]))?;
        let unpacked_size = chunk[3]
            .parse::<u64>()
            .with_context(|| format!("Invalid unpacked size for {name}: {}", chunk[3]))?;

        packages.push(ManifestPackage {
            name,
            md5,
            packed_size,
            unpacked_size,
        });
    }

    Ok(packages)
}

/// Scans `RobloxStudioInstaller.exe` binary bytes for the null-terminated JSON map of zip -> directory.
pub fn scan_installer_package_dirs(bytes: &[u8]) -> Option<BTreeMap<String, String>> {
    let mut start: Option<usize> = None;
    for i in 1..bytes.len().saturating_sub(1) {
        if bytes[i - 1] == 0 && bytes[i] == b'{' && bytes[i + 1] == b'"' {
            start = Some(i);
        } else if let Some(s) = start {
            if bytes[i] == 0 && i >= 2 && bytes[i - 1] == b'}' && bytes[i - 2] == b'"' {
                if let Ok(raw_map) =
                    serde_json::from_slice::<BTreeMap<String, String>>(&bytes[s..i])
                {
                    if raw_map.contains_key("RobloxStudio.zip")
                        && raw_map.keys().any(|k| k.ends_with(".zip"))
                    {
                        let normalized = raw_map
                            .into_iter()
                            .map(|(k, v)| {
                                let clean = v.replace('\\', "/").trim_matches('/').to_string();
                                (k, clean)
                            })
                            .collect();
                        return Some(normalized);
                    }
                }
                start = None;
            }
        }
    }
    None
}

/// Built-in verified directory mapping fallback for WindowsStudio64 packages.
pub fn fallback_package_dirs() -> BTreeMap<String, String> {
    let pairs = [
        ("ApplicationConfig.zip", "ApplicationConfig"),
        ("redist.zip", ""),
        ("RobloxStudio.zip", ""),
        ("Libraries.zip", ""),
        ("LibrariesQt5.zip", ""),
        ("WebView2.zip", ""),
        ("WebView2RuntimeInstaller.zip", "WebView2RuntimeInstaller"),
        ("content-avatar.zip", "content/avatar"),
        ("content-configs.zip", "content/configs"),
        ("content-fonts.zip", "content/fonts"),
        ("content-sky.zip", "content/sky"),
        ("content-sounds.zip", "content/sounds"),
        ("content-textures2.zip", "content/textures"),
        (
            "content-studio_svg_textures.zip",
            "content/studio_svg_textures",
        ),
        ("content-models.zip", "content/models"),
        ("content-qt_translations.zip", "content/qt_translations"),
        ("content-api-docs.zip", "content/api_docs"),
        ("content-textures3.zip", "PlatformContent/pc/textures"),
        ("content-terrain.zip", "PlatformContent/pc/terrain"),
        ("content-platform-fonts.zip", "PlatformContent/pc/fonts"),
        (
            "content-platform-dictionaries.zip",
            "PlatformContent/pc/shared_compression_dictionaries",
        ),
        ("extracontent-scripts.zip", "ExtraContent/scripts"),
        ("extracontent-luapackages.zip", "ExtraContent/LuaPackages"),
        ("extracontent-translations.zip", "ExtraContent/translations"),
        ("extracontent-models.zip", "ExtraContent/models"),
        ("extracontent-textures.zip", "ExtraContent/textures"),
        ("studiocontent-models.zip", "StudioContent/models"),
        ("studiocontent-textures.zip", "StudioContent/textures"),
        ("shaders.zip", "shaders"),
        ("BuiltInPlugins.zip", "BuiltInPlugins"),
        ("BuiltInStandalonePlugins.zip", "BuiltInStandalonePlugins"),
        ("Plugins.zip", "Plugins"),
        ("StudioFonts.zip", "StudioFonts"),
        ("ssl.zip", "ssl"),
    ];
    pairs
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Computes lowercase hex MD5 of a file on disk.
pub fn verify_file_md5(path: &Path, expected_md5: &str) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let mut file = File::open(path)?;
    let mut hasher = Md5::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = format!("{:x}", hasher.finalize());
    Ok(digest.eq_ignore_ascii_case(expected_md5))
}

async fn download_from_mirrors(
    client: &reqwest::Client,
    guid: &str,
    asset_name: &str,
    dest: &Path,
) -> Result<()> {
    let mut last_err = anyhow!("No CDN mirrors configured");
    let tmp_dest = dest.with_extension("part");

    for mirror in CDN_MIRRORS {
        let url = format!("{mirror}/{guid}-{asset_name}");
        match download_url_to_file(client, &url, &tmp_dest).await {
            Ok(()) => {
                tokio::fs::rename(&tmp_dest, dest)
                    .await
                    .with_context(|| format!("Failed to move {} into place", dest.display()))?;
                return Ok(());
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp_dest).await;
                last_err = e.context(format!("Mirror failed: {url}"));
            }
        }
    }

    Err(last_err)
}

/// Downloads a GitHub release asset and moves it to `dest` only if it matches
/// the `sha256:<hex>` digest reported by the releases API.
pub async fn download_verified(
    client: &reqwest::Client,
    url: &str,
    digest: Option<&str>,
    dest: &Path,
) -> Result<()> {
    let tmp = dest.with_extension("part");
    download_url_to_file(client, url, &tmp).await?;
    if let Err(e) = check_sha256(&tmp, digest) {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    tokio::fs::rename(&tmp, dest).await?;
    Ok(())
}

fn check_sha256(path: &Path, digest: Option<&str>) -> Result<()> {
    // Releases published before GitHub added asset digests have none to compare against.
    let Some(digest) = digest else {
        tracing::warn!(
            "No SHA256 digest published for {}; not verified",
            path.display()
        );
        return Ok(());
    };
    let mut hasher = sha2::Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut hasher)?;
    let actual = format!("sha256:{:x}", hasher.finalize());
    if !actual.eq_ignore_ascii_case(digest) {
        anyhow::bail!(
            "SHA256 mismatch for {}: expected {digest}, got {actual}",
            path.display()
        );
    }
    Ok(())
}

pub async fn download_url_to_file(client: &reqwest::Client, url: &str, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("GET {url} failed"))?
        .error_for_status()
        .with_context(|| format!("HTTP status error for {url}"))?;

    let mut file = tokio::fs::File::create(dest).await?;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.with_context(|| format!("Stream interrupted while reading {url}"))?;
        file.write_all(&bytes).await?;
    }
    file.flush().await?;
    Ok(())
}

/// Normalizes a raw ZIP entry path (converting Windows `\` to `/`, stripping leading slashes,
/// and rejecting `..` parent traversal). Returns `None` if the entry represents the root folder.
pub fn sanitize_zip_entry_path(raw_name: &str) -> Result<Option<PathBuf>> {
    let replaced = raw_name.replace('\\', "/");
    let trimmed = replaced.trim_start_matches('/');
    if trimmed.is_empty() {
        return Ok(None);
    }

    let mut clean = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Unsafe path inside zip archive: {raw_name}");
            }
        }
    }

    if clean.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(clean))
    }
}

/// Extracts a Roblox `.zip` archive into `dest_dir`, properly translating Windows `\` separators.
pub fn extract_roblox_zip(zip_path: &Path, dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir)?;
    let file = File::open(zip_path)
        .with_context(|| format!("Cannot open archive {}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .with_context(|| format!("Corrupt zip archive {}", zip_path.display()))?;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx)?;
        let raw_name = entry.name().to_string();
        let is_dir_hint = raw_name.ends_with('/') || raw_name.ends_with('\\') || entry.is_dir();

        let Some(rel_path) = sanitize_zip_entry_path(&raw_name)? else {
            continue;
        };

        let out_path = resolve_case_insensitive_dest(dest_dir, &rel_path);
        if is_dir_hint {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_file = File::create(&out_path)
                .with_context(|| format!("Failed to create {}", out_path.display()))?;
            io::copy(&mut entry, &mut out_file)?;
        }
    }

    Ok(())
}

/// Resolves each path component against existing case-variant directories in `base` so
/// Windows archives with inconsistent directory casing merge cleanly on ext4/btrfs.
pub fn resolve_case_insensitive_dest(base: &Path, rel: &Path) -> PathBuf {
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(target_os) = comp else {
            continue;
        };
        let target_str = target_os.to_string_lossy();
        let exact = cur.join(target_os);
        if exact.exists() {
            cur = exact;
            continue;
        }
        let matched = fs::read_dir(&cur).ok().and_then(|entries| {
            entries.flatten().find_map(|e| {
                let name = e.file_name();
                if name.to_string_lossy().eq_ignore_ascii_case(&target_str) {
                    Some(cur.join(name))
                } else {
                    None
                }
            })
        });
        cur = matched.unwrap_or(exact);
    }
    cur
}

/// Resolves the current LIVE version, downloads & verifies all Studio packages in parallel, extracts them,
/// and writes `AppSettings.xml` + `ClientSettings/ClientAppSettings.json`.
pub async fn ensure_studio_deployment(
    client: &reqwest::Client,
    paths: &AppPaths,
    config: &AppConfig,
    force_reinstall: bool,
    on_progress: Option<ProgressCallback>,
) -> Result<(String, String)> {
    let emit = |stage: &str, detail: &str, fraction: f64| {
        if let Some(cb) = &on_progress {
            cb(ProgressEvent {
                stage: stage.to_string(),
                detail: detail.to_string(),
                fraction: fraction.clamp(0.0, 1.0),
            });
        }
    };

    emit(
        mark("Checking Updates"),
        &t("Querying Roblox Studio CDN..."),
        0.02,
    );

    let state = InstallState::load(paths);
    let installed = state
        .installed_guid
        .filter(|guid| !force_reinstall && paths.studio_exe(guid).exists())
        .map(|guid| {
            (
                guid,
                state
                    .installed_version
                    .unwrap_or_else(|| "installed".into()),
            )
        });
    let (guid, version_str) = choose_build(fetch_latest_version(client).await, installed)?;

    let version_dir = paths.version_dir(&guid);
    let studio_exe = paths.studio_exe(&guid);

    if !force_reinstall && studio_exe.exists() {
        emit(
            mark("Configuring Studio"),
            &tf(
                "Studio {} ({}) already installed; updating FFlags",
                &[&version_str, &guid],
            ),
            0.85,
        );
        write_app_settings(&version_dir)?;
        write_fflags(&version_dir, Some(&paths.appdata_dir), config)?;
        return Ok((guid, version_str));
    }

    emit(
        mark("Fetching Manifest"),
        &tf(
            "Downloading package manifest for {} ({})...",
            &[&version_str, &guid],
        ),
        0.05,
    );

    let manifest_path = paths
        .downloads_dir
        .join(format!("{guid}-rbxPkgManifest.txt"));
    download_from_mirrors(client, &guid, "rbxPkgManifest.txt", &manifest_path).await?;
    let manifest_raw = tokio::fs::read_to_string(&manifest_path).await?;
    let mut packages = parse_pkg_manifest(&manifest_raw)?;

    // Fetch RobloxStudioInstaller.exe to dynamically scan package directory layout.
    let mut pkg_dirs = fallback_package_dirs();
    let installer_cache = paths
        .downloads_dir
        .join(format!("{guid}-RobloxStudioInstaller.exe"));
    if download_from_mirrors(client, &guid, "RobloxStudioInstaller.exe", &installer_cache)
        .await
        .is_ok()
    {
        if let Ok(bytes) = tokio::fs::read(&installer_cache).await {
            if let Some(scanned) = scan_installer_package_dirs(&bytes) {
                for (k, v) in scanned {
                    pkg_dirs.insert(k, v);
                }
            }
        }
    }

    // Filter out RobloxStudioInstaller.exe if listed in manifest, and ensure RobloxStudio.zip
    // is extracted LAST so RobloxStudioBeta.exe only exists once the deployment is complete.
    packages.retain(|p| p.name != "RobloxStudioInstaller.exe");
    packages.sort_by_key(|p| p.name == "RobloxStudio.zip");

    let staging_dir = paths.versions_dir.join(format!("{guid}.partial"));
    if staging_dir.exists() {
        fs::remove_dir_all(&staging_dir)?;
    }
    fs::create_dir_all(&staging_dir)?;

    let total = packages.len().max(1);
    let completed_dl = Arc::new(AtomicUsize::new(0));

    emit(
        mark("Downloading Packages"),
        &tf(
            "Downloading {} Studio packages from Roblox CDN...",
            &[&total],
        ),
        0.08,
    );

    let dl_results: Vec<Result<(ManifestPackage, PathBuf)>> = stream::iter(packages.clone())
        .map(|pkg| {
            let client = client.clone();
            let guid = guid.clone();
            let cache_file = paths.downloads_dir.join(&pkg.md5);
            let completed = completed_dl.clone();
            let on_progress = on_progress.clone();
            async move {
                let valid_cached = tokio::task::spawn_blocking({
                    let cache_file = cache_file.clone();
                    let md5 = pkg.md5.clone();
                    move || verify_file_md5(&cache_file, &md5)
                })
                .await??;

                if !valid_cached {
                    download_from_mirrors(&client, &guid, &pkg.name, &cache_file).await?;
                    let ok = tokio::task::spawn_blocking({
                        let cache_file = cache_file.clone();
                        let md5 = pkg.md5.clone();
                        move || verify_file_md5(&cache_file, &md5)
                    })
                    .await??;
                    if !ok {
                        let _ = tokio::fs::remove_file(&cache_file).await;
                        bail!("MD5 checksum mismatch after downloading {}", pkg.name);
                    }
                }

                let done = completed.fetch_add(1, Ordering::SeqCst) + 1;
                if let Some(cb) = &on_progress {
                    let frac = 0.08 + 0.52 * (done as f64 / total as f64);
                    cb(ProgressEvent {
                        stage: "Downloading Packages".to_string(),
                        detail: tf("[{}/{}] Verified {}", &[&done, &total, &pkg.name]),
                        fraction: frac,
                    });
                }

                Ok((pkg, cache_file))
            }
        })
        .buffer_unordered(6)
        .collect()
        .await;

    let mut verified_archives = Vec::with_capacity(dl_results.len());
    for res in dl_results {
        verified_archives.push(res?);
    }
    // Re-sort so RobloxStudio.zip is strictly extracted last!
    verified_archives.sort_by_key(|(pkg, _)| pkg.name == "RobloxStudio.zip");

    for (idx, (pkg, archive_path)) in verified_archives.iter().enumerate() {
        let sub_dir = match pkg_dirs.get(&pkg.name) {
            Some(s) => s.as_str(),
            None => {
                tracing::warn!(
                    "Unknown Studio package in manifest (extracting to root): {}",
                    pkg.name
                );
                ""
            }
        };

        let target_dir = if sub_dir.is_empty() {
            staging_dir.clone()
        } else {
            staging_dir.join(sub_dir)
        };

        let frac = 0.60 + 0.25 * ((idx + 1) as f64 / total as f64);
        emit(
            mark("Extracting Studio"),
            &tf("[{}/{}] Extracting {}...", &[&(idx + 1), &total, &pkg.name]),
            frac,
        );

        let archive_clone = archive_path.clone();
        let target_clone = target_dir.clone();
        tokio::task::spawn_blocking(move || extract_roblox_zip(&archive_clone, &target_clone))
            .await??;
    }

    emit(
        mark("Configuring Studio"),
        &t("Writing AppSettings.xml and Fast Flags..."),
        0.87,
    );
    write_app_settings(&staging_dir)?;
    write_fflags(&staging_dir, Some(&paths.appdata_dir), config)?;
    activate_build(&staging_dir, &version_dir)?;
    // The previous build stays usable until the new one is in place.
    cleanup_old_versions(&paths.versions_dir, &guid)?;
    let current: HashSet<&str> = packages.iter().map(|p| p.md5.as_str()).collect();
    remove_old_downloads(&paths.downloads_dir, &guid, &current);

    Ok((guid, version_str))
}

pub fn write_app_settings(version_dir: &Path) -> Result<()> {
    let mut f = File::create(version_dir.join("AppSettings.xml"))?;
    f.write_all(APP_SETTINGS_XML.as_bytes())?;
    Ok(())
}

pub fn write_fflags(
    version_dir: &Path,
    appdata_dir: Option<&Path>,
    config: &AppConfig,
) -> Result<()> {
    let flags = config.effective_fflags();
    let raw = serde_json::to_string_pretty(&flags)?;

    let settings_dir = version_dir.join("ClientSettings");
    fs::create_dir_all(&settings_dir)?;
    fs::write(settings_dir.join("ClientAppSettings.json"), &raw)?;

    // Also write to `%LOCALAPPDATA%\Roblox\ClientSettings\ClientAppSettings.json` (new Studio 2026+ path).
    if let Some(appdata) = appdata_dir {
        let modern_dir = appdata.join("Roblox").join("ClientSettings");
        fs::create_dir_all(&modern_dir)?;
        fs::write(modern_dir.join("ClientAppSettings.json"), &raw)?;
    }

    Ok(())
}

/// Deletes packages of earlier Studio builds; each build leaves more than half a gigabyte behind.
fn remove_old_downloads(downloads_dir: &Path, guid: &str, current: &HashSet<&str>) {
    let Ok(entries) = fs::read_dir(downloads_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(guid) && !current.contains(name.as_str()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn cleanup_old_versions(versions_dir: &Path, keep_guid: &str) -> Result<()> {
    let Ok(entries) = fs::read_dir(versions_dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name != keep_guid {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_studio_still_opens_when_the_version_server_is_down() {
        let down = || Err(anyhow::anyhow!("dns error"));
        let installed = Some(("version-a".to_string(), "0.1".to_string()));
        assert_eq!(
            choose_build(down(), installed.clone()).unwrap(),
            installed.clone().unwrap()
        );
        assert!(choose_build(down(), None)
            .unwrap_err()
            .to_string()
            .contains("dns error"));

        let live: ClientVersionResponse =
            serde_json::from_str(r#"{"version":"0.2","clientVersionUpload":"version-b"}"#).unwrap();
        assert_eq!(choose_build(Ok(live), installed).unwrap().0, "version-b");
    }

    #[test]
    fn old_downloads_are_removed_after_an_update() {
        let dir = std::env::temp_dir().join(format!("linblox-downloads-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in [
            "aaa",
            "bbb",
            "version-new-rbxPkgManifest.txt",
            "version-old-rbxPkgManifest.txt",
        ] {
            fs::write(dir.join(name), "").unwrap();
        }
        remove_old_downloads(&dir, "version-new", &HashSet::from(["aaa"]));
        let mut left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(left, ["aaa", "version-new-rbxPkgManifest.txt"]);
    }

    #[test]
    fn a_build_becomes_visible_only_when_complete() {
        let root = std::env::temp_dir().join(format!("linblox-activate-{}", std::process::id()));
        let (staging, live) = (root.join("version-b.partial"), root.join("version-b"));
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&live).unwrap();
        fs::write(live.join("RobloxStudioBeta.exe"), "old").unwrap();

        let incomplete = activate_build(&staging, &live);
        let kept = fs::read_to_string(live.join("RobloxStudioBeta.exe")).unwrap();
        fs::write(staging.join("RobloxStudioBeta.exe"), "new").unwrap();
        let complete = activate_build(&staging, &live);
        let replaced = fs::read_to_string(live.join("RobloxStudioBeta.exe")).unwrap();
        let staging_left = staging.exists();
        fs::remove_dir_all(&root).unwrap();

        assert!(incomplete.is_err());
        assert_eq!(
            kept, "old",
            "a failed install must not damage the working one"
        );
        complete.unwrap();
        assert_eq!(replaced, "new");
        assert!(!staging_left);
    }

    #[test]
    fn parses_rbx_pkg_manifest() {
        let sample = "v0\r\nApplicationConfig.zip\r\n9e6ce8a71b433d3e6802b3438b418c2d\r\n407\r\n388\r\nssl.zip\r\n5c347796a60897056e0b25eaafc43adc\r\n142498\r\n248842\r\n";
        let pkgs = parse_pkg_manifest(sample).unwrap();
        assert_eq!(pkgs.len(), 2);
        assert_eq!(pkgs[0].name, "ApplicationConfig.zip");
        assert_eq!(pkgs[0].packed_size, 407);
        assert_eq!(pkgs[1].name, "ssl.zip");
    }

    #[test]
    fn sanitizes_windows_backslash_zip_entries() {
        assert_eq!(sanitize_zip_entry_path(r"\").unwrap(), None);
        assert_eq!(
            sanitize_zip_entry_path(r"Packages\_Index\Roact.lua").unwrap(),
            Some(PathBuf::from("Packages/_Index/Roact.lua"))
        );
        assert!(sanitize_zip_entry_path(r"..\..\etc\passwd").is_err());
    }

    #[test]
    fn scans_embedded_installer_json() {
        let mut blob = vec![0x90, 0x00];
        blob.extend_from_slice(
            br#"{"ApplicationConfig.zip":"ApplicationConfig\\","RobloxStudio.zip":""}"#,
        );
        blob.push(0x00);
        blob.push(0xCC);

        let map = scan_installer_package_dirs(&blob).expect("should locate JSON");
        assert_eq!(
            map.get("ApplicationConfig.zip").map(String::as_str),
            Some("ApplicationConfig")
        );
        assert_eq!(map.get("RobloxStudio.zip").map(String::as_str), Some(""));
    }

    #[test]
    fn merges_case_variant_directories_on_case_sensitive_fs() {
        let tmp = std::env::temp_dir().join(format!("linblox_case_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("ExtraContent").join("LuaPackages")).unwrap();

        let resolved = resolve_case_insensitive_dest(
            &tmp,
            Path::new("extracontent/luapackages/Packages/Init.lua"),
        );
        assert_eq!(
            resolved,
            tmp.join("ExtraContent")
                .join("LuaPackages")
                .join("Packages")
                .join("Init.lua")
        );
        let _ = fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod sha256_tests {
    use super::*;

    #[test]
    fn rejects_wrong_sha256_digest() {
        let path = std::env::temp_dir().join(format!("linblox-sha-{}", std::process::id()));
        std::fs::write(&path, "abc").unwrap();
        let good = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(check_sha256(&path, Some(good)).is_ok());
        assert!(check_sha256(&path, Some("sha256:00")).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
