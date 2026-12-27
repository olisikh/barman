# Interactive surfaces, popups, and images

**Status:** accepted design for [milestone 11](../roadmap.md#milestone-11-interactive-surfaces-popups-and-images). Work units 11.2–11.8 (node/popup contracts, tree-preserving layout/view pipeline, pointer/event routing, async image leaf/pipeline, host-owned popup surfaces/lifecycle, the Spotify artwork popup proof, and final documentation/integration verification) are implemented; this ADR is the accepted design for the delivered milestone 11 surface model.

Barman is pre-alpha. This decision extends the content and interaction contract in place without an API-version bump or compatibility adapter. It builds on [ADR 0001](0001-widget-styling-and-interaction.md): appearance remains user-owned and typed, Lua exchanges data rather than AppKit objects, plugin callbacks stay on workers, and the renderer uses public AppKit APIs only.

## Context

The composable content tree in milestone 9 is a layout tree, not yet an interaction tree:

- `ContentStyle` only supports `font`, `icon`, and `foreground` on leaves; containers reject style fields. Popup rows therefore cannot own backgrounds, borders, padding, corner radius, or state styling.
- Content nodes have no stable ID or action. Events are item-scoped (`handlers[item].click`) and cannot identify a control inside a popup or composite widget.
- The AppKit renderer flattens containers with `collect_leaves()` into `LeafView`s. Layout and hit testing know item border boxes, not node boxes.
- There is one bar `NSWindow`; no popup panel, anchor computation, screen clamping, outside-click dismissal, or popup lifecycle exists.
- Hover state is inferred from `MouseMoved` over the bar, with no reliable enter/exit tracking across the bar and a popup. Click fires on mouse-down rather than mouse-up inside the pressed node.
- `icon.kind = "image"` loads `NSImage` synchronously on the AppKit thread from a path during render, with no async decode, cache, size/fit contract, or large-file protection.
- Style overrides are keyed only by item (`[items."<plugin>.<item>".style]`), leaving popup roots and individual nodes unstyleable by users.
- The current content tree, style cascade, plugin worker model, and declarative `NSMenu` menus are useful foundations and remain valid.

This decision defines the missing interaction surface model before implementing popups and images so those features do not require a parallel renderer or a throwaway popup-only contract.

## Decision

### 1. A general styled node tree

Replace the leaf-only content contract with a tree of styled, addressable nodes shared by bar items and popups. The existing `row`, `column`, `text`, and `icon` kinds remain; add a first-class `image` leaf and optional node metadata.

Every node supports:

- Optional `id`, unique within its surface tree. Node IDs are stable user-facing style/action keys, like qualified item IDs; renaming one is a breaking change. IDs are optional: an unnamed node can carry plugin-provided style and inherit parent style, but cannot be targeted by user overrides. Duplicate IDs in one tree are rejected with a diagnostic, and user override paths referencing unknown node IDs are diagnosed.
- Optional `action` string identifying what activation means to the owning plugin. A node with an action is interactive and receives host-managed `hover` and `pressed` states.
- Full box style (background, foreground, padding, margin, corner radius, border, width/height, and applicable alignment) in addition to leaf typography/icon fields. Containers may be painted and clipped; leaves inherit resolved parent styles unless overridden.
- Optional named `states` for plugin-declared conditional appearance, composed with host `hover` and `pressed` states.
- Optional children for `row`/`column`; leaves remain bounded, validated, and depth-limited. Existing deterministic limits and diagnostics apply to the generalized tree.

The existing `item.style` and `item.states` cascade remains the root contract for bar items. A popup root is a surface root with the same typed style semantics. Child nodes inherit their resolved parent style and layer their own plugin style and user overrides on top.

User override paths are explicit and scoped to the surface that owns the node:

```toml
[items."spotify.now_playing".nodes.meta.style]
foreground = "#cdd6f4"

[items."spotify.now_playing".popup.style]
background = "#1e1e2e"
padding = 12
border = { color = "#89b4fa", width = 1, radius = 10 }

[items."spotify.now_playing".popup.nodes.art.style]
border = { radius = 8 }

[items."spotify.now_playing".popup.nodes.play.style]
background = "#313244"

[items."spotify.now_playing".popup.nodes.play.states.hover.style]
background = "#45475a"
```

Precedence within a surface tree follows the existing principle: host/bar defaults and user theme apply first; plugin root and node styles provide widget defaults and inheritance; user root and node overrides win; matching state styles apply after base styles in host `hover`, host `pressed`, then plugin semantic order. Concretely, a child inherits inheritable typography, icon, and foreground properties from its parent's resolved style (including inherited active-state values); box properties such as background, padding, margin, border, radius, and dimensions remain per-node. The child then applies plugin node base style, plugin node matching state defaults, user node base style, and matching user node state styles. A node's user state override applies after its user base style and inherited parent properties. Invalid node IDs, duplicate IDs, unknown node states, and malformed styles produce diagnostics rather than silently falling back.

Plugin updates may replace a full content tree or popup content tree; partial item updates preserve unrelated fields as today. Node additions/removals are reconciled by stable key, not traversal-only leaf order, so retained views, hover state, and in-flight image loads do not jump between controls.

### 2. Surfaces and host-owned popups

Introduce a surface abstraction: a bar item is a surface anchored in the bar window, and a popup is a surface anchored to an owning item. Both use the same node model, style resolver, measurement/layout engine, retained views, and hit-testing.

A plugin declares a popup on an item:

```lua
items = {
  {
    id = "now_playing",
    content = { ... },
    popup = {
      trigger = "hover", -- "hover", "click", or "right_click" in the first slice
      placement = "below", -- preferred side; host may flip/clamp
      content = {
        type = "row",
        gap = 10,
        align = "center",
        children = {
          {
            type = "image",
            id = "art",
            source = "/path/from/plugin/cache",
            width = 64,
            height = 64,
            fit = "cover",
            style = { border = { radius = 8 } },
          },
          {
            type = "column",
            id = "meta",
            gap = 2,
            children = {
              { type = "text", id = "title", text = "Song title" },
              { type = "text", id = "artist", text = "Artist", style = { foreground = "#a6adc8" } },
            },
          },
          {
            type = "icon",
            id = "play",
            action = "play_pause",
            icon = { kind = "sf_symbol", value = "play.fill" },
            style = { padding = { left = 6, right = 6, top = 6, bottom = 6 } },
          },
        },
      },
      style = {
        background = "#1e1e2e",
        padding = 12,
        border = { radius = 10 },
      },
    },
  },
}
```

The plugin owns popup content, default style, trigger metadata, and action IDs. The host owns windows, anchoring, placement, dismissal, and lifecycle. Plugins never create or position AppKit windows.

For the first implementation:

- `trigger = "hover"` opens while the owning item is hovered and closes after the pointer leaves both anchor and popup for a short grace period (initially 150–250 ms).
- `trigger = "click"` toggles on item click; outside clicks dismiss.
- `trigger = "right_click"` opens a styleable custom panel instead of the item's native `NSMenu`. Items with `menu` and no custom right-click popup continue to use `NSMenu`, preserving native menu behavior.
- `manual` triggers are reserved/deferred until an explicit host open/close event contract exists; the first slice supports `hover`, `click`, and `right_click` only.

Popup panels use public AppKit APIs: a nonactivating borderless panel at a level above the bar and below the menu bar/status items, transparent where content is transparent, joining all spaces and ignoring cycle like the bar. Placement uses the owner item's border-box frame converted to screen coordinates, prefers below, flips above or shifts horizontally when needed, and clamps to the visible frame of the screen containing the anchor. The bar itself remains primary-screen only until separate multi-display work; popup anchoring must not bake primary-screen assumptions into its API.

Popup lifecycle is host-owned and integrated into the existing nonblocking AppKit loop. Opening and closing never call Lua synchronously. Item removal, plugin failure, strict reload, or a removed popup declaration closes the affected popup without dispatching events to stale nodes. Open popup content updates in place when the plugin publishes a new popup snapshot or partial field. The first implemented slice keeps one active popup at a time, uses a 4-point anchor gap and a 200 ms hover leave grace period, and places the nonactivating non-key panel above the bar. The current [window levels](../architecture.md#multi-display-bars) keep both below native system overlays. Click/right-click popups persist until dismissal and are not replaced by hovering another item; adjacent hover-popup replacement waits for the current hover popup’s leave grace. Pointer hit testing and outside-button dismissal use delivered mouse-down events plus current global pointer/button state, so dismissal works without focus activation.

### 3. Pointer, activation, and event semantics

- Use active-always tracking areas and host-managed pointer regions for reliable enter/exit even when the pointer is stationary or leaves the bar/popup. Do not infer all hover transitions from a single window's `MouseMoved` stream.
- Send `click` on mouse-up only when the press began on the same node and the pointer is still inside its interactive border box; cancel on release outside. Right-click and menu behavior remain distinct.
- Extend structured plugin events with optional `target` (node ID) and `action` (node action string), while keeping the existing item-level handlers and nonblocking bounded queue. A root/bar item click has no node target unless the item root itself declares one.
- Host-managed `hover` and `pressed` states apply per interactive node as well as to the owning item. Plugin semantic states remain supported for items and may be extended to nodes where useful.
- Keep native `NSMenu` selection and `menu_action` behavior intact. Custom popups are a separate declarative surface, not a replacement for native menu accessibility and keyboard behavior in the first slice.

### 4. Reusable layout and retained views

Introduce an AppKit-free layout pass that produces a layout box tree for both surfaces: border-box frames, content boxes, clipping rectangles, leaf placements, and interactive hit regions. Measurement uses existing AppKit fonts/icons plus image intrinsic sizes and fit rules.

The renderer retains keyed views per surface/node instead of flattening leaves. Containers paint backgrounds, borders, and corner radii; children retain text, icon, and image views where needed. Bar rendering preserves the current measured geometry, item margins, spacing, group anchors, overflow bands, and clipping. Popup rendering uses intrinsic content sizing with width/height constraints and deterministic clipping; scrolling or virtualized content is deferred.

Hit testing walks the topmost surface's interactive boxes, respects transparent margins, and returns the deepest interactive node (or item root). The existing item-level hit tests remain the fallback for items with no interactive descendants.

### 5. Images

Add a first-class `image` leaf rather than overloading icon typography:

- `source` is a local filesystem path (typically under `context.package_dir` or `context.cache_dir`). The host does not download from URLs or manage authentication in the first slice; trusted plugins fetch files into `cache_dir` from their worker.
- Explicit leaf `width` and `height` (positive logical dimensions) are required; node box style width/height can still override the border box like any styled node. `fit` controls how the decoded image maps into the resulting content box: `contain` fits the whole image preserving aspect and letterboxes; `cover` fills the box preserving aspect and center-crops overflow; `fill` stretches to the exact box (ignoring aspect); `none` draws at native pixel dimensions interpreted as logical points, centered and clipped; `scale_down` uses native size when it fits and otherwise behaves like `contain`. Optional `style.border.radius` and clipping apply like other node boxes.
- Tint is opt-in via `template = true` and uses the resolved `style.foreground`; the default `template = false` renders album artwork untinted.
- Decode and scale off the AppKit main thread using public ImageIO/CoreGraphics APIs, using thumbnail/max-pixel decode options so the decode allocation stays bounded even if file metadata is misleading. Cache decoded rasters by source path, file metadata (length + modification time), fit, output box pixel dimensions, and backing scale. Initial caps are 4096 px per source/display dimension, 32 MiB source file, 64 MiB decoded bytes per image, and a 128 MiB LRU cache budget. Retain the previous image in the view while a replacement decodes or fails; emit one deterministic diagnostic per failed cache key for missing, invalid, over-limit, or local-path-violating sources.
- View retention avoids reloading unchanged images on ticks or unrelated item updates. Removing the ad-hoc `icon.kind = "image"` path is an explicit pre-alpha breaking change: the image leaf replaces it in place, with all callers, plugins, examples, config/view serialization, tests, and docs migrated in the same change. The removed icon kind is rejected with a diagnostic rather than kept as a second contract.

### 6. Updates, reload, and failure

- `ItemUpdate` gains an optional popup field. Supplying `popup` replaces the complete popup declaration; omitting it preserves the current popup, and an open popup reconciles against the replacement. Content tree updates replace their owning tree as today, while unrelated item fields merge as before. A removed popup declaration closes its panel.
- A plugin callback failure suppresses that plugin's items and closes its popups. Reload closes open popups before swapping the session so stale plugin handles cannot receive actions.
- Native menus remain host-presented; custom popups are closed if their owner item becomes hidden, removed, or fails.

## Considered options

- **Popup-only renderer.** Rejected: it would duplicate style resolution, measurement, clipping, hit testing, and image handling, and leave bar composite widgets unable to use node actions.
- **Plugin-owned popup windows or AppKit objects.** Rejected for thread ownership, focus/lifecycle races, reload safety, and testability.
- **Making every popup a synthetic layout item.** Rejected: popups are transient overlays anchored to an owner, not bar membership, and must not participate in explicit `[layout]` ordering.
- **Extending `NSMenu` into the rich popup surface.** Rejected: `NSMenu` is not styleable like bar elements and cannot express arbitrary image/text/layout trees. It remains the native lightweight menu path.
- **Loading images synchronously or in Lua.** Rejected: synchronous main-thread decode blocks the UI; Lua-to-AppKit image objects break the data boundary. Plugins fetch files, the host decodes/caches.
- **CSS/WebKit or arbitrary AppKit exposure.** Rejected for performance, integration, and the existing typed, finite style model.
- **Requiring a certificate-backed signing or private window API for popups.** Rejected/unrelated: popups use public AppKit windows; the existing signed app-bundle TCC identity remains separate.

## Consequences and open details

This expanded the core model and AppKit renderer and required coordinated in-place updates to `Content`/`Style` types, plugin parsing and validation, config view/check serialization, user override resolution, renderer views/hit testing, and existing plugins/examples. Bar items and popups now share the same style resolver, layout/hit testing, retained views, async image pipeline, and target/action event contract. Implementation work, dependencies, and acceptance evidence are tracked in [milestone 11](../roadmap.md#milestone-11-interactive-surfaces-popups-and-images).

Deferred details: popup keyboard navigation/accessibility for custom panels, scrolling or large-content virtualization, nested/dynamic native menus, imperative manual popup events, and host-managed remote image fetching. Multi-display bar placement is implemented as one bar per screen, with popups clamped to the screen containing their anchor. Text wrapping and rich typography inside popups are limited to the existing measured text contract unless a concrete widget requires more.
