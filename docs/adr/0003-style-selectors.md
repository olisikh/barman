# CSS-like style selectors

**Status:** implemented for the selector schema, source-layer cascade, semantic classes, validation, and migration. The optional style-resolution inspection CLI described in Validation and observability remains deferred. Legacy `[bar.items]` and `[items]` sections are removed; legacy configuration is rejected rather than retained as an alias.

## Context

Barman already separates plugin behavior from user-owned appearance: plugins supply content, interactions, and typed style defaults; users override appearance through configuration. The style schema is finite and typed, and the renderer consumes resolved styles without knowing where they came from.

The current addressing model is path-based:

```toml
[bar.items]
foreground = "#cdd6f4"
padding = { left = 6, right = 6, top = 2, bottom = 2 }

[items."spaceman.space-1".nodes.workspace-number.style.icon.font]
name = "JetBrainsMonoNF-Bold"
size = 13

[items."spotify.icon".states.error.style]
foreground = "#f7768e"
icon.color = "#f7768e"
```

This works for individual overrides but becomes repetitive and fragile as the bar grows:

- Styling a family of items or nodes requires enumerating every generated qualified ID. A Spaceman theme with twenty workspaces repeats the same two node overrides twenty times.
- Styling the same semantic state across several Spotify items repeats the full state override for each item.
- Node overrides require a stable node ID. Structurally clear but unnamed nodes cannot be addressed by user configuration at all.
- Global appearance, plugin defaults, exact overrides, and states live in different sections with different precedence rules. Users must know which layer currently wins before choosing where to put a property.
- Configuration is generated in Nix and layered through `default.toml` and `config.toml`. TOML table order and generated attribute order cannot provide a reliable CSS-style "last rule wins" cascade.

Barman does not need a CSS engine, WebKit, or arbitrary AppKit styling. It needs a concise, deterministic, typed way to address the existing item, node, and popup style targets.

## Decision

### 1. One `[style]` selector table in each configuration layer

All user-owned style declarations live in a single top-level `[style]` table. Its keys are selectors and its values are the existing typed `Style` schema:

```toml
[style."item"]
foreground = "#cdd6f4"
padding = { left = 6, right = 6, top = 2, bottom = 2 }

[style."#workspace-number"]
icon.font = { name = "JetBrainsMonoNF-Bold", size = 13 }

[style."item[plugin=spotify][state=error]"]
foreground = "#f7768e"
icon.color = "#f7768e"
```

The same shape appears in `default.toml` and `config.toml`. There is no separate selector subsection and no special defaults subsection. The style table itself is the selector map.

`[plugins.<id>]` remains behavior and semantic configuration, such as refresh intervals, thresholds, formatting, and executable paths. Plugin visual defaults remain part of plugin item, node, and popup declarations. Layout membership and order remain in `[layout]`. Bar geometry and display scope remain in `[bar]`.

The target schema replaces `[bar.items]`, `[items]`, and the proposed separate `[styles]` or `[style.selectors]` containers. Because Barman is pre-alpha, implementation updates the schema, plugins, examples, dotfiles defaults, tests, and documentation together. Existing sections may be accepted temporarily as deprecated aliases during migration, but they are not part of the target contract.

### 2. Selectors address the existing styleable tree

A selector matches styleable targets in the logical tree:

```text
bar
└─ item (root)
   ├─ content nodes: row, column, icon, text, image
   └─ popup (root)
      └─ popup content nodes
```

The initial grammar is intentionally small:

```text
selector   = compound (combinator compound)*
combinator = " " | ">"
compound   = [type] (id | class | attribute)*
```

Type selectors correspond to existing target kinds:

```text
item  popup  row  column  icon  text  image
```

Supported selectors:

| Selector | Matches |
| --- | --- |
| `icon` | Every icon content node |
| `#workspace-number` | Every target whose local stable ID is `workspace-number` |
| `.control` | Every target declaring the `control` class |
| `item#icon` | Only item roots whose local ID is `icon` |
| `[plugin=spotify]` | Targets owned by the Spotify plugin |
| `[item=now_playing]` | Targets owned by that local item |
| `[state=error]` | Targets currently in the `error` state |
| `[action]` | Interactive nodes with an action |
| `[action=play_pause]` | Nodes with that exact action |
| `[section=right]` | Item roots placed in the right bar section |
| `item > row` | Direct child |
| `item[plugin=spaceman] #workspace-number` | Descendant match |

Every part of a compound selector is optional except that at least one type, ID, class, or attribute participates. The common case is just `#id`:

```toml
[style."#status"]
foreground = "#cdd6f4"
```

`#status` means every target with that local ID, whether an item root or a node. A type is added only when target kind matters, such as distinguishing an item root from a text node with the same ID.

`plugin` and `item` are ownership attributes available on nodes and popup nodes, so scoping does not require an ancestor unless state or section context is also needed. `state` tests the target's own active states; an ancestor combinator applies an item's state to its descendants:

```toml
[style."icon[state=error]"]
icon.color = "#f7768e"

[style."item[plugin=spaceman][state=active] #workspace-number"]
foreground = "#f38ba8"
```

IDs and classes use CSS identifier syntax. Arbitrary ID strings remain addressable with `[id="arbitrary value"]`. Attribute values support identifiers and quoted strings. `state` is a set-valued attribute: `[state=error]` tests membership in the active state set. `action` supports presence testing and exact matching.

The initial grammar does not include selector lists, positional selectors, sibling combinators, negation, or arbitrary pseudo-classes. Those can be added without changing the `[style]` shape if concrete widgets need them. Unknown types, attributes, operators, and malformed selectors are rejected rather than ignored.

### 3. Plugin qualifiers are optional

IDs are local plugin identities, not global keys. Selector IDs are matchers:

- `#status` matches every target with local ID `status` across all plugins.
- `item#icon` matches every item root with local ID `icon`.
- `item[plugin=spotify]#icon` narrows the match to Spotify.

Matching multiple targets is not a collision error. It is the normal way to style a shared ID, node kind, or class. `[plugin=...]` is used only when a collision must be narrowed or a plugin-wide group is intended. Specificity then resolves overlap naturally: `item[plugin=spotify]#icon` is more specific than `item#icon`.

### 4. Stable IDs and semantic classes

Existing qualified item IDs and stable node IDs remain stable user-facing identifiers. `#id` targets them exactly.

A plugin may additionally declare semantic classes on items, nodes, and popup nodes:

```lua
classes = { "control", "transport" }
```

Classes provide reusable styling hooks when different IDs should share a rule:

```toml
[style."item[plugin=spotify] .control[state=error]"]
foreground = "#f7768e"
icon.color = "#f7768e"
```

Classes are style metadata only. They do not affect layout, interaction, actions, or event dispatch. Renaming a stable item ID, node ID, or declared class is a breaking change for user configuration; plugins may add classes without breaking existing selectors. Existing plugins need no immediate changes because their existing IDs already work through `#id`.

### 5. Ordered source layers, specificity within a layer

The cascade is ordered by configuration source:

```text
built-in host defaults
< plugin style declarations
< default.toml [style]
< config.toml [style]
```

The plugin layer includes plugin item, node, and popup base styles and plugin matching-state styles in the existing state order. The plugin's behavior settings are not part of this style cascade.

A later source layer overrides conflicting properties declared by earlier layers, regardless of selector specificity. Lower layers continue to supply properties that higher layers leave unset. This lets `config.toml` act as the editable override layer over generated `default.toml` defaults, while both sit after plugin defaults.

Within one layer, matching selectors are ordered by specificity:

```text
(id count, class/attribute count, type count)
```

Examples:

```text
icon                                      (0, 0, 1)
.control                                  (0, 1, 0)
item[plugin=spotify]                      (0, 1, 1)
item#play                                 (1, 0, 1)
item[plugin=spotify]#play                 (1, 1, 1)
item[plugin=spotify][state=error]         (0, 2, 1)
```

Source order is deliberately excluded inside a layer. Layered TOML and Nix-generated tables do not preserve authored rule order reliably, so last-declared-wins would make generated configuration fragile. Within a layer:

1. Higher specificity wins for each property.
2. At equal specificity, an unconditioned rule is ordered before a state-qualified rule, and simultaneous state-qualified rules follow the existing state precedence: `hover`, `pressed`, then the plugin semantic state.
3. Any remaining equal-specificity conflict assigning different values to the same property is a configuration error naming both selectors and the affected target or targets.

Same-selector tables in `default.toml` and `config.toml` do not need to merge syntactically. They are separate cascade layers: `config.toml` overrides the fields it declares, and `default.toml` supplies the rest. Partial property merges preserve existing semantics for composite fields such as `icon`, `padding`, `margin`, and `border`.

Selectors are applied per target between plugin styles and inherited values according to the existing node model. Inheritable typography, icon, and foreground values flow from a resolved parent before the child's own plugin and selector styles. Box properties such as background, padding, margin, border, width, and height remain per-node. A selector does not change which properties inherit and does not alter layout or rendering contracts.

### 6. Validation and observability

`barman config check` validates selector syntax and cascade behavior:

- Parse errors identify the selector key and column.
- Unknown target types, attributes, operators, and malformed attribute values are errors.
- Duplicate selectors that differ only in insignificant whitespace are rejected.
- Selectors matching no currently declared target produce a warning, not an error, because plugin updates may introduce targets later.
- Equal-specificity conflicts produce diagnostics naming both selectors and the affected target.
- Unknown classes or states may produce warnings where they can be checked against declarations; generic rules remain valid for dynamic future declarations.

A style-resolution inspection command is deferred from this implementation slice. When added, it should make resolution explainable, for example:

```sh
barman config styles "spotify.icon"
barman config styles "spotify.now_playing" --node title --popup
```

It lists matching rules, their source layer, specificity, and the winning declaration for each property. The host resolves the same selector model for `config check` diagnostics; there is no separate debug-only interpretation.

### 7. Core ownership and implementation boundary

Selector parsing, matching, specificity, and cascade belong in `barman-core`, alongside the typed `Style`, `ItemConfig`, and style resolution code. Compiled selectors and target matching run before producing `ResolvedStyle` values. The AppKit renderer, layout engine, hit testing, and AppKit translation continue to consume resolved styles unchanged.

Resolution builds a target context from existing declaration metadata: plugin ID, owner item ID, local ID, target kind, classes, active states, action, section, and ancestor chain. The existing node resolver seam already receives content metadata and paths; it is extended to carry selector context rather than introducing renderer-specific matching. Compiled selectors can be indexed by target kind, plugin, and stable ID so matching cost remains bounded by the bar's small styleable tree.

Invalid selectors fail configuration validation rather than being silently ignored. Runtime content updates that introduce new nodes re-run matching against the compiled selectors and report diagnostics consistently with plugin update validation.

## Considered options

- **Keep `[bar.items]` and `[items]` plus a new `[styles]` selector table.** Rejected because two override mechanisms and three style containers force users to understand historical layering. One `[style]` table with ordered source layers is smaller and easier to inspect.
- **Add `[style.defaults]` as a separate low-priority user layer.** Rejected once configuration sources themselves define the cascade order. A special defaults section exists only to preserve "plugin styles beat global user defaults", which conflicts with the simpler rule that user configuration layers follow plugin defaults. Global user selectors intentionally override plugin item-root defaults; plugin node styles still apply at their own targets.
- **Flat direct style fields mixed with selector keys in `[style]`.** Rejected because keys such as `icon` are ambiguous between style property names and type selectors. With no defaults subsection, `[style]` contains only selector keys and has no ambiguity.
- **Require plugin qualification for stable IDs.** Rejected because IDs are local identities and unqualified selectors are useful for styling families. Optional attributes provide disambiguation only where needed.
- **Glob patterns over qualified item paths or node paths.** Rejected because they cannot express node kind, classes, actions, ancestry, or state conditions cleanly, and wildcard matches become hard to reason about.
- **Ordered rule arrays with last-rule-wins CSS semantics.** Rejected because array merging breaks layered defaults and generated configuration cannot reliably preserve source order. Ordering by source layer and specificity is deterministic.
- **CSS `!important` or style priority flags.** Rejected. Specificity, ordered source layers, and explicit selectors provide sufficient control without an urgency mechanism that undermines maintainability.
- **Embedding a CSS engine or exposing raw AppKit styling.** Rejected for performance, integration, and the typed style model. Selectors only address existing typed targets and existing properties.
- **Plugin-declared classes as behavior or interaction roles.** Rejected. Classes are public style hooks; actions, states, IDs, and handlers retain their existing behavioral meanings.

## Consequences and open details

This decision replaces path-based style overrides with one selector layer across configuration files. It simplifies common theming, makes unnamed nodes targetable through kind/class context, and removes generated per-item repetition. It also makes the cascade depend explicitly on source layers rather than implicit merge behavior.

Implementation requires coordinated changes to the configuration schema and layering, selector parsing and validation, item and node style resolution, plugin declaration metadata for optional classes, dotfiles defaults, examples, plugins that benefit from semantic classes, and tests. The renderer and typed visual properties remain unchanged; the deferred inspection CLI is noted above.

Deferred details: selector list and negation support if concrete configuration needs them, and the exact command name and output format for the future style-resolution inspection command.
