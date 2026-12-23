# Implementation learnings

Record discoveries that affect future work, with evidence and limitations. Keep current design decisions in [architecture](architecture.md), detailed performance results in [performance](performance.md), and milestone status and acceptance criteria in [roadmap](roadmap.md). Link to them instead of duplicating their contents here.

## Milestone 1: headless plugin foundation

- **Partial failure needs explicit reporting.** A bad or missing manifest can prevent its package ID from being known. The CLI reports the path and preserves healthy package results; layout references with unknown ownership may be uncertain. See [configuration](configuration.md) and `crates/barman-cli/tests/cli.rs`.
- **Worker separation is not a security or timeout boundary.** Lua instruction hooks are cooperative and cannot stop a blocking native call. Explicit shutdown can wait on a stuck callback; dropping a handle queues shutdown without waiting. See [architecture](architecture.md) and `crates/barman-plugin/src/lib.rs`.
- **A headless timing fixture is a baseline, not bar performance.** The recorded run does not measure rendering, OS event delivery, or idle power use. See [performance](performance.md).

## Milestone 2: first visible bar

- **Public AppKit gives a useful first rendering seam without adopting SketchyBar's private window-management approach.** Upstream SketchyBar `src/window.c` and `src/display.c` include `SLS...`/`CGS...` window and space calls, while `src/display_nsscreen.m` uses `NSScreen` geometry. Barman uses Rust AppKit bindings and `NSScreen::mainScreen()` only. Verified a visible Barman clock item in a screen capture while the existing SketchyBar process remained alive; this establishes initial coexistence/rendering only, not spaces, fullscreen, display changes, events or parity.
- **The existing inspect path is reusable for a bar with partial plugin failures.** `run` reuses package inspection/loading, then maps only the already-resolved healthy item IDs into the explicit group arrays or declared positions. This prevents a failed plugin item from reaching the renderer and preserves configured order.
- **Initial rendering is static.** Keeping `PluginHandle`s alive preserves worker/runtime lifecycle, but no app event or timer invokes `on_event`, and returned `ItemUpdate`s are not applied to visible labels. This remains milestone 3 work.
- **Visual sizing is a simple estimate.** Current text field widths are based on character count rather than AppKit text measurement. The follow-up overflow fix preserves normal group anchors when they fit; colliding/oversized groups receive equal non-overlapping bands, with the final item clipped and trailing items omitted. This prevents group overlap and off-screen frames but may truncate text or mis-space proportional fonts/emoji. See `crates/barman-cli/src/bar.rs` tests and [configuration](configuration.md).
- **Transparency requires both color alpha and window opacity agreement.** A translucent `#RRGGBBAA` background now calls AppKit with `setOpaque(false)`; opaque `#RRGGBB`/`#RRGGBBFF` backgrounds retain the opaque-window path. Regression tests cover the alpha boundary.
- **SketchyBar license identity checked, legal analysis not performed.** GitHub repository metadata reports SPDX `GPL-3.0`, and fetched `LICENSE.md` text identifies GNU GPL Version 3. No legal compatibility interpretation was attempted. Source references are recorded in [architecture](architecture.md).

## Recording future work

For each milestone, add findings that would change a future implementation or investigation. Cite the relevant code, test, command or external source; distinguish verified observations from hypotheses and unresolved issues. Update the roadmap's status and acceptance evidence only when supported by validation. Avoid repeating API reference details or treating a planned feature as implemented.
