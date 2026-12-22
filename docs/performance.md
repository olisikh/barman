# Performance fixture and measurements

The repeatable fixture builds local Lua packages, measures the wall time to initialize them with the same bounded worker path used by the CLI, then measures event callback round trips through each dedicated worker. It intentionally sets no performance budget; measurements are observations, not guarantees.

## Run

```sh
cargo run --release -p barman-plugin --example latency -- 16 1000
```

Arguments are plugin count (default 16) and callbacks per plugin (default 1,000). Startup timing begins after fixture files are created and ends once all worker handles have reported ready. Callback timing includes host-to-worker channel delivery, Lua callback execution, update deserialization/validation, and worker-to-host reply; it is not raw Lua VM time. The fixture returns one partial item update per callback.

## Recorded run

- Command: `cargo run --release -p barman-plugin --example latency -- 16 1000`
- Machine: Mac14,15; Apple M2; macOS/aarch64; 8 logical workers
- Plugin count: 16; callback invocations: 16,000 (1,000 per plugin)
- Startup: 1.227 ms wall time (0.077 ms/plugin arithmetic average)
- Callback round trip: 98.227 ms total; 6.139 µs/invocation arithmetic average

This is one local run, not a statistical benchmark. It is not a performance budget and comparisons require the same build mode, machine, environment, package fixture and counts.
