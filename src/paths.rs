use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

pub const APP_ID: &str = "io.github.lincastr.LinbloxStudio";
pub const APP_SLUG: &str = "linblox-studio";

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub config_file: PathBuf,
    pub overlays_dir: PathBuf,
    pub data_dir: PathBuf,
    pub state_file: PathBuf,
    pub versions_dir: PathBuf,
    pub prefix_dir: PathBuf,
    pub appdata_dir: PathBuf,
    pub studio_plugins_dir: PathBuf,
    pub runners_dir: PathBuf,
    pub projects_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub downloads_dir: PathBuf,
    pub dxvk_cache_dir: PathBuf,
    pub logs_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self> {
        let config_base = dirs::config_dir()
            .context("Could not determine XDG_CONFIG_HOME")?
            .join(APP_SLUG);
        let data_base = dirs::data_dir()
            .context("Could not determine XDG_DATA_HOME")?
            .join(APP_SLUG);
        let cache_base = dirs::cache_dir()
            .context("Could not determine XDG_CACHE_HOME")?
            .join(APP_SLUG);
        let projects_dir = dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| data_base.clone())
            .join("LinbloxProjects");

        let appdata_dir = data_base.join("appdata");
        let studio_plugins_dir = appdata_dir.join("Roblox").join("Plugins");

        Ok(Self {
            config_file: config_base.join("config.toml"),
            overlays_dir: config_base.join("overlays").join("studio"),
            config_dir: config_base,
            state_file: data_base.join("state.json"),
            versions_dir: data_base.join("versions"),
            prefix_dir: data_base.join("prefixes").join("studio"),
            studio_plugins_dir,
            appdata_dir,
            runners_dir: data_base.join("runners"),
            projects_dir,
            data_dir: data_base,
            downloads_dir: cache_base.join("downloads"),
            dxvk_cache_dir: cache_base.join("dxvk_state"),
            logs_dir: cache_base.join("logs"),
            cache_dir: cache_base,
        })
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [
            &self.config_dir,
            &self.overlays_dir,
            &self.data_dir,
            &self.versions_dir,
            &self.prefix_dir,
            &self.appdata_dir,
            &self.studio_plugins_dir,
            &self.runners_dir,
            &self.projects_dir,
            &self.cache_dir,
            &self.downloads_dir,
            &self.dxvk_cache_dir,
            &self.logs_dir,
        ] {
            fs::create_dir_all(dir)
                .with_context(|| format!("Failed to create directory {}", dir.display()))?;
        }
        Ok(())
    }

    pub fn version_dir(&self, guid: &str) -> PathBuf {
        self.versions_dir.join(guid)
    }

    pub fn studio_exe(&self, guid: &str) -> PathBuf {
        self.version_dir(guid).join("RobloxStudioBeta.exe")
    }
}

/// Resolves the persistent executable path for `.desktop` and URI registration.
/// When running inside an AppImage, prefers `$APPIMAGE` over the ephemeral `/tmp/.mount_*` path.
pub fn self_executable_path() -> Result<PathBuf> {
    if let Some(appimage) = std::env::var_os("APPIMAGE") {
        let p = PathBuf::from(appimage);
        if !p.as_os_str().is_empty() {
            return Ok(fs::canonicalize(&p).unwrap_or(p));
        }
    }
    Ok(std::env::current_exe()?)
}

/// Converts an absolute (or relative) Linux path into a Wine `Z:\...` path.
pub fn linux_to_wine_path(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        fs::canonicalize(path).unwrap_or_else(|_| {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        })
    };
    let s = abs.to_string_lossy().replace('/', "\\");
    format!("Z:{s}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_linux_path_to_wine_z_drive() {
        let p = Path::new("/home/user/Places/MyGame.rbxl");
        assert_eq!(linux_to_wine_path(p), r"Z:\home\user\Places\MyGame.rbxl");
    }
}
