local clicks = 0

return {
  items = {
    { id = "count", position = "left", icon = "●", text = "click me", visible = true },
  },
  on_event = function(event)
    if event == "click" then
      clicks = clicks + 1
      return { { id = "count", text = "clicks " .. clicks } }
    end
    return {}
  end,
}
