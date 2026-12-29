# Privacy

Linblox Studio has no accounts, no analytics and no servers of its own. Your settings, projects and logs stay on your computer.

Like any program that goes online, it shows your IP address to the services it contacts:

| Service | When | What it receives |
| --- | --- | --- |
| Roblox (`clientsettingscdn.roblox.com`, `setup.rbxcdn.com` and its mirrors) | Every start, and while Studio is installed or updated | Requests for the current version and its files |
| GitHub | Every start, to look for a new Linblox Studio (you can turn this off in the settings), and when Wine, DXVK or an update is downloaded | Requests for lists of releases and their files |
| Google Gemini, OpenAI or another address you enter | Only if you choose that AI provider and ask it to create a game | Your prompt and your API key for that service |

These requests name the app, never you.

**AI assistants.** If you connect one, such as Claude Code or Cursor, it can read and change the game that is open in Studio. What it reads goes to the company behind that assistant, under its own privacy policy. The connection between Studio and the assistant stays on your computer and needs a secret that only your user can read.

**Diagnostics.** The file from **Save Diagnostics File** is only saved on your computer, and nobody receives it unless you send it. It leaves out login data, API keys, account and game numbers, your user name and what your game printed. File and folder names can still appear, so look at it before you share it.

Roblox Studio itself is a separate program. It sends its own data to Roblox under the [Roblox privacy policy](https://www.roblox.com/info/privacy), and Linblox Studio doesn't change that.
