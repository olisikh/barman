# Roadmap to MVP

This roadmap records the proposed sequence, not a commitment to full SketchyBar parity. Barman is pre-alpha: API, configuration, and CLI compatibility are not preserved, and changes are made in place without version bumps or compatibility layers. Update the status and acceptance evidence as work lands; record durable implementation discoveries in [learnings](learnings.md) and decisions in [architecture](architecture.md).

**MVP goal:** A usable Rust macOS bar that displays useful, updating Lua-package items, starts reliably, and can be configured, inspected and reloaded without rebuilding. The exact system events and example packages required for daily use remain to be decided; multi-display behavior is implemented as one bar per screen.

## 1. Headless plugin foundation — complete

A Rust workspace loads trusted local Lua packages, resolves items and layouts, and offers the `config check` and `config view` commands. Failed plugins are reported and their items suppressed while healthy packages continue.

**Evidence:** workspace and CLI integration tests, the `pulse` example under `examples/plugins/pulse/`, and the [performance fixture](performance.md). See the [docs index](README.md) for current verification and limitations.

## 2. First visible bar — complete

- Documented SketchyBar's GPLv3 identity, use of private SLS/CGS window APIs, and public `NSScreen` geometry; Barman uses independent Rust and public AppKit APIs only.
- Added the foreground host entry point with a native primary-screen AppKit window on the main thread and left/center/right item layout.
- Added validated height, padding, and background/foreground colors, explicit layout groups, alpha-aware window opacity, and deterministic non-overlapping overflow bands/clipping.

**Evidence:** formatting, workspace tests, warning-denied Clippy, and an isolated screen capture showing the bar and clock while SketchyBar remained running. This is initial single-display visual proof only, not a responsive or parity test.

## 3. Live plugins and interaction — complete

- Each plugin owns a Lua worker. Event delivery is nonblocking through a shared bounded queue; partial item updates merge by item/field in a coalescing result slot.
- The AppKit host polls results without waiting on Lua, emits `tick` immediately and about once per second, and routes item clicks to the owning plugin. Later milestones replaced the original string event payloads with structured events; the historical string contract is no longer current.
- Layout membership/order remain explicit; visibility updates only hide listed items. Plugin callback failures suppress that plugin's items while healthy workers continue. Startup timeouts are reported/suppressed, not terminated.

**Evidence:** workspace tests covering click hit-testing/routing, bounded delivery, partial-update merging, and healthy-worker progress alongside a failure; a temporary clock+pulse host showed clock updates and a routed click, and a 60-second process-RSS sample showed no monotonic growth (not a heap-level leak proof). See [learnings](learnings.md).

## 4. Daemon and operations — complete

- One per-user GUI host owns a private runtime directory, `flock` lock, and mode-0600 Unix socket. Duplicate hosts are refused before Lua runs; stale endpoints are cleaned only under the same-user lock.
- A version-1 length-prefixed JSON IPC protocol authenticates the peer UID and supports `status`, `plugins`, `reload`, and `stop`; accept workers never block AppKit on UI completion.
- Reload builds and validates candidates off-thread, swaps only on success, and rejects late/timeout candidates. Strict manual reload and partial startup failover are recorded under milestones 9 and 10 and [architecture](architecture.md#milestone-4-implementation-notes-login-acceptance-verified).
- `barman server` provides direct-host and LaunchAgent install/start/status/plugins/reload/restart/stop controls. The generated plist has escaped absolute paths, logs under `~/Library/Logs/Barman`, and `KeepAlive=false`. Start/restart verify launchd PID/readiness; stop waits for unload and lock release.

**Evidence:** workspace tests and fake launchctl coverage, isolated temporary-HOME hosts, and the installed per-user LaunchAgent exercised through start/status/plugins/reload/restart/stop and verified after a real logout/login. See [architecture](architecture.md#milestone-4-implementation-notes-login-acceptance-verified) and [learnings](learnings.md).

## 5. Package installation — complete

- Local and Git package declarations install on startup/reload, pin revisions, and restart offline at the pinned checkout. `github:OWNER/REPO` and `git:github.com/OWNER/REPO` normalize to the same source key.
- Plugin monorepo collections select `<source>/<id>` entries from one checkout/pin; direct single-subpath declarations remain supported. Update sweeps group sources, validate every selected plugin, and publish one config/lock candidate.
- `barman config` and `barman plugin` commands provide formatting-preserving changesets, settings seeding, explicit layout selection/ordering, install/remove/update, and update checks. `[layout]` is always explicit and authoritative.
- Git runs directly with a sanitized environment and no injected credential helper; private sources Git cannot fetch fail without changing active configuration or publishing.

**Evidence:** isolated temporary-HOME AppKit hosts and local bare-remote fixtures exercised local/hosted install, seeded overrides, comments preservation, explicit layout selection/move, update-all rollback/rejection, mixed local/Git packages, offline restart, removal, journal recovery, and external-edit conflicts. Actual process/power loss, a real network outage, and a real 45-second host timeout were not exercised.

**Remaining limits:** external edits do not participate in the package lock; config and lock are not atomically visible as a pair to external readers; a lost response after dispatch can leave the outcome unknown; Git deadlines are not hard guarantees against kernel hangs; private authentication, alternate Git source forms, branch/tag selection, and cache cleanup are not implemented. See [architecture](architecture.md#minimal-git-package-slice).

<a id="milestone-6-widget-styling-and-interaction"></a>

## 6. Widget styling and interaction — complete

Design direction is recorded in [ADR 0001](adr/0001-widget-styling-and-interaction.md). Appearance belongs to the end user: plugins declare content, behavior, and default styles; host themes and per-item/state overrides control final presentation; Lua never receives AppKit objects.

**Scope delivered:** typed item style/theme data and cascade; custom fonts, icon glyphs/ligatures and SF Symbols; stable keyed AppKit item/leaf views with measured layout; host-managed hover/pressed states; structured per-item handlers/events; declarative `NSMenu` context menus; in-place pre-alpha contract updates.

**Status/evidence:** core style/theme/item/menu model, plugin event/handler parsing, theme and item/state overrides, custom font registration, typed font/icon rendering, and context-menu dispatch are implemented. Workspace tests, formatting, and warning-denied Clippy pass; an isolated styled host and a live Catppuccin/Nerd Font/`sketchybar-app-font` host were visually inspected; synthetic CGEvents verified hover, left click, and context-menu action dispatch after accessibility input permission was granted. The initial `objc2` migration and later validation are recorded under milestone 10. Arbitrary CSS/WebKit, full SketchyBar parity, private SkyLight/SLS APIs, plugin-specific styling systems, and dynamic plugin-computed menus were out of scope.

<a id="milestone-7-multiline-rows"></a>

## 7. Multi-line rows — complete

This milestone added arbitrary vertical rows, then **superseded in place by milestone 9's composable content tree**. The obsolete `rows`/flat `text`/`icon` item contract was removed; do not use the historical row API.

**Historical scope:** measured multi-row layout, deterministic clipping inside bar height, row style inheritance, and stable keyed row views. **Evidence:** workspace tests and isolated three-row captures at 44-point and 60-point bar heights showed deterministic bottom clipping and alignment. See [learnings](learnings.md) for the layer-clipping and measured-overflow findings.

<a id="milestone-8-plugin-resources-and-cache"></a>

## 8. Plugin resource and cache directories — complete

Trusted plugins receive safe package and cache paths in every execution mode:

- `init(settings, context)` provides `plugin_id`, canonical absolute `package_dir`, and canonical absolute `cache_dir`; callbacks capture `context` from `init`.
- `package_dir` is a local package or pinned read-only Git checkout; `cache_dir` resolves from absolute `XDG_CACHE_HOME` or `HOME` under `barman/<plugin-id>`, is created/tightened to mode 0700, and rejects unsafe IDs, symlinks, non-directories, and foreign-owned paths before Lua runs.
- Cache directories persist across reloads, updates, and removal; cleanup is the plugin's responsibility. Barman provides no host download, audio, retry, or media APIs; trusted plugins may read bundled assets, write/download into `cache_dir`, and launch nonblocking commands.

**Evidence:** workspace tests for context capture, path resolution/security, cache reuse/removal persistence, immutable package trees, and nonblocking command markers; isolated `config check` smoke verified the production cache path. See [plugin API](plugin-api.md#assets-cache-downloads-and-audio) and [configuration](configuration.md). New menu/popup interaction is scheduled in [milestone 11](#milestone-11-interactive-surfaces-popups-and-images), not this milestone.

<a id="milestone-9-composable-content-layout"></a>

## 9. Composable content layout trees — complete

This milestone replaced root-level row/flat content with one bounded recursive content tree:

- `row` and `column` containers plus `text` and `icon` leaves, with container gap and cross-axis alignment.
- Items have one `content` tree; old flat `text`/`icon` and `rows` fields are removed in place. The model is depth-limited to 8 and leaf-limited to 64.
- AppKit measurement/layout, per-leaf style inheritance, deterministic clipping, stable leaf views, full-tree replacement updates, and `config check`/`config view` support.

**Evidence:** workspace tests, formatting, warning-denied Clippy, and isolated captures of a shared SF Symbol beside stacked text and a two-line colored stats column. Per-node backgrounds/handlers, popups, and images were out of scope and are now designed in [ADR 0002](adr/0002-interactive-surfaces-popups-and-images.md) for [milestone 11](#milestone-11-interactive-surfaces-popups-and-images).

## 10. MVP hardening and daily-use trial — in progress

Delivered hardening (details and validation evidence in [learnings](learnings.md)):

- **Plugin failover and update recovery — implemented, live Git-recovery scenario unverified.** Startup creates a degraded session for manifest/TOML/schema/declaration/init/layout errors, suppresses only failed packages, commits prepared Git pins, reports diagnostics via stderr and `server status`, and keeps healthy widgets. `plugin update` tolerates pre-existing unrelated failures and requires every updated package to load cleanly without new diagnostics. Fixture and isolated-host evidence covers degraded startup/update IPC; a broken Git pin recovered on a live host remains unverified. Package preparation/fetch failures before inspection still reject startup.
- **Item box styling and item-scoped configuration — implemented; latest live visual smoke pending.** Four-edge padding/margin, border-box geometry, optional corner radius, solid border, and per-item/state overrides under `[items."<plugin>.<item>".style]` and `.states.<state>.style`; theme precedes plugin typed styles, user item/state overrides win. Cascade/precedence tests pass and plugins/Nix defaults were migrated. No new live AppKit visual/interaction smoke was recorded after the final precedence fix; arbitrary CSS/additional border styles are out of scope.
- **AppKit/`objc2` renderer — implemented on main.** `bar.rs` uses `objc2`/`objc2-app-kit` with retained ownership, `MainThreadMarker`, `NSAutoreleasePool`, and an audited CoreText FFI boundary; `cocoa`/`objc` are gone. Workspace tests, formatting, warning-denied Clippy, isolated host checks, and installed-host plugin/reload checks pass. A fresh post-migration visual/interaction capture remains desirable.
- **Persistent Spotify Automation TCC identity — implemented; live cross-rebuild approval unverified.** The Nix package builds and signs `Applications/Barman.app` with `CFBundleIdentifier=com.olisikh.barman`, `LSUIElement`, and a signed `Info.plist`; launchd runs the bundle executable. `codesign` validation reports a valid app bundle with the identifier-only designated requirement. Existing standalone path identity meant one fresh approval is needed after switching; surviving a real later rebuild remains unverified.
- **Maintained plugin ports and live bar — partial verification.** Plugins live in `olisikh/barman-plugins`; local host runs selected plugins under the content-tree contract. Fixture-based checks cover CPU/memory, Wi-Fi, and CodexBar parsing, but individual ports still lack complete visual live-bar verification. CodexBar's live reset countdown labels and Pomodoro's hover popup remain unimplemented; Pomodoro is blocked on milestone 11 popup primitives.
- **README hero — current spaced vignette.** The hero uses the user-screenshot crop with the 24 px Spotify spacing adjustment; border-only blue variants were archived in Barman PR #27 and removed from main. This is documentation imagery, not live behavior evidence.

Outstanding daily-use and hardening work:

- **Rust quality audit complete; fixes and lint rollout pending.** Start with host readiness and diagnostic IPC, then plugin isolation, bounded work, and shared Git update validation. The [repair backlog](rust-quality-audit.md) records priorities, reproductions, acceptance tests, and proposed agent rules. No application behavior changed in the audit.
- Test display changes, sleep/wake, full-screen applications and spaces; verify one bar per screen on a physical multi-display setup.
- Measure startup, idle resource use, and visible update latency with realistic plugins.
- Exercise live broken-Git-pin recovery, failed-source/invalid-manifest recovery, and reload failure paths; decide whether partial reload is useful.
- Verify the nix-darwin `services.barman.updatePluginsOnRebuild` activation path with the option enabled; currently only evaluated scripts/ShellCheck are verified.
- Verify TCC approval survives a real rebuild and the app bundle keeps its identity. Select and verify a Rust minimum supported by the locked dependencies ([audit R17](rust-quality-audit.md#r17-the-declared-rust-floor-is-unsupported)); the declared Rust 1.75 floor is not inherited and is incompatible with the lockfile/dependency metadata.
- Document installation, configuration, plugin creation, troubleshooting, and the trusted-plugin model; select and enforce a minimum macOS version.

**Done when:** the user can disable SketchyBar and use Barman for an agreed basic setup, restart and log back in reliably, and recover from a broken plugin or config without losing the whole bar.

<a id="milestone-11-interactive-surfaces-popups-and-images"></a>

## 11. Interactive surfaces, popups, and images — complete

This milestone turns the composable content tree into a reusable styled interactive view tree and adds declarative popup surfaces and image content. It covers hover/click/right-click popups, styleable custom context panels, per-node actions, and async image loading (initially album artwork). The design is recorded in [ADR 0002](adr/0002-interactive-surfaces-popups-and-images.md).

**Status:** complete (11.1–11.8): design contract, node/popup contract, tree-preserving bar renderer, pointer/event routing, async image leaf/pipeline, popup surfaces/lifecycle, Spotify artwork popup proof, and final documentation/integration verification. Milestone acceptance is verified with the evidence below and recorded limitations.

**Scope:** generalized full-box node styles and stable node IDs; per-node actions and target-aware events; reusable layout boxes and retained views for bar and popup surfaces; host-owned popup lifecycle, anchoring, screen clamping, and hover/outside-click dismissal; nonblocking async image decoding/cache; user overrides for popup and node styles; first end-to-end proof with the Spotify artwork popup.

**Not in scope for the first slice:** WebKit/CSS, arbitrary AppKit objects, private SkyLight/SLS APIs, remote image download/authentication managed by the host, scrolling/virtualized large popup content, full keyboard navigation/accessibility for custom popups, imperative `manual` popup triggers, and multi-display bar placement beyond clamping a popup to the screen containing its anchor. Native right-click `NSMenu` behavior remains supported; a declarative popup with `trigger = "right_click"` is the styled alternative.

### Work units

- **11.1 Design contract and ADR — complete.** Recorded [ADR 0002](adr/0002-interactive-surfaces-popups-and-images.md): node-level styling and IDs/actions, user override paths, surface ownership, popup triggers/lifecycle, pointer/activation semantics, image sources/cache, and non-goals. Acceptance: the ADR and this work breakdown are linked from the docs index and architecture. Depends on: none.
- **11.2 General styled node contract and cascade — complete.** Extended `barman-core`, plugin parsing/validation, and config resolution with optional node `id`, `action`, full box style (including `height`), and states on containers and leaves; unique node IDs and unknown/duplicate/empty override paths are validated when the owning declaration is available. Added popup declaration/update types (`hover`/`click`/`right_click` triggers; `placement`; content/style/states/state), `ItemUpdate.popup` replacement semantics, and user override paths for item nodes and popup root/nodes. Resolved inheritable typography/icon/foreground and per-node box cascades for nodes and popup roots are covered by core tests; plugin Lua parsing/update/merge tests and CLI `config check`/`config view` tests cover valid declarations and unknown-node diagnostics. Optional fields preserve existing plugin declarations without migration. Validation: 190 workspace tests passed at completion; formatting and warning-denied Clippy passed. Depends on: 11.1.
- **11.3 Surface layout boxes and retained view pipeline — complete.** Replaced the flat leaf renderer with `LayoutRect`/`NodeLayout`, `measure_styled_content`, `layout_styled_content`, and `hit_test_content` in `barman-core`, plus a retained tree-preserving AppKit `NodeView` pipeline with per-node background/border/radius painting, content clips, stable ID/path keyed reconciliation, and nested leaf rendering. Layout boxes cover padding, margins, borders, explicit dimensions, row/column gaps/alignment, clipping, and nested hit testing; bar item measurement now includes styled content sizes. Fixed style inheritance so only typography/icon/foreground properties inherit while box properties remain per-node. Validation: 191 workspace tests pass, including styled nested container/leaf geometry and hit boxes; formatting and warning-denied Clippy pass; an isolated host started with a nested styled fixture, reported running with no render errors, and exposed the expected 1920×26 bar window. Synthetic pointer dispatch remains under 11.4. Depends on: 11.2.
- **11.4 Pointer tracking, activation, and target-aware events — complete.** Added an active-always `NSTrackingArea` on the bar content view plus pointer reconciliation from the current window mouse location, including reliable enter/leave and layout-change hover updates. Pointer hits resolve the deepest action node path; click dispatches only on mouse-up when the release selection matches the pressed item/node (release outside cancels). Added `PluginEvent.target`/`action`, per-node hover/pressed state resolution by path, and target-aware selection events while preserving item handlers and nonblocking `try_event` dispatch. Validation: 194 workspace tests pass, including pointer selection/release semantics, hover enter/leave dispatch without continuous motion, core per-node state/hit-chain tests, and plugin target/action payload parsing; formatting and warning-denied Clippy pass. An isolated host smoke verified synthetic hover enter/leave markers with node target/action payloads; live synthetic click delivery remains unverified while unit tests cover activation semantics. Depends on: 11.3.
- **11.5 Async image pipeline and image leaf — complete.** Added a first-class `type = "image"` leaf with local `source`, required explicit `width`/`height`, `fit = "contain" | "cover" | "fill" | "none" | "scale_down"` (fit/letterbox, crop, stretch, native-size/clip, or scale-down-only), optional node `style.corner_radius`, and opt-in `template = true` tint via `style.foreground`; removed `icon.kind = "image"` with parse rejection. Added a two-worker public ImageIO/CoreGraphics pipeline in `crates/barman-cli/src/images.rs`: off-main decode/scale into box-pixel rasters, cache keys by path + file length/mtime + fit + output dimensions + backing scale, metadata invalidation, LRU eviction under a 128 MiB cache budget, 4096 px dimension and 32 MiB source guards, 64 MiB decoded-image cap, deterministic one-per-key diagnostics, and retained previous images while replacements load or fail. AppKit `NSImageView` nodes display the pre-rendered raster at the content box and update when results arrive without waiting on decode. Validation: 201 workspace tests pass (core image/fit/serialization and removed icon-kind rejection, plugin image parsing/rejection, plus image-service tests for fit geometry, caps/diagnostics, async decode/cache invalidation, LRU budget, and view retention); formatting and warning-denied Clippy pass. An isolated host with a 64×64 fixture image and tick-driven source replacement kept advancing ticks and routing hover events with no image diagnostics; the isolated session denied `screencapture` (`could not create image from window`), so pixel-level visual confirmation remains unverified. Depends on: 11.2, 11.3.
- **11.6 Popup surface and lifecycle manager — complete.** Added host-owned declarative popups for `trigger = "hover" | "click" | "right_click"` (manual triggers deferred): public-AppKit nonactivating, non-key borderless `NSPanel` at `NSMainMenuWindowLevel - 1` with the bar at `- 2`, centered/clamped/flipped using the visible frame of the screen containing the item anchor; pure placement math in `popup.rs`; one active popup; 4-point anchor gap; 200 ms hover leave grace across anchor/popup travel; click/right-click toggles (click/right-click popups are not replaced by hover, and adjacent hover replacement waits for grace); outside-button dismissal from delivered mouse-down events plus global pointer/button polling fallback; reload, plugin failure, hidden/removed item, and popup-declaration cleanup; and in-place open-popup reconciliation against content/style/placement replacement. Popup content reuses the retained `NodeView`/`ItemView` pipeline with popup root and action-node hover/pressed states, target/action click and right-click dispatch, async images, and non-key first-mouse routing (`acceptsFirstMouse`/hit-test). Native `menu`/`NSMenu` behavior remains for items without a `right_click` popup. Validation: 205 workspace tests pass, including popup placement/flip/clamp geometry and popup surface node hit selection; formatting and warning-denied Clippy pass. Isolated-live smoke verified hover open (`layer 23`, below bar at `layer 22`), pointer travel into the popup surviving grace, leave close, click popup toggle, popup action-node click dispatch (`target/action`), right-click popup open/close, outside-click dismissal, reload close, plugin-failure close, right-edge clamping (popup right edge at screen width 1920), and frontmost app remaining `com.apple.loginwindow` (session shield) rather than changing focus; synthetic HID clicks were blocked by the environment, so click delivery used process-targeted events while hover/outside pointer used HID moves. Depends on: 11.3, 11.4.
- **11.7 Spotify artwork hover popup proof — complete.** Updated `olisikh/barman-plugins` commit `d407680` (`feat(spotify): add artwork hover popup and actions`): the track label declares a hover popup with cached artwork, title/artist text, and SF Symbol prev/play-pause/next control nodes with plugin default hover/pressed states and target actions (`previous`, `play_pause`, `next`). The worker fetches Spotify artwork with `curl` into `context.cache_dir` (atomic `.part` rename, FNV-1a URL-hash cache key, 15s timeout, bundled placeholder fallback), updates open popup metadata/controls on track/state changes, and optimistically updates play state in both bar and popup. Plugin README documents `artwork_size` (64 default, 8–512 clamp) and user popup/node override examples. Validation: Spotify Lua runtime, scrolling, and new popup tests pass under Lua 5.4; Barman `config check` accepts Spotify with user popup/node overrides; an isolated host with shimmed `pgrep`/`osascript`/`curl` (real plugin package) opened the popup on label hover at layer 23, downloaded artwork into `cache_dir` (`artwork_<hash>.jpg`), dispatched popup clicks for `playpause`, `previous`, and `next` reaching the plugin, downloaded a second artwork URL on simulated track change while keeping the popup open, and emitted no host stderr. User override comparison visibly changed popup geometry: default `207x90` versus `padding = 20` override `223x106`, and the play-node style override was accepted by `config check`. Depends on: 11.4, 11.5, 11.6.
- **11.8 Documentation, integration tests, and end-to-end verification — complete.** Reconciled ADR 0002, architecture, configuration, plugin API, docs index, roadmap, and learnings with delivered 11.2–11.7 behavior and remaining deferred details; added `examples/plugins/popup` with a package-local image asset, hover popup, action node, styles/states, and bar/popup updates; added CLI integration test `example_popup_plugin_validates_and_serializes_shared_surface_contract` validating the example, user popup root/node/state overrides, and `config view --effective --json` serialization of image/action/popup nodes. Validation: 206 workspace tests pass, formatting and warning-denied Clippy pass, docs links/anchors resolve, and `git diff --check` passes; Spotify Lua runtime/scroll/popup tests passed under Lua 5.4 (recorded in 11.7). Final isolated host smoke with healthy and fragile fixture plugins verified `config check` with user popup/node overrides, a hover popup with an image leaf and action node (popup action click marker `inc|increment`), partial foreground-only tick updates preserving bar content and popup, fragile hover-popup replacement after grace, fragile tick failure closing its popup while the healthy plugin's ticks advanced 6→9 and the host reported degraded state, and successful reload replacing the old popup window handle under the hovered anchor; host stderr contained only the intentional fragile failure log. Known environment limits: synthetic HID clicks were blocked, so click delivery used process-targeted events; screenshot capture was denied, so pixel-level visual verification remains unverified. Milestone acceptance: bar items and popups share one styled-node/layout/hit-test/action pipeline; user overrides work for popup roots and nodes; hover/click/right-click lifecycle, grace, dismissal, clamping, reload/failure cleanup, and async image loading are covered by unit/CLI/Lua tests and isolated smokes; Spotify proof works; existing bar behavior remains covered by the workspace suite and earlier smokes. Depends on: 11.2–11.7.

## Follow-up register

**Delivered follow-ups** (implementation/validation details in [learnings](learnings.md)): opt-in plugin animation cadence and monotonic clock; read-only `plugin check` update hint; per-source Git update deduplication; `github:` shorthand; plugin monorepo collections and legacy-layout update migration; immediate spaceman-workspaces click feedback; Nix rebuild plugin-update option; app-bundle TCC identity; optional empty user configuration; README hero refresh; multi-display bars (one bar per screen) and monitor-scoped plugin items (`spaceman-workspaces` per display).

**Open follow-ups:**

- Live broken-Git-pin recovery; pre-inspection source/fetch failures still reject startup; `plugin update <id>` cannot identify a direct package with an unreadable old manifest; partial reload and partial management operations remain undecided.
- Verify nix-darwin activation with `services.barman.updatePluginsOnRebuild` enabled and TCC approval across a real rebuild; select and verify the Rust toolchain floor as described in milestone 10.
- Finish live-bar visual/interaction verification for ported plugins and latest styling changes; CodexBar live reset countdown labels and richer native error history/popups remain unimplemented.
- Popup surfaces are implemented in 11.6 for one active popup at a time; multi-popup coexistence, manual triggers, scrolling/large-content virtualization, and popup keyboard accessibility remain deferred. Pomodoro hover popup can now use milestone 11 popup primitives. Background automatic update checks and optional bar error item remain future possibilities.

## Later possibilities

- An optional bar error item could surface plugin failure details. It is not implemented and is not required for the MVP unless explicitly adopted.
- Custom popup keyboard navigation/accessibility, scrolling/large-content virtualization, host-managed remote images, and manual popup events remain deferred; see [ADR 0002](adr/0002-interactive-surfaces-popups-and-images.md).
