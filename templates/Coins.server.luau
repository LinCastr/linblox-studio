-- Every part inside Workspace.Coins gives a coin when touched, then comes back.
local Players = game:GetService("Players")

local VALUE = 1
local COMES_BACK_AFTER = 5

local function setUp(coin: Instance)
	if not coin:IsA("BasePart") then
		return
	end
	local ready = true
	coin.Touched:Connect(function(hit)
		local player = Players:GetPlayerFromCharacter(hit.Parent)
		local leaderstats = player and player:FindFirstChild("leaderstats")
		if not ready or not leaderstats then
			return
		end
		ready = false
		leaderstats.Coins.Value += VALUE
		coin.Transparency = 1
		task.wait(COMES_BACK_AFTER)
		coin.Transparency = 0
		ready = true
	end)
end

local coins = workspace:WaitForChild("Coins")
coins.ChildAdded:Connect(setUp)
for _, coin in coins:GetChildren() do
	setUp(coin)
end
