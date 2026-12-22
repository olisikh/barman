# Barman docs

## Current milestone

**Implemented:** a headless Rust workspace; one global TOML config; local package manifests and Lua entrypoints; trusted Lua execution; package item declarations; explicit/default layout resolution; bounded parallel package initialization; `check` and `inspect` (plain or JSON), including partial reports for failed packages.

**Not implemented:** native macOS rendering, daemon/IPC/launchd, Git sources or installation/update, runtime event dispatch from an operating system, reload/status/plugin-list commands, formal performance budgets, and a selected/enforced macOS minimum version.

**Verified locally:** formatting, workspace tests, Clippy, CLI smoke checks, and the repeatable latency fixture on one Mac14,15 / Apple M2 system. No second-macOS-version validation has been run.

## Roadmap and references

- [Roadmap to MVP](roadmap.md): milestone status, scope and acceptance criteria.
- [Implementation learnings](learnings.md): evidence-backed discoveries and unresolved issues from milestone work.
- [Architecture and decisions](architecture.md): trust model, API boundaries, current choices and deferred choices.
- [Configuration reference](configuration.md): actual TOML shape and resolution rules.
- [Plugin API](plugin-api.md): manifest and Lua entrypoint contract.
- [Performance fixture](performance.md): repeatable startup and callback measurements, including the recorded machine and fixture size.

When continuing work, consult the relevant roadmap, learnings and reference pages before revisiting a design choice. Record implementation findings, validation and milestone progress as work proceeds.
