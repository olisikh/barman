# Rust style and quality gate

The workspace minimum Rust version is set in `Cargo.toml` and inherited by each crate. Verify the minimum with `cargo +1.85.0 build --workspace --locked` (with rustup) or the equivalent Cargo from a Rust 1.85.0 toolchain. On macOS, `./scripts/check-rust` runs:

```sh
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo clippy --workspace --locked --lib --bins -- -D clippy::unwrap_used
cargo run --locked -p barman-plugin --example latency -- 1 1
```

Run relevant focused tests while developing and the gate before completion. The latency example is a smoke test, not a performance benchmark. These checks do not verify native visual behavior, other macOS versions, or both CPU architectures.

## Ownership and performance

Borrow for inspection, move for handoff, and clone when multiple owners really need independent data. Explain the ownership or lifetime need for new deep copies in render and event loops. Prefer borrowed views and owned channel messages to broad lifetime parameters or gratuitous `Arc`s; spell shared ownership as `Arc::clone(&value)`. Measure representative workloads before claiming a performance improvement. Review `needless_pass_by_value` in context rather than treating it as an automatic error.

## Errors and panics

Handle recoverable failures with typed errors or explicit matches. Production library and binary targets deny `clippy::unwrap_used`; tests and examples are outside that specific gate and may use unwrap/expect in fixtures and assertions. Avoid adding production `expect`, `panic!`, or `unreachable!` in place of `unwrap`. For a genuinely unavoidable panic boundary, document the invariant, and keep any lint exception narrow and justified; do not suppress a lint workspace-wide. Existing `expect` and panic sites require a gradual audit, not a blanket denial. Handle meaningful I/O and thread errors; identify intentional best-effort cleanup explicitly.

## Unsafe and concurrency

Keep unsafe operations local, with `// SAFETY:` explaining the actual thread, pointer/handle lifetime, ownership and aliasing requirements. Document unsafe interfaces with a `# Safety` section and use explicit unsafe blocks inside unsafe functions. Existing unsafe documentation debt is being audited incrementally; it is not yet a workspace-wide denial. State a new queue or worker's capacity, full-queue policy, timeout, cancellation/retirement behavior, and owner. Keep blocking filesystem and process operations off AppKit's main thread.

Prefer typed states and IDs over decisions based on display strings. Put shared validation behind one interface, and add regression tests for failure paths and work bounds. Avoid blanket pedantic, nursery, and restriction lint groups; promote individual lints only after reviewing existing debt.
