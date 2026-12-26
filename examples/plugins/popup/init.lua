local context = nil
local clicks = 0

local function popup_content()
  return {
    type = "row",
    id = "popup_row",
    gap = 10,
    align = "center",
    children = {
      {
        type = "image",
        id = "art",
        source = "/placeholder.png",
        width = 48,
        height = 48,
        fit = "cover",
        style = { corner_radius = 6 },
      },
      {
        type = "column",
        id = "meta",
        gap = 3,
        children = {
          { type = "text", id = "title", text = "Popup example", style = { foreground = "#ffffff" } },
          {
            type = "row",
            id = "actions",
            gap = 6,
            align = "center",
            children = {
              {
                type = "icon",
                id = "increment",
                action = "increment",
                icon = { kind = "sf_symbol", value = "plus" },
                style = {
                  foreground = "#a6e3a1",
                  background = "#313244",
                  padding = { left = 6, right = 6, top = 4, bottom = 4 },
                  corner_radius = 4,
                  icon = { color = "#a6e3a1", size = 13 },
                },
                states = {
                  hover = { background = "#45475a" },
                  pressed = { background = "#585b70" },
                },
              },
              { type = "text", id = "count", text = "clicks: " .. clicks, style = { foreground = "#a6adc8" } },
            },
          },
        },
      },
    },
  }
end

local item = {
  id = "card",
  position = "left",
  content = {
    type = "row",
    gap = 4,
    align = "center",
    children = {
      { type = "icon", icon = { kind = "sf_symbol", value = "cursorarrow.click" }, style = { foreground = "#89b4fa" } },
      { type = "text", id = "label", text = "click me (" .. clicks .. ")" },
    },
  },
  style = {
    foreground = "#cdd6f4",
    background = "#1e1e2e",
    padding = { left = 8, right = 8, top = 4, bottom = 4 },
    corner_radius = 6,
    border = { color = "#45475a", width = 1 },
  },
  states = { hover = { background = "#313244" } },
  popup = {
    trigger = "hover",
    placement = "below",
    style = {
      background = "#181825",
      padding = 10,
      corner_radius = 8,
      border = { color = "#89b4fa", width = 1 },
    },
    content = popup_content(),
  },
}

local function sync()
  item.content.children[2].text = "click me (" .. clicks .. ")"
  item.popup.content = popup_content()
end

return {
  init = function(_, plugin_context)
    context = plugin_context
    item.popup.content.children[1].source = context.package_dir .. "/assets/sample.png"
  end,
  items = { item },
  handlers = {
    card = {
      click = function(event)
        if event.target ~= nil and event.target ~= "increment" then return {} end
        clicks = clicks + 1
        sync()
        return { { id = "card", content = item.content, popup = item.popup } }
      end,
    },
  },
}
