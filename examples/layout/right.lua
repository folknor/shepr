local main = { column = { "panes", { widget = "tabs", px = 36 } } }
if width < 700 then return main end
return {
    row = {
        main,
        { px = 300, column = {
            { widget = "machines", px = 52 },
            "agents",
            { widget = "workspaces", weight = 2 },
        } },
    },
    gap = 6,
    style = {
        chrome = "#202039", selected = "#403361", accent = "#d6b4ff",
        muted = "#bab6d9", hover = "#363157", working = "#ffc477",
    },
}
