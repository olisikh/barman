# Configuration

Barman is pre-alpha; this schema and the CLI may change incompatibly without version bumps or backward-compatibility layers.

Default path: `~/.config/barman/config.toml`. CLI accepts `--config PATH` or `-c PATH`. Relative package paths resolve relative to the config file; `~` and `~/...` expand using `$HOME`.

If a sibling `default.toml` exists beside the config file, Barman reads it as a lower-priority defaults layer and applies `config.toml` on top. Both files are optional independently: a missing `config.toml` is an empty user layer, so Barman starts with `default.toml` alone or with built-in defaults and no packages/layout when neither file exists. `default.toml` is normally read-only (for example a Nix store symlink). Tables such as `[bar]` and `[plugins.<id>]` merge recursively; arrays and scalar values in `config.toml` replace the default value (so an empty array explicitly clears a default array). The `[style]` tables are kept as separate cascade layers rather than merged: `config.toml` rules override matching properties from `default.toml`, while matching `default.toml` properties remain in effect when `config.toml` leaves them unset. Default-only plugin settings for removed packages are ignored during validation, allowing the user layer to remove a default package without editing `default.toml`. `barman config show` prints the raw user file (no output when absent), while `config check`, `config view`, `config layout show`, and the running server use the merged effective configuration. CLI mutations to packages or layout create a missing `config.toml` and its parent directory with private ownership if needed, materialize the effective packages/layout into it before editing, preserve comments on unaffected entries where their TOML representation permits it, and keep `default.toml` untouched. Removing an entry removes its attached comment; converting `[[packages]]` to a mixed array of strings and inline tables may lose comments attached to converted table syntax.

```toml
packages = ["~/plugins/clock", "~/plugins/system"]

[plugins.clock]
format = "%H:%M"

[plugins.system]
show_load = true

# Explicit bar order; each item ID is package_id.item_id.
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
displays = "all"
```

Defaults are 26 points high, 8 points of horizontal padding, `#1e1e1e` background and `displays = "all"`. `displays` accepts `"all"` (one bar on every connected display; default) or `"active"` (one bar only on the active display containing the key window, using public `NSScreen.mainScreen`, with fallback to the primary display). Unknown values are rejected. Barman stays at the physical top edge of its display; macOS draws its menu bar above Barman without moving it. In `"active"` mode, switching the active display moves the bar, closes open popups, clears hover/press state, and keeps per-display item scoping such as `spaceman-workspaces` aligned with the new display. Height must be 1–512 points; padding must be at most 256 points. Colors accept `#RRGGBB` or `#RRGGBBAA`; the alpha byte is composited by AppKit and makes the window non-opaque when the bar background is translucent. Use `[style]` to set item, node, and popup appearance.

The host keeps the usual left/center/right edge and center anchors when measured group widths fit without overlap. If groups overlap or exceed usable width after horizontal padding, it assigns equal contiguous bands to non-empty groups in left/center/right order. Content is clipped to its band: an oversized item is clipped to remaining width and later items in that group are omitted. Normal placement is unchanged when groups fit. Item and row widths/heights are measured with AppKit fonts/icons. The host emits timer events and applies partial item updates live. In an explicit layout, membership and order come only from the arrays; visibility updates still hide listed items.

`packages` is the authoritative ordered list of enabled local directories and Git sources. It may be empty; the host then displays an empty bar. The host emits a `tick` event immediately after startup and roughly once per second; examples can use Lua `os.date` to render current time. Plugins that require finer elapsed-time animation can opt in by setting reserved `animation_interval_ms` under their manifest `[defaults]` (integer, 50–3,600,000 ms). Only opted-in plugins receive global `{ type = "animation" }` events at that cadence; the normal tick cadence remains unchanged. Omit the setting to disable animation events. `context.monotonic()` provides fractional monotonic seconds for computing animation progress. A click inside a rendered item sends a `click` event to its owning package. Event delivery is non-blocking and bounded per plugin (queue capacity 8). Animation submissions are coalesced so at most one animation event is queued at once; additional animation submissions are dropped until dequeue, protecting interactive-event queue capacity while a callback is busy. Other event types keep their existing queue behavior. Callback results update live item state, then redraw on the AppKit main thread. A runtime callback error is logged with the plugin ID and that plugin's items are suppressed while other packages continue. Each directory must contain `plugin.toml`. Duplicate manifest IDs are rejected. `[plugins.<manifest-id>]` is optional and passed as a TOML settings table; package manifest `[defaults]` values are overridden by the same setting keys. Do not configure settings for a package not listed.

`[layout]` is always explicit: `left`, `center`, and `right` are the complete ordered membership of the bar. Only listed items are shown, in array order; unknown or repeated references are errors; empty arrays are allowed. If `[layout]` is absent or a section is omitted, that layout is empty and the bar shows no items. An item's declared `position` is only a default used when `plugin install` creates its layout entries; it never reorders an existing layout. Plugin position updates affect data but not layout order; visibility updates still hide listed items.

Run `barman config check` to validate packages, `barman config view [--toml|--json|--yaml]` to show the stored user config (raw TOML with comments preserved by default), `barman config view --effective [--toml|--json|--yaml]` to inspect the resolved package/item declarations composed from plugins, `barman config edit` to open the user config in a terminal editor, `barman config show` (a raw-file alias), or `barman config path` to print its resolved path. Use `barman server start` to run the host. `server run` is internal foreground hosting. Startup builds a partial session: manifest, schema, initialization and layout errors are reported to stderr and host diagnostics, failed package items are suppressed, and healthy items continue to display even when Git sources are configured. Valid prepared Git pins are committed; a failure to prepare a source (for example a fetch failure) is still a startup error. A package that misses the 10-second startup result deadline is suppressed but its worker is detached, not terminated.

## Item styles

Barman items declare default typed style data; users set appearance under `[style]` in `default.toml` and/or `config.toml`. `[style]` is a selector-keyed table: each key is a selector and each value uses the same typed `Style` schema accepted by plugin item declarations (`font`, `icon`, `foreground`, `background`, `padding`, `margin`, `border`, `width`, `height`, `align`). Layout membership and order remain under `[layout]`, bar geometry remains under `[bar]`, and plugin behavior settings remain under `[plugins.<id>]`. Legacy `[bar.items]` and `[items]` sections are removed and rejected as unknown fields.

The cascade is ordered by source:

```text
built-in defaults
< plugin style declarations and plugin states
< default.toml [style]
< config.toml [style]
```

A later source layer overrides conflicting properties regardless of selector specificity; earlier layers continue to supply properties the later layer leaves unset. Within one source layer, matching selectors are ordered by specificity `(IDs, classes/attributes, types)`. At equal specificity, an unconditioned rule precedes a state-qualified rule, and simultaneous states follow the existing `hover`, `pressed`, then plugin semantic state order. Any remaining equal-specificity conflict assigning different values to the same property is a configuration error naming both selectors and the affected target. Rule order inside a TOML table is not significant.

Selectors address the existing logical target tree:

```text
bar
└─ item (root)
   ├─ content nodes: row, column, icon, text, image
   └─ popup (root)
      └─ popup content nodes
```

Selector grammar is intentionally small:

```text
selector   = compound (combinator compound)*
combinator = " " | ">"
compound   = [type] (id | class | attribute)*
```

Supported target types are `item`, `popup`, `row`, `column`, `icon`, `text`, and `image`. IDs use `#name`; classes use `.name`; attributes use `[name=value]`. Supported attributes are `plugin`, `item`, `id`, `state`, `action`, and `section`. `[action]` tests action presence; `[action=name]` tests exact action; `[state=name]` tests membership in the target's active states; `[section=left|center|right]` matches item roots placed in that bar section. IDs and classes use letters, digits, `-`, and `_`; arbitrary ID or attribute strings can be quoted, for example `[id="hello world"]`. `plugin` and `item` are available on descendants and popups from their owning item.

Every part of a compound selector is optional except that at least one type, ID, class, or attribute participates. Thus `#status` matches every target with local ID `status`, while `item#status` narrows it to item roots and `item[plugin=weather]#status` narrows it further. Matching multiple targets is normal, not an error; `[plugin=...]` is optional and used only to disambiguate or group. Plugin IDs and item IDs are also available on descendant and popup targets.

Common examples:

```toml
[style."item"]
foreground = "#cdd6f4"
background = "#1e1e2e"
padding = { left = 6, right = 6, top = 2, bottom = 2 }
margin = { right = 1 }
font = { name = "Menlo", size = 13 }

[style."#workspace-number"]
icon.font = { name = "JetBrainsMonoNF-Bold", size = 13 }

[style."item[plugin=spotify].control"]
foreground = "#a6e3a1"

[style."item[plugin=spotify][state=error]"]
foreground = "#f7768e"
icon.color = "#f7768e"

[style."item[plugin=wifi] #wifi-icon[state=online]"]
margin = { right = 5 }

[style."item[plugin=spotify]#label > popup #title"]
foreground = "#ffffff"
```

Plugins may declare optional semantic classes on items, popup roots, and content nodes using `classes = { "control", "transport" }`. Classes are style metadata only and do not affect layout, actions, states, or event dispatch. Existing stable item and node IDs work without classes; classes are useful when several targets share a reusable styling role.

`state` definitions are supplied by the host (`hover`, `pressed`) and plugins (for example `pending`, `error`, `warning`, `active`, `inactive`). Host hover/pressed states apply to the owning item root and to the deepest interactive node (a node with an `action`); pointer activation dispatches on mouse-up inside the same target. Plugins may set a semantic item or node `state`; state names must be non-empty. Plugins should keep always-on appearance in `style` and use `states` only for appearance that differs while a condition is active. A user base rule overrides plugin state defaults; a matching user state selector is needed when an appearance should differ only while that state is active.

Validated node and popup targets share the same selector model. Child nodes inherit inheritable typography, icon, and foreground values from their resolved parent before their own plugin style/states and selector rules apply; box properties such as background, padding, margin, border, radius, width, and height remain per-node. Popups inherit typography from the item root (for example foreground, font, icon font/color/size) but not the item's box defaults; popup roots and popup nodes are styled with `popup` selectors and descendants. A popup root is also a descendant of its owning `item` for selectors such as `item[plugin=spotify]#label > popup`, while `[section=...]` matches the item root only.

An ordinary item style selector overrides plugin defaults, including plugin state styles. Example: changing padding on `[style."item[plugin=spotify]"]` works without knowing which semantic state Spotify currently uses. Add a matching state rule only when a different appearance is needed while active. `hover` and `pressed` are host conditions and work without plugin declarations.

A plugin item declares style defaults and named states using the same typed style schema:

```lua
{
  id = "battery",
  text = "82%",
  icon = { kind = "sf_symbol", value = "battery.75" },
  style = {
    font = { name = "Menlo", size = 13 },
    icon = { color = "#ffcc00", font = { name = "sketchybar-app-font" }, size = 16 },
    foreground = "#ffffff",
    background = "#ffffff14",
    padding = { left = 8, right = 8, top = 4, bottom = 4 },
    border = { color = "#ffffff33", width = 1, radius = 6 },
  },
  states = {
    hover = { background = "#ffffff33" },
    warning = { foreground = "#ffcc00" },
  },
  menu = {
    { id = "refresh", title = "Refresh" },
    { separator = true },
    { id = "settings", title = "Settings", checked = false },
  },
}
```

`icon` accepts plain text (or a glyph) or `{ kind = "glyph" | "sf_symbol", value = "..." }`; the former `image` icon kind is removed and rejected — use an `image` content leaf instead. The host supplies `hover` and `pressed`; plugins may define semantic states such as `pending`, `error`, or `warning`. Item `padding` and `margin` accept a nonnegative integer for all four edges, or a table with `left`, `right`, `top`, and `bottom`. The former `{ x, y }` padding form is rejected. Unknown style and inset fields, invalid colors, font sizes, borders, menu shapes, state names, and class names are rejected with diagnostics.

Item content is a bounded recursive styled node tree: `row` and `column` containers hold `text`, `icon`, and `image` leaves. Container `gap` controls spacing and container `align` (`start`, `center`, `end`) controls cross-axis alignment. Every node may carry optional `id`, `action`, `classes`, `style`, `states`, and `state`; node IDs must be unique within a tree (popup IDs are scoped separately). Full box styles are validated on containers and leaves; leaves inherit inheritable typography/icon/foreground properties from resolved parent styles and own per-node box styles. `style.width`/`style.height` set border-box dimensions; width includes border and horizontal padding but excludes margin. `style.align` aligns root content within the item box. Content is measured and laid out recursively; when it fits it is vertically centered, and overflow is clipped deterministically at the item's right/bottom edges. Increase `[bar].height` if a widget needs more vertical space. A shared icon beside stacked text is a `row` containing an `icon` leaf and a `column` of `text` leaves. `content` updates replace the full tree; supplying `popup` in an item update replaces the complete popup declaration.

An `image` leaf requires local `source`, positive explicit `width`/`height`, and chooses `fit`: `contain` (default; fit whole image, letterbox), `cover` (fill box, center-crop), `fill` (stretch to exact box), `none` (native pixel size in logical points, centered and clipped), or `scale_down` (native size if it fits, otherwise `contain`). `template = true` opts into template tint via resolved `style.foreground` (default false, untinted). `style.border.radius` clips rounded corners. The host decodes/scales images asynchronously via public ImageIO/CoreGraphics APIs and caches rasters by source path, file length/mtime, fit, output box size, and backing scale. Initial limits are 4096 px per source/display dimension, 32 MiB source file, 64 MiB decoded image, and a 128 MiB LRU cache; missing, invalid, over-limit, or URL-like sources produce one deterministic diagnostic per key. The previous image stays visible while a valid replacement loads; file metadata changes invalidate the cache key and trigger a new load.

Popups get inheritance from the owning item root as described above. An item may declare a popup surface under plugin item data; plugin declarations use `popup = { trigger = "hover" | "click" | "right_click", placement = "below" | "above", classes = { ... }, content = { ... }, style = { ... }, states = { ... }, state = "..." }`. Users style popups with `[style."popup"]` rules and descendant selectors for popup nodes. The host owns a nonactivating, non-key panel above the bar and below the menu bar, anchors it to the item with clamping/flipping to the anchor screen's visible frame, keeps one popup active, bridges hover across a 200 ms grace period, toggles click/right-click triggers without letting hover replace click/right-click popups, delays adjacent hover replacements through the same grace, dismisses on outside clicks, reconciles open popup content/style updates, and closes it on item removal/hide, plugin failure, or successful reload. Popup content supports interactive action nodes with target/action events; native `menu` remains the fallback for items without a `right_click` popup. Popup keyboard accessibility, manual triggers, scrolling, and multiple simultaneous popups are deferred.

Item padding is inside the border. Margin is transparent space outside the item and is excluded from its click target. Adjacent margins add: `{ left = 3, right = 3 }` gives a 6-point gap between items and a 3-point margin at both group ends.

`border.radius` rounds and clips the box, including its background and any content that reaches the corners. A radius alone draws no outline. `border.color` adds a 1-point solid outline by default; `border.width = 0` disables an outline without changing the radius. A positive width needs a color. Border fields merge independently across style layers. The bar window has no border setting. Dashed outlines are not supported.

`barman config check` validates selector syntax and style values, rejects unknown types/attributes/operators and duplicate selectors after whitespace normalization, rejects equal-specificity property conflicts, and reports a warning for a selector that matches no currently declared target. Unknown selectors do not fail validation because plugin updates may introduce targets later. The host resolves selector rules before producing typed `ResolvedStyle` values; the AppKit renderer, layout engine, hit testing, and image pipeline consume those resolved styles unchanged. Existing older `[bar.items]`, `[items]`, path-based `.nodes`, and `.states.<state>.style` configuration is removed; migrate it to `[style]` selector rules.

Icon and text are rendered as separate runs with independent fonts/colors; system/user fonts and fonts bundled in package directories are resolved, with a warning and deterministic system fallback when a font is missing. Layout and hit-testing use measured AppKit text/icon widths.

## Plugin resources and cache

Trusted plugins receive `package_dir` and `cache_dir` in `init(settings, context)`; see [plugin API](plugin-api.md#assets-cache-downloads-and-audio). `package_dir` is the local package or pinned read-only Git checkout. The host creates a private mode-0700 per-plugin cache directory before running `init`, under `$XDG_CACHE_HOME/barman/<plugin-id>` when `XDG_CACHE_HOME` is absolute, otherwise `~/.cache/barman/<plugin-id>`. Unsafe package IDs, symlink or non-directory cache paths, and foreign-owned paths are rejected with diagnostics. Cache directories persist across reload, update, and plugin removal; Barman does not clean them automatically.

Plugins can bundle read-only assets in their package and write or download files into `cache_dir`, reusing cached files offline. Barman does not provide download or audio playback APIs, retries, or a sandbox; trusted plugins may spawn nonblocking commands such as `afplay`. Do not write into Git package checkouts.

## Git packages

Add a GitHub repository alongside any existing local packages:

```toml
packages = ["~/plugins/clock", "github:OWNER/REPOSITORY"]
```

Run `barman server reload` to install a newly declared Git package and apply the configuration. Foreground startup also installs a newly declared source. Barman records the resolved Git HEAD revision in `.<config-filename>.barman.lock` beside the config and stores checkouts in `.<config-filename>.barman-packages/`. Subsequent starts and reloads use that locked checkout offline; they do not automatically advance it. If the locked checkout is missing, has a different HEAD, or has detectable tracked or non-ignored untracked changes, Barman reports an error instead of silently selecting a different revision. This check is not tamper-proof. `config check` and `config view` do not install missing packages; reload or start first.

Supported Git sources use the `github:OWNER/REPOSITORY` shorthand or `git:github.com/OWNER/REPOSITORY` (an optional `.git` suffix is accepted). Both spellings use the canonical `git:github.com/OWNER/REPOSITORY` key. Older `.git`-suffixed pins and checkouts remain readable; an update migrates the pin to the canonical spelling. Conflicting legacy and canonical revisions are reported instead of silently choosing one. Sources use HTTPS and a `git` executable on `PATH`. Public repositories need no authentication. Barman invokes `git` without any external credential helper or authentication shim; private repositories are not authenticated by Barman and fail to load if Git cannot fetch them, leaving the candidate unloaded. Branch or tag selection is not supported. Git subprocesses do not inherit `GIT_*`, global or system Git configuration; configured credential helpers and URL rewrites are unavailable. The config's parent directory must be owned by the current user and not group- or world-writable. Removing a declaration and reloading hides the package; cached revisions and old lock entries are not automatically removed.

### Plugin monorepos and collections

A repository can contain multiple independently installable plugins. Declare the repository once and select plugins by manifest ID with a collection entry in `packages`:

```toml
packages = [
  "~/plugins/local",
  {
    source = "github:olisikh/barman-plugins",
    plugins = ["calendar", "spotify"],
  },
]
```

A collection `source` may be a Git repository (`github:` or `git:`) or a local directory. Each selected ID maps to the plugin directory `<source>/<id>`; that directory must contain `plugin.toml` whose manifest `id` matches the selected ID. Selection IDs are safe single path components; empty lists, duplicate selections, traversal (`..`), absolute paths, and symlink escapes outside the checkout are rejected. A missing selected plugin or manifest-ID mismatch rejects the candidate.

All selected plugins from one repository share one checkout, cache entry, and lockfile pin (`git:github.com/OWNER/REPOSITORY`). Each selected plugin still has its own manifest, settings table, layout item IDs, and plugin cache directory; install, layout selection, and removal act per plugin. `barman plugin install github:OWNER/REPOSITORY/<id>` adds or extends a collection entry rather than repeating the repository path. Removing a selected plugin removes it from that entry (and removes the entry when its last plugin is removed). Updating one plugin advances the shared repository pin and reloads all selected plugins from that repository together; `plugin check` reports one update per repository. Direct deeper single-plugin subpath declarations such as `github:OWNER/REPOSITORY/subdir/ID` remain accepted, while repository root declarations without a collection table continue to load a root `plugin.toml`.

## Config commands

```sh
barman config path
barman config show
barman config check
barman config view [--toml|--json|--yaml]

barman config layout show
barman config layout move clock.time --before calendar.date
barman config layout move clock.time --after volume.level
barman config layout move clock.time center
barman config layout select clock --widget time=center
```

All commands accept `--config PATH` or `-c PATH`. `config path`, `config show`, `config check`, and `config view` are read-only; `config edit` opens the user file directly in an editor; `config layout move` and `config layout select` use the same validated/host-coordinated publication path as plugin management.

- `config path` prints the resolved config path.
- `config show` prints the current user config file with comments intact (defaults are not expanded, and a missing user config prints nothing).
- `config check` validates configuration and packages without changing the host.
- `config view` prints the stored user config file with comments intact by default; `--json` and `--yaml` convert that stored TOML, and a missing user config is empty. With `--effective`, it executes each package's Lua entrypoint and prints the resolved package/item report composed from plugins (TOML is the default format, with JSON and YAML available).
- `config edit` opens the resolved user config in the configured terminal editor (`$VISUAL`, then `$EDITOR`, falling back to `vi`). It creates a missing config directory and private empty config file first. After editing, run `barman server reload` to validate and apply the changes; external editor changes do not participate in Barman's publication journal or locks.
- `config layout show` prints the effective ordered groups used by the bar, including inherited defaults.
- `config layout move ITEM --before ITEM` or `--after ITEM` moves an item relative to an anchor; `left`, `center`, or `right` moves it to the end of that group. Unknown, duplicate, or self-relative moves are rejected.
- `config layout select PLUGIN [--widget ITEM=SECTION ...]` replaces that plugin's layout selection; without `--widget` it removes all of that plugin's item entries while leaving the plugin installed.

## Plugin management

```sh
barman plugin install ~/plugins/clock
barman plugin install github:OWNER/REPOSITORY
barman plugin install ~/plugins/clock --widget time=right
barman plugin update                  # all declared Git plugins
barman plugin update clock            # one Git plugin
barman plugin update --verbose        # include raw git command output
barman plugin check                   # compare locked revisions with remote HEAD
barman plugin remove clock
```

All commands accept `--config PATH` or `-c PATH`. The user config may be absent; mutating commands create it and any missing parent directory (mode `0700`) when needed. An existing config must be a regular, user-owned file, not a symlink; its parent must be user-owned and not group- or world-writable. When a host is running, the path must identify the config it serves. The host validates and applies a candidate before acknowledging success. When no host is running, the CLI excludes a concurrent host start, validates the candidate and writes the config; it does not start Barman. An unreachable host holding the slot is not treated as stopped.

`install` accepts a local path or supported Git declaration. A single-component Git subpath shaped like `github:OWNER/REPOSITORY/<id>` is stored as or merged into a collection entry (`{ source = "github:OWNER/REPOSITORY", plugins = ["<id>"] }`), so the repository path appears once. It seeds missing settings from manifest defaults and the plugin's optional `config.toml`, without overwriting user values; see [plugin suggestions](plugin-api.md#suggested-seed-configuration). This happens on install only, not ordinary reload or update. Install creates or updates `[layout]` automatically: it uses the plugin's suggested layout if present, otherwise all declared items grouped by their declared `position` in declaration order, and appends those entries to the end of each group. Existing entries from other plugins keep their order. `--widget ITEM=SECTION` may be repeated to provide an exact selection and placement for the installed plugin instead of its defaults; ITEM may be a short item ID or a fully qualified ID belonging to the target plugin. Other plugins' entries are preserved.

`remove` takes the manifest ID, removes its package entry or collection selection, settings, style rules explicitly qualified with `[plugin=<id>]`, and layout references, and leaves source directories and cached checkouts intact. Shared selectors without that plugin qualifier are left untouched because they may intentionally style other plugins. Removing the last selected plugin from a collection removes that collection entry. Ambiguous widget ownership is rejected rather than removing another plugin's item. Removing the last plugin is supported. When `default.toml` is present, package/layout mutations first copy the effective packages/layout into `config.toml` so later defaults changes do not silently undo explicit user changes; settings belonging only to the defaults layer are ignored once their package is removed.

`plugin check` is read-only: it queries the remote HEAD for each declared Git plugin, compares it with the pinned lockfile revision, and lists available updates with a hint to run `barman plugin update` or `barman plugin update <plugin-id>`. It does not modify the config, package cache, or lockfile, and it does not run automatically in the background. Local packages are ignored; network or Git errors are reported normally.

`plugin update` prints progress while it runs, both when the host is stopped and when the active host performs the reload. Progress reports each Git source (including how many selected plugins it serves), revision changes or up-to-date results, validation, and publication. Pass `--verbose` to include each git command and its captured stdout/stderr output; `--verbose` is only supported for `plugin update`.

When no user `config.toml` exists, mutating plugin commands including `plugin update` create an empty private `config.toml` while leaving `default.toml` as the baseline, so the managed user file exists for later CLI edits.

`config layout select` replaces the target plugin's explicit selection with the supplied `--widget` placements; with no `--widget`, all of its layout entries are removed. `config layout move` changes order explicitly and preserves all other entries. Invalid widget IDs, duplicates, malformed suggestions and invalid candidates are rejected before publication. Plugin `update` never silently reorders layout; new unplaced items are unreported until selected, and a removed item still referenced by `[layout]` rejects validation until the user updates the layout.

`update` without an ID fetches the latest remote HEAD for every declared Git source. Declarations that resolve to the same repository—such as collection entries or separate subpaths from one monorepo—share one canonical checkout and lock pin, so the sweep resolves and checks out that source once and refreshes all of its selected plugins together. During preparation, missing plugin paths inside an old locked checkout are tolerated when that repository is about to be refreshed, allowing a repository layout migration to update from an old pin; the newly fetched checkout must still contain every selected plugin and pass validation before publication. It stages the whole sweep, validates each updated plugin and publishes all new pins together. A plugin that was already broken before the sweep does not block updating other plugins, but every updated package must load without a package error and the candidate must not add new diagnostics; otherwise the sweep is rejected and the previous pins and active bar remain in use. This lets `barman plugin update` recover a pinned plugin whose manifest or declarations broke after an upstream fix. Local packages are not fetched or modified, but they are reloaded with the rest of the candidate. With no Git packages, the command still reloads local packages without creating or changing a package lockfile and may leave unrelated existing failures reported. User settings and cached old revisions are retained.

`update ID` performs the same staged validation for one Git plugin; a local plugin ID is rejected. If a direct package’s old `plugin.toml` cannot be parsed, its ID cannot be determined from that manifest; use `barman plugin update` without an ID to refresh all Git packages in that recovery case (collection selections remain identifiable using their configured plugin ID). A sweep has a 38-second candidate-preparation budget, including Git commands; slow or numerous sources can exceed it and reject the sweep before publication. Filesystem operations and plugin native calls cannot always be forcibly interrupted. After publication is authorized, a lost response still means the outcome is unknown.

A private intent journal supports recovery if config/lock publication is interrupted. Barman attempts recovery before reading; it refuses to overwrite a conflicting external edit. A lost response or a failure after publication begins can mean **outcome unknown**: inspect the config, lock and host state before retrying. Config and lock are not atomically visible as a pair to external editors, which do not take Barman's lock.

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

`server start` **does not require installation**. If no LaunchAgent plist exists, it starts a detached foreground-host child for the current session, using the default config or `--config`; this is not enabled at login. If a plist exists, `start` bootstraps it into the current `gui/UID` domain. If a direct host is already running while an installed plist is unloaded, `start` refuses to create a duplicate and suggests `server restart` to hand over to launchd. `server install` writes the plist only; `server start` loads it. `server restart` unloads/reloads the LaunchAgent when installed, or restarts the direct host otherwise. `server stop` unloads a loaded LaunchAgent (preventing KeepAlive respawn) and waits within a bounded deadline for launchd to report it unloaded and the runtime lock to release, or sends stop over IPC to a directly started host. The next start removes a stale same-user socket left by an abrupt launchd stop.

`server status` reports LaunchAgent installed/loaded/running state separately from whether the Barman host answers IPC. When the host responds, it also reports `host_state` (`starting`, `running`, or `degraded`), `diagnostics`, and whether the running host has errors. Large status snapshots include omitted counts. Start succeeds only once the expected process reports `running` or `degraded` after AppKit setup. Launchctl errors other than the normal not-loaded result are returned to the caller. Commands execute `/bin/launchctl` with argument arrays, not through a shell.

`server plugins` reports each active plugin's `running`/`failed` state and includes startup-failed packages as `failed` entries; a package whose manifest could not be read is identified by its configured path. `server reload` reads the same config path used to start the host and remains all-or-nothing: any package or layout error leaves the active window, config and plugin set untouched. In contrast, initial startup and `plugin update` can maintain a degraded host with reported errors so plugin management and recovery stay available. Startup cannot resolve a package whose source preparation or Git fetch fails before inspection, so that case still rejects startup rather than showing a degraded session; `install`, `select`, and `layout move` also remain strict candidate operations. On a successful manual reload, AppKit swaps state and drops old handles nonblocking. Dropping handles does not kill a callback blocked in native code. Candidate preparation has a 45-second deadline; a late candidate is discarded before it can publish. After publication is authorized, the host waits for it off the AppKit thread before swapping the session. A client timeout or lost response at that stage means the outcome is unknown, not necessarily that the reload failed. The runtime endpoint is `~/.config/barman/run/barman.sock` in a mode-0700 directory, and the socket is mode 0600. The host uses a persistent flock, version-1 JSON length-prefixed frames capped at 4096 bytes, macOS `getpeereid` UID verification, and bounded I/O deadlines.

The LaunchAgent path is `~/Library/LaunchAgents/com.barman.agent.plist` by default (or an explicit `--plist`). Existing parent permissions are left untouched; missing directories are created individually with private permissions. Plists are staged mode 0600, synced and atomically renamed. Symlink/non-user targets are rejected and failures before rename preserve the old file. The plist launches `barman server run --config ABSOLUTE_PATH`, sets `RunAtLoad=true` and `KeepAlive=false`, and sends stdout/stderr to `~/Library/Logs/Barman/barman.log`. The plist was installed, exercised through the `server` commands, and confirmed by a real logout/login: Barman started automatically and remained functional.

Package code executes with the user's privileges during `config check`, `config view`, host startup, and reload. Trust every configured package.
