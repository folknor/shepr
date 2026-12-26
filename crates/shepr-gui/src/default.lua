-- Omit voice to share the native title bar where available.
local main = { column = { { widget = "tabs", px = 38 }, "panes" } }
if height < 200 then return "panes" end
if width < 540 then return main end

local rail = 264
while rail > 186 and rail * 100 > width * 32 do
    rail = rail - 1
end
return {
    row = {
        { px = rail, column = {
            { widget = "master", px = 40 },
            "sidebar",
            { widget = "usage", px = height < 420 and 100 or 154 },
        } },
        main,
    },
}
