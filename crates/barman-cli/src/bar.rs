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

/// Start the native AppKit event loop. This function is called from the CLI's
/// main thread; Lua runtimes remain alive on their existing dedicated workers.
pub fn run(bar: &BarConfig, groups: [Vec<(String, Item)>; 3]) -> Result<(), String> {
    unsafe {
        let _pool = NSAutoreleasePool::new(nil);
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
        // NSStatusWindowLevel is the public AppKit status-window level (25).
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
        let content = window.contentView();
        let horizontal_padding = f64::from(bar.padding);
        let group_widths: [f64; 3] = std::array::from_fn(|index| {
            groups[index]
                .iter()
                .map(|(_, item)| item_width(item, horizontal_padding))
                .sum()
        });
        let bounds = group_bounds(screen_frame.size.width, horizontal_padding, group_widths);
        for (index, group) in groups.iter().enumerate() {
            let capacity = (bounds[index].end - bounds[index].start).max(0.0);
            let content_width = group_widths[index].min(capacity);
            let mut x = match index {
                0 => bounds[index].start,
                1 => bounds[index].start + (capacity - content_width) / 2.0,
                _ => bounds[index].end - content_width,
            };
            let clipped_widths = clipped_item_widths(
                &group
                    .iter()
                    .map(|(_, item)| item_width(item, horizontal_padding))
                    .collect::<Vec<_>>(),
                content_width,
            );
            for ((_, item), width) in group.iter().zip(clipped_widths) {
                let text = format!("{}{}", item.icon, item.text);
                let label = NSTextField::initWithFrame_(
                    NSTextField::alloc(nil),
                    NSRect::new(NSPoint::new(x, 0.0), NSSize::new(width, height)),
                );
                label.setEditable_(NO);
                label.setStringValue_(NSString::alloc(nil).init_str(&text));
                let _: () = msg_send![label, setBezeled: NO];
                let _: () = msg_send![label, setBordered: NO];
                let _: () = msg_send![label, setDrawsBackground: if item.background.is_some() { YES } else { NO }];
                let _: () = msg_send![label, setTextColor: color(item.foreground.as_ref().unwrap_or(&bar.foreground))];
                if let Some(background) = &item.background {
                    let _: () = msg_send![label, setBackgroundColor: color(background)];
                }
                content.addSubview_(label);
                x += width;
            }
        }
        window.makeKeyAndOrderFront_(nil);
        app.run();
        Ok(())
    }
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
