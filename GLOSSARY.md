# Barman

Barman is a native macOS status bar assembled from trusted Lua plugins and user-owned configuration and theming. This glossary fixes the vocabulary for the styling and interaction model.

## Language

**Item**:
The canonical host-rendered unit declared by a plugin, with a stable ID, content, style defaults, optional states, and optional menu.
_Avoid_: Widget when referring to the plugin or host contract; use **Item**.

**Widget**:
The user-facing synonym for an **Item**, used by CLI commands such as `barman config layout select` and by layout terminology.
_Avoid_: Using Widget in plugin API contracts; use **Item**.

**Layout**:
The user-owned ordered membership of the bar, stored as left, center, and right item-ID arrays; its order is the rendered order.
_Avoid_: Implicit or automatically reflowed ordering.

**Qualified item ID**:
The ownership identifier `<plugin-id>.<item-id>` used by explicit layout entries and reflected by `[plugin=<id>]` / `[item=<local-id>]` selector attributes. Style selectors use local IDs (`#id`) with optional plugin/item qualifiers.
_Avoid_: Treating local item IDs as globally unique across plugins.

**Style**:
The typed visual properties of an **Item**, such as typography, colors, padding, border, and icon presentation.
_Avoid_: Treating style as plugin behavior or raw AppKit objects.

**Item defaults**:
The lower user style layer from `default.toml` (or global selector rules) applied before `config.toml` overrides. Individual items, nodes, popups, and their states can specify more precise selector rules.
_Avoid_: Plugin-specific color or font option sets as the primary styling mechanism.

**State**:
A named style overlay on an **Item**, such as hover, pressed, warning, or active.
_Avoid_: Encoding every visual variation as a separate item.

**Handler**:
A Lua callback registered for an **Item** and an **Event**, executing on that plugin's worker.
_Avoid_: Calling Lua synchronously from the AppKit thread.

**Event**:
A structured interaction or lifecycle message from the host to a plugin, such as tick, click, hover, or menu action.
_Avoid_: Plain string events in new plugin contracts.

**Menu**:
A declarative list of actions and separators attached to an **Item**, presented by the host as a native context menu.
_Avoid_: Passing native `NSMenu` objects through the plugin API.
