use crate::i18n::Language;
use egui::{Rect, Vec2};

/// Fixed top-toolbar height in logical pixels.
pub(crate) const TOP_BAR_HEIGHT: f32 = 38.0;
/// Fixed bottom status-bar height in logical pixels.
pub(crate) const STATUS_BAR_HEIGHT: f32 = 26.0;
/// Minimum board-container margin on each side in logical pixels.
pub(crate) const BOARD_OUTER_PADDING: f32 = 20.0;

const WIDE_LAYOUT_MIN_WIDTH: f32 = 860.0;
const WIDE_MIN_ASPECT_RATIO: f32 = 0.95;
const BOARD_MIN_EXTENT: f32 = 300.0;

const SIDEBAR_MIN_WIDTH: f32 = 260.0;
const SIDEBAR_DEFAULT_RATIO: f32 = 0.28;
const SIDEBAR_MAX_WIDTH: f32 = 460.0;

const BOTTOM_PANEL_MIN_HEIGHT: f32 = 170.0;
const BOTTOM_PANEL_DEFAULT_RATIO: f32 = 0.32;
const BOTTOM_PANEL_FALLBACK_RATIO: f32 = 0.35;
const BOTTOM_PANEL_MAX_HEIGHT: f32 = 340.0;

/// Main-window responsive breakpoint mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayoutMode {
    /// Wide / landscape: board on the left and information sidebar on the right.
    Wide,
    /// Narrow / portrait: board above and information panel below.
    Compact,
}

impl LayoutMode {
    pub(crate) const fn label(self, lang: Language) -> &'static str {
        lang.layout_mode_label(matches!(self, Self::Wide))
    }
}

/// Size constraints for the sidebar or bottom panel (always satisfy `panel_min <= panel_default <= panel_max`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LayoutMetrics {
    pub(crate) mode: LayoutMode,
    pub(crate) panel_min: f32,
    pub(crate) panel_default: f32,
    pub(crate) panel_max: f32,
}

/// Calculate responsive layout metrics from the available window size after subtracting the top and bottom bars.
pub(crate) fn compute_layout(available: Vec2) -> LayoutMetrics {
    let width = sanitize_non_negative(available.x);
    let height = sanitize_non_negative(available.y);

    if width >= WIDE_LAYOUT_MIN_WIDTH && width >= height * WIDE_MIN_ASPECT_RATIO {
        let max_by_board = (width - BOARD_MIN_EXTENT).max(SIDEBAR_MIN_WIDTH);
        let panel_max = SIDEBAR_MAX_WIDTH.min(max_by_board).max(SIDEBAR_MIN_WIDTH);
        let panel_default = (width * SIDEBAR_DEFAULT_RATIO).clamp(SIDEBAR_MIN_WIDTH, panel_max);
        LayoutMetrics {
            mode: LayoutMode::Wide,
            panel_min: SIDEBAR_MIN_WIDTH,
            panel_default,
            panel_max,
        }
    } else {
        let max_by_board = (height - BOARD_MIN_EXTENT).max(height * BOTTOM_PANEL_FALLBACK_RATIO);
        let panel_max = BOTTOM_PANEL_MAX_HEIGHT.min(max_by_board);
        let panel_min = BOTTOM_PANEL_MIN_HEIGHT.min(panel_max);
        let panel_default = (height * BOTTOM_PANEL_DEFAULT_RATIO).clamp(panel_min, panel_max);
        LayoutMetrics {
            mode: LayoutMode::Compact,
            panel_min,
            panel_default,
            panel_max,
        }
    }
}

/// Calculate a centered board rectangle within `container`, preserving the `board_x : board_y` ratio without overflow.
///
/// Keep square boards (9x9 / 13x13 / 19x19) at `1:1`; scale rectangular boards according to their dimensions.
pub(crate) fn fit_board_rect(container: Rect, board_x: u8, board_y: u8, padding: f32) -> Rect {
    let pad = sanitize_non_negative(padding);
    let avail_w = sanitize_non_negative(container.width() - pad * 2.0);
    let avail_h = sanitize_non_negative(container.height() - pad * 2.0);
    if avail_w == 0.0 || avail_h == 0.0 || board_x == 0 || board_y == 0 {
        return Rect::from_center_size(container.center(), Vec2::ZERO);
    }

    let aspect = f32::from(board_x) / f32::from(board_y);
    let (width, height) = if avail_w / avail_h >= aspect {
        ((avail_h * aspect).min(avail_w), avail_h)
    } else {
        (avail_w, (avail_w / aspect).min(avail_h))
    };
    Rect::from_center_size(container.center(), Vec2::new(width, height))
}

fn sanitize_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Pos2;

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-3,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn wide_desktop_uses_right_sidebar_within_bounds() {
        let metrics = compute_layout(Vec2::new(1280.0, 756.0));
        assert_eq!(metrics.mode, LayoutMode::Wide);
        assert!(metrics.panel_min <= metrics.panel_default);
        assert!(metrics.panel_default <= metrics.panel_max);
        assert_close(metrics.panel_default, 1280.0 * SIDEBAR_DEFAULT_RATIO);
    }

    #[test]
    fn narrow_and_portrait_windows_switch_to_compact_bottom_panel() {
        let narrow = compute_layout(Vec2::new(720.0, 600.0));
        assert_eq!(narrow.mode, LayoutMode::Compact);
        assert!(narrow.panel_min <= narrow.panel_default);
        assert!(narrow.panel_default <= narrow.panel_max);

        // Use the bottom panel in portrait mode even when the width threshold is met, preserving more space for the board.
        let portrait = compute_layout(Vec2::new(900.0, 1200.0));
        assert_eq!(portrait.mode, LayoutMode::Compact);
        assert!(portrait.panel_default <= BOTTOM_PANEL_MAX_HEIGHT);
    }

    #[test]
    fn degenerate_and_tiny_sizes_keep_ordered_panel_ranges() {
        for size in [
            Vec2::ZERO,
            Vec2::new(-100.0, -50.0),
            Vec2::new(100.0, 100.0),
            Vec2::new(640.0, 416.0),
            Vec2::new(f32::NAN, f32::INFINITY),
        ] {
            let m = compute_layout(size);
            assert!(m.panel_min >= 0.0);
            assert!(m.panel_min <= m.panel_default);
            assert!(m.panel_default <= m.panel_max);
        }
    }

    #[test]
    fn fit_board_rect_preserves_square_and_rectangular_aspects_centered() {
        let container = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(920.0, 760.0));
        let square = fit_board_rect(container, 19, 19, 20.0);
        assert_close(square.width(), 720.0);
        assert_close(square.height(), 720.0);
        assert_close(square.center().x, container.center().x);
        assert_close(square.center().y, container.center().y);

        let rect_board = fit_board_rect(container, 13, 9, 20.0);
        assert_close(rect_board.width(), 880.0);
        assert_close(rect_board.height(), 880.0 * 9.0 / 13.0);
        assert!(container.contains_rect(rect_board));
    }

    #[test]
    fn fit_board_rect_handles_excessive_padding_and_zero_dimensions() {
        let container = Rect::from_min_size(Pos2::ZERO, Vec2::new(40.0, 40.0));
        assert_eq!(fit_board_rect(container, 19, 19, 25.0).size(), Vec2::ZERO);
        assert_eq!(fit_board_rect(container, 0, 19, 0.0).size(), Vec2::ZERO);
        assert_eq!(fit_board_rect(container, 19, 0, 0.0).size(), Vec2::ZERO);
    }

    #[test]
    fn layout_mode_label_matches_active_language() {
        assert_eq!(LayoutMode::Wide.label(Language::En), "Wide");
        assert_eq!(LayoutMode::Compact.label(Language::En), "Compact");
        assert_eq!(LayoutMode::Wide.label(Language::ZhCn), "宽屏");
        assert_eq!(LayoutMode::Compact.label(Language::Ja), "コンパクト");
        assert_eq!(LayoutMode::Wide.label(Language::Ko), "와이드");
    }
}
