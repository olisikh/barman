local clicks = 0

return {
  items = {
    {
        id = "count",
        position = "left",
        content = {
            type = "row",
            gap = 2,
            children = {
                { type = "icon", icon = "●" },
                { type = "text", text = "click me" },
            },
        },
        visible = true,
    },
  },
  handlers = {
    count = {
      click = function(_event)
        clicks = clicks + 1
        return { { id = "count", content = { type = "text", text = "clicks " .. clicks } } }
      end,
    },
  },
}
