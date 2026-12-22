# Architecture and decisions

## Scope and status

This is the first, headless foundation milestone. Core owns shared configuration and item types; plugin owns manifest validation and Lua state lifecycle; the `barman` CLI composes them. No AppKit code, daemon or package manager is present.

## Decisions (implemented unless noted)

1. **Trusted packages, not a sandbox.** Lua executes in-process with the user's privileges. One state per plugin improves state separation but does not contain hostile native behavior, filesystem access or resource exhaustion. Installation/checking implies trust; this host has no installer.
2. **Declarative package selection.** One global TOML config lists local package paths. A package's `plugin.toml` provides its unique ID, version, host API version and entrypoint. User settings are keyed by manifest ID.
3. **Items belong to packages; layout belongs to user.** IDs are qualified as `package_id.item_id`. Omitted layout groups visible items by declared position (left, center, right), preserving package/declaration order within each group. Explicit layout is authoritative; listed IDs must exist and be unique; omitted items are hidden.
4. **Lua API version 1.** Lua 5.4 is bundled through mlua. Entry script returns a table with optional `init(settings)`, required `items`, optional `on_event(event)` and optional `shutdown()`. Event callbacks return item-update arrays.
5. **Bounded concurrent startup and state ownership.** CLI starts package workers in parallel batches bounded by available CPU parallelism, preserving package order in collected results. Each Lua state is created, called and dropped on its dedicated worker; handles use channels. No OS event-loop integration exists yet.
6. **macOS target.** Intended target is current macOS and newer. **Unverified/unselected:** no minimum deployment version is declared yet.

## Validation and known gaps

The headless CLI executes trusted Lua during both `check` and `inspect`; it is not merely static validation. A cooperative Lua 5.4 instruction hook interrupts main-state scripts/callbacks after approximately 1,000,000 VM instructions per operation. This is not a wall-clock or memory budget and does not bound blocking native calls; coroutines with separate threads/hooks may not share coverage. Plugin declaration fields are read without Lua metamethod lookup. Explicit worker shutdown waits; handle drop only queues shutdown and detaches, so it cannot make a stuck callback finish. Runtime event callback is exposed in the library but the CLI currently has no command to dispatch events. Failed plugin items are suppressed from layout resolution; current failures are visible through CLI diagnostics only. The repeatable startup/callback fixture is `cargo run --release -p barman-plugin --example latency -- <plugins> <callbacks-per-plugin>`; results are machine-dependent and establish no performance budget.

## Deferred decisions / planned work

- Possible future UX option: a configurable bar error item showing plugin failure details. This is not implemented; current diagnostics are CLI-only and failed plugin items are suppressed.
- Before native rendering: inspect SketchyBar's current sources, docs and license; choose and document borrowed ideas without claiming parity.
- Git package source, lockfile, install/update, offline startup and rollback.
- Native AppKit window/display/space behavior and minimum supported macOS version.
- Daemon ownership, IPC authentication, reload semantics and launchd integration.
