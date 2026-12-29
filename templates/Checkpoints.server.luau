-- Parts inside Workspace.Checkpoints are named 1, 2, 3... Players come back at the last one they touched.
local Players = game:GetService("Players")

local checkpoints = workspace:WaitForChild("Checkpoints")
local reached: { [Player]: number } = {}

for _, checkpoint in checkpoints:GetChildren() do
	local number = tonumber(checkpoint.Name)
	if number and checkpoint:IsA("BasePart") then
		checkpoint.Touched:Connect(function(hit)
			local player = Players:GetPlayerFromCharacter(hit.Parent)
			if player and number > (reached[player] or 0) then
				reached[player] = number
			end
		end)
	end
end

local function onCharacter(player: Player, character: Model)
	local checkpoint = checkpoints:FindFirstChild(tostring(reached[player]))
	if checkpoint then
		character:WaitForChild("HumanoidRootPart")
		task.wait()
		character:PivotTo(checkpoint.CFrame + Vector3.new(0, 5, 0))
	end
end

local function onPlayer(player: Player)
	player.CharacterAdded:Connect(function(character)
		onCharacter(player, character)
	end)
end

Players.PlayerAdded:Connect(onPlayer)
for _, player in Players:GetPlayers() do
	onPlayer(player)
end
Players.PlayerRemoving:Connect(function(player)
	reached[player] = nil
end)
