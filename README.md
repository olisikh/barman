# Barman

Barman is a Rust, headless foundation for a macOS status bar built around trusted Lua item packages. The first milestone loads local packages, resolves declarative layouts and inspects the result; it does not yet draw a bar or run as a daemon.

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
```

`check` and `inspect` execute each package's Lua entrypoint. Only load packages you trust: Lua runs in-process with the user's privileges; per-plugin Lua states and worker isolation are not a security sandbox. Package paths are local directories containing `plugin.toml`; Git sources and installation are deferred.

## Docs

- [Documentation index and project status](docs/README.md)
- [Architecture and recorded decisions](docs/architecture.md)
- [Configuration](docs/configuration.md)
- [Plugin API](docs/plugin-api.md)

Initial platform target: current macOS and newer; minimum OS version is not yet selected or enforced. Native UI, Git package management and daemon lifecycle are future work.
