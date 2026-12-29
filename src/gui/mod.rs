use crate::ai::generate_blueprint_from_prompt;
use crate::bootstrap::{bootstrap_and_launch, bootstrap_studio, build_http_client};
use crate::bridge::{load_or_create_bridge_token, run_bridge_server, BridgeState};
use crate::cdn::{fetch_latest_version, write_fflags, ProgressCallback, ProgressEvent};
use crate::config::{AiProvider, AppConfig, InstallState, Renderer, WineSource};
use crate::desktop::{
    ensure_desktop_integration, install_desktop_integration, is_desktop_registered,
};
use crate::diagnostics;
use crate::gpu::{detect_gpus, select_gpu, GpuCard};
use crate::i18n::{self, error, mark, t, tf};
use crate::logs::{read_log_tail, redact};
use crate::mcp::send_hyprland_shortcut;
use crate::paths::{runs_from_package, self_executable_path, AppPaths};
use crate::plugin::install_studio_ai_plugin;
use crate::prefabs::{build_prefab_blueprint, PrefabKind};
use crate::rbxlx::{rebuild_project_from_disk, write_project_to_disk};
use crate::rojo::Source;
use crate::updater::{self, UpdateInfo};
use crate::wine::{
    install_bundled_webview2, kill_wineserver, reset_studio_auth_cache, resolve_local_wine_bins,
    resolve_wine_bins, spawn_wine_utility,
};
use anyhow::Result;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use tokio::runtime::Runtime;

mod history;
pub mod launch;
mod projects;
mod wine_version;

slint::include_modules!();

struct SharedGuiState {
    config: Mutex<AppConfig>,
    pending_update: Mutex<Option<UpdateInfo>>,
    gpus: Vec<GpuCard>,
    paths: AppPaths,
    bridge: BridgeState,
}

pub fn run_gui(rt: Arc<Runtime>, paths: AppPaths) -> Result<()> {
    let initial_cfg = AppConfig::load(&paths).unwrap_or_default();
    let gpus = detect_gpus();
    let bridge_port = initial_cfg.ai.bridge_port;
    let bridge_state = BridgeState::new(
        initial_cfg.ai.clone(),
        None,
        &load_or_create_bridge_token(&paths)?,
    );

    let shared = Arc::new(SharedGuiState {
        config: Mutex::new(initial_cfg.clone()),
        pending_update: Mutex::new(None),
        gpus,
        paths: paths.clone(),
        bridge: bridge_state.clone(),
    });

    let ui = AppWindow::new().map_err(|e| anyhow::anyhow!("Failed to create Slint window: {e}"))?;
    let _ = slint::set_xdg_app_id("linblox-studio");

    populate_initial_ui(&ui, &shared);

    // Start local HTTP AI Bridge and report startup status visibly instead of ignoring errors.
    {
        let bs = bridge_state.clone();
        let ui_weak = ui.as_weak();
        ui.set_bridge_label(format!("127.0.0.1:{bridge_port}").into());
        rt.spawn(async move {
            if let Err(e) = run_bridge_server(bridge_port, bs).await {
                let msg = tf(
                    "AI Bridge failed on port {}: {}",
                    &[&bridge_port, &error(&e)],
                );
                update_ui(&ui_weak, move |w| {
                    w.set_bridge_online(false);
                    append_log(&w, &msg);
                    show_toast(&w, &msg, true);
                });
            }
        });
    }

    if initial_cfg.ai.auto_install_plugin {
        if let Err(e) = install_studio_ai_plugin(&paths, bridge_port) {
            append_log(
                &ui,
                &format!("Warning: failed to install Studio AI plugin: {e:#}"),
            );
        }
    }

    // Wire all UI callbacks
    wire_dashboard_callbacks(&ui, &rt, &shared);
    wire_workspace_callbacks(&ui, &rt, &shared);
    wire_ai_callbacks(&ui, &rt, &shared);
    wire_settings_callbacks(&ui, &rt, &shared);
    wire_updater_callbacks(&ui, &rt, &shared);
    wire_fflags_and_log_callbacks(&ui, &shared);
    history::wire(&ui, &rt, &shared);
    projects::wire(&ui, &rt, &shared);
    wine_version::wire(&ui, &rt, &shared);

    // Lightweight heartbeat observer to keep Studio Live badge up to date
    {
        let ui_weak = ui.as_weak();
        let bridge = shared.bridge.clone();
        rt.spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let (connected, _) = bridge.studio_connection_status();
                update_ui(&ui_weak, move |w| {
                    w.set_studio_plugin_connected(connected);
                });
            }
        });
    }

    // Background startup tasks: CDN version check + optional GitHub self-update check
    trigger_cdn_check(ui.as_weak(), &rt);
    if initial_cfg.auto_check_updates {
        trigger_update_check(ui.as_weak(), &rt, &shared, true);
    }

    ui.run()
        .map_err(|e| anyhow::anyhow!("Slint event loop error: {e}"))?;
    Ok(())
}

fn populate_initial_ui(ui: &AppWindow, shared: &Arc<SharedGuiState>) {
    let cfg = shared.config.lock().unwrap().clone();
    ui.set_app_version(updater::CURRENT_VERSION.into());
    ui.set_auto_check_updates(cfg.auto_check_updates);
    let language = i18n::LANGUAGES.iter().position(|l| *l == cfg.language);
    ui.set_language_index(language.unwrap_or(0) as i32);
    let _ = slint::select_bundled_translation(i18n::window_language(&cfg.language));

    // Installed build status
    refresh_install_status(ui, &shared.paths);

    // GPU options & summary
    let mut gpu_labels: Vec<SharedString> = vec![t("Auto (Best Discrete GPU)").into()];
    let mut selected_gpu_idx: i32 = 0;
    for (idx, card) in shared.gpus.iter().enumerate() {
        gpu_labels.push(format!("[{}] {}", card.pci_slot, card.display_label()).into());
        if cfg.gpu_mode == card.pci_slot {
            selected_gpu_idx = (idx + 1) as i32;
        }
    }
    ui.set_gpu_options(ModelRc::from(Rc::new(VecModel::from(gpu_labels))));
    ui.set_gpu_index(selected_gpu_idx);
    refresh_gpu_summary(ui, &cfg, &shared.gpus);

    // Wine & Desktop status
    refresh_wine_and_desktop_status(ui, &shared.paths, &cfg);

    // AI settings
    let ai_idx = AiProvider::ALL
        .iter()
        .position(|p| *p == cfg.ai.provider)
        .unwrap_or(0) as i32;
    ui.set_ai_provider_index(ai_idx);
    ui.set_ai_model(cfg.ai.model.clone().into());
    ui.set_ai_api_key(cfg.ai.api_key.clone().into());
    ui.set_ai_base_url(cfg.ai.base_url.clone().into());

    // Graphics & Wine settings
    let ren_idx = Renderer::ALL
        .iter()
        .position(|r| *r == cfg.renderer)
        .unwrap_or(0) as i32;
    ui.set_renderer_index(ren_idx);
    ui.set_dxvk_version(cfg.dxvk_version.clone().into());

    let wine_idx = WineSource::ALL
        .iter()
        .position(|w| *w == cfg.wine_source)
        .unwrap_or(0) as i32;
    ui.set_wine_source_index(wine_idx);
    ui.set_custom_wine_root(cfg.custom_wine_root.clone().into());
    ui.set_virtual_desktop(cfg.virtual_desktop);
    ui.set_virtual_desktop_res(cfg.virtual_desktop_res.clone().into());
    ui.set_dpi_scale(
        cfg.dpi_scale
            .map(|d| d.to_string())
            .unwrap_or_default()
            .into(),
    );
    ui.set_unlock_fps(cfg.unlock_fps);
    ui.set_affiliation_notice(t(crate::paths::AFFILIATION_NOTICE).into());
    ui.set_debug_logs(cfg.debug_logs);
    ui.set_wine_wayland(cfg.wine_wayland);
    ui.set_studio_dark_theme(cfg.studio_dark_theme);

    // FFlags JSON
    let fflags_pretty = serde_json::to_string_pretty(&cfg.fflags).unwrap_or_else(|_| "{}".into());
    ui.set_fflags_json(fflags_pretty.into());

    // Local projects list
    refresh_local_projects(ui, &shared.paths.projects_dir);

    append_log(
        ui,
        &format!(
            "Linblox Studio v{} ready. AI Bridge listening on 127.0.0.1:{}.",
            updater::CURRENT_VERSION,
            cfg.ai.bridge_port
        ),
    );
}

fn wire_dashboard_callbacks(ui: &AppWindow, rt: &Arc<Runtime>, shared: &Arc<SharedGuiState>) {
    // Launch Studio
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_launch_studio(move || {
            run_studio_task(ui_weak.clone(), &rt, &shared, true, Vec::new());
        });
    }

    // Install / Update Studio
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_install_studio(move || {
            run_studio_task(ui_weak.clone(), &rt, &shared, false, Vec::new());
        });
    }

    // Open .rbxl / .rbxlx via XDG portal dialog
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_open_place_file(move || {
            let ui_weak = ui_weak.clone();
            let rt_inner = rt.clone();
            let shared = shared.clone();
            rt.spawn(async move {
                let picked = rfd::AsyncFileDialog::new()
                    .set_title("Open Roblox Place File")
                    .add_filter("Roblox Places", &["rbxl", "rbxlx"])
                    .pick_file()
                    .await;
                if let Some(handle) = picked {
                    let path_str = handle.path().to_string_lossy().to_string();
                    run_studio_task(ui_weak, &rt_inner, &shared, true, vec![path_str]);
                }
            });
        });
    }

    // Open a Rojo project from a GitHub link or a folder
    {
        let ui_weak = ui.as_weak();
        ui.on_open_rojo_project(move |link| open_rojo_project(&ui_weak, &link));
    }
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        ui.on_choose_rojo_folder(move || {
            let ui_weak = ui_weak.clone();
            rt.spawn(async move {
                let picked = rfd::AsyncFileDialog::new()
                    .set_title("Choose the project folder")
                    .pick_folder()
                    .await;
                if let Some(folder) = picked {
                    open_rojo_project(&ui_weak, &folder.path().to_string_lossy());
                }
            });
        });
    }

    // Refresh Live CDN
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        ui.on_refresh_cdn(move || {
            trigger_cdn_check(ui_weak.clone(), &rt);
        });
    }
}

fn wire_workspace_callbacks(ui: &AppWindow, rt: &Arc<Runtime>, shared: &Arc<SharedGuiState>) {
    // Refresh DataModel tree
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_ws_refresh_tree(move || {
            let filter = ui_weak
                .upgrade()
                .map(|w| w.get_ws_filter().to_string().to_ascii_lowercase())
                .unwrap_or_default();
            let ui_weak = ui_weak.clone();
            let bridge = shared.bridge.clone();
            rt.spawn(async move {
                match bridge
                    .execute_studio_rpc(
                        "get_tree".into(),
                        serde_json::json!({ "depth": 3, "max_nodes": 350 }),
                        std::time::Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(res) if res.ok => {
                        let mut flat = Vec::new();
                        if let Some(services) = res.data.get("services").and_then(|v| v.as_array())
                        {
                            for svc in services {
                                flatten_tree_json(svc, 0, &filter, &mut flat);
                            }
                        }
                        update_ui(&ui_weak, move |w| {
                            w.set_studio_plugin_connected(true);
                            w.set_ws_tree(ModelRc::from(Rc::new(VecModel::from(flat))));
                        });
                    }
                    Ok(res) => {
                        let err = res.error.unwrap_or_else(|| "get_tree failed".into());
                        update_ui(&ui_weak, move |w| show_toast(&w, &err, true));
                    }
                    Err(e) => {
                        let msg = error(&e);
                        update_ui(&ui_weak, move |w| {
                            w.set_studio_plugin_connected(false);
                            w.set_progress_detail(msg.into());
                        });
                    }
                }
            });
        });
    }

    // Select node -> fetch instance properties & script source
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_ws_select_node(move |path| {
            let path_s = path.to_string();
            let ui_weak = ui_weak.clone();
            let bridge = shared.bridge.clone();
            rt.spawn(async move {
                match bridge
                    .execute_studio_rpc(
                        "get_instance".into(),
                        serde_json::json!({ "path": path_s }),
                        std::time::Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(res) if res.ok => {
                        let data = res.data;
                        let cls = data
                            .get("class_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let src = data
                            .get("source")
                            .and_then(|v| v.as_str())
                            .map(String::from);
                        let is_script = src.is_some();
                        let mut props = Vec::new();
                        if let Some(map) = data.get("properties").and_then(|v| v.as_object()) {
                            for (k, v) in map {
                                props.push(PropRowItem {
                                    key: k.clone().into(),
                                    value: v.to_string().trim_matches('"').to_string().into(),
                                });
                            }
                        }
                        update_ui(&ui_weak, move |w| {
                            w.set_ws_selected_path(path_s.into());
                            w.set_ws_selected_class(cls.into());
                            w.set_ws_selected_is_script(is_script);
                            w.set_ws_script_source(src.unwrap_or_default().into());
                            w.set_ws_properties(ModelRc::from(Rc::new(VecModel::from(props))));
                        });
                    }
                    Ok(res) => {
                        let err = res.error.unwrap_or_else(|| "get_instance failed".into());
                        update_ui(&ui_weak, move |w| show_toast(&w, &err, true));
                    }
                    Err(e) => {
                        let msg = error(&e);
                        update_ui(&ui_weak, move |w| show_toast(&w, &msg, true));
                    }
                }
            });
        });
    }

    // Save edited script source back to Studio
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_ws_save_script(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let path = w.get_ws_selected_path().to_string();
            let cls = w.get_ws_selected_class().to_string();
            let src = w.get_ws_script_source().to_string();
            if path.is_empty() {
                return;
            }
            let ui_weak = ui_weak.clone();
            let bridge = shared.bridge.clone();
            rt.spawn(async move {
                match bridge
                    .execute_studio_rpc(
                        "write_script".into(),
                        serde_json::json!({ "path": path, "class_name": cls, "source": src }),
                        std::time::Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(res) if res.ok => update_ui(&ui_weak, move |w| {
                        show_toast(&w, &tf("Saved script '{}' to Studio!", &[&path]), false);
                    }),
                    Ok(res) => {
                        let err = res.error.unwrap_or_else(|| "Save failed".into());
                        update_ui(&ui_weak, move |w| show_toast(&w, &err, true));
                    }
                    Err(e) => {
                        let msg = error(&e);
                        update_ui(&ui_weak, move |w| show_toast(&w, &msg, true));
                    }
                }
            });
        });
    }

    // Apply property edit to selected instance
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_ws_apply_property(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let path = w.get_ws_selected_path().to_string();
            let key = w.get_ws_edit_prop_key().to_string().trim().to_string();
            let raw_val = w.get_ws_edit_prop_val().to_string().trim().to_string();
            if path.is_empty() || key.is_empty() {
                return;
            }
            let parsed_val: serde_json::Value =
                serde_json::from_str(&raw_val).unwrap_or(serde_json::Value::String(raw_val));
            let mut props = serde_json::Map::new();
            props.insert(key.clone(), parsed_val);

            let ui_weak = ui_weak.clone();
            let bridge = shared.bridge.clone();
            rt.spawn(async move {
                match bridge
                    .execute_studio_rpc(
                        "set_properties".into(),
                        serde_json::json!({ "path": path, "properties": props }),
                        std::time::Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(res) if res.ok => update_ui(&ui_weak, move |w| {
                        show_toast(&w, &tf("Updated {} on {}", &[&key, &path]), false);
                        w.invoke_ws_select_node(path.into());
                    }),
                    Ok(res) => {
                        let err = res.error.unwrap_or_else(|| "set_properties failed".into());
                        update_ui(&ui_weak, move |w| show_toast(&w, &err, true));
                    }
                    Err(e) => {
                        let msg = error(&e);
                        update_ui(&ui_weak, move |w| show_toast(&w, &msg, true));
                    }
                }
            });
        });
    }

    // Quick create (+Part, +Script, +Folder)
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_ws_create_quick(move |cls| {
            let cls_s = cls.to_string();
            let parent = ui_weak
                .upgrade()
                .map(|w| w.get_ws_selected_path().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if cls_s == "Script" {
                        "ServerScriptService".into()
                    } else {
                        "Workspace".into()
                    }
                });
            let ui_weak = ui_weak.clone();
            let bridge = shared.bridge.clone();
            rt.spawn(async move {
                let name = format!("New{cls_s}");
                let params = if cls_s == "Part" {
                    serde_json::json!({
                        "class_name": "Part",
                        "name": name,
                        "parent": parent,
                        "properties": { "Size": [6, 2, 6], "Position": [0, 4, 0], "Anchored": true }
                    })
                } else if cls_s == "Script" {
                    serde_json::json!({
                        "class_name": "Script",
                        "name": name,
                        "parent": parent,
                        "source": "print('Hello from Linblox Native Workspace!')\n"
                    })
                } else {
                    serde_json::json!({ "class_name": cls_s, "name": name, "parent": parent })
                };
                match bridge
                    .execute_studio_rpc(
                        "create_instance".into(),
                        params,
                        std::time::Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(res) if res.ok => update_ui(&ui_weak, move |w| {
                        show_toast(&w, &tf("Created {} inside {}", &[&cls_s, &parent]), false);
                        w.invoke_ws_refresh_tree();
                    }),
                    Ok(res) => {
                        let err = res.error.unwrap_or_else(|| "create_instance failed".into());
                        update_ui(&ui_weak, move |w| show_toast(&w, &err, true));
                    }
                    Err(e) => {
                        let msg = error(&e);
                        update_ui(&ui_weak, move |w| show_toast(&w, &msg, true));
                    }
                }
            });
        });
    }

    // Delete selected instance
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_ws_delete_selected(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let path = w.get_ws_selected_path().to_string();
            if path.is_empty() {
                return;
            }
            let ui_weak = ui_weak.clone();
            let bridge = shared.bridge.clone();
            rt.spawn(async move {
                match bridge
                    .execute_studio_rpc(
                        "delete_instance".into(),
                        serde_json::json!({ "path": path }),
                        std::time::Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(res) if res.ok => update_ui(&ui_weak, move |w| {
                        w.set_ws_selected_path("".into());
                        w.set_ws_selected_class("".into());
                        w.set_ws_selected_is_script(false);
                        show_toast(&w, &tf("Deleted {} (Ctrl+Z to undo)", &[&path]), false);
                        w.invoke_ws_refresh_tree();
                    }),
                    Ok(res) => {
                        let err = res.error.unwrap_or_else(|| "delete_instance failed".into());
                        update_ui(&ui_weak, move |w| show_toast(&w, &err, true));
                    }
                    Err(e) => {
                        let msg = error(&e);
                        update_ui(&ui_weak, move |w| show_toast(&w, &msg, true));
                    }
                }
            });
        });
    }

    // Run Luau Command Bar
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_ws_run_command(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let code = w.get_ws_command_luau().to_string();
            if code.trim().is_empty() {
                return;
            }
            let ui_weak = ui_weak.clone();
            let bridge = shared.bridge.clone();
            rt.spawn(async move {
                match bridge
                    .execute_studio_rpc(
                        "run_luau".into(),
                        serde_json::json!({ "code": code }),
                        std::time::Duration::from_secs(15),
                    )
                    .await
                {
                    Ok(res) if res.ok => {
                        let out = res
                            .data
                            .get("output")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            })
                            .unwrap_or_default();
                        let ret = res
                            .data
                            .get("returned")
                            .map(|v| v.to_string())
                            .unwrap_or_default();
                        update_ui(&ui_weak, move |w| {
                            let mut cur = w.get_ws_output_logs().to_string();
                            if !cur.is_empty() {
                                cur.push('\n');
                            }
                            cur.push_str(&format!("> {code}"));
                            if !out.is_empty() {
                                cur.push('\n');
                                cur.push_str(&out);
                            }
                            if !ret.is_empty() && ret != "null" && ret != "\"nil\"" {
                                cur.push_str(&format!("\n<= {ret}"));
                            }
                            w.set_ws_output_logs(cur.into());
                            w.set_ws_command_luau("".into());
                        });
                    }
                    Ok(res) => {
                        let err = res.error.unwrap_or_else(|| "run_luau failed".into());
                        update_ui(&ui_weak, move |w| show_toast(&w, &err, true));
                    }
                    Err(e) => {
                        let msg = error(&e);
                        update_ui(&ui_weak, move |w| show_toast(&w, &msg, true));
                    }
                }
            });
        });
    }

    // Refresh & Clear Output
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_ws_refresh_output(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let entries = shared.bridge.recent_studio_logs(120, None);
            let text = entries
                .into_iter()
                .map(|e| format!("[{}] {}", e.level.to_ascii_uppercase(), e.message))
                .collect::<Vec<_>>()
                .join("\n");
            w.set_ws_output_logs(text.into());
        });
    }
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_ws_clear_output(move || {
            shared.bridge.clear_studio_logs();
            if let Some(w) = ui_weak.upgrade() {
                w.set_ws_output_logs("".into());
            }
        });
    }

    // Undo / Redo
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_ws_undo(move || {
            let ui_weak = ui_weak.clone();
            let bridge = shared.bridge.clone();
            rt.spawn(async move {
                let _ = bridge
                    .execute_studio_rpc(
                        "undo".into(),
                        serde_json::json!({}),
                        std::time::Duration::from_secs(8),
                    )
                    .await;
                update_ui(&ui_weak, |w| w.invoke_ws_refresh_tree());
            });
        });
    }
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_ws_redo(move || {
            let ui_weak = ui_weak.clone();
            let bridge = shared.bridge.clone();
            rt.spawn(async move {
                let _ = bridge
                    .execute_studio_rpc(
                        "redo".into(),
                        serde_json::json!({}),
                        std::time::Duration::from_secs(8),
                    )
                    .await;
                update_ui(&ui_weak, |w| w.invoke_ws_refresh_tree());
            });
        });
    }

    // Play / Stop shortcut dispatch to Roblox Studio window
    {
        let ui_weak = ui.as_weak();
        ui.on_ws_playtest(move |action| {
            let act = action.to_string();
            let mods = if act == "stop" { "SHIFT" } else { "" };
            let dispatched = send_hyprland_shortcut(mods, "F5").is_some();
            if let Some(w) = ui_weak.upgrade() {
                if dispatched {
                    show_toast(
                        &w,
                        &tf("Sent {} shortcut to Roblox Studio.", &[&act]),
                        false,
                    );
                } else {
                    show_toast(&w, "Roblox Studio window not found on Hyprland.", true);
                }
            }
        });
    }
}

fn flatten_tree_json(
    node: &serde_json::Value,
    depth: i32,
    filter: &str,
    out: &mut Vec<TreeNodeItem>,
) {
    let name = node.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let class_name = node
        .get("class_name")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let path = node.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let is_script = matches!(class_name, "Script" | "LocalScript" | "ModuleScript");

    let matches_filter = filter.is_empty()
        || name.to_ascii_lowercase().contains(filter)
        || class_name.to_ascii_lowercase().contains(filter);

    if matches_filter {
        out.push(TreeNodeItem {
            name: name.into(),
            class_name: class_name.into(),
            path: path.into(),
            depth: if filter.is_empty() { depth } else { 0 },
            is_script,
        });
    }

    if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
        for ch in children {
            flatten_tree_json(ch, depth + 1, filter, out);
        }
    }
}

fn wire_ai_callbacks(ui: &AppWindow, rt: &Arc<Runtime>, shared: &Arc<SharedGuiState>) {
    // Provider changed -> update default model if unchanged or empty
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_ai_provider_changed(move |idx| {
            let Some(w) = ui_weak.upgrade() else { return };
            let provider = AiProvider::ALL
                .get(idx.max(0) as usize)
                .copied()
                .unwrap_or(AiProvider::Template);
            w.set_ai_model(provider.default_model().into());
            save_ai_settings_from_ui(&w, &shared);
        });
    }

    // AI field edited
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_ai_settings_changed(move || {
            if let Some(w) = ui_weak.upgrade() {
                save_ai_settings_from_ui(&w, &shared);
            }
        });
    }

    // Generate game
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_generate_game(move |launch_after| {
            let Some(w) = ui_weak.upgrade() else { return };
            let prompt = w.get_ai_prompt().to_string();
            if prompt.trim().len() < 3 {
                show_toast(
                    &w,
                    "Enter a short description of the game you want to generate.",
                    true,
                );
                return;
            }
            save_ai_settings_from_ui(&w, &shared);
            w.set_busy(true);
            w.set_progress_stage(t("AI Studio").into());
            w.set_progress_detail(t("Generating Roblox blueprint & Luau scripts...").into());
            w.set_progress_value(0.25);

            let ai_cfg = shared.config.lock().unwrap().ai.clone();
            let projects_dir = shared.paths.projects_dir.clone();
            let bridge = shared.bridge.clone();
            let ui_weak = ui_weak.clone();
            let rt_inner = rt.clone();
            let shared_clone = shared.clone();

            rt.spawn(async move {
                match generate_blueprint_from_prompt(&ai_cfg, &prompt, false).await {
                    Ok(mut bp) => match write_project_to_disk(&projects_dir, &mut bp) {
                        Ok(saved) => {
                            *bridge.active_project_dir.write().unwrap() =
                                Some(saved.project_dir.clone());
                            *bridge.latest_blueprint.write().unwrap() = Some(bp.clone());
                            let game_name = bp.name.clone();
                            let rbxlx_str = saved.rbxlx_path.to_string_lossy().to_string();
                            let projects_dir_ui = projects_dir.clone();

                            update_ui(&ui_weak, move |w| {
                                w.set_busy(false);
                                w.set_progress_stage(t("Ready").into());
                                w.set_progress_detail(tf("Generated '{}'.", &[&game_name]).into());
                                w.set_progress_value(1.0);
                                refresh_local_projects(&w, &projects_dir_ui);
                                append_log(
                                    &w,
                                    &format!("Generated project '{game_name}' -> {rbxlx_str}"),
                                );
                                show_toast(&w, &tf("Generated '{}'!", &[&game_name]), false);
                            });

                            if launch_after {
                                run_studio_task(
                                    ui_weak,
                                    &rt_inner,
                                    &shared_clone,
                                    true,
                                    vec![saved.rbxlx_path.to_string_lossy().to_string()],
                                );
                            }
                        }
                        Err(e) => finish_task_error(&ui_weak, "Project save failed", &error(&e)),
                    },
                    Err(e) => finish_task_error(&ui_weak, "AI generation failed", &error(&e)),
                }
            });
        });
    }

    // Quick prefab project
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_spawn_prefab_project(move |slug| {
            let slug_s = slug.to_string();
            let projects_dir = shared.paths.projects_dir.clone();
            let ui_weak = ui_weak.clone();
            let rt_inner = rt.clone();
            let shared_clone = shared.clone();

            rt.spawn(async move {
                match PrefabKind::from_slug(&slug_s) {
                    Ok(kind) => {
                        let mut bp = build_prefab_blueprint(kind, [0.0, 0.0, -16.0], true);
                        match write_project_to_disk(&projects_dir, &mut bp) {
                            Ok(saved) => {
                                let rbxlx_str = saved.rbxlx_path.to_string_lossy().to_string();
                                let proj_dir_ui = projects_dir.clone();
                                let name = bp.name.clone();
                                update_ui(&ui_weak, move |w| {
                                    refresh_local_projects(&w, &proj_dir_ui);
                                    append_log(
                                        &w,
                                        &format!("Created prefab project '{name}' -> {rbxlx_str}"),
                                    );
                                    show_toast(
                                        &w,
                                        &tf("Created prefab '{}', launching Studio...", &[&name]),
                                        false,
                                    );
                                });
                                run_studio_task(
                                    ui_weak,
                                    &rt_inner,
                                    &shared_clone,
                                    true,
                                    vec![saved.rbxlx_path.to_string_lossy().to_string()],
                                );
                            }
                            Err(e) => finish_task_error(&ui_weak, "Prefab failed", &error(&e)),
                        }
                    }
                    Err(e) => finish_task_error(&ui_weak, "Unknown prefab", &error(&e)),
                }
            });
        });
    }

    // Open Projects Folder
    {
        let projects_dir = shared.paths.projects_dir.clone();
        ui.on_open_projects_folder(move || {
            let _ = Command::new("xdg-open").arg(&projects_dir).spawn();
        });
    }

    // Refresh local projects
    {
        let ui_weak = ui.as_weak();
        let projects_dir = shared.paths.projects_dir.clone();
        ui.on_refresh_projects(move || {
            if let Some(w) = ui_weak.upgrade() {
                refresh_local_projects(&w, &projects_dir);
            }
        });
    }

    // Open local project in Studio
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_open_project_in_studio(move |rbxlx_path| {
            let path_s = rbxlx_path.to_string();
            if let Some(parent) = Path::new(&path_s).parent() {
                *shared.bridge.active_project_dir.write().unwrap() = Some(parent.to_path_buf());
            }
            run_studio_task(ui_weak.clone(), &rt, &shared, true, vec![path_s]);
        });
    }

    // Rebuild .rbxlx from Linux Luau files
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_rebuild_project(move |proj_path| {
            let Some(w) = ui_weak.upgrade() else { return };
            let dir = PathBuf::from(proj_path.to_string());
            match rebuild_project_from_disk(&dir) {
                Ok((bp, out)) => {
                    *shared.bridge.active_project_dir.write().unwrap() = Some(dir);
                    *shared.bridge.latest_blueprint.write().unwrap() = Some(bp.clone());
                    let msg = tf("Rebuilt '{}' -> {}", &[&bp.name, &out.display()]);
                    append_log(&w, &msg);
                    show_toast(&w, &msg, false);
                }
                Err(e) => {
                    let msg = tf("Rebuild failed: {}", &[&error(&e)]);
                    append_log(&w, &msg);
                    show_toast(&w, &msg, true);
                }
            }
        });
    }

    // Auto-configure MCP in detected AI coding agents
    {
        let ui_weak = ui.as_weak();
        ui.on_install_mcp_clients(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            match crate::mcp::auto_install_mcp_clients() {
                Ok(updated) if !updated.is_empty() => {
                    let names: Vec<String> = updated.iter().map(|(n, _)| n.clone()).collect();
                    let msg = tf("MCP configured for: {}", &[&names.join(", ")]);
                    append_log(&w, &msg);
                    show_toast(&w, &msg, false);
                }
                Ok(_) => {
                    let msg = &t("No agent config dirs found (~/.cursor, ~/.claude.json, etc.). Use 'Copy MCP Config JSON' instead.");
                    append_log(&w, msg);
                    show_toast(&w, msg, false);
                }
                Err(e) => show_toast(&w, &tf("MCP auto-config failed: {}", &[&error(&e)]), true),
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_copy_logs(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            if copy_text_to_clipboard(&redact(&w.get_logs_text())) {
                show_toast(&w, "Logs copied to clipboard!", false);
            } else {
                show_toast(
                    &w,
                    "Clipboard tool not found (install wl-clipboard or xclip).",
                    true,
                );
            }
        });
    }

    // Copy MCP JSON snippet to clipboard
    {
        let ui_weak = ui.as_weak();
        ui.on_copy_mcp_config(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            match crate::mcp::mcp_config_json() {
                Ok(snippet) => {
                    if copy_text_to_clipboard(&snippet) {
                        append_log(&w, "Copied MCP config JSON to clipboard.");
                        show_toast(&w, "MCP config JSON copied to clipboard!", false);
                    } else {
                        append_log(&w, &format!("MCP config JSON:\n{snippet}"));
                        show_toast(
                            &w,
                            "Clipboard tool not found — printed JSON in Logs tab.",
                            true,
                        );
                    }
                }
                Err(e) => show_toast(
                    &w,
                    &tf("Failed to build MCP config: {}", &[&error(&e)]),
                    true,
                ),
            }
        });
    }
}

fn wire_settings_callbacks(ui: &AppWindow, rt: &Arc<Runtime>, shared: &Arc<SharedGuiState>) {
    // Save settings whenever changed
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_settings_changed(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let mut cfg = shared.config.lock().unwrap();
            cfg.renderer = Renderer::ALL
                .get(w.get_renderer_index().max(0) as usize)
                .copied()
                .unwrap_or(Renderer::Dxvk);
            cfg.dxvk_version = w.get_dxvk_version().to_string().trim().to_string();
            let g_idx = w.get_gpu_index();
            cfg.gpu_mode = if g_idx <= 0 {
                "auto".to_string()
            } else {
                shared
                    .gpus
                    .get((g_idx - 1) as usize)
                    .map(|g| g.pci_slot.clone())
                    .unwrap_or_else(|| "auto".to_string())
            };
            cfg.wine_source = WineSource::ALL
                .get(w.get_wine_source_index().max(0) as usize)
                .copied()
                .unwrap_or(WineSource::System);
            cfg.custom_wine_root = w.get_custom_wine_root().to_string().trim().to_string();
            cfg.virtual_desktop = w.get_virtual_desktop();
            cfg.virtual_desktop_res = w.get_virtual_desktop_res().to_string().trim().to_string();
            cfg.dpi_scale = w.get_dpi_scale().to_string().trim().parse::<u32>().ok();
            cfg.unlock_fps = w.get_unlock_fps();
            cfg.debug_logs = w.get_debug_logs();
            cfg.wine_wayland = w.get_wine_wayland();
            cfg.studio_dark_theme = w.get_studio_dark_theme();
            cfg.auto_check_updates = w.get_auto_check_updates();
            cfg.language = i18n::LANGUAGES
                .get(w.get_language_index().max(0) as usize)
                .unwrap_or(&"auto")
                .to_string();
            let _ = slint::select_bundled_translation(i18n::window_language(&cfg.language));

            if let Err(e) = cfg.save(&shared.paths) {
                show_toast(&w, &tf("Failed to save config: {}", &[&error(&e)]), true);
            }
            refresh_gpu_summary(&w, &cfg, &shared.gpus);
            refresh_wine_and_desktop_status(&w, &shared.paths, &cfg);
        });
    }

    // Register Desktop & OAuth
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_register_desktop(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            match self_executable_path().and_then(|exe| install_desktop_integration(&exe)) {
                Ok(path) => {
                    let cfg = shared.config.lock().unwrap().clone();
                    refresh_wine_and_desktop_status(&w, &shared.paths, &cfg);
                    let msg = tf(
                        "Desktop & OAuth handler registered at {}",
                        &[&path.display()],
                    );
                    append_log(&w, &msg);
                    show_toast(&w, &msg, false);
                }
                Err(e) => show_toast(
                    &w,
                    &tf("Desktop registration failed: {}", &[&error(&e)]),
                    true,
                ),
            }
        });
    }

    // Install WebView2
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_install_webview2(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            w.set_busy(true);
            w.set_progress_stage(t("WebView2").into());
            w.set_progress_detail(
                t("Installing bundled WebView2 runtime into Wine prefix...").into(),
            );
            w.set_progress_value(0.2);

            let cfg = shared.config.lock().unwrap().clone();
            let paths = shared.paths.clone();
            let ui_weak = ui_weak.clone();

            rt.spawn(async move {
                let cb = make_progress_cb(ui_weak.clone());
                let res = async {
                    let state = InstallState::load(&paths);
                    let guid = state.installed_guid.ok_or_else(|| {
                        anyhow::anyhow!("Install Roblox Studio first before installing WebView2.")
                    })?;
                    let client = build_http_client()?;
                    let (bins, _) = resolve_wine_bins(&client, &paths, &cfg, Some(cb)).await?;
                    install_bundled_webview2(&bins, &paths, &cfg, &guid).await
                }
                .await;

                match res {
                    Ok(()) => update_ui(&ui_weak, |w| {
                        w.set_busy(false);
                        w.set_progress_stage(t("Ready").into());
                        w.set_progress_detail(t("WebView2 installation completed.").into());
                        w.set_progress_value(1.0);
                        append_log(&w, "Installed WebView2 runtime into Studio Wine prefix.");
                        show_toast(&w, "WebView2 installed successfully!", false);
                    }),
                    Err(e) => finish_task_error(&ui_weak, "WebView2 failed", &error(&e)),
                }
            });
        });
    }

    // winecfg
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_open_winecfg(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let cfg = shared.config.lock().unwrap().clone();
            match resolve_local_wine_bins(&shared.paths, &cfg)
                .and_then(|bins| spawn_wine_utility(&bins, &shared.paths, &cfg, "winecfg"))
            {
                Ok(()) => append_log(&w, "Launched winecfg in Studio prefix."),
                Err(e) => show_toast(&w, &tf("winecfg failed: {}", &[&error(&e)]), true),
            }
        });
    }

    // regedit
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_open_regedit(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let cfg = shared.config.lock().unwrap().clone();
            match resolve_local_wine_bins(&shared.paths, &cfg)
                .and_then(|bins| spawn_wine_utility(&bins, &shared.paths, &cfg, "regedit"))
            {
                Ok(()) => append_log(&w, "Launched regedit in Studio prefix."),
                Err(e) => show_toast(&w, &tf("regedit failed: {}", &[&error(&e)]), true),
            }
        });
    }

    // Open data folder
    {
        let data_dir = shared.paths.data_dir.clone();
        ui.on_open_data_folder(move || {
            let _ = Command::new("xdg-open").arg(&data_dir).spawn();
        });
    }

    // Reset Auth & Publish Cache
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_reset_auth_cache(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let cfg = shared.config.lock().unwrap().clone();
            if let Ok(bins) = resolve_local_wine_bins(&shared.paths, &cfg) {
                let _ = kill_wineserver(&bins, &shared.paths, &cfg);
            }
            match reset_studio_auth_cache(&shared.paths) {
                Ok(n) => {
                    let msg = tf("Cleared {} stale auth/temp entries — reopen Studio and sign in again to publish.", &[&n]);
                    append_log(&w, &msg);
                    show_toast(&w, &msg, false);
                }
                Err(e) => show_toast(&w, &tf("Reset auth cache failed: {}", &[&error(&e)]), true),
            }
        });
    }

    // Kill wineserver
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_kill_wineserver(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let cfg = shared.config.lock().unwrap().clone();
            match resolve_local_wine_bins(&shared.paths, &cfg)
                .and_then(|bins| kill_wineserver(&bins, &shared.paths, &cfg))
            {
                Ok(()) => {
                    append_log(&w, "Terminated Studio Wine prefix processes.");
                    show_toast(&w, "Studio wineserver terminated.", false);
                }
                Err(e) => show_toast(&w, &tf("Kill wineserver failed: {}", &[&error(&e)]), true),
            }
        });
    }
}

fn wire_updater_callbacks(ui: &AppWindow, rt: &Arc<Runtime>, shared: &Arc<SharedGuiState>) {
    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_check_updates(move || {
            trigger_update_check(ui_weak.clone(), &rt, &shared, false);
        });
    }

    {
        let ui_weak = ui.as_weak();
        let rt = rt.clone();
        let shared = shared.clone();
        ui.on_install_update(move || {
            let info_opt = shared.pending_update.lock().unwrap().clone();
            let Some(info) = info_opt else {
                trigger_update_check(ui_weak.clone(), &rt, &shared, false);
                return;
            };
            if runs_from_package() {
                let _ = Command::new("xdg-open").arg(&info.release_url).spawn();
                if let Some(w) = ui_weak.upgrade() {
                    show_toast(
                        &w,
                        "Download the new package from the page that opened.",
                        false,
                    );
                }
                return;
            }

            if let Some(w) = ui_weak.upgrade() {
                w.set_busy(true);
                w.set_progress_stage(t("Updating App").into());
                w.set_progress_detail(tf("Downloading {}...", &[&info.tag_name]).into());
                w.set_progress_value(0.05);
            }

            let ui_weak = ui_weak.clone();
            rt.spawn(async move {
                let cb = make_progress_cb(ui_weak.clone());
                match updater::perform_self_update(&info, Some(cb)).await {
                    Ok(updated_path) => {
                        let tag = info.tag_name.clone();
                        let path_s = updated_path.display().to_string();
                        update_ui(&ui_weak, move |w| {
                            w.set_busy(false);
                            w.set_update_available(false);
                            w.set_update_status(tf("Updated to {} — restart app", &[&tag]).into());
                            w.set_progress_stage(t("Updated").into());
                            w.set_progress_detail(
                                tf(
                                    "Installed {} to {}. Restart Linblox Studio.",
                                    &[&tag, &path_s],
                                )
                                .into(),
                            );
                            w.set_progress_value(1.0);
                            append_log(
                                &w,
                                &format!("Self-updated {path_s} to {tag}. Restart to apply."),
                            );
                            show_toast(
                                &w,
                                &tf("Updated to {}! Restart Linblox Studio to apply.", &[&tag]),
                                false,
                            );
                        });
                    }
                    Err(e) => finish_task_error(&ui_weak, "App update failed", &error(&e)),
                }
            });
        });
    }
}

fn wire_fflags_and_log_callbacks(ui: &AppWindow, shared: &Arc<SharedGuiState>) {
    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_save_fflags(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let raw = w.get_fflags_json().to_string();
            match serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&raw) {
                Ok(map) => {
                    let mut cfg = shared.config.lock().unwrap();
                    cfg.fflags = map;
                    if let Err(e) = cfg.save(&shared.paths) {
                        show_toast(&w, &tf("Failed to save config: {}", &[&error(&e)]), true);
                        return;
                    }
                    let state = InstallState::load(&shared.paths);
                    if let Some(guid) = state.installed_guid {
                        let vdir = shared.paths.version_dir(&guid);
                        if vdir.exists() {
                            if let Err(e) = write_fflags(&vdir, Some(&shared.paths.appdata_dir), &cfg) {
                                show_toast(&w, &tf("Saved config, but failed to write ClientAppSettings.json: {}", &[&error(&e)]), true);
                                return;
                            }
                        }
                    }
                    append_log(&w, "Saved custom FFlags and updated ClientAppSettings.json.");
                    show_toast(&w, "FFlags saved!", false);
                }
                Err(e) => {
                    show_toast(&w, &tf("Invalid JSON in FFlags: {}", &[&e]), true);
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let log_file = shared.paths.logs_dir.join("studio-latest.log");
        ui.on_load_studio_log(move || {
            let Some(w) = ui_weak.upgrade() else { return };
            match read_log_tail(&log_file, 24_000) {
                Ok(tail) => {
                    w.set_logs_text(redact(&tail).into());
                    show_toast(&w, "Loaded studio-latest.log.", false);
                }
                Err(e) => show_toast(&w, &tf("Could not read studio-latest.log: {}", &[&e]), true),
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_save_diagnostics(move || {
            let ui_weak = ui_weak.clone();
            let paths = shared.paths.clone();
            let config = shared.config.lock().unwrap().clone();
            // Asking Wine for its version can take a few seconds.
            std::thread::spawn(move || {
                let folder = diagnostics::default_folder(&paths);
                let saved = diagnostics::save(&paths, &config, &folder);
                if saved.is_ok() {
                    let _ = Command::new("xdg-open").arg(&folder).spawn();
                }
                update_ui(&ui_weak, move |w| match saved {
                    Ok(file) => {
                        let msg = tf("Saved {}. Attach it to your report.", &[&file.display()]);
                        append_log(&w, &msg);
                        show_toast(&w, &msg, false);
                    }
                    Err(e) => {
                        show_toast(&w, &tf("Could not save the file: {}", &[&error(&e)]), true)
                    }
                });
            });
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_clear_logs(move || {
            if let Some(w) = ui_weak.upgrade() {
                w.set_logs_text("".into());
            }
        });
    }
}

fn run_studio_task(
    ui_weak: Weak<AppWindow>,
    rt: &Arc<Runtime>,
    shared: &Arc<SharedGuiState>,
    launch: bool,
    args: Vec<String>,
) {
    update_ui(&ui_weak, move |w| {
        w.set_busy(true);
        w.set_progress_stage(
            if launch {
                t("Launching Studio")
            } else {
                t("Installing Studio")
            }
            .into(),
        );
        w.set_progress_detail(t("Preparing Wine prefix, DXVK, and Roblox Studio...").into());
        w.set_progress_value(0.05);
    });

    let cfg = shared.config.lock().unwrap().clone();
    let paths = shared.paths.clone();

    rt.spawn(async move {
        let cb = make_progress_cb(ui_weak.clone());
        let res = if launch {
            // Without this, logging in with the browser can't return to Studio.
            if let Err(e) = ensure_desktop_integration() {
                tracing::warn!("Could not register the app menu icon: {e:#}");
            }
            bootstrap_and_launch(&paths, &cfg, &args, Some(cb))
                .await
                .map(|child| tf("Roblox Studio launched (PID {}).", &[&child.id()]))
        } else {
            bootstrap_studio(&paths, &cfg, false, Some(cb))
                .await
                .map(|out| {
                    tf(
                        "Roblox Studio {} ({}) installed and ready.",
                        &[&out.version, &out.guid],
                    )
                })
        };

        match res {
            Ok(msg) => {
                let paths_ui = paths.clone();
                update_ui(&ui_weak, move |w| {
                    w.set_busy(false);
                    w.set_progress_stage(t("Ready").into());
                    w.set_progress_detail(msg.clone().into());
                    w.set_progress_value(1.0);
                    refresh_install_status(&w, &paths_ui);
                    append_log(&w, &msg);
                    show_toast(&w, &msg, false);
                });
            }
            Err(e) => finish_task_error(
                &ui_weak,
                if launch {
                    mark("Launch failed")
                } else {
                    mark("Install failed")
                },
                &error(&e),
            ),
        }
    });
}

/// Opens a place or project like the app icon does, in a process that lives as long as Studio and keeps
/// syncing after this window is closed.
fn open_like_the_icon(ui_weak: &Weak<AppWindow>, item: &str) {
    let started = self_executable_path().and_then(|exe| {
        Command::new(exe)
            .args(["launch", "--", item.trim()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .map_err(Into::into)
    });
    let (message, failed) = match started {
        Ok(_) => (t("Opening. Studio will appear in a moment."), false),
        Err(e) => (tf("Could not open it: {}", &[&error(&e)]), true),
    };
    update_ui(ui_weak, move |w| {
        append_log(&w, &message);
        show_toast(&w, &message, failed);
    });
}

fn open_rojo_project(ui_weak: &Weak<AppWindow>, link: &str) {
    if Source::parse(link).is_some() {
        return open_like_the_icon(ui_weak, link);
    }
    update_ui(ui_weak, |w| {
        show_toast(
            &w,
            "This is not a GitHub repository or a folder with a Rojo project.",
            true,
        );
    });
}

fn trigger_cdn_check(ui_weak: Weak<AppWindow>, rt: &Arc<Runtime>) {
    update_ui(&ui_weak, |w| {
        w.set_live_cdn_version(t("Checking CDN...").into());
    });

    rt.spawn(async move {
        let res = async {
            let client = build_http_client()?;
            fetch_latest_version(&client).await
        }
        .await;

        match res {
            Ok(live) => {
                let ver = live.version;
                let guid = live.client_version_upload;
                update_ui(&ui_weak, move |w| {
                    w.set_live_cdn_version(ver.into());
                    w.set_live_cdn_guid(guid.into());
                });
            }
            Err(e) => {
                let err = tf("CDN error: {}", &[&e]);
                update_ui(&ui_weak, move |w| {
                    w.set_live_cdn_version(t("Offline / Error").into());
                    w.set_live_cdn_guid(err.into());
                });
            }
        }
    });
}

fn trigger_update_check(
    ui_weak: Weak<AppWindow>,
    rt: &Arc<Runtime>,
    shared: &Arc<SharedGuiState>,
    silent: bool,
) {
    let shared = shared.clone();
    update_ui(&ui_weak, |w| {
        w.set_update_status(t("Checking GitHub Releases...").into());
    });

    rt.spawn(async move {
        match updater::check_for_updates().await {
            Ok(info) => {
                let available = info.update_available;
                let tag = info.tag_name.clone();
                let current = info.current_version.clone();
                if available {
                    *shared.pending_update.lock().unwrap() = Some(info);
                }
                update_ui(&ui_weak, move |w| {
                    w.set_update_available(available);
                    w.set_update_latest_tag(tag.clone().into());
                    if available {
                        w.set_update_status(tf("New version available: {}", &[&tag]).into());
                        append_log(
                            &w,
                            &format!("Linblox Studio update available: v{current} -> {tag}"),
                        );
                        if !silent {
                            show_toast(&w, &tf("Update {} is available!", &[&tag]), false);
                        }
                    } else {
                        w.set_update_status(tf("Up to date (v{})", &[&current]).into());
                        if !silent {
                            show_toast(
                                &w,
                                &tf("Linblox Studio v{} is up to date.", &[&current]),
                                false,
                            );
                        }
                    }
                });
            }
            Err(e) => {
                let msg = tf("Update check failed: {}", &[&e]);
                update_ui(&ui_weak, move |w| {
                    w.set_update_status(t("Check failed").into());
                    append_log(&w, &msg);
                    if !silent {
                        show_toast(&w, &msg, true);
                    }
                });
            }
        }
    });
}

fn save_ai_settings_from_ui(ui: &AppWindow, shared: &Arc<SharedGuiState>) {
    let mut cfg = shared.config.lock().unwrap();
    cfg.ai.provider = AiProvider::ALL
        .get(ui.get_ai_provider_index().max(0) as usize)
        .copied()
        .unwrap_or(AiProvider::Template);
    cfg.ai.model = ui.get_ai_model().to_string().trim().to_string();
    cfg.ai.api_key = ui.get_ai_api_key().to_string().trim().to_string();
    cfg.ai.base_url = ui.get_ai_base_url().to_string().trim().to_string();
    *shared.bridge.ai_settings.write().unwrap() = cfg.ai.clone();
    let _ = cfg.save(&shared.paths);
}

fn refresh_install_status(ui: &AppWindow, paths: &AppPaths) {
    let state = InstallState::load(paths);
    if let Some(guid) = state.installed_guid {
        let exe_ok = paths.studio_exe(&guid).exists();
        ui.set_studio_installed(exe_ok);
        if exe_ok {
            ui.set_installed_version(
                state
                    .installed_version
                    .unwrap_or_else(|| t("Installed"))
                    .into(),
            );
            ui.set_installed_guid(guid.into());
            return;
        }
    }
    ui.set_studio_installed(false);
    ui.set_installed_version(t("Not installed").into());
    ui.set_installed_guid(t("Click Launch or Install to deploy").into());
}

fn refresh_gpu_summary(ui: &AppWindow, cfg: &AppConfig, gpus: &[GpuCard]) {
    if let Some(card) = select_gpu(gpus, &cfg.gpu_mode) {
        ui.set_gpu_summary(card.display_label().into());
        ui.set_gpu_sub(tf("Renderer: {}", &[&t(cfg.renderer.label())]).into());
    } else {
        ui.set_gpu_summary(t("Default System GPU").into());
        ui.set_gpu_sub(tf("Renderer: {}", &[&t(cfg.renderer.label())]).into());
    }
}

fn refresh_wine_and_desktop_status(ui: &AppWindow, paths: &AppPaths, cfg: &AppConfig) {
    match resolve_local_wine_bins(paths, cfg) {
        Ok(b) => ui.set_wine_summary(b.version_string().into()),
        Err(_) => ui.set_wine_summary(t("Wine not configured").into()),
    }
    let reg = is_desktop_registered();
    ui.set_desktop_registered(reg);
    ui.set_desktop_status(
        if reg {
            t("Registered")
        } else {
            t("Not registered")
        }
        .into(),
    );
}

fn refresh_local_projects(ui: &AppWindow, projects_dir: &Path) {
    let mut items = Vec::new();
    if let Ok(entries) = fs::read_dir(projects_dir) {
        let mut dirs_list: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.join("linblox.project.json").is_file())
            .collect();
        dirs_list.sort();

        for dir in dirs_list {
            let rbxlx = fs::read_dir(&dir).ok().and_then(|mut it| {
                it.find_map(|e| {
                    let p = e.ok()?.path();
                    let ext = p.extension()?.to_str()?;
                    if ext.eq_ignore_ascii_case("rbxlx") || ext.eq_ignore_ascii_case("rbxl") {
                        Some(p)
                    } else {
                        None
                    }
                })
            });
            if let Some(rbxlx_path) = rbxlx {
                let name = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("project")
                    .to_string();
                items.push(ProjectItem {
                    name: name.into(),
                    path: dir.to_string_lossy().to_string().into(),
                    rbxlx_path: rbxlx_path.to_string_lossy().to_string().into(),
                });
            }
        }
    }
    ui.set_local_projects(ModelRc::from(Rc::new(VecModel::from(items))));
}

fn make_progress_cb(ui_weak: Weak<AppWindow>) -> ProgressCallback {
    Arc::new(move |ev: ProgressEvent| {
        update_ui(&ui_weak, move |w| {
            w.set_progress_stage(t(&ev.stage).into());
            w.set_progress_detail(ev.detail.into());
            w.set_progress_value(ev.fraction as f32);
        });
    })
}

fn finish_task_error(ui_weak: &Weak<AppWindow>, title: &str, err: &str) {
    let msg = format!("{}: {err}", t(title));
    update_ui(ui_weak, move |w| {
        w.set_busy(false);
        w.set_progress_stage(t("Error").into());
        w.set_progress_detail(msg.clone().into());
        append_log(&w, &msg);
        show_toast(&w, &msg, true);
    });
}

fn show_toast(ui: &AppWindow, msg: &str, is_error: bool) {
    ui.set_toast_message(t(msg).into());
    ui.set_toast_is_error(is_error);
    ui.set_toast_visible(true);
}

fn append_log(ui: &AppWindow, line: &str) {
    let mut cur = ui.get_logs_text().to_string();
    if !cur.is_empty() {
        cur.push('\n');
    }
    cur.push_str(line);
    ui.set_logs_text(cur.into());
}

fn update_ui<F>(ui_weak: &Weak<AppWindow>, f: F)
where
    F: FnOnce(AppWindow) + Send + 'static,
{
    let weak = ui_weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(w) = weak.upgrade() {
            f(w);
        }
    });
}

fn copy_text_to_clipboard(text: &str) -> bool {
    use std::io::Write;
    use std::process::Stdio;
    for (cmd, args) in [
        ("wl-copy", &[][..]),
        ("xclip", &["-selection", "clipboard"][..]),
        ("xsel", &["--clipboard", "--input"][..]),
    ] {
        if let Ok(mut child) = Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                if stdin.write_all(text.as_bytes()).is_ok() {
                    drop(stdin);
                    if child.wait().map(|s| s.success()).unwrap_or(false) {
                        return true;
                    }
                }
            }
        }
    }
    false
}
