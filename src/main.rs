mod ai;
mod bootstrap;
mod bridge;
mod camera;
mod cdn;
mod check;
mod compare;
mod config;
mod crash;
mod desktop;
mod diagnostics;
mod display;
mod dxvk;
mod editor;
mod game_test;
mod git;
mod gpu;
mod gui;
mod history;
mod hyprland;
mod i18n;
mod logs;
mod mcp;
mod new_project;
mod notify;
mod paths;
mod plugin;
mod prefabs;
mod project_files;
mod rbxlx;
mod recent;
mod rojo;
mod stuck_buttons;
mod updater;
mod watcher;
mod wine;

use crate::ai::generate_blueprint_from_prompt;
use crate::bootstrap::{bootstrap_and_launch, bootstrap_studio, build_http_client};
use crate::bridge::{
    load_or_create_bridge_token, run_bridge_server, set_remote_active_project, BridgeState,
};
use crate::cdn::{fetch_latest_version, ProgressCallback};
use crate::config::{AiProvider, AppConfig, InstallState};
use crate::desktop::{
    ensure_desktop_integration, install_desktop_integration, is_desktop_registered,
};
use crate::gpu::detect_gpus;
use crate::gui::launch::{launch_with_window, LaunchOutcome};
use crate::i18n::{t, tf};
use crate::paths::{self_executable_path, AppPaths};
use crate::plugin::install_studio_ai_plugin;
use crate::prefabs::{build_prefab_blueprint, inject_prefab_into_project_dir, PrefabKind};
use crate::rbxlx::{rebuild_project_from_disk, write_project_to_disk};
use crate::wine::{
    kill_wineserver, reset_studio_auth_cache, resolve_local_wine_bins, spawn_wine_utility,
};
use anyhow::Result;
use clap::{Parser, Subcommand};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::runtime::Runtime;

#[derive(Parser, Debug)]
#[command(
    name = "linblox-studio",
    version,
    about = "Native Linux compatibility bootstrapper, Wine/DXVK manager, and AI Game Studio for Roblox",
    after_help = paths::AFFILIATION_NOTICE
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Direct URI or .rbxl/.rbxlx file passed when invoked without subcommand
    #[arg(trailing_var_arg = true)]
    direct_args: Vec<String>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Open the Slint Studio & AI Game Creator GUI (default when no args are given)
    Gui,
    /// Automatically install/update Roblox Studio + DXVK + AI Plugin and launch RobloxStudioBeta.exe
    Launch {
        /// Optional place file (.rbxl/.rbxlx), Rojo project (folder or GitHub link), or `roblox-studio:` / `roblox-studio-auth:` URI
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
    },
    /// Download and prepare Roblox Studio, Wine prefix, DXVK, and AI Plugin without launching
    Install {
        /// Force a clean re-extraction even if the latest GUID is already installed
        #[arg(long)]
        force: bool,
    },
    /// AI Game Creation & Linux Luau Project Sync commands
    Ai {
        #[command(subcommand)]
        action: AiCommands,
    },
    /// Run the standalone localhost HTTP AI & Live-Sync Bridge (`127.0.0.1:44871`) for Roblox Studio
    Serve {
        /// Optional Linux project directory to bind for live `src/` Luau sync
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Run the Model Context Protocol (MCP) JSON-RPC server over stdio for AI coding agents
    Mcp,
    /// Print ready-to-paste MCP client configuration JSON (or auto-install into detected AI agents with `--install`)
    McpConfig {
        /// Automatically register `linblox-studio` in detected MCP client configs (Cursor, Claude Code, Antigravity, Windsurf)
        #[arg(long)]
        install: bool,
    },
    /// Show live CDN Studio version, installed build, AI config, detected GPUs, and Wine version
    Status,
    /// Save a ZIP with system details and logs, without login data, to attach to a problem report
    Diagnostics,
    /// Look for common problems in a place file before publishing it. Nothing is changed or sent
    Check {
        /// Place file (.rbxl/.rbxlx)
        place: PathBuf,
    },
    /// Install `.desktop` entry, SVG icon, `.rbxl` MIME types, and `roblox-studio-auth://` login handler
    DesktopInstall,
    /// Open `winecfg` inside the Studio Wine prefix
    Winecfg,
    /// Open `regedit` inside the Studio Wine prefix
    Regedit,
    /// Terminate any running Roblox Studio / `wineserver` processes in the Studio prefix
    Kill,
    /// Move to the newest patched Wine
    WineUpdate {
        /// Change places with the Wine version used before
        #[arg(long)]
        previous: bool,
    },
    /// Clear stale Roblox auth cookies & Temp upload cache to resolve 'Could not publish' errors
    FixAuth,
    /// Clean cached downloads (and optionally remove installed versions with `--all`)
    Clean {
        #[arg(long)]
        all: bool,
    },
    /// Check for and install Linblox Studio self-updates from GitHub Releases
    Update {
        /// Only check if a newer version is available without installing
        #[arg(long)]
        check: bool,
    },
}

#[derive(Subcommand, Debug)]
enum AiCommands {
    /// Generate a complete playable Roblox project (`src/*.luau` + `.rbxlx`) from a prompt
    New {
        /// Natural-language game description prompt
        prompt: String,
        /// Override AI provider (`ollama`, `gemini`, `openai`, or `template`)
        #[arg(long)]
        provider: Option<String>,
        /// Immediately launch the generated `.rbxlx` place inside Roblox Studio
        #[arg(long)]
        launch: bool,
    },
    /// Recompile `.rbxlx` from an edited Linux project folder (`linblox.project.json` + `src/**/*.luau`)
    Build {
        /// Path to the project directory (containing `linblox.project.json`)
        project_dir: PathBuf,
    },
    /// Continuously watch `src/**/*.luau` via Linux `inotify`, auto-rebuild `.rbxlx`, and serve live changes to Studio
    Watch {
        /// Path to the project directory (containing `linblox.project.json`)
        project_dir: PathBuf,
    },
    /// Generate or inject a 3D procedural prefab (`vehicle`, `door`, `inventory`, or `showcase`)
    Prefab {
        /// Prefab type: `vehicle`, `door`, `inventory`, or `showcase`
        kind: String,
        /// Optional existing project folder to inject into (creates a standalone project if omitted)
        #[arg(long)]
        project: Option<PathBuf>,
        /// Immediately launch the resulting `.rbxlx` place in Roblox Studio
        #[arg(long)]
        launch: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let is_mcp_stdio = matches!(cli.command, Some(Commands::Mcp));

    tracing_subscriber::fmt()
        .with_writer(move || -> Box<dyn std::io::Write> {
            if is_mcp_stdio {
                Box::new(std::io::stderr())
            } else {
                Box::new(std::io::stdout())
            }
        })
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let paths = AppPaths::resolve()?;
    paths.ensure_dirs()?;
    let config = AppConfig::load(&paths)?;
    i18n::init(&config.language);

    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?,
    );

    if cli.command.is_none() && !cli.direct_args.is_empty() {
        return cli_launch(&rt, &paths, &config, &cli.direct_args);
    }

    match cli.command.unwrap_or(Commands::Gui) {
        Commands::Gui => gui::run_gui(rt, paths),
        Commands::Launch { args } => cli_launch(&rt, &paths, &config, &args),
        Commands::Install { force } => {
            let cb = cli_progress_printer();
            let outcome = rt.block_on(bootstrap_studio(&paths, &config, force, Some(cb)))?;
            println!(
                "\n✓ Roblox Studio {} ({}) + Linblox AI Plugin installed and ready!",
                outcome.version, outcome.guid
            );
            Ok(())
        }
        Commands::Ai { action } => match action {
            AiCommands::New {
                prompt,
                provider,
                launch,
            } => {
                let mut ai_cfg = config.ai.clone();
                if let Some(p) = provider {
                    ai_cfg.provider = match p.to_ascii_lowercase().as_str() {
                        "ollama" => AiProvider::Ollama,
                        "gemini" => AiProvider::Gemini,
                        "openai" => AiProvider::OpenAi,
                        _ => AiProvider::Template,
                    };
                }
                println!(
                    "→ Generating Roblox game with {:?} ({})...",
                    ai_cfg.provider, ai_cfg.model
                );
                let mut bp =
                    rt.block_on(generate_blueprint_from_prompt(&ai_cfg, &prompt, false))?;
                let saved = write_project_to_disk(&paths.projects_dir, &mut bp)?;
                println!("✓ Project created : {}", saved.project_dir.display());
                println!("✓ Manifest JSON   : {}", saved.manifest_path.display());
                println!("✓ Place compiled  : {}", saved.rbxlx_path.display());
                if launch {
                    cli_launch(
                        &rt,
                        &paths,
                        &config,
                        &[saved.rbxlx_path.to_string_lossy().to_string()],
                    )?;
                }
                Ok(())
            }
            AiCommands::Build { project_dir } => {
                let (bp, rbxlx_path) = rebuild_project_from_disk(&project_dir)?;
                println!("✓ Rebuilt '{}' -> {}", bp.name, rbxlx_path.display());
                Ok(())
            }
            AiCommands::Watch { project_dir } => {
                let mut ai_cfg = config.ai.clone();
                ai_cfg.watch_live_sync = true;
                let _ = install_studio_ai_plugin(&paths, ai_cfg.bridge_port);
                let token = load_or_create_bridge_token(&paths)?;
                let (bp, rbxlx_path) = rebuild_project_from_disk(&project_dir)?;
                if rt
                    .block_on(set_remote_active_project(
                        ai_cfg.bridge_port,
                        &token,
                        &project_dir,
                    ))
                    .is_ok()
                {
                    println!(
                        "✓ Attached '{}' ({}) to running Linblox Studio bridge on http://127.0.0.1:{}",
                        bp.name,
                        rbxlx_path.display(),
                        ai_cfg.bridge_port
                    );
                    return Ok(());
                }
                println!(
                    "✓ Watching '{}' ({}) via kernel inotify on http://127.0.0.1:{}",
                    bp.name,
                    rbxlx_path.display(),
                    ai_cfg.bridge_port
                );
                let state = BridgeState::new(ai_cfg.clone(), Some(project_dir), &token);
                *state.latest_blueprint.write().unwrap() = Some(bp);
                rt.block_on(run_bridge_server(ai_cfg.bridge_port, state))
            }
            AiCommands::Prefab {
                kind,
                project,
                launch,
            } => {
                let pkind = PrefabKind::from_slug(&kind)?;
                let rbxlx_path = if let Some(proj_dir) = project {
                    let out = inject_prefab_into_project_dir(&proj_dir, pkind)?;
                    println!("✓ Injected prefab '{kind}' into {}", out.display());
                    out
                } else {
                    let mut bp = build_prefab_blueprint(pkind, [0.0, 0.0, -16.0], true);
                    let saved = write_project_to_disk(&paths.projects_dir, &mut bp)?;
                    println!("✓ Created prefab project : {}", saved.project_dir.display());
                    println!("✓ Compiled place         : {}", saved.rbxlx_path.display());
                    saved.rbxlx_path
                };
                if launch {
                    cli_launch(
                        &rt,
                        &paths,
                        &config,
                        &[rbxlx_path.to_string_lossy().to_string()],
                    )?;
                }
                Ok(())
            }
        },
        Commands::Serve { project } => {
            let _ = install_studio_ai_plugin(&paths, config.ai.bridge_port);
            println!(
                "✓ Linblox AI Bridge listening on http://127.0.0.1:{}",
                config.ai.bridge_port
            );
            let state = BridgeState::new(
                config.ai.clone(),
                project,
                &load_or_create_bridge_token(&paths)?,
            );
            rt.block_on(run_bridge_server(config.ai.bridge_port, state))
        }
        Commands::Check { place } => {
            let report = check::check_file(&place)?;
            println!("{} parts, {} scripts", report.parts, report.scripts);
            for finding in &report.findings {
                let mark = if finding.problem.is_serious() {
                    "✗"
                } else {
                    "!"
                };
                println!("\n{mark} {}", finding.problem.title());
                println!("  {}", finding.problem.advice());
                for place in finding.places.iter().take(10) {
                    println!("  - {place}");
                }
                if finding.places.len() > 10 {
                    println!("  and {} more", finding.places.len() - 10);
                }
            }
            if report.findings.is_empty() {
                println!("✓ No common problems found");
            }
            Ok(())
        }
        Commands::Mcp => rt.block_on(mcp::run_mcp_stdio_server(&paths, &config)),
        Commands::McpConfig { install } => {
            if install {
                let updated = mcp::auto_install_mcp_clients()?;
                if updated.is_empty() {
                    println!("! No supported MCP client directories detected (~/.cursor, ~/.claude.json, ~/.gemini/antigravity, ~/.codeium/windsurf).");
                    println!("  Copy this snippet manually into your AI agent's MCP config:\n");
                    mcp::print_mcp_config()?;
                } else {
                    for (name, path) in updated {
                        println!("✓ Configured MCP server for {name} -> {}", path.display());
                    }
                }
                Ok(())
            } else {
                mcp::print_mcp_config()
            }
        }
        Commands::Status => rt.block_on(print_status(&paths, &config)),
        Commands::Diagnostics => {
            let folder = diagnostics::default_folder(&paths);
            println!("{}", diagnostics::save(&paths, &config, &folder)?.display());
            Ok(())
        }
        Commands::DesktopInstall => {
            let exe = self_executable_path()?;
            let path = install_desktop_integration(&exe)?;
            println!(
                "✓ Installed desktop & URI login integration at {} (-> {})",
                path.display(),
                exe.display()
            );
            Ok(())
        }
        Commands::Winecfg => {
            let bins = resolve_local_wine_bins(&paths, &config)?;
            spawn_wine_utility(&bins, &paths, &config, "winecfg")
        }
        Commands::Regedit => {
            let bins = resolve_local_wine_bins(&paths, &config)?;
            spawn_wine_utility(&bins, &paths, &config, "regedit")
        }
        Commands::Kill => {
            let bins = resolve_local_wine_bins(&paths, &config)?;
            kill_wineserver(&bins, &paths, &config)?;
            println!("✓ Terminated Studio Wine prefix processes.");
            Ok(())
        }
        Commands::WineUpdate { previous } => {
            let tag = if previous {
                Some(wine::previous_kombucha(&paths)?)
            } else {
                let client = bootstrap::build_http_client()?;
                rt.block_on(wine::update_kombucha(&client, &paths, None))?
            };
            match tag {
                Some(tag) => println!("✓ Wine {tag} will be used from now on."),
                None => println!("You already have the newest Wine."),
            }
            Ok(())
        }
        Commands::FixAuth => {
            if let Ok(bins) = resolve_local_wine_bins(&paths, &config) {
                let _ = kill_wineserver(&bins, &paths, &config);
            }
            let removed = reset_studio_auth_cache(&paths)?;
            println!(
                "✓ Cleared {removed} stale auth/temp entries in {}. Reopen Studio and sign in again to publish.",
                paths.appdata_dir.display()
            );
            Ok(())
        }
        Commands::Clean { all } => {
            if paths.downloads_dir.exists() {
                std::fs::remove_dir_all(&paths.downloads_dir)?;
                std::fs::create_dir_all(&paths.downloads_dir)?;
                println!(
                    "✓ Cleared package download cache: {}",
                    paths.downloads_dir.display()
                );
            }
            if all && paths.versions_dir.exists() {
                std::fs::remove_dir_all(&paths.versions_dir)?;
                std::fs::create_dir_all(&paths.versions_dir)?;
                println!(
                    "✓ Removed installed Studio versions: {}",
                    paths.versions_dir.display()
                );
            }
            Ok(())
        }
        Commands::Update { check } => rt.block_on(cli_update(check)),
    }
}

fn cli_launch(rt: &Runtime, paths: &AppPaths, config: &AppConfig, args: &[String]) -> Result<()> {
    if let Err(e) = ensure_desktop_integration() {
        tracing::warn!("Could not register the app menu icon: {e:#}");
    }

    // Detect if launching a place inside a Linblox project directory so live sync binds automatically!
    let active_proj = args.first().and_then(|a| {
        let p = PathBuf::from(a);
        p.parent()
            .filter(|dir| dir.join("linblox.project.json").exists())
            .map(PathBuf::from)
    });

    let is_auth = args
        .iter()
        .any(|a| a.trim().starts_with("roblox-studio-auth:"));
    if !is_auth {
        let state = BridgeState::new(
            config.ai.clone(),
            active_proj,
            &load_or_create_bridge_token(paths)?,
        );
        let port = config.ai.bridge_port;
        rt.spawn(async move {
            let _ = run_bridge_server(port, state).await;
        });
    }

    // Started from the app menu there is no terminal to print to, so progress and errors need a window.
    let from_terminal = std::io::stdout().is_terminal();
    let mut child = if from_terminal || is_auth {
        let cb = cli_progress_printer();
        let result = rt.block_on(bootstrap_and_launch(paths, config, args, Some(cb)));
        if let (Err(e), false) = (&result, from_terminal) {
            notify::notify(
                "The browser login could not reach Roblox Studio",
                &i18n::error(e),
            );
            // The notification is sent from another thread.
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        result?
    } else {
        match launch_with_window(rt, paths, config, args)? {
            LaunchOutcome::Started(child) => child,
            LaunchOutcome::OpenSettings => {
                notify::open_settings();
                return Ok(());
            }
            LaunchOutcome::Closed => return Ok(()),
        }
    };
    let mut started = std::time::Instant::now();
    // Kept until Studio closes: dropping it stops the sync.
    let _sync = args
        .first()
        .and_then(|a| rojo::Source::parse(a))
        .and_then(|source| start_sync(paths, &source, from_terminal));
    if is_auth && config.hyprland_close_login_tab {
        // Leave the page a moment to finish handing the login over.
        std::thread::sleep(std::time::Duration::from_secs(2));
        hyprland::close_login_tab();
    }
    if !is_auth {
        rt.spawn(notify::announce_update(paths.clone(), config.clone()));
    }
    let mut reopened = false;
    loop {
        println!(
            "✓ Roblox Studio running (PID {}). AI Bridge: http://127.0.0.1:{} | Logs: {}/studio-latest.log",
            child.id(),
            config.ai.bridge_port,
            paths.logs_dir.display()
        );
        let status = child.wait()?;
        if status.success() {
            break;
        }
        tracing::warn!("Studio exited with status: {status}");
        if !is_auth
            && keep_crash_log(paths, status)
            && crash::should_reopen(started.elapsed(), reopened)
        {
            reopened = true;
            tracing::warn!("Studio crashed while opening. Opening it again.");
            if !from_terminal {
                notify::notify(
                    "Roblox Studio crashed while opening",
                    "Opening it again. The crash log was saved.",
                );
            }
            match rt.block_on(bootstrap_and_launch(paths, config, args, None)) {
                Ok(again) => {
                    child = again;
                    started = std::time::Instant::now();
                    continue;
                }
                Err(e) => tracing::error!("Could not open Studio again: {e:#}"),
            }
        }
        if !from_terminal && !is_auth && started.elapsed().as_secs() < 15 {
            notify::notify(
                "Roblox Studio closed unexpectedly",
                "Open the settings and check FFlags & Logs.",
            );
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        break;
    }
    Ok(())
}

fn start_sync(
    paths: &AppPaths,
    source: &rojo::Source,
    from_terminal: bool,
) -> Option<rojo::Server> {
    let folder = source.folder(paths);
    let (summary, body, server) = match rojo::serve(paths, source) {
        Ok(server) => (
            t("Your project is open"),
            tf("In Studio, press Connect in the Rojo message. Then every script you save in {} goes to Studio.", &[&folder.display()]),
            Some(server),
        ),
        Err(e) => (
            t("Your project is open, but its scripts are not syncing"),
            format!("{e:#}"),
            None,
        ),
    };
    if from_terminal {
        println!("{summary}. {body}");
    } else {
        notify::notify(&summary, &body);
    }
    server
}

/// Saves the log if Studio crashed, and tells whether it did.
fn keep_crash_log(paths: &AppPaths, status: std::process::ExitStatus) -> bool {
    let latest = paths.logs_dir.join("studio-latest.log");
    let log = logs::read_log_tail(&latest, 64 * 1024).unwrap_or_default();
    if !crash::crashed(status, &log) {
        return false;
    }
    match crash::keep_log(&paths.logs_dir) {
        Ok(kept) => tracing::warn!("Crash log saved: {}", kept.display()),
        Err(e) => tracing::warn!("Could not save the crash log: {e}"),
    }
    true
}

fn cli_progress_printer() -> ProgressCallback {
    Arc::new(|ev| {
        println!(
            "[{:>3.0}%] {:<24} {}",
            ev.fraction * 100.0,
            ev.stage,
            ev.detail
        );
    })
}

async fn print_status(paths: &AppPaths, config: &AppConfig) -> Result<()> {
    let state = InstallState::load(paths);
    println!("=== Linblox Studio (Roblox Studio + AI Game Creator for Linux) ===");
    println!("Executable     : {}", self_executable_path()?.display());
    println!("Config file    : {}", paths.config_file.display());
    println!("Versions dir   : {}", paths.versions_dir.display());
    println!("Wine prefix    : {}", paths.prefix_dir.display());
    println!("Studio Plugins : {}", paths.studio_plugins_dir.display());
    println!("AI Projects    : {}", paths.projects_dir.display());
    println!(
        "AI Provider    : {:?} (model: {}, bridge port: {})",
        config.ai.provider, config.ai.model, config.ai.bridge_port
    );
    println!("Renderer       : {}", config.renderer.label());
    println!(
        "Desktop/OAuth  : {}",
        if is_desktop_registered() {
            "Registered"
        } else {
            "Not registered (run `linblox-studio desktop-install`)"
        }
    );

    match resolve_local_wine_bins(paths, config) {
        Ok(b) => println!(
            "Active Wine    : {} ({})",
            b.version_string(),
            b.wine.display()
        ),
        Err(e) => println!("Active Wine    : Not found ({e})"),
    }

    let gpus = detect_gpus();
    println!("Detected GPUs  : {}", gpus.len());
    for g in &gpus {
        println!("  - [{}] {}", g.pci_slot, g.display_label());
    }

    if let Some(guid) = &state.installed_guid {
        let present = paths.studio_exe(guid).exists();
        println!(
            "Installed Build: {} ({guid}) [exe present: {present}]",
            state.installed_version.as_deref().unwrap_or("unknown")
        );
    } else {
        println!("Installed Build: None");
    }

    let client = build_http_client()?;
    match fetch_latest_version(&client).await {
        Ok(live) => println!(
            "Live CDN Build : {} ({})",
            live.version, live.client_version_upload
        ),
        Err(e) => println!("Live CDN Build : Error ({e})"),
    }

    Ok(())
}

async fn cli_update(check_only: bool) -> Result<()> {
    println!(
        "→ Checking GitHub Releases for Linblox Studio updates (current: v{})...",
        updater::CURRENT_VERSION
    );
    let info = updater::check_for_updates().await?;
    if !info.update_available {
        println!(
            "✓ You are already running the latest version (v{}).",
            info.current_version
        );
        return Ok(());
    }

    println!(
        "→ Update available: v{} -> {} ({})",
        info.current_version, info.tag_name, info.asset_name
    );
    if check_only {
        println!("  Release page: {}", info.release_url);
        println!("  Run `linblox-studio update` to install.");
        return Ok(());
    }

    let cb = cli_progress_printer();
    let updated_path = updater::perform_self_update(&info, Some(cb)).await?;
    println!(
        "\n✓ Updated {} to {}!",
        updated_path.display(),
        info.tag_name
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_help_states_project_is_not_affiliated_with_roblox() {
        let help = Cli::command().render_long_help().to_string();
        assert!(
            help.contains("not affiliated with"),
            "missing notice in:\n{help}"
        );
    }
}
