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

Run `barman check` to load and validate packages, `barman inspect [--json]` to show resolved declarations, or `barman run` to open the native macOS bar. The `run` command uses the same package loading and partial-failure path as inspection, reports failures to stderr, suppresses failed package items and continues with healthy packages. Plugin handles are retained while the AppKit event loop runs. A package that does not finish startup within two seconds is reported and suppressed; its thread is detached, not terminated. This does not safely contain a plugin blocked in a native call. Non-macOS `run` is explicitly unsupported. If package loading fails, inspect retains per-path failures, prints layout diagnostics in both output formats, and exits nonzero after printing its report. Items belonging to a package with a known failed manifest/runtime are suppressed from the resolved layout; healthy packages remain. If a manifest is unavailable, an unresolved layout reference may belong to that package, so inspection reports uncertainty rather than inventing an unknown item ID. Check combines package and layout failures into its error output. Both commands execute Lua package code, so use only trusted local packages. Git sources are intentionally unsupported in this milestone.
