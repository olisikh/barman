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
    { id = "time", position = "right", text = "12:34", icon = "◷",
      visible = true, padding = 6, foreground = "#ffffff", background = "#222222" }
  },
  on_event = function(event)
    if event == "refresh" then return { { id = "time", text = "updated" } } end
    return {}
  end,
  shutdown = function() end,
}
```

`init(settings)` receives a Lua table formed from manifest `[defaults]` merged with `[plugins.<id>]` user values (user keys win). Items require a nonempty `id`; optional properties are `position` (`left`, `center`, `right`, default `right`), `text` and `icon` (default empty strings), `visible` (default true), `padding` (default 0), and `foreground`/`background` (optional strings). Full item IDs are namespaced as `<manifest-id>.<item-id>`.

`on_event(event)` returns an array of partial item updates containing `id` and any subset of item properties. Updates to undeclared or repeated IDs are rejected. `shutdown()` has no arguments. Explicit `PluginHandle::shutdown()` requests it and waits for completion. Dropping a handle only queues shutdown and detaches the worker; it does not wait for the callback, since a callback may block in native code. Each Lua state is created, called and dropped on its own dedicated worker thread; the host communicates with it through a message channel. The library exposes event delivery, but current CLI has no event command or OS event source. A cooperative instruction hook stops main-state Lua execution after 1,000,000 VM instructions per load/init/event/shutdown operation (checked every 10,000 instructions). It does not impose a wall-clock or memory cap, cannot stop a blocking native/C call, and separate coroutine thread hooks may not be covered. It is an accidental runaway guard, not a sandbox. The bundled Lua runtime is Lua 5.4 via mlua.
