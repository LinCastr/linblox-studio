use crate::paths::AppPaths;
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
            Renderer::Dxvk => "DXVK (D3D11 over Vulkan — Recommended)",
            Renderer::Vulkan => "Native Vulkan",
            Renderer::D3d11 => "WineD3D (D3D11 over OpenGL)",
            Renderer::OpenGl => "OpenGL",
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
            Renderer::OpenGl => "OpenGL",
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

    pub fn label(self) -> &'static str {
        match self {
            WineSource::System => "System Wine (/usr/bin/wine)",
            WineSource::Kombucha => "Patched Studio Wine (Auto-download Kombucha)",
            WineSource::Custom => "Custom Wine Root Directory",
        }
    }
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

    pub fn label(self) -> &'static str {
        match self {
            AiProvider::Template => "Instant Game Architect (Built-in Procedural — Zero Latency)",
            AiProvider::Ollama => "Local Ollama LLM (Zero-Key Local — e.g. llama3:latest)",
            AiProvider::Gemini => "Google Gemini API (gemini-2.5-flash / pro)",
            AiProvider::OpenAi => "OpenAI-Compatible API (OpenAI / OpenRouter / Groq)",
        }
    }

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub renderer: Renderer,
    pub dxvk_version: String,
    pub gpu_mode: String,
    pub wine_source: WineSource,
    pub custom_wine_root: String,
    pub channel: String,
    pub forced_version: String,
    pub virtual_desktop: bool,
    pub virtual_desktop_res: String,
    pub dpi_scale: Option<u32>,
    pub unlock_fps: bool,
    pub debug_logs: bool,
    pub auto_check_updates: bool,
    pub wine_wayland: bool,
    pub studio_dark_theme: bool,
    pub ai: AiSettings,
    pub env: BTreeMap<String, String>,
    pub fflags: BTreeMap<String, serde_json::Value>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            renderer: Renderer::Dxvk,
            dxvk_version: "3.2".to_string(),
            gpu_mode: "auto".to_string(),
            // Prefer system Wine: the Kombucha build is 64-bit only and cannot run 32-bit installers.
            wine_source: if crate::wine::WineBins::from_system().is_ok() {
                WineSource::System
            } else {
                WineSource::Kombucha
            },
            custom_wine_root: String::new(),
            channel: String::new(),
            forced_version: String::new(),
            virtual_desktop: false,
            virtual_desktop_res: "1920x1080".to_string(),
            dpi_scale: None,
            unlock_fps: true,
            debug_logs: false,
            auto_check_updates: true,
            wine_wayland: false,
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
        let cfg: Self = toml::from_str(&raw)
            .with_context(|| format!("Failed to parse TOML in {}", paths.config_file.display()))?;
        Ok(cfg)
    }

    pub fn save(&self, paths: &AppPaths) -> Result<()> {
        if let Some(parent) = paths.config_file.parent() {
            fs::create_dir_all(parent)?;
        }
        let raw = toml::to_string_pretty(self).context("Failed to serialize config to TOML")?;
        fs::write(&paths.config_file, raw)
            .with_context(|| format!("Failed to write {}", paths.config_file.display()))?;
        Ok(())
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
                serde_json::json!(240),
            );
        }

        for (k, v) in &self.fflags {
            out.insert(k.clone(), v.clone());
        }

        out
    }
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
    fn effective_fflags_sets_renderer_and_preserves_overrides() {
        let mut cfg = AppConfig::default();
        cfg.renderer = Renderer::Dxvk;
        cfg.unlock_fps = true;
        cfg.fflags
            .insert("DFIntTaskSchedulerTargetFps".into(), serde_json::json!(144));

        let flags = cfg.effective_fflags();
        assert_eq!(flags.get("FFlagDebugGraphicsPreferD3D11"), Some(&serde_json::json!(true)));
        assert_eq!(flags.get("FFlagDebugGraphicsDisableVulkan"), Some(&serde_json::json!(true)));
        assert_eq!(flags.get("DFIntTaskSchedulerTargetFps"), Some(&serde_json::json!(144)));
    }
}
