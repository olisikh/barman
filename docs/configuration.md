# Configuration

Default path: `~/.config/barman/config.toml`. CLI accepts `--config PATH` or `-c PATH`. Relative package paths resolve relative to the config file; `~` and `~/...` expand using `$HOME`.

```toml
packages = ["~/plugins/clock", "~/plugins/system"]

[plugins.clock]
format = "%H:%M"

[plugins.system]
show_load = true

# Optional; each item ID is package_id.item_id.
[layout]
left = ["system.cpu"]
center = []
right = ["clock.time"]
```

Optional bar appearance settings are:

```toml
[bar]
height = 30
padding = 10
background = "#20242a"
foreground = "#f0f0f0"
```

Defaults are 26 points high, 8 points of horizontal padding, `#1e1e1e` background and `#ffffff` foreground. Height must be 1–512 points; padding must be at most 256 points. Colors accept `#RRGGBB` or `#RRGGBBAA`; the alpha byte is composited by AppKit and makes the window non-opaque when the bar background is translucent. Item `foreground`, `background` and nonzero `padding` override these defaults.

`run` keeps the usual left/center/right edge and center anchors when estimated group widths fit without overlap. If groups overlap or exceed usable width after horizontal padding, it assigns equal contiguous bands to non-empty groups in left/center/right order. Content is clipped to its band: an oversized item is clipped to remaining width and later items in that group are omitted. Normal placement is unchanged when groups fit. Text sizing is estimated from character count, so proportional fonts and emoji can still be imperfect. `run` emits timer events and applies partial item updates live. Default layouts re-group items when position or visibility changes; explicit layouts remain authoritative in membership and order, while visibility updates still hide listed items.

`packages` is the authoritative list of enabled local directories, in deterministic order. The `run` command emits a `tick` event immediately after startup and roughly once per second; examples can use Lua `os.date` to render current time. A click inside a rendered item sends a `click` event to its owning package. Event delivery is non-blocking and bounded per plugin: if its one-slot event queue is occupied, the host skips that tick for that plugin rather than blocking the UI or accumulating work. Callback results update live item state, then redraw on the AppKit main thread. A runtime callback error is logged with the plugin ID and that plugin's items are suppressed while other packages continue. Each directory must contain `plugin.toml`. Duplicate manifest IDs are rejected. `[plugins.<manifest-id>]` is optional and passed as a TOML settings table; package manifest `[defaults]` values are overridden by the same setting keys. Do not configure settings for a package not listed.

If `[layout]` is absent, visible items are grouped by each item's declared `position` in left/center/right order; within each group, package list order and item declaration order are retained. The headless inspect result is a flattened list in that order. If `[layout]` exists, only listed items are shown, in left/center/right array order. Unknown or repeated references are errors. Empty group arrays are allowed.

Run `barman check` to validate packages, `barman inspect [--json]` to show resolved declarations, or `barman run` / `barman server run` to open the native macOS bar. `run` claims the user's host lock before executing Lua, reports startup package errors to stderr, suppresses failed packages and continues with healthy ones. Foreground run is macOS-only. A package that misses the two-second startup result deadline is suppressed but its worker is detached, not terminated.

## Server and host operations

`barman server` manages the per-user server lifecycle separately from its host IPC commands:

```sh
barman server status
barman server plugins
barman server reload
barman server start [--config PATH]
barman server restart
barman server stop
barman server install [--config PATH] [--plist PATH]
```

`server start` **does not require installation**. If no LaunchAgent plist exists, it starts a detached foreground-host child for the current session, using the default config or `--config`; this is not enabled at login. If a plist exists, `start` bootstraps it into the current `gui/UID` domain. If a direct host is already running while an installed plist is unloaded, `start` refuses to create a duplicate and suggests `server restart` to hand over to launchd. `server install` writes the plist only; `server start` loads it. `server restart` unloads/reloads the LaunchAgent when installed, or restarts the direct host otherwise. `server stop` unloads a loaded LaunchAgent (preventing KeepAlive respawn) and waits within a bounded deadline for launchd to report it unloaded and the runtime lock to release, or sends stop over IPC to a directly started host. The next start removes a stale same-user socket left by an abrupt launchd stop. `server run` is the foreground form.

`server status` reports LaunchAgent installed/loaded/running state separately from whether the Barman host answers IPC. Launchctl errors other than the normal not-loaded result are returned to the caller. Commands execute `/bin/launchctl` with argument arrays, not through a shell.

`server plugins` reports each active plugin's current `running`/`failed` state; `server reload` reads the same config path used to start the host. Candidate loading runs off AppKit and is all-or-nothing: any package or layout error leaves the active window, config and plugin set untouched. On success, AppKit swaps state and drops old handles nonblocking. Dropping handles does not kill a callback blocked in native code. Reload has a 45-second deadline; a late candidate is discarded. The runtime endpoint is `~/.config/barman/run/barman.sock` in a mode-0700 directory, and the socket is mode 0600. The host uses a persistent flock, version-1 JSON length-prefixed frames capped at 4096 bytes, macOS `getpeereid` UID verification, and bounded I/O deadlines.

The LaunchAgent path is `~/Library/LaunchAgents/com.barman.agent.plist` by default (or an explicit `--plist`). Existing parent permissions are left untouched; missing directories are created individually with private permissions. Plists are staged mode 0600, synced and atomically renamed. Symlink/non-user targets are rejected and failures before rename preserve the old file. The plist launches `barman run --config ABSOLUTE_PATH`, sets `RunAtLoad=true` and `KeepAlive=false`, and sends stdout/stderr to `~/Library/Logs/Barman/barman.log`. The plist was installed, exercised through the `server` commands, and confirmed by a real logout/login: Barman started automatically and remained functional.

Package code executes with the user's privileges during `check`, `inspect`, `run`, and reload. Trust every configured package. Git sources are still unsupported.
