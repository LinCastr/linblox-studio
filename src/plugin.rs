use crate::bridge::load_or_create_bridge_token;
use crate::paths::{write_private, AppPaths};
use crate::rbxlx::escape_xml;
use anyhow::Result;
use std::fs;
use std::path::PathBuf;

/// Installs `LinbloxAI.rbxmx` into `%LOCALAPPDATA%\Roblox\Plugins\` inside the Studio Wine prefix
/// so Roblox Studio automatically loads the **Linblox AI** toolbar & DockWidget panel!
pub fn install_studio_ai_plugin(paths: &AppPaths, bridge_port: u16) -> Result<PathBuf> {
    fs::create_dir_all(&paths.studio_plugins_dir)?;
    let plugin_path = paths.studio_plugins_dir.join("LinbloxAI.rbxmx");

    let luau_source = build_plugin_luau_source(bridge_port, &load_or_create_bridge_token(paths)?);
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

    for dir in paths.studio_plugin_dirs() {
        fs::create_dir_all(&dir)?;
        write_private(&dir.join("LinbloxAI.rbxmx"), &rbxmx)?;
    }
    Ok(plugin_path)
}

fn build_plugin_luau_source(bridge_port: u16, token: &str) -> String {
    format!(
        r##"-- Linblox AI Studio Companion Plugin (Auto-installed by linblox-studio on Linux)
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

local BRIDGE_URL = "http://localhost:{bridge_port}" -- Studio rejects the literal 127.0.0.1
local BRIDGE_TOKEN = "{token}" -- proves requests come from this plugin, not from a website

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
		existing.Parent = nil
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
			if existing then existing.Parent = nil end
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
				Headers = {{ ["Content-Type"] = "application/json", ["X-Linblox-Token"] = BRIDGE_TOKEN }},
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
				Headers = {{ ["Content-Type"] = "application/json", ["X-Linblox-Token"] = BRIDGE_TOKEN }},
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
				Method = "GET",
				Headers = {{ ["X-Linblox-Token"] = BRIDGE_TOKEN }},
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
						Method = "GET",
						Headers = {{ ["X-Linblox-Token"] = BRIDGE_TOKEN }},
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
				Headers = {{ ["Content-Type"] = "application/json", ["X-Linblox-Token"] = BRIDGE_TOKEN }},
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

-- ============================================================================
-- Bidirectional MCP / AI Agent RPC Bridge + LogService Output Streaming
-- ============================================================================
local LogService = game:GetService("LogService")
local CollectionService = game:GetService("CollectionService")

local DEFAULT_ROOT_SERVICES = {{
	"Workspace",
	"ReplicatedStorage",
	"ServerScriptService",
	"ServerStorage",
	"StarterGui",
	"StarterPack",
	"StarterPlayer",
	"Lighting",
	"SoundService",
}}

local function splitPath(pathStr)
	local parts = {{}}
	if not pathStr or pathStr == "" then return parts end
	for seg in string.gmatch(pathStr, "[^/\\.]+") do
		if seg ~= "game" then
			table.insert(parts, seg)
		end
	end
	return parts
end

local function instancePath(inst)
	local segs = {{}}
	local cur = inst
	while cur and cur ~= game do
		table.insert(segs, 1, cur.Name)
		cur = cur.Parent
	end
	return table.concat(segs, "/")
end

local function resolveInstance(pathStr)
	local segs = splitPath(pathStr)
	if #segs == 0 then return game end
	local cur = game:FindFirstChild(segs[1])
	if not cur then
		local ok, svc = pcall(function() return game:GetService(segs[1]) end)
		if ok then cur = svc end
	end
	if not cur then return nil end
	for i = 2, #segs do
		cur = cur:FindFirstChild(segs[i])
		if not cur then return nil end
	end
	return cur
end

local function ensureParentPath(pathStr, createMissing)
	local segs = splitPath(pathStr)
	if #segs == 0 then return workspace end
	local cur = game:FindFirstChild(segs[1])
	if not cur then
		local ok, svc = pcall(function() return game:GetService(segs[1]) end)
		if ok then cur = svc end
	end
	if not cur then return nil end
	for i = 2, #segs do
		local child = cur:FindFirstChild(segs[i])
		if not child then
			if not createMissing then return nil end
			child = Instance.new("Folder")
			child.Name = segs[i]
			child.Parent = cur
		end
		cur = child
	end
	return cur
end

-- Joins two copies of the same object, keeping everything that only the old one has.
local function moveIntoTwin(old, new)
	for _, ch in ipairs(old:GetChildren()) do
		local twin
		for _, other in ipairs(new:GetChildren()) do
			if other.Name == ch.Name and other.ClassName == ch.ClassName then twin = other end
		end
		local same = twin and (ch:IsA("Folder") or (ch:IsA("LuaSourceContainer") and ch.Source == twin.Source))
		if same then moveIntoTwin(ch, twin) else ch.Parent = new end
	end
	old:Destroy()
end

local function serializeValue(val)
	local t = typeof(val)
	if t == "string" or t == "number" or t == "boolean" then
		return val
	elseif t == "Vector3" then
		return {{ val.X, val.Y, val.Z }}
	elseif t == "Color3" then
		return {{ math.round(val.R * 255), math.round(val.G * 255), math.round(val.B * 255) }}
	elseif t == "UDim2" then
		return {{ val.X.Scale, val.X.Offset, val.Y.Scale, val.Y.Offset }}
	elseif t == "EnumItem" then
		return tostring(val)
	elseif t == "Instance" then
		return instancePath(val)
	else
		return tostring(val)
	end
end

local function coercePropertyValue(inst, propName, rawVal)
	local okCur, curVal = pcall(function() return inst[propName] end)
	if not okCur then
		return rawVal
	end
	local curType = typeof(curVal)
	if curType == "Vector3" and type(rawVal) == "table" and #rawVal >= 3 then
		return Vector3.new(rawVal[1], rawVal[2], rawVal[3])
	elseif curType == "Color3" and type(rawVal) == "table" and #rawVal >= 3 then
		if rawVal[1] > 1 or rawVal[2] > 1 or rawVal[3] > 1 then
			return Color3.fromRGB(rawVal[1], rawVal[2], rawVal[3])
		end
		return Color3.new(rawVal[1], rawVal[2], rawVal[3])
	elseif curType == "UDim2" and type(rawVal) == "table" and #rawVal >= 4 then
		return UDim2.new(rawVal[1], rawVal[2], rawVal[3], rawVal[4])
	elseif curType == "UDim" and type(rawVal) == "table" and #rawVal >= 2 then
		return UDim.new(rawVal[1], rawVal[2])
	elseif curType == "CFrame" and type(rawVal) == "table" and #rawVal >= 3 then
		if #rawVal >= 6 then
			return CFrame.new(rawVal[1], rawVal[2], rawVal[3]) * CFrame.Angles(math.rad(rawVal[4]), math.rad(rawVal[5]), math.rad(rawVal[6]))
		end
		return CFrame.new(rawVal[1], rawVal[2], rawVal[3])
	elseif curType == "EnumItem" and type(rawVal) == "string" then
		local enumType = curVal.EnumType
		local clean = rawVal:gsub("^Enum%.[^%.]+%.", "")
		local okE, item = pcall(function() return enumType[clean] end)
		if okE and item then return item end
	end
	return rawVal
end

local function applyPropsAttrsTags(inst, props, attrs, tags)
	local warnings = {{}}
	if type(props) == "table" then
		for k, v in pairs(props) do
			if k ~= "Parent" then
				local coerced = coercePropertyValue(inst, k, v)
				local ok, err = pcall(function() inst[k] = coerced end)
				if not ok then
					table.insert(warnings, k .. ": " .. tostring(err))
				end
			end
		end
	end
	if type(attrs) == "table" then
		for k, v in pairs(attrs) do
			pcall(function() inst:SetAttribute(k, v) end)
		end
	end
	if type(tags) == "table" then
		for _, tag in ipairs(tags) do
			pcall(function() CollectionService:AddTag(inst, tostring(tag)) end)
		end
	end
	return warnings
end

local function buildTreeNode(inst, depth, maxDepth, counter)
	counter.count = counter.count + 1
	local node = {{
		name = inst.Name,
		class_name = inst.ClassName,
		path = instancePath(inst),
		child_count = #inst:GetChildren(),
	}}
	local tags = CollectionService:GetTags(inst)
	if #tags > 0 then node.tags = tags end
	if depth < maxDepth and counter.count < counter.limit then
		local kids = {{}}
		for _, ch in ipairs(inst:GetChildren()) do
			if counter.count >= counter.limit then break end
			table.insert(kids, buildTreeNode(ch, depth + 1, maxDepth, counter))
		end
		if #kids > 0 then node.children = kids end
	end
	return node
end

local function inspectInstance(inst)
	local props = {{}}
	local candidateProps = {{
		"Position", "Size", "Color", "Material", "Anchored", "CanCollide", "Transparency",
		"Shape", "Reflectance", "Value", "Text", "Visible", "Enabled", "Disabled",
		"Brightness", "Range", "ClockTime", "SoundId", "Volume", "Playing", "Looped",
		"ActionText", "ObjectText", "MaxActivationDistance", "MeshId", "TextureId",
	}}
	for _, p in ipairs(candidateProps) do
		local ok, val = pcall(function() return inst[p] end)
		if ok and val ~= nil then
			props[p] = serializeValue(val)
		end
	end
	local attrs = {{}}
	for k, v in pairs(inst:GetAttributes()) do
		attrs[k] = serializeValue(v)
	end
	local children = {{}}
	for _, ch in ipairs(inst:GetChildren()) do
		table.insert(children, {{ name = ch.Name, class_name = ch.ClassName, path = instancePath(ch) }})
	end
	local result = {{
		name = inst.Name,
		class_name = inst.ClassName,
		path = instancePath(inst),
		properties = props,
		attributes = attrs,
		tags = CollectionService:GetTags(inst),
		children = children,
	}}
	if inst:IsA("LuaSourceContainer") then
		result.source = inst.Source
	end
	return result
end

local function handleRpcCommand(cmd)
	local action = cmd.action
	local p = cmd.params or {{}}

	if action == "get_tree" then
		local maxDepth = tonumber(p.depth) or 3
		local limit = tonumber(p.max_nodes) or 400
		local counter = {{ count = 0, limit = limit }}
		if p.path and p.path ~= "" then
			local target = resolveInstance(p.path)
			if not target then return false, nil, "Instance not found: " .. tostring(p.path) end
			return true, buildTreeNode(target, 0, maxDepth, counter), nil
		end
		local roots = {{}}
		for _, svcName in ipairs(DEFAULT_ROOT_SERVICES) do
			local ok, svc = pcall(function() return game:GetService(svcName) end)
			if ok and svc then
				table.insert(roots, buildTreeNode(svc, 0, maxDepth, counter))
			end
		end
		return true, {{ services = roots, truncated = counter.count >= limit }}, nil

	elseif action == "get_instance" then
		local target = resolveInstance(p.path)
		if not target then return false, nil, "Instance not found: " .. tostring(p.path) end
		return true, inspectInstance(target), nil

	elseif action == "read_script" then
		local target = resolveInstance(p.path)
		if not target then return false, nil, "Script not found: " .. tostring(p.path) end
		if not target:IsA("LuaSourceContainer") then
			return false, nil, "Instance is not a script (" .. target.ClassName .. ")"
		end
		return true, {{
			path = instancePath(target),
			name = target.Name,
			class_name = target.ClassName,
			source = target.Source,
		}}, nil

	elseif action == "write_script" then
		local segs = splitPath(p.path)
		if #segs < 2 then return false, nil, "Path must include parent service and script name (e.g. ServerScriptService/MyScript)" end
		local scriptName = table.remove(segs)
		local parentPath = table.concat(segs, "/")
		local parent = ensureParentPath(parentPath, p.create_parents ~= false)
		if not parent then return false, nil, "Parent path not found: " .. parentPath end
		local className = p.class_name or "Script"
		if className ~= "Script" and className ~= "LocalScript" and className ~= "ModuleScript" then
			return false, nil, "class_name must be Script, LocalScript, or ModuleScript"
		end
		local rec = ChangeHistoryService:TryBeginRecording("Linblox MCP write_script")
		local inst = upsertScript(parent, className, scriptName, tostring(p.source or ""))
		if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Commit) end
		return true, {{ path = instancePath(inst), class_name = inst.ClassName, length = #inst.Source }}, nil

	elseif action == "create_instance" then
		local className = tostring(p.class_name or "Part")
		local parent = ensureParentPath(p.parent or "Workspace", p.create_parents ~= false)
		if not parent then return false, nil, "Parent not found: " .. tostring(p.parent) end
		local rec = ChangeHistoryService:TryBeginRecording("Linblox MCP create_instance")
		local okNew, inst = pcall(function() return Instance.new(className) end)
		if not okNew or not inst then
			if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Cancel) end
			return false, nil, "Failed to create class '" .. className .. "': " .. tostring(inst)
		end
		if p.name and #tostring(p.name) > 0 then inst.Name = tostring(p.name) end
		local warnings = applyPropsAttrsTags(inst, p.properties, p.attributes, p.tags)
		if p.source and inst:IsA("LuaSourceContainer") then
			inst.Source = tostring(p.source)
		end
		inst.Parent = parent
		if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Commit) end
		return true, {{ path = instancePath(inst), class_name = inst.ClassName, warnings = warnings }}, nil

	elseif action == "set_properties" then
		local target = resolveInstance(p.path)
		if not target then return false, nil, "Instance not found: " .. tostring(p.path) end
		local rec = ChangeHistoryService:TryBeginRecording("Linblox MCP set_properties")
		local warnings = applyPropsAttrsTags(target, p.properties, p.attributes, p.tags)
		if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Commit) end
		return true, {{ path = instancePath(target), warnings = warnings }}, nil

	elseif action == "delete_instance" then
		local target = resolveInstance(p.path)
		if not target then return false, nil, "Instance not found: " .. tostring(p.path) end
		if target == game or target.Parent == game then
			return false, nil, "Refusing to delete top-level service"
		end
		local removedPath = instancePath(target)
		local rec = ChangeHistoryService:TryBeginRecording("Linblox MCP delete_instance")
		target.Parent = nil -- Destroy() locks the parent, so Undo could not bring it back
		if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Commit) end
		return true, {{ deleted = removedPath }}, nil

	elseif action == "get_selection" then
		local paths = {{}}
		for _, inst in ipairs(Selection:Get()) do
			table.insert(paths, {{ path = instancePath(inst), class_name = inst.ClassName }})
		end
		return true, {{ selection = paths }}, nil

	elseif action == "set_selection" then
		local insts = {{}}
		if type(p.paths) == "table" then
			for _, sp in ipairs(p.paths) do
				local found = resolveInstance(sp)
				if found then table.insert(insts, found) end
			end
		end
		Selection:Set(insts)
		return true, {{ selected_count = #insts }}, nil

	elseif action == "insert_asset" then
		local assetId = tostring(p.asset_id or ""):gsub("[^0-9]", "")
		if #assetId == 0 then return false, nil, "Invalid asset_id" end
		local parent = ensureParentPath(p.parent or "Workspace", true)
		local rec = ChangeHistoryService:TryBeginRecording("Linblox MCP insert_asset")
		local okGet, objs = pcall(function() return game:GetObjects("rbxassetid://" .. assetId) end)
		if not okGet or type(objs) ~= "table" then
			if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Cancel) end
			return false, nil, "GetObjects failed: " .. tostring(objs)
		end
		local inserted = {{}}
		for _, obj in ipairs(objs) do
			obj.Parent = parent
			table.insert(inserted, instancePath(obj))
		end
		if #objs > 0 then Selection:Set(objs) end
		if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Commit) end
		return true, {{ inserted = inserted }}, nil

	elseif action == "run_luau" then
		local code = tostring(p.code or "")
		if #code == 0 then return false, nil, "Empty Luau code" end
		local fn, compileErr = loadstring(code)
		if not fn then return false, nil, "Luau syntax error: " .. tostring(compileErr) end
		local captured = {{}}
		local env = setmetatable({{
			print = function(...)
				local args = {{ ... }}
				local strs = {{}}
				for i = 1, select("#", ...) do strs[i] = tostring(args[i]) end
				table.insert(captured, table.concat(strs, "\t"))
			end,
			warn = function(...)
				local args = {{ ... }}
				local strs = {{}}
				for i = 1, select("#", ...) do strs[i] = tostring(args[i]) end
				table.insert(captured, "[WARN] " .. table.concat(strs, "\t"))
			end,
		}}, {{ __index = getfenv(0) }})
		setfenv(fn, env)
		local rec = ChangeHistoryService:TryBeginRecording("Linblox MCP run_luau")
		local okRun, retVal = pcall(fn)
		if rec then
			ChangeHistoryService:FinishRecording(
				rec,
				okRun and Enum.FinishRecordingOperation.Commit or Enum.FinishRecordingOperation.Cancel
			)
		end
		if not okRun then
			return false, {{ output = captured }}, "Luau runtime error: " .. tostring(retVal)
		end
		return true, {{ returned = serializeValue(retVal), output = captured }}, nil

	elseif action == "find_instances" then
		local root = (p.path and p.path ~= "") and resolveInstance(p.path) or game
		if not root then return false, nil, "Root path not found: " .. tostring(p.path) end
		local nameNeedle = p.name and string.lower(tostring(p.name)) or nil
		local classFilter = p.class_name and tostring(p.class_name) or nil
		local tagFilter = p.tag and tostring(p.tag) or nil
		local limit = tonumber(p.limit) or 100
		local matches = {{}}
		local roots = {{}}
		if root == game then
			for _, svcName in ipairs(DEFAULT_ROOT_SERVICES) do
				local okS, svc = pcall(function() return game:GetService(svcName) end)
				if okS and svc then table.insert(roots, svc) end
			end
		else
			table.insert(roots, root)
		end
		for _, r in ipairs(roots) do
			for _, desc in ipairs(r:GetDescendants()) do
				if #matches >= limit then break end
				local okMatch = true
				if nameNeedle and not string.find(string.lower(desc.Name), nameNeedle, 1, true) then
					okMatch = false
				end
				if okMatch and classFilter and desc.ClassName ~= classFilter and not desc:IsA(classFilter) then
					okMatch = false
				end
				if okMatch and tagFilter and not CollectionService:HasTag(desc, tagFilter) then
					okMatch = false
				end
				if okMatch then
					table.insert(matches, {{
						name = desc.Name,
						class_name = desc.ClassName,
						path = instancePath(desc),
					}})
				end
			end
		end
		return true, {{ matches = matches, count = #matches }}, nil

	elseif action == "search_scripts" then
		local query = tostring(p.query or "")
		if #query == 0 then return false, nil, "query is required" end
		local needle = p.case_sensitive and query or string.lower(query)
		local limit = tonumber(p.limit) or 80
		local hits = {{}}
		for _, svcName in ipairs(DEFAULT_ROOT_SERVICES) do
			local okS, svc = pcall(function() return game:GetService(svcName) end)
			if okS and svc then
				for _, desc in ipairs(svc:GetDescendants()) do
					if #hits >= limit then break end
					if desc:IsA("LuaSourceContainer") then
						local src = desc.Source or ""
						local lineNo = 0
						for line in string.gmatch(src .. "\n", "(.-)\n") do
							lineNo = lineNo + 1
							local hay = p.case_sensitive and line or string.lower(line)
							if string.find(hay, needle, 1, true) then
								table.insert(hits, {{
									path = instancePath(desc),
									class_name = desc.ClassName,
									line = lineNo,
									text = string.sub(line, 1, 200),
								}})
								if #hits >= limit then break end
							end
						end
					end
				end
			end
		end
		return true, {{ hits = hits, count = #hits }}, nil

	elseif action == "patch_script" then
		local target = resolveInstance(p.path)
		if not target then return false, nil, "Script not found: " .. tostring(p.path) end
		if not target:IsA("LuaSourceContainer") then
			return false, nil, "Instance is not a script (" .. target.ClassName .. ")"
		end
		local findStr = tostring(p.target or "")
		local replStr = tostring(p.replacement or "")
		if #findStr == 0 then return false, nil, "target text cannot be empty" end
		local src = target.Source or ""
		local replacedCount = 0
		local newSrc
		if p.replace_all then
			local parts = {{}}
			local startIdx = 1
			while true do
				local i, j = string.find(src, findStr, startIdx, true)
				if not i then
					table.insert(parts, string.sub(src, startIdx))
					break
				end
				table.insert(parts, string.sub(src, startIdx, i - 1))
				table.insert(parts, replStr)
				replacedCount = replacedCount + 1
				startIdx = j + 1
			end
			newSrc = table.concat(parts)
		else
			local i, j = string.find(src, findStr, 1, true)
			if i then
				newSrc = string.sub(src, 1, i - 1) .. replStr .. string.sub(src, j + 1)
				replacedCount = 1
			else
				newSrc = src
			end
		end
		if replacedCount == 0 then
			return false, nil, "Target text not found in " .. instancePath(target)
		end
		local rec = ChangeHistoryService:TryBeginRecording("Linblox MCP patch_script")
		target.Source = newSrc
		if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Commit) end
		return true, {{ path = instancePath(target), replacements = replacedCount, length = #newSrc }}, nil

	elseif action == "clone_instance" then
		local target = resolveInstance(p.path)
		if not target then return false, nil, "Instance not found: " .. tostring(p.path) end
		local parent = p.parent and ensureParentPath(p.parent, true) or target.Parent
		local rec = ChangeHistoryService:TryBeginRecording("Linblox MCP clone_instance")
		local copy = target:Clone()
		if not copy then
			if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Cancel) end
			return false, nil, "Instance is not Archivable / could not be cloned"
		end
		if p.name and #tostring(p.name) > 0 then copy.Name = tostring(p.name) end
		copy.Parent = parent
		if type(p.position) == "table" and #p.position >= 3 then
			local cf = CFrame.new(p.position[1], p.position[2], p.position[3])
			if copy:IsA("PVInstance") then
				copy:PivotTo(cf)
			end
		end
		Selection:Set({{ copy }})
		if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Commit) end
		return true, {{ path = instancePath(copy), class_name = copy.ClassName }}, nil

	elseif action == "move_instance" then
		local target = resolveInstance(p.path)
		if not target then return false, nil, "Instance not found: " .. tostring(p.path) end
		local rec = ChangeHistoryService:TryBeginRecording("Linblox MCP move_instance")
		if p.new_parent and #tostring(p.new_parent) > 0 then
			local np = ensureParentPath(p.new_parent, true)
			if not np then
				if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Cancel) end
				return false, nil, "new_parent not found: " .. tostring(p.new_parent)
			end
			target.Parent = np
		end
		if type(p.position) == "table" and #p.position >= 3 and target:IsA("PVInstance") then
			local cf = CFrame.new(p.position[1], p.position[2], p.position[3])
			if type(p.rotation_deg) == "table" and #p.rotation_deg >= 3 then
				cf = cf * CFrame.Angles(
					math.rad(p.rotation_deg[1]),
					math.rad(p.rotation_deg[2]),
					math.rad(p.rotation_deg[3])
				)
			end
			target:PivotTo(cf)
		end
		if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Commit) end
		return true, {{ path = instancePath(target) }}, nil

	elseif action == "set_lighting" then
		local rec = ChangeHistoryService:TryBeginRecording("Linblox MCP set_lighting")
		local warnings = applyPropsAttrsTags(Lighting, p.properties or p, nil, nil)
		if rec then ChangeHistoryService:FinishRecording(rec, Enum.FinishRecordingOperation.Commit) end
		return true, {{
			clock_time = Lighting.ClockTime,
			brightness = Lighting.Brightness,
			warnings = warnings,
		}}, nil

	elseif action == "set_camera" then
		local cam = workspace.CurrentCamera
		if not cam then return false, nil, "workspace.CurrentCamera is nil" end
		local pos = p.position
		local lookAt = p.look_at
		if type(pos) == "table" and #pos >= 3 then
			local posV = Vector3.new(pos[1], pos[2], pos[3])
			if type(lookAt) == "table" and #lookAt >= 3 then
				cam.CFrame = CFrame.lookAt(posV, Vector3.new(lookAt[1], lookAt[2], lookAt[3]))
			else
				cam.CFrame = CFrame.new(posV)
			end
		end
		if p.fov then cam.FieldOfView = tonumber(p.fov) or cam.FieldOfView end
		return true, {{
			position = serializeValue(cam.CFrame.Position),
			fov = cam.FieldOfView,
		}}, nil

	elseif action == "undo" then
		local okU, errU = pcall(function() ChangeHistoryService:Undo() end)
		if not okU then return false, nil, "Undo failed: " .. tostring(errU) end
		return true, {{ undone = true }}, nil

	elseif action == "redo" then
		local okR, errR = pcall(function() ChangeHistoryService:Redo() end)
		if not okR then return false, nil, "Redo failed: " .. tostring(errR) end
		return true, {{ redone = true }}, nil

	elseif action == "drop_duplicate_script" then
		-- Rojo adds its own copy of what was just saved to the project's files; keep only that one.
		local newest = resolveInstance(p.path)
		if not newest or not newest.Parent then return false, nil, "Instance not found" end
		local twins = {{}}
		for _, ch in ipairs(newest.Parent:GetChildren()) do
			if ch.Name == newest.Name and ch.ClassName == newest.ClassName then
				table.insert(twins, ch)
			end
		end
		if #twins ~= 2 then return true, {{ removed = false }}, nil end
		local mine, copy = twins[1], twins[2]
		for _, seg in ipairs(splitPath(p.script)) do
			mine = mine and mine:FindFirstChild(seg)
			copy = copy and copy:FindFirstChild(seg)
		end
		-- Rojo may still be adding what is inside the folder.
		local arrived = mine and copy and mine:IsA("LuaSourceContainer")
			and copy.ClassName == mine.ClassName and copy.Source == mine.Source
		if arrived then moveIntoTwin(twins[1], twins[2]) end
		return true, {{ removed = arrived == true }}, nil

	elseif action == "playtest_status" then
		local RunService = game:GetService("RunService")
		return true, {{
			is_edit = RunService:IsEdit(),
			is_running = RunService:IsRunning(),
			is_run_mode = RunService:IsRunMode(),
			is_server = RunService:IsServer(),
			is_client = RunService:IsClient(),
		}}, nil

	elseif action == "export_all_scripts" then
		local scripts = {{}}
		for _, svcName in ipairs(DEFAULT_ROOT_SERVICES) do
			local okS, svc = pcall(function() return game:GetService(svcName) end)
			if okS and svc then
				for _, desc in ipairs(svc:GetDescendants()) do
					if desc:IsA("LuaSourceContainer") then
						table.insert(scripts, {{
							path = instancePath(desc),
							name = desc.Name,
							class_name = desc.ClassName,
							source = desc.Source or "",
						}})
					end
				end
			end
		end
		return true, {{ scripts = scripts, count = #scripts }}, nil
	end

	return false, nil, "Unknown RPC action: " .. tostring(action)
end

-- Stream Studio LogService.MessageOut to bridge ring buffer
local pluginAlive = true
local pendingLogs = {{}}
local function queueLog(message, msgType)
	if not pluginAlive then return end
	local level = "output"
	if msgType == Enum.MessageType.MessageWarning then
		level = "warn"
	elseif msgType == Enum.MessageType.MessageError then
		level = "error"
	elseif msgType == Enum.MessageType.MessageInfo then
		level = "info"
	end
	table.insert(pendingLogs, {{ level = level, message = tostring(message) }})
	if #pendingLogs > 100 then
		table.remove(pendingLogs, 1)
	end
end
local logConn = LogService.MessageOut:Connect(queueLog)

-- A playtest can print before this plugin loads; recover those lines from the history.
if game:GetService("RunService"):IsRunning() then
	for _, entry in ipairs(LogService:GetLogHistory()) do
		queueLog(entry.message, entry.messageType)
	end
end

plugin.Unloading:Connect(function()
	pluginAlive = false
	autoWatching = false
	if logConn then
		logConn:Disconnect()
		logConn = nil
	end
end)

-- The player's side of a playtest can't reach the network, so the server's side sends its lines.
-- This object only exists in the running copy of the game, which Studio throws away on Stop.
local CLIENT_LOGS = "LinbloxClientLogs"
local RunService = game:GetService("RunService")
local isPlayer = RunService:IsRunning() and RunService:IsClient() and not RunService:IsServer()
if RunService:IsRunning() and RunService:IsServer() then
	local remote = Instance.new("RemoteEvent")
	remote.Name = CLIENT_LOGS
	remote.OnServerEvent:Connect(function(_, batch)
		if type(batch) ~= "table" then return end
		for _, entry in ipairs(batch) do
			if type(entry) == "table" and #pendingLogs < 200 then
				table.insert(pendingLogs, {{ level = tostring(entry.level), message = tostring(entry.message) }})
			end
		end
	end)
	remote.Parent = ReplicatedStorage
end

task.spawn(function()
	while pluginAlive do
		task.wait(1.2)
		if not pluginAlive then break end
		local remote = isPlayer and ReplicatedStorage:FindFirstChild(CLIENT_LOGS)
		if #pendingLogs > 0 and (remote or not isPlayer) then
			local batch = pendingLogs
			pendingLogs = {{}}
			pcall(function()
				if remote then
					remote:FireServer(batch)
					return
				end
				HttpService:RequestAsync({{
					Url = BRIDGE_URL .. "/studio/logs",
					Method = "POST",
					Headers = {{ ["Content-Type"] = "application/json", ["X-Linblox-Token"] = BRIDGE_TOKEN }},
					Body = HttpService:JSONEncode({{ entries = batch }}),
				}})
			end)
		end
	end
end)

-- Long-polling RPC loop (auto-starts so external MCP agents work without manual clicking)
local pollPath = game:GetService("RunService"):IsRunning() and "/studio/poll?session=play" or "/studio/poll"
task.spawn(function()
	while pluginAlive do
		local ok, resp = pcall(function()
			return HttpService:RequestAsync({{
				Url = BRIDGE_URL .. pollPath,
				Method = "GET",
				Headers = {{ ["X-Linblox-Token"] = BRIDGE_TOKEN }},
			}})
		end)
		if not pluginAlive then break end
		if ok and resp.StatusCode == 200 then
			local okDec, payload = pcall(function() return HttpService:JSONDecode(resp.Body) end)
			if okDec and payload and payload.command then
				local cmd = payload.command
				local okExec, okRpc, data, errMsg = pcall(handleRpcCommand, cmd)
				local resultBody
				if not okExec then
					resultBody = {{ id = cmd.id, ok = false, error = "Plugin exception: " .. tostring(okRpc) }}
				else
					resultBody = {{ id = cmd.id, ok = okRpc, data = data, error = errMsg }}
				end
				pcall(function()
					HttpService:RequestAsync({{
						Url = BRIDGE_URL .. "/studio/result",
						Method = "POST",
						Headers = {{ ["Content-Type"] = "application/json", ["X-Linblox-Token"] = BRIDGE_TOKEN }},
						Body = HttpService:JSONEncode(resultBody),
					}})
				end)
			end
		else
			task.wait(2.0)
		end
	end
end)
"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_into_prefix_appdata_with_localhost_bridge() {
        let root = std::env::temp_dir().join(format!("linblox-plugin-{}", std::process::id()));
        let mut paths = AppPaths::resolve().unwrap();
        paths.studio_plugins_dir = root.join("appdata");
        paths.prefix_dir = root.join("prefix");
        let local = paths.prefix_dir.join("drive_c/users/someone/AppData/Local");
        fs::create_dir_all(&local).unwrap();

        paths.bridge_token_file = root.join("bridge-token");
        install_studio_ai_plugin(&paths, 44871).unwrap();
        let token = crate::bridge::load_or_create_bridge_token(&paths).unwrap();

        let copy = fs::read_to_string(local.join("Roblox/Plugins/LinbloxAI.rbxmx")).unwrap();
        assert!(copy.contains("http://localhost:44871"));
        assert!(
            copy.contains(&token),
            "plugin must carry this install's token"
        );
        assert_eq!(
            copy.matches("HttpService:RequestAsync(").count(),
            copy.matches("[\"X-Linblox-Token\"] = BRIDGE_TOKEN").count(),
            "every bridge request must send the token"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
