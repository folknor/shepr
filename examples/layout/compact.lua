if width < 560 or height < 300 then return "panes" end
return {
    style = { font = 12, small = 10, spacing = 0, padding = 1,
              chrome = "#10292c", selected = "#225058", accent = "#72e6cf" },
    row = {
        { px = 212, column = { { widget = "machines", px = 38 }, "agents" } },
        { column = { { widget = "tabs", px = 28 }, "panes",
                     { widget = "status", px = 22 } } },
    },
}
