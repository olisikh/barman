# Barman

Barman is a Rust macOS status bar built around trusted Lua item packages. Its headless foundation loads local packages and resolves declarative layouts; the first native AppKit bar renders their initial state on the primary screen.

## Quick start

```toml
# ~/.config/barman/config.toml
packages = ["~/Develop/barman/examples/plugins/clock"]

[plugins.clock]
format = "%H:%M"

# Optional. Without it, visible package items appear in package and declaration order.
[layout]
right = ["clock.time"]
```

```sh
cargo run -p barman -- check
cargo run -p barman -- inspect --json
cargo run -p barman -- inspect --config ./config.toml
cargo run -p barman -- run --config ./config.toml
```

`check`, `inspect`, and `run` execute each package's Lua entrypoint. On macOS, `run` opens an AppKit bar on the primary screen and keeps package workers alive for the window lifetime; it currently renders only the initially declared item state. Configure its height, padding and colors with `[bar]` (see [configuration](docs/configuration.md)). Only load packages you trust: Lua runs in-process with the user's privileges; per-plugin Lua states and worker isolation are not a security sandbox. Package paths are local directories containing `plugin.toml`; Git sources and installation are deferred.

## Docs

- [Documentation index and project status](docs/README.md)
- [Architecture and recorded decisions](docs/architecture.md)
- [Configuration](docs/configuration.md)
- [Plugin API](docs/plugin-api.md)

Initial platform target: current macOS and newer; minimum OS version is not yet selected or enforced. Git package management, event/timer-driven item updates and daemon lifecycle are future work.
