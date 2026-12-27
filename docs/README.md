# Barman docs

**Project stage: pre-alpha.** Plugin APIs, configuration schema, and CLI commands may change incompatibly without version bumps or compatibility layers. Update plugins, examples, and tests together with host changes.

## Current milestone

**Implemented:** a Rust workspace; one global TOML config with always-explicit ordered layout; local Lua packages and pinned GitHub package declarations with automatic installation on reload; bounded parallel package startup with partial failover; `barman config` commands for path/show/check/view (TOML, JSON, YAML) and layout show/move/select; `barman plugin` install/remove/update; and a live AppKit bar with typed item styles/defaults, custom fonts/icons/SF Symbols, structured events/handlers, hover/pressed states, declarative context menus, and timer/pointer updates; per-user single-instance host locking; local versioned IPC; strict staged manual reload; and a `barman server` CLI for direct start and LaunchAgent install/start/status/plugins/reload/restart/stop. Broken plugins suppress their own items, report diagnostics through host status and stderr, and do not stop healthy plugins from running; `plugin update` can recover broken pinned Git packages after an upstream fix. Runtime/socket ownership and permissions are checked, and plugin/config diagnostics are sent to stderr (launchd redirects them to `~/Library/Logs/Barman/barman.log`).

**Still unverified or incomplete:** a blocked plugin native call cannot be killed; dropping/retiring its worker is nonblocking, not termination. Milestone 5 package-management acceptance was verified with Git fixtures and the installed release binary; Barman provides no credential-helper or private-repository authentication, so a private source that Git cannot fetch is rejected without loading. Minimum macOS version selection remains future work. Milestone 4's login startup, server controls, staged reload, and recovery paths were verified, including a real logout/login.

**Current work:** milestones 7 (multi-line rows), 8 (plugin resource and cache directories), and 9 (composable content layout trees) are complete. Milestone 6 styling/interaction remains complete; the design is recorded in [ADR 0001](adr/0001-widget-styling-and-interaction.md). Unified `[style]` selectors, layered source precedence, semantic classes, and the removal of legacy `[bar.items]`/`[items]` configuration are implemented per [ADR 0003](adr/0003-style-selectors.md). Milestone 10, MVP hardening and daily-use trial, is in progress; plugin porting and live-bar verification remain incomplete (see [roadmap](roadmap.md)). Milestone 11, interactive surfaces, popups, and images, is complete (11.1–11.8): design contract, styled node/popup contract, tree-preserving layout/renderer pipeline, pointer/target-aware events, the async image leaf/pipeline, popup surfaces/lifecycle, the Spotify artwork hover popup proof, and final documentation/integration verification are recorded in [ADR 0002](adr/0002-interactive-surfaces-popups-and-images.md) and the [roadmap](roadmap.md#milestone-11-interactive-surfaces-popups-and-images); `examples/plugins/popup` demonstrates the shared surface contract.

## Roadmap and references

- [Roadmap to MVP](roadmap.md): milestone status, scope and completion criteria.
- [Implementation learnings](learnings.md): evidence-backed discoveries and unresolved issues from milestone work.
- [Rust quality audit](rust-quality-audit.md): verified findings, repair backlog, and proposed Rust style and lint rules.
- [Rust style and quality gate](rust-style.md): checks and conventions for contributors and agents.
- [Architecture and decisions](architecture.md): trust model, API boundaries, current choices and deferred choices.
- [ADR 0001: Widget styling and interaction](adr/0001-widget-styling-and-interaction.md): shared item defaults, item style contract, fonts/icons, structured events/handlers, and menus.
- [ADR 0002: Interactive surfaces, popups, and images](adr/0002-interactive-surfaces-popups-and-images.md): styled interactive node model, surfaces, popup lifecycle, pointer semantics, and async images.
- [ADR 0003: CSS-like style selectors](adr/0003-style-selectors.md): unified `[style]` selector table, ordered source-layer cascade, specificity, and migration direction.
- [Glossary](../GLOSSARY.md): canonical terms for items, item defaults, styles, states, events, and handlers.
- [Configuration reference](configuration.md): actual TOML shape and resolution rules, plus operational commands.
- [Plugin API](plugin-api.md): manifest and Lua entrypoint contract.
- [Performance fixture](performance.md): repeatable startup and callback measurements, including the recorded machine and fixture size.

When continuing work, consult the relevant roadmap, learnings and reference pages before revisiting a design choice. Record implementation findings, validation and milestone progress as work proceeds.
