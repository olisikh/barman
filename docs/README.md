# Barman docs

## Current milestone

**Implemented:** a Rust workspace; one global TOML config; local package manifests and Lua entrypoints; trusted Lua execution; package item declarations; explicit/default layout resolution; bounded parallel package initialization; `check`, `inspect` (plain or JSON), and macOS `run`. `run` emits `tick` events, applies plugin updates on the AppKit main thread and renders live item changes. The clock example displays current local time; the pulse example responds to routed item clicks.

**Not implemented:** broader OS event sources beyond the timer, daemon/IPC/launchd, Git sources or installation/update, reload/status/plugin-list commands, formal performance budgets, and a selected/enforced macOS minimum version. A plugin blocked in a native call cannot be killed; its stale item may remain while healthy plugins and UI continue.

**Verified locally:** `cargo fmt --all -- --check`, all 32 workspace tests, warning-denied Clippy, and CLI `check`/`inspect --json` against both examples passed using `/tmp/barman-m3-target`. Tests cover async event updates, click hit-testing and plugin callbacks, partial renderer-state updates and healthy worker progress alongside a callback failure. Launched and visually checked a separate candidate with a temporary clock+pulse config, clicked pulse and saw `clicks 1`, then stopped only the candidate; PID 72698 remained untouched. Temporary screenshots were inspected and deleted (none retained); the running trial process itself does not include these changes. After Cocoa ownership fixes, reran the candidate with clock and click counter; a temporary bar-only capture showed the clock and `clicks 1` after redraw, then the capture was deleted. A separate 60-second clock candidate was sampled 12 times at 5-second intervals: RSS ranged from 42,752 to 49,120 KiB (49,024 KiB at first sample), with no monotonic growth. This noisy RSS check is not a heap-level leak proof. The earlier repeatable latency fixture remains a headless measurement on one Mac14,15 / Apple M2 system. No second-macOS-version validation has been run.

## Roadmap and references

- [Roadmap to MVP](roadmap.md): milestone status, scope and acceptance criteria.
- [Implementation learnings](learnings.md): evidence-backed discoveries and unresolved issues from milestone work.
- [Architecture and decisions](architecture.md): trust model, API boundaries, current choices and deferred choices.
- [Configuration reference](configuration.md): actual TOML shape and resolution rules.
- [Plugin API](plugin-api.md): manifest and Lua entrypoint contract.
- [Performance fixture](performance.md): repeatable startup and callback measurements, including the recorded machine and fixture size.

When continuing work, consult the relevant roadmap, learnings and reference pages before revisiting a design choice. Record implementation findings, validation and milestone progress as work proceeds.
