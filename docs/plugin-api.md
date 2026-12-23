# Plugin API (version 1)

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

`init(settings)` receives a Lua table formed from manifest `[defaults]` merged with `[plugins.<id>]` user values (user keys win). Items require a nonempty `id`; optional properties are `position` (`left`, `center`, `right`, default `right`), `text` and `icon` (default empty strings), `visible` (default true), `padding` (default 0), and `foreground`/`background` (optional strings). Full item IDs are namespaced as `<manifest-id>.<item-id>`.

`on_event(event)` returns an array of partial item updates containing `id` and any subset of item properties. Updates to undeclared or repeated IDs are rejected. The `run` host emits `tick` immediately and about once per second. Clicking inside a rendered item sends the string event `click` to that item's owning plugin. This API remains version 1 and events are plain strings. `shutdown()` has no arguments. Explicit `PluginHandle::shutdown()` requests it and waits for completion. Dropping a handle attempts to enqueue shutdown without waiting and detaches the worker; if its bounded queue is full, cleanup may not be queued. It does not wait for the callback, since a callback may block in native code.

Each Lua state is created, called and dropped on its own dedicated worker thread. `PluginHandle::try_event` is the non-blocking host path: each plugin has one queued event slot, and a call returns `false` when that slot is full. This is bounded backpressure; the UI skips that tick for that plugin rather than building an unbounded queue. Event results use one coalescing result slot. If several callbacks finish before the UI drains it, updates are merged per item and field (latest supplied field wins, omitted fields are preserved), so partial updates cannot erase one another; the renderer then applies the merged updates to its complete item snapshot before redrawing. The AppKit main thread polls results and never waits for a plugin callback. A callback error is reported with the package ID and the plugin's items are suppressed; healthy workers and the UI continue. Reload candidates initialize away from AppKit and reject the entire candidate on any package failure; startup remains partial-success. Successful reload drops the previous plugin handles nonblocking. A callback that blocks in native code cannot be stopped or safely declared terminated; its last rendered values can remain visible while other plugins continue. Startup waits at most two seconds per package result. A timed-out startup is reported/suppressed and its worker is detached, not killed. A cooperative instruction hook stops main-state Lua execution after 1,000,000 VM instructions per load/init/event/shutdown operation (checked every 10,000 instructions). It does not impose a wall-clock or memory cap, cannot stop a blocking native/C call, and separate coroutine thread hooks may not be covered. It is an accidental runaway guard, not a sandbox. The bundled Lua runtime is Lua 5.4 via mlua.
