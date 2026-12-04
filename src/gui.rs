use crate::ai::generate_blueprint_from_prompt;
use crate::bootstrap::{bootstrap_and_launch, bootstrap_studio, build_http_client};
use crate::bridge::{run_bridge_server, BridgeState};
use crate::cdn::{fetch_latest_version, write_fflags, ProgressEvent};
use crate::config::{AiProvider, AppConfig, InstallState, Renderer, WineSource};
use crate::desktop::{install_desktop_integration, is_desktop_registered};
use crate::gpu::{detect_gpus, select_gpu, GpuCard};
use crate::paths::{self_executable_path, AppPaths, APP_ID};
use crate::plugin::install_studio_ai_plugin;
use crate::rbxlx::write_project_to_disk;
use crate::wine::{
    install_bundled_webview2, kill_wineserver, resolve_local_wine_bins, resolve_wine_bins,
    spawn_wine_utility,
};
use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

enum UiEvent {
    LiveVersionFetched(Result<(String, String), String>),
    Progress(ProgressEvent),
    AiGenerated {
        game_name: String,
        project_dir: PathBuf,
        rbxlx_path: PathBuf,
        launch_after: bool,
    },
    TaskFinished {
        toast: String,
        log_line: String,
    },
    TaskFailed {
        title: String,
        err: String,
    },
}

pub fn run_gui(rt: Arc<Runtime>, paths: AppPaths) -> anyhow::Result<()> {
    adw::init().map_err(|e| anyhow::anyhow!("Failed to initialize Libadwaita/GTK4: {e}"))?;

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();

    let paths_rc = Rc::new(paths);
    let rt_clone = rt.clone();

    app.connect_activate(move |app| {
        build_main_window(app, rt_clone.clone(), (*paths_rc).clone());
    });

    let empty_args: [&str; 0] = [];
    app.run_with_args(&empty_args);
    Ok(())
}

fn build_main_window(app: &adw::Application, rt: Arc<Runtime>, paths: AppPaths) {
    let initial_cfg = AppConfig::load(&paths).unwrap_or_default();
    let bridge_state = BridgeState::new(initial_cfg.ai.clone(), None);
    let bridge_port = initial_cfg.ai.bridge_port;

    // Start live HTTP AI Bridge daemon for Roblox Studio's `LinbloxAI.rbxmx` companion plugin!
    {
        let bs = bridge_state.clone();
        rt.spawn(async move {
            let _ = run_bridge_server(bridge_port, bs).await;
        });
    }
    if initial_cfg.ai.auto_install_plugin {
        let _ = install_studio_ai_plugin(&paths, bridge_port);
    }

    let config = Rc::new(RefCell::new(initial_cfg));
    let gpus: Rc<Vec<GpuCard>> = Rc::new(detect_gpus());
    let busy = Rc::new(RefCell::new(false));

    let toast_overlay = adw::ToastOverlay::new();
    let toolbar_view = adw::ToolbarView::new();

    let view_stack = adw::ViewStack::new();
    let switcher = adw::ViewSwitcher::builder()
        .stack(&view_stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();

    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_content(Some(&view_stack));
    toast_overlay.set_child(Some(&toolbar_view));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Linblox Studio — Roblox Studio & AI Game Creator")
        .default_width(920)
        .default_height(700)
        .content(&toast_overlay)
        .build();

    let (tx, mut rx) = mpsc::unbounded_channel::<UiEvent>();

    // ==================== TAB 1: STUDIO DASHBOARD ====================
    let dash_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let dash_clamp = adw::Clamp::builder()
        .maximum_size(720)
        .margin_top(20)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .build();
    let dash_box = gtk::Box::new(gtk::Orientation::Vertical, 20);

    let status_group = adw::PreferencesGroup::builder()
        .title("Linblox Studio Environment")
        .description("Automated Roblox CDN deployment, Wine/DXVK translation, hybrid GPU routing & AI Studio Bridge")
        .build();

    let installed_row = adw::ActionRow::builder()
        .title("Installed Studio Build")
        .subtitle("Checking local installation...")
        .build();

    let cdn_row = adw::ActionRow::builder()
        .title("Latest Official CDN Build")
        .subtitle("Querying clientsettingscdn.roblox.com...")
        .build();
    let refresh_cdn_btn = gtk::Button::builder()
        .label("Refresh")
        .valign(gtk::Align::Center)
        .build();
    cdn_row.add_suffix(&refresh_cdn_btn);

    let runtime_row = adw::ActionRow::builder()
        .title("Active Compatibility Stack")
        .subtitle("Detecting Wine & GPU...")
        .build();

    let desktop_row = adw::ActionRow::builder()
        .title("Desktop & Browser OAuth Handler")
        .subtitle("Registers roblox-studio-auth:// for browser login & .rbxl associations")
        .build();
    let register_desktop_btn = gtk::Button::builder()
        .label("Register Integration")
        .valign(gtk::Align::Center)
        .build();
    desktop_row.add_suffix(&register_desktop_btn);

    status_group.add(&installed_row);
    status_group.add(&cdn_row);
    status_group.add(&runtime_row);
    status_group.add(&desktop_row);
    dash_box.append(&status_group);

    let btn_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Center)
        .build();

    let launch_btn = gtk::Button::builder()
        .label("Launch Roblox Studio")
        .css_classes(["suggested-action", "pill"])
        .build();
    let open_place_btn = gtk::Button::builder()
        .label("Open Place (.rbxl/.rbxlx)...")
        .css_classes(["pill"])
        .build();
    let install_btn = gtk::Button::builder()
        .label("Install / Update")
        .css_classes(["pill"])
        .build();

    btn_row.append(&launch_btn);
    btn_row.append(&open_place_btn);
    btn_row.append(&install_btn);
    dash_box.append(&btn_row);

    let progress_group = adw::PreferencesGroup::builder()
        .title("Bootstrapper & AI Activity")
        .build();
    let progress_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(8)
        .margin_bottom(8)
        .build();
    let stage_label = gtk::Label::builder()
        .label("Idle — Ready")
        .halign(gtk::Align::Start)
        .css_classes(["heading"])
        .build();
    let progress_bar = gtk::ProgressBar::builder()
        .show_text(true)
        .fraction(0.0)
        .text("Ready")
        .build();
    let detail_label = gtk::Label::builder()
        .label("Click 'Launch Roblox Studio' or switch to 'AI Game Creator' to generate a playable Roblox game directly!")
        .halign(gtk::Align::Start)
        .wrap(true)
        .css_classes(["dim-label"])
        .build();

    progress_box.append(&stage_label);
    progress_box.append(&progress_bar);
    progress_box.append(&detail_label);
    progress_group.add(&progress_box);
    dash_box.append(&progress_group);

    dash_clamp.set_child(Some(&dash_box));
    dash_scroll.set_child(Some(&dash_clamp));
    view_stack.add_titled_with_icon(
        &dash_scroll,
        Some("dashboard"),
        "Studio",
        "media-playback-start-symbolic",
    );

    // ==================== TAB 2: AI GAME CREATOR ====================
    let ai_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let ai_clamp = adw::Clamp::builder()
        .maximum_size(760)
        .margin_top(20)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .build();
    let ai_box = gtk::Box::new(gtk::Orientation::Vertical, 18);

    let ai_cfg_group = adw::PreferencesGroup::builder()
        .title("AI Engine & Live Studio Bridge")
        .description(&format!(
            "Companion Studio Plugin auto-installed • Live Bridge active on http://127.0.0.1:{bridge_port}"
        ))
        .build();

    let provider_labels: Vec<&str> = AiProvider::ALL.iter().map(|p| p.label()).collect();
    let provider_model = gtk::StringList::new(&provider_labels);
    let cur_provider_idx = AiProvider::ALL
        .iter()
        .position(|&p| p == config.borrow().ai.provider)
        .unwrap_or(0) as u32;
    let provider_combo = adw::ComboRow::builder()
        .title("AI Provider")
        .subtitle("Supports local Ollama (zero API key), Gemini, OpenAI/OpenRouter, or Offline Procedural")
        .model(&provider_model)
        .selected(cur_provider_idx)
        .build();

    let ai_model_entry = adw::EntryRow::builder()
        .title("Model Name (e.g. llama3:latest, gemini-2.5-flash, gpt-4o)")
        .text(&config.borrow().ai.model)
        .show_apply_button(true)
        .build();

    let ai_url_entry = adw::EntryRow::builder()
        .title("Endpoint Base URL (Ollama or OpenAI-compatible)")
        .text(&config.borrow().ai.base_url)
        .show_apply_button(true)
        .build();

    let ai_key_entry = adw::PasswordEntryRow::builder()
        .title("API Key (optional when using Ollama or env vars)")
        .text(&config.borrow().ai.api_key)
        .show_apply_button(true)
        .build();

    let watch_sync_switch = adw::SwitchRow::builder()
        .title("Continuous Luau Auto-Sync (Linux inotify)")
        .subtitle("Automatically rebuilds .rbxlx & pushes saved src/**/*.luau scripts to Studio")
        .active(config.borrow().ai.watch_live_sync)
        .build();

    ai_cfg_group.add(&provider_combo);
    ai_cfg_group.add(&ai_model_entry);
    ai_cfg_group.add(&ai_url_entry);
    ai_cfg_group.add(&ai_key_entry);
    ai_cfg_group.add(&watch_sync_switch);
    ai_box.append(&ai_cfg_group);

    let prompt_group = adw::PreferencesGroup::builder()
        .title("Prompt-to-Roblox Game Generator")
        .description("Generates 3D Workspace geometry, lighting, HUD, Luau scripts, AGENTS.md, and a playable .rbxlx place")
        .build();

    let preset_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .margin_bottom(8)
        .build();
    let presets = [
        (
            "Neon Obby",
            "Neon sky parkour obby with lava floor, spinning laser bars, checkpoints, collectible coins, and stage leaderboard",
        ),
        (
            "Cyber Tycoon",
            "Cyber ore dropper factory tycoon with conveyor belt, collector furnace, cash leaderboard, and 3x upgrader pad",
        ),
        (
            "Blade Arena",
            "Sci-fi survival arena with glowing pillars, starter EnergyBlade dash sword tool, and chasing crimson drone waves",
        ),
        (
            "Speed Sim",
            "Hyper speed simulator sprint track with ForceField +10 speed boost gates and automatic WalkSpeed scaling",
        ),
        (
            "3D Prefab Sandbox",
            "Prefab showcase sandbox with HingeConstraint buggy vehicle, TweenService keycard door, and custom inventory",
        ),
    ];

    let prompt_buffer = gtk::TextBuffer::builder()
        .text(presets[0].1)
        .build();

    for (chip_title, chip_prompt) in presets {
        let chip = gtk::Button::builder().label(chip_title).build();
        let buf = prompt_buffer.clone();
        chip.connect_clicked(move |_| {
            buf.set_text(chip_prompt);
        });
        preset_row.append(&chip);
    }
    prompt_group.add(&preset_row);

    let prompt_view = gtk::TextView::builder()
        .buffer(&prompt_buffer)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(10)
        .bottom_margin(10)
        .left_margin(10)
        .right_margin(10)
        .build();
    let prompt_scroller = gtk::ScrolledWindow::builder()
        .min_content_height(110)
        .child(&prompt_view)
        .build();
    let prompt_frame = gtk::Frame::builder().child(&prompt_scroller).build();
    prompt_group.add(&prompt_frame);

    let ai_btn_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .margin_top(12)
        .halign(gtk::Align::Center)
        .build();

    let gen_and_open_btn = gtk::Button::builder()
        .label("Generate Game & Open in Studio")
        .css_classes(["suggested-action", "pill"])
        .build();
    let gen_only_btn = gtk::Button::builder()
        .label("Generate Project on Disk")
        .css_classes(["pill"])
        .build();
    let open_projects_btn = gtk::Button::builder()
        .label("Open Projects Folder")
        .css_classes(["pill"])
        .build();

    ai_btn_row.append(&gen_and_open_btn);
    ai_btn_row.append(&gen_only_btn);
    ai_btn_row.append(&open_projects_btn);
    prompt_group.add(&ai_btn_row);

    let active_proj_row = adw::ActionRow::builder()
        .title("Active Live-Sync Project")
        .subtitle(&format!("Projects directory: {}", paths.projects_dir.display()))
        .build();
    prompt_group.add(&active_proj_row);

    ai_box.append(&prompt_group);
    ai_clamp.set_child(Some(&ai_box));
    ai_scroll.set_child(Some(&ai_clamp));
    view_stack.add_titled_with_icon(
        &ai_scroll,
        Some("ai-creator"),
        "AI Game Creator",
        "applications-science-symbolic",
    );

    // ==================== TAB 3: SETTINGS & WINE ====================
    let settings_page = adw::PreferencesPage::new();

    let gfx_group = adw::PreferencesGroup::builder()
        .title("Graphics & GPU Offload")
        .description("Configure Direct3D/Vulkan translation and hybrid laptop GPU routing")
        .build();

    let renderer_strings: Vec<&str> = Renderer::ALL.iter().map(|r| r.label()).collect();
    let renderer_model = gtk::StringList::new(&renderer_strings);
    let current_renderer_idx = Renderer::ALL
        .iter()
        .position(|&r| r == config.borrow().renderer)
        .unwrap_or(0) as u32;
    let renderer_combo = adw::ComboRow::builder()
        .title("Graphics Backend")
        .subtitle("DXVK translates Studio's D3D11 viewport to Vulkan with high performance")
        .model(&renderer_model)
        .selected(current_renderer_idx)
        .build();

    let mut gpu_labels = vec!["Auto (Prefer Discrete NVIDIA/AMD GPU)".to_string()];
    let mut gpu_keys = vec!["auto".to_string()];
    for card in gpus.iter() {
        gpu_labels.push(card.display_label());
        gpu_keys.push(card.pci_slot.clone());
    }
    gpu_labels.push("System Default (No PRIME Override)".to_string());
    gpu_keys.push("none".to_string());

    let gpu_label_refs: Vec<&str> = gpu_labels.iter().map(String::as_str).collect();
    let gpu_model = gtk::StringList::new(&gpu_label_refs);
    let current_gpu_idx = gpu_keys
        .iter()
        .position(|k| k == &config.borrow().gpu_mode)
        .unwrap_or(0) as u32;
    let gpu_combo = adw::ComboRow::builder()
        .title("Target GPU")
        .subtitle("Select which GPU renders Roblox Studio")
        .model(&gpu_model)
        .selected(current_gpu_idx)
        .build();

    let fps_switch = adw::SwitchRow::builder()
        .title("Unlock 240 FPS in Studio Viewport")
        .subtitle("Sets DFIntTaskSchedulerTargetFps = 240 in ClientAppSettings.json")
        .active(config.borrow().unlock_fps)
        .build();

    gfx_group.add(&renderer_combo);
    gfx_group.add(&gpu_combo);
    gfx_group.add(&fps_switch);
    settings_page.add(&gfx_group);

    let wine_group = adw::PreferencesGroup::builder()
        .title("Wine & Windowing")
        .description("Manage Wine runner binary, virtual desktop, and deployment channel")
        .build();

    let wine_strings: Vec<&str> = WineSource::ALL.iter().map(|w| w.label()).collect();
    let wine_model = gtk::StringList::new(&wine_strings);
    let current_wine_idx = WineSource::ALL
        .iter()
        .position(|&w| w == config.borrow().wine_source)
        .unwrap_or(0) as u32;
    let wine_combo = adw::ComboRow::builder()
        .title("Wine Runner")
        .model(&wine_model)
        .selected(current_wine_idx)
        .build();

    let custom_wine_entry = adw::EntryRow::builder()
        .title("Custom Wine Root Directory (when Custom selected)")
        .text(&config.borrow().custom_wine_root)
        .show_apply_button(true)
        .build();

    let channel_entry = adw::EntryRow::builder()
        .title("Roblox Deployment Channel (leave empty for LIVE)")
        .text(&config.borrow().channel)
        .show_apply_button(true)
        .build();

    let vdesktop_switch = adw::SwitchRow::builder()
        .title("Wine Virtual Desktop")
        .subtitle("Contain Studio windows inside a single desktop window (useful on some Wayland WMs)")
        .active(config.borrow().virtual_desktop)
        .build();

    let vdesktop_res_entry = adw::EntryRow::builder()
        .title("Virtual Desktop Resolution")
        .text(&config.borrow().virtual_desktop_res)
        .show_apply_button(true)
        .build();

    wine_group.add(&wine_combo);
    wine_group.add(&custom_wine_entry);
    wine_group.add(&channel_entry);
    wine_group.add(&vdesktop_switch);
    wine_group.add(&vdesktop_res_entry);
    settings_page.add(&wine_group);

    let tools_group = adw::PreferencesGroup::builder()
        .title("Prefix & Maintenance Tools")
        .build();

    let wv2_row = adw::ActionRow::builder()
        .title("Microsoft Edge WebView2 Runtime")
        .subtitle("Optional: Installs bundled WebView2 into the Studio Wine prefix")
        .build();
    let wv2_btn = gtk::Button::builder()
        .label("Install WebView2")
        .valign(gtk::Align::Center)
        .build();
    wv2_row.add_suffix(&wv2_btn);

    let winecfg_row = adw::ActionRow::builder()
        .title("Wine Configuration (winecfg)")
        .subtitle("Adjust DPI scaling, audio drivers, and Windows version")
        .build();
    let winecfg_btn = gtk::Button::builder()
        .label("Open winecfg")
        .valign(gtk::Align::Center)
        .build();
    winecfg_row.add_suffix(&winecfg_btn);

    let regedit_row = adw::ActionRow::builder()
        .title("Wine Registry Editor (regedit)")
        .subtitle("Inspect or edit Studio registry keys")
        .build();
    let regedit_btn = gtk::Button::builder()
        .label("Open regedit")
        .valign(gtk::Align::Center)
        .build();
    regedit_row.add_suffix(&regedit_btn);

    let folder_row = adw::ActionRow::builder()
        .title("Studio Data & Prefix Folder")
        .subtitle(&*paths.data_dir.to_string_lossy())
        .build();
    let folder_btn = gtk::Button::builder()
        .label("Open Folder")
        .valign(gtk::Align::Center)
        .build();
    folder_row.add_suffix(&folder_btn);

    let kill_row = adw::ActionRow::builder()
        .title("Force Stop Studio & Wineserver")
        .subtitle("Terminates all processes running inside the Studio Wine prefix")
        .build();
    let kill_btn = gtk::Button::builder()
        .label("Kill Prefix")
        .css_classes(["destructive-action"])
        .valign(gtk::Align::Center)
        .build();
    kill_row.add_suffix(&kill_btn);

    tools_group.add(&wv2_row);
    tools_group.add(&winecfg_row);
    tools_group.add(&regedit_row);
    tools_group.add(&folder_row);
    tools_group.add(&kill_row);
    settings_page.add(&tools_group);

    view_stack.add_titled_with_icon(
        &settings_page,
        Some("settings"),
        "Settings & Wine",
        "emblem-system-symbolic",
    );

    // ==================== TAB 4: FFLAGS & LOGS ====================
    let adv_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let adv_clamp = adw::Clamp::builder()
        .maximum_size(740)
        .margin_top(20)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .build();
    let adv_box = gtk::Box::new(gtk::Orientation::Vertical, 20);

    let fflags_group = adw::PreferencesGroup::builder()
        .title("Custom Fast Flags (JSON)")
        .description("Merged on top of renderer flags into ClientSettings/ClientAppSettings.json")
        .build();

    let initial_fflags_json =
        serde_json::to_string_pretty(&config.borrow().fflags).unwrap_or_else(|_| "{}".into());
    let fflags_buffer = gtk::TextBuffer::builder().text(&initial_fflags_json).build();
    let fflags_view = gtk::TextView::builder()
        .buffer(&fflags_buffer)
        .monospace(true)
        .top_margin(10)
        .bottom_margin(10)
        .left_margin(10)
        .right_margin(10)
        .build();
    let fflags_scroller = gtk::ScrolledWindow::builder()
        .min_content_height(180)
        .child(&fflags_view)
        .build();
    let fflags_frame = gtk::Frame::builder().child(&fflags_scroller).build();
    let save_fflags_btn = gtk::Button::builder()
        .label("Validate & Save Fast Flags")
        .halign(gtk::Align::End)
        .margin_top(8)
        .css_classes(["suggested-action"])
        .build();

    fflags_group.add(&fflags_frame);
    fflags_group.add(&save_fflags_btn);
    adv_box.append(&fflags_group);

    let logs_group = adw::PreferencesGroup::builder()
        .title("Activity & Wine Studio Logs")
        .build();
    let logs_buffer = gtk::TextBuffer::new(None);
    let logs_view = gtk::TextView::builder()
        .buffer(&logs_buffer)
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(10)
        .bottom_margin(10)
        .left_margin(10)
        .right_margin(10)
        .build();
    let logs_scroller = gtk::ScrolledWindow::builder()
        .min_content_height(220)
        .child(&logs_view)
        .build();
    let logs_frame = gtk::Frame::builder().child(&logs_scroller).build();
    let load_studio_log_btn = gtk::Button::builder()
        .label("Load Latest studio-latest.log")
        .halign(gtk::Align::End)
        .margin_top(8)
        .build();

    logs_group.add(&logs_frame);
    logs_group.add(&load_studio_log_btn);
    adv_box.append(&logs_group);

    adv_clamp.set_child(Some(&adv_box));
    adv_scroll.set_child(Some(&adv_clamp));
    view_stack.add_titled_with_icon(
        &adv_scroll,
        Some("advanced"),
        "FFlags & Logs",
        "utilities-terminal-symbolic",
    );

    let refresh_dashboard: Rc<dyn Fn()> = {
        let paths = paths.clone();
        let config = config.clone();
        let gpus = gpus.clone();
        let installed_row = installed_row.clone();
        let runtime_row = runtime_row.clone();
        let desktop_row = desktop_row.clone();
        let register_desktop_btn = register_desktop_btn.clone();

        Rc::new(move || {
            let state = InstallState::load(&paths);
            if let Some(guid) = &state.installed_guid {
                if paths.studio_exe(guid).exists() {
                    let ver = state.installed_version.as_deref().unwrap_or("Installed");
                    installed_row.set_subtitle(&format!("{ver} ({guid})"));
                } else {
                    installed_row.set_subtitle("Not installed yet");
                }
            } else {
                installed_row.set_subtitle("Not installed yet");
            }

            let cfg = config.borrow();
            let wine_ver = resolve_local_wine_bins(&paths, &cfg)
                .map(|b| b.version_string())
                .unwrap_or_else(|_| "Wine not in PATH".into());
            let gpu_summary = select_gpu(&gpus, &cfg.gpu_mode)
                .map(|g| g.description.clone())
                .or_else(|| gpus.first().map(|g| g.description.clone()))
                .unwrap_or_else(|| "Default GPU".into());
            runtime_row.set_subtitle(&format!(
                "{:?} | {} | {}",
                cfg.renderer, wine_ver, gpu_summary
            ));

            if is_desktop_registered() {
                desktop_row.set_subtitle("Registered (.desktop + roblox-studio-auth:// active)");
                register_desktop_btn.set_label("Reinstall Integration");
            } else {
                desktop_row.set_subtitle(
                    "Not registered yet — click 'Register Integration' so browser login works!",
                );
                register_desktop_btn.set_label("Register Integration");
            }
        })
    };

    refresh_dashboard();

    let append_log = {
        let logs_buffer = logs_buffer.clone();
        move |line: &str| {
            let mut end = logs_buffer.end_iter();
            logs_buffer.insert(&mut end, &format!("{line}\n"));
        }
    };

    let trigger_cdn_check: Rc<dyn Fn()> = {
        let rt = rt.clone();
        let tx = tx.clone();
        let config = config.clone();
        let cdn_row = cdn_row.clone();
        Rc::new(move || {
            cdn_row.set_subtitle("Checking clientsettingscdn.roblox.com...");
            let channel = config.borrow().channel.clone();
            let tx = tx.clone();
            rt.spawn(async move {
                let res = async {
                    let client = build_http_client()?;
                    let v = fetch_latest_version(&client, &channel).await?;
                    Ok::<_, anyhow::Error>((v.version, v.client_version_upload))
                }
                .await
                .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiEvent::LiveVersionFetched(res));
            });
        })
    };

    trigger_cdn_check();
    {
        let trigger_cdn_check = trigger_cdn_check.clone();
        refresh_cdn_btn.connect_clicked(move |_| trigger_cdn_check());
    }

    // Shared runner helper for Install / Launch actions
    let start_studio_task: Rc<dyn Fn(bool, Vec<String>)> = {
        let rt = rt.clone();
        let paths = paths.clone();
        let config = config.clone();
        let tx = tx.clone();
        let busy = busy.clone();
        let launch_btn = launch_btn.clone();
        let install_btn = install_btn.clone();
        let open_place_btn = open_place_btn.clone();
        let gen_and_open_btn = gen_and_open_btn.clone();
        let gen_only_btn = gen_only_btn.clone();

        Rc::new(move |also_launch: bool, launch_args: Vec<String>| {
            if *busy.borrow() {
                return;
            }
            *busy.borrow_mut() = true;
            launch_btn.set_sensitive(false);
            install_btn.set_sensitive(false);
            open_place_btn.set_sensitive(false);
            gen_and_open_btn.set_sensitive(false);
            gen_only_btn.set_sensitive(false);

            if !is_desktop_registered() {
                if let Ok(exe) = self_executable_path() {
                    let _ = install_desktop_integration(&exe);
                }
            }

            let cfg_snapshot = config.borrow().clone();
            let paths_clone = paths.clone();
            let tx_clone = tx.clone();

            rt.spawn(async move {
                let tx_prog = tx_clone.clone();
                let cb: crate::cdn::ProgressCallback = Arc::new(move |ev| {
                    let _ = tx_prog.send(UiEvent::Progress(ev));
                });

                if also_launch {
                    match bootstrap_and_launch(&paths_clone, &cfg_snapshot, &launch_args, Some(cb))
                        .await
                    {
                        Ok(child) => {
                            let pid = child.id();
                            let _ = tx_clone.send(UiEvent::TaskFinished {
                                toast: format!("Roblox Studio launched (PID {pid})"),
                                log_line: format!("Spawned RobloxStudioBeta.exe (PID {pid})"),
                            });
                        }
                        Err(e) => {
                            let _ = tx_clone.send(UiEvent::TaskFailed {
                                title: "Failed to Launch Studio".into(),
                                err: format!("{e:#}"),
                            });
                        }
                    }
                } else {
                    match bootstrap_studio(&paths_clone, &cfg_snapshot, false, Some(cb)).await {
                        Ok(outcome) => {
                            let _ = tx_clone.send(UiEvent::TaskFinished {
                                toast: format!(
                                    "Studio {} ({}) installed & ready!",
                                    outcome.version, outcome.guid
                                ),
                                log_line: format!(
                                    "Deployment verified: {} ({})",
                                    outcome.version, outcome.guid
                                ),
                            });
                        }
                        Err(e) => {
                            let _ = tx_clone.send(UiEvent::TaskFailed {
                                title: "Installation Failed".into(),
                                err: format!("{e:#}"),
                            });
                        }
                    }
                }
            });
        })
    };

    // Receiver loop on GTK main thread
    {
        let cdn_row = cdn_row.clone();
        let stage_label = stage_label.clone();
        let progress_bar = progress_bar.clone();
        let detail_label = detail_label.clone();
        let toast_overlay = toast_overlay.clone();
        let launch_btn = launch_btn.clone();
        let install_btn = install_btn.clone();
        let open_place_btn = open_place_btn.clone();
        let gen_and_open_btn = gen_and_open_btn.clone();
        let gen_only_btn = gen_only_btn.clone();
        let active_proj_row = active_proj_row.clone();
        let bridge_state = bridge_state.clone();
        let busy = busy.clone();
        let refresh_dashboard = refresh_dashboard.clone();
        let append_log = append_log.clone();
        let start_studio_task = start_studio_task.clone();
        let view_stack = view_stack.clone();
        let window_ref = window.clone();

        glib::MainContext::default().spawn_local(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    UiEvent::LiveVersionFetched(Ok((ver, guid))) => {
                        cdn_row.set_subtitle(&format!("{ver} ({guid})"));
                    }
                    UiEvent::LiveVersionFetched(Err(err)) => {
                        cdn_row.set_subtitle(&format!("Offline / CDN error: {err}"));
                    }
                    UiEvent::Progress(p) => {
                        stage_label.set_label(&p.stage);
                        progress_bar.set_fraction(p.fraction);
                        progress_bar.set_text(Some(&format!("{:.0}%", p.fraction * 100.0)));
                        detail_label.set_label(&p.detail);
                        append_log(&format!("[{}] {}", p.stage, p.detail));
                    }
                    UiEvent::AiGenerated {
                        game_name,
                        project_dir,
                        rbxlx_path,
                        launch_after,
                    } => {
                        *busy.borrow_mut() = false;
                        launch_btn.set_sensitive(true);
                        install_btn.set_sensitive(true);
                        open_place_btn.set_sensitive(true);
                        gen_and_open_btn.set_sensitive(true);
                        gen_only_btn.set_sensitive(true);

                        *bridge_state.active_project_dir.write().unwrap() =
                            Some(project_dir.clone());
                        active_proj_row.set_subtitle(&format!(
                            "{} -> {}",
                            game_name,
                            project_dir.display()
                        ));
                        append_log(&format!(
                            "Generated AI project '{}' at {}",
                            game_name,
                            rbxlx_path.display()
                        ));
                        toast_overlay.add_toast(adw::Toast::new(&format!(
                            "Generated '{game_name}' ({})",
                            rbxlx_path.file_name().unwrap_or_default().to_string_lossy()
                        )));

                        if launch_after {
                            view_stack.set_visible_child_name("dashboard");
                            start_studio_task(
                                true,
                                vec![rbxlx_path.to_string_lossy().to_string()],
                            );
                        }
                    }
                    UiEvent::TaskFinished { toast, log_line } => {
                        *busy.borrow_mut() = false;
                        launch_btn.set_sensitive(true);
                        install_btn.set_sensitive(true);
                        open_place_btn.set_sensitive(true);
                        gen_and_open_btn.set_sensitive(true);
                        gen_only_btn.set_sensitive(true);
                        progress_bar.set_fraction(1.0);
                        progress_bar.set_text(Some("100%"));
                        stage_label.set_label("Ready");
                        detail_label.set_label(&toast);
                        append_log(&log_line);
                        refresh_dashboard();
                        toast_overlay.add_toast(adw::Toast::new(&toast));
                    }
                    UiEvent::TaskFailed { title, err } => {
                        *busy.borrow_mut() = false;
                        launch_btn.set_sensitive(true);
                        install_btn.set_sensitive(true);
                        open_place_btn.set_sensitive(true);
                        gen_and_open_btn.set_sensitive(true);
                        gen_only_btn.set_sensitive(true);
                        stage_label.set_label(&title);
                        detail_label.set_label(&err);
                        append_log(&format!("ERROR ({title}): {err}"));
                        refresh_dashboard();

                        let dialog = adw::AlertDialog::builder()
                            .heading(&title)
                            .body(&err)
                            .default_response("ok")
                            .build();
                        dialog.add_response("ok", "OK");
                        dialog.present(Some(&window_ref));
                    }
                }
            }
        });
    }

    // Dashboard buttons
    {
        let run = start_studio_task.clone();
        launch_btn.connect_clicked(move |_| run(true, Vec::new()));
    }
    {
        let run = start_studio_task.clone();
        install_btn.connect_clicked(move |_| run(false, Vec::new()));
    }
    {
        let run = start_studio_task.clone();
        let win = window.clone();
        open_place_btn.connect_clicked(move |_| {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("Roblox Place & Model Files (*.rbxl, *.rbxlx, *.rbxm)"));
            filter.add_pattern("*.rbxl");
            filter.add_pattern("*.rbxlx");
            filter.add_pattern("*.rbxm");
            filter.add_pattern("*.rbxmx");

            let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);

            let dialog = gtk::FileDialog::builder()
                .title("Open Roblox Place File")
                .filters(&filters)
                .build();

            let run = run.clone();
            dialog.open(Some(&win), gtk::gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(path) = file.path() {
                        run(true, vec![path.to_string_lossy().to_string()]);
                    }
                }
            });
        });
    }

    // AI Creator buttons & settings bindings
    let run_ai_generation: Rc<dyn Fn(bool)> = {
        let rt = rt.clone();
        let paths = paths.clone();
        let config = config.clone();
        let prompt_buffer = prompt_buffer.clone();
        let tx = tx.clone();
        let busy = busy.clone();
        let gen_and_open_btn = gen_and_open_btn.clone();
        let gen_only_btn = gen_only_btn.clone();
        let toast_overlay = toast_overlay.clone();

        Rc::new(move |launch_after: bool| {
            if *busy.borrow() {
                return;
            }
            let prompt = prompt_buffer
                .text(
                    &prompt_buffer.start_iter(),
                    &prompt_buffer.end_iter(),
                    false,
                )
                .trim()
                .to_string();
            if prompt.is_empty() {
                toast_overlay.add_toast(adw::Toast::new("Enter a game description prompt first!"));
                return;
            }

            *busy.borrow_mut() = true;
            gen_and_open_btn.set_sensitive(false);
            gen_only_btn.set_sensitive(false);
            toast_overlay.add_toast(adw::Toast::new("Synthesizing 3D world & Luau scripts with AI..."));

            let ai_cfg = config.borrow().ai.clone();
            let projects_dir = paths.projects_dir.clone();
            let tx = tx.clone();

            rt.spawn(async move {
                let _ = tx.send(UiEvent::Progress(ProgressEvent {
                    stage: "AI Game Architect".into(),
                    detail: format!("Generating playable world & Luau scripts for: {prompt}"),
                    fraction: 0.45,
                }));

                match generate_blueprint_from_prompt(&ai_cfg, &prompt, false).await {
                    Ok(mut bp) => match write_project_to_disk(&projects_dir, &mut bp) {
                        Ok(saved) => {
                            let _ = tx.send(UiEvent::AiGenerated {
                                game_name: bp.name,
                                project_dir: saved.project_dir,
                                rbxlx_path: saved.rbxlx_path,
                                launch_after,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::TaskFailed {
                                title: "Failed to Write Project".into(),
                                err: format!("{e:#}"),
                            });
                        }
                    },
                    Err(e) => {
                        let _ = tx.send(UiEvent::TaskFailed {
                            title: "AI Generation Error".into(),
                            err: format!("{e:#}"),
                        });
                    }
                }
            });
        })
    };

    {
        let gen = run_ai_generation.clone();
        gen_and_open_btn.connect_clicked(move |_| gen(true));
    }
    {
        let gen = run_ai_generation.clone();
        gen_only_btn.connect_clicked(move |_| gen(false));
    }
    {
        let pdir = paths.projects_dir.clone();
        open_projects_btn.connect_clicked(move |_| {
            let _ = std::fs::create_dir_all(&pdir);
            let _ = std::process::Command::new("xdg-open").arg(&pdir).spawn();
        });
    }

    {
        let config = config.clone();
        let paths = paths.clone();
        let bridge_state = bridge_state.clone();
        let ai_model_entry = ai_model_entry.clone();
        provider_combo.connect_selected_notify(move |combo| {
            let idx = combo.selected() as usize;
            if let Some(&prov) = AiProvider::ALL.get(idx) {
                let default_m = prov.default_model().to_string();
                {
                    let mut cfg = config.borrow_mut();
                    cfg.ai.provider = prov;
                    cfg.ai.model = default_m.clone();
                    let _ = cfg.save(&paths);
                    *bridge_state.ai_settings.write().unwrap() = cfg.ai.clone();
                }
                ai_model_entry.set_text(&default_m);
            }
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        let bridge_state = bridge_state.clone();
        let toast_overlay = toast_overlay.clone();
        ai_model_entry.connect_apply(move |entry| {
            let mut cfg = config.borrow_mut();
            cfg.ai.model = entry.text().trim().to_string();
            let _ = cfg.save(&paths);
            *bridge_state.ai_settings.write().unwrap() = cfg.ai.clone();
            toast_overlay.add_toast(adw::Toast::new("Saved AI model"));
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        let bridge_state = bridge_state.clone();
        let toast_overlay = toast_overlay.clone();
        ai_url_entry.connect_apply(move |entry| {
            let mut cfg = config.borrow_mut();
            cfg.ai.base_url = entry.text().trim().to_string();
            let _ = cfg.save(&paths);
            *bridge_state.ai_settings.write().unwrap() = cfg.ai.clone();
            toast_overlay.add_toast(adw::Toast::new("Saved AI base URL"));
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        let bridge_state = bridge_state.clone();
        let toast_overlay = toast_overlay.clone();
        ai_key_entry.connect_apply(move |entry| {
            let mut cfg = config.borrow_mut();
            cfg.ai.api_key = entry.text().trim().to_string();
            let _ = cfg.save(&paths);
            *bridge_state.ai_settings.write().unwrap() = cfg.ai.clone();
            toast_overlay.add_toast(adw::Toast::new("Saved API key"));
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        let bridge_state = bridge_state.clone();
        watch_sync_switch.connect_active_notify(move |sw| {
            let mut cfg = config.borrow_mut();
            cfg.ai.watch_live_sync = sw.is_active();
            let _ = cfg.save(&paths);
            *bridge_state.ai_settings.write().unwrap() = cfg.ai.clone();
        });
    }

    // Desktop registration button
    {
        let toast_overlay = toast_overlay.clone();
        let refresh_dashboard = refresh_dashboard.clone();
        register_desktop_btn.connect_clicked(move |_| {
            match self_executable_path().and_then(|p| install_desktop_integration(&p)) {
                Ok(path) => {
                    refresh_dashboard();
                    toast_overlay.add_toast(adw::Toast::new(&format!(
                        "Registered {}",
                        path.display()
                    )));
                }
                Err(e) => {
                    toast_overlay.add_toast(adw::Toast::new(&format!("Registration failed: {e}")));
                }
            }
        });
    }

    // ==================== SETTINGS BINDINGS ====================
    {
        let config = config.clone();
        let paths = paths.clone();
        let refresh_dashboard = refresh_dashboard.clone();
        renderer_combo.connect_selected_notify(move |combo| {
            let idx = combo.selected() as usize;
            if let Some(&r) = Renderer::ALL.get(idx) {
                config.borrow_mut().renderer = r;
                let _ = config.borrow().save(&paths);
                refresh_dashboard();
            }
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        let refresh_dashboard = refresh_dashboard.clone();
        let gpu_keys = gpu_keys.clone();
        gpu_combo.connect_selected_notify(move |combo| {
            let idx = combo.selected() as usize;
            if let Some(key) = gpu_keys.get(idx) {
                config.borrow_mut().gpu_mode = key.clone();
                let _ = config.borrow().save(&paths);
                refresh_dashboard();
            }
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        fps_switch.connect_active_notify(move |sw| {
            config.borrow_mut().unlock_fps = sw.is_active();
            let _ = config.borrow().save(&paths);
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        let refresh_dashboard = refresh_dashboard.clone();
        wine_combo.connect_selected_notify(move |combo| {
            let idx = combo.selected() as usize;
            if let Some(&w) = WineSource::ALL.get(idx) {
                config.borrow_mut().wine_source = w;
                let _ = config.borrow().save(&paths);
                refresh_dashboard();
            }
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        let toast_overlay = toast_overlay.clone();
        custom_wine_entry.connect_apply(move |entry| {
            config.borrow_mut().custom_wine_root = entry.text().to_string();
            let _ = config.borrow().save(&paths);
            toast_overlay.add_toast(adw::Toast::new("Saved custom Wine path"));
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        let toast_overlay = toast_overlay.clone();
        let trigger_cdn_check = trigger_cdn_check.clone();
        channel_entry.connect_apply(move |entry| {
            config.borrow_mut().channel = entry.text().trim().to_string();
            let _ = config.borrow().save(&paths);
            toast_overlay.add_toast(adw::Toast::new("Saved deployment channel"));
            trigger_cdn_check();
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        vdesktop_switch.connect_active_notify(move |sw| {
            config.borrow_mut().virtual_desktop = sw.is_active();
            let _ = config.borrow().save(&paths);
        });
    }
    {
        let config = config.clone();
        let paths = paths.clone();
        let toast_overlay = toast_overlay.clone();
        vdesktop_res_entry.connect_apply(move |entry| {
            config.borrow_mut().virtual_desktop_res = entry.text().trim().to_string();
            let _ = config.borrow().save(&paths);
            toast_overlay.add_toast(adw::Toast::new("Saved virtual desktop resolution"));
        });
    }

    // Prefix utility buttons
    {
        let rt = rt.clone();
        let paths = paths.clone();
        let config = config.clone();
        let tx = tx.clone();
        wv2_btn.connect_clicked(move |_| {
            let state = InstallState::load(&paths);
            let Some(guid) = state.installed_guid else {
                let _ = tx.send(UiEvent::TaskFailed {
                    title: "Studio Not Installed Yet".into(),
                    err: "Click 'Install / Update' on the Studio tab first so the bundled WebView2 installer is downloaded.".into(),
                });
                return;
            };
            let cfg = config.borrow().clone();
            let paths = paths.clone();
            let tx = tx.clone();
            rt.spawn(async move {
                let _ = tx.send(UiEvent::Progress(ProgressEvent {
                    stage: "Installing WebView2".into(),
                    detail: "Running MicrosoftEdgeWebview2Setup.exe inside Wine prefix...".into(),
                    fraction: 0.5,
                }));
                let res = async {
                    let client = build_http_client()?;
                    let (bins, _) = resolve_wine_bins(&client, &paths, &cfg, None).await?;
                    install_bundled_webview2(&bins, &paths, &cfg, &guid).await
                }
                .await;

                match res {
                    Ok(()) => {
                        let _ = tx.send(UiEvent::TaskFinished {
                            toast: "WebView2 Runtime installed!".into(),
                            log_line: "WebView2 installation completed.".into(),
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(UiEvent::TaskFailed {
                            title: "WebView2 Installer Error".into(),
                            err: format!("{e:#}"),
                        });
                    }
                }
            });
        });
    }
    {
        let paths = paths.clone();
        let config = config.clone();
        let toast_overlay = toast_overlay.clone();
        winecfg_btn.connect_clicked(move |_| {
            if let Ok(bins) = resolve_local_wine_bins(&paths, &config.borrow()) {
                let _ = spawn_wine_utility(&bins, &paths, &config.borrow(), "winecfg");
                toast_overlay.add_toast(adw::Toast::new("Launched winecfg"));
            }
        });
    }
    {
        let paths = paths.clone();
        let config = config.clone();
        let toast_overlay = toast_overlay.clone();
        regedit_btn.connect_clicked(move |_| {
            if let Ok(bins) = resolve_local_wine_bins(&paths, &config.borrow()) {
                let _ = spawn_wine_utility(&bins, &paths, &config.borrow(), "regedit");
                toast_overlay.add_toast(adw::Toast::new("Launched regedit"));
            }
        });
    }
    {
        let data_dir = paths.data_dir.clone();
        folder_btn.connect_clicked(move |_| {
            let _ = std::fs::create_dir_all(&data_dir);
            let _ = std::process::Command::new("xdg-open").arg(&data_dir).spawn();
        });
    }
    {
        let paths = paths.clone();
        let config = config.clone();
        let toast_overlay = toast_overlay.clone();
        kill_btn.connect_clicked(move |_| {
            if let Ok(bins) = resolve_local_wine_bins(&paths, &config.borrow()) {
                let _ = kill_wineserver(&bins, &paths, &config.borrow());
                toast_overlay.add_toast(adw::Toast::new("Stopped Studio Wine prefix"));
            }
        });
    }

    // FFlags save & Log viewer buttons
    {
        let fflags_buffer = fflags_buffer.clone();
        let config = config.clone();
        let paths = paths.clone();
        let toast_overlay = toast_overlay.clone();
        let window_ref = window.clone();
        save_fflags_btn.connect_clicked(move |_| {
            let text = fflags_buffer
                .text(&fflags_buffer.start_iter(), &fflags_buffer.end_iter(), false)
                .to_string();
            match serde_json::from_str::<std::collections::BTreeMap<String, serde_json::Value>>(
                &text,
            ) {
                Ok(parsed) => {
                    config.borrow_mut().fflags = parsed;
                    if let Err(e) = config.borrow().save(&paths) {
                        toast_overlay.add_toast(adw::Toast::new(&format!("Save failed: {e}")));
                        return;
                    }
                    let state = InstallState::load(&paths);
                    if let Some(guid) = state.installed_guid {
                        let vdir = paths.version_dir(&guid);
                        if vdir.exists() {
                            let _ = write_fflags(&vdir, Some(&paths.appdata_dir), &config.borrow());
                        }
                    }
                    toast_overlay.add_toast(adw::Toast::new("Fast Flags validated & applied!"));
                }
                Err(e) => {
                    let dialog = adw::AlertDialog::builder()
                        .heading("Invalid Fast Flags JSON")
                        .body(format!("Please fix JSON syntax:\n{e}"))
                        .default_response("ok")
                        .build();
                    dialog.add_response("ok", "OK");
                    dialog.present(Some(&window_ref));
                }
            }
        });
    }
    {
        let logs_buffer = logs_buffer.clone();
        let log_file = paths.logs_dir.join("studio-latest.log");
        let toast_overlay = toast_overlay.clone();
        load_studio_log_btn.connect_clicked(move |_| match std::fs::read_to_string(&log_file) {
            Ok(content) => {
                let start_idx = content.len().saturating_sub(32 * 1024);
                let slice = content
                    .char_indices()
                    .find(|&(i, _)| i >= start_idx)
                    .map(|(i, _)| &content[i..])
                    .unwrap_or(&content);
                logs_buffer.set_text(slice);
                toast_overlay.add_toast(adw::Toast::new("Loaded studio-latest.log"));
            }
            Err(_) => {
                toast_overlay.add_toast(adw::Toast::new("No studio-latest.log found yet"));
            }
        });
    }

    window.present();
}
