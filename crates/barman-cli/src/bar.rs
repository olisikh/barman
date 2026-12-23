#![allow(deprecated, unexpected_cfgs)] // cocoa 0.27 remains usable; its replacement is a larger API migration.

use barman_core::{BarConfig, Item};
use cocoa::{
    appkit::{
        NSApp, NSApplication, NSApplicationActivationPolicyAccessory, NSBackingStoreBuffered,
        NSColor, NSScreen, NSTextField, NSView, NSWindow, NSWindowCollectionBehavior,
        NSWindowStyleMask,
    },
    base::{id, nil, NO, YES},
    foundation::{NSAutoreleasePool, NSPoint, NSRect, NSSize, NSString},
};
use objc::{msg_send, sel, sel_impl};

/// Balance an Objective-C +1 ownership claim when this Rust scope ends.
struct RetainedObject(id);
impl Drop for RetainedObject {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.0, release];
        }
    }
}

/// Drain a local autorelease pool on all Rust return paths.
struct PoolGuard(id);
impl Drop for PoolGuard {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.0, drain];
        }
    }
}

/// Run AppKit on the main thread while Lua callbacks remain on dedicated workers.
/// The event loop polls bounded plugin result slots and never waits for Lua.
pub fn run(
    bar: &BarConfig,
    groups: [Vec<(String, Item)>; 3],
    plugins: Vec<barman_plugin::PluginHandle>,
    explicit_layout: bool,
) -> Result<(), String> {
    unsafe {
        let _pool = PoolGuard(NSAutoreleasePool::new(nil));
        let app = NSApp();
        app.setActivationPolicy_(NSApplicationActivationPolicyAccessory);
        let screen = NSScreen::mainScreen(nil);
        if screen == nil {
            return Err("AppKit did not report a primary screen".into());
        }
        let screen_frame = NSScreen::frame(screen);
        let height = f64::from(bar.height);
        let window_rect = NSRect::new(
            NSPoint::new(
                screen_frame.origin.x,
                screen_frame.origin.y + screen_frame.size.height - height,
            ),
            NSSize::new(screen_frame.size.width, height),
        );
        let window = NSWindow::alloc(nil).initWithContentRect_styleMask_backing_defer_(
            window_rect,
            NSWindowStyleMask::NSBorderlessWindowMask,
            NSBackingStoreBuffered,
            NO,
        );
        if window == nil {
            return Err("could not create the AppKit bar window".into());
        }
        let _window_owner = RetainedObject(window);
        window.setLevel_(25);
        window.setOpaque_(if color_alpha(&bar.background) == 255 {
            YES
        } else {
            NO
        });
        window.setHasShadow_(NO);
        window.setBackgroundColor_(color(&bar.background));
        window.setCollectionBehavior_(
            NSWindowCollectionBehavior::NSWindowCollectionBehaviorCanJoinAllSpaces
                | NSWindowCollectionBehavior::NSWindowCollectionBehaviorStationary
                | NSWindowCollectionBehavior::NSWindowCollectionBehaviorIgnoresCycle,
        );

        let mut items: std::collections::BTreeMap<String, Item> = plugins
            .iter()
            .flat_map(|plugin| {
                plugin
                    .items
                    .iter()
                    .map(move |item| (item.qualified_id(&plugin.manifest.id), item.clone()))
            })
            .collect();
        let item_order: Vec<String> = plugins
            .iter()
            .flat_map(|plugin| {
                plugin
                    .items
                    .iter()
                    .map(move |item| item.qualified_id(&plugin.manifest.id))
            })
            .collect();
        let mut group_ids: [Vec<String>; 3] =
            std::array::from_fn(|index| groups[index].iter().map(|(id, _)| id.clone()).collect());
        if !explicit_layout {
            group_ids = groups_from_items(&items, &item_order);
        }
        let mut failed = std::collections::HashSet::<String>::new();
        draw_items(
            window.contentView(),
            screen_frame.size.width,
            height,
            bar,
            &items,
            &group_ids,
        );
        // Explicitly order the window onscreen before entering the event loop.
        window.makeKeyAndOrderFront_(nil);
        app.activateIgnoringOtherApps_(YES);
        let mut next_tick = std::time::Instant::now();
        let mode = NSString::alloc(nil).init_str("kCFRunLoopDefaultMode");
        let _mode_owner = RetainedObject(mode);
        loop {
            let _iteration_pool = PoolGuard(NSAutoreleasePool::new(nil));
            // Process at most one AppKit event, with a short deadline so plugin
            // completions and timer ticks are applied without a blocking callback.
            let date: id = msg_send![objc::class!(NSDate), dateWithTimeIntervalSinceNow: 0.02_f64];
            let event: id = msg_send![app, nextEventMatchingMask: u64::MAX untilDate: date inMode: mode dequeue: YES];
            if event != nil {
                let event_type: usize = msg_send![event, type];
                if event_type == 1 {
                    // NSEventTypeLeftMouseDown
                    let location: NSPoint = msg_send![event, locationInWindow];
                    if let Some(item_id) = hit_test_item(
                        screen_frame.size.width,
                        f64::from(bar.padding),
                        &items,
                        &group_ids,
                        location.x,
                    ) {
                        if let Some((plugin_id, _)) = item_id.split_once('.') {
                            if let Some(plugin) = plugins
                                .iter()
                                .find(|plugin| plugin.manifest.id == plugin_id)
                            {
                                let _ = plugin.try_event("click");
                            }
                        }
                    }
                }
                let _: () = msg_send![app, sendEvent: event];
            }

            let now = std::time::Instant::now();
            if now >= next_tick {
                for plugin in &plugins {
                    let _ = plugin.try_event("tick");
                }
                next_tick = now + std::time::Duration::from_secs(1);
            }
            let mut changed = false;
            for plugin in &plugins {
                if failed.contains(&plugin.manifest.id) {
                    continue;
                }
                if let Some(result) = plugin.take_event_result() {
                    match result {
                        Ok(updates) => {
                            for update in updates {
                                let id = format!("{}.{}", plugin.manifest.id, update.id);
                                if let Some(item) = items.get_mut(&id) {
                                    apply_update(item, update);
                                    changed = true;
                                }
                            }
                        }
                        Err(error) => {
                            eprintln!(
                                "barman: plugin `{}` event failed: {error}",
                                plugin.manifest.id
                            );
                            failed.insert(plugin.manifest.id.clone());
                            items.retain(|id, _| {
                                !id.starts_with(&format!("{}.", plugin.manifest.id))
                            });
                            for group in &mut group_ids {
                                group.retain(|id| {
                                    !id.starts_with(&format!("{}.", plugin.manifest.id))
                                });
                            }
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                // Default placement follows item position/visibility. Explicit layout
                // stays authoritative: updates affect appearance, not membership/order.
                if !explicit_layout {
                    group_ids = groups_from_items(&items, &item_order);
                } else {
                    for group in &mut group_ids {
                        group.retain(|id| items.contains_key(id));
                    }
                }
                draw_items(
                    window.contentView(),
                    screen_frame.size.width,
                    height,
                    bar,
                    &items,
                    &group_ids,
                );
            }
        }
    }
}

fn apply_update(item: &mut Item, update: barman_core::ItemUpdate) {
    if let Some(value) = update.text {
        item.text = value;
    }
    if let Some(value) = update.icon {
        item.icon = value;
    }
    if let Some(value) = update.visible {
        item.visible = value;
    }
    if let Some(value) = update.position {
        item.position = value;
    }
    if let Some(value) = update.padding {
        item.padding = value;
    }
    if let Some(value) = update.foreground {
        item.foreground = Some(value);
    }
    if let Some(value) = update.background {
        item.background = Some(value);
    }
}

fn groups_from_items(
    items: &std::collections::BTreeMap<String, Item>,
    order: &[String],
) -> [Vec<String>; 3] {
    let mut groups: [Vec<String>; 3] = std::array::from_fn(|_| Vec::new());
    for (id, item) in order
        .iter()
        .filter_map(|id| items.get(id).map(|item| (id, item)))
        .filter(|(_, item)| item.visible)
    {
        let index = match item.position {
            barman_core::Position::Left => 0,
            barman_core::Position::Center => 1,
            barman_core::Position::Right => 2,
        };
        groups[index].push(id.clone());
    }
    groups
}

fn draw_items(
    content: id,
    screen_width: f64,
    height: f64,
    bar: &BarConfig,
    items: &std::collections::BTreeMap<String, Item>,
    groups: &[Vec<String>; 3],
) {
    unsafe {
        let _pool = PoolGuard(NSAutoreleasePool::new(nil));
        let old: id = msg_send![content, subviews];
        let count: usize = msg_send![old, count];
        for index in (0..count).rev() {
            let view: id = msg_send![old, objectAtIndex: index];
            let _: () = msg_send![view, removeFromSuperview];
        }
        let padding = f64::from(bar.padding);
        let widths: [f64; 3] = std::array::from_fn(|i| {
            groups[i]
                .iter()
                .filter_map(|id| items.get(id))
                .filter(|item| item.visible)
                .map(|item| item_width(item, padding))
                .sum()
        });
        let bounds = group_bounds(screen_width, padding, widths);
        for index in 0..3 {
            let group: Vec<_> = groups[index]
                .iter()
                .filter_map(|id| {
                    items
                        .get(id)
                        .filter(|item| item.visible)
                        .map(|item| (id, item))
                })
                .collect();
            let capacity = (bounds[index].end - bounds[index].start).max(0.0);
            let content_width = widths[index].min(capacity);
            let mut x = match index {
                0 => bounds[index].start,
                1 => bounds[index].start + (capacity - content_width) / 2.0,
                _ => bounds[index].end - content_width,
            };
            let clipped = clipped_item_widths(
                &group
                    .iter()
                    .map(|(_, item)| item_width(item, padding))
                    .collect::<Vec<_>>(),
                content_width,
            );
            for ((_, item), width) in group.iter().zip(clipped) {
                let label = NSTextField::initWithFrame_(
                    NSTextField::alloc(nil),
                    NSRect::new(NSPoint::new(x, 0.0), NSSize::new(width, height)),
                );
                label.setEditable_(NO);
                let text = NSString::alloc(nil).init_str(&format!("{}{}", item.icon, item.text));
                label.setStringValue_(text);
                // NSTextField's cell retains/copies its value; release our alloc/init claim.
                let _: () = msg_send![text, release];
                let _: () = msg_send![label, setBezeled: NO];
                let _: () = msg_send![label, setBordered: NO];
                let _: () = msg_send![label, setDrawsBackground: if item.background.is_some() { YES } else { NO }];
                let _: () = msg_send![label, setTextColor: color(item.foreground.as_ref().unwrap_or(&bar.foreground))];
                if let Some(background) = &item.background {
                    let _: () = msg_send![label, setBackgroundColor: color(background)];
                }
                content.addSubview_(label);
                // The content view now owns the label. Balance alloc/init so removing
                // this subview on the next redraw can deallocate it.
                let _: () = msg_send![label, release];
                x += width;
            }
        }
    }
}

/// Resolve the rendered item under a window-local horizontal click coordinate.
fn hit_test_item(
    screen_width: f64,
    padding: f64,
    items: &std::collections::BTreeMap<String, Item>,
    groups: &[Vec<String>; 3],
    click_x: f64,
) -> Option<String> {
    let widths: [f64; 3] = std::array::from_fn(|index| {
        groups[index]
            .iter()
            .filter_map(|id| items.get(id))
            .filter(|item| item.visible)
            .map(|item| item_width(item, padding))
            .sum()
    });
    let bounds = group_bounds(screen_width, padding, widths);
    for index in 0..3 {
        let group: Vec<_> = groups[index]
            .iter()
            .filter_map(|id| {
                items
                    .get(id)
                    .filter(|item| item.visible)
                    .map(|item| (id, item))
            })
            .collect();
        let capacity = (bounds[index].end - bounds[index].start).max(0.0);
        let content_width = widths[index].min(capacity);
        let mut x = match index {
            0 => bounds[index].start,
            1 => bounds[index].start + (capacity - content_width) / 2.0,
            _ => bounds[index].end - content_width,
        };
        let clipped = clipped_item_widths(
            &group
                .iter()
                .map(|(_, item)| item_width(item, padding))
                .collect::<Vec<_>>(),
            content_width,
        );
        for ((id, _), width) in group.iter().zip(clipped) {
            if click_x >= x && click_x < x + width {
                return Some((**id).clone());
            }
            x += width;
        }
    }
    None
}

fn item_width(item: &Item, fallback_padding: f64) -> f64 {
    let text = format!("{}{}", item.icon, item.text);
    let padding = if item.padding == 0 {
        fallback_padding
    } else {
        f64::from(item.padding)
    };
    (text.chars().count() as f64 * 8.5 + padding * 2.0).max(1.0)
}

fn color_alpha(value: &str) -> u8 {
    let Some(hex) = value.strip_prefix('#') else {
        return 255;
    };
    if hex.len() == 8 {
        u8::from_str_radix(&hex[6..8], 16).unwrap_or(255)
    } else {
        255
    }
}

fn color(value: &str) -> id {
    let hex = value.trim_start_matches('#');
    let red = u8::from_str_radix(&hex[0..2], 16).unwrap_or(255);
    let green = u8::from_str_radix(&hex[2..4], 16).unwrap_or(255);
    let blue = u8::from_str_radix(&hex[4..6], 16).unwrap_or(255);
    let alpha = if hex.len() == 8 {
        u8::from_str_radix(&hex[6..8], 16).unwrap_or(255)
    } else {
        255
    };
    // AppKit's Cocoa binding marks this Objective-C class method unsafe; keep
    // that FFI boundary inside a safe helper because callers provide validated colors.
    unsafe {
        NSColor::colorWithCalibratedRed_green_blue_alpha_(
            nil,
            f64::from(red) / 255.0,
            f64::from(green) / 255.0,
            f64::from(blue) / 255.0,
            f64::from(alpha) / 255.0,
        )
    }
}

fn clipped_item_widths(widths: &[f64], capacity: f64) -> Vec<f64> {
    let mut remaining = capacity.max(0.0);
    let mut clipped = Vec::new();
    for width in widths.iter().copied().map(|width| width.max(0.0)) {
        if remaining <= 0.0 {
            break;
        }
        let visible = width.min(remaining);
        clipped.push(visible);
        remaining -= visible;
    }
    clipped
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct GroupBounds {
    start: f64,
    end: f64,
}

/// Keep SketchyBar-like left/center/right anchors whenever they fit. If their
/// natural rectangles collide or exceed the usable width, give each non-empty
/// group an equal contiguous band in left/center/right order; the last item in
/// a band is clipped to the remaining width and later items are omitted.
fn group_bounds(screen_width: f64, padding: f64, widths: [f64; 3]) -> [GroupBounds; 3] {
    let screen_width = screen_width.max(0.0);
    let edge = padding.max(0.0).min(screen_width / 2.0);
    let usable_end = (screen_width - edge).max(edge);
    let usable_width = usable_end - edge;
    let widths = widths.map(|width| width.max(0.0));
    let starts = [
        edge,
        ((screen_width - widths[1]) / 2.0).clamp(edge, (usable_end - widths[1]).max(edge)),
        (usable_end - widths[2]).max(edge),
    ];
    let normal: [GroupBounds; 3] = std::array::from_fn(|index| GroupBounds {
        start: starts[index],
        end: starts[index] + widths[index],
    });
    let fits = widths.iter().all(|width| *width <= usable_width)
        && (0..3).all(|left| {
            (left + 1..3).all(|right| {
                widths[left] == 0.0
                    || widths[right] == 0.0
                    || normal[left].end <= normal[right].start
            })
        });
    if fits {
        return normal;
    }

    let active = widths.iter().filter(|width| **width > 0.0).count();
    if active == 0 {
        return [GroupBounds {
            start: edge,
            end: edge,
        }; 3];
    }
    let band_width = usable_width / active as f64;
    let mut cursor = edge;
    std::array::from_fn(|index| {
        if widths[index] == 0.0 {
            GroupBounds {
                start: cursor,
                end: cursor,
            }
        } else {
            let bounds = GroupBounds {
                start: cursor,
                end: (cursor + band_width).min(usable_end),
            };
            cursor = bounds.end;
            bounds
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_testing_routes_clicks_only_to_visible_rendered_items() {
        let mut items = std::collections::BTreeMap::new();
        items.insert(
            "pulse.count".into(),
            barman_core::Item {
                id: "count".into(),
                position: barman_core::Position::Left,
                text: "click me".into(),
                icon: "●".into(),
                visible: true,
                padding: 0,
                foreground: None,
                background: None,
            },
        );
        let groups = [vec!["pulse.count".into()], Vec::new(), Vec::new()];
        assert_eq!(
            hit_test_item(1000.0, 8.0, &items, &groups, 20.0).as_deref(),
            Some("pulse.count")
        );
        assert_eq!(hit_test_item(1000.0, 8.0, &items, &groups, 900.0), None);
        items.get_mut("pulse.count").unwrap().visible = false;
        assert_eq!(hit_test_item(1000.0, 8.0, &items, &groups, 20.0), None);
    }

    #[test]
    fn live_updates_merge_partial_fields_and_reflow_default_layout() {
        let mut item = barman_core::Item {
            id: "time".into(),
            position: barman_core::Position::Right,
            text: "old".into(),
            icon: "◷".into(),
            visible: true,
            padding: 2,
            foreground: None,
            background: None,
        };
        apply_update(
            &mut item,
            barman_core::ItemUpdate {
                id: "time".into(),
                position: Some(barman_core::Position::Left),
                text: Some("now".into()),
                icon: None,
                visible: Some(false),
                padding: None,
                foreground: None,
                background: None,
            },
        );
        assert_eq!(item.text, "now");
        assert_eq!(item.icon, "◷");
        assert!(!item.visible);
        assert_eq!(item.position, barman_core::Position::Left);
        let mut items = std::collections::BTreeMap::new();
        items.insert("clock.time".into(), item);
        assert!(groups_from_items(&items, &["clock.time".into()])
            .iter()
            .all(Vec::is_empty));
    }

    #[test]
    fn alpha_color_makes_window_non_opaque_only_when_translucent() {
        assert_eq!(color_alpha("#112233"), 255);
        assert_eq!(color_alpha("#112233ff"), 255);
        assert_eq!(color_alpha("#11223380"), 128);
        assert_eq!(color_alpha("#11223300"), 0);
    }

    #[test]
    fn normal_groups_keep_left_center_right_anchors_when_they_do_not_overlap() {
        let bounds = group_bounds(1000.0, 10.0, [100.0, 120.0, 110.0]);
        assert_eq!(
            bounds[0],
            GroupBounds {
                start: 10.0,
                end: 110.0
            }
        );
        assert_eq!(
            bounds[1],
            GroupBounds {
                start: 440.0,
                end: 560.0
            }
        );
        assert_eq!(
            bounds[2],
            GroupBounds {
                start: 880.0,
                end: 990.0
            }
        );
    }

    #[test]
    fn overflowing_groups_get_disjoint_bands_inside_screen_padding() {
        let bounds = group_bounds(900.0, 10.0, [500.0, 500.0, 500.0]);
        assert_eq!(bounds[0].start, 10.0);
        assert!((bounds[0].end - bounds[1].start).abs() < f64::EPSILON);
        assert!((bounds[1].end - bounds[2].start).abs() < f64::EPSILON);
        assert!((bounds[2].end - 890.0).abs() < f64::EPSILON);
        for pair in bounds.windows(2) {
            assert!(pair[0].end <= pair[1].start);
        }
    }

    #[test]
    fn overflow_clips_the_last_item_and_omits_later_items() {
        assert_eq!(
            clipped_item_widths(&[100.0, 400.0, 80.0], 250.0),
            [100.0, 150.0]
        );
        assert!(clipped_item_widths(&[20.0], 0.0).is_empty());
    }

    #[test]
    fn overlap_uses_only_nonempty_groups_for_overflow_bands() {
        let bounds = group_bounds(1000.0, 10.0, [400.0, 400.0, 0.0]);
        assert_eq!(
            bounds[0],
            GroupBounds {
                start: 10.0,
                end: 500.0
            }
        );
        assert_eq!(
            bounds[1],
            GroupBounds {
                start: 500.0,
                end: 990.0
            }
        );
        assert_eq!(
            bounds[2],
            GroupBounds {
                start: 990.0,
                end: 990.0
            }
        );
    }
}
