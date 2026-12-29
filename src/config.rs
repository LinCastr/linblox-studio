use crate::i18n::mark;
use crate::paths::{write_private, AppPaths};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Renderer {
    #[default]
    Dxvk,
    Vulkan,
    D3d11,
    OpenGl,
}

impl Renderer {
    pub const ALL: [Renderer; 4] = [
        Renderer::Dxvk,
        Renderer::Vulkan,
        Renderer::D3d11,
        Renderer::OpenGl,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Renderer::Dxvk => mark("DXVK (D3D11 over Vulkan — Recommended)"),
            Renderer::Vulkan => mark("Native Vulkan"),
            Renderer::D3d11 => mark("WineD3D (D3D11 over OpenGL)"),
            Renderer::OpenGl => mark("OpenGL"),
        }
    }

    pub fn uses_dxvk(self) -> bool {
        matches!(self, Renderer::Dxvk)
    }

    /// Returns the Roblox Studio graphics backend name to enable in FFlags.
    pub fn studio_backend_name(self) -> &'static str {
        match self {
            Renderer::Dxvk | Renderer::D3d11 => "D3D11",
            Renderer::Vulkan => "Vulkan",
            Renderer::OpenGl => mark("OpenGL"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WineSource {
    System,
    #[default]
    Kombucha,
    Custom,
}

impl WineSource {
    pub const ALL: [WineSource; 3] = [WineSource::System, WineSource::Kombucha, WineSource::Custom];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AiProvider {
    #[default]
    Template,
    Ollama,
    Gemini,
    OpenAi,
}

impl AiProvider {
    pub const ALL: [AiProvider; 4] = [
        AiProvider::Template,
        AiProvider::Ollama,
        AiProvider::Gemini,
        AiProvider::OpenAi,
    ];

    pub fn default_model(self) -> &'static str {
        match self {
            AiProvider::Template => "architect-v2",
            AiProvider::Ollama => "llama3:latest",
            AiProvider::Gemini => "gemini-2.5-flash",
            AiProvider::OpenAi => "gpt-4o-mini",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    pub provider: AiProvider,
    pub model: String,
    pub api_key: String,
    pub base_url: String,
    pub bridge_port: u16,
    pub auto_install_plugin: bool,
    pub watch_live_sync: bool,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            provider: AiProvider::Template,
            model: "architect-v2".to_string(),
            api_key: String::new(),
            base_url: "http://127.0.0.1:11434".to_string(),
            bridge_port: 44871,
            auto_install_plugin: true,
            watch_live_sync: true,
        }
    }
}

const SETTINGS_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// 0 when the file was saved by a release that did not have this field.
    #[serde(default)]
    pub settings_version: u32,
    /// `auto`, or one of `i18n::LANGUAGES`.
    pub language: String,
    pub renderer: Renderer,
    pub dxvk_version: String,
    pub gpu_mode: String,
    pub wine_source: WineSource,
    pub custom_wine_root: String,
    /// Channel saved by older releases. Read only to undo its Wine registry override; never written back.
    #[serde(rename = "channel", skip_serializing)]
    pub legacy_channel: String,
    pub virtual_desktop: bool,
    pub virtual_desktop_res: String,
    pub dpi_scale: Option<u32>,
    pub unlock_fps: bool,
    pub debug_logs: bool,
    pub auto_check_updates: bool,
    pub wine_wayland: bool,
    /// Hide the cursor while the right button turns Studio's camera, which XWayland requires.
    pub xwayland_camera_fix: bool,
    /// Tile Studio when it opens on Hyprland, so it does not cover the browser used to log in.
    pub hyprland_tile_studio: bool,
    /// Close the browser's authorization tab on Hyprland once Studio has received the login.
    pub hyprland_close_login_tab: bool,
    pub studio_dark_theme: bool,
    pub ai: AiSettings,
    pub env: BTreeMap<String, String>,
    pub fflags: BTreeMap<String, serde_json::Value>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            settings_version: SETTINGS_VERSION,
            language: "auto".to_string(),
            renderer: Renderer::Dxvk,
            dxvk_version: "3.2".to_string(),
            gpu_mode: "auto".to_string(),
            // Not system Wine: 11.23 draws the device toolbar that Studio keeps in a hidden panel,
            // so it flickers over the 3D view.
            wine_source: WineSource::Kombucha,
            custom_wine_root: String::new(),
            legacy_channel: String::new(),
            virtual_desktop: false,
            virtual_desktop_res: "1920x1080".to_string(),
            dpi_scale: None,
            unlock_fps: true,
            debug_logs: false,
            auto_check_updates: true,
            wine_wayland: false,
            xwayland_camera_fix: true,
            hyprland_tile_studio: true,
            hyprland_close_login_tab: true,
            studio_dark_theme: true,
            ai: AiSettings::default(),
            env: BTreeMap::new(),
            fflags: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    pub fn load(paths: &AppPaths) -> Result<Self> {
        if !paths.config_file.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&paths.config_file)
            .with_context(|| format!("Failed to read {}", paths.config_file.display()))?;
        Self::from_toml(&raw)
            .with_context(|| format!("Failed to parse TOML in {}", paths.config_file.display()))
    }

    fn from_toml(raw: &str) -> Result<Self> {
        let mut cfg: Self = toml::from_str(raw)?;
        // Releases up to 0.9.1 saved system Wine without asking, and it makes Studio flicker.
        if cfg.settings_version < SETTINGS_VERSION && cfg.wine_source == WineSource::System {
            cfg.wine_source = WineSource::Kombucha;
        }
        cfg.settings_version = SETTINGS_VERSION;
        Ok(cfg)
    }

    pub fn save(&self, paths: &AppPaths) -> Result<()> {
        if let Some(parent) = paths.config_file.parent() {
            fs::create_dir_all(parent)?;
        }
        let raw = toml::to_string_pretty(self).context("Failed to serialize config to TOML")?;
        write_private(&paths.config_file, &raw)
            .with_context(|| format!("Failed to write {}", paths.config_file.display()))?;
        Ok(())
    }

    /// True when an older release pointed Studio at a non-LIVE channel in the Wine registry.
    pub fn has_legacy_channel_override(&self) -> bool {
        let ch = self.legacy_channel.trim();
        !ch.is_empty() && !ch.eq_ignore_ascii_case("LIVE")
    }

    /// Computes the effective `ClientAppSettings.json` FFlags map combining renderer flags,
    /// optional 240 FPS unlocker, and custom user FFlags (user FFlags take highest priority).
    pub fn effective_fflags(&self) -> BTreeMap<String, serde_json::Value> {
        let mut out = BTreeMap::new();

        let target = self.renderer.studio_backend_name();
        for backend in ["D3D11", "Vulkan", "D3D11FL10", "OpenGL"] {
            let is_target = backend == target;
            out.insert(
                format!("FFlagDebugGraphicsPrefer{backend}"),
                serde_json::Value::Bool(is_target),
            );
            out.insert(
                format!("FFlagDebugGraphicsDisable{backend}"),
                serde_json::Value::Bool(!is_target),
            );
        }

        if self.unlock_fps {
            out.insert(
                "DFIntTaskSchedulerTargetFps".to_string(),
                serde_json::json!(fps_target(crate::display::fastest_refresh_rate())),
            );
        }

        for (k, v) in &self.fflags {
            out.insert(k.clone(), v.clone());
        }

        out
    }
}

/// More pictures than the fastest monitor shows only cost power and heat. Below 120, though, a picture
/// that is a little late is missed altogether, which measured worse than the extra work.
fn fps_target(refresh_rate: Option<u32>) -> u32 {
    refresh_rate.map_or(240, |rate| rate.clamp(120, 240))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallState {
    pub installed_guid: Option<String>,
    pub installed_version: Option<String>,
    pub dxvk_version: Option<String>,
    pub kombucha_tag: Option<String>,
    pub webview2_installed: bool,
}

impl InstallState {
    pub fn load(paths: &AppPaths) -> Self {
        let Ok(raw) = fs::read_to_string(&paths.state_file) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, paths: &AppPaths) -> Result<()> {
        if let Some(parent) = paths.state_file.parent() {
            fs::create_dir_all(parent)?;
        }
        let raw = serde_json::to_string_pretty(self)?;
        fs::write(&paths.state_file, raw)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_draws_as_many_pictures_as_the_monitor_shows() {
        assert_eq!(fps_target(Some(144)), 144);
        assert_eq!(fps_target(Some(60)), 120);
        assert_eq!(fps_target(Some(500)), 240);
        assert_eq!(fps_target(None), 240);
    }

    #[test]
    fn system_wine_saved_by_older_releases_is_replaced_once() {
        let old = AppConfig::from_toml("wine_source = \"system\"\nunlock_fps = false\n").unwrap();
        assert_eq!(old.wine_source, WineSource::Kombucha);
        assert!(!old.unlock_fps, "other settings are kept");

        // Choosing system Wine in this release must survive saving and loading.
        let mut chosen = old;
        chosen.wine_source = WineSource::System;
        let saved = toml::to_string_pretty(&chosen).unwrap();
        assert_eq!(
            AppConfig::from_toml(&saved).unwrap().wine_source,
            WineSource::System
        );

        let custom = AppConfig::from_toml("wine_source = \"custom\"\n").unwrap();
        assert_eq!(custom.wine_source, WineSource::Custom);
    }

    #[test]
    fn studio_wine_is_the_default_even_when_system_wine_exists() {
        // System Wine draws Studio's hidden device toolbar over the 3D view, which flickers.
        assert_eq!(AppConfig::default().wine_source, WineSource::Kombucha);
    }

    #[test]
    fn effective_fflags_sets_renderer_and_preserves_overrides() {
        let mut cfg = AppConfig {
            renderer: Renderer::Dxvk,
            unlock_fps: true,
            ..Default::default()
        };
        cfg.fflags
            .insert("DFIntTaskSchedulerTargetFps".into(), serde_json::json!(144));

        let flags = cfg.effective_fflags();
        assert_eq!(
            flags.get("FFlagDebugGraphicsPreferD3D11"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            flags.get("FFlagDebugGraphicsDisableVulkan"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            flags.get("DFIntTaskSchedulerTargetFps"),
            Some(&serde_json::json!(144))
        );
    }

    #[test]
    fn legacy_channel_and_forced_version_are_dropped_from_config() {
        let legacy = "channel = \"zbeta\"\nforced_version = \"version-0123456789abcdef\"\nunlock_fps = false\n";
        let cfg: AppConfig = toml::from_str(legacy).expect("older configs must still load");
        assert!(!cfg.unlock_fps, "unrelated settings must survive");
        assert!(cfg.has_legacy_channel_override());
        assert!(!AppConfig::default().has_legacy_channel_override());

        let saved = toml::to_string_pretty(&cfg).unwrap();
        assert!(
            !saved.contains("channel"),
            "channel must not be persisted:\n{saved}"
        );
        assert!(
            !saved.contains("forced_version"),
            "forced_version must not be persisted:\n{saved}"
        );
    }
}
