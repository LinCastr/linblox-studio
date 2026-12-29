-- Every part inside Workspace.Lava eliminates whoever touches it.
local function setUp(part: Instance)
	if part:IsA("BasePart") then
		part.Touched:Connect(function(hit)
			local humanoid = hit.Parent and hit.Parent:FindFirstChildOfClass("Humanoid")
			if humanoid then
				humanoid.Health = 0
			end
		end)
	end
end

local lava = workspace:WaitForChild("Lava")
lava.ChildAdded:Connect(setUp)
for _, part in lava:GetChildren() do
	setUp(part)
end
