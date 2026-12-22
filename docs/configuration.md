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

`packages` is the authoritative list of enabled local directories, in deterministic order. Each directory must contain `plugin.toml`. Duplicate manifest IDs are rejected. `[plugins.<manifest-id>]` is optional and passed as a TOML settings table; package manifest `[defaults]` values are overridden by the same setting keys. Do not configure settings for a package not listed.

If `[layout]` is absent, visible items are grouped by each item's declared `position` in left/center/right order; within each group, package list order and item declaration order are retained. The headless inspect result is a flattened list in that order. If `[layout]` exists, only listed items are shown, in left/center/right array order. Unknown or repeated references are errors. Empty group arrays are allowed.

Run `barman check` to load and validate packages, or `barman inspect [--json]` to show resolved declarations. If package loading fails, inspect retains per-path failures, prints layout diagnostics in both output formats, and exits nonzero after printing its report. Items belonging to a package with a known failed manifest/runtime are suppressed from the resolved layout; healthy packages remain. If a manifest is unavailable, an unresolved layout reference may belong to that package, so inspection reports uncertainty rather than inventing an unknown item ID. Check combines package and layout failures into its error output. Both commands execute Lua package code, so use only trusted local packages. Git sources are intentionally unsupported in this milestone.
