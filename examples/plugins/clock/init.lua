local settings = { format = "%H:%M:%S" }

return {
  init = function(config)
    settings = config
  end,
  items = {
    {
      id = "time",
      position = "right",
      text = os.date(settings.format),
      icon = "◷",
      visible = true,
      padding = 6,
      foreground = "#ffffff",
    },
  },
  on_event = function(event)
    if event == "tick" then
      return { { id = "time", text = os.date(settings.format) } }
    end
    return {}
  end,
  shutdown = function() end,
}
