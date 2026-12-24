local clicks = 0

return {
  items = {
    { id = "count", position = "left", icon = "●", text = "click me", visible = true },
  },
  handlers = {
    count = {
      click = function(_event)
        clicks = clicks + 1
        return { { id = "count", text = "clicks " .. clicks } }
      end,
    },
  },
}
