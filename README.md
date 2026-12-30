# Linblox Studio

**Make Roblox games on Linux.** Linblox Studio installs Roblox Studio, keeps it up to date and runs it through Wine. It can also connect Studio to AI assistants and to code files on your disk.

> **Unofficial project.** Linblox Studio is not affiliated with, endorsed by, or sponsored by Roblox Corporation. "Roblox" and "Roblox Studio" are trademarks of Roblox Corporation. Roblox does not officially support Linux. This tool downloads the current LIVE Studio build directly from Roblox's servers and does not redistribute it.

![Linblox Studio launcher](docs/screenshot.png)

## Install

You need a 64-bit (x86_64) Linux system, a graphics card with Vulkan drivers and about 6 GB of free space. A version of Wine made for Roblox Studio is downloaded for you.

### Option 1: one command

```bash
curl -fsSL https://raw.githubusercontent.com/LinCastr/linblox-studio/main/scripts/install.sh | bash
```

This checks the download, installs the app for your user only and adds **Linblox Studio** to your app menu.

### Option 2: AppImage

1. Download [Linblox-Studio-x86_64.AppImage](https://github.com/LinCastr/linblox-studio/releases/latest/download/Linblox-Studio-x86_64.AppImage).
2. Move it to a folder where it can stay and allow it to run: `chmod +x Linblox-Studio-x86_64.AppImage`
3. Open it and press **Launch Roblox Studio**. This also adds it to your app menu and lets the browser login return to Studio.

### Option 3: a package for your system

| System | File | Install it with |
| --- | --- | --- |
| Arch, CachyOS, EndeavourOS, Manjaro | [linblox-studio-x86_64.pkg.tar.zst](https://github.com/LinCastr/linblox-studio/releases/latest/download/linblox-studio-x86_64.pkg.tar.zst) | `sudo pacman -U linblox-studio-x86_64.pkg.tar.zst` |
| Fedora | [linblox-studio-x86_64.rpm](https://github.com/LinCastr/linblox-studio/releases/latest/download/linblox-studio-x86_64.rpm) | `sudo dnf install ./linblox-studio-x86_64.rpm` |

Remove it with `sudo pacman -R linblox-studio` or `sudo dnf remove linblox-studio`. To update, install the new file the same way.

## Use

1. Open **Linblox Studio** from your app menu. The first time, a small window shows the progress while Roblox Studio is downloaded and Wine is set up. This can take several minutes.
2. In Roblox Studio, choose to log in **with your browser**.
3. Create or open a game as usual.

Clicking the icon always opens Roblox Studio directly. For graphics, Wine and AI settings, right-click the icon and choose **Open Linblox Studio Settings & AI Creator**.

Linblox Studio speaks English and Brazilian Portuguese. It follows your system, and you can change it in **Settings & Wine**. Roblox Studio keeps its own language.

### Open a project from GitHub

If your game's code is in a repository that uses [Rojo](https://rojo.space), open the settings, paste the link in **Open a Project from GitHub** and press **Open Project**. You can also run `linblox-studio launch https://github.com/user/game`, or use a folder instead of a link.

Linblox Studio downloads the project to `LinbloxProjects` in your documents folder, builds the place, installs Rojo and its plugin, and opens Studio. Press **Connect** in the Rojo message inside Studio (and **Accept**, if it shows a list of changes), and every script you save on your computer goes to the game. For private repositories, sign in once with GitHub's own tool: `gh auth login`.

The place is built only the first time. After that the file is yours, so what you build in Studio and save stays there.

To write code outside Studio, press **Edit Scripts** next to the project. VS Code, Cursor or VSCodium opens with Roblox code completion set up, through the [Luau extension](https://github.com/JohnnyMorganz/luau-lsp) it offers to install. **Edit Last Error**, in **Live Workspace**, opens the file and line of the last error Studio reported.

### Create a project and share it

In **Projects**, in the settings:

- **New Project** creates an empty game, a coin collecting game or an obby, with its scripts in files, and opens it in Studio. Only the scripts are synced, so the map is yours to change in Studio.
- **Send to GitHub** shows which files changed and sends them with a short message. Changes your friends sent are joined with yours. If two people changed the same lines, nothing is sent or lost, and you see which files they are. A project that is only on your computer can get a private repository, which needs GitHub's tool `gh`.
- **Update Notes** writes a draft from what you sent since the last tag, or in the last week.

### Go back in time and check your game

**History & Checks**, in the settings, has these tools:

- **Test the Game:** plays the game open in Studio for 15 seconds, stops it and lists the errors of the server and the player, with the file and line for synced projects.

- **Copies of Your Games:** a copy each time Studio saves a file or its own recovery file, every few minutes while you edit. **Open Copy** creates a new file, so your current game stays as it is. **Compare** shows the scripts, objects and properties that changed between two copies, and can bring back an old script. The newest 30 copies of each game are kept, up to 1 GB.
- **What the AI Changed:** before and after of every script an assistant edited, with **Undo**.
- **Check Before Publishing:** finds scripts with errors, parts that will fall, code loaded from outside your game and screens that don't fit on phones. From a terminal: `linblox-studio check game.rbxl`.

All of it stays on your computer.

### Connect an AI assistant (optional)

Open the settings, go to **AI Studio** and press **Auto-Configure AI Agents**. This lets Claude Code, Cursor and other MCP assistants read and edit the game you have open in Studio. You can review and undo what they change to scripts in **History & Checks**. If the game comes from project files, the scripts they change are saved there too. To let them take pictures of a Studio window that is hidden, install `xdotool` and ImageMagick.

## If something goes wrong

| Problem | Try this |
| --- | --- |
| The login window inside Studio is blank | Log in with your browser. The embedded window doesn't work on every Wine version. |
| The browser login doesn't return to Studio | **Settings & Wine → Register Desktop & OAuth** |
| "Could not publish" | **Settings & Wine → Reset Auth & Publish Cache**, then log in again |
| Trouble that a newer Wine may fix, or that started after updating it | Close Studio, then **Settings & Wine → Update Wine** or **Use the Other Version** |
| Studio is stuck or won't reopen | **Settings & Wine → Kill Wineserver**. Save your work first: this closes Studio. |
| Flickering or a black window | **Settings & Wine**: choose **Patched Studio Wine**. If it continues, try another renderer or graphics card |

Still broken? Open **FFlags & Logs** in the settings and press **Save Diagnostics File** (or run `linblox-studio diagnostics`). Then [report the problem](https://github.com/LinCastr/linblox-studio/issues/new/choose) and attach the file. It has your system details, settings and recent logs, without login data, API keys, your user name or what your game printed. File and folder names can still appear, so take a look before you post it.

## Known limitations

- Only tested on CachyOS with Hyprland and an NVIDIA graphics card. Reports from other systems are welcome.
- The WebView2 runtime doesn't install on Wine 11.23 or on the Kombucha build, so web pages inside Studio may not load.
- A Roblox update can break Studio on Linux until Linblox Studio or Wine is fixed.
- If Studio shows a notice when an older place opens, close it first: it blocks Play, including the AI's Play command.
- It runs Roblox Studio only, not the Roblox player.

## Update or uninstall

You get a notification when a new version is out. Press **Update Now** in the settings window, or run `linblox-studio update`.

If you installed a package, see [Option 3](#option-3-a-package-for-your-system). Otherwise, to uninstall and keep your projects, settings and Wine data:

```bash
curl -fsSL https://raw.githubusercontent.com/LinCastr/linblox-studio/main/scripts/install.sh | bash -s -- --uninstall
```

## More

- [Advanced guide](docs/advanced.md): how it works, terminal commands, building from source and file locations
- [Privacy](PRIVACY.md): what the app contacts and what stays on your computer
- [Reporting a security problem](SECURITY.md)
- [Releases](https://github.com/LinCastr/linblox-studio/releases)

## License

[MIT](LICENSE)
