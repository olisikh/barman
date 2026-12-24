# Barman

Barman is a Rust macOS status bar built around trusted Lua item packages. It loads local and supported Git packages, resolves declarative layouts, and renders live items in a native AppKit bar on the primary screen.

## Quick start

```toml
# ~/.config/barman/config.toml
packages = ["~/Develop/barman/examples/plugins/pulse"]
```

```sh
cargo run -p barman -- check
cargo run -p barman -- inspect --json
cargo run -p barman -- inspect --config ./config.toml
cargo run -p barman -- run --config ./config.toml
```

`check`, `inspect`, and `run` execute each package's Lua entrypoint. On macOS, `run` opens the Rust/AppKit bar in the foreground. Use `barman server start` for the background per-user server; reload validates the full candidate before swapping, and a rejected candidate leaves the active bar and plugins in place. Configure appearance with `[bar]` (see [configuration](docs/configuration.md)). Only load trusted packages: Lua runs in-process with the user's privileges, and worker/instruction limits are not a sandbox.

```sh
barman server status
barman server plugins
barman server reload
barman server start
barman server restart
barman server stop
barman server install --config ~/.config/barman/config.toml
```

`server start` works without an installed LaunchAgent by starting a detached per-user host for this session; it does not enable login startup. After `server install`, `server start` loads the LaunchAgent in the current `gui/UID` domain; `server stop` unloads it, and `server restart` stops then starts it. `server run` is the foreground host. The generated plist uses `RunAtLoad` and `KeepAlive=false`. See [server operations](docs/configuration.md#server-and-host-operations).

GitHub packages can be declared as `git:github.com/OWNER/REPOSITORY` in `packages`. Reload installs new declarations and pins their revisions for offline startup. Barman invokes `git` directly without any external credential helper or authentication shim; a private repository that Git cannot fetch fails instead of loading with Barman-supplied credentials. To manage packages and widget placement through the CLI, see [plugin management](docs/configuration.md#plugin-management). Supported Git sources and lockfile behavior are described under [Git packages](docs/configuration.md#git-packages).

## Docs

- [Documentation index and project status](docs/README.md)
- [Architecture and recorded decisions](docs/architecture.md)
- [Configuration](docs/configuration.md)
- [Plugin API](docs/plugin-api.md)

Initial platform target: current macOS and newer; minimum OS version is not yet selected or enforced.
