# Roadmap to MVP

This roadmap records the proposed sequence, not a commitment to full SketchyBar parity. Update the status and acceptance evidence as work lands; record durable implementation discoveries in [learnings](learnings.md) and decisions in [architecture](architecture.md).

**MVP goal:** A usable Rust macOS bar that displays useful, updating Lua-package items, starts reliably, and can be configured, inspected and reloaded without rebuilding. The exact system events, example packages and multi-display behavior required for daily use remain to be decided.

## 1. Headless plugin foundation — complete

A Rust workspace loads trusted local Lua packages, resolves items and layouts, and offers `check` and `inspect`. Failed plugins are reported and their items suppressed while healthy packages continue.

**Evidence:** workspace tests and CLI integration tests; the `pulse` example under `examples/plugins/pulse/`; [performance fixture](performance.md). See the [docs index](README.md) for current verification and limitations.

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
- Without `[layout]`, show plugin-declared visible widgets at their declared positions. An explicit layout shows only listed widgets. Converting between them requires explicit opt-in.

**Done when:** a user can declare a Git-hosted Lua package, reload to install it, restart offline at the same revision, add/remove it through the CLI with optional widget placement, and update it without losing a working installation on failure. Verify seeded and overridden configuration, both layout modes, unrelated config preservation, and failure/timeout recovery.

**Status:** the CLI operations and their validation/publication path are implemented, including a single-candidate update-all sweep; see [plugin management](configuration.md#plugin-management). GitHub CLI authentication supports private hosted packages. Hosted acceptance testing used the private `olisikh/clock.barman` repository.

**Evidence:** isolated temporary-HOME AppKit hosts exercised local add/removal, seeded settings, a rejected wrong-config request, overlapping dotted plugin IDs, removing the final plugin, and widget placement with explicit opt-in. Against the private hosted `olisikh/clock.barman` repository, an isolated host installed the plugin from a Git declaration on reload, seeded settings while preserving user overrides and comments, changed widget placement, pulled two successive commits through single-plugin and update-all sweeps, restarted with network access blocked at the pinned revision, and removed the plugin offline while retaining its cached checkout. An unauthenticated install attempt was rejected without modifying config or lock; the GitHub token was absent from config, lockfile, cached checkout and logs. The installed release binary was also exercised against the real user configuration and a direct host: private clock installation via GitHub CLI keyring credentials without `GH_TOKEN`, widget movement, manual config edit and reload, hosted single plugin and update-all sweeps, pinned restart with network blocked, offline removal, re-add with seeding/layout and live server restart. An invalid widget and wrong-config request left the live config and active host unchanged. No user LaunchAgent was installed. Earlier tests against local bare remotes covered update-all, rejection and rollback, mixed local/Git packages, and restarts at prior good pins.

The workspace suite passed 113 tests, formatting, warning-denied Clippy and `git diff --check` passed. Tests exercise recursive seed precedence, user override preservation, TOML comments, staged Git update and rejection, concurrent reader/writer ordering, injected publication failures and journal recovery, external-edit conflict detection, candidate deadline handling, GitHub-scoped CLI credential helper configuration and unknown IPC responses. A fresh CLI process recovered a simulated interrupted journal and refused a conflicting external edit; an isolated host rejected an actual Git-subprocess deadline while retaining its config and active plugin. Actual process/power loss, a real network outage, and a real 45-second host timeout were not exercised. Cargo reports the existing `block 0.1.6` future-incompatibility notice. See [learnings](learnings.md#milestone-5-package-installation-complete) for limitations.

**Remaining limits:** external edits do not participate in Barman's package lock and can race the final snapshot check; config and lock are not atomically visible as a pair to external readers. A lost response after dispatch can leave the outcome unknown. Git subprocesses have deadlines, not hard guarantees against kernel-level hangs. Private authentication is limited to the GitHub CLI credential helper for GitHub HTTPS sources; alternate Git sources, branch or tag selection and cache cleanup are not implemented. See [architecture](architecture.md#minimal-git-package-slice).

## 6. MVP hardening and daily-use trial — planned

- Test display changes, sleep/wake, full-screen applications and spaces; decide the multi-display behavior required for MVP.
- Measure startup, idle resource use and visible update latency with realistic plugins.
- Test recovery from invalid configuration, broken packages and failed reloads.
- Document installation, configuration, plugin creation, troubleshooting and the trusted-plugin model; select and enforce a minimum macOS version.

**Done when:** the user can disable SketchyBar and use Barman for an agreed basic setup, restart and log back in reliably, and recover from a broken plugin or config without losing the whole bar.

## Later possibilities

An optional bar error item could surface plugin failure details. It is not implemented and is not required for the MVP unless explicitly adopted.
