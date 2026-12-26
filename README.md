# Linblox Studio (`linblox-studio`)

Native Linux compatibility bootstrapper, Wine/DXVK manager, portable **AppImage**, and **AI Game Studio** for creating Roblox experiences directly on Linux.

## Key Capabilities

1. **Automated Roblox Studio CDN Deployment (`src/cdn.rs`)**
   - Fetches live `WindowsStudio64` deployments from `clientsettingscdn.roblox.com`.
   - Dynamically extracts Roblox's embedded JSON package directory map from `RobloxStudioInstaller.exe` (with a verified 34-package fallback map) so Linux's case-sensitive filesystem receives exact directory structures (`ExtraContent/LuaPackages`, `PlatformContent/pc/...`).
   - Downloads archives across 6 concurrent streams with mirror fallback, MD5 checksum verification, cross-update caching, and Windows `\` zip entry normalization.
2. **DXVK Vulkan Translation & Hybrid GPU Offload (`src/dxvk.rs`, `src/gpu.rs`)**
   - Automatically installs 64-bit DXVK (`v3.2`) into Studio's executable folder.
   - Detects multi-GPU laptops via `/sys/class/drm` + `lspci` (e.g., Intel UHD + NVIDIA RTX) and configures PRIME render offload (`__NV_PRIME_RENDER_OFFLOAD=1`, `__GLX_VENDOR_LIBRARY_NAME=nvidia`, `DRI_PRIME`) automatically.
3. **64-bit Wine Prefix & Browser OAuth Login (`src/wine.rs`, `src/desktop.rs`)**
   - Supports **System Wine**, auto-downloaded **Kombucha** (Studio-patched Wine), or custom Wine/Proton roots.
   - AppImage-aware (`$APPIMAGE`) `.desktop` + `xdg-mime` registration for `roblox-studio://`, `roblox-studio-auth://`, `.rbxl`, `.rbxlx`, `.rbxm`, and `.rbxmx`, routing browser OAuth login callbacks directly into your running Studio session.
4. **AI Game Creation Suite & Live Studio Companion Plugin (`src/ai.rs`, `src/rbxlx.rs`, `src/plugin.rs`, `src/bridge.rs`)**
   - **Multi-Provider AI**: Local **Ollama** (`llama3:latest` — zero API key), **Google Gemini API**, **OpenAI-Compatible APIs** (OpenAI, OpenRouter, Groq, LM Studio), and **Instant Procedural Game Architect** (offline playable Obby, Tycoon, Survival Arena, and Speed Simulator builders).
   - **Direct `.rbxlx` Place & Linux Luau Project Compiler**: Generates complete Roblox XML v4 `.rbxlx` places alongside editable Linux Luau source trees (`linblox.project.json`, `src/server/*.server.luau`, `src/client/*.client.luau`, `src/shared/*.luau`, and `AGENTS.md` for AI coding agents like Antigravity, Claude Code, or Cursor).
   - **In-Studio Companion Plugin (`LinbloxAI.rbxmx`) & Local HTTP Bridge (`127.0.0.1:44871`)**: Auto-installed into `%LOCALAPPDATA%\Roblox\Plugins\`. Adds a **Linblox AI** DockWidget directly inside Roblox Studio to prompt new 3D scenes/scripts with `ChangeHistoryService` Undo (`Ctrl+Z`), one-click spawn procedural 3D prefabs, continuously hot-reload saved `src/**/*.luau` files via Linux kernel `inotify` (`src/watcher.rs`), or export Studio scripts back to Linux.
5. **3D Procedural Prefab Library (`src/prefabs.rs`)**
   - **Drivable `HingeConstraint` Buggy (`vehicle`)**: Articulated 4-wheel cylindrical physics vehicle rigged with `HingeConstraint` motors, `WeldConstraint` chassis assembly, and `VehicleSeat` differential steering.
   - **Animated `TweenService` Bulkhead Door (`door`)**: Interactive sci-fi frame + sliding glass door driven by `ProximityPrompt` and `TweenService` (with optional Keycard lock integration).
   - **Custom Hotbar & Backpack Grid Inventory (`inventory`)**: Bobbing 3D world item pickups, authoritative server inventory (`InventorySync` / `InventoryUseItem` remotes), and a custom 5-slot Hotbar + `[Tab]`/`[I]` Grid Backpack UI.

![Linblox Studio launcher](docs/screenshot.png)

## Requirements

- x86_64 Linux with a Vulkan-capable GPU and driver.
- Wine (system package), or the patched Kombucha build that Linblox Studio downloads (default for new installs).
- `wl-clipboard` or `xclip` for the copy buttons.

## Known Limitations

- The Kombucha build is 64-bit only, so the bundled WebView2 installer (32-bit) does not run on it. Embedded web views such as the in-Studio login dialog fail to load. Switch the Wine runner to system Wine if you need them.
- Only tested on CachyOS with Hyprland and an NVIDIA GPU.

## Quick Start

### One-Line Linux Installer (Recommended)
Installs the native `x86_64` binary to `~/.local/bin/linblox-studio`, verifies `SHA256SUMS`, and registers the desktop launcher, icon, `.rbxl`/`.rbxlx` MIME types, and `roblox-studio-auth://` OAuth handler automatically:
```bash
curl -fsSL https://raw.githubusercontent.com/LinCastr/linblox-studio/main/scripts/install.sh | bash
```
To update later, click **Update Now** inside the Slint UI or run:
```bash
linblox-studio update
```
To uninstall cleanly (preserving projects and Wine prefix):
```bash
curl -fsSL https://raw.githubusercontent.com/LinCastr/linblox-studio/main/scripts/install.sh | bash -s -- --uninstall
```

### Run the Portable AppImage
```bash
./scripts/build-appimage.sh
./dist/Linblox-Studio-x86_64.AppImage
```

### Build & Run from Source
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

## XDG Paths
- **Config**: `~/.config/linblox-studio/config.toml`
- **AI Projects**: `~/Documents/LinbloxProjects/` (localized XDG Documents folder)
- **Studio Versions**: `~/.local/share/linblox-studio/versions/`
- **Wine Prefix**: `~/.local/share/linblox-studio/prefixes/studio/`
- **Auto-installed Studio Plugin**: `~/.local/share/linblox-studio/appdata/Roblox/Plugins/LinbloxAI.rbxmx`
- **Cache & Logs**: `~/.cache/linblox-studio/`

## License

[MIT](LICENSE)
