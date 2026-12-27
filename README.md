# Barman

![Barman status bar hero](docs/hero.png)

Barman is a Rust macOS status bar built around trusted Lua item packages. It loads local and supported Git packages, resolves declarative layouts, and renders live items in a native AppKit bar on the primary screen. Items compose styled nodes with text, icons, images, actions, and declarative hover/click/right-click popups.

**Project stage: pre-alpha.** Plugin APIs, configuration schema, and CLI commands may change incompatibly without version bumps or backward-compatibility layers; bundled plugins and docs are updated together.

## Quick start

```toml
# ~/.config/barman/config.toml
packages = ["~/Develop/barman/examples/plugins/pulse"]

[layout]
left = ["pulse.count"]
center = []
right = []
```

```sh
cargo run -p barman -- config check
cargo run -p barman -- config view
cargo run -p barman -- config view --effective --json
cargo run -p barman -- config edit
cargo run -p barman -- config view --config ./config.toml
cargo run -p barman -- server start --config ./config.toml
```

`config view` prints the stored user config by default (raw TOML with comments preserved, or JSON/YAML conversion). `config view --effective` executes each package's Lua entrypoint and prints the resolved package/item report. `config edit` opens the user config in `$VISUAL`/`$EDITOR` (falling back to `vi`). Use `barman server start` for the background per-user server; reload validates the full candidate before swapping, and a rejected candidate leaves the active bar and plugins in place. Configure appearance with `[bar]`, `[theme]`, and per-item `[items.<id>.style]` and `[items.<id>.states.<state>.style]` overrides, and order items explicitly with `[layout]` (see [configuration](docs/configuration.md)). Only load trusted packages: Lua runs in-process with the user's privileges, and worker/instruction limits are not a sandbox.

```sh
barman server status
barman server plugins
barman server reload
barman server start
barman server restart
barman server stop
barman server install --config ~/.config/barman/config.toml
```

`server start` works without an installed LaunchAgent by starting a detached per-user host for this session; it does not enable login startup. After `server install`, `server start` loads the LaunchAgent in the current `gui/UID` domain; `server stop` unloads it, and `server restart` stops then starts it. The generated plist uses `RunAtLoad` and `KeepAlive=false`. See [server operations](docs/configuration.md#server-and-host-operations).

GitHub packages can be declared as `github:OWNER/REPOSITORY` or `git:github.com/OWNER/REPOSITORY` in `packages`. To keep several selectable plugins in one repository, declare a collection entry:

```toml
packages = [
  "~/plugins/local",
  { source = "github:olisikh/barman-plugins", plugins = ["calendar", "spotify"] },
]
```

Collection plugins live under `<source>/plugins/<id>` and share one checkout and lockfile pin while keeping separate manifests, settings, layout entries, and caches. `barman plugin install github:OWNER/REPOSITORY/plugins/<id>` adds or extends a collection entry without repeating the repository path. Reload installs new declarations and pins their revisions for offline startup. Barman invokes `git` directly without any external credential helper or authentication shim; a private repository that Git cannot fetch fails instead of loading with Barman-supplied credentials. To manage packages and explicit layout order through the CLI, see [configuration](docs/configuration.md) and [plugin management](docs/configuration.md#plugin-management). Supported Git sources and lockfile behavior are described under [Git packages](docs/configuration.md#git-packages).

## Nix

The repository is a Nix flake with the `barman` package and a nix-darwin module for the per-user launchd service:

```nix
{
  inputs.barman.url = "github:olisikh/barman";

  # In a nix-darwin configuration:
  imports = [ inputs.barman.darwinModules.default ];

  services.barman.enable = true;
}
```

The package is available as `packages.<system>.default` (and `barman`) and through `overlays.default`. The darwin module owns the package installation and the `com.barman.agent` LaunchAgent; `services.barman.settings.configFile` defaults to `~/.config/barman/config.toml` and remains user-managed so `barman plugin` can continue editing it. The user config does not need to exist for Barman to start: a missing file is an empty user layer over `default.toml` or built-in defaults, and activation creates an empty private `config.toml` if it is missing so CLI mutations always have a writable user file.

For Nix-first defaults, set `services.barman.settings.defaults` to a TOML attrset. The module generates a read-only `default.toml` and installs it beside `config.toml`; Barman merges `config.toml` over that seed, while CLI changes still write only to the writable user config. `defaults` is empty by default, which preserves single-file configuration.

```nix
services.barman.settings.defaults = {
  bar = { height = 30; padding = 10; };
  theme = { foreground = "#cdd6f4"; background = "#1e1e2e"; };
};
```

`services.barman.settings.displays` selects which displays receive the bar: `"all"` (default, one bar per connected display) or `"active"` (only the display containing the key window). The module writes it as `bar.displays` into the generated defaults layer when a seed is emitted and it takes precedence over `defaults.bar.displays`.

Set `services.barman.settings.updatePlugins = true;` to update Git plugins during activation. It is disabled by default. After the LaunchAgent is restarted, activation waits for the new host (up to 20 seconds) and runs `barman plugin update --config <configFile>` as the primary user. If the service was not loaded, the update runs offline; if the update fails or the host does not become ready, activation prints a warning and leaves the rebuild successful with existing plugin pins intact.

When upgrading an existing nix-darwin configuration, move `configFile`, `logFile`, `defaults`, and `displays` into `services.barman.settings`, and replace `updatePluginsOnRebuild` with `services.barman.settings.updatePlugins`. Keep `enable` and `package` directly under `services.barman`.

## Docs

- [Documentation index and project status](docs/README.md)
- [Architecture and recorded decisions](docs/architecture.md)
- [Configuration](docs/configuration.md)
- [Plugin API](docs/plugin-api.md)

Initial platform target: current macOS and newer; minimum OS version is not yet selected or enforced.
