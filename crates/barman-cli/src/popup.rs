use barman_core::PopupPlacement;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn min_x(&self) -> f64 {
        self.x
    }

    pub fn max_x(&self) -> f64 {
        self.x + self.width
    }

    pub fn min_y(&self) -> f64 {
        self.y
    }

    pub fn max_y(&self) -> f64 {
        self.y + self.height
    }

    pub fn mid_x(&self) -> f64 {
        self.x + self.width / 2.0
    }

    pub fn mid_y(&self) -> f64 {
        self.y + self.height / 2.0
    }
}

pub const POPUP_GAP: f64 = 4.0;

/// Place a popup in AppKit screen coordinates (origin bottom-left), centered
/// on the owner item horizontally, preferring the requested side, flipping
/// when that side cannot fit in the anchor screen's visible frame, and
/// clamping the final size/position to that frame.
pub fn compute_popup_frame(
    anchor: Rect,
    requested_width: f64,
    requested_height: f64,
    placement: PopupPlacement,
    visible: Rect,
    gap: f64,
) -> Rect {
    let max_width = visible.width.max(1.0);
    let max_height = visible.height.max(1.0);
    let width = requested_width.max(1.0).min(max_width);
    let height = requested_height.max(1.0).min(max_height);
    let gap = gap.max(0.0);

    let below_y = anchor.min_y() - gap - height;
    let above_y = anchor.max_y() + gap;
    let fits = |y: f64| y >= visible.min_y() && y + height <= visible.max_y();
    let (first_y, second_y) = match placement {
        PopupPlacement::Below => (below_y, above_y),
        PopupPlacement::Above => (above_y, below_y),
    };
    let mut y = if fits(first_y) {
        first_y
    } else if fits(second_y) {
        second_y
    } else {
        first_y
    };
    let min_y = visible.min_y();
    let max_y = (visible.max_y() - height).max(min_y);
    y = y.clamp(min_y, max_y);

    let mut x = anchor.mid_x() - width / 2.0;
    let min_x = visible.min_x();
    let max_x = (visible.max_x() - width).max(min_x);
    x = x.clamp(min_x, max_x);
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_prefers_below_centered_and_flips_above_near_bottom() {
        let visible = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let anchor = Rect::new(900.0, 1000.0, 120.0, 26.0);
        let below = compute_popup_frame(anchor, 200.0, 80.0, PopupPlacement::Below, visible, 4.0);
        assert_eq!(below, Rect::new(860.0, 916.0, 200.0, 80.0));

        let low_anchor = Rect::new(900.0, 10.0, 120.0, 26.0);
        let flipped =
            compute_popup_frame(low_anchor, 200.0, 80.0, PopupPlacement::Below, visible, 4.0);
        assert_eq!(flipped, Rect::new(860.0, 40.0, 200.0, 80.0));
    }

    #[test]
    fn above_placement_flips_below_when_top_edge_has_no_room() {
        let visible = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let anchor = Rect::new(500.0, 1040.0, 100.0, 26.0);
        let above = compute_popup_frame(anchor, 180.0, 60.0, PopupPlacement::Above, visible, 4.0);
        assert_eq!(above, Rect::new(460.0, 976.0, 180.0, 60.0));
    }

    #[test]
    fn popup_clamps_size_and_position_to_visible_frame_and_screen_origin() {
        let visible = Rect::new(1440.0, 25.0, 1440.0, 875.0);
        let anchor = Rect::new(2820.0, 850.0, 40.0, 26.0);
        let frame = compute_popup_frame(anchor, 300.0, 200.0, PopupPlacement::Below, visible, 4.0);
        assert_eq!(frame.width, 300.0);
        assert_eq!(frame.height, 200.0);
        assert!(frame.max_x() <= visible.max_x());
        assert!(frame.min_x() >= visible.min_x());
        assert!(frame.max_y() <= visible.max_y());
        assert!(frame.min_y() >= visible.min_y());

        let huge = compute_popup_frame(anchor, 5000.0, 5000.0, PopupPlacement::Below, visible, 4.0);
        assert_eq!(huge.width, visible.width);
        assert_eq!(huge.height, visible.height);
        assert_eq!((huge.x, huge.y), (visible.x, visible.y));
    }
}
