# Implementation learnings

Record discoveries that affect future work, with evidence and limitations. Keep current design decisions in [architecture](architecture.md), detailed performance results in [performance](performance.md), and milestone status and acceptance criteria in [roadmap](roadmap.md). Link to them instead of duplicating their contents here.

## Milestone 1: headless plugin foundation

- **Partial failure needs explicit reporting.** A bad or missing manifest can prevent its package ID from being known. The CLI reports the path and preserves healthy package results; layout references with unknown ownership may be uncertain. See [configuration](configuration.md) and `crates/barman-cli/tests/cli.rs`.
- **Worker separation is not a security or timeout boundary.** Lua instruction hooks are cooperative and cannot stop a blocking native call. Explicit shutdown can wait on a stuck callback; dropping a handle queues shutdown without waiting. See [architecture](architecture.md) and `crates/barman-plugin/src/lib.rs`.
- **A headless timing fixture is a baseline, not bar performance.** The recorded run does not measure rendering, OS event delivery, or idle power use. See [performance](performance.md).

## Recording future work

For each milestone, add findings that would change a future implementation or investigation. Cite the relevant code, test, command or external source; distinguish verified observations from hypotheses and unresolved issues. Update the roadmap's status and acceptance evidence only when supported by validation. Avoid repeating API reference details or treating a planned feature as implemented.
