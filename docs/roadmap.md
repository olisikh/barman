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

## 3. Live plugins and interaction — planned

- Add timer-driven updates, plugin-to-renderer delivery, clicks and a small set of useful events.
- Keep healthy plugins responsive when another fails; define practical diagnostics and handling for slow or stuck plugins without claiming a security sandbox.

**Done when:** the clock updates automatically, a second example responds to a click or system event, and a failing plugin does not interrupt either.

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
