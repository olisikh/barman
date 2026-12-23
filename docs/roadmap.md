# Roadmap to MVP

This roadmap records the proposed sequence, not a commitment to full SketchyBar parity. Update the status and acceptance evidence as work lands; record durable implementation discoveries in [learnings](learnings.md) and decisions in [architecture](architecture.md).

**MVP goal:** A usable Rust macOS bar that displays useful, updating Lua-package items, starts reliably, and can be configured, inspected and reloaded without rebuilding. The exact system events, example packages and multi-display behavior required for daily use remain to be decided.

## 1. Headless plugin foundation — complete

A Rust workspace loads trusted local Lua packages, resolves items and layouts, and offers `check` and `inspect`. Failed plugins are reported and their items suppressed while healthy packages continue.

**Evidence:** workspace tests and CLI integration tests; the clock example under `examples/plugins/clock/`; [performance fixture](performance.md). See the [docs index](README.md) for current verification and limitations.

## 2. First visible bar — complete

- Reviewed and documented SketchyBar's GPLv3 identity, SLS/CGS use, NSScreen use and bar configuration docs. Barman uses independent Rust code with public AppKit APIs; no SketchyBar code or private SkyLight/SLS API was copied.
- Added `barman run --config PATH` (or default config) with a native primary-screen AppKit window created on the main thread. Plugin workers remain alive while the event loop runs.
- Renders initial icon/text items in left, center and right groups. Explicit TOML layout groups override declared positions and preserve group order. Failed plugins remain suppressed while healthy plugins render.
- Added validated height, padding, background/foreground color settings and focused tests.

**Evidence:** `cargo fmt --all -- --check`, all 26 workspace tests and warning-denied Clippy passed. Regression tests cover alpha-aware window opacity and non-overlapping overflow bands/item clipping. Ran Barman with a temporary config while the existing SketchyBar process was still running; a screen capture showed the Barman bar and example clock item. The temporary capture was removed after inspection. This is initial visual proof only, not a responsive or parity test.

## 3. Live plugins and interaction — complete

- The AppKit host emits API-v1 string event `tick` immediately and about once per second, plus routes left-clicks on rendered items to the owning plugin as `click`. The clock example displays local time with `os.date`; `pulse` increments a click counter.
- Each plugin owns its Lua worker. Event delivery is non-blocking with a one-slot bounded queue; busy plugins skip events rather than blocking AppKit or growing an event backlog. A coalescing result slot bounds pending UI updates; successive partial updates merge by item and field (latest supplied value wins) before merging into complete item snapshots.
- The UI polls and applies results on the AppKit thread. Default layouts re-group on position/visibility changes; explicit layout membership/order remains authoritative. Callback errors are logged with package IDs and that package's items are suppressed. Startup results time out after two seconds; the worker is detached, not terminated. Blocking native calls cannot be interrupted or sandboxed.
- **Verified locally:** formatting, workspace tests, warning-denied Clippy, and CLI `check` / `inspect --json` with both examples passed using `/tmp/barman-m3-target`. Unit tests cover click hit-testing/routing, click-string callback updates, bounded asynchronous delivery, partial-update coalescing, and healthy-worker progress alongside a callback failure.
- **Visual evidence:** launched candidate PID 43289 from `/tmp/barman-m3-target` with a temporary clock+pulse config; the top-edge bar and both items were visible, a CoreGraphics click changed pulse to `clicks 1`, and the clock advanced. Temporary screenshots were inspected and deleted; none are retained. Stopped only candidate PID 43289. Existing trial PID 72698 remained running throughout. After ownership cleanup, reran the clock+click candidate; a temporary bar-only capture showed the clock and `clicks 1` after redraw, then the capture was deleted. A separate 60-second clock-only candidate sampled RSS 12 times at 5-second intervals (49,024 KiB initial, 49,120 KiB max, 42,752 KiB final), with no monotonic growth. This process-RSS observation is not a heap-level leak proof.

**Acceptance verified:** the clock updates automatically, a second example responds to a routed click, and a failing plugin does not interrupt a healthy worker or AppKit polling. The candidate visual run and click were verified without stopping or replacing PID 72698.

## 4. Daemon and operations — planned

- Add single-instance startup, clean shutdown and local IPC for `status`, `plugins`, `reload` and `stop`.
- Validate and stage configuration before reload; retain the working configuration if reload fails.
- Add per-user `launchd` startup and useful plugin/configuration logs.

**Done when:** Barman starts at login, runs persistently, and can be inspected and reconfigured without restarting the computer.

## 5. Pi-like package installation — planned

- Support local and Git package sources with concise declarations and install, update and removal commands.
- Record resolved Git revisions in a lockfile; start offline from installed packages; stage updates so failure preserves the working installation.

**Done when:** a user can install or declare a Git-hosted Lua package, enable its items, and restart offline with the same revision.

## 6. MVP hardening and daily-use trial — planned

- Test display changes, sleep/wake, full-screen applications and spaces; decide the multi-display behavior required for MVP.
- Measure startup, idle resource use and visible update latency with realistic plugins.
- Test recovery from invalid configuration, broken packages and failed reloads.
- Document installation, configuration, plugin creation, troubleshooting and the trusted-plugin model; select and enforce a minimum macOS version.

**Done when:** the user can disable SketchyBar and use Barman for an agreed basic setup, restart and log back in reliably, and recover from a broken plugin or config without losing the whole bar.

## Later possibilities

An optional bar error item could surface plugin failure details. It is not implemented and is not required for the MVP unless explicitly adopted.
