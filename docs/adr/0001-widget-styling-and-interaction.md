# Widget styling and interaction

Barman items currently carry only a few flat presentation fields and receive string-only events. Appearance should be owned by the end user, while plugins supply content, behavior, and sensible defaults. This ADR records the implemented direction for user themes, typed item styling, custom fonts and icon glyphs, and richer interaction; implementation is milestone 6 in the [roadmap](../roadmap.md). Barman is pre-alpha, so this contract replaces the current API in place without an API-version bump or compatibility adapter.

> **Schema update:** The `[theme]`, `[bar.items]`, and `[items]` styling schema described below is superseded by [ADR 0003](0003-style-selectors.md). Current configuration uses the unified `[style]` selector table with ordered `plugin` < `default.toml` < `config.toml` source layers; see the [configuration reference](../configuration.md#item-styles) for current selectors, cascade rules, and migration details. The theme naming and storage decision below describes the original design.

## Decision

- **Appearance is user-owned.** Plugins declare item content, behavior, and default styles. Users control final appearance through a host theme and per-item or per-state overrides. Every visual style field is overridable in configuration; plugins do not need to invent their own color, font, padding, or icon-font option sets.
- **Style is typed declarative data.** Items carry validated, serializable style properties. `barman-core` owns the model, parsing, cascade, and validation; Lua never creates AppKit objects. The macOS CLI/renderer translates resolved styles into public AppKit primitives.
- **The item is a contract.** A plugin declares stable item IDs, content, style defaults, named states, an optional declarative menu, and handlers for the events it wants. Qualified item IDs (`<plugin-id>.<item-id>`) are user-facing layout keys, while style selectors use local IDs with optional `[plugin=...]` and `[item=...]` qualifiers per [ADR 0003](0003-style-selectors.md), so renaming an item is a breaking change.
- **Interaction is asynchronous and structured.** Rich events are structured objects and handlers live on plugin workers. The host owns hover/pressed visuals and AppKit dispatch; plugin calls never block the AppKit thread. The richer contract replaces the current string-event contract in place; no API-version bump or compatibility adapter is planned.
- **Use public AppKit only.** Rendering uses stable item views, measured attributed text, layer properties, tracking areas, and `NSMenu`. No SketchyBar code or private SkyLight/SLS APIs are copied or used.

## Style and theme model

Proposed item shape:

```lua
items = {
  {
    id = "battery",
    position = "right",
    text = "82%",
    icon = { kind = "glyph", value = ":battery:" }, -- or an SF Symbol / image
    style = {
      font = { family = "SF Pro Text", size = 13, weight = "medium" },
      foreground = "#ffffff",
      background = "#ffffff14",
      padding = { left = 8, right = 8, top = 4, bottom = 4 },
      border = { color = "#ffffff33", width = 1, radius = 6 },
    },
    states = {
      hover = { background = "#ffffff33" },
      pressed = { background = "#ffffff44" },
      warning = { foreground = "#ffcc00" },
    },
    menu = {
      { id = "refresh", title = "Refresh" },
      { separator = true },
      { id = "settings", title = "Settings" },
    },
  },
}
```

The schema stays finite and typed: typography, text and icon colors, background, per-edge padding and margin, width/size where needed, corner radius, a uniform solid border, and named states. Item width describes the border box; padding is inside that border and margin is outside the painted and clickable box. Margin and inter-item spacing are additive. Corners are square unless a radius is specified. Future border styles may extend the typed model, but it is not a CSS engine or arbitrary AppKit exposure. Colors, dimensions, font references, and menu data are validated with plugin diagnostics.

User-facing style layers:

1. Built-in host defaults and legacy plugin item fields (`foreground`, `background`, `padding`).
2. A selected user theme, including bar-wide defaults such as default font, icon font, text/background colors, item padding, and **item spacing** between adjacent items.
3. Plugin typed item `style` defaults.
4. Plugin current-state style defaults.
5. User base item style under `[items."<plugin>.<item>".style]`.
6. User matching state styles under `[items."<plugin>.<item>".states.<state>.style]`.

The user theme is the place for uniform visual choices, including item spacing between widgets, so plugins inherit a consistent look by default. Plugin typed `style` and current-state defaults apply after the theme so widget-specific fonts and padding survive global theme values. The user’s ordinary item style overrides all plugin defaults, so changing padding does not require knowing a plugin’s semantic state names. A user state block is needed only to request a different appearance in that state. Multiple active states compose in host `hover`, host `pressed`, then plugin semantic state order; later matches win. A plugin’s normal appearance belongs in `style`; `states` is reserved for conditional differences rather than being used to hold always-on defaults. Plugin runtime updates may change item content and active state; they must not silently replace a user's chosen base style. Layout membership and order remain separate under `[layout]`.

**Theme storage (initial choice):** use `[theme]` and per-item/state sections `[items."<plugin>.<item>".style]` and `[items."<plugin>.<item>".states.<state>.style]` in the existing user config, avoiding another file and reload path. Moving the same schema to a separate `theme.toml` is deferred; if adopted later, the resolver and schema stay the same.

## Fonts and icons

- Icon and label content render as separate attributed-string runs with independent fonts, sizes, colors, and spacing. Icon fonts must not change label shaping or kerning.
- Support multiple icon sources: font glyph/ligature text, SF Symbols, and later image or application icons. `sketchybar-app-font` uses ligatures such as `:safari:`; Barman renders the glyph with the selected icon font. The plugin supplies content and any mapping; the user theme or per-item override selects the icon font and style.
- Resolve fonts through a host font registry. System and user-installed fonts are available; package-provided font files can be registered with CoreText (`CTFontManagerRegisterFontsForURL`). Missing fonts must produce a clear diagnostic and a deterministic fallback rather than silently rendering incorrect glyphs.
- Font registration lifetime, fallback chains, and package font policy are settled in unit 6.6. Fonts are never passed as raw objects across the Lua/AppKit boundary.

## Events, handlers, and menus

Proposed handler shape:

```lua
handlers = {
  battery = {
    click = function(event) ... end,
    right_click = function(event) ... end,
    hover_enter = function(event) ... end,
    hover_leave = function(event) ... end,
    menu_action = function(event) ... end,
  },
}
```

Proposed event envelopes:

```lua
{ type = "click", item = "battery", button = 1, modifiers = { "ctrl" } }
{ type = "right_click", item = "battery", button = 2 }
{ type = "menu_action", item = "battery", action = "refresh" }
{ type = "hover_enter", item = "battery" }
{ type = "hover_leave", item = "battery" }
{ type = "tick" }
```

- `tick` remains a global plugin event. Item handlers receive item events; the runtime dispatches only to declared handlers.
- Hover and pressed visuals are host-managed state styles when no Lua handler is registered. Dispatch hover events only for plugins that subscribe.
- Ticks are coalescible and droppable under load. Interaction events use bounded delivery and ticks are skipped when the queue is full, so a pending tick cannot discard a user action.
- Menus start as declarative snapshots on the item. The host builds `NSMenu` on the AppKit thread and sends `menu_action` to the plugin worker. Dynamic menu generation is deferred; if needed, it is an asynchronous request rather than a synchronous AppKit-to-Lua call.
- The rich event/handler contract replaces the current string-event contract in place. Barman is pre-alpha and does not add an API-version bump or compatibility adapter; existing plugins/examples are updated directly.

## AppKit translation

The current renderer creates an `NSTextField` per item on every redraw and estimates widths from character counts. Styled widgets need a different boundary:

- Reuse a stable, keyed item view per item ID across ticks and partial updates so tracking areas, hover state, menus, and layers survive redraws.
- Render text and icons with measured attributed strings; use those measurements for layout, clipping, and hit-testing.
- Translate background, border, corner radius, and padding to layer-backed views; use `NSTrackingArea` for hover and standard `NSMenu` for context menus.
- Keep `barman-core` free of AppKit. The renderer is a translation layer, not the owner of style semantics.
- Before expanding native UI surface, evaluate migrating from the deprecated `cocoa` bindings to `objc2`/`objc2-app-kit`; preserve behavior and tests if migrating. **Completed on main:** the renderer now uses `objc2`/`objc2-app-kit`; validation is recorded under milestone 10.

## Considered options

- **Plugin-specific styling settings as the primary API.** Rejected because every plugin would invent different names and users could not apply a uniform theme.
- **Exposing AppKit objects or callbacks to Lua.** Rejected for thread ownership, reload/lifetime safety, testability, and boundary clarity.
- **Embedding WebKit/CSS.** Rejected for the native bar's performance and system-integration goals; a small typed schema is sufficient.
- **Keeping string-only events.** Rejected because button, modifier, hover, and menu-action context cannot be represented cleanly.
- **Copying SketchyBar source.** Rejected because SketchyBar is GPL-3.0 and uses private SkyLight/SLS APIs. Its property model is a capability reference only; Barman implements its own model and public-AppKit renderer.

## Consequences and open details

This is a renderer and plugin-API expansion, not a cosmetic field addition. It requires a stable view lifecycle, measured layout, font resource management, in-place plugin API updates (no version bump or compatibility adapter), and visual/integration testing.

Details intentionally left to the milestone work units: exact style schema names and units, user theme file location, state-composition order, dynamic menu requests, package-font policy, and the AppKit binding migration decision. Update this ADR when those choices are fixed; implementation progress and concrete work units live in [roadmap milestone 6](../roadmap.md).
