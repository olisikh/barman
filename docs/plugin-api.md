# Plugin API

Barman is pre-alpha. Current manifests declare `api_version = 1`, but the plugin contract may change in place without bumping that version or preserving compatibility; update bundled plugins/examples with the host.

A local package directory contains `plugin.toml` and a Lua entrypoint (default `init.lua`). Example:

```toml
id = "clock"
version = "0.1.0"
api_version = 1
entrypoint = "init.lua"

[defaults]
format = "%H:%M"
# Reserved Barman host setting; omit to disable animation events.
animation_interval_ms = 100
```

IDs must be unique within the configured package list. API versions other than 1 are rejected. The Lua entrypoint is trusted code and executes in-process.

The entrypoint returns a table:

```lua
local settings = {}
return {
  init = function(config, context) settings = config end,
  items = {
    {
      id = "time",
      position = "right",
      content = {
        type = "row",
        gap = 2,
        align = "center",
        children = {
          { type = "icon", icon = { kind = "glyph", value = "◷" } },
          { type = "text", text = os.date("%H:%M:%S") },
        },
      },
      visible = true,
      style = {
        font = { name = "Menlo", size = 13 },
        foreground = "#ffffff",
        background = "#222222",
        padding = { left = 6, right = 6, top = 2, bottom = 2 },
      },
      states = { hover = { background = "#333333" } },
      menu = { { id = "refresh", title = "Refresh" } },
    },
  },
  handlers = {
    time = {
      click = function(event)
        return { { id = "time", content = { type = "text", text = "clicked " .. tostring(event.button) } } }
      end,
      menu_action = function(event)
        return { { id = "time", content = { type = "text", text = "action " .. tostring(event.action) } } }
      end,
    },
  },
  on_event = function(event)
    if event.type == "tick" then
      return { { id = "time", content = {
        type = "row", gap = 2, children = {
          { type = "icon", icon = { kind = "glyph", value = "◷" } },
          { type = "text", text = os.date("%H:%M:%S") },
        },
      } } }
    end
    return {}
  end,
  shutdown = function() end,
}
```

`init(settings, context)` receives a Lua table formed from manifest `[defaults]` merged with `[plugins.<id>]` user values. `animation_interval_ms` is a reserved manifest `[defaults]` setting (not a top-level manifest field): an integer from 50 to 3,600,000 opts this plugin into global `animation` events at that cadence; absent disables them. Invalid values reject the plugin. Older hosts that ignore unknown default settings can still load the manifest. This key is host metadata, not plugin user settings. Nested tables merge recursively: user values override matching defaults and unspecified default keys remain. Arrays and all non-table values are replaced as a whole; an empty user table retains the default table's keys, while an empty user array replaces the default array. When the types differ, the user value replaces the default. `context` is a table with `plugin_id`, canonical absolute `package_dir`, canonical absolute `cache_dir`, and `run(command)`; callbacks can capture it from `init`. `context.monotonic()` returns fractional seconds from a process-monotonic clock, suitable for elapsed animation timing but not wall-clock display. `context.run(command)` executes `/bin/sh -c command` on the plugin worker and returns `(stdout, success)`; it blocks that worker until the command exits, has no timeout, and does not use libc `system`/`popen` stdio locks, so concurrent plugin commands do not stall each other's workers. `package_dir` is a local package directory or a pinned read-only Git checkout. `cache_dir` is a user-private mode-0700 directory created before `init` under `$XDG_CACHE_HOME/barman/<plugin-id>` when `XDG_CACHE_HOME` is absolute, otherwise `~/.cache/barman/<plugin-id>`. Unsafe package IDs (path separators, traversal or hidden names), symlink/non-directory cache paths, and foreign-owned paths are rejected before plugin code runs. Cache directories survive reloads, updates, and plugin removal; cleanup is the plugin's responsibility.

Items require a nonempty `id` and a `content` tree; optional properties are `position` (`left`, `center`, `right`, default `right`), `visible` (default true), `classes` (optional semantic style classes), `display` (optional screen selector), `style`, `states`, `state`, `menu`, and `popup`. Legacy item-level `padding`, `foreground`, and `background` fields are removed; put them in `style`. `display` restricts an item to one bar: use an exact `NSScreen.localizedName` for legacy names, or `id:<CoreGraphics display UUID or number>` to disambiguate identical names. UUIDs are matched case-insensitively. Omit `display` to show the item on every screen; an unmatched selector hides it. In an update, a string replaces the selector, `display = false` clears it, and omission keeps it unchanged. `context.display_scope_version = 2` advertises ID selectors and explicit clearing; older hosts accept only display-name strings. Full item IDs are namespaced as `<manifest-id>.<item-id>`. If distinct packages declare items that serialize to the same full ID, both conflicting packages are suppressed at startup and a strict reload is rejected. `style` accepts `font`, `icon` (`color`, `font`, `size`), `foreground`, `background`, `padding`, `margin`, `border.radius`, `border`, `width`, `height`, and `align` (`left`, `center`, `right`; default `left`). Width and height describe the border box; width includes border and padding but excludes margin. `style` is the item’s normal appearance; `states` maps state names to partial style tables for appearance that differs only while that condition is active. The host supplies `hover` and `pressed` states; plugins may set a semantic `state` such as `error` or `pending`. A plugin should leave its normal appearance in `style` rather than declaring an always-active state whose only purpose is to hold defaults. `menu` is a declarative list of `{ id, title, disabled, checked }` actions and `{ separator = true }` entries. Users configure appearance in `config.toml` with a `[style]` selector table, for example `[style."item[plugin=spotify][state=error]"]`; selectors address item roots, content nodes, popup roots, and popup nodes. The user style layer applies after plugin `style` and state defaults, so ordinary selectors override plugin defaults and state rules are needed for conditional user appearance. Padding and margin accept a nonnegative integer for all four edges or a table with `left`, `right`, `top`, and `bottom`; the old `x`/`y` fields are rejected. Margin is outside the painted/clickable box, padding is inside its border, `border = { color = "#89b4fa", width = 1 }` sets a uniform solid border, and `border.radius` rounds its square-by-default corners. See [configuration](configuration.md#item-styles) for the cascade and examples.

`content` is a bounded recursive styled node tree: at most 8 levels, 64 leaves, and 256 total nodes (including containers). The same limits apply to popup content and replacement trees. An explicitly empty row is valid; omitting an item’s `content` is a declaration error.

- `{ type = "row", gap = 2, align = "center", children = { ... } }` stacks children horizontally.
- `{ type = "column", gap = 1, align = "start", children = { ... } }` stacks children vertically.
- `{ type = "text", text = "...", style = { ... } }` is a text leaf.
- `{ type = "icon", icon = "..." | { kind = "glyph" | "sf_symbol", value = "..." }, style = { ... } }` is an icon leaf. The former `icon.kind = "image"` value is removed and rejected.
- `{ type = "image", source = "/local/path", width = 64, height = 64, fit = "contain" | "cover" | "fill" | "none" | "scale_down", template = false, style = { border = { radius = 8 } } }` is an image leaf. `source` is a local path (typically under `context.package_dir` or `context.cache_dir`); URL-like sources are rejected. `width`/`height` are required positive natural dimensions, while node `style.width`/`style.height` can override the border box. `fit` behavior: `contain` fits inside and letterboxes (default); `cover` fills and center-crops; `fill` stretches to the exact box; `none` draws native pixel dimensions as logical points centered and clipped; `scale_down` uses native size when it fits, otherwise `contain` (no upscaling). `template = true` opts into template tint using resolved `style.foreground`; album artwork should stay untinted with the default `template = false`. `style.border.radius` clips the node box. Decode/scale runs off the AppKit thread through public ImageIO/CoreGraphics APIs; rasters cache by path, file length/mtime, fit, box pixel size, and backing scale. Initial caps are 4096 px per source/display dimension, 32 MiB source file, 64 MiB decoded image, and a 128 MiB LRU cache; a view logs a bounded diagnostic when a new failure is observed, and a node retains its previous image while a replacement loads or fails.

Every node (containers and leaves) may carry optional `id`, `action`, `classes`, `style`, `states`, and `state`. Node IDs must be nonempty and unique within one content tree; actions, semantic state names, and class names must be nonempty. Classes use letters, digits, `-`, or `_` and provide semantic style hooks without affecting behavior. A node with an `action` is an interactive target with host hover/pressed states and target/action event dispatch (milestone 11.4). Full box styles are validated on every node, including backgrounds, borders, padding, margins, corner radius, width, and height; box properties remain per-node, while leaves inherit inheritable typography/icon/foreground properties from resolved parent styles, then apply plugin node styles/states and user selector rules unless overridden. A row with an icon and text is the normal single-line item; an icon beside a column of text leaves expresses shared-icon widgets such as Wi-Fi or CodexBar. Content is measured with AppKit fonts/icons; the root is centered vertically when it fits, and overflow clips deterministically at the item's right/bottom edges. Item `width` and padding wrap the whole tree. The node box layout and tree-preserving retained view pipeline are implemented in milestone 11.3, pointer/action hit routing in 11.4, the async image leaf in 11.5, and popup surfaces/lifecycle in 11.6; `examples/plugins/popup` demonstrates a hover popup with an image leaf, action node, styles/states, and updates.

Items may also declare `popup = { trigger = "hover" | "click" | "right_click", placement = "below" | "above", classes = { ... }, content = { ... }, style = { ... }, states = { ... }, state = "..." }`. Popups inherit typography from the owning item root but not its box defaults. Users style popup roots with `[style."popup"]` selectors and popup nodes with descendant selectors such as `item[plugin=spotify]#label > popup #title`. `manual` triggers are reserved/deferred. Popup declarations use the same node/validation/ID rules as item content, with IDs scoped to the popup tree. An item update supplying `popup` replaces the complete popup declaration; omitting `popup` preserves the existing declaration, and an open popup reconciles in place against the replacement. Host behavior: hover opens while the owning item is hovered and closes after leaving both anchor and popup for a 200 ms grace period; click toggles on item click; right_click toggles a styled panel instead of the item's native `NSMenu`. Panels are host-owned nonactivating, non-key windows above the bar and below the menu bar, anchored to the item, flipped/clamped to the visible frame of the anchor's screen, with one active popup at a time. Click/right-click popups stay open until dismissed/toggled and are not replaced by hovering another item; moving between hover-popup owners waits for the leaving popup's grace before replacing it. Outside clicks dismiss the popup; item removal/hide, plugin failure, and successful reload close it. Popup roots and action nodes participate in the same style/state cascade and target/action event dispatch as bar nodes; popup `hover_enter`/`hover_leave` events are dispatched for action nodes, and popup node clicks/right-clicks dispatch `click`/`right_click` with `target`/`action` to the owning item. Open popup content updates in place. Popup keyboard accessibility, scrolling, manual triggers, and multiple simultaneous popups remain deferred.

## Assets, cache, downloads, and audio

Plugins may read bundled read-only resources under `context.package_dir` (for example `assets/...`) and write/download files under `context.cache_dir`; do not write into a Git package checkout, because Barman treats tracked modifications as an error. Plugins are trusted code with normal user process/network access. Barman does not provide a download API, audio API, media manager, retry policy, or automatic cache cleanup; the host only supplies safe directories and runs no media commands.

Nonblocking commands should be launched from plugin workers without waiting for completion; failures and missing tools are the plugin's responsibility. A typical audio pattern is:

```lua
os.execute("nohup /usr/bin/afplay " .. path .. " >/dev/null 2>&1 &")
```

The host does not sandbox plugins or child processes. See [configuration](configuration.md) for the user-facing cache and trust notes.

## Suggested seed configuration

A plugin may include an optional `config.toml` in its package directory, alongside `plugin.toml`, with Barman-shaped suggestions. This plugin file is separate from the user's Barman `config.toml`:

```toml
[plugins.clock]
format = "%H:%M"

[layout]
right = ["clock.time"]
```

The `barman_plugin::seed::prepare` library function reads this file and produces a scoped changeset without writing the user's config. The suggestion file may contain only the plugin's own `[plugins.<manifest-id>]` settings and `[layout]` entries qualified with that ID; unrelated settings, duplicate entries and unknown layout sections are rejected. An absent file means no suggestions. Settings merge in order: manifest defaults, suggestions, then existing user values. Nested tables merge recursively and arrays or other non-table values are replaced.

Preparation checks layout ownership and duplicates, but widget existence can only be checked after plugin initialization. Consumers must call `SeedChangeset::validate_layout` with the initialized plugin's declared items before applying suggestions. `barman plugin install` uses this API to seed settings and the plugin's suggested layout by default; without a suggestion it uses declared items at their declared positions, appending entries to the end of each explicit layout group. An ordinary reload does not apply seeds or layout suggestions. See [configuration](configuration.md#plugin-management).

## Events and lifecycle

The host sends structured event tables. Global `on_event(event)` handles `tick` events (`{ type = "tick" }`) and, for opted-in plugins only, `animation` events (`{ type = "animation" }`); per-item `handlers[item_id][event_type]` functions handle item events. Event tables contain `type`, optional `item`, `target`, `button`, `modifiers`, and `action`. `target` is the stable node ID of the deepest node with an action under the pointer (when present); `action` is that node’s action string. Item-root events and native-menu actions omit `target`.

```lua
{ type = "tick" }
{ type = "click", item = "now_playing", target = "play", action = "play_pause", button = 1, modifiers = { "ctrl" } }
{ type = "click", item = "battery", button = 1, modifiers = { "ctrl" } }
{ type = "right_click", item = "battery", button = 2 }
{ type = "hover_enter", item = "now_playing", target = "play", action = "play_pause" }
{ type = "hover_leave", item = "now_playing", target = "play", action = "play_pause" }
{ type = "hover_enter", item = "battery" }
{ type = "hover_leave", item = "battery" }
{ type = "menu_action", item = "battery", action = "refresh" }
```

Click events dispatch on mouse-up only when the press began on the same item and deepest action-node selection and the pointer is still inside that node; releasing outside cancels activation. Hover and pressed visuals are host-managed for the owning item and per interactive node; hover events fire on selection transitions, and pointer tracking reconciles enter/leave even when the pointer stops moving or leaves the bar. The host never waits on a plugin callback during pointer dispatch.

Handlers return the same partial item-update arrays as before; updates to undeclared or repeated IDs are rejected. Update fields are `position`, `visible`, `display`, `classes`, `style`, `states`, `state`, `menu`, `content`, and `popup`; legacy item-level appearance fields are removed. An update containing `content` replaces the item's full content tree; there is no partial tree patching or flat text/icon update mode. Hover and pressed style states are applied by the host to the owning item and to the deepest interactive node path; hover events are sent to plugins that register item handlers with the active target/action context. Menus are declarative snapshots attached to items; the host renders a native context menu and sends `menu_action` with the selected action ID. Events are queued with bounded capacity, and pending ticks/animation events are skipped rather than blocking AppKit. Animation events are limited to one queued event per plugin, so repeated animation submissions cannot fill the shared queue or crowd out interactive events. Ordinary plugins retain the immediate then roughly one-second `tick` cadence; animation events use each opted-in plugin's interval without changing tick semantics. Reload takes effect with the newly loaded manifest defaults.

Barman is pre-alpha; this structured contract replaces the earlier string-event API in place without an API-version bump or compatibility adapter. `shutdown()` has no arguments. Explicit `PluginHandle::shutdown()` requests it and waits for completion. Dropping a handle attempts to enqueue shutdown without waiting and detaches the worker; if its bounded queue is full, cleanup may not be queued. It does not wait for the callback, since a callback may block in native code.

Each Lua state is created, called and dropped on its own dedicated worker thread. `PluginHandle::try_event` is the non-blocking host path: each plugin has a shared bounded queue (capacity 8), and a call returns `false` when it is full. Animation submissions are additionally coalesced per plugin: at most one animation event may be queued at a time; further animation events are dropped until the queued event is dequeued. This prevents animation traffic from occupying the queue while preserving existing delivery behavior for ticks and interactive events. The UI never waits for a plugin callback. Event results use one coalescing result slot. If several callbacks finish before the UI drains it, updates are merged per item and field (latest supplied field wins, omitted fields are preserved), so partial updates cannot erase one another; the renderer then applies the merged updates to its complete item snapshot before redrawing. The AppKit main thread polls results and never waits for a plugin callback. A callback error is reported with the package ID and the plugin's items are suppressed; healthy workers and the UI continue. Reload candidates initialize away from AppKit and reject the entire candidate on any package failure; startup remains partial-success. Successful reload drops the previous plugin handles nonblocking. A callback that blocks in native code cannot be stopped or safely declared terminated; its last rendered values can remain visible while other plugins continue. Startup waits at most 10 seconds per package result. A timed-out startup is reported/suppressed and its worker is detached, not killed. A cooperative instruction hook stops main-state Lua execution after 1,000,000 VM instructions per load/init/event/shutdown operation (checked every 10,000 instructions). It does not impose a wall-clock or memory cap, cannot stop a blocking native/C call, and separate coroutine thread hooks may not be covered. It is an accidental runaway guard, not a sandbox. The bundled Lua runtime is Lua 5.4 via mlua.
