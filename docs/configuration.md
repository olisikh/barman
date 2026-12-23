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

`packages` is the authoritative ordered list of enabled local directories and Git sources. It may be empty; the host then displays an empty bar. The `run` command emits a `tick` event immediately after startup and roughly once per second; examples can use Lua `os.date` to render current time. A click inside a rendered item sends a `click` event to its owning package. Event delivery is non-blocking and bounded per plugin: if its one-slot event queue is occupied, the host skips that tick for that plugin rather than blocking the UI or accumulating work. Callback results update live item state, then redraw on the AppKit main thread. A runtime callback error is logged with the plugin ID and that plugin's items are suppressed while other packages continue. Each directory must contain `plugin.toml`. Duplicate manifest IDs are rejected. `[plugins.<manifest-id>]` is optional and passed as a TOML settings table; package manifest `[defaults]` values are overridden by the same setting keys. Do not configure settings for a package not listed.

If `[layout]` is absent, visible items are grouped by each item's declared `position` in left/center/right order; within each group, package list order and item declaration order are retained. The headless inspect result is a flattened list in that order. If `[layout]` exists, only listed items are shown, in left/center/right array order. Unknown or repeated references are errors. Empty group arrays are allowed.

Run `barman check` to validate packages, `barman inspect [--json]` to show resolved declarations, or `barman run` / `barman server run` to open the native macOS bar. `run` claims the user's host lock before executing Lua. With only local packages, startup reports package errors, suppresses failed packages and continues with healthy ones. If any Git source is configured, startup rejects the whole candidate on a package or layout error before publishing its lockfile. Foreground run is macOS-only. A package that misses the two-second startup result deadline is suppressed but its worker is detached, not terminated.

## Git packages

Add a GitHub repository alongside any existing local packages:

```toml
packages = ["~/plugins/clock", "git:github.com/OWNER/REPOSITORY"]
```

Run `barman server reload` to install a newly declared Git package and apply the configuration. Foreground startup also installs a newly declared source. Barman records the resolved Git HEAD revision in `.<config-filename>.barman.lock` beside the config and stores checkouts in `.<config-filename>.barman-packages/`. Subsequent starts and reloads use that locked checkout offline; they do not automatically advance it. If the locked checkout is missing, has a different HEAD, or has detectable tracked or non-ignored untracked changes, Barman reports an error instead of silently selecting a different revision. This check is not tamper-proof. `check` and `inspect` do not install missing packages; reload or start first.

Supported Git sources use `git:github.com/OWNER/REPOSITORY` (an optional `.git` suffix is accepted), HTTPS and a `git` executable on `PATH`. Public repositories need no authentication; private repositories require an authenticated [GitHub CLI](https://cli.github.com/) (`gh auth login`) with access to the repository. Barman configures `gh auth git-credential` as a credential helper scoped only to `https://github.com`; tokens are not placed in URLs, configuration, the lockfile or cached checkouts. If `gh` is unavailable or unauthenticated, a private source fails and no candidate is published. Branch or tag selection is not supported. Git subprocesses do not inherit `GIT_*`, global or system Git configuration; other configured credential helpers and URL rewrites are unavailable. The config's parent directory must be owned by the current user and not group- or world-writable. Removing a declaration and reloading hides the package; cached revisions and old lock entries are not automatically removed.

## Plugin management

```sh
barman plugin add ~/plugins/clock
barman plugin add git:github.com/OWNER/REPOSITORY --suggested-layout --explicit-layout
barman plugin add ~/plugins/clock --widget time=right --explicit-layout
barman plugin widgets clock --widget time=center
barman plugin update                  # all declared Git plugins
barman plugin update clock            # one Git plugin
barman plugin remove clock
```

All commands accept `--config PATH` or `-c PATH`. The config must already exist and be a regular, user-owned file, not a symlink; its parent must be user-owned and not group- or world-writable. When a host is running, the path must identify the config it serves. The host validates and applies a candidate before acknowledging success. When no host is running, the CLI excludes a concurrent host start, validates the candidate and writes the config; it does not start Barman. An unreachable host holding the slot is not treated as stopped.

`add` accepts a local path or supported Git declaration. It seeds missing settings from manifest defaults and the plugin's optional `config.toml`, without overwriting user values; see [plugin suggestions](plugin-api.md#suggested-seed-configuration). This happens on add only, not ordinary reload or update. Removal takes the manifest ID, removes its package entry, settings and layout references, and leaves source directories and cached checkouts intact. Ambiguous widget ownership is rejected rather than removing another plugin's item. Removing the last plugin is supported.

`--widget ITEM=SECTION` may be repeated on `add` or `widgets`; SECTION is `left`, `center` or `right`, and ITEM may be a short item ID or a fully qualified ID belonging to the target plugin. `widgets` **replaces the target plugin's entire explicit selection**; with no `--widget`, it hides all of that plugin's items. Other plugins' selected items are preserved. `add --suggested-layout` opts into positions from the plugin's suggestion file; it may be combined with `--widget` for additional, nonduplicate items. Without selection options, add leaves layout membership unchanged: an implicit layout shows declared visible items, while an explicit layout hides newly added items unless already listed.

Creating an explicit layout from an implicit one requires `--explicit-layout`. This freezes other plugins' currently visible declarations into explicit positions; future items and dynamic position changes will no longer be reflected automatically. The option is unnecessary when `[layout]` already exists. Invalid widget IDs, duplicates, malformed suggestions and invalid candidates are rejected before publication.

`update` without an ID fetches the latest remote HEAD for every declared Git plugin. It stages the whole sweep, validates one complete candidate and publishes all new pins together; the running host then swaps to the new bar. If any fetch, plugin ID, initialization or layout check fails, the whole sweep is rejected and the previous pins and active bar remain in use. Local packages are not fetched or modified, but they are reloaded with the rest of the candidate. With no Git packages, the command still reloads local packages without creating or changing a package lockfile. User settings and cached old revisions are retained.

`update ID` performs the same staged validation for one Git plugin; a local plugin ID is rejected. A sweep has a 38-second candidate-preparation budget, including Git commands; slow or numerous sources can exceed it and reject the sweep before publication. Filesystem operations and plugin native calls cannot always be forcibly interrupted. After publication is authorized, a lost response still means the outcome is unknown.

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

`server start` **does not require installation**. If no LaunchAgent plist exists, it starts a detached foreground-host child for the current session, using the default config or `--config`; this is not enabled at login. If a plist exists, `start` bootstraps it into the current `gui/UID` domain. If a direct host is already running while an installed plist is unloaded, `start` refuses to create a duplicate and suggests `server restart` to hand over to launchd. `server install` writes the plist only; `server start` loads it. `server restart` unloads/reloads the LaunchAgent when installed, or restarts the direct host otherwise. `server stop` unloads a loaded LaunchAgent (preventing KeepAlive respawn) and waits within a bounded deadline for launchd to report it unloaded and the runtime lock to release, or sends stop over IPC to a directly started host. The next start removes a stale same-user socket left by an abrupt launchd stop. `server run` is the foreground form.

`server status` reports LaunchAgent installed/loaded/running state separately from whether the Barman host answers IPC. Launchctl errors other than the normal not-loaded result are returned to the caller. Commands execute `/bin/launchctl` with argument arrays, not through a shell.

`server plugins` reports each active plugin's current `running`/`failed` state; `server reload` reads the same config path used to start the host. Candidate loading runs off AppKit and is all-or-nothing: any package or layout error leaves the active window, config and plugin set untouched. On success, AppKit swaps state and drops old handles nonblocking. Dropping handles does not kill a callback blocked in native code. Candidate preparation has a 45-second deadline; a late candidate is discarded before it can publish. After publication is authorized, the host waits for it off the AppKit thread before swapping the session. A client timeout or lost response at that stage means the outcome is unknown, not necessarily that the reload failed. The runtime endpoint is `~/.config/barman/run/barman.sock` in a mode-0700 directory, and the socket is mode 0600. The host uses a persistent flock, version-1 JSON length-prefixed frames capped at 4096 bytes, macOS `getpeereid` UID verification, and bounded I/O deadlines.

The LaunchAgent path is `~/Library/LaunchAgents/com.barman.agent.plist` by default (or an explicit `--plist`). Existing parent permissions are left untouched; missing directories are created individually with private permissions. Plists are staged mode 0600, synced and atomically renamed. Symlink/non-user targets are rejected and failures before rename preserve the old file. The plist launches `barman run --config ABSOLUTE_PATH`, sets `RunAtLoad=true` and `KeepAlive=false`, and sends stdout/stderr to `~/Library/Logs/Barman/barman.log`. The plist was installed, exercised through the `server` commands, and confirmed by a real logout/login: Barman started automatically and remained functional.

Package code executes with the user's privileges during `check`, `inspect`, `run`, and reload. Trust every configured package.
