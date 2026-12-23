# Architecture and decisions

## Scope and status

The headless foundation and first visible-bar milestone are implemented. Core owns shared configuration, item types and layout-group resolution; plugin owns manifest validation and Lua state lifecycle; the `barman` CLI composes them. The macOS-only `run` command opens a native AppKit window on the primary display. There is still no daemon or package manager.

## Decisions (implemented unless noted)

1. **Trusted packages, not a sandbox.** Lua executes in-process with the user's privileges. One state per plugin improves state separation but does not contain hostile native behavior, filesystem access or resource exhaustion. Installation/checking implies trust; this host has no installer.
2. **Declarative package selection.** One global TOML config lists local package paths. A package's `plugin.toml` provides its unique ID, version, host API version and entrypoint. User settings are keyed by manifest ID.
3. **Items belong to packages; layout belongs to user.** IDs are qualified as `package_id.item_id`. Omitted layout groups visible items by declared position (left, center, right), preserving package/declaration order within each group. Explicit layout is authoritative; listed IDs must exist and be unique; omitted items are hidden.
4. **Lua API version 1.** Lua 5.4 is bundled through mlua. Entry script returns a table with optional `init(settings)`, required `items`, optional `on_event(event)` and optional `shutdown()`. Event callbacks return item-update arrays.
5. **Bounded concurrent startup and state ownership.** CLI starts package workers in parallel batches bounded by available CPU parallelism, preserving package order in collected results. Each Lua state is created, called and dropped on its dedicated worker. Startup results wait at most two seconds per package; a timed-out worker is detached and reported/suppressed, not terminated. Plugin code can still block indefinitely in a native call.
6. **macOS target.** Intended target is current macOS and newer. **Unverified/unselected:** no minimum deployment version is declared yet.
7. **Native window uses public AppKit from Rust.** The first renderer is Rust code calling AppKit through the `cocoa` crate; the AppKit window and labels are created on the CLI main thread. The window uses the primary `NSScreen`, status-window level, and public collection behavior. This is an independent implementation; no SketchyBar source code was copied, and no private SkyLight/SLS API is used. It is not a parity claim.
8. **Live renderer/event boundary.** AppKit remains on the main thread; Lua callbacks remain on dedicated plugin workers. The host emits string event `tick` immediately and about once per second, and routes clicks on rendered items to their owner as `click`. Per-plugin event delivery is bounded to one queued event and non-blocking; full queues skip a tick. Each worker writes to a one-result coalescing slot so slow UI polling cannot accumulate callback results; partial updates are merged per item/field (latest supplied value wins) before replacement. The main thread merges partial updates into full item state, then redraws. Each redraw balances Objective-C `alloc/init` ownership for labels and text after hierarchy/setter retention, and drains a local autorelease pool; the long-lived window and run-loop mode are released by scope guards when the host returns. Default layouts re-group after position/visibility updates; explicit layout membership/order stays authoritative. Callback errors are diagnosed by plugin ID and suppress that plugin's items. A native call can still block a worker; no worker is killed and stale visible content can remain.
9. **Layout overflow is bounded and deterministic.** Group anchors remain left, center and right if their estimated widths fit and do not collide. Otherwise, each non-empty group gets an equal contiguous band across the padded usable width, in left/center/right order. Labels are limited to that band; an oversized final item is clipped and later group items are omitted. This favors no overlap/off-screen frames over showing all content during overflow.

## SketchyBar prior-art review

Reviewed upstream source and references before the first native implementation:

- The GitHub repository metadata reports `GPL-3.0`, and the repository's `LICENSE.md` text begins “GNU GENERAL PUBLIC LICENSE Version 3, 29 June 2007.” The license identity was verified; this was not a legal compatibility analysis.
- `src/window.c` and `src/display.c` contain `SLS...`/`CGS...` window and space calls (for example `SLSNewWindowWithOpaqueShapeAndContext` and `SLSCopyManagedDisplaySpaces`). Barman deliberately does not use or copy this private SkyLight/SLS approach.
- `src/display_nsscreen.m` uses public AppKit `NSScreen` properties including `frame` and `visibleFrame` for screen geometry. Barman uses the public `NSScreen` primary-screen geometry for its first window.
- The [SketchyBar bar properties docs](https://felixkratz.github.io/SketchyBar/config/bar) describe configurable bar properties including height, position and colors. Barman adopts only the high-level idea of a configurable bar; its config and renderer are independently implemented.

Sources: [repository license](https://github.com/FelixKratz/SketchyBar/blob/master/LICENSE.md), [window source](https://github.com/FelixKratz/SketchyBar/blob/master/src/window.c), [display source](https://github.com/FelixKratz/SketchyBar/blob/master/src/display.c), and [NSScreen source](https://github.com/FelixKratz/SketchyBar/blob/master/src/display_nsscreen.m). Source files and docs were read for relevant behavior; no source was copied.

## Validation and known gaps

The headless CLI executes trusted Lua during `check`, `inspect`, and `run`; it is not merely static validation. The renderer currently uses the `cocoa` 0.27 bindings, whose API wrappers are deprecated in favor of `objc2` (the underlying AppKit selectors used here remain public). A future binding migration should be considered before expanding native UI surface. A cooperative Lua 5.4 instruction hook interrupts main-state scripts/callbacks after approximately 1,000,000 VM instructions per operation. This is not a wall-clock or memory budget and does not bound blocking native calls; coroutines with separate threads/hooks may not share coverage. Plugin declaration fields are read without Lua metamethod lookup. Explicit worker shutdown waits; handle drop makes a non-blocking best-effort shutdown enqueue and detaches, so it cannot make a stuck callback finish. `PluginHandle::event` remains a synchronous convenience for headless callers/tests; interactive host code uses `try_event` and `take_event_result` to avoid waiting on AppKit. Failed plugin items are suppressed from layout resolution; startup failures are reported by CLI diagnostics and runtime callback failures are logged on stderr. The repeatable startup/callback fixture is `cargo run --release -p barman-plugin --example latency -- <plugins> <callbacks-per-plugin>`; results are machine-dependent and establish no performance budget.

## Deferred decisions / planned work

- Possible future UX option: a configurable bar error item showing plugin failure details. This is not implemented; current diagnostics are CLI-only and failed plugin items are suppressed.
- Git package source, lockfile, install/update, offline startup and rollback.
- Native AppKit window/display/space behavior and minimum supported macOS version.
- Daemon ownership, IPC authentication, reload semantics and launchd integration.
