-- The sidebar lists the workspaces, so tabs stand in only where it cannot fit.
if height < 200 then return "panes" end
if width < 540 then
    return { column = { { widget = "tabs", px = 38 }, "panes" } }
end

local rail = 264
while rail > 186 and rail * 100 > width * 43 do
    rail = rail - 1
end
return {
    row = {
        { px = rail, column = {
            { widget = "master", px = 40 },
            "sidebar",
            "usage",
        } },
        "panes",
    },
}
