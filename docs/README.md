# Barman docs

## Current milestone

**Implemented:** a Rust workspace; one global TOML config; local package manifests and Lua entrypoints; trusted Lua execution; package item declarations; explicit/default layout resolution; bounded parallel package initialization; `check`, `inspect` (plain or JSON), and macOS `run`. `run` renders initial item text/icon values in left, center and right groups in a public-AppKit window on the primary screen.

**Not implemented:** item updates from OS events/timers, daemon/IPC/launchd, Git sources or installation/update, reload/status/plugin-list commands, formal performance budgets, and a selected/enforced macOS minimum version.

**Verified locally:** formatting, 26 workspace tests, Clippy, CLI checks, and a visual run on the current Mac while SketchyBar remained running. Regression tests cover transparent-window opacity and non-overlapping overflow bands/item clipping. A screenshot confirmed Barman's top-edge bar and clock example item; it was removed after inspection. The earlier repeatable latency fixture remains a headless measurement on one Mac14,15 / Apple M2 system. No second-macOS-version validation has been run.

## Roadmap and references

- [Roadmap to MVP](roadmap.md): milestone status, scope and acceptance criteria.
- [Implementation learnings](learnings.md): evidence-backed discoveries and unresolved issues from milestone work.
- [Architecture and decisions](architecture.md): trust model, API boundaries, current choices and deferred choices.
- [Configuration reference](configuration.md): actual TOML shape and resolution rules.
- [Plugin API](plugin-api.md): manifest and Lua entrypoint contract.
- [Performance fixture](performance.md): repeatable startup and callback measurements, including the recorded machine and fixture size.

When continuing work, consult the relevant roadmap, learnings and reference pages before revisiting a design choice. Record implementation findings, validation and milestone progress as work proceeds.
