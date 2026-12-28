# Advanced guide

How Linblox Studio works inside, and everything you can do from the terminal. To install and use it, start with the [README](../README.md).

## Key Capabilities

1. **Automated Roblox Studio CDN Deployment (`src/cdn.rs`)**
   - Fetches live `WindowsStudio64` deployments from `clientsettingscdn.roblox.com`.
   - Dynamically extracts Roblox's embedded JSON package directory map from `RobloxStudioInstaller.exe` (with a verified 34-package fallback map) so Linux's case-sensitive filesystem receives exact directory structures (`ExtraContent/LuaPackages`, `PlatformContent/pc/...`).
   - Downloads archives across 6 concurrent streams with mirror fallback, MD5 checksum verification, cross-update caching, and Windows `\` zip entry normalization.
2. **DXVK Vulkan Translation & Hybrid GPU Offload (`src/dxvk.rs`, `src/gpu.rs`)**
   - Automatically installs 64-bit DXVK (`v3.2`) into Studio's executable folder.
   - Detects multi-GPU laptops via `/sys/class/drm` + `lspci` (e.g., Intel UHD + NVIDIA RTX) and configures PRIME render offload (`__NV_PRIME_RENDER_OFFLOAD=1`, `__GLX_VENDOR_LIBRARY_NAME=nvidia`, `DRI_PRIME`) automatically.
3. **64-bit Wine Prefix & Browser OAuth Login (`src/wine.rs`, `src/desktop.rs`)**
   - Uses **Kombucha** (Studio-patched Wine), downloaded automatically. **System Wine** and custom Wine/Proton roots are optional; system Wine 11.23 makes the device toolbar flicker over the 3D view.
   - AppImage-aware (`$APPIMAGE`) `.desktop` + `xdg-mime` registration for `roblox-studio://`, `roblox-studio-auth://`, `.rbxl`, `.rbxlx`, `.rbxm`, and `.rbxmx`, routing browser OAuth login callbacks directly into your running Studio session.
4. **AI Game Creation Suite & Live Studio Companion Plugin (`src/ai.rs`, `src/rbxlx.rs`, `src/plugin.rs`, `src/bridge.rs`)**
   - **Multi-Provider AI**: Local **Ollama** (`llama3:latest` — zero API key), **Google Gemini API**, **OpenAI-Compatible APIs** (OpenAI, OpenRouter, Groq, LM Studio), and **Instant Procedural Game Architect** (offline playable Obby, Tycoon, Survival Arena, and Speed Simulator builders).
   - **Direct `.rbxlx` Place & Linux Luau Project Compiler**: Generates complete Roblox XML v4 `.rbxlx` places alongside editable Linux Luau source trees (`linblox.project.json`, `src/server/*.server.luau`, `src/client/*.client.luau`, `src/shared/*.luau`, and `AGENTS.md` for AI coding agents like Antigravity, Claude Code, or Cursor).
   - **In-Studio Companion Plugin (`LinbloxAI.rbxmx`) & Local HTTP Bridge (`127.0.0.1:44871`)**: Auto-installed into `%LOCALAPPDATA%\Roblox\Plugins\`. Adds a **Linblox AI** DockWidget directly inside Roblox Studio to prompt new 3D scenes/scripts with `ChangeHistoryService` Undo (`Ctrl+Z`), one-click spawn procedural 3D prefabs, continuously hot-reload saved `src/**/*.luau` files via Linux kernel `inotify` (`src/watcher.rs`), or export Studio scripts back to Linux.
5. **3D Procedural Prefab Library (`src/prefabs.rs`)**
   - **Drivable `HingeConstraint` Buggy (`vehicle`)**: Articulated 4-wheel cylindrical physics vehicle rigged with `HingeConstraint` motors, `WeldConstraint` chassis assembly, and `VehicleSeat` differential steering.
   - **Animated `TweenService` Bulkhead Door (`door`)**: Interactive sci-fi frame + sliding glass door driven by `ProximityPrompt` and `TweenService` (with optional Keycard lock integration).
   - **Custom Hotbar & Backpack Grid Inventory (`inventory`)**: Bobbing 3D world item pickups, authoritative server inventory (`InventorySync` / `InventoryUseItem` remotes), and a custom 5-slot Hotbar + `[Tab]`/`[I]` Grid Backpack UI.

## Local bridge security

The AI features talk to Roblox Studio through a bridge on `127.0.0.1:44871`. Every request must carry a secret created on first use and stored in `~/.local/share/linblox-studio/bridge-token`, readable only by your user. The Studio plugin and the MCP server get it automatically, so websites you visit can't send commands to Studio.

If the plugin says the bridge is unreachable after an update, close Roblox Studio and open it again from Linblox Studio.

## Build and run from source
```bash
cargo build --release

# Open the Slint Studio & AI Game Creator GUI
./target/release/linblox-studio

# Generate a playable Roblox game with AI and immediately open it inside Roblox Studio!
./target/release/linblox-studio ai new "Neon cyber obby with spinning lasers, checkpoints, and coins" --launch

# Rebuild a .rbxlx place after editing src/**/*.luau on Linux
./target/release/linblox-studio ai build ~/Documents/LinbloxProjects/neon-cyber-obby

# Watch src/**/*.luau via Linux inotify and auto-push saves into Roblox Studio
./target/release/linblox-studio ai watch ~/Documents/LinbloxProjects/neon-cyber-obby

# Generate or inject 3D procedural prefabs (vehicle | door | inventory | showcase)
./target/release/linblox-studio ai prefab showcase

# Run the native MCP server over stdio for AI coding agents (Claude Code, Cursor, Antigravity)
./target/release/linblox-studio mcp

# Print ready-to-paste MCP client JSON config
./target/release/linblox-studio mcp-config

# Register desktop launcher & browser OAuth login handler
./target/release/linblox-studio desktop-install
```

## Camera on Wayland

Studio turns the camera by holding the mouse in place while you drag with the right button. XWayland only allows that while the cursor is hidden, so Linblox Studio hides it during the drag and shows it again when you release the button. To turn this off, add `xwayland_camera_fix = false` at the top of `~/.config/linblox-studio/config.toml`.

## Hyprland

Studio is placed in the tiling layout when it opens, because Hyprland would float it over your other windows. You can float it again at any time. To turn this off, add `hyprland_tile_studio = false` at the top of `~/.config/linblox-studio/config.toml`.

After you log in with the browser, the authorization tab is closed for you if it is still the tab in front. To keep it open, add `hyprland_close_login_tab = false` to the same file. On other desktops you need to close it yourself, because they don't let apps control browser tabs.

## XDG Paths
- **Config**: `~/.config/linblox-studio/config.toml`
- **AI Projects**: `~/Documents/LinbloxProjects/` (localized XDG Documents folder)
- **Studio Versions**: `~/.local/share/linblox-studio/versions/`
- **Wine Prefix**: `~/.local/share/linblox-studio/prefixes/studio/`
- **Auto-installed Studio Plugin**: `~/.local/share/linblox-studio/appdata/Roblox/Plugins/LinbloxAI.rbxmx`
- **Bridge secret**: `~/.local/share/linblox-studio/bridge-token`
- **Cache & Logs**: `~/.cache/linblox-studio/`
