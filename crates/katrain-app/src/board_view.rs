use egui::{Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};
use go_core::{Color, MAX_BOARD_SIZE, Point};

/// Board wood and grid-line colors (retain the warm wood palette from #16).
const BOARD_BG: Color32 = Color32::from_rgb(218, 179, 114);
const BOARD_BORDER: Color32 = Color32::from_rgb(108, 76, 36);
const GRID_LINE: Color32 = Color32::from_rgb(56, 40, 22);
const COORD_TEXT: Color32 = Color32::from_rgb(72, 51, 27);

const BLACK_STONE_FILL: Color32 = Color32::from_rgb(24, 26, 30);
const BLACK_STONE_RIM: Color32 = Color32::from_rgb(10, 11, 13);
const WHITE_STONE_FILL: Color32 = Color32::from_rgb(232, 230, 224);
const WHITE_STONE_RIM: Color32 = Color32::from_rgb(122, 116, 106);

const LAST_MOVE_ON_BLACK: Color32 = Color32::from_rgb(245, 245, 245);
const LAST_MOVE_ON_WHITE: Color32 = Color32::from_rgb(24, 26, 30);

const BOARD_CORNER_RADIUS: u8 = 4;
/// Keep fixed margins whether or not coordinates are shown, preventing the grid and stones from shifting when toggled.
const BOARD_MARGIN_CELLS: f32 = 1.30_f32;
/// Click / hover hit tolerance for intersections (Chebyshev distance; avoids the midpoint at 0.50 and coordinate labels near edges at 0.84).
const HIT_TOLERANCE_CELLS: f32 = 0.48_f32;
const COORD_OFFSET_CELLS: f32 = 0.84_f32;
const STONE_RADIUS_RATIO: f32 = 0.475_f32;
const STAR_RADIUS_RATIO: f32 = 0.105_f32;
const LAST_MOVE_RADIUS_RATIO: f32 = 0.50_f32;
const MIN_CELL_SIZE_FOR_COORDS: f32 = 14.0_f32;
const MIN_STONE_RADIUS_FOR_HIGHLIGHT: f32 = 4.0_f32;

/// Matches the single-letter GTP column labels used by `go-core` (25 columns, skipping `I`).
const GTP_COLUMNS: &str = "ABCDEFGHJKLMNOPQRSTUVWXYZ";

/// Preview state for an empty intersection under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverPreview {
    pub point: Point,
    pub color: Color,
    pub legal: bool,
}

/// Board-rendering parameters for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardRenderParams {
    pub width: u8,
    pub height: u8,
    /// Actual position of the last move; `None` for a pass (`Move::Pass`) or the root.
    pub last_move: Option<Point>,
    pub show_coords: bool,
    pub hover: Option<HoverPreview>,
}

/// Board screen geometry shared by drawing, hit-testing, and the candidate overlay in #21.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoardGeometry {
    pub board_rect: Rect,
    pub grid_origin: Pos2,
    pub cell_size: f32,
    pub stone_radius: f32,
    pub width: u8,
    pub height: u8,
}

impl BoardGeometry {
    /// Center the board frame and grid origin in `available` using equal spacing (independent of the coordinate toggle).
    pub fn compute(available: Rect, width: u8, height: u8) -> Option<Self> {
        if width == 0
            || height == 0
            || width > MAX_BOARD_SIZE
            || height > MAX_BOARD_SIZE
            || !available.is_finite()
            || !available.is_positive()
        {
            return None;
        }

        let cols_span = f32::from(width - 1);
        let rows_span = f32::from(height - 1);
        let total_units_x = cols_span + 2.0_f32 * BOARD_MARGIN_CELLS;
        let total_units_y = rows_span + 2.0_f32 * BOARD_MARGIN_CELLS;

        let cell_size = (available.width() / total_units_x).min(available.height() / total_units_y);
        if !cell_size.is_finite() || cell_size <= 0.0_f32 {
            return None;
        }

        let board_size = Vec2::new(total_units_x * cell_size, total_units_y * cell_size);
        let board_rect = Rect::from_center_size(available.center(), board_size);
        let grid_origin = Pos2::new(
            board_rect.left() + BOARD_MARGIN_CELLS * cell_size,
            board_rect.top() + BOARD_MARGIN_CELLS * cell_size,
        );

        Some(Self {
            board_rect,
            grid_origin,
            cell_size,
            stone_radius: cell_size * STONE_RADIUS_RATIO,
            width,
            height,
        })
    }

    /// Return the logical screen center of an intersection (`y = 0` is the top row).
    pub fn intersection_pos(&self, point: Point) -> Option<Pos2> {
        if point.x >= self.width || point.y >= self.height {
            return None;
        }
        Some(Pos2::new(
            self.grid_origin.x + f32::from(point.x) * self.cell_size,
            self.grid_origin.y + f32::from(point.y) * self.cell_size,
        ))
    }

    /// Map logical screen coordinates to the nearest intersection; return `None` outside the tolerance or board bounds.
    pub fn hit_test(&self, pos: Pos2) -> Option<Point> {
        if !pos.is_finite() || self.cell_size <= 0.0_f32 {
            return None;
        }
        let fx = (pos.x - self.grid_origin.x) / self.cell_size;
        let fy = (pos.y - self.grid_origin.y) / self.cell_size;
        let ix = fx.round();
        let iy = fy.round();
        if !(0.0_f32..f32::from(self.width)).contains(&ix)
            || !(0.0_f32..f32::from(self.height)).contains(&iy)
        {
            return None;
        }
        if (fx - ix).abs() > HIT_TOLERANCE_CELLS || (fy - iy).abs() > HIT_TOLERANCE_CELLS {
            return None;
        }
        let x = u8::try_from(ix as i32).ok()?;
        let y = u8::try_from(iy as i32).ok()?;
        Some(Point { x, y })
    }
}

/// Draw the wood board, grid, star points, GTP coordinates on all four sides, stones, and last-move marker in `available`.
pub fn paint_board(
    painter: &Painter,
    available: Rect,
    params: BoardRenderParams,
    stone_at: impl Fn(Point) -> Option<Color>,
) {
    let Some(geom) = BoardGeometry::compute(available, params.width, params.height) else {
        return;
    };
    let widths = GridWidths::from_cell_size(geom.cell_size);
    let axes = SnappedAxes::compute(&geom, widths, painter.ctx().pixels_per_point());

    paint_board_surface(painter, geom.board_rect);
    paint_grid(painter, &axes, widths);
    paint_stars(painter, &geom, &axes);
    paint_coords(painter, &geom, &axes, params.show_coords);
    paint_stones(painter, &geom, &axes, &stone_at);
    paint_last_move(painter, &geom, &axes, params.last_move, &stone_at);
    paint_hover(painter, &geom, &axes, params.hover, &stone_at);
}

/// Draw analysis overlays using the same physical-pixel-aligned intersection coordinates as `paint_board`.
pub fn with_snapped_board(
    painter: &Painter,
    available: Rect,
    width: u8,
    height: u8,
    draw: impl FnOnce(&BoardGeometry, &dyn Fn(Point) -> Option<Pos2>),
) {
    let Some(geom) = BoardGeometry::compute(available, width, height) else {
        return;
    };
    let widths = GridWidths::from_cell_size(geom.cell_size);
    let axes = SnappedAxes::compute(&geom, widths, painter.ctx().pixels_per_point());
    let pos_of = |point| axes.pos(point);
    draw(&geom, &pos_of);
}

/// Return standard star points (hoshi / side stars / tengen) for the board dimensions.
pub fn star_points(width: u8, height: u8) -> Vec<Point> {
    if width == 0 || height == 0 || width > MAX_BOARD_SIZE || height > MAX_BOARD_SIZE {
        return Vec::new();
    }

    let mut points = Vec::new();
    let center = is_odd(width)
        .then_some(width / 2)
        .zip(is_odd(height).then_some(height / 2));

    if let (Some(ox), Some(oy)) = (star_edge_offset(width), star_edge_offset(height)) {
        let rx = width - 1 - ox;
        let by = height - 1 - oy;
        points.extend_from_slice(&[
            Point { x: ox, y: oy },
            Point { x: rx, y: oy },
            Point { x: ox, y: by },
            Point { x: rx, y: by },
        ]);

        if let Some((mx, my)) = center {
            if width >= 15 && height >= 15 {
                points.extend_from_slice(&[
                    Point { x: mx, y: oy },
                    Point { x: mx, y: by },
                    Point { x: ox, y: my },
                    Point { x: rx, y: my },
                ]);
            }
            points.push(Point { x: mx, y: my });
        }
    } else if let Some((mx, my)) = center.filter(|_| width >= 5 && height >= 5) {
        points.push(Point { x: mx, y: my });
    }

    points
}

#[derive(Debug, Clone, Copy)]
struct GridWidths {
    inner: f32,
    outer: f32,
}

impl GridWidths {
    fn from_cell_size(cell_size: f32) -> Self {
        let inner = (cell_size * 0.032_f32).clamp(0.8_f32, 1.35_f32);
        let outer = (inner * 1.5_f32).clamp(1.2_f32, 2.0_f32);
        Self { inner, outer }
    }

    fn for_index(self, index: u8, len: u8) -> f32 {
        if index == 0 || index + 1 == len {
            self.outer
        } else {
            self.inner
        }
    }
}

struct SnappedAxes {
    xs: Vec<f32>,
    ys: Vec<f32>,
}

impl SnappedAxes {
    fn compute(geom: &BoardGeometry, widths: GridWidths, pixels_per_point: f32) -> Self {
        let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0_f32 {
            pixels_per_point
        } else {
            1.0_f32
        };
        let xs = (0..geom.width)
            .filter_map(|x| {
                let pos = geom.intersection_pos(Point { x, y: 0 })?;
                Some(snap_stroke_center(
                    pos.x,
                    widths.for_index(x, geom.width),
                    ppp,
                ))
            })
            .collect();
        let ys = (0..geom.height)
            .filter_map(|y| {
                let pos = geom.intersection_pos(Point { x: 0, y })?;
                Some(snap_stroke_center(
                    pos.y,
                    widths.for_index(y, geom.height),
                    ppp,
                ))
            })
            .collect();
        Self { xs, ys }
    }

    fn pos(&self, point: Point) -> Option<Pos2> {
        let &x = self.xs.get(usize::from(point.x))?;
        let &y = self.ys.get(usize::from(point.y))?;
        Some(Pos2::new(x, y))
    }
}

fn paint_board_surface(painter: &Painter, board_rect: Rect) {
    let rounding = CornerRadius::same(BOARD_CORNER_RADIUS);
    let shadow_color = Color32::from_rgba_unmultiplied(0, 0, 0, 72);
    painter.rect_filled(
        board_rect.translate(Vec2::new(0.0_f32, 3.0_f32)),
        rounding,
        shadow_color,
    );
    painter.rect_filled(board_rect, rounding, BOARD_BG);

    if board_rect.width() > 6.0_f32 && board_rect.height() > 6.0_f32 {
        let highlight_y = board_rect.top() + 1.5_f32;
        let highlight_color = Color32::from_rgba_unmultiplied(255, 242, 208, 70);
        painter.line_segment(
            [
                Pos2::new(board_rect.left() + 2.0_f32, highlight_y),
                Pos2::new(board_rect.right() - 2.0_f32, highlight_y),
            ],
            Stroke::new(1.0_f32, highlight_color),
        );
    }

    painter.rect_stroke(
        board_rect,
        rounding,
        Stroke::new(1.5_f32, BOARD_BORDER),
        StrokeKind::Inside,
    );
}

fn paint_grid(painter: &Painter, axes: &SnappedAxes, widths: GridWidths) {
    let (Some(&first_x), Some(&last_x)) = (axes.xs.first(), axes.xs.last()) else {
        return;
    };
    let (Some(&first_y), Some(&last_y)) = (axes.ys.first(), axes.ys.last()) else {
        return;
    };

    let inner_stroke = Stroke::new(widths.inner, GRID_LINE);
    let outer_stroke = Stroke::new(widths.outer, GRID_LINE);

    for &x in axes.xs.iter().take(axes.xs.len().saturating_sub(1)).skip(1) {
        painter.line_segment([Pos2::new(x, first_y), Pos2::new(x, last_y)], inner_stroke);
    }
    for &y in axes.ys.iter().take(axes.ys.len().saturating_sub(1)).skip(1) {
        painter.line_segment([Pos2::new(first_x, y), Pos2::new(last_x, y)], inner_stroke);
    }

    match (axes.xs.len() > 1, axes.ys.len() > 1) {
        (true, true) => {
            let outer_rect =
                Rect::from_min_max(Pos2::new(first_x, first_y), Pos2::new(last_x, last_y));
            painter.rect_stroke(
                outer_rect,
                CornerRadius::ZERO,
                outer_stroke,
                StrokeKind::Middle,
            );
        }
        (true, false) => {
            painter.line_segment(
                [Pos2::new(first_x, first_y), Pos2::new(last_x, first_y)],
                outer_stroke,
            );
        }
        (false, true) => {
            painter.line_segment(
                [Pos2::new(first_x, first_y), Pos2::new(first_x, last_y)],
                outer_stroke,
            );
        }
        (false, false) => {
            painter.circle_filled(Pos2::new(first_x, first_y), widths.outer, GRID_LINE);
        }
    }
}

fn paint_stars(painter: &Painter, geom: &BoardGeometry, axes: &SnappedAxes) {
    let radius = (geom.cell_size * STAR_RADIUS_RATIO).clamp(2.0_f32, 4.6_f32);
    for point in star_points(geom.width, geom.height) {
        if let Some(center) = axes.pos(point) {
            painter.circle_filled(center, radius, GRID_LINE);
        }
    }
}

fn paint_coords(painter: &Painter, geom: &BoardGeometry, axes: &SnappedAxes, show_coords: bool) {
    if !show_coords || geom.cell_size < MIN_CELL_SIZE_FOR_COORDS {
        return;
    }
    let (Some(&first_x), Some(&last_x)) = (axes.xs.first(), axes.xs.last()) else {
        return;
    };
    let (Some(&first_y), Some(&last_y)) = (axes.ys.first(), axes.ys.last()) else {
        return;
    };

    let offset = geom.cell_size * COORD_OFFSET_CELLS;
    let font = FontId::proportional((geom.cell_size * 0.34_f32).clamp(8.0_f32, 15.0_f32));
    let top_y = first_y - offset;
    let bottom_y = last_y + offset;
    let left_x = first_x - offset;
    let right_x = last_x + offset;

    for (x_idx, &x_pos) in axes.xs.iter().enumerate() {
        let Ok(x) = u8::try_from(x_idx) else {
            continue;
        };
        let Some(label) = column_label(x) else {
            continue;
        };
        painter.text(
            Pos2::new(x_pos, top_y),
            Align2::CENTER_CENTER,
            label,
            font.clone(),
            COORD_TEXT,
        );
        painter.text(
            Pos2::new(x_pos, bottom_y),
            Align2::CENTER_CENTER,
            label,
            font.clone(),
            COORD_TEXT,
        );
    }

    for (y_idx, &y_pos) in axes.ys.iter().enumerate() {
        let Ok(y) = u8::try_from(y_idx) else {
            continue;
        };
        let row_text = geom.height.saturating_sub(y).to_string();
        painter.text(
            Pos2::new(left_x, y_pos),
            Align2::CENTER_CENTER,
            &row_text,
            font.clone(),
            COORD_TEXT,
        );
        painter.text(
            Pos2::new(right_x, y_pos),
            Align2::CENTER_CENTER,
            row_text,
            font.clone(),
            COORD_TEXT,
        );
    }
}

fn paint_stones(
    painter: &Painter,
    geom: &BoardGeometry,
    axes: &SnappedAxes,
    stone_at: &impl Fn(Point) -> Option<Color>,
) {
    let radius = geom.stone_radius;
    if radius <= 0.0_f32 {
        return;
    }

    let shadow_offset = Vec2::splat((geom.cell_size * 0.055_f32).clamp(0.8_f32, 2.6_f32));
    let shadow_radius = radius * 0.99_f32;
    let shadow_color = Color32::from_rgba_unmultiplied(28, 18, 8, 88);

    // Draw all shadows before the stones so adjacent shadows do not cover neighboring stones.
    for_each_stone(axes, stone_at, |center, _| {
        painter.circle_filled(center + shadow_offset, shadow_radius, shadow_color);
    });

    let draw_highlight = radius >= MIN_STONE_RADIUS_FOR_HIGHLIGHT;
    let black_stroke = Stroke::new(0.8_f32, BLACK_STONE_RIM);
    let white_stroke = Stroke::new(0.9_f32, WHITE_STONE_RIM);
    let black_halo = Color32::from_rgba_unmultiplied(238, 242, 248, 12);
    let black_spec = Color32::from_rgba_unmultiplied(242, 246, 252, 20);
    let white_glow = Color32::from_rgba_unmultiplied(255, 255, 255, 72);
    let white_spec = Color32::from_rgba_unmultiplied(255, 255, 255, 96);

    for_each_stone(axes, stone_at, |center, color| match color {
        Color::Black => {
            painter.circle(center, radius, BLACK_STONE_FILL, black_stroke);
            if draw_highlight {
                let halo_center = center + Vec2::splat(-0.22_f32 * radius);
                let spec_center = center + Vec2::splat(-0.28_f32 * radius);
                painter.circle_filled(halo_center, radius * 0.56_f32, black_halo);
                painter.circle_filled(spec_center, radius * 0.26_f32, black_spec);
            }
        }
        Color::White => {
            painter.circle(center, radius, WHITE_STONE_FILL, white_stroke);
            if draw_highlight {
                let glow_center = center + Vec2::splat(-0.15_f32 * radius);
                let spec_center = center + Vec2::splat(-0.28_f32 * radius);
                painter.circle_filled(glow_center, radius * 0.68_f32, white_glow);
                painter.circle_filled(spec_center, radius * 0.28_f32, white_spec);
            }
        }
    });
}

fn paint_last_move(
    painter: &Painter,
    geom: &BoardGeometry,
    axes: &SnappedAxes,
    last_move: Option<Point>,
    stone_at: &impl Fn(Point) -> Option<Color>,
) {
    let Some(point) = last_move else {
        return;
    };
    let Some(color) = stone_at(point) else {
        return;
    };
    let Some(center) = axes.pos(point) else {
        return;
    };

    let ring_color = match color {
        Color::Black => LAST_MOVE_ON_BLACK,
        Color::White => LAST_MOVE_ON_WHITE,
    };
    let ring_radius = geom.stone_radius * LAST_MOVE_RADIUS_RATIO;
    let ring_width = (geom.stone_radius * 0.14_f32).clamp(1.2_f32, 2.8_f32);
    painter.circle_stroke(center, ring_radius, Stroke::new(ring_width, ring_color));
}

fn paint_hover(
    painter: &Painter,
    geom: &BoardGeometry,
    axes: &SnappedAxes,
    hover: Option<HoverPreview>,
    stone_at: &impl Fn(Point) -> Option<Color>,
) {
    let Some(preview) = hover else {
        return;
    };
    if geom.stone_radius <= 0.0_f32 || stone_at(preview.point).is_some() {
        return;
    }
    let Some(center) = axes.pos(preview.point) else {
        return;
    };

    if preview.legal {
        let (fill, rim) = match preview.color {
            Color::Black => (
                Color32::from_rgba_unmultiplied(24, 26, 30, 112),
                Color32::from_rgba_unmultiplied(10, 11, 13, 140),
            ),
            Color::White => (
                Color32::from_rgba_unmultiplied(242, 240, 234, 156),
                Color32::from_rgba_unmultiplied(105, 99, 90, 150),
            ),
        };
        painter.circle(center, geom.stone_radius, fill, Stroke::new(0.9_f32, rim));
    } else {
        let half = (geom.stone_radius * 0.28_f32).max(2.5_f32);
        let width = (geom.stone_radius * 0.14_f32).clamp(1.4_f32, 2.6_f32);
        let stroke = Stroke::new(width, Color32::from_rgba_unmultiplied(214, 64, 64, 195));
        painter.line_segment(
            [
                Pos2::new(center.x - half, center.y - half),
                Pos2::new(center.x + half, center.y + half),
            ],
            stroke,
        );
        painter.line_segment(
            [
                Pos2::new(center.x - half, center.y + half),
                Pos2::new(center.x + half, center.y - half),
            ],
            stroke,
        );
    }
}

fn for_each_stone(
    axes: &SnappedAxes,
    stone_at: &impl Fn(Point) -> Option<Color>,
    mut visit: impl FnMut(Pos2, Color),
) {
    for (y_idx, &y_pos) in axes.ys.iter().enumerate() {
        let Ok(y) = u8::try_from(y_idx) else {
            continue;
        };
        for (x_idx, &x_pos) in axes.xs.iter().enumerate() {
            let Ok(x) = u8::try_from(x_idx) else {
                continue;
            };
            if let Some(color) = stone_at(Point { x, y }) {
                visit(Pos2::new(x_pos, y_pos), color);
            }
        }
    }
}

fn star_edge_offset(dim: u8) -> Option<u8> {
    if dim >= 13 {
        Some(3)
    } else if dim >= 9 {
        Some(2)
    } else {
        None
    }
}

fn column_label(x: u8) -> Option<&'static str> {
    let idx = usize::from(x);
    GTP_COLUMNS.get(idx..idx + 1)
}

fn is_odd(value: u8) -> bool {
    (value & 1) == 1
}

fn snap_stroke_center(coord: f32, stroke_width: f32, pixels_per_point: f32) -> f32 {
    let physical_width = (stroke_width * pixels_per_point).round().max(1.0_f32);
    let physical_coord = coord * pixels_per_point;
    let is_odd_px = ((physical_width as u32) & 1) == 1;
    let snapped = if is_odd_px {
        physical_coord.floor() + 0.5_f32
    } else {
        physical_coord.round()
    };
    snapped / pixels_per_point
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f32 = 1e-3_f32;

    #[test]
    fn geometry_centers_square_and_rectangular_boards_with_square_cells() {
        let area = Rect::from_min_size(
            Pos2::new(20.0_f32, 40.0_f32),
            Vec2::new(800.0_f32, 600.0_f32),
        );

        let square = BoardGeometry::compute(area, 19, 19).unwrap();
        assert!((square.board_rect.width() - square.board_rect.height()).abs() < EPS);
        assert!((square.board_rect.center().x - area.center().x).abs() < EPS);
        assert!((square.board_rect.center().y - area.center().y).abs() < EPS);
        assert!(square.board_rect.height() <= area.height() + EPS);

        let rect = BoardGeometry::compute(area, 19, 9).unwrap();
        assert!(rect.board_rect.width() > rect.board_rect.height());
        assert!(rect.board_rect.width() <= area.width() + EPS);
        assert!(rect.board_rect.height() <= area.height() + EPS);
        let p00 = rect.intersection_pos(Point { x: 0, y: 0 }).unwrap();
        let p10 = rect.intersection_pos(Point { x: 1, y: 0 }).unwrap();
        let p01 = rect.intersection_pos(Point { x: 0, y: 1 }).unwrap();
        assert!(((p10.x - p00.x) - (p01.y - p00.y)).abs() < EPS);
    }

    #[test]
    fn geometry_rejects_invalid_dimensions_and_empty_rects() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::splat(400.0_f32));
        assert!(BoardGeometry::compute(area, 0, 19,).is_none());
        assert!(BoardGeometry::compute(area, 19, 0,).is_none());
        assert!(BoardGeometry::compute(area, MAX_BOARD_SIZE + 1, 19,).is_none());
        assert!(BoardGeometry::compute(Rect::ZERO, 19, 19,).is_none());
        assert!(
            BoardGeometry::compute(
                Rect::from_min_size(Pos2::ZERO, Vec2::new(f32::NAN, 400.0_f32)),
                19,
                19
            )
            .is_none()
        );
        assert!(BoardGeometry::compute(area, 1, 1).is_some());
    }

    #[test]
    fn geometry_keeps_fixed_margin_without_stone_overlap() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::splat(720.0_f32));
        let geom = BoardGeometry::compute(area, 19, 19).unwrap();

        let margin = geom.grid_origin.x - geom.board_rect.left();
        assert!((margin - geom.cell_size * BOARD_MARGIN_CELLS).abs() < EPS);
        assert!(geom.cell_size * COORD_OFFSET_CELLS > geom.stone_radius);
        assert!(margin > geom.cell_size * COORD_OFFSET_CELLS);
    }

    #[test]
    fn hit_test_snaps_within_tolerance_and_rejects_midpoints_and_margins() {
        let area = Rect::from_min_size(
            Pos2::new(10.0_f32, 20.0_f32),
            Vec2::new(800.0_f32, 600.0_f32),
        );
        let geom = BoardGeometry::compute(area, 13, 9).unwrap();
        let c = geom.cell_size;

        let origin = geom.intersection_pos(Point { x: 0, y: 0 }).unwrap();
        assert_eq!(geom.hit_test(origin), Some(Point { x: 0, y: 0 }));
        assert_eq!(
            geom.hit_test(origin + Vec2::new(0.45_f32 * c, -0.45_f32 * c)),
            Some(Point { x: 0, y: 0 })
        );
        // Neither the midpoint between intersections nor the coordinate margin should trigger an accidental move.
        assert_eq!(
            geom.hit_test(origin + Vec2::new(0.50_f32 * c, 0.0_f32)),
            None
        );
        assert_eq!(
            geom.hit_test(origin - Vec2::new(COORD_OFFSET_CELLS * c, 0.0_f32)),
            None
        );

        let corner = geom.intersection_pos(Point { x: 12, y: 8 }).unwrap();
        assert_eq!(geom.hit_test(corner), Some(Point { x: 12, y: 8 }));
        assert_eq!(
            geom.hit_test(corner + Vec2::new(0.60_f32 * c, 0.0_f32)),
            None
        );
        assert_eq!(geom.hit_test(Pos2::new(f32::NAN, origin.y)), None);
        assert_eq!(geom.hit_test(Pos2::new(origin.x, f32::INFINITY)), None);
    }

    #[test]
    fn intersection_pos_matches_corners_and_rejects_out_of_bounds() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::splat(500.0_f32));
        let geom = BoardGeometry::compute(area, 9, 13).unwrap();

        let top_left = geom.intersection_pos(Point { x: 0, y: 0 }).unwrap();
        let bottom_right = geom.intersection_pos(Point { x: 8, y: 12 }).unwrap();
        assert!((bottom_right.x - top_left.x - 8.0_f32 * geom.cell_size).abs() < EPS);
        assert!((bottom_right.y - top_left.y - 12.0_f32 * geom.cell_size).abs() < EPS);
        assert!(geom.intersection_pos(Point { x: 9, y: 0 }).is_none());
        assert!(geom.intersection_pos(Point { x: 0, y: 13 }).is_none());
    }

    #[test]
    fn star_points_match_standard_sizes() {
        let s19 = star_points(19, 19);
        assert_eq!(s19.len(), 9);
        assert!(s19.contains(&Point { x: 3, y: 3 }));
        assert!(s19.contains(&Point { x: 9, y: 9 }));
        assert!(s19.contains(&Point { x: 15, y: 15 }));
        assert!(s19.contains(&Point { x: 9, y: 3 }));

        let s13 = star_points(13, 13);
        assert_eq!(s13.len(), 5);
        assert!(s13.contains(&Point { x: 3, y: 3 }));
        assert!(s13.contains(&Point { x: 6, y: 6 }));

        let s9 = star_points(9, 9);
        assert_eq!(s9.len(), 5);
        assert!(s9.contains(&Point { x: 2, y: 2 }));
        assert!(s9.contains(&Point { x: 4, y: 4 }));

        assert_eq!(star_points(10, 10).len(), 4);
        assert_eq!(star_points(7, 7), vec![Point { x: 3, y: 3 }]);
        assert!(star_points(4, 4).is_empty());
        assert_eq!(star_points(19, 9).len(), 5);
        assert!(star_points(0, 19).is_empty());
    }

    #[test]
    fn gtp_column_labels_skip_letter_i_and_match_max_board_size() {
        assert_eq!(GTP_COLUMNS.len(), usize::from(MAX_BOARD_SIZE));
        assert!(!GTP_COLUMNS.contains('I'));
        assert_eq!(column_label(0), Some("A"));
        assert_eq!(column_label(7), Some("H"));
        assert_eq!(column_label(8), Some("J"));
        assert_eq!(column_label(15), Some("Q"));
        assert_eq!(column_label(18), Some("T"));
        assert_eq!(column_label(24), Some("Z"));
        assert_eq!(column_label(25), None);
    }

    #[test]
    fn snap_stroke_center_aligns_odd_and_even_physical_widths() {
        assert!((snap_stroke_center(10.2_f32, 1.0_f32, 1.0_f32) - 10.5_f32).abs() < EPS);
        assert!((snap_stroke_center(10.2_f32, 1.0_f32, 2.0_f32) - 10.0_f32).abs() < EPS);
        assert!((snap_stroke_center(10.3_f32, 1.0_f32, 2.0_f32) - 10.5_f32).abs() < EPS);
    }
}
