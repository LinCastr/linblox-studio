use crate::config::{AiProvider, AiSettings};
use crate::prefabs::{build_prefab_blueprint, PrefabKind};
use crate::rbxlx::{GameBlueprint, HudLabelSpec, LightingSpec, PartSpec, ScriptSpec, ToolSpec};
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::time::Duration;

const SYSTEM_PROMPT: &str = r#"You are Linblox AI, an expert Roblox Studio 3D World Designer and Luau Gameplay Engineer.
Return ONLY a single valid JSON object matching the GameBlueprint schema below (no markdown fences, no commentary):
{
  "name": "Game Title",
  "description": "Short summary",
  "gravity": 196.2,
  "lighting": { "brightness": 2.4, "clock_time": 14.0, "ambient": [65, 70, 90], "outdoor_ambient": [120, 130, 150] },
  "parts": [
    {
      "name": "Baseplate",
      "class_name": "Part",
      "shape": "Block",
      "position": [0.0, -2.0, 0.0],
      "rotation_deg": [0.0, 0.0, 0.0],
      "size": [160.0, 4.0, 160.0],
      "color": [45, 50, 62],
      "material": "SmoothPlastic",
      "anchored": true,
      "can_collide": true,
      "transparency": 0.0,
      "light_brightness": null,
      "script_source": null
    }
  ],
  "remotes": ["GameEvent"],
  "server_scripts": [ { "name": "GameServer", "source": "-- valid Roblox Luau server script" } ],
  "client_scripts": [ { "name": "HudClient", "source": "-- valid Roblox Luau LocalScript" } ],
  "shared_modules": [ { "name": "GameConfig", "source": "return { Version = 1 }" } ],
  "starter_tools": [],
  "hud_labels": [
    { "name": "StatusBanner", "text": "Welcome!", "position_scale": [0.02, 0.02], "size_offset": [280, 42], "bg_color": [20, 24, 34], "text_color": [255, 255, 255] }
  ]
}
Rules:
1. Include a SpawnLocation (when generating a full game) and rich, colorful 3D parts (`Part`, `SpawnLocation`, `WedgePart`, `TrussPart`) using materials like `Neon`, `SmoothPlastic`, `Grass`, `ForceField`, `Metal`, `Glass`, `Concrete`.
2. Write complete, bug-free Roblox Luau scripts (`Players`, `ReplicatedStorage`, `RunService`, `TweenService`, `leaderstats`, `.Touched` with debounce) that reference the exact part names and RemoteEvents you created.
3. Never use deprecated `wait()`/`spawn()`—always use `task.wait()` and `task.spawn()`.
"#;

/// Generates a `GameBlueprint` from a natural-language prompt using the configured AI provider.
/// When `additive` is true (e.g. invoked inside Studio's dock panel on an existing place), instructs
/// the AI to generate modular scene additions/scripts without overwriting the baseplate.
pub async fn generate_blueprint_from_prompt(
    settings: &AiSettings,
    prompt: &str,
    additive: bool,
) -> Result<GameBlueprint> {
    let user_msg = if additive {
        format!(
            "Create modular 3D parts, interactive mechanics, and Luau scripts to ADD to an existing Roblox Studio place for this request: {prompt}\nDo not include a giant Baseplate unless explicitly asked; place new parts near [0, 4, -24] onwards."
        )
    } else {
        format!(
            "Create a complete, fun, playable Roblox game (with 3D level geometry, SpawnLocation, lighting, leaderstats, HUD, and Luau server/client gameplay scripts) for: {prompt}"
        )
    };

    let mut bp = match settings.provider {
        AiProvider::Template => build_procedural_blueprint(prompt, additive),
        AiProvider::Ollama => match call_ollama(settings, &user_msg).await {
            Ok(raw) => parse_blueprint_json(&raw)
                .unwrap_or_else(|_| build_procedural_blueprint(prompt, additive)),
            Err(e) => {
                tracing::warn!("Ollama call failed ({e:#}); falling back to procedural architect");
                build_procedural_blueprint(prompt, additive)
            }
        },
        AiProvider::Gemini => {
            let raw = call_gemini(settings, &user_msg).await?;
            parse_blueprint_json(&raw)?
        }
        AiProvider::OpenAi => {
            let raw = call_openai_compatible(settings, &user_msg).await?;
            parse_blueprint_json(&raw)?
        }
    };

    if !additive {
        bp.sanitize();
    }
    Ok(bp)
}

async fn call_ollama(settings: &AiSettings, user_msg: &str) -> Result<String> {
    let base = if settings.base_url.trim().is_empty() {
        "http://127.0.0.1:11434"
    } else {
        settings.base_url.trim().trim_end_matches('/')
    };
    let model = if settings.model.trim().is_empty() {
        "llama3:latest"
    } else {
        settings.model.trim()
    };

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(45))
        .build()?;

    let resp: serde_json::Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({
            "model": model,
            "stream": false,
            "format": "json",
            "options": {
                "num_predict": 1800,
                "temperature": 0.4
            },
            "messages": [
                { "role": "system", "content": SYSTEM_PROMPT },
                { "role": "user", "content": user_msg }
            ]
        }))
        .send()
        .await
        .context("Could not connect to Ollama on localhost:11434")?
        .error_for_status()?
        .json()
        .await?;

    resp["message"]["content"]
        .as_str()
        .map(String::from)
        .context("Missing message.content in Ollama response")
}

async fn call_gemini(settings: &AiSettings, user_msg: &str) -> Result<String> {
    let key = if !settings.api_key.trim().is_empty() {
        settings.api_key.trim().to_string()
    } else {
        std::env::var("GEMINI_API_KEY")
            .or_else(|_| std::env::var("GOOGLE_API_KEY"))
            .context(
                "Gemini API key missing: set it in AI Studio settings or GEMINI_API_KEY env var",
            )?
    };

    let model = if settings.model.trim().is_empty() {
        "gemini-2.5-flash"
    } else {
        settings.model.trim()
    };

    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={key}"
    );

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()?;

    let resp: serde_json::Value = client
        .post(&url)
        .json(&json!({
            "systemInstruction": { "parts": [{ "text": SYSTEM_PROMPT }] },
            "contents": [{ "role": "user", "parts": [{ "text": user_msg }] }],
            "generationConfig": {
                "responseMimeType": "application/json",
                "temperature": 0.6
            }
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    resp["candidates"][0]["content"]["parts"][0]["text"]
        .as_str()
        .map(String::from)
        .context("Unexpected Gemini JSON response shape")
}

async fn call_openai_compatible(settings: &AiSettings, user_msg: &str) -> Result<String> {
    let key = if !settings.api_key.trim().is_empty() {
        settings.api_key.trim().to_string()
    } else {
        std::env::var("OPENAI_API_KEY")
            .or_else(|_| std::env::var("OPENROUTER_API_KEY"))
            .unwrap_or_default()
    };

    let base = if settings.base_url.trim().is_empty() || settings.base_url.contains("11434") {
        "https://api.openai.com/v1"
    } else {
        settings.base_url.trim().trim_end_matches('/')
    };
    let model = if settings.model.trim().is_empty() {
        "gpt-4o-mini"
    } else {
        settings.model.trim()
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()?;

    let mut req = client
        .post(format!("{base}/chat/completions"))
        .json(&json!({
            "model": model,
            "response_format": { "type": "json_object" },
            "messages": [
                { "role": "system", "content": SYSTEM_PROMPT },
                { "role": "user", "content": user_msg }
            ]
        }));

    if !key.is_empty() {
        req = req.bearer_auth(key);
    }

    let resp: serde_json::Value = req.send().await?.error_for_status()?.json().await?;
    resp["choices"][0]["message"]["content"]
        .as_str()
        .map(String::from)
        .context("Missing choices[0].message.content in OpenAI response")
}

pub fn parse_blueprint_json(raw: &str) -> Result<GameBlueprint> {
    let trimmed = raw.trim();
    let json_slice = if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        &trimmed[start..=end]
    } else {
        bail!("AI output did not contain a JSON object");
    };
    let bp: GameBlueprint =
        serde_json::from_str(json_slice).context("Failed to deserialize AI GameBlueprint JSON")?;
    Ok(bp)
}

/// Instant offline procedural Roblox game generator producing rich, playable experiences
/// tailored to the user's prompt genre (Obby, Tycoon, Arena Combat, or Speed Simulator).
pub fn build_procedural_blueprint(prompt: &str, additive: bool) -> GameBlueprint {
    let lower = prompt.to_ascii_lowercase();
    let origin = if additive {
        [0.0, 0.0, -24.0]
    } else {
        [0.0, 0.0, -16.0]
    };

    if lower.contains("showcase") || lower.contains("prefab") || lower.contains("sandbox") {
        build_prefab_blueprint(PrefabKind::SandboxShowcase, origin, !additive)
    } else if lower.contains("vehicle")
        || lower.contains("buggy")
        || lower.contains("car")
        || lower.contains("hinge")
    {
        build_prefab_blueprint(PrefabKind::HingeVehicle, origin, !additive)
    } else if lower.contains("door") || lower.contains("tween") || lower.contains("bulkhead") {
        build_prefab_blueprint(PrefabKind::TweenDoor, origin, !additive)
    } else if lower.contains("inventory") || lower.contains("backpack") {
        build_prefab_blueprint(PrefabKind::CustomInventory, origin, !additive)
    } else if lower.contains("tycoon") || lower.contains("factory") || lower.contains("dropper") {
        procedural_tycoon(prompt, additive)
    } else if lower.contains("sword")
        || lower.contains("arena")
        || lower.contains("zombie")
        || lower.contains("survival")
        || lower.contains("combat")
        || lower.contains("fight")
    {
        procedural_arena(prompt, additive)
    } else if lower.contains("speed") || lower.contains("race") || lower.contains("simulator") {
        procedural_speed_sim(prompt, additive)
    } else {
        procedural_neon_obby(prompt, additive)
    }
}

fn procedural_neon_obby(prompt: &str, additive: bool) -> GameBlueprint {
    let mut parts = Vec::new();
    if !additive {
        parts.push(PartSpec {
            name: "StartLobby".into(),
            class_name: "Part".into(),
            shape: "Block".into(),
            position: [0.0, 0.0, 0.0],
            size: [28.0, 2.0, 28.0],
            color: [35, 40, 52],
            material: "SmoothPlastic".into(),
            ..Default::default()
        });
        parts.push(PartSpec {
            name: "SpawnLocation".into(),
            class_name: "SpawnLocation".into(),
            shape: "Block".into(),
            position: [0.0, 1.5, 0.0],
            size: [10.0, 1.0, 10.0],
            color: [0, 180, 255],
            material: "Neon".into(),
            light_brightness: Some(1.5),
            ..Default::default()
        });
    }

    // Lava floor beneath course
    parts.push(PartSpec {
        name: "LavaFloor".into(),
        class_name: "Part".into(),
        shape: "Block".into(),
        position: [0.0, -14.0, -110.0],
        size: [90.0, 2.0, 260.0],
        color: [255, 65, 20],
        material: "Neon".into(),
        script_source: Some(
            r#"script.Parent.Touched:Connect(function(hit)
	local hum = hit.Parent and hit.Parent:FindFirstChildOfClass("Humanoid")
	if hum and hum.Health > 0 then
		hum.Health = 0
	end
end)"#
                .into(),
        ),
        ..Default::default()
    });

    // 10 Parkour pads + coins + checkpoints + spinning hazard
    let palette: [[u8; 3]; 5] = [
        [0, 210, 255],
        [140, 82, 255],
        [0, 230, 140],
        [255, 190, 40],
        [255, 75, 160],
    ];

    for i in 1..=10 {
        let z = -(i as f32) * 18.0;
        let x = ((i as f32) * 0.9).sin() * 8.0;
        let y = (i as f32) * 1.4;
        let col = palette[(i - 1) % palette.len()];

        let is_checkpoint = i % 5 == 0;
        parts.push(PartSpec {
            name: if is_checkpoint {
                format!("Checkpoint_{}", i / 5)
            } else {
                format!("ObbyPad_{i}")
            },
            class_name: "Part".into(),
            shape: "Block".into(),
            position: [x, y, z],
            size: if is_checkpoint {
                [14.0, 1.5, 14.0]
            } else {
                [8.0, 1.2, 8.0]
            },
            color: if is_checkpoint { [50, 255, 120] } else { col },
            material: if is_checkpoint {
                "Neon".into()
            } else {
                "SmoothPlastic".into()
            },
            light_brightness: if is_checkpoint { Some(1.6) } else { None },
            ..Default::default()
        });

        // Floating collectible coin on odd pads
        if i % 2 == 1 {
            parts.push(PartSpec {
                name: format!("Coin_{i}"),
                class_name: "Part".into(),
                shape: "Cylinder".into(),
                position: [x, y + 3.5, z],
                rotation_deg: [0.0, 0.0, 90.0],
                size: [0.6, 2.5, 2.5],
                color: [255, 215, 0],
                material: "Neon".into(),
                can_collide: false,
                light_brightness: Some(1.2),
                ..Default::default()
            });
        }

        // Spinning laser bar on stage 4 & 8
        if i == 4 || i == 8 {
            parts.push(PartSpec {
                name: format!("SpinnerLaser_{i}"),
                class_name: "Part".into(),
                shape: "Block".into(),
                position: [x, y + 2.2, z],
                size: [14.0, 0.8, 0.8],
                color: [255, 40, 60],
                material: "Neon".into(),
                script_source: Some(
                    r#"local RunService = game:GetService("RunService")
local part = script.Parent
part.Touched:Connect(function(hit)
	local hum = hit.Parent and hit.Parent:FindFirstChildOfClass("Humanoid")
	if hum then hum.Health = 0 end
end)
RunService.Heartbeat:Connect(function(dt)
	part.CFrame = part.CFrame * CFrame.Angles(0, math.rad(110 * dt), 0)
end)"#
                        .into(),
                ),
                ..Default::default()
            });
        }
    }

    let server_luau = r#"local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local RunService = game:GetService("RunService")

local stageEvent = ReplicatedStorage:WaitForChild("StageUpdated", 5)

Players.PlayerAdded:Connect(function(player)
	local leaderstats = Instance.new("Folder")
	leaderstats.Name = "leaderstats"
	leaderstats.Parent = player

	local stage = Instance.new("IntValue")
	stage.Name = "Stage"
	stage.Value = 0
	stage.Parent = leaderstats

	local coins = Instance.new("IntValue")
	coins.Name = "Coins"
	coins.Value = 0
	coins.Parent = leaderstats

	player.CharacterAdded:Connect(function(char)
		task.wait(0.15)
		if stage.Value > 0 then
			local cp = workspace:FindFirstChild("Checkpoint_" .. tostring(stage.Value), true)
			if cp and char:FindFirstChild("HumanoidRootPart") then
				char.HumanoidRootPart.CFrame = cp.CFrame + Vector3.new(0, 4, 0)
			end
		end
	end)
end)

for _, obj in ipairs(workspace:GetDescendants()) do
	if obj:IsA("BasePart") and string.find(obj.Name, "^Checkpoint_") then
		local stageNum = tonumber(string.match(obj.Name, "%d+")) or 1
		obj.Touched:Connect(function(hit)
			local plr = Players:GetPlayerFromCharacter(hit.Parent)
			if plr and plr:FindFirstChild("leaderstats") then
				local st = plr.leaderstats.Stage
				if stageNum > st.Value then
					st.Value = stageNum
					if stageEvent then
						stageEvent:FireClient(plr, stageNum, plr.leaderstats.Coins.Value)
					end
				end
			end
		end)
	elseif obj:IsA("BasePart") and string.find(obj.Name, "^Coin_") then
		local cooling = false
		obj.Touched:Connect(function(hit)
			if cooling then return end
			local plr = Players:GetPlayerFromCharacter(hit.Parent)
			if plr and plr:FindFirstChild("leaderstats") then
				cooling = true
				obj.Transparency = 1
				plr.leaderstats.Coins.Value += 10
				if stageEvent then
					stageEvent:FireClient(plr, plr.leaderstats.Stage.Value, plr.leaderstats.Coins.Value)
				end
				task.wait(5)
				obj.Transparency = 0
				cooling = false
			end
		end)
	end
end

RunService.Heartbeat:Connect(function(dt)
	for _, obj in ipairs(workspace:GetDescendants()) do
		if obj:IsA("BasePart") and string.find(obj.Name, "^Coin_") then
			obj.CFrame = obj.CFrame * CFrame.Angles(0, math.rad(120 * dt), 0)
		end
	end
end)
"#;

    let client_luau = r#"local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")

local player = Players.LocalPlayer
local event = ReplicatedStorage:WaitForChild("StageUpdated", 10)

local function updateBanner(stage, coins)
	local gui = player:WaitForChild("PlayerGui"):FindFirstChild("LinbloxHUD")
	local banner = gui and gui:FindFirstChild("ObbyStatus")
	if banner then
		banner.Text = string.format("Stage: %d  |  Coins: %d", stage, coins)
	end
end

if event then
	event.OnClientEvent:Connect(updateBanner)
end
"#;

    GameBlueprint {
        name: if prompt.trim().is_empty() {
            "Neon Sky Obby".into()
        } else {
            title_from_prompt(prompt, "Neon Obby")
        },
        description: format!("AI-generated Roblox Obby experience: {prompt}"),
        gravity: 196.2,
        lighting: LightingSpec {
            brightness: 2.5,
            clock_time: 18.2,
            ambient: [55, 45, 85],
            outdoor_ambient: [95, 85, 135],
        },
        parts,
        models: Vec::new(),
        remotes: vec!["StageUpdated".into()],
        server_scripts: vec![ScriptSpec {
            name: "ObbyManager".into(),
            source: server_luau.into(),
        }],
        client_scripts: vec![ScriptSpec {
            name: "ObbyHudClient".into(),
            source: client_luau.into(),
        }],
        shared_modules: vec![ScriptSpec {
            name: "GameConfig".into(),
            source: "return {\n\tCoinReward = 10,\n\tMaxStages = 2,\n}\n".into(),
        }],
        starter_tools: Vec::new(),
        hud_labels: vec![HudLabelSpec {
            name: "ObbyStatus".into(),
            text: "Stage: 0  |  Coins: 0".into(),
            position_scale: [0.02, 0.02],
            size_offset: [280, 44],
            bg_color: [22, 24, 38],
            text_color: [0, 225, 255],
        }],
    }
}

fn procedural_tycoon(prompt: &str, additive: bool) -> GameBlueprint {
    let mut parts = Vec::new();
    if !additive {
        parts.push(PartSpec {
            name: "TycoonFloor".into(),
            class_name: "Part".into(),
            position: [0.0, -1.0, 0.0],
            size: [120.0, 2.0, 120.0],
            color: [45, 52, 64],
            material: "Concrete".into(),
            ..Default::default()
        });
        parts.push(PartSpec {
            name: "SpawnLocation".into(),
            class_name: "SpawnLocation".into(),
            position: [0.0, 0.5, 24.0],
            size: [10.0, 1.0, 10.0],
            color: [0, 200, 120],
            material: "Neon".into(),
            ..Default::default()
        });
    }

    parts.extend([
        PartSpec {
            name: "ConveyorBelt".into(),
            class_name: "Part".into(),
            position: [0.0, 1.0, -6.0],
            size: [6.0, 1.0, 32.0],
            color: [30, 32, 36],
            material: "DiamondPlate".into(),
            ..Default::default()
        },
        PartSpec {
            name: "DropperNozzle".into(),
            class_name: "Part".into(),
            position: [0.0, 8.0, -19.0],
            size: [4.0, 3.0, 4.0],
            color: [0, 175, 255],
            material: "Neon".into(),
            light_brightness: Some(1.8),
            ..Default::default()
        },
        PartSpec {
            name: "CollectorFurnace".into(),
            class_name: "Part".into(),
            position: [0.0, 1.2, 12.0],
            size: [8.0, 2.0, 6.0],
            color: [255, 95, 30],
            material: "Neon".into(),
            light_brightness: Some(2.0),
            ..Default::default()
        },
        PartSpec {
            name: "BuyUpgraderButton".into(),
            class_name: "Part".into(),
            shape: "Cylinder".into(),
            position: [14.0, 0.6, 4.0],
            rotation_deg: [0.0, 0.0, 90.0],
            size: [1.2, 6.0, 6.0],
            color: [80, 255, 120],
            material: "Neon".into(),
            ..Default::default()
        },
    ]);

    let server_luau = r#"local Players = game:GetService("Players")
local RunService = game:GetService("RunService")

local oreValue = 25
local upgraded = false

Players.PlayerAdded:Connect(function(plr)
	local ls = Instance.new("Folder")
	ls.Name = "leaderstats"
	ls.Parent = plr
	local cash = Instance.new("IntValue")
	cash.Name = "Cash"
	cash.Value = 0
	cash.Parent = ls
end)

local conveyor = workspace:FindFirstChild("ConveyorBelt", true)
local nozzle = workspace:FindFirstChild("DropperNozzle", true)
local furnace = workspace:FindFirstChild("CollectorFurnace", true)
local upgBtn = workspace:FindFirstChild("BuyUpgraderButton", true)

if conveyor then
	RunService.Heartbeat:Connect(function()
		conveyor.AssemblyLinearVelocity = Vector3.new(0, 0, 14)
	end)
end

if furnace then
	furnace.Touched:Connect(function(hit)
		if hit.Name == "TycoonOre" then
			hit:Destroy()
			for _, plr in ipairs(Players:GetPlayers()) do
				if plr:FindFirstChild("leaderstats") then
					plr.leaderstats.Cash.Value += oreValue
				end
			end
		end
	end)
end

if upgBtn then
	upgBtn.Touched:Connect(function(hit)
		if upgraded then return end
		local plr = Players:GetPlayerFromCharacter(hit.Parent)
		if plr and plr:FindFirstChild("leaderstats") and plr.leaderstats.Cash.Value >= 100 then
			plr.leaderstats.Cash.Value -= 100
			upgraded = true
			oreValue = 75
			upgBtn.Color = Color3.fromRGB(120, 120, 130)
		end
	end)
end

task.spawn(function()
	while true do
		task.wait(1.8)
		if nozzle then
			local ore = Instance.new("Part")
			ore.Name = "TycoonOre"
			ore.Size = Vector3.new(1.8, 1.8, 1.8)
			ore.Material = Enum.Material.Neon
			ore.Color = upgraded and Color3.fromRGB(255, 215, 0) or Color3.fromRGB(0, 210, 255)
			ore.CFrame = nozzle.CFrame - Vector3.new(0, 3, 0)
			ore.Parent = workspace
			task.delay(15, function()
				if ore and ore.Parent then ore:Destroy() end
			end)
		end
	end
end)
"#;

    GameBlueprint {
        name: title_from_prompt(prompt, "Cyber Dropper Tycoon"),
        description: format!("AI-generated Roblox Tycoon: {prompt}"),
        gravity: 196.2,
        lighting: LightingSpec::default(),
        parts,
        models: Vec::new(),
        remotes: Vec::new(),
        server_scripts: vec![ScriptSpec {
            name: "TycoonCore".into(),
            source: server_luau.into(),
        }],
        client_scripts: Vec::new(),
        shared_modules: Vec::new(),
        starter_tools: Vec::new(),
        hud_labels: vec![HudLabelSpec {
            name: "TycoonHint".into(),
            text: "Collect $100 Cash -> Step on Green Pad to 3x Ore Value!".into(),
            position_scale: [0.02, 0.02],
            size_offset: [460, 42],
            bg_color: [20, 26, 34],
            text_color: [120, 255, 160],
        }],
    }
}

fn procedural_arena(prompt: &str, additive: bool) -> GameBlueprint {
    let mut parts = Vec::new();
    if !additive {
        parts.push(PartSpec {
            name: "ArenaFloor".into(),
            class_name: "Part".into(),
            position: [0.0, -1.0, 0.0],
            size: [140.0, 2.0, 140.0],
            color: [34, 36, 48],
            material: "Slate".into(),
            ..Default::default()
        });
        parts.push(PartSpec {
            name: "SpawnLocation".into(),
            class_name: "SpawnLocation".into(),
            position: [0.0, 0.5, 0.0],
            size: [12.0, 1.0, 12.0],
            color: [255, 70, 110],
            material: "Neon".into(),
            light_brightness: Some(1.6),
            ..Default::default()
        });
    }

    for (idx, pos) in [
        [-30.0, 6.0, -30.0],
        [30.0, 6.0, -30.0],
        [-30.0, 6.0, 30.0],
        [30.0, 6.0, 30.0],
    ]
    .into_iter()
    .enumerate()
    {
        parts.push(PartSpec {
            name: format!("ArenaPillar_{}", idx + 1),
            class_name: "Part".into(),
            position: pos,
            size: [6.0, 14.0, 6.0],
            color: [0, 195, 255],
            material: "Neon".into(),
            light_brightness: Some(1.4),
            ..Default::default()
        });
    }

    let sword_script = r#"local tool = script.Parent
local handle = tool:WaitForChild("Handle")
local swinging = false

tool.Activated:Connect(function()
	if swinging then return end
	swinging = true
	local char = tool.Parent
	local hrp = char and char:FindFirstChild("HumanoidRootPart")
	if hrp then
		hrp.AssemblyLinearVelocity = hrp.CFrame.LookVector * 45 + Vector3.new(0, 10, 0)
	end
	task.wait(0.45)
	swinging = false
end)

handle.Touched:Connect(function(hit)
	if not swinging then return end
	if hit.Name == "DroneEnemy" then
		local char = tool.Parent
		local plr = game:GetService("Players"):GetPlayerFromCharacter(char)
		if plr and plr:FindFirstChild("leaderstats") then
			plr.leaderstats.Score.Value += 1
		end
		hit:Destroy()
	end
end)
"#;

    let arena_server = r#"local Players = game:GetService("Players")
local RunService = game:GetService("RunService")

Players.PlayerAdded:Connect(function(plr)
	local ls = Instance.new("Folder")
	ls.Name = "leaderstats"
	ls.Parent = plr
	local score = Instance.new("IntValue")
	score.Name = "Score"
	score.Value = 0
	score.Parent = ls
end)

task.spawn(function()
	while true do
		task.wait(2.5)
		local angle = math.random() * math.pi * 2
		local drone = Instance.new("Part")
		drone.Name = "DroneEnemy"
		drone.Shape = Enum.PartType.Ball
		drone.Size = Vector3.new(4, 4, 4)
		drone.Material = Enum.Material.Neon
		drone.Color = Color3.fromRGB(255, 55, 80)
		drone.Position = Vector3.new(math.cos(angle) * 48, 4, math.sin(angle) * 48)
		drone.Parent = workspace

		drone.Touched:Connect(function(hit)
			local hum = hit.Parent and hit.Parent:FindFirstChildOfClass("Humanoid")
			if hum then
				hum:TakeDamage(8)
			end
		end)
	end
end)

RunService.Heartbeat:Connect(function(dt)
	local plrs = Players:GetPlayers()
	if #plrs == 0 then return end
	local targetChar = plrs[1].Character
	local hrp = targetChar and targetChar:FindFirstChild("HumanoidRootPart")
	if not hrp then return end

	for _, obj in ipairs(workspace:GetChildren()) do
		if obj.Name == "DroneEnemy" and obj:IsA("BasePart") then
			local dir = (hrp.Position - obj.Position)
			if dir.Magnitude > 1 then
				obj.AssemblyLinearVelocity = dir.Unit * 18
			end
		end
	end
end)
"#;

    GameBlueprint {
        name: title_from_prompt(prompt, "Neon Blade Arena"),
        description: format!("AI-generated Roblox Combat Arena: {prompt}"),
        gravity: 196.2,
        lighting: LightingSpec {
            brightness: 2.6,
            clock_time: 20.0,
            ambient: [60, 40, 75],
            outdoor_ambient: [85, 65, 110],
        },
        parts,
        models: Vec::new(),
        remotes: Vec::new(),
        server_scripts: vec![ScriptSpec {
            name: "WaveSpawner".into(),
            source: arena_server.into(),
        }],
        client_scripts: Vec::new(),
        shared_modules: Vec::new(),
        starter_tools: vec![ToolSpec {
            name: "EnergyBlade".into(),
            handle_size: [0.6, 5.0, 0.8],
            handle_color: [0, 235, 255],
            server_script: Some(sword_script.into()),
            client_script: None,
        }],
        hud_labels: vec![HudLabelSpec {
            name: "ArenaBanner".into(),
            text: "Equip EnergyBlade [1] & Click to Dash-Slash Crimson Drones!".into(),
            position_scale: [0.02, 0.02],
            size_offset: [480, 42],
            bg_color: [32, 18, 36],
            text_color: [255, 110, 150],
        }],
    }
}

fn procedural_speed_sim(prompt: &str, additive: bool) -> GameBlueprint {
    let mut parts = Vec::new();
    if !additive {
        parts.push(PartSpec {
            name: "SpeedTrack".into(),
            class_name: "Part".into(),
            position: [0.0, -1.0, -140.0],
            size: [48.0, 2.0, 340.0],
            color: [30, 36, 52],
            material: "SmoothPlastic".into(),
            ..Default::default()
        });
        parts.push(PartSpec {
            name: "SpawnLocation".into(),
            class_name: "SpawnLocation".into(),
            position: [0.0, 0.5, 10.0],
            size: [12.0, 1.0, 12.0],
            color: [255, 200, 0],
            material: "Neon".into(),
            ..Default::default()
        });
    }

    for i in 1..=6 {
        parts.push(PartSpec {
            name: format!("BoostGate_{i}"),
            class_name: "Part".into(),
            position: [0.0, 6.0, -(i as f32) * 45.0],
            size: [20.0, 12.0, 1.5],
            color: [0, 240, 180],
            material: "ForceField".into(),
            can_collide: false,
            transparency: 0.35,
            light_brightness: Some(1.5),
            ..Default::default()
        });
    }

    let server_luau = r#"local Players = game:GetService("Players")

Players.PlayerAdded:Connect(function(plr)
	local ls = Instance.new("Folder")
	ls.Name = "leaderstats"
	ls.Parent = plr
	local speed = Instance.new("IntValue")
	speed.Name = "Speed"
	speed.Value = 16
	speed.Parent = ls

	task.spawn(function()
		while plr.Parent do
			task.wait(1)
			speed.Value += 2
			local hum = plr.Character and plr.Character:FindFirstChildOfClass("Humanoid")
			if hum then
				hum.WalkSpeed = speed.Value
			end
		end
	end)
end)

for _, obj in ipairs(workspace:GetChildren()) do
	if string.find(obj.Name, "^BoostGate_") and obj:IsA("BasePart") then
		local db = {}
		obj.Touched:Connect(function(hit)
			local plr = Players:GetPlayerFromCharacter(hit.Parent)
			if plr and not db[plr] and plr:FindFirstChild("leaderstats") then
				db[plr] = true
				plr.leaderstats.Speed.Value += 10
				task.wait(2)
				db[plr] = nil
			end
		end)
	end
end
"#;

    GameBlueprint {
        name: title_from_prompt(prompt, "Hyper Speed Simulator"),
        description: format!("AI-generated Speed Simulator: {prompt}"),
        gravity: 196.2,
        lighting: LightingSpec::default(),
        parts,
        models: Vec::new(),
        remotes: Vec::new(),
        server_scripts: vec![ScriptSpec {
            name: "SpeedServer".into(),
            source: server_luau.into(),
        }],
        client_scripts: Vec::new(),
        shared_modules: Vec::new(),
        starter_tools: Vec::new(),
        hud_labels: vec![HudLabelSpec {
            name: "SpeedBanner".into(),
            text: "Sprint through ForceField Gates to stack +10 WalkSpeed!".into(),
            position_scale: [0.02, 0.02],
            size_offset: [450, 42],
            bg_color: [18, 28, 38],
            text_color: [80, 255, 210],
        }],
    }
}

fn title_from_prompt(prompt: &str, fallback: &str) -> String {
    let words: Vec<&str> = prompt
        .split_whitespace()
        .filter(|w| w.len() > 2)
        .take(4)
        .collect();
    if words.is_empty() {
        fallback.to_string()
    } else {
        let joined = words.join(" ");
        let mut chars = joined.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => fallback.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn procedural_generators_produce_complete_playable_blueprints() {
        for prompt in [
            "neon lava obby parkour",
            "cyber ore dropper tycoon",
            "sword survival drone arena",
            "hyper speed simulator",
        ] {
            let bp = build_procedural_blueprint(prompt, false);
            assert!(!bp.parts.is_empty());
            assert!(!bp.server_scripts.is_empty());
            let xml = bp.to_rbxlx_xml();
            assert!(xml.contains("SpawnLocation"));
        }
    }
}
