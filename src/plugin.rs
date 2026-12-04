use crate::paths::AppPaths;
use crate::rbxlx::escape_xml;
use anyhow::Result;
use std::fs;
use std::path::PathBuf;

/// Installs `LinbloxAI.rbxmx` into `%LOCALAPPDATA%\Roblox\Plugins\` inside the Studio Wine prefix
/// so Roblox Studio automatically loads the **Linblox AI** toolbar & DockWidget panel!
pub fn install_studio_ai_plugin(paths: &AppPaths, bridge_port: u16) -> Result<PathBuf> {
    fs::create_dir_all(&paths.studio_plugins_dir)?;
    let plugin_path = paths.studio_plugins_dir.join("LinbloxAI.rbxmx");

    let luau_source = build_plugin_luau_source(bridge_port);
    let safe_source = luau_source.replace("]]>", "]] >");

    let rbxmx = format!(
        concat!(
            "<roblox xmlns:xmime=\"http://www.w3.org/2005/05/xmlmime\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"http://www.roblox.com/roblox.xsd\" version=\"4\">\n",
            "  <External>null</External>\n",
            "  <External>nil</External>\n",
            "  <Item class=\"Script\" referent=\"RBXLINBLOXAI01\">\n",
            "    <Properties>\n",
            "      <string name=\"Name\">{name}</string>\n",
            "      <ProtectedString name=\"Source\"><![CDATA[{src}]]></ProtectedString>\n",
            "    </Properties>\n",
            "  </Item>\n",
            "</roblox>\n"
        ),
        name = escape_xml("LinbloxAIStudioBridge"),
        src = safe_source,
    );

    fs::write(&plugin_path, rbxmx)?;
    Ok(plugin_path)
}

fn build_plugin_luau_source(bridge_port: u16) -> String {
    format!(
        r#"-- Linblox AI Studio Companion Plugin (Auto-installed by linblox-studio on Linux)
if not plugin then return end

local HttpService = game:GetService("HttpService")
local ChangeHistoryService = game:GetService("ChangeHistoryService")
local ServerScriptService = game:GetService("ServerScriptService")
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local StarterPlayer = game:GetService("StarterPlayer")
local StarterGui = game:GetService("StarterGui")
local StarterPack = game:GetService("StarterPack")
local Lighting = game:GetService("Lighting")
local Selection = game:GetService("Selection")

local BRIDGE_URL = "http://127.0.0.1:{bridge_port}"

local toolbar = plugin:CreateToolbar("Linblox AI")
local toggleBtn = toolbar:CreateButton(
	"Linblox AI Studio",
	"Generate 3D worlds, Luau scripts, UI, and live-sync Linux AI projects",
	"rbxassetid://4458901886"
)
toggleBtn.ClickableWhenViewportHidden = true

local widgetInfo = DockWidgetPluginGuiInfo.new(
	Enum.InitialDockState.Right,
	false,
	false,
	340,
	460,
	280,
	320
)
local dock = plugin:CreateDockWidgetPluginGui("LinbloxAIDockV1", widgetInfo)
dock.Title = "Linblox AI Creator"

local root = Instance.new("Frame")
root.Size = UDim2.fromScale(1, 1)
root.BackgroundColor3 = Color3.fromRGB(28, 30, 36)
root.BorderSizePixel = 0
root.Parent = dock

local pad = Instance.new("UIPadding")
pad.PaddingTop = UDim.new(0, 12)
pad.PaddingBottom = UDim.new(0, 12)
pad.PaddingLeft = UDim.new(0, 12)
pad.PaddingRight = UDim.new(0, 12)
pad.Parent = root

local layout = Instance.new("UIListLayout")
layout.Padding = UDim.new(0, 8)
layout.SortOrder = Enum.SortOrder.LayoutOrder
layout.Parent = root

local header = Instance.new("TextLabel")
header.LayoutOrder = 1
header.Size = UDim2.new(1, 0, 0, 24)
header.BackgroundTransparency = 1
header.Text = "Linblox AI — Direct Game Builder"
header.TextColor3 = Color3.fromRGB(240, 244, 255)
header.Font = Enum.Font.GothamBold
header.TextSize = 15
header.TextXAlignment = Enum.TextXAlignment.Left
header.Parent = root

local statusLbl = Instance.new("TextLabel")
statusLbl.LayoutOrder = 2
statusLbl.Size = UDim2.new(1, 0, 0, 34)
statusLbl.BackgroundTransparency = 1
statusLbl.Text = "Bridge: " .. BRIDGE_URL .. " (Ready)"
statusLbl.TextColor3 = Color3.fromRGB(150, 210, 255)
statusLbl.Font = Enum.Font.Gotham
statusLbl.TextSize = 12
statusLbl.TextWrapped = true
statusLbl.TextXAlignment = Enum.TextXAlignment.Left
statusLbl.Parent = root

local promptBox = Instance.new("TextBox")
promptBox.LayoutOrder = 3
promptBox.Size = UDim2.new(1, 0, 0, 120)
promptBox.BackgroundColor3 = Color3.fromRGB(40, 44, 54)
promptBox.TextColor3 = Color3.fromRGB(255, 255, 255)
promptBox.PlaceholderText = "Describe what to build or add (e.g. 'Create a neon lava obby with checkpoints, spinning bars, and a coin leaderboard')..."
promptBox.PlaceholderColor3 = Color3.fromRGB(140, 145, 160)
promptBox.Text = ""
promptBox.ClearTextOnFocus = false
promptBox.MultiLine = true
promptBox.TextWrapped = true
promptBox.Font = Enum.Font.Gotham
promptBox.TextSize = 13
promptBox.TextXAlignment = Enum.TextXAlignment.Left
promptBox.TextYAlignment = Enum.TextYAlignment.Top
promptBox.Parent = root

local corner1 = Instance.new("UICorner")
corner1.CornerRadius = UDim.new(0, 6)
corner1.Parent = promptBox

local function makeButton(order, label, color)
	local btn = Instance.new("TextButton")
	btn.LayoutOrder = order
	btn.Size = UDim2.new(1, 0, 0, 36)
	btn.BackgroundColor3 = color
	btn.TextColor3 = Color3.fromRGB(255, 255, 255)
	btn.Font = Enum.Font.GothamBold
	btn.TextSize = 13
	btn.Text = label
	btn.Parent = root
	local c = Instance.new("UICorner")
	c.CornerRadius = UDim.new(0, 6)
	c.Parent = btn
	return btn
end

local genBtn = makeButton(4, "Generate into Current Place (AI)", Color3.fromRGB(0, 132, 255))
local prefabRow = Instance.new("Frame")
prefabRow.LayoutOrder = 5
prefabRow.Size = UDim2.new(1, 0, 0, 32)
prefabRow.BackgroundTransparency = 1
prefabRow.Parent = root
local pfLayout = Instance.new("UIListLayout")
pfLayout.FillDirection = Enum.FillDirection.Horizontal
pfLayout.Padding = UDim.new(0, 6)
pfLayout.Parent = prefabRow

local function makePrefabChip(label, kind)
	local b = Instance.new("TextButton")
	b.Size = UDim2.new(0.32, 0, 1, 0)
	b.BackgroundColor3 = Color3.fromRGB(52, 58, 78)
	b.TextColor3 = Color3.fromRGB(230, 240, 255)
	b.Font = Enum.Font.GothamBold
	b.TextSize = 11
	b.Text = label
	b.Parent = prefabRow
	local c = Instance.new("UICorner")
	c.CornerRadius = UDim.new(0, 6)
	c.Parent = b
	return b, kind
end

local btnVehicle = makePrefabChip("+ Vehicle", "vehicle")
local btnDoor = makePrefabChip("+ Door", "door")
local btnInv = makePrefabChip("+ Inventory", "inventory")

local syncBtn = makeButton(6, "Sync Luau Scripts from Linux Project", Color3.fromRGB(46, 160, 67))
local autoWatchBtn = makeButton(7, "Auto-Sync on Linux Save (inotify): OFF", Color3.fromRGB(72, 82, 110))
local exportBtn = makeButton(8, "Export Place Scripts to Linux Disk", Color3.fromRGB(90, 96, 115))

toggleBtn.Click:Connect(function()
	dock.Enabled = not dock.Enabled
end)

local function applyMaterial(part, matName)
	local ok, enumItem = pcall(function()
		return Enum.Material[matName]
	end)
	if ok and enumItem then
		part.Material = enumItem
	else
		part.Material = Enum.Material.SmoothPlastic
	end
end

local function upsertScript(parent, className, name, source)
	local existing = parent:FindFirstChild(name)
	if existing and existing.ClassName ~= className then
		existing:Destroy()
		existing = nil
	end
	if not existing then
		existing = Instance.new(className)
		existing.Name = name
		existing.Parent = parent
	end
	existing.Source = source
	return existing
end

local function applyBlueprint(bp, additive)
	local recording = ChangeHistoryService:TryBeginRecording("Linblox AI Generation")
	local createdInstances = {{}}

	if bp.gravity then
		workspace.Gravity = bp.gravity
	end
	if bp.lighting then
		if bp.lighting.brightness then Lighting.Brightness = bp.lighting.brightness end
		if bp.lighting.clock_time then Lighting.ClockTime = bp.lighting.clock_time end
		if bp.lighting.ambient then
			Lighting.Ambient = Color3.fromRGB(bp.lighting.ambient[1], bp.lighting.ambient[2], bp.lighting.ambient[3])
		end
	end

	local container = workspace
	if additive then
		local model = Instance.new("Model")
		model.Name = bp.name or "LinbloxAIGenerated"
		model.Parent = workspace
		container = model
		table.insert(createdInstances, model)
	end

	local function buildPartInstance(p, targetParent)
		local cls = p.class_name or "Part"
		if cls ~= "SpawnLocation" and cls ~= "WedgePart" and cls ~= "TrussPart" and cls ~= "VehicleSeat" and cls ~= "Seat" then
			cls = "Part"
		end
		local inst = Instance.new(cls)
		inst.Name = p.name or "Part"
		inst.Anchored = (p.anchored ~= false)
		inst.CanCollide = (p.can_collide ~= false)
		inst.Transparency = p.transparency or 0
		inst.TopSurface = Enum.SurfaceType.Smooth
		inst.BottomSurface = Enum.SurfaceType.Smooth
		if p.size then
			inst.Size = Vector3.new(p.size[1], p.size[2], p.size[3])
		end
		if p.color then
			inst.Color = Color3.fromRGB(p.color[1], p.color[2], p.color[3])
		end
		if p.material then
			applyMaterial(inst, p.material)
		end
		if cls == "Part" and p.shape then
			local ok, sh = pcall(function() return Enum.PartType[p.shape] end)
			if ok and sh then inst.Shape = sh end
		end
		local pos = p.position or {{0, 4, 0}}
		local rot = p.rotation_deg or {{0, 0, 0}}
		inst.CFrame = CFrame.new(pos[1], pos[2], pos[3]) * CFrame.Angles(math.rad(rot[1]), math.rad(rot[2]), math.rad(rot[3]))

		if p.light_brightness then
			local light = Instance.new("PointLight")
			light.Brightness = p.light_brightness
			light.Range = 24
			light.Color = inst.Color
			light.Parent = inst
		end
		if p.script_source and #p.script_source > 0 then
			local sc = Instance.new("Script")
			sc.Name = "PartBehavior"
			sc.Source = p.script_source
			sc.Parent = inst
		end
		inst.Parent = targetParent
		return inst
	end

	if bp.parts then
		for _, p in ipairs(bp.parts) do
			table.insert(createdInstances, buildPartInstance(p, container))
		end
	end

	if bp.models then
		for _, m in ipairs(bp.models) do
			local mdl = Instance.new("Model")
			mdl.Name = m.name or "PrefabModel"
			mdl.Parent = workspace
			if m.parts then
				for _, p in ipairs(m.parts) do
					buildPartInstance(p, mdl)
				end
			end
			if m.scripts then
				for _, s in ipairs(m.scripts) do
					local sc = Instance.new("Script")
					sc.Name = s.name or "ModelScript"
					sc.Source = s.source or ""
					sc.Parent = mdl
				end
			end
			table.insert(createdInstances, mdl)
		end
	end

	if bp.remotes then
		for _, rName in ipairs(bp.remotes) do
			if not ReplicatedStorage:FindFirstChild(rName) then
				local rem = Instance.new("RemoteEvent")
				rem.Name = rName
				rem.Parent = ReplicatedStorage
			end
		end
	end

	if bp.shared_modules then
		for _, m in ipairs(bp.shared_modules) do
			upsertScript(ReplicatedStorage, "ModuleScript", m.name, m.source)
		end
	end

	if bp.server_scripts then
		for _, s in ipairs(bp.server_scripts) do
			upsertScript(ServerScriptService, "Script", s.name, s.source)
		end
	end

	local sps = StarterPlayer:FindFirstChildOfClass("StarterPlayerScripts")
	if sps and bp.client_scripts then
		for _, c in ipairs(bp.client_scripts) do
			upsertScript(sps, "LocalScript", c.name, c.source)
		end
	end

	if bp.hud_labels and #bp.hud_labels > 0 then
		local gui = StarterGui:FindFirstChild("LinbloxHUD")
		if not gui then
			gui = Instance.new("ScreenGui")
			gui.Name = "LinbloxHUD"
			gui.ResetOnSpawn = false
			gui.Parent = StarterGui
		end
		for _, l in ipairs(bp.hud_labels) do
			local existing = gui:FindFirstChild(l.name)
			if existing then existing:Destroy() end
			local lbl = Instance.new("TextLabel")
			lbl.Name = l.name
			lbl.Text = l.text
			lbl.Font = Enum.Font.GothamBold
			lbl.TextSize = 20
			lbl.BackgroundTransparency = 0.25
			if l.bg_color then lbl.BackgroundColor3 = Color3.fromRGB(l.bg_color[1], l.bg_color[2], l.bg_color[3]) end
			if l.text_color then lbl.TextColor3 = Color3.fromRGB(l.text_color[1], l.text_color[2], l.text_color[3]) end
			local ps = l.position_scale or {{0, 0}}
			local so = l.size_offset or {{240, 42}}
			lbl.Position = UDim2.new(ps[1], 12, ps[2], 12)
			lbl.Size = UDim2.fromOffset(so[1], so[2])
			lbl.Parent = gui
		end
	end

	if #createdInstances > 0 then
		Selection:Set(createdInstances)
	end
	if recording then
		ChangeHistoryService:FinishRecording(recording, Enum.FinishRecordingOperation.Commit)
	end
end

genBtn.MouseButton1Click:Connect(function()
	local prompt = promptBox.Text
	if not prompt or #prompt < 3 then
		statusLbl.Text = "Enter a prompt describing what to generate!"
		return
	end
	statusLbl.Text = "Generating with Linblox AI Bridge..."
	genBtn.Active = false
	task.spawn(function()
		local ok, resp = pcall(function()
			return HttpService:RequestAsync({{
				Url = BRIDGE_URL .. "/prompt",
				Method = "POST",
				Headers = {{ ["Content-Type"] = "application/json" }},
				Body = HttpService:JSONEncode({{ prompt = prompt, additive = true }})
			}})
		end)
		genBtn.Active = true
		if not ok then
			statusLbl.Text = "Bridge unreachable. Start `linblox-studio` GUI or `linblox-studio serve` on Linux! (" .. tostring(resp) .. ")"
			return
		end
		if resp.StatusCode ~= 200 then
			statusLbl.Text = "AI Error (" .. tostring(resp.StatusCode) .. "): " .. tostring(resp.Body)
			return
		end
		local decoded = HttpService:JSONDecode(resp.Body)
		applyBlueprint(decoded, true)
		statusLbl.Text = "Generated '" .. tostring(decoded.name or "Scene") .. "'! (Ctrl+Z to undo)"
	end)
end)

local function spawnPrefab(kind)
	statusLbl.Text = "Spawning 3D prefab '" .. kind .. "'..."
	task.spawn(function()
		local ok, resp = pcall(function()
			return HttpService:RequestAsync({{
				Url = BRIDGE_URL .. "/prefab",
				Method = "POST",
				Headers = {{ ["Content-Type"] = "application/json" }},
				Body = HttpService:JSONEncode({{ kind = kind }})
			}})
		end)
		if not ok or resp.StatusCode ~= 200 then
			statusLbl.Text = "Prefab spawn failed — ensure Linblox Studio bridge is active."
			return
		end
		local bp = HttpService:JSONDecode(resp.Body)
		applyBlueprint(bp, false)
		statusLbl.Text = "Spawned prefab '" .. kind .. "'! (Ctrl+Z to undo)"
	end)
end

btnVehicle.MouseButton1Click:Connect(function() spawnPrefab("vehicle") end)
btnDoor.MouseButton1Click:Connect(function() spawnPrefab("door") end)
btnInv.MouseButton1Click:Connect(function() spawnPrefab("inventory") end)

syncBtn.MouseButton1Click:Connect(function()
	statusLbl.Text = "Syncing active Linux project scripts..."
	task.spawn(function()
		local ok, resp = pcall(function()
			return HttpService:RequestAsync({{
				Url = BRIDGE_URL .. "/sync-project",
				Method = "GET"
			}})
		end)
		if not ok or resp.StatusCode ~= 200 then
			statusLbl.Text = "No active Linux project on bridge (open or select one in Linblox Studio)."
			return
		end
		local bp = HttpService:JSONDecode(resp.Body)
		applyBlueprint({{
			remotes = bp.remotes,
			shared_modules = bp.shared_modules,
			server_scripts = bp.server_scripts,
			client_scripts = bp.client_scripts
		}}, false)
		statusLbl.Text = "Synced Luau scripts from '" .. tostring(bp.name) .. "'!"
	end)
end)

local autoWatching = false
local lastSyncRevision = 0

autoWatchBtn.MouseButton1Click:Connect(function()
	autoWatching = not autoWatching
	if autoWatching then
		autoWatchBtn.Text = "Auto-Sync on Linux Save (inotify): ON"
		autoWatchBtn.BackgroundColor3 = Color3.fromRGB(28, 150, 115)
		statusLbl.Text = "Watching Linux `src/**/*.luau` via kernel inotify..."
		task.spawn(function()
			while autoWatching do
				local ok, resp = pcall(function()
					return HttpService:RequestAsync({{
						Url = BRIDGE_URL .. "/poll-sync?since=" .. tostring(lastSyncRevision),
						Method = "GET"
					}})
				end)
				if ok and resp.StatusCode == 200 then
					local data = HttpService:JSONDecode(resp.Body)
					if data.revision then
						lastSyncRevision = data.revision
					end
					if data.changed and data.blueprint then
						local bp = data.blueprint
						applyBlueprint({{
							remotes = bp.remotes,
							shared_modules = bp.shared_modules,
							server_scripts = bp.server_scripts,
							client_scripts = bp.client_scripts
						}}, false)
						statusLbl.Text = "Hot-reloaded Luau save (rev " .. tostring(lastSyncRevision) .. ")!"
					end
				end
				task.wait(1.0)
			end
		end)
	else
		autoWatchBtn.Text = "Auto-Sync on Linux Save (inotify): OFF"
		autoWatchBtn.BackgroundColor3 = Color3.fromRGB(72, 82, 110)
		statusLbl.Text = "Auto-sync paused."
	end
end)

exportBtn.MouseButton1Click:Connect(function()
	local payload = {{ server_scripts = {{}}, client_scripts = {{}}, shared_modules = {{}} }}
	for _, s in ipairs(ServerScriptService:GetChildren()) do
		if s:IsA("Script") then
			table.insert(payload.server_scripts, {{ name = s.Name, source = s.Source }})
		end
	end
	local sps = StarterPlayer:FindFirstChildOfClass("StarterPlayerScripts")
	if sps then
		for _, c in ipairs(sps:GetChildren()) do
			if c:IsA("LocalScript") then
				table.insert(payload.client_scripts, {{ name = c.Name, source = c.Source }})
			end
		end
	end
	for _, m in ipairs(ReplicatedStorage:GetChildren()) do
		if m:IsA("ModuleScript") then
			table.insert(payload.shared_modules, {{ name = m.Name, source = m.Source }})
		end
	end

	task.spawn(function()
		local ok, resp = pcall(function()
			return HttpService:RequestAsync({{
				Url = BRIDGE_URL .. "/export-scripts",
				Method = "POST",
				Headers = {{ ["Content-Type"] = "application/json" }},
				Body = HttpService:JSONEncode(payload)
			}})
		end)
		if ok and resp.StatusCode == 200 then
			statusLbl.Text = "Exported Studio Luau scripts to Linux disk!"
		else
			statusLbl.Text = "Export failed — ensure Linblox Studio bridge is running."
		end
	end)
end)
"#
    )
}
