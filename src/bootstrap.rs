use crate::cdn::{ensure_studio_deployment, ProgressCallback, ProgressEvent};
use crate::config::{AppConfig, InstallState};
use crate::desktop;
use crate::dxvk::{ensure_dxvk_installed, remove_local_dxvk_dlls};
use crate::history;
use crate::i18n::tf;
use crate::paths::AppPaths;
use crate::plugin::install_studio_ai_plugin;
use crate::recent;
use crate::rojo::{self, Source};
use crate::wine::{
    prepare_prefix, refresh_prefix, resolve_wine_bins, spawn_studio_process, WineBins,
};
use anyhow::Result;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct BootstrapOutcome {
    pub guid: String,
    pub version: String,
    pub wine_bins: WineBins,
}

pub fn build_http_client() -> Result<reqwest::Client> {
    let client = reqwest::Client::builder()
        .user_agent("RobloxStudio/WinInet linblox-studio/0.2")
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(600))
        .build()?;
    Ok(client)
}

/// Runs the full installation / update / Wine prefix / DXVK / AI Plugin preparation pipeline.
pub async fn bootstrap_studio(
    paths: &AppPaths,
    config: &AppConfig,
    force_reinstall: bool,
    on_progress: Option<ProgressCallback>,
) -> Result<BootstrapOutcome> {
    paths.ensure_dirs()?;
    let client = build_http_client()?;
    let mut state = InstallState::load(paths);

    let (guid, version) =
        ensure_studio_deployment(&client, paths, config, force_reinstall, on_progress.clone())
            .await?;

    let (wine_bins, kombucha_tag) =
        resolve_wine_bins(&client, paths, config, on_progress.clone()).await?;

    if state.kombucha_tag.is_some() && kombucha_tag.is_some() && state.kombucha_tag != kombucha_tag
    {
        refresh_prefix(&wine_bins, paths, config, on_progress.clone()).await?;
    }
    prepare_prefix(&wine_bins, paths, config, on_progress.clone()).await?;

    if config.ai.auto_install_plugin {
        let _ = install_studio_ai_plugin(paths, config.ai.bridge_port);
    }

    let version_dir = paths.version_dir(&guid);
    if config.renderer.uses_dxvk() {
        let prev_marker = if state.installed_guid.as_deref() == Some(guid.as_str()) {
            state.dxvk_version.as_deref()
        } else {
            None
        };
        ensure_dxvk_installed(
            &client,
            paths,
            &config.dxvk_version,
            &version_dir,
            prev_marker,
            on_progress.clone(),
        )
        .await?;
        state.dxvk_version = Some(
            config
                .dxvk_version
                .trim()
                .trim_start_matches('v')
                .to_string(),
        );
    } else {
        remove_local_dxvk_dlls(&version_dir);
        state.dxvk_version = None;
    }

    state.installed_guid = Some(guid.clone());
    state.installed_version = Some(version.clone());
    if kombucha_tag.is_some() {
        state.kombucha_tag = kombucha_tag;
    }
    state.save(paths)?;

    if let Some(cb) = &on_progress {
        cb(ProgressEvent {
            stage: "Ready".to_string(),
            detail: tf(
                "Roblox Studio {} ({}) + Linblox AI Plugin ready.",
                &[&version, &guid],
            ),
            fraction: 1.0,
        });
    }

    Ok(BootstrapOutcome {
        guid,
        version,
        wine_bins,
    })
}

/// Bootstraps Studio (or takes the fast-path for `roblox-studio-auth:` OAuth callbacks) and spawns `RobloxStudioBeta.exe`.
pub async fn bootstrap_and_launch(
    paths: &AppPaths,
    config: &AppConfig,
    args: &[String],
    on_progress: Option<ProgressCallback>,
) -> Result<std::process::Child> {
    paths.ensure_dirs()?;
    let is_auth = args
        .iter()
        .any(|a| a.trim().starts_with("roblox-studio-auth:"));
    let state = InstallState::load(paths);

    // Fast-path: deliver browser OAuth token straight to the currently installed Studio instance
    // without checking CDN updates or mutating files on disk.
    if is_auth {
        if let Some(guid) = state.installed_guid.as_deref() {
            if paths.studio_exe(guid).exists() {
                let client = build_http_client()?;
                let (wine_bins, _) = resolve_wine_bins(&client, paths, config, None).await?;
                return spawn_studio_process(&wine_bins, paths, config, guid, args);
            }
        }
    }

    let original = args;
    let mut args = args.to_vec();
    if let Some(source) = args.first().and_then(|a| Source::parse(a)) {
        let client = build_http_client()?;
        let place = rojo::prepare(&client, paths, &source, on_progress.clone()).await?;
        args[0] = place.to_string_lossy().into_owned();
    }

    let outcome = bootstrap_studio(paths, config, false, on_progress.clone()).await?;
    if let Some(cb) = &on_progress {
        cb(ProgressEvent {
            stage: "Launching Studio".to_string(),
            detail: tf("Starting RobloxStudioBeta.exe ({})...", &[&outcome.version]),
            fraction: 1.0,
        });
    }

    if let Some(item) = original.first() {
        if let Err(e) = recent::remember(paths, item) {
            tracing::warn!("Could not remember the opened place: {e:#}");
        }
        desktop::refresh_recent();
    }
    history::watch_places(paths, args.first().map(Path::new));
    spawn_studio_process(&outcome.wine_bins, paths, config, &outcome.guid, &args)
}
