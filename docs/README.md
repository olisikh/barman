# Barman docs

## Current milestone

**Implemented:** a Rust workspace; one global TOML config; local Lua packages and pinned GitHub package declarations with automatic installation on reload; authenticated GitHub CLI credentials for private Git packages; bounded parallel package startup; `check`, `inspect`, and a live AppKit bar; timer/click updates; per-user single-instance host locking; local versioned IPC; strict staged reload; and a `barman server` CLI for direct start and LaunchAgent install/start/status/plugins/reload/restart/stop. Runtime/socket ownership and permissions are checked, and plugin/config diagnostics are sent to stderr (launchd redirects them to `~/Library/Logs/Barman/barman.log`).

**Still unverified or incomplete:** a blocked plugin native call cannot be killed; dropping/retiring its worker is nonblocking, not termination. Milestone 5 package-management acceptance was verified against the private hosted `olisikh/clock.barman` plugin and isolated hosts; minimum macOS version selection remains future work. Milestone 4's login startup, server controls, staged reload, and recovery paths were verified, including a real logout/login.

## Roadmap and references

- [Roadmap to MVP](roadmap.md): milestone status, scope and completion criteria.
- [Implementation learnings](learnings.md): evidence-backed discoveries and unresolved issues from milestone work.
- [Architecture and decisions](architecture.md): trust model, API boundaries, current choices and deferred choices.
- [Configuration reference](configuration.md): actual TOML shape and resolution rules, plus operational commands.
- [Plugin API](plugin-api.md): manifest and Lua entrypoint contract.
- [Performance fixture](performance.md): repeatable startup and callback measurements, including the recorded machine and fixture size.

When continuing work, consult the relevant roadmap, learnings and reference pages before revisiting a design choice. Record implementation findings, validation and milestone progress as work proceeds.
