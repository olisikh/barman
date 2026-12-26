# Rust quality audit and repair backlog

**Baseline:** `28cea01`, reviewed on arm64 macOS 26.7.3 with Rust 1.99.1 and Clippy 0.1.99. **Scope:** all 17 tracked Rust files (22,284 lines) across the CLI, core and plugin crates, including integration tests and the latency example; supporting contracts, Cargo manifests and Nix build entry points. Three reviewers covered AppKit/images, Lua/core, and package management. The lead reviewed CLI/IPC/configuration, verified findings against the source, and ran the baseline and focused checks. Review lenses came from [`actionbook/rust-skills`](https://github.com/actionbook/rust-skills/tree/5c40d3ad785193231b7d0dbfb8e1eb447e5edd94/skills): `rust-router`, `m01-ownership`, `m02-resource`, `m06-error-handling`, `m07-concurrency`, `m10-performance`, `m15-anti-pattern`, `unsafe-checker` and `coding-guidelines`.

## What to fix first

**No production `.unwrap()` calls.** The 1,035 textual `.unwrap()` calls are all in tests. Production has 11 `.expect()` calls; most express invariants. The larger reliability problems are incorrect readiness/diagnostics, leaky plugin isolation and work queues with no total bound. There are genuine avoidable deep copies in rendering and startup, but no measured performance regression yet.

**Evidence labels:** **Reproduced** means a focused run observed the defect; **Source** means the path was verified in code and still needs the listed regression test. **P1** can undermine normal operation or recovery; **P2** is targeted correctness/maintenance; **P3** is cleanup. IDs are stable backlog references, not an implementation status. All anchors refer to the audit baseline.

### P1: reliability and isolation

#### R01. Startup reports success before readiness

**Reproduced: `server start` succeeds before the host is ready.** The socket answers with the default snapshot during plugin initialization; direct startup accepts any response, while launchd checks only PID. The renderer sets `running` before AppKit setup can fail. A three-second initializer yielded success in 0.18 s with an empty state and config in the next IPC response. [Socket startup](../crates/barman-cli/src/daemon.rs#L154-L169), [renderer readiness](../crates/barman-cli/src/bar.rs#L297-L319), [launchd](../crates/barman-cli/src/server.rs#L396-L424), [direct start](../crates/barman-cli/src/server.rs#L580-L599).

**Fix and acceptance:** Publish `Starting` and a typed ready state only after the AppKit host is usable. Both start paths must check readiness and the expected PID, including after spawning a direct child; pass a remaining budget to each status attempt instead of letting the 60-second default read timeout overrun the polling budget. Test slow initialization, early AppKit failure, a different PID, and a stalled probe. Preserve `degraded` as ready when healthy portions can render.

#### R02. Large status replies disappear

**Reproduced: diagnostic-heavy status silently closes IPC.** A bounded 4,096-byte frame is reused for full status, plugin lists and errors. The sender rejects oversized JSON and callers discard the write error; the client reports an unknown outcome/EOF. In an isolated host with 25 missing packages, `plugins` printed 3,868 bytes, while `status` failed without a diagnostic response. [Dispatch](../crates/barman-cli/src/daemon.rs#L276-L302), [framing](../crates/barman-cli/src/daemon.rs#L432-L442).

**Fix and acceptance:** Keep bounded framing, but guarantee a decodable terminal reply. Budget serialized bytes for summaries, expose omitted counts, and stream/page diagnostics or plugin lists if needed. Apply the same rule to reload/manage errors. Test large snapshots and long/multibyte diagnostics; the client must distinguish a known rejection from a lost reply.

#### R03. Plugin failure removes another plugin’s items

**Source: callback failure can remove another plugin's widgets.** `music` failure removes every key starting `music.`, including widgets belonging to `music.extra`. Startup layout handling also infers ownership using the first dot; package IDs may contain dots. [Runtime removal](../crates/barman-cli/src/bar.rs#L849-L862), [startup filtering](../crates/barman-cli/src/main.rs#L862-L887), [ID formatting](../crates/barman-core/src/lib.rs#L366-L370), [accepted package IDs](../crates/barman-plugin/src/lib.rs#L99-L112).

**Fix and acceptance:** Carry owner identity with each item and retire exact owned keys. Specify how serialized qualified IDs are resolved and reject ambiguous collisions rather than guessing by prefix or split. Test overlapping dotted package IDs, a failed dotted package, and duplicate qualified keys from distinct owners.

#### R04. Image work is unbounded and metadata blocks AppKit

**Source: async image work and failure records are unbounded, and source stat runs on AppKit.** Two decoders and the raster LRU bound neither job/completion queues nor retained failed keys. Each new unique request can add obsolete work. Rendering also performs `metadata()` even when the image may be cached; a slow filesystem can block UI and host commands. [Queues](../crates/barman-cli/src/images.rs#L344-L375), [metadata and failures](../crates/barman-cli/src/images.rs#L406-L453), [enqueue](../crates/barman-cli/src/images.rs#L488-L514), [render caller](../crates/barman-cli/src/bar.rs#L2415-L2422).

**Fix and acceptance:** Bound/coalesce work by node/request generation, bound completion bytes and failure retention, and stat on workers. Keep the existing raster until the current replacement succeeds. With a stalled fake provider/decoder, assert bounded pending and completed state, responsive UI/control polling, and eventual delivery of the latest request.

#### R05. Content validation misses total node count

**Reproduced: the “bounded” tree caps leaves, not total nodes.** A shallow 257-empty-row Lua declaration passes `config check`; every empty container still costs validation, style/layout objects and potentially a view. [Limits](../crates/barman-core/src/style.rs#L1149-L1177), [public contract](plugin-api.md).

**Fix and acceptance:** Add a total-node budget including containers, shared across item/popup initialization and replacement. Test below/above the limit with a wide empty tree and keep the existing leaf/depth limits. Separately test deserializer behavior on excessive nesting before deciding whether budget checks must move into decoding; no claim about stack exhaustion was verified.

#### R06. Startup rejects healthy packages above the permit cap

**Reproduced: a healthy 17th startup is rejected at concurrency 17.** A fixture of 17 independent packages with one-second initializers loaded 16 and rejected one as a “previous” blocked worker, although the permits were held by the current batch. CLI uses CPU parallelism as its limit. [Batch and gate](../crates/barman-plugin/src/lib.rs#L810-L852), [CLI concurrency](../crates/barman-cli/src/main.rs#L654-L667).

**Fix and acceptance:** Cap batches at admission capacity or schedule through one explicit permit pool with separate handling for abandoned workers. Keep result order and the detached-worker cap. Test more than 16 healthy inputs and a saturated gate with genuinely outstanding timed-out calls.

#### R07. Single-plugin updates under-validate refreshed siblings

**Source: a shared-repository single-plugin update validates only the named sibling as updated.** The refresh replaces all paths sharing the pin, but the management path checks just the named plugin's identity and error. Another refreshed sibling can keep a baseline init error or silently change its manifest ID if nothing references the old ID. [Single vs. sweep](../crates/barman-cli/src/management.rs#L217-L300), [shared refresh](../crates/barman-cli/src/packages.rs#L1137-L1185), [candidate validation](../crates/barman-cli/src/management.rs#L511-L532).

**Fix and acceptance:** Make the refreshed set a return value of repository preparation and share identity/health validation between single and sweep operations. Test shared-pin sibling failure and identity change using local Git fixtures; both must reject publication and retain the prior pin/session. Unrelated failing repositories must still permit recovery.

#### R08. Equivalent Git sources can split pins

**Reproduced at the parser: aliases can split one Git repository into two pins.** `github:owner/project` and `git:github.com/owner/project.git` resolve to the same fetch repository but produce different lock/cache keys. [Parsing](../crates/barman-cli/src/packages.rs#L149-L201), [canonicalization contract](configuration.md#git-packages).

**Fix and acceptance:** Use one canonical repository identity for both syntaxes. Handle existing suffixed pins explicitly; if old canonical and suffixed pins disagree, surface the conflict rather than silently advancing either. Test both spellings in one config, legacy-lock migration, and shared update/pin behavior.

#### R09. Rejected reload waits on candidate shutdown

**Reproduced: a rejected reload waits on candidate shutdown hooks.** A bad candidate containing a successful plugin with a two-second shutdown hook took 2.38 s to report the known rejection. The blocking shutdown API has no deadline; a hook that never returns can hold the loader permit after the UI timeout and block later attempts. [Rejection](../crates/barman-cli/src/main.rs#L156-L176), [shutdown and drop](../crates/barman-plugin/src/lib.rs#L770-L795), [loader deadline](../crates/barman-cli/src/bar.rs#L134-L159).

**Fix and acceptance:** Separate rejection/reporting from cleanup; use bounded cleanup ownership and document what happens if a hook never returns. Do not trade a stalled loader for unlimited detached workers on repeated reloads. Test a stalled shutdown hook, accurate prompt rejection, subsequent reload and bounded retirement.


### P2/P3: correctness and developer workflow

#### R10. Synchronous events can return stale replies

**P2 · Reproduced:** synchronous `PluginHandle::event` can return a previous event's result. It enqueues then consumes the UI's shared coalesced slot. A scratch test left `old` pending and synchronously sent `new`; the call returned `old`. [API](../crates/barman-plugin/src/lib.rs#L749-L768), [worker dispatch](../crates/barman-plugin/src/lib.rs#L857-L875).

**Fix and acceptance:** Give synchronous commands a one-shot reply; reserve coalescing for UI submissions. Test a pre-existing async result, concurrent synchronous callers, a previous event completing after deadline and a disconnected worker.

#### R11. Items without content pass validation

**P2 · Reproduced:** an item without `content` passes `config check` and counts as visible, contrary to the documented required field. `#[serde(default)]` gives it an empty row. [Item schema](../crates/barman-core/src/lib.rs#L335-L345), [Lua contract](plugin-api.md).

**Fix and acceptance:** Require content in deserialization while keeping Rust `Default` where useful. Test missing content versus an explicitly empty row, and validate both checked-in Lua examples.

#### R12. Package edits discard entry comments

**P2 · Reproduced:** installing a local package dropped the comment attached to an existing `packages` entry. `set_packages` clears and reconstructs the array when it changes, and the array-of-tables path rewrites the representation. [Array edits](../crates/barman-cli/src/changeset.rs#L58-L72), [conversion](../crates/barman-cli/src/changeset.rs#L408-L429), [preservation contract](configuration.md).

**Fix and acceptance:** Preserve untouched `toml_edit` entries and their decorations, or explicitly narrow the format-preservation promise for transformations TOML cannot represent. Test install/remove with per-entry and trailing comments, collection edits, and array-of-tables where representable. Existing tests on unrelated comments do not cover entry decorations.

#### R13. A press can survive across reload

**P2 · Source:** bar mouse-up can reach the new session after mouse-down in the old one if IDs match. Both session install paths close popup state but retain bar selection state. [Direct swap](../crates/barman-cli/src/bar.rs#L481-L514), [published swap](../crates/barman-cli/src/bar.rs#L545-L578), [release](../crates/barman-cli/src/bar.rs#L681-L701).

**Fix and acceptance:** Clear pressed state or bind a press to a session generation. Reconcile hover explicitly when swapping sessions. Test press → reload with identical IDs → release, and a fresh post-reload click.

#### R14. Failed font registration is never retried

**P2 · Source:** CoreText registration marks a path seen before registration succeeds. A repaired file at the same path will not be retried. [Font registration](../crates/barman-cli/src/bar.rs#L198-L226).

**Fix and acceptance:** Record successful outcomes only; distinguish benign “already registered” from a real failure if required by CoreText. Test failed registration followed by repair/reload; do a native smoke check.

#### R15. Reparented nodes lose retained state

**P2 · Source:** retained views match keys only among a parent's existing children. Reparenting a stable image node drops its previous raster despite the surface-wide stable-key promise; a pending replacement may then show blank. [Reconciliation](../crates/barman-cli/src/bar.rs#L2524-L2549), [contract](adr/0002-interactive-surfaces-popups-and-images.md).

**Fix and acceptance:** Decide whether IDs preserve view state across reparenting; reconcile named nodes surface-wide if yes, otherwise state the parent-local limit. Test moving a named image between containers while replacement is pending.

#### R16. The documented latency example cannot run

**P2 · Reproduced:** the documented latency example fails on legacy flat `text` and leaves its temp directory. The baseline tests compile it without running it. [Fixture](../crates/barman-plugin/examples/latency.rs#L20-L60), [documented command](performance.md#run).

**Fix and acceptance:** Use current content and structured events; use a temp-directory guard. Run `cargo run --locked -p barman-plugin --example latency -- 1 1` as a smoke gate. Re-establish measurements before using old numbers to assess clones.

#### R17. The declared Rust floor is unsupported

**P2 · Metadata verified:** the nominal Rust 1.75 floor is neither inherited by the three crates nor compatible with the locked graph. The lockfile uses format 4; the macOS resolve includes `indexmap`/`hashbrown` requiring 1.85 and `mlua` requiring 1.79. [Workspace declaration](../Cargo.toml#L5-L9), [lockfile](../Cargo.lock#L1-L4).

**Fix and acceptance:** Choose a supported floor, inherit it in every crate, and run locked builds on the actual minimum plus the regular toolchain. 1.85 is a dependency lower bound, not an asserted working floor. An actual 1.75 build was not run.

#### R18. Local-only update creates a package lockfile

**P3 · Reproduced:** `plugin update` on a defaults-only local setup creates a package lockfile despite there being no Git packages. [Attach candidate](../crates/barman-cli/src/management.rs#L391-L395), [publish](../crates/barman-cli/src/packages.rs#L1202-L1222), [documented behavior](configuration.md#plugin-management).

**Fix and acceptance:** Publish a lock only when package state requires it. Test no config, defaults-only local packages, and defaults-only Git packages separately; avoid changing the intentional Git-update config materialization without deciding its contract.

#### R19. Plugin option ordering is inconsistent

**P3 · Reproduced:** `plugin install --config PATH SOURCE` mistakes the option for the source, while `plugin update --config PATH ID` accepts the ordering. [Argument parser](../crates/barman-cli/src/management.rs#L858-L895).

**Fix and acceptance:** Parse options and positionals in one pass shared across plugin actions, or document enforced ordering consistently. Add table-driven cases for placement, missing values, `--`, and unexpected positionals before considering a parser dependency.


## Ownership and module design

The textual scan found **181 production `.clone()` calls**, not 181 heap allocations. `Arc::clone`, retained Objective-C objects, cross-thread messages and candidate-owned snapshots have real ownership requirements. Extra Clippy lints flagged **3** redundant clones (`images.rs:437`, `layers.rs:87`, `server.rs:322`) and **8** needless-by-value candidates; review the latter for ownership intent before changing interfaces. No `clone_on_copy` or `unnecessary_to_owned` findings were emitted. Prefer these changes, in order:

1. **Render from borrowed content where possible.** `measure_item` clones the full content tree; popup measurement clones it twice and traverses styled metrics twice ([bar measure](../crates/barman-cli/src/bar.rs#L1518-L1566), [popup measure](../crates/barman-cli/src/bar.rs#L1900-L1940)). Pass borrows through measure/place/render within one frame and carry computed metrics forward. Retain owned state only when it must survive a mutation or a frame. Compare allocations/frame and update latency on the same popup fixture before changing cache or ownership architecture further.
2. **Remove startup copies at the seams.** `inspect_config_with_paths` clones owned path/settings pairs into the worker input, then builds multiple owned trees for runtime, report, validation and rendered groups ([input preparation](../crates/barman-cli/src/main.rs#L635-L653), [item collection](../crates/barman-cli/src/main.rs#L668-L684), [render groups](../crates/barman-cli/src/main.rs#L490-L513), [worker batching](../crates/barman-plugin/src/lib.rs#L810-L852)). Keep slot indices separate, move inputs once, build a borrowed qualified-ID index for validation, and move declarations into their final owner when the report is no longer needed. Reuse computed node ID sets per item. Measure startup separately; do not make every item an `Arc` to reduce a count.
3. **Make inspection one module with explicit phases.** The binary entry module owns a roughly 280-line function that discovers manifests, loads Lua, builds diagnostics, validates style/layout, and recursively scans fonts (even for headless checks and failed slots). Separate discovery, validated declarations/typed diagnostics, and renderer-only asset collection. Replace `PackageSlot`'s coupled `Option`s with states that carry the required path/manifest. Test startup degradation and strict reload through the same fixture seam; collect fonts only for eligible rendering packages and make asset scan failure observable when relevant.
4. **Extract a host lifecycle state machine, not a second render loop.** `bar::run_host` is roughly 930 lines before its next top-level function. Reload/publication completion paths each handle session swap, interaction cleanup and reply with multiple `Option` slots and flags. Centralize session installation and encode `Starting`, `Ready`, `Loading`, `Publishing` and `Stopping` as explicit states/transitions where appropriate. Return actions from pure transitions; execute them in the AppKit adapter. Preserve the staged publication authorization and unknown-outcome semantics. Land R01/R09/R13 as regressions before or alongside this refactor.
5. **Replace string-based decisions at module seams.** The server infers transport absence from `starts_with("cannot connect to Barman:")`; package update splits display diagnostics on `"; "` and compares text to decide what is new ([server](../crates/barman-cli/src/server.rs#L535-L541), [management](../crates/barman-cli/src/management.rs#L496-L532)). Introduce typed IPC outcomes and diagnostics keyed by subject/kind, with text formatted at the CLI boundary. Keep rendering and user-facing text independent of these decisions. Regression: change diagnostic wording and include delimiter text without changing update or connection classification.

## Proposed rules for humans and agents

These are **proposed**. No lint levels, workflow files or `AGENTS.md` rules changed in this audit.

| Rule | Enforcement and exception |
| --- | --- |
| Use standard formatting and a tested Rust floor. | Gate on macOS with `cargo fmt --all -- --check`, `cargo test --workspace --locked`, and `cargo clippy --workspace --locked --all-targets -- -D warnings`. Record the toolchain and add the agreed minimum as a second locked build. Do not use blanket `clippy::pedantic`, `restriction`, or `nursery`. |
| Keep recoverable failures out of panics. | Deny production `clippy::unwrap_used` first (`cargo clippy --workspace --locked --lib --bins -- -D clippy::unwrap_used`). The test suite may use `unwrap`/`expect` in fixtures and assertions. Start `expect_used` as a targeted audit; remove proven redundant invariants using types, matches or typed errors. Any retained panic boundary needs a narrow exception and a comment explaining the invariant, not `unwrap` renamed to `expect`. Review `unreachable!` too; `clippy::panic` alone does not count those. |
| Borrow for inspection, move for handoff, clone when there are two owners. | Enable `redundant_clone` after its three fixes; audit `needless_pass_by_value` rather than denying it immediately. New deep copies in event/render loops need an ownership/lifetime reason; a performance claim needs a measurement. Favor direct borrowed views and owned channel messages over broad lifetime parameters or gratuitous `Arc`s. Use `Arc::clone(&value)` to make shared ownership obvious. |
| Keep native obligations explicit and local. | `clippy::undocumented_unsafe_blocks` produced **77 production diagnostics**: audit by module, add `// SAFETY:` with the actual thread, pointer/handle lifetime, ownership or aliasing requirement, and progressively tighten the lint. Require `# Safety` for unsafe interfaces and explicit unsafe operations inside unsafe functions (`unsafe_op_in_unsafe_fn`, roll out separately). Prefer typed wrappers that carry `MainThreadMarker`/ownership. Documentation debt does not by itself prove unsoundness. |
| Keep failure and work policies explicit. | Do not discard meaningful I/O or thread errors with `.ok()`/`let _ =`; annotate deliberate best-effort cleanup. For a new worker or queue, state capacity, full-queue policy, timeout, cancellation/retirement behavior, and owner. Keep AppKit free of blocking filesystem/process operations. Add regression tests for error paths and load bounds. |
| Put each behavior behind one testable interface. | Do not duplicate validation logic for single vs. batch commands. Use stable IDs and typed states for identity/decisions rather than splitting display strings. Use pure functions for state transitions, compare fixtures across lifecycle paths, and avoid moving an entire large file simply to meet a line-count target. |

Start with a small macOS gate and the zero-debt unwrap rule. Write the longer conventions in a Rust contributor guide linked from `AGENTS.md` after agreement. Clean the unsafe and `expect` backlog in scoped changes before promoting those audits to gates. Keep test assertions ergonomic and avoid workspace-wide suppression of production lint debt.

## Verification and recommended sequence

- **Baseline green:** `cargo fmt --all -- --check`; `cargo test --workspace --locked` (**206 passed**); `cargo clippy --workspace --locked --all-targets -- -D warnings`. The optional-lint inventory used `cargo clippy --workspace --locked --bins --lib` with `-W` for `unwrap_used`, `expect_used`, `panic`, `clone_on_copy`, `redundant_clone`, `unnecessary_to_owned`, `needless_pass_by_value`, `implicit_clone`, `undocumented_unsafe_blocks`, and `missing_safety_doc`.
- **Additional checks:** isolated CLI fixtures and scratch Rust checks for the reproduced findings; no changes to the running user's Barman instance or installed plugins. Repo-key scratch check and stale synchronous result check observed their stated failures; the startup admission repro used unique package IDs and `context.run` to avoid unrelated shell serialization in the first fixture. macOS filtered `cargo metadata --locked --offline` verified the version declarations. The manual smoke examples are not yet checked-in regression tests.
- **Limits:** no native visual/pointer/font smoke, macOS minimum-version or Intel run, allocation profile, external plugin compatibility scan, or Git network verification in this audit. Preserve documented limitations: trusted Lua, blocking native calls cannot be forcibly terminated, and manual reload is all-or-nothing. The audit does not change milestones 6–9 or 11 acceptance.

1. **Host operability:** R01/R02 plus a typed IPC/readiness seam; encode the existing failure in a test before changing it.
2. **Isolation and bounded work:** R03/R04/R05/R06/R09; land independently with queue, renderer and lifecycle fixtures. R13 fits the session-swap work.
3. **Package consistency:** R07/R08 together in design, separately in regressions; then R12/R18/R19 as smaller patches.
4. **Developer baseline:** R16/R17 and the first lint gate can land independently. Handle R10/R11/R14/R15 in focused patches; profile the rendering and inspection copy paths after the fixture is current. No blanket clone or panic cleanup PR.
