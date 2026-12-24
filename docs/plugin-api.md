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
```

IDs must be unique within the configured package list. API versions other than 1 are rejected. The Lua entrypoint is trusted code and executes in-process.

The entrypoint returns a table:

```lua
local settings = {}
return {
  init = function(config) settings = config end,
  items = {
    { id = "time", position = "right", text = os.date("%H:%M:%S"), icon = "◷",
      visible = true, padding = 6, foreground = "#ffffff", background = "#222222" }
  },
  on_event = function(event)
    if event == "tick" then return { { id = "time", text = os.date("%H:%M:%S") } } end
    return {}
  end,
  shutdown = function() end,
}
```

`init(settings)` receives a Lua table formed from manifest `[defaults]` merged with `[plugins.<id>]` user values. Nested tables merge recursively: user values override matching defaults and unspecified default keys remain. Arrays and all non-table values are replaced as a whole; an empty user table retains the default table's keys, while an empty user array replaces the default array. When the types differ, the user value replaces the default. Items require a nonempty `id`; optional properties are `position` (`left`, `center`, `right`, default `right`), `text` and `icon` (default empty strings), `visible` (default true), `padding` (default 0), and `foreground`/`background` (optional strings). Full item IDs are namespaced as `<manifest-id>.<item-id>`.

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

`on_event(event)` returns an array of partial item updates containing `id` and any subset of item properties. Updates to undeclared or repeated IDs are rejected. The host emits `tick` immediately and about once per second. Clicking inside a rendered item sends the string event `click` to that item's owning plugin. The current API uses plain string events; Barman evolves this contract in place without API-version bumps or compatibility adapters. `shutdown()` has no arguments. Explicit `PluginHandle::shutdown()` requests it and waits for completion. Dropping a handle attempts to enqueue shutdown without waiting and detaches the worker; if its bounded queue is full, cleanup may not be queued. It does not wait for the callback, since a callback may block in native code.

The planned next contract for typed item styles, themes, per-item handlers, structured events, and declarative menus is described in [ADR 0001](adr/0001-widget-styling-and-interaction.md). It will replace the current string-event contract in place; no API-version bump or backward-compatibility adapter is planned.

Each Lua state is created, called and dropped on its own dedicated worker thread. `PluginHandle::try_event` is the non-blocking host path: each plugin has one queued event slot, and a call returns `false` when that slot is full. This is bounded backpressure; the UI skips that tick for that plugin rather than building an unbounded queue. Event results use one coalescing result slot. If several callbacks finish before the UI drains it, updates are merged per item and field (latest supplied field wins, omitted fields are preserved), so partial updates cannot erase one another; the renderer then applies the merged updates to its complete item snapshot before redrawing. The AppKit main thread polls results and never waits for a plugin callback. A callback error is reported with the package ID and the plugin's items are suppressed; healthy workers and the UI continue. Reload candidates initialize away from AppKit and reject the entire candidate on any package failure; startup remains partial-success. Successful reload drops the previous plugin handles nonblocking. A callback that blocks in native code cannot be stopped or safely declared terminated; its last rendered values can remain visible while other plugins continue. Startup waits at most two seconds per package result. A timed-out startup is reported/suppressed and its worker is detached, not killed. A cooperative instruction hook stops main-state Lua execution after 1,000,000 VM instructions per load/init/event/shutdown operation (checked every 10,000 instructions). It does not impose a wall-clock or memory cap, cannot stop a blocking native/C call, and separate coroutine thread hooks may not be covered. It is an accidental runaway guard, not a sandbox. The bundled Lua runtime is Lua 5.4 via mlua.
