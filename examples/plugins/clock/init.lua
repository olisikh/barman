local settings = { format = "%H:%M:%S" }

return {
  init = function(config)
    settings = config
  end,
  items = {
    {
      id = "time",
      position = "right",
      text = "clock plugin loaded",
      icon = "◷",
      visible = true,
      padding = 6,
      foreground = "#ffffff",
    },
  },
  on_event = function(event)
    -- A real package can update its item from host events. This example keeps
    -- the callback deterministic and demonstrates the update shape.
    if event == "refresh" then
      return { { id = "time", text = "format: " .. settings.format } }
    end
    return {}
  end,
  shutdown = function() end,
}
