# Roadmap to MVP

This roadmap records the proposed sequence, not a commitment to full SketchyBar parity. Barman is pre-alpha: API, configuration, and CLI compatibility are not preserved, and changes are made in place without version bumps or compatibility layers. Update the status and acceptance evidence as work lands; record durable implementation discoveries in [learnings](learnings.md) and decisions in [architecture](architecture.md).

**MVP goal:** A usable Rust macOS bar that displays useful, updating Lua-package items, starts reliably, and can be configured, inspected and reloaded without rebuilding. The exact system events, example packages and multi-display behavior required for daily use remain to be decided.

## 1. Headless plugin foundation — complete

A Rust workspace loads trusted local Lua packages, resolves items and layouts, and offers the `config check` and `config view` commands (originally `check` and `inspect`). Failed plugins are reported and their items suppressed while healthy packages continue.

**Evidence:** workspace tests and CLI integration tests; the `pulse` example under `examples/plugins/pulse/`; [performance fixture](performance.md). See the [docs index](README.md) for current verification and limitations.

## 2. First visible bar — complete

- Reviewed and documented SketchyBar's GPLv3 identity, SLS/CGS use, NSScreen use and bar configuration docs. Barman uses independent Rust code with public AppKit APIs; no SketchyBar code or private SkyLight/SLS API was copied.
- Added a foreground host entry point (launched through `barman server start`) with a native primary-screen AppKit window created on the main thread. Plugin workers remain alive while the event loop runs.
- Renders initial icon/text items in left, center and right groups. Explicit TOML layout groups override declared positions and preserve group order. Failed plugins remain suppressed while healthy plugins render.
- Added validated height, padding, background/foreground color settings and focused tests.

**Evidence:** `cargo fmt --all -- --check`, all 26 workspace tests and warning-denied Clippy passed. Regression tests cover alpha-aware window opacity and non-overlapping overflow bands/item clipping. Ran Barman with a temporary config while the existing SketchyBar process was still running; a screen capture showed the Barman bar and example clock item. The temporary capture was removed after inspection. This is initial visual proof only, not a responsive or parity test.

## 3. Live plugins and interaction — complete

- The AppKit host emits string event `tick` immediately and about once per second, plus routes left-clicks on rendered items to the owning plugin as `click`. The clock example displays local time with `os.date`; `pulse` increments a click counter.
- Each plugin owns its Lua worker. Event delivery is non-blocking through a shared bounded queue (capacity 8); busy plugins skip events rather than blocking AppKit or growing an unbounded event backlog. Animation events are separately coalesced to at most one queued event per plugin so they cannot fill the queue ahead of interactive events. A coalescing result slot bounds pending UI updates; successive partial updates merge by item and field (latest supplied value wins) before merging into complete item snapshots.
- The UI polls and applies results on the AppKit thread. Layout membership and order are always explicit and authoritative; visibility updates hide listed items. Callback errors are logged with package IDs and that package's items are suppressed. Startup results time out after 10 seconds; the worker is detached, not terminated. Blocking native calls cannot be interrupted or sandboxed.
- **Verified locally:** formatting, workspace tests, warning-denied Clippy, and CLI `config check` / `config view --json` (originally `check` / `inspect --json`) with both examples passed using `/tmp/barman-m3-target`. Unit tests cover click hit-testing/routing, click-string callback updates, bounded asynchronous delivery, partial-update coalescing, and healthy-worker progress alongside a callback failure.
- **Visual evidence:** launched candidate PID 43289 from `/tmp/barman-m3-target` with a temporary clock+pulse config; the top-edge bar and both items were visible, a CoreGraphics click changed pulse to `clicks 1`, and the clock advanced. Temporary screenshots were inspected and deleted; none are retained. Stopped only candidate PID 43289. Existing trial PID 72698 remained running throughout. After ownership cleanup, reran the clock+click candidate; a temporary bar-only capture showed the clock and `clicks 1` after redraw, then the capture was deleted. A separate 60-second clock-only candidate sampled RSS 12 times at 5-second intervals (49,024 KiB initial, 49,120 KiB max, 42,752 KiB final), with no monotonic growth. This process-RSS observation is not a heap-level leak proof.

**Acceptance verified:** the clock updates automatically, a second example responds to a routed click, and a failing plugin does not interrupt a healthy worker or AppKit polling. The candidate visual run and click were verified without stopping or replacing PID 72698.

## 4. Daemon and operations — complete

Implemented in the current checkout:

- A single per-user GUI host uses a private `~/.config/barman/run` directory, an OS `flock` lock and a mode-0600 Unix socket. A duplicate host is refused before Lua executes. Stale endpoint cleanup is only attempted under the lock and only for a same-user socket; the lock file is never removed as stale state.
- A small version-1 JSON request protocol uses bounded 4-byte length-prefixed frames, read/write deadlines and macOS `getpeereid` UID verification. IPC commands are `status`, `plugins`, `reload` and `stop`; AppKit polls commands on its existing main-thread loop.
- Reload builds a candidate on a worker thread and rejects any config, layout, manifest or plugin-load error. Only a fully successful candidate swaps on the AppKit thread. A rejected candidate leaves current config, items, plugins and window intact. At the 45-second deadline, candidate results are retired and cannot commit; while an abandoned loader remains active, retries are rejected. `load_parallel` separately caps outstanding timed-out startup workers at 16 across reload attempts. Old plugin handles retire nonblocking; blocked Lua/native workers are not killed.
- `barman server install` writes a plist with absolute escaped executable/config paths, logs under `~/Library/Logs/Barman`, `RunAtLoad=true` and `KeepAlive=false`; it does not bootstrap launchd. Existing caller-selected parent permissions are untouched; same-directory mode-0600 staging, file fsync and atomic replacement protect the plist. `barman server start` without an installed plist starts a detached direct host for this session; with a plist it loads the LaunchAgent. `server status` distinguishes installed/loaded/running LaunchAgent state from host IPC responsiveness. `server plugins` and `server reload` expose host IPC through the server namespace. Restart and stop manage either mode.
- Tests use a fake launchctl executor for install/start/status/restart/stop ordering, unloaded/running distinctions, and failure reporting. Additional tests cover parent mode preservation, original-plist preservation on pre-replace failure, and symlink refusal. Start waits for launchd's reported PID to match the host PID reported by IPC; restart waits for the old host lock to be released before bootstrapping and then verifies readiness.
- Tests exercise duplicate lock acquisition, status/plugins, failed/successful IPC reload acknowledgements, stop/restart, request frame rejection, current-user peer authentication, socket mode and plist escaping/no-KeepAlive generation. A pure staged-candidate test accepts a complete package set and rejects an unsupported plugin API.
- **Verified locally:** `cargo fmt --all`, workspace tests (54 passed), and warning-denied workspace Clippy passed with `CARGO_TARGET_DIR=/tmp/barman-m4-target`. Added regression tests prove an IPC reload waiting for UI completion does not prevent a later stop from being accepted; a stuck timed-out loader prevents repeated retries from spawning more loaders, exact-deadline results expire, and late results cannot commit; repeated plugin startup timeouts are capped at 16 outstanding worker calls; LaunchAgent start rejects readiness without matching IPC PID; and restart waits for lock release before bootstrap and reports readiness failures. Tests use isolated temporary runtime/config paths and fake launchctl calls. Earlier evidence from a separate temporary-HOME AppKit candidate showed status/plugins, invalid/valid reload behavior, and stop; a direct-mode `barman server start/status/stop` test also passed. `block 0.1.6` still emits Cargo's future-incompatibility notice.

**Installed and accepted:** `~/.local/bin/barman` and a persistent `~/.config/barman/config.toml` enable the clock and pulse examples. `barman server install --config ~/.config/barman/config.toml` generated a valid, mode-protected plist at `~/Library/LaunchAgents/com.barman.agent.plist`; `barman server start` loaded it into the GUI domain and verified readiness. `server status`, `server plugins`, `server reload`, `server restart` (new PID), and `server stop` then `start` were exercised against the real launchd service; after start a CoreGraphics check found the on-screen Barman window, and `server stop` now waits for launchd's asynchronous unload and lock release instead of reporting a false failure. The user then logged out and back in; Barman started automatically and continued to work.

**Done when:** Barman starts at login, runs persistently, and can be inspected and reconfigured without restarting the computer.

## 5. Pi-like package installation — complete

- Support local and Git package declarations, automatic installation on reload, revision pinning and offline startup.
- Provide formatting-preserving add/remove changesets, plugin-provided settings seeds, explicit widget selection and staged Git updates. Preserve unrelated config, sources and cached checkouts.
- `[layout]` is always explicit and authoritative: listed items appear in array order, absent sections are empty, and plugin `position` is only a default used when `plugin install` appends entries. `config layout move` and `config layout select` manage order and membership.

**Done when:** a user can declare a Git-hosted Lua package, reload to install it, restart offline at the same revision, install/remove it through the CLI with optional widget placement, and update it without losing a working installation on failure. Verify seeded and overridden configuration, explicit layout ordering/selection, unrelated config preservation, and failure/timeout recovery.

**Status:** the CLI operations and their validation/publication path are implemented, including a single-candidate update-all sweep, always-explicit layout management, and the `barman config` command namespace; see [configuration](configuration.md). Barman invokes Git directly with a sanitized environment and supplies no credential helper; private sources that Git cannot fetch fail without loading. Hosted acceptance testing used the private `olisikh/clock.barman` repository during development before the injected credential-helper path was removed.

**Evidence:** isolated temporary-HOME AppKit hosts exercised local add/removal, seeded settings, a rejected wrong-config request, overlapping dotted plugin IDs, removing the final plugin, and widget placement with explicit opt-in. Against the private hosted `olisikh/clock.barman` repository, an isolated host installed the plugin from a Git declaration on reload, seeded settings while preserving user overrides and comments, changed widget placement, pulled two successive commits through single-plugin and update-all sweeps, restarted with network access blocked at the pinned revision, and removed the plugin offline while retaining its cached checkout. That private hosted path used a temporary injected credential helper, which has since been removed; Barman now relies only on sanitized Git and rejects private sources it cannot fetch without invoking a helper or changing the active configuration. Earlier tests against local bare remotes covered update-all, rejection and rollback, mixed local/Git packages, and restarts at prior good pins. The installed release binary was exercised against the real user configuration and a direct host with local and hosted-pinned plugin state; no user LaunchAgent was installed.

The workspace suite passed 122 tests, formatting, warning-denied Clippy and `git diff --check` passed. Tests exercise recursive seed precedence, user override preservation, TOML comments, staged Git update and rejection, explicit layout install/select/move, concurrent reader/writer ordering, injected publication failures and journal recovery, external-edit conflict detection, candidate deadline handling, absence of credential-helper injection and unknown IPC responses. A fresh CLI process recovered a simulated interrupted journal and refused a conflicting external edit; an isolated host rejected an actual Git-subprocess deadline while retaining its config and active plugin. Actual process/power loss, a real network outage, and a real 45-second host timeout were not exercised. Cargo reports the existing `block 0.1.6` future-incompatibility notice. See [learnings](learnings.md#milestone-5-package-installation-complete) for limitations.

**Remaining limits:** external edits do not participate in Barman's package lock and can race the final snapshot check; config and lock are not atomically visible as a pair to external readers. A lost response after dispatch can leave the outcome unknown. Git subprocesses have deadlines, not hard guarantees against kernel-level hangs. Barman supplies no authentication for private Git sources; they load only when the sanitized Git invocation can fetch them. Alternate Git sources, branch or tag selection and cache cleanup are not implemented. See [architecture](architecture.md#minimal-git-package-slice).

<a id="milestone-6-widget-styling-and-interaction"></a>

## 6. Widget styling and interaction — complete

Design direction is recorded in [ADR 0001](adr/0001-widget-styling-and-interaction.md). Appearance belongs to the end user: plugins declare content, behavior, and default item styles; a host theme and per-item/state overrides control final presentation. The host translates a typed style model into public AppKit views, and Lua keeps behavior on plugin workers without receiving AppKit objects.

**Scope:** user-owned themes and overrides; typed item style and named states; custom fonts and icon glyph/ligature rendering (including `sketchybar-app-font`); stable item views with measured layout; hover/pressed states; typed per-item handlers and events; declarative context menus; in-place contract updates with no compatibility layer or API-version bump.

**Not in scope:** arbitrary CSS/WebKit, full SketchyBar parity, private SkyLight/SLS APIs, plugin-specific styling option systems as the primary user surface, copying SketchyBar source, and dynamic plugin-computed menus (deferred unless a real widget requires them).

**Status:** core style/theme/item/menu model, structured plugin events and handlers, theme/per-item/state overrides, stable keyed AppKit views, measured text/icons, custom fonts/icon glyphs/SF Symbols, package font registration, host-managed hover/pressed states, and declarative `NSMenu` context menus are implemented. The renderer now uses `objc2`/`objc2-app-kit` bindings; see the migration validation under milestone 10. Live synthetic CGEvent verification passed for hover, click, and context-menu action dispatch, and a styled Catppuccin-host smoke rendered the expected fonts, app-font icons, spacing, and pills.

**Done when:** a user theme changes fonts, colors, item padding, and spacing between items uniformly; per-item and per-state overrides win; plugins can declare validated styles, states, menus, and handlers; custom icon fonts and SF Symbols render correctly with clear fallback diagnostics; hover, click, and menu actions reach plugin workers without blocking AppKit; layout and hitboxes use measured text; existing plugins/examples are updated to the new contract; and reload/partial updates remain correct. **Evidence:** 122 workspace tests pass (including style cascade, invalid style diagnostics, structured event/handler dispatch, layout spacing/clipping/hit-testing, nil handler results, and existing package tests); formatting and warning-denied Clippy pass. An isolated styled plugin host started with theme/font/SF-Symbol/menu data without errors. Synthetic pointer events verified hover enter, left click, and context-menu selection (`menu_action`) reaching Lua handlers; a live Catppuccin/JetBrains Mono Nerd Font/sketchybar-app-font host was visually captured and inspected.

### Work units

- **6.1 Core style, theme, and item contract model** — Add pure, AppKit-free types and validation in `barman-core` for style, font/icon descriptors, states, menus, item declarations, theme defaults, per-item/state overrides, and cascade resolution. Define partial style update and state composition semantics. Acceptance: headless tests cover valid/invalid colors, fonts, dimensions, padding, menu data, precedence, and overlapping states. Depends on: none.
- **6.2 Plugin item, handler, and event contract** — Extend the Lua runtime to parse validated item styles/states/menus and per-item handler tables, emit structured events, and dispatch only to declared handlers. Replace the current string-event contract in place; do not bump the API version or add a compatibility adapter. Acceptance: tests for the updated declarations, malformed input rejection, handler capability routing, event payloads, and updated bundled plugins/examples. Depends on: 6.1.
- **6.3 User theme and override configuration** — Load the selected user theme and per-qualified-item/state style overrides through the existing configuration/reload path; validate references and report diagnostics. Initial storage is dedicated sections in the user config; separate `theme.toml` remains deferred with the same schema. Acceptance: a theme changes all items, per-item/state overrides win, invalid values/IDs are diagnosed, and unrelated config comments/values survive reload. Depends on: 6.1.
- **6.4 AppKit binding readiness** — Migrated the renderer from `cocoa`/`objc` to `objc2`/`objc2-app-kit` with typed retained objects, main-thread markers, and an `objc2`-defined menu target; `cocoa` and `objc` are removed as direct dependencies. Implementation and validation are recorded under milestone 10. Depends on: none.
- **6.5 Stable item views and measured layout** — Replace per-redraw label construction with keyed persistent item views using attributed text and measured widths; apply background, border, corner radius, padding, theme item spacing, and clipping using actual metrics; keep hit-testing aligned with rendered geometry. Acceptance: geometry/layout tests and isolated live rendering prove measured positioning, clipping, and click hitboxes across updates. Depends on: 6.1, 6.4.
- **6.6 Font registry and icon rendering** — Implemented system/user/package font resolution, CoreText registration for packaged fonts, deterministic fallback/diagnostics, separate icon and label runs, font glyph/ligature icons (including `sketchybar-app-font`), and SF Symbols. Visual host smoke confirmed `sketchybar-app-font` ligature icons, a system/nerd font, and SF Symbol rendering. Depends on: 6.5 (and 6.1).
- **6.7 Hover, pressed, pointer events, and handler dispatch** — Add tracking areas and host-applied hover/pressed states; add priority interaction events for click/right-click/hover handlers while keeping ticks coalescible and droppable; ensure dispatch stays off the AppKit thread and partial updates apply safely. Acceptance: tests prove hover state without Lua, handler dispatch payloads, click survival under tick load, and reload behavior. Depends on: 6.2, 6.5.
- **6.8 Declarative context menus** — Translate item menu snapshots into `NSMenu` with separators and disabled/checked state; send `menu_action` to plugin workers and apply resulting updates; validate malformed menus. Acceptance: unit tests plus an isolated live smoke selecting a menu action and observing plugin-driven state. Depends on: 6.2, 6.5, 6.7.
- **6.9 End-to-end styling integration, docs, and verification** — Integrate the theme/cascade with the renderer, update plugin/config/API docs and examples, resolve open ADR details, run visual and host lifecycle checks, and measure redraw/startup impact. Acceptance: end-to-end theme, custom font/icon, hover, click, menu, reload, and updated plugin/example checks pass; milestone acceptance above is evidenced.

<a id="milestone-7-multiline-rows"></a>

## 7. Multi-line rows — complete

This milestone adds arbitrary multi-row item content. It unblocks multi-line widgets such as Wi-Fi rates and CPU/memory stats. Plugin resources/cache/audio support is a separate following milestone, and existing right-click context menus remain unchanged; new menu triggers and custom dropdown/popup panels are explicitly deferred.

**Scope**

- Arbitrary vertical rows inside one item, each with independent icon, text, style, alignment, and optional width.
- Measured row layout for any row count, with deterministic clipping inside the bar height.
- Row support through the core model, plugin runtime, AppKit renderer, configuration/inspection output, tests, and documentation.

**Status:** implemented. `barman-core` now has typed `Row`/`RowStyle`/`TextAlign`, mutual-exclusivity and mode-locked update validation, row style inheritance, width/align/row-gap style fields, and AppKit-free row stacking/clipping geometry. `barman-plugin` parses validated row declarations, serializes rows for inspection, replaces full row lists in updates, and rejects mixed/flat/rows updates. The AppKit renderer keeps stable keyed row views under each item, measures every row with AppKit fonts/icons, centers or clips the stack deterministically, and preserves item-level hover/click/menu hit-testing. Documentation and config-view serialization cover rows.

**Validation:** 131 workspace tests pass (core row validation/style/geometry incl. 3+ rows and overflow clipping; plugin row declaration/update rejection; renderer update replacement; config view TOML/JSON serialization). Formatting and warning-denied Clippy pass (`only existing block 0.1.6 future-incompat notice`). An isolated debug host with a three-row fixture rendered left/center/right aligned rows at 60-point bar height without errors and clipped the bottom row deterministically at 44-point height; a flat-item host smoke also started cleanly. No specific SketchyBar widget was ported in this milestone.

**Not in scope**

- Plugin resource/cache context, downloads, and audio workflows (milestone 8).
- New context-menu triggers (left-click/hover), nested or dynamic menus, and custom popup/dropdown panels. Those are recorded under future interaction work below.
- Porting specific SketchyBar widgets (Wi-Fi, CPU/memory, CodexBar, Pomodoro); those are follow-up work after rows and cache exist. Pomodoro additionally needs popup/menu support.

### Item row contract

An item may declare `rows` instead of flat `text`/`icon`:

```lua
{
  id = "cpu_memory",
  rows = {
    {
      icon = { kind = "glyph", value = "" },
      text = "73.5%",
      style = { foreground = "#f9e2af", font = { name = "JetBrainsMonoNF-Bold", size = 10 } },
    },
    {
      icon = { kind = "glyph", value = "󰘚" },
      text = "77.2%",
      style = { foreground = "#fab387", font = { name = "JetBrainsMonoNF-Bold", size = 10 } },
    },
  },
  style = {
    width = 58,
    align = "left",
    row_gap = 0,
    padding = { left = 6, right = 6, top = 2, bottom = 2 },
  },
}
```

Expected semantics:

- `rows` is an ordered array of any length. Each row has `icon`, `text`, and optional `style` overriding the item's resolved style for that row (font, icon color/font/size, foreground). Rows inherit item defaults, theme values, and per-item overrides unless the row explicitly sets a property.
- `rows` and flat `text`/`icon` are mutually exclusive in declarations and updates; validation rejects combining them. Existing single-line items are unchanged.
- New style fields: optional outer `width` (points, including horizontal padding), `align` (`left`, `center`, `right`; default left), and `row_gap` (points between rows; default 0). Per-row `align` overrides item alignment. Width defaults to the measured widest row plus horizontal padding.
- Rows are measured with AppKit fonts/icons and stacked vertically. The item's background/padding wraps the full stack; content is centered vertically in the available item height. If rows exceed available bar height, rows are clipped deterministically from the bottom; no content may draw outside the item/bar bounds. Users can increase `bar.height` for more rows.
- An `ItemUpdate.rows` replaces the full row list; partial row updates and per-row user style overrides are deferred. Updates to `rows` and flat content remain mutually exclusive. `config view`/inspection output includes rows.
- Hover/pressed/menu/click hit-testing remains item-level; per-row handlers are not required.

### Work units

- **7.1 Core row contract and style/layout model** — Add AppKit-free row types, validation, row style inheritance, item width/alignment/row-gap fields, measurement abstraction, and update semantics in `barman-core`. Acceptance: headless tests cover arbitrary row counts (including 3+ rows), style inheritance, mutual exclusivity, width/alignment, clipping rules, invalid shapes, and row replacement. Depends on: none.
- **7.2 Plugin runtime row support** — Parse and validate `rows` in Lua declarations and updates, preserve existing flat items, and serialize rows in inspection output. Acceptance: plugin tests cover declaration/update validation, arbitrary rows, and unchanged single-row plugins. Depends on: 7.1.
- **7.3 AppKit measured multi-row renderer** — Render arbitrary rows with stable keyed item/row views, measured row heights/widths, per-row fonts/icons/colors, outer width/alignment/row gap, background wrapping, and deterministic clipping. Acceptance: geometry tests and an isolated visual host prove 1/2/3+ rows, alignment, width, clipping, hover/click hitboxes, and reload behavior. Depends on: 7.1, 7.2.
- **7.4 End-to-end rows integration and milestone verification** — Combine rows with themes and per-item overrides, update examples and docs, run full workspace tests, formatting, warning-denied Clippy and an isolated multi-row visual host. Acceptance: all milestone acceptance criteria have concrete evidence; existing flat plugins and milestone 6 styling/interaction behavior remain working. Depends on: 7.1–7.3.

**Done when:** plugins can declare and update arbitrary multi-row items with per-row styling, measured widths/alignments and safe clipping; existing single-line items, themes, handlers and right-click menus still work; and the limitations and deferred work are documented. **Evidence:** met by the workspace tests, formatting/Clippy gates, and isolated multi-row and flat-item host checks recorded above.

<a id="milestone-8-plugin-resources-and-cache"></a>

## 8. Plugin resource and cache directories — complete

This milestone gives trusted plugins a portable way to ship assets, download files, and play audio through normal process execution. It is independent of multi-line rows and does not add menu/popup behavior.

**Scope**

- Plugin execution context with a read-only package directory and a private writable per-plugin cache directory in every execution mode.
- Safe cache directory resolution, ownership/mode checks, and persistence across reloads, updates, and removal.
- A verified trusted-plugin workflow for bundled assets, downloads, and nonblocking commands such as `afplay`, with documentation.

**Status:** implemented. `barman-plugin` now canonicalizes package directories, resolves the cache root from absolute `XDG_CACHE_HOME` or `HOME`, validates plugin IDs and entrypoints, creates/tightens private mode-0700 cache directories, rejects symlink/non-directory/foreign-owned paths before Lua execution, and passes `plugin_id`, `package_dir`, and `cache_dir` as the second `init` argument. `load`, `load_parallel`, and their explicit cache-root variants thread the context through local and pinned Git packages; the CLI shares the same inspection path for check/view/start/reload. Cache directories are never deleted by update or removal.

**Validation:** 136 workspace tests pass (including plugin context/callback capture, local and Git canonical path checks, XDG/home resolution, unsafe IDs, symlink/file/foreign-owner rejection, mode tightening, cache reuse across a simulated updated revision, bundled asset copy, nonblocking background-command marker, package-tree immutability, and removal persistence). Formatting and warning-denied Clippy pass. An isolated CLI `config check` smoke with `XDG_CACHE_HOME` created a mode-0700 per-plugin cache, read a bundled asset, and wrote the canonical context/download files. The trusted-plugin workflow and host limitations are documented; no host download/audio/cleanup API or menu/popup behavior was added.

**Not in scope**

- Multi-line rows (milestone 7) and new menu/popup interaction (future).
- Automatic cache cleanup, host-managed downloads, host audio APIs, and sandboxing.

### Plugin context and cache contract

`init` receives a second `context` argument:

```lua
init = function(settings, context)
  -- context.plugin_id
  -- context.package_dir: absolute package directory (read-only for Git checkouts)
  -- context.cache_dir: absolute writable per-plugin cache directory
end
```

Expected semantics:

- `context` is also available to handlers and `on_event` through the closure captured in `init`; event payloads do not need additional path fields.
- `package_dir` resolves to the local package directory or the pinned read-only Git checkout. Plugins may read bundled assets (`assets/...`) but must not rely on writing there; Git checkout integrity checks reject modified tracked files.
- `cache_dir` is a user-owned private directory for the plugin, created with mode 0700 before `init`, under `$XDG_CACHE_HOME/barman/<plugin-id>` when `XDG_CACHE_HOME` is absolute, otherwise `~/.cache/barman/<plugin-id>`. Unsafe manifest IDs (path separators/traversal) and symlink or foreign-owned cache paths are rejected with a diagnostic.
- Cache directories survive reloads, updates, and plugin removal; cleanup is the plugin's responsibility and automatic cleanup is out of scope. Cached downloads may be reused offline by the plugin.
- The same context and cache lifecycle applies in `config check`, `config view`, host startup, and reload candidates. Plugin loading validates paths before executing plugin code.

### Audio and downloads

Barman does not need a special audio API. Plugins are trusted code and can spawn normal macOS commands. The milestone must document and verify the pattern:

```lua
os.execute("nohup /usr/bin/afplay " .. path .. " >/dev/null 2>&1 &")
```

- Plugins can ship read-only audio/resource files in `package_dir` or download files into `cache_dir` using normal commands/network access available to the user.
- Playback/download commands must be launched nonblocking from the plugin worker; failures and missing tools are handled by the plugin.
- Barman does not manage downloads, media playback, retries, or cache deletion, and does not sandbox plugin code or child processes.

### Work units

- **8.1 Plugin context and path resolution** — Pass `init(settings, context)` with canonical `package_dir` and `cache_dir` in local/Git modes and throughout `config check`, `config view`, host startup, and reload candidates. Acceptance: tests prove the same absolute paths are available in every execution mode and that local and pinned Git package directories resolve correctly. Depends on: none. **Implemented.**
- **8.2 Cache directory security and lifecycle** — Implement XDG/home cache resolution, safe plugin-ID path derivation, creation with mode 0700, user-ownership and symlink rejection, and persistence across update/removal without automatic deletion. Acceptance: tests cover path traversal/unsafe IDs, tampered symlink/ownership cases, permissions, reload/update persistence, and safe rejection diagnostics. Depends on: 8.1. **Implemented.**
- **8.3 Asset, download, and audio workflow verification** — Add a fixture plugin that reads a bundled resource from `package_dir`, writes/downloads a file to `cache_dir`, verifies cache reuse after reload/update, and launches a nonblocking command/audio pattern (`afplay` or a stub command). Update plugin API/configuration/trust docs. Acceptance: fixture test passes and documentation clearly separates Barman host responsibilities from trusted-plugin behavior; package checkouts remain unmodified. Depends on: 8.1, 8.2. **Implemented.**
- **8.4 End-to-end cache integration and milestone verification** — Exercise the context/cache contract through check/view/start/reload/update/remove, verify existing plugins are unaffected, and run full workspace tests, formatting and warning-denied Clippy. Acceptance: all milestone acceptance criteria have concrete evidence and deferred menu/popup or audio-manager behavior is documented as absent. Depends on: 8.1–8.3. **Implemented.**

**Done when:** `init` receives safe canonical package and per-plugin cache directories in every execution path; bundled resources, cached downloads and nonblocking audio commands are verified; cache persists safely across lifecycle operations; and host-versus-plugin responsibilities and limitations are documented. **Evidence:** met by the workspace tests and formatting/Clippy gates recorded above.

<a id="milestone-9-composable-content-layout"></a>

## 9. Composable content layout trees — complete

This milestone replaces root-level `rows`/flat item content fields with one small bounded recursive content tree, so plugins can compose rows and columns without adding a special root mode for each widget shape.

**Scope**

- `row` and `column` containers plus `text` and `icon` leaves, with container gap and cross-axis alignment.
- Items have a single `content` tree; no flat `text`/`icon` or `rows` compatibility fields.
- Recursive AppKit measurement/layout, style inheritance for leaves, deterministic clipping, stable leaf views, and full-tree replacement updates.
- Bounded validation (maximum depth and leaf count) and documentation/example updates.

**Not in scope**

- Absolute positioning, overlapping, per-node backgrounds/borders, arbitrary UI widgets, or full flexbox/CSS behavior.
- Partial tree updates, per-leaf handlers, and the deferred menu/popup interaction work.

**Status:** implemented. `barman-core` provides the serialized `Content` tree, custom serde decoding compatible with Lua tables, validation, leaf style cascade, recursive measurement, and layout/clipping. `barman-plugin` validates declarations and updates, and the AppKit renderer reconciles stable leaf views by traversal order, measures leaves with AppKit, and lays out nested rows/columns inside item padding/width. All workspace plugins/examples use the new content contract; the old flat fields and root rows API are removed in place.

**Validation:** 137 workspace tests pass; formatting and warning-denied Clippy pass. An isolated host rendered a shared SF Symbol icon beside a two-line column and a colored CPU/memory column, confirming nested layout, per-leaf styles, and item pills. No menu/popup behavior was added.

**Done when:** plugins can express shared icons beside stacked lines, nested columns, and mixed text/icon content with measured layout and safe clipping; existing interaction styling still works; and all examples/docs describe the content tree without legacy fields. **Evidence:** met by the workspace tests, formatting/Clippy gates, and isolated host capture recorded above.

## 10. MVP hardening and daily-use trial — in progress

- **Plugin failover and update recovery — implemented, live Git-recovery scenario unverified:** initial startup now creates a degraded host session even when Git plugins are configured. Manifest/TOML/schema/declaration/init/layout errors suppress only the affected packages; healthy items continue to render, prepared Git pins are still committed, stderr reports errors, and IPC status exposes `host_state`, `diagnostics`, and failed package entries. `plugin update` now stages updates without pre-reading every old manifest, preserves pre-existing unrelated failures, requires every updated package to load cleanly, and rejects any newly introduced error fragment; this allows a fixed upstream manifest/plugin to be updated while an unrelated broken plugin remains. Manual `server reload` stays strict. Validation: 177 workspace tests pass including new startup-partial Git fixture, update-recovery with broken Git manifest plus unrelated broken local plugin, and degraded snapshot reporting; formatting and warning-denied Clippy pass. An isolated debug host with a broken local manifest started, reported degraded status with diagnostics and failed plugin entry, and accepted `plugin update` over IPC; the actual Git broken-pin recovery was exercised through unit fixture rather than a live host. A package preparation/fetch failure before inspection still rejects startup, and no deployment occurred.

- **Item box styling and item configuration — implemented, live visual verification pending:** added four-edge padding and margin with numeric uniform shorthand and removed the former `x`/`y` form. Style configuration is now grouped per item under `[items."<plugin>.<item>"]`: normal appearance lives in `.style`, and conditional appearance lives in `.states.<state>.style` (for example `hover`, `pressed`, or a plugin-defined semantic state such as `error` or `pending`). Layout remains separate under `[layout]`. The effective cascade applies host/bar defaults and legacy plugin item fields, then the user theme, then plugin typed item/current-state styles, then user item style, then matching user state styles. This preserves widget-specific plugin fonts and padding while user per-item overrides still win. Plugins were migrated so normal appearance lives in base `style`; `states` is reserved for actual conditional differences. A live-style regression where theme padding and icon font overrode migrated Spotify padding and workspace fonts was fixed by moving typed plugin styles after the theme, with core cascade tests covering plugin, user, and legacy precedence. The measured item box includes its uniform solid border and padding, with optional corner radius; margin is outside the painted/clickable box and adds to item spacing. Unknown style, item, state, and inset fields are rejected. The configuration, plugin API, and ADR now describe item-scoped paths, `.style` requirements, state purpose, cascade, composition order, and plugin guidance. Maintained plugin sources and Nix defaults were migrated in their separate repositories. The workspace suite passed 179 tests, formatting and warning-denied Clippy passed; isolated CLI validation accepted the migrated Spotify source and rejected legacy `x` and item-shape forms. Spotify, CodexBar, CPU/memory, and Wi-Fi plugin tests passed where available, and mocked initialization checks verified normal styles for the migrated plugins. No new live AppKit visual/interaction smoke was performed after the precedence fix. Arbitrary CSS and additional border styles remain out of scope.

- **README hero refresh — delivered, blue treatment selection pending:** replaced the generated hero with a 3840 × 1400 crop of the user-provided screenshot. The original top bar is unchanged except for 24 pixels of additional space between the Spotify app label and the green Spotify controls: the controls and track text were shifted together without altering their pixels. The CodexBar icon/label spacing and dimmed, softly blurred, vignetted Spotify backdrop remain unchanged. Inspected the left bar crop and whole-image preview; compared decoded RGB against the previous hero to verify the shift and unchanged regions, dimensions, and README link. Soft and vivid border-only blue variants, the earlier widget-glow attempts, and all prior images are preserved in [hero comparisons](hero-variants/README.md); the README continues to use the spaced vignette until one variant is chosen. The border-only candidates leave the text/icon band pixel-identical and apply light only to outer bar edges. This is documentation imagery, not evidence of live plugin or multi-display behavior.

**AppKit binding migration:** implemented on `feature/objc2-migration`; review pending. `bar.rs` now uses `objc2` 0.6.5, `objc2-foundation`, `objc2-app-kit`, `objc2-core-foundation`, `objc2-core-graphics`, and `objc2-quartz-core`; direct `cocoa` and `objc` dependencies were removed while retaining CoreText registration behind an audited CFURL/CFError FFI boundary. `cargo fmt --all -- --check`, `cargo test --workspace` (137 tests), and `cargo clippy --workspace --all-targets -- -D warnings` pass. The isolated host with nested text, an SF Symbol, a menu declaration, and valid/invalid font fixtures started, reported its plugin, reloaded through private IPC, and reported only the invalid font, with no host stderr errors beyond that fixture diagnostic. The installed host and its nine pinned Git plugins were then updated on this machine: `config check` passed, the LaunchAgent started, all nine plugins reported `running`, and a subsequent reload completed without errors. Live visual comparison and synthetic hover/click/menu verification remain unverified, as is an actual Rust 1.75 build. Plugin ports and daily-use acceptance remain separate unfinished work.

**Porting evidence:** Local `cpu_memory`, `wifi`, and `codexbar` packages have deterministic fixtures and passed an isolated three-package `config check`; CPU/memory and Wi-Fi also passed `config view` with live samples. CodexBar parsed a live CLI snapshot, and a fixture-generated tick was validated through Barman's item deserializer. CodexBar still lacks the original live reset-time labels. None of these ports is published, installed, or visually verified in the live bar. Pomodoro's hover popup remains unsupported. Daily-use acceptance remains unverified.

- Test display changes, sleep/wake, full-screen applications and spaces; decide the multi-display behavior required for MVP.
- Measure startup, idle resource use and visible update latency with realistic plugins.
- Test recovery from invalid configuration, broken packages and failed reloads.
- Document installation, configuration, plugin creation, troubleshooting and the trusted-plugin model; select and enforce a minimum macOS version.

**Done when:** the user can disable SketchyBar and use Barman for an agreed basic setup, restart and log back in reliably, and recover from a broken plugin or config without losing the whole bar.

<a id="milestone-11-interactive-surfaces-popups-and-images"></a>

## 11. Interactive surfaces, popups, and images — in progress

This milestone turns the composable content tree into a reusable styled interactive view tree and adds declarative popup surfaces and image content. It covers hover/click popups, styleable custom context panels, per-node actions, and async image loading (initially album artwork). The design is recorded in [ADR 0002](adr/0002-interactive-surfaces-popups-and-images.md).

**Status:** design contract and work breakdown recorded (11.1 complete). Implementation of 11.2–11.8 has not started; no popup, image-pipeline, or node-action behavior is claimed yet. The existing bar renderer remains the current implementation.

**Scope:** generalized full-box node styles and stable node IDs; per-node actions and target-aware events; reusable layout boxes and retained views for bar and popup surfaces; host-owned popup lifecycle, anchoring, screen clamping, and hover/outside-click dismissal; nonblocking async image decoding/cache; user overrides for popup and node styles; first end-to-end proof with the Spotify artwork popup.

**Not in scope for the first slice:** WebKit/CSS, arbitrary AppKit objects, private SkyLight/SLS APIs, remote image download/authentication managed by the host, scrolling/virtualized large popup content, full keyboard navigation/accessibility for custom popups, and multi-display bar placement beyond clamping a popup to the screen containing its anchor. Native right-click `NSMenu` behavior remains supported; a declarative popup with `trigger = "right_click"` is the styled alternative.

### Work units

- **11.1 Design contract and ADR — complete.** Recorded [ADR 0002](adr/0002-interactive-surfaces-popups-and-images.md): node-level styling and IDs/actions, user override paths, surface ownership, popup triggers/lifecycle, pointer/activation semantics, image sources/cache, and non-goals. Acceptance: the ADR and this work breakdown are linked from the docs index and architecture. Depends on: none.
- **11.2 General styled node tree and style cascade.** Extend `barman-core` and the plugin runtime so every content node can carry a stable `id`, optional action, full box style, and states; containers accept backgrounds, borders, padding, margins, corner radius, dimensions, and alignment; leaves retain font/icon/foreground overrides. Define uniqueness and validation for node IDs, enforce depth/leaf limits, and resolve the cascade through theme/plugin/user root and node overrides, including states and hover/pressed composition. Migrate bundled/workspace plugins and config/view serialization in place (pre-alpha, no compatibility layer). Acceptance: headless tests cover valid/invalid node styles, IDs/actions, precedence, state composition, serialization, and diagnostics; existing item behavior remains valid. Depends on: 11.1.
- **11.3 Surface layout boxes and retained view pipeline.** Replace the flat `collect_leaves()`/`LeafView` rendering path with a tree-preserving layout box model and retained keyed node views shared by bar items and popups. Preserve current measured text/icons, item box/margin geometry, clipping, and deterministic overflows; add container painting and node-level hit boxes. Acceptance: layout/hit-test geometry tests pass for nested styled containers and leaves; an isolated bar smoke preserves current rendering and interaction. Depends on: 11.2.
- **11.4 Pointer tracking, activation, and target-aware events.** Add active-always tracking areas for reliable bar enter/leave, move click activation to mouse-up inside the pressed node (cancel on release outside), and route hover/pressed and action events per node. Extend structured events with optional `target` (node ID) and `action` while keeping item handlers and nonblocking worker dispatch. Acceptance: tests prove enter/leave without continuous motion, press/release activation semantics, per-node hover/pressed visuals, target/action payloads, and no blocking of AppKit. Depends on: 11.2, 11.3.
- **11.5 Popup surface and lifecycle manager.** Add declarative item popups (`trigger = "hover" | "click" | "right_click" | "manual"`, placement, content, style) and host-owned public-AppKit nonactivating panels anchored below the item by default, above the bar and below the menu bar, clamped/flipped using the visible frame of the screen containing the anchor. Implement hover bridge/grace timers, outside-click dismissal, item removal/plugin failure/reload cleanup, and open-popup updates from partial item updates. Keep existing `menu`/`NSMenu` support. Acceptance: isolated live smoke opens/closes popups by hover and click, survives pointer travel to the popup, dismisses outside/reload/failure, clamps near screen edges, and does not steal focus. Depends on: 11.2, 11.3, 11.4.
- **11.6 Async image pipeline and image leaf.** Add a first-class image leaf with local `source`, explicit dimensions, `fit = "contain" | "cover"`, optional corner radius, and tint restricted to template images. Decode/scale off the AppKit thread via public ImageIO/AppKit APIs, cache by source path and file metadata with size/byte caps, retain the previous image while reloading, and report missing/invalid files deterministically. Migrate the ad-hoc `icon.kind = "image"` path to the new leaf and update docs/plugins. Acceptance: tests cover cache invalidation, async nonblocking decode, dimension/fit geometry, diagnostics, and view retention; live smoke shows a cached image updates without blocking hover or ticks. Depends on: 11.2, 11.3.
- **11.7 Spotify artwork hover popup proof.** Update the Spotify plugin to download artwork into `context.cache_dir` from its worker and declare a hover popup with artwork, track/artist text, and action rows/controls. Exercise node styles, icons, target actions, user popup/node overrides, and track-change updates end to end. External plugin-repository changes stay in that repository and are verified against this host. Acceptance: an isolated host shows the popup with artwork and controls, clicking play/pause/next reaches the plugin, and user style overrides visibly change the popup without editing the plugin. Depends on: 11.2, 11.4, 11.5, 11.6.
- **11.8 Documentation, integration tests, and end-to-end verification.** Update configuration, plugin API, architecture, ADR consequences, examples, and `config check`/`config view` serialization. Run workspace tests, formatting, warning-denied Clippy, isolated host tests for reload/partial updates/plugin failure, and a live visual/interaction smoke. Record evidence here and in [learnings](learnings.md). Milestone acceptance: popup rows and bar items share the same styling/action model; user overrides work for popup root and nodes; hover/click/right-click popups behave deterministically; images load asynchronously; Spotify proof works; and no regression appears in existing bar behavior. Depends on: 11.2–11.7.

## Hardening follow-ups

- **Opt-in plugin animation cadence** — **implemented and verified in this change:** `defaults.animation_interval_ms` reserves an integer manifest-default key (50–3,600,000 ms) without changing the strict top-level manifest schema; opted-in plugins receive bounded/droppable global `animation` events at that cadence, while ordinary `tick` events stay immediate and roughly one-second. Lua `context.monotonic()` supplies fractional elapsed seconds. Focused evidence: `cargo test -p barman-core animation_interval_is_reserved_in_defaults_and_requires_minimum_integer`, `cargo test -p barman-plugin invalid_animation_interval_rejects_plugin_before_lua_execution`, `cargo test -p barman-plugin init_receives_canonical_package_and_cache_context_and_callbacks_capture_it`, `cargo test -p barman-plugin animation_queue_coalesces_while_worker_is_busy_and_does_not_block_interaction`, and `cargo test -p barman animation_dispatch_is_opt_in_and_does_not_replace_tick_delivery` all pass. The host test verifies opt-in dispatch and unchanged tick updates; live AppKit visual timing has not been separately measured.
- **Plugin update detection and hint** — detect pinned Git plugins whose remote HEAD advanced and tell the user how to update. **Implemented:** `barman plugin check` is read-only, reports pinned versus remote revisions and prints a `barman plugin update` hint without changing config, cache, or lockfile. Background/automatic update checks in the running host remain a future option.

- **Plugin update source deduplication — implemented:** `plugin update` groups declared Git packages by canonical repository key before fetching, so a monorepo collection or multiple subpaths from one source trigger one remote HEAD check and one checkout per source instead of repeating per selected plugin. It still validates every updated plugin manifest and layout and publishes one combined lock/config candidate. Validation: a two-plugin monorepo fixture with verbose progress asserts exactly one `git clone` and one `git ls-remote`, and all 180 workspace tests, formatting, and warning-denied Clippy pass. The running deployed host was not rebuilt for this change.
- **Persistent Spotify Automation access** — avoid repeatedly asking macOS for permission to control Spotify. **Implemented:** removed the Spotify plugin's short AppleScript timeouts that cancelled the first permission prompt. TCC logs showed the standalone binary was still recorded by its changing Nix store path (`static code for: identifier /nix/store/.../barman, type: 1`) even with an embedded `com.olisikh.barman` designated requirement, so every rebuild looked like a new application. The Nix package now installs a `Barman.app` bundle with a signed `Info.plist` and `CFBundleIdentifier = com.olisikh.barman`, and launchd runs the bundle executable; the bundle signature reports `Format=app bundle` and keeps the identifier-only designated requirement. macOS should now record a bundle identity (type 0) that survives store-path changes after one final approval; live cross-rebuild approval remains unverified.
- **Immediate spaceman-workspaces feedback** — workspace clicks should update the bar in milliseconds instead of waiting for the next periodic refresh. **Implemented in the spaceman-workspaces plugin:** the click handler reconciles any completed pending action, immediately marks the clicked workspace active and clears other active workspace states across all items, and refreshes promptly after Spaceman confirms the switch. Remaining action latency is the external Spaceman switch itself; the bar no longer waits for it.
- **`github:` source shorthand** — accept `github:OWNER/REPOSITORY` alongside `git:github.com/OWNER/REPOSITORY`. **Implemented:** both forms normalize to the same canonical `git:github.com/OWNER/REPOSITORY` lockfile and cache key; `.git` suffixes are accepted and traversal/injection inputs are rejected.
- **Plugin monorepo collections** — select multiple independently installable plugins from one repository without repeating its path. **Implemented:** collection entries `{ source = "...", plugins = ["id", ...] }` map selections to `<source>/<id>`, share one checkout and lockfile pin, support Git/local sources and per-plugin install/selection/removal, and reject invalid selections, manifest-ID mismatches, and checkout escapes. Update preparation tolerates missing plugin paths in an old locked checkout only for repositories being refreshed, so a layout migration updates from an old pin; refreshed checkouts still require every selected plugin and pass validation before publication. Direct Git subpath declarations remain supported for single-plugin sources. Documented in the configuration guide.
- **Nix rebuild plugin updates — implemented, activation script scenario unverified:** added disabled-by-default `services.barman.updatePluginsOnRebuild` to the nix-darwin module. When enabled, activation restarts a loaded LaunchAgent, waits up to 20 seconds for host readiness, and runs `barman plugin update --config <configFile>` as the primary user; when no host is loaded it runs the update offline. Failures or readiness timeout emit warnings without failing the rebuild or changing existing pins. README and module option descriptions document the tradeoffs. Validation: `nix flake check --no-build`, `nix-instantiate --parse`, and evaluated Darwin module configurations with the option enabled and disabled produced `postActivation` scripts that passed `/bin/sh -n` and ShellCheck; no real nix-darwin activation with the option enabled was run.

- **Composite widget interaction model — planned in milestone 11, not yet implemented:** widgets such as Spotify and spaceman-workspaces currently represent internal controls/parts as separate layout items so each can have visibility, state, and click handlers. Global `[theme].padding` therefore applies to each part unless the plugin explicitly styles it; the current precedence fix ensures plugin typed styles override theme padding/fonts. The planned styled node tree and per-node action routing in milestone 11 (11.2 and 11.4) provide a cleaner model: one widget item can contain internal actions/states while global item padding applies once to the widget as a whole. This remains deferred until that work lands.
- **Plugin failover recovery limits — deferred follow-ups:** package preparation or Git-fetch failures before inspection still reject startup because no package path/manifest is available; consider explicit failed-source placeholders and a degraded host that can still run `plugin update`. `plugin update <id>` cannot identify a direct package whose old manifest is unreadable; use the full sweep, or later derive identity from lock/config history. Manual `server reload` remains strict; decide whether an explicit partial-reload mode is useful. Management operations `install`, `select`, and `layout move` remain all-or-nothing rather than tolerating pre-existing failures. Actual broken-Git-pin recovery has fixture coverage but still needs a live host scenario; failed runtime callbacks likewise expose status but not full detail diagnostics.
- **Deferred:** pomodoro hover popup (after the milestone 11 popup primitives land), live CodexBar reset countdown labels, richer native error history/popups, and live verification that the app-bundle TCC identity survives a real cross-rebuild approval cycle.

## Later possibilities

- **Interactive surfaces, popups, and custom context panels** are scheduled as [milestone 11](#milestone-11-interactive-surfaces-popups-and-images), with the design in [ADR 0002](adr/0002-interactive-surfaces-popups-and-images.md). Existing right-click declarative `NSMenu` menus remain supported until that work lands.
- An optional bar error item could surface plugin failure details. It is not implemented and is not required for the MVP unless explicitly adopted.
