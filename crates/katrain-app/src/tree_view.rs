use crate::graph_view::{self, MoveLoss};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Painter, PointerButton,
    Pos2, Rect, ScrollArea, Sense, Shape, Stroke, Ui, Vec2,
};
use go_core::{Color, GameNode, GameTree, Move, NodeId};
use katago_client::AnalysisUpdate;
use std::collections::{HashMap, HashSet};

const CELL_STEP_X: f32 = 26.0;
const CELL_STEP_Y: f32 = 26.0;
const NODE_RADIUS: f32 = 9.5;
const HIT_RADIUS: f32 = 12.0;
const CANVAS_PADDING: f32 = 16.0;
const CULL_MARGIN: f32 = NODE_RADIUS + 4.0;
const SCROLL_MARGIN: f32 = 12.0;
const COMMENT_PREVIEW_CHARS: usize = 60;

const CANVAS_BG: Color32 = Color32::from_rgb(24, 27, 32);
const CANVAS_BORDER: Color32 = Color32::from_rgb(56, 62, 72);
const HEADER_MUTED: Color32 = Color32::from_rgb(156, 163, 175);
const EDGE_INACTIVE: Color32 = Color32::from_rgb(86, 94, 108);
const EDGE_ACTIVE: Color32 = Color32::from_rgb(56, 189, 248);
const CURRENT_RING: Color32 = Color32::from_rgb(34, 211, 238);

const ROOT_FILL: Color32 = Color32::from_rgb(75, 85, 99);
const ROOT_STROKE: Color32 = Color32::from_rgb(148, 163, 184);
const ROOT_TEXT: Color32 = Color32::from_rgb(241, 245, 249);
const EMPTY_NODE_FILL: Color32 = Color32::from_rgb(63, 69, 81);

const BLACK_FILL: Color32 = Color32::from_rgb(30, 32, 36);
const BLACK_STROKE: Color32 = Color32::from_rgb(138, 146, 160);
const BLACK_TEXT: Color32 = Color32::from_rgb(241, 245, 249);

const WHITE_FILL: Color32 = Color32::from_rgb(236, 233, 226);
const WHITE_STROKE: Color32 = Color32::from_rgb(107, 114, 128);
const WHITE_TEXT: Color32 = Color32::from_rgb(24, 27, 32);

const COMMENT_DOT: Color32 = Color32::from_rgb(250, 204, 21);
const ANALYSIS_DOT: Color32 = Color32::from_rgb(74, 222, 128);
const DOT_OUTLINE: Color32 = Color32::from_rgb(20, 23, 28);

/// Cache and scroll-follow state for the PV variation-tree panel.
#[derive(Default)]
pub struct TreeViewState {
    layout: Option<TreeLayout>,
    last_scrolled: HashMap<String, NodeId>,
}

impl TreeViewState {
    /// Call after the game-tree structure changes or a game is replaced to rebuild the layout cache next frame.
    pub fn invalidate(&mut self) {
        self.layout = None;
        self.last_scrolled.clear();
    }

    /// Render the variation-tree card header and scrollable canvas; return the target `NodeId` when the user clicks a node.
    pub fn show<'a, F>(
        &mut self,
        ui: &mut Ui,
        id_salt: &str,
        body_height: f32,
        tree: &GameTree,
        perspective: Color,
        mut analysis_of: F,
    ) -> Option<NodeId>
    where
        F: FnMut(NodeId) -> Option<&'a AnalysisUpdate>,
    {
        self.ensure_layout(tree);
        let layout = self.layout.as_ref()?;

        let mut center_requested = false;
        ui.horizontal(|ui| {
            ui.strong("PV Variation Tree");
            let summary = if layout.branch_point_count == 0 {
                format!("{} nodes", layout.nodes.len())
            } else {
                format!(
                    "{} nodes · {} branches",
                    layout.nodes.len(),
                    layout.branch_point_count
                )
            };
            ui.colored_label(HEADER_MUTED, summary);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .small_button("Center")
                    .on_hover_text("Center the variation tree on the current node")
                    .clicked()
                {
                    center_requested = true;
                }
            });
        });

        ui.add_space(4.0_f32);

        let current_id = tree.current();
        let active_path: HashSet<NodeId> = tree.path_to_root(current_id).into_iter().collect();
        let content_size = layout.canvas_size();
        let mut clicked = None;

        Frame::default()
            .fill(CANVAS_BG)
            .corner_radius(CornerRadius::same(4))
            .stroke(Stroke::new(1.0_f32, CANVAS_BORDER))
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                ScrollArea::both()
                    .id_salt(id_salt)
                    .max_height(body_height)
                    .min_scrolled_height(body_height)
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        let (rect, response) = ui.allocate_exact_size(content_size, Sense::click());
                        let origin = rect.min;

                        let cursor_changed =
                            self.last_scrolled.get(id_salt).copied() != Some(current_id);
                        if (center_requested || cursor_changed)
                            && let Some(placed) = layout.placed_of(current_id)
                        {
                            let center_screen =
                                origin + cell_center_local(placed.col, placed.row).to_vec2();
                            let target = Rect::from_center_size(
                                center_screen,
                                Vec2::splat(NODE_RADIUS * 2.0_f32 + SCROLL_MARGIN * 2.0_f32),
                            );
                            let align = center_requested.then_some(Align::Center);
                            ui.scroll_to_rect(target, align);
                            self.last_scrolled.insert(id_salt.to_string(), current_id);
                        }

                        if response.clicked_by(PointerButton::Primary)
                            && let Some(pointer) = response.interact_pointer_pos()
                            && let Some(idx) = layout.hit_test_local((pointer - origin).to_pos2())
                            && let Some(placed) = layout.nodes.get(idx)
                        {
                            clicked = Some(placed.id);
                        }

                        let hovered_idx = response
                            .hover_pos()
                            .and_then(|pos| layout.hit_test_local((pos - origin).to_pos2()));
                        if hovered_idx.is_some() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }

                        let (min_col, max_col, min_row, max_row) = visible_grid_bounds(viewport);
                        let painter = ui.painter_at(rect.intersect(ui.clip_rect()));

                        // Draw inactive edges first and the active path on top so sibling trunks do not cover it.
                        let inactive_stroke = Stroke::new(1.5_f32, EDGE_INACTIVE);
                        let active_stroke = Stroke::new(2.2_f32, EDGE_ACTIVE);
                        for edge in &layout.edges {
                            if !edge_visible(edge, min_col, max_col, min_row, max_row)
                                || active_path.contains(&edge.child_id)
                            {
                                continue;
                            }
                            paint_edge(&painter, origin, edge, inactive_stroke);
                        }
                        for edge in &layout.edges {
                            if !edge_visible(edge, min_col, max_col, min_row, max_row)
                                || !active_path.contains(&edge.child_id)
                            {
                                continue;
                            }
                            paint_edge(&painter, origin, edge, active_stroke);
                        }

                        for (idx, placed) in layout.nodes.iter().enumerate() {
                            if placed.col < min_col
                                || placed.col > max_col
                                || placed.row < min_row
                                || placed.row > max_row
                            {
                                continue;
                            }
                            let Some(node) = tree.get(placed.id) else {
                                continue;
                            };
                            let center =
                                origin + cell_center_local(placed.col, placed.row).to_vec2();
                            let node_analysis = analysis_of(placed.id);
                            let parent_analysis = node.parent.and_then(&mut analysis_of);
                            let move_loss = graph_view::evaluate_move_loss(
                                node,
                                parent_analysis,
                                node_analysis,
                            );
                            paint_node(
                                &painter,
                                center,
                                node,
                                placed.id == current_id,
                                hovered_idx == Some(idx),
                                node_analysis.is_some(),
                                move_loss,
                            );
                        }

                        if let Some(idx) = hovered_idx
                            && let Some(placed) = layout.nodes.get(idx)
                            && let Some(node) = tree.get(placed.id)
                        {
                            let node_analysis = analysis_of(placed.id);
                            let parent_analysis = node.parent.and_then(&mut analysis_of);
                            let move_loss = graph_view::evaluate_move_loss(
                                node,
                                parent_analysis,
                                node_analysis,
                            );
                            let tooltip = format_node_tooltip(
                                placed,
                                node,
                                tree.info.board_x,
                                tree.info.board_y,
                                node_analysis,
                                move_loss,
                                perspective,
                            );
                            response.on_hover_text_at_pointer(tooltip);
                        }
                    });
            });

        clicked
    }

    fn ensure_layout(&mut self, tree: &GameTree) {
        let current = tree.current();
        let current_rev = tree.get(current).map(|node| node.revision);
        let is_fresh = self.layout.as_ref().is_some_and(|layout| {
            layout.root_id == tree.root()
                && layout
                    .placed_of(current)
                    .is_some_and(|placed| Some(placed.revision) == current_rev)
        });
        if !is_fresh {
            self.layout = Some(TreeLayout::build(tree));
        }
    }
}

struct PlacedNode {
    id: NodeId,
    col: usize,
    row: usize,
    revision: u64,
    sibling_index: usize,
    sibling_count: usize,
}

struct TreeEdge {
    parent_col: usize,
    parent_row: usize,
    child_id: NodeId,
    child_col: usize,
    child_row: usize,
}

struct ParentLink {
    id: NodeId,
    col: usize,
    row: usize,
    sibling_index: usize,
    sibling_count: usize,
}

struct PendingSpine {
    start_id: NodeId,
    parent: Option<ParentLink>,
}

#[derive(Default)]
struct RowOccupancy {
    nodes: Vec<Vec<(usize, usize)>>,
    stems: HashMap<(usize, usize), NodeId>,
}

impl RowOccupancy {
    fn has_node_conflict(&self, row: usize, start_col: usize, end_col: usize) -> bool {
        let lo = start_col.saturating_sub(1);
        let hi = end_col.saturating_add(1);
        self.nodes
            .get(row)
            .is_some_and(|intervals| intervals.iter().any(|&(a, b)| a <= hi && b >= lo))
    }

    fn has_stem_conflict(&self, row: usize, start_col: usize, end_col: usize) -> bool {
        (start_col..=end_col).any(|col| self.stems.contains_key(&(col, row)))
    }

    fn stem_path_clear(
        &self,
        parent_id: NodeId,
        parent_col: usize,
        from_row: usize,
        to_row: usize,
    ) -> bool {
        for r in from_row..to_row {
            if self.nodes.get(r).is_some_and(|intervals| {
                intervals
                    .iter()
                    .any(|&(a, b)| a <= parent_col && parent_col <= b)
            }) {
                return false;
            }
            if self
                .stems
                .get(&(parent_col, r))
                .is_some_and(|&owner| owner != parent_id)
            {
                return false;
            }
        }
        true
    }

    fn find_row(
        &self,
        parent_id: NodeId,
        parent_col: usize,
        stem_check_start: usize,
        min_row: usize,
        start_col: usize,
        end_col: usize,
    ) -> usize {
        let mut row = min_row;
        let mut fallback_row = None;
        while row < self.nodes.len() {
            let row_free = !self.has_node_conflict(row, start_col, end_col)
                && !self.has_stem_conflict(row, start_col, end_col);
            if row_free {
                if self.stem_path_clear(parent_id, parent_col, stem_check_start, row) {
                    return row;
                }
                if fallback_row.is_none() {
                    fallback_row = Some(row);
                }
            }
            row += 1;
        }
        if self.stem_path_clear(parent_id, parent_col, stem_check_start, row) {
            row
        } else {
            fallback_row.unwrap_or(row)
        }
    }

    fn reserve_spine(&mut self, row: usize, start_col: usize, end_col: usize) {
        if self.nodes.len() <= row {
            self.nodes.resize_with(row + 1, Vec::new);
        }
        if let Some(intervals) = self.nodes.get_mut(row) {
            intervals.push((start_col, end_col));
        }
    }

    fn reserve_stem(
        &mut self,
        parent_id: NodeId,
        parent_col: usize,
        from_row: usize,
        to_row: usize,
    ) {
        for r in from_row..to_row {
            self.stems.insert((parent_col, r), parent_id);
        }
    }
}

struct TreeLayout {
    root_id: NodeId,
    nodes: Vec<PlacedNode>,
    edges: Vec<TreeEdge>,
    index_by_id: HashMap<NodeId, usize>,
    grid: HashMap<(usize, usize), usize>,
    max_col: usize,
    max_row: usize,
    branch_point_count: usize,
}

impl TreeLayout {
    /// Iterative compact main-spine layout:
    /// - Assign each continuous `children[0]` path to one row, with the main line fixed at row 0.
    /// - Process branch points from deepest to shallowest and preserve the `children` order for sibling branches (`↑` / `↓` keys).
    /// - Keep at least one column between unrelated branches on the same row and prevent horizontal branches from crossing vertical trunks.
    fn build(tree: &GameTree) -> Self {
        let root_id = tree.root();
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        let mut index_by_id = HashMap::new();
        let mut grid = HashMap::new();
        let mut visited = HashSet::new();
        let mut occupancy = RowOccupancy::default();
        let mut parent_last_row: HashMap<NodeId, usize> = HashMap::new();
        let mut max_col = 0_usize;
        let mut max_row = 0_usize;
        let mut branch_point_count = 0_usize;

        let mut stack = vec![PendingSpine {
            start_id: root_id,
            parent: None,
        }];

        while let Some(task) = stack.pop() {
            let start_col = task.parent.as_ref().map_or(0, |p| p.col.saturating_add(1));
            let mut spine = Vec::new();
            let mut cursor = Some(task.start_id);
            while let Some(node_id) = cursor {
                if visited.contains(&node_id) {
                    break;
                }
                let Some(node) = tree.get(node_id) else {
                    break;
                };
                visited.insert(node_id);
                let live_children: Vec<NodeId> = node
                    .children
                    .iter()
                    .copied()
                    .filter(|&cid| tree.get(cid).is_some())
                    .collect();
                let next = live_children.first().copied();
                spine.push((node_id, node.revision, live_children));
                cursor = next;
            }

            if spine.is_empty() {
                continue;
            }

            let end_col = start_col.saturating_add(spine.len().saturating_sub(1));
            let row = if let Some(parent) = &task.parent {
                let prev_row = parent_last_row
                    .get(&parent.id)
                    .copied()
                    .unwrap_or(parent.row);
                let min_row = prev_row.saturating_add(1);
                let stem_check_start = prev_row.max(parent.row.saturating_add(1));
                let chosen = occupancy.find_row(
                    parent.id,
                    parent.col,
                    stem_check_start,
                    min_row,
                    start_col,
                    end_col,
                );
                occupancy.reserve_stem(parent.id, parent.col, stem_check_start, chosen);
                parent_last_row.insert(parent.id, chosen);
                edges.push(TreeEdge {
                    parent_col: parent.col,
                    parent_row: parent.row,
                    child_id: task.start_id,
                    child_col: start_col,
                    child_row: chosen,
                });
                chosen
            } else {
                0
            };

            occupancy.reserve_spine(row, start_col, end_col);
            max_col = max_col.max(end_col);
            max_row = max_row.max(row);

            for (offset, (node_id, revision, live_children)) in spine.iter().enumerate() {
                let col = start_col.saturating_add(offset);
                let (sibling_index, sibling_count) = if offset == 0 {
                    task.parent
                        .as_ref()
                        .map_or((0, 1), |p| (p.sibling_index, p.sibling_count))
                } else {
                    let prev_count = spine
                        .get(offset - 1)
                        .map_or(1, |(_, _, ch)| ch.len().max(1));
                    (0, prev_count)
                };

                let idx = nodes.len();
                nodes.push(PlacedNode {
                    id: *node_id,
                    col,
                    row,
                    revision: *revision,
                    sibling_index,
                    sibling_count,
                });
                index_by_id.insert(*node_id, idx);
                grid.insert((col, row), idx);

                if offset > 0 {
                    edges.push(TreeEdge {
                        parent_col: col.saturating_sub(1),
                        parent_row: row,
                        child_id: *node_id,
                        child_col: col,
                        child_row: row,
                    });
                }

                if live_children.len() > 1 {
                    branch_point_count += 1;
                }
            }

            // Push main-spine nodes shallow-to-deep (LIFO processes them deep-to-shallow); push siblings in reverse to preserve top-to-bottom order.
            for (offset, (node_id, _, live_children)) in spine.into_iter().enumerate() {
                if live_children.len() <= 1 {
                    continue;
                }
                let col = start_col.saturating_add(offset);
                let sibling_count = live_children.len();
                for (sibling_index, child_id) in live_children.into_iter().enumerate().skip(1).rev()
                {
                    stack.push(PendingSpine {
                        start_id: child_id,
                        parent: Some(ParentLink {
                            id: node_id,
                            col,
                            row,
                            sibling_index,
                            sibling_count,
                        }),
                    });
                }
            }
        }

        Self {
            root_id,
            nodes,
            edges,
            index_by_id,
            grid,
            max_col,
            max_row,
            branch_point_count,
        }
    }

    fn placed_of(&self, id: NodeId) -> Option<&PlacedNode> {
        let &idx = self.index_by_id.get(&id)?;
        self.nodes.get(idx)
    }

    fn canvas_size(&self) -> Vec2 {
        let width = CANVAS_PADDING * 2.0_f32 + (self.max_col as f32) * CELL_STEP_X;
        let height = CANVAS_PADDING * 2.0_f32 + (self.max_row as f32) * CELL_STEP_Y;
        Vec2::new(width, height)
    }

    fn hit_test_local(&self, local: Pos2) -> Option<usize> {
        let fx = (local.x - CANVAS_PADDING) / CELL_STEP_X;
        let fy = (local.y - CANVAS_PADDING) / CELL_STEP_Y;
        if !fx.is_finite() || !fy.is_finite() || fx < -0.5_f32 || fy < -0.5_f32 {
            return None;
        }
        let col = fx.round() as usize;
        let row = fy.round() as usize;
        let &idx = self.grid.get(&(col, row))?;
        let center = cell_center_local(col, row);
        (local.distance_sq(center) <= HIT_RADIUS * HIT_RADIUS).then_some(idx)
    }
}

fn cell_center_local(col: usize, row: usize) -> Pos2 {
    Pos2::new(
        CANVAS_PADDING + (col as f32) * CELL_STEP_X,
        CANVAS_PADDING + (row as f32) * CELL_STEP_Y,
    )
}

fn visible_grid_bounds(viewport: Rect) -> (usize, usize, usize, usize) {
    let min_col = ((viewport.min.x - CULL_MARGIN - CANVAS_PADDING) / CELL_STEP_X)
        .floor()
        .max(0.0_f32) as usize;
    let max_col = ((viewport.max.x + CULL_MARGIN - CANVAS_PADDING) / CELL_STEP_X)
        .ceil()
        .max(0.0_f32) as usize;
    let min_row = ((viewport.min.y - CULL_MARGIN - CANVAS_PADDING) / CELL_STEP_Y)
        .floor()
        .max(0.0_f32) as usize;
    let max_row = ((viewport.max.y + CULL_MARGIN - CANVAS_PADDING) / CELL_STEP_Y)
        .ceil()
        .max(0.0_f32) as usize;
    (min_col, max_col, min_row, max_row)
}

fn edge_visible(
    edge: &TreeEdge,
    min_col: usize,
    max_col: usize,
    min_row: usize,
    max_row: usize,
) -> bool {
    edge.child_col >= min_col
        && edge.parent_col <= max_col
        && edge.child_row >= min_row
        && edge.parent_row <= max_row
}

fn paint_edge(painter: &Painter, origin: Pos2, edge: &TreeEdge, stroke: Stroke) {
    let start = origin + cell_center_local(edge.parent_col, edge.parent_row).to_vec2();
    let end = origin + cell_center_local(edge.child_col, edge.child_row).to_vec2();
    if edge.child_row <= edge.parent_row.saturating_add(1) {
        painter.line_segment([start, end], stroke);
    } else {
        let bend = origin + cell_center_local(edge.parent_col, edge.child_row - 1).to_vec2();
        painter.add(Shape::line(vec![start, bend, end], stroke));
    }
}

fn paint_node(
    painter: &Painter,
    center: Pos2,
    node: &GameNode,
    is_current: bool,
    is_hovered: bool,
    has_analysis: bool,
    move_loss: Option<MoveLoss>,
) {
    let (fill, stroke_color, text_color, label) = if node.parent.is_none() {
        (ROOT_FILL, ROOT_STROKE, ROOT_TEXT, "0".to_string())
    } else {
        match node.play {
            Some((Color::Black, Move::Play(_))) => {
                (BLACK_FILL, BLACK_STROKE, BLACK_TEXT, node.depth.to_string())
            }
            Some((Color::White, Move::Play(_))) => {
                (WHITE_FILL, WHITE_STROKE, WHITE_TEXT, node.depth.to_string())
            }
            Some((Color::Black, Move::Pass)) => {
                (BLACK_FILL, BLACK_STROKE, BLACK_TEXT, "P".to_string())
            }
            Some((Color::White, Move::Pass)) => {
                (WHITE_FILL, WHITE_STROKE, WHITE_TEXT, "P".to_string())
            }
            None => {
                let mark = if !node.setup_black.is_empty() || !node.setup_white.is_empty() {
                    "+"
                } else {
                    "·"
                };
                (EMPTY_NODE_FILL, ROOT_STROKE, ROOT_TEXT, mark.to_string())
            }
        }
    };

    if is_current {
        painter.circle_stroke(
            center,
            NODE_RADIUS + 2.6_f32,
            Stroke::new(2.0_f32, CURRENT_RING),
        );
    } else if is_hovered {
        let hover_ring = Color32::from_rgba_unmultiplied(148, 163, 184, 170);
        painter.circle_stroke(
            center,
            NODE_RADIUS + 2.2_f32,
            Stroke::new(1.5_f32, hover_ring),
        );
    }

    let flagged_color = move_loss
        .filter(|loss| loss.severity.is_flagged())
        .map(|loss| loss.severity.color());
    let (node_stroke_width, node_stroke_color) = match flagged_color {
        Some(color) => (1.8_f32, color),
        None => (1.1_f32, stroke_color),
    };
    painter.circle(
        center,
        NODE_RADIUS,
        fill,
        Stroke::new(node_stroke_width, node_stroke_color),
    );

    let font_size = match label.len() {
        0..=2 => 9.2_f32,
        3 => 7.6_f32,
        _ => 6.6_f32,
    };
    painter.text(
        center,
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(font_size),
        text_color,
    );

    let badge_offset = NODE_RADIUS * 0.72_f32;
    let badge_stroke = Stroke::new(1.0_f32, DOT_OUTLINE);
    if !node.comment.trim().is_empty() {
        painter.circle(
            center + Vec2::new(badge_offset, -badge_offset),
            2.6_f32,
            COMMENT_DOT,
            badge_stroke,
        );
    }
    if has_analysis {
        let (dot_radius, dot_color) = match flagged_color {
            Some(color) => (3.0_f32, color),
            None => (2.6_f32, ANALYSIS_DOT),
        };
        painter.circle(
            center + Vec2::new(badge_offset, badge_offset),
            dot_radius,
            dot_color,
            badge_stroke,
        );
    }
}

fn format_node_tooltip(
    placed: &PlacedNode,
    node: &GameNode,
    board_x: u8,
    board_y: u8,
    analysis: Option<&AnalysisUpdate>,
    move_loss: Option<MoveLoss>,
    perspective: Color,
) -> String {
    let mut header = if node.parent.is_none() {
        "Root (start)".to_string()
    } else if let Some((color, mv)) = node.play {
        let side = match color {
            Color::Black => "Black",
            Color::White => "White",
        };
        let coord = match mv {
            Move::Pass => "Pass".to_string(),
            Move::Play(point) => point
                .to_gtp(board_x, board_y)
                .unwrap_or_else(|_| format!("({}, {})", point.x, point.y)),
        };
        format!("Move {} · {side} {coord}", node.depth)
    } else {
        format!("Node {} · setup / empty node", node.depth)
    };

    if placed.sibling_count > 1 {
        let kind = if placed.sibling_index == 0 {
            "Main line"
        } else {
            "Variation"
        };
        header.push_str(&format!(
            " ({kind} {}/{})",
            placed.sibling_index + 1,
            placed.sibling_count
        ));
    }

    let mut lines = vec![header];
    if let Some(update) = analysis {
        let root = &update.root;
        let eval =
            graph_view::format_eval_brief(root.black_winrate, root.black_score_lead, perspective);
        let phase = if update.is_during_search {
            " · searching"
        } else {
            ""
        };
        lines.push(format!("{eval} · visits {}{phase}", root.visits));
    }
    if let Some(loss) = move_loss {
        lines.push(graph_view::format_move_loss_summary(loss));
    }
    if let Some(comment) = first_comment_line(&node.comment, COMMENT_PREVIEW_CHARS) {
        lines.push(format!("Comment: {comment}"));
    }
    lines.join("\n")
}

fn first_comment_line(comment: &str, max_chars: usize) -> Option<String> {
    let line = comment.lines().map(str::trim).find(|s| !s.is_empty())?;
    let mut chars = line.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        Some(format!("{prefix}…"))
    } else {
        Some(prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use go_core::{GameInfo, Point};
    use katago_client::{RequestId, RootAnalysis};

    fn pt(x: u8, y: u8) -> Move {
        Move::Play(Point { x, y })
    }

    fn coords(layout: &TreeLayout, id: NodeId) -> (usize, usize) {
        let placed = layout.placed_of(id).unwrap();
        (placed.col, placed.row)
    }

    #[test]
    fn mainline_stays_on_row_zero_and_counts_no_branches() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        let m1 = tree.play_or_select(Color::Black, pt(3, 3));
        let m2 = tree.play_or_select(Color::White, pt(15, 15));
        let m3 = tree.play_or_select(Color::Black, Move::Pass);

        let layout = TreeLayout::build(&tree);
        assert_eq!(layout.nodes.len(), 4);
        assert_eq!(layout.branch_point_count, 0);
        assert_eq!(coords(&layout, root), (0, 0));
        assert_eq!(coords(&layout, m1), (1, 0));
        assert_eq!(coords(&layout, m2), (2, 0));
        assert_eq!(coords(&layout, m3), (3, 0));
    }

    #[test]
    fn siblings_follow_child_order_with_horizontal_gap() {
        let mut tree = GameTree::new(GameInfo::default());
        let m1 = tree.play_or_select(Color::Black, pt(3, 3));
        let m2 = tree.play_or_select(Color::White, pt(15, 3));

        assert!(tree.set_current(m1));
        let v1 = tree.play_or_select(Color::White, pt(15, 15));
        let v1a = tree.play_or_select(Color::Black, pt(3, 15));

        assert!(tree.set_current(v1));
        let v1b = tree.play_or_select(Color::Black, pt(9, 9));

        assert!(tree.set_current(m1));
        let v2 = tree.play_or_select(Color::White, pt(4, 4));

        let layout = TreeLayout::build(&tree);
        assert_eq!(layout.branch_point_count, 2);
        assert_eq!(coords(&layout, m2), (2, 0));
        assert_eq!(coords(&layout, v1), (2, 1));
        assert_eq!(coords(&layout, v1a), (3, 1));
        assert_eq!(coords(&layout, v1b), (3, 2));
        assert_eq!(coords(&layout, v2), (2, 3));
        assert!(coords(&layout, m2).1 < coords(&layout, v1).1);
        assert!(coords(&layout, v1).1 < coords(&layout, v2).1);
    }

    #[test]
    fn compact_packing_reuses_row_with_one_column_gap_and_clear_stems() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        let m1 = tree.play_or_select(Color::Black, pt(3, 3));
        let _m2 = tree.play_or_select(Color::White, pt(15, 3));
        let m3 = tree.play_or_select(Color::Black, pt(15, 15));
        let _m4 = tree.play_or_select(Color::White, pt(3, 15));

        let b1 = tree
            .append_child(m1, Some((Color::White, pt(4, 4))))
            .unwrap();
        let b3 = tree
            .append_child(m3, Some((Color::White, pt(14, 14))))
            .unwrap();
        let r1 = tree
            .append_child(root, Some((Color::Black, pt(9, 9))))
            .unwrap();

        let layout = TreeLayout::build(&tree);
        assert_eq!(coords(&layout, b3), (4, 1));
        assert_eq!(coords(&layout, b1), (2, 1));
        assert_eq!(coords(&layout, r1), (1, 2));
    }

    #[test]
    fn hit_test_matches_node_center_and_rejects_gaps() {
        let mut tree = GameTree::new(GameInfo::default());
        let m1 = tree.play_or_select(Color::Black, pt(3, 3));
        let layout = TreeLayout::build(&tree);

        let center = cell_center_local(1, 0);
        let hit = layout
            .hit_test_local(center + Vec2::new(4.0_f32, -3.0_f32))
            .unwrap();
        assert_eq!(layout.nodes[hit].id, m1);

        let midpoint = Pos2::new(center.x - CELL_STEP_X * 0.5_f32, center.y);
        assert_eq!(layout.hit_test_local(midpoint), None);
        assert_eq!(layout.hit_test_local(Pos2::new(-10.0_f32, 0.0_f32)), None);
        assert_eq!(layout.hit_test_local(cell_center_local(5, 5)), None);
    }

    #[test]
    fn handles_deep_nested_tree_iteratively_without_collisions() {
        let mut tree = GameTree::new(GameInfo::default());
        let mut mainline = vec![tree.root()];
        let mut cursor = tree.root();
        let mut forks = 0_usize;

        for step in 0..350_u32 {
            let color = if step % 2 == 0 {
                Color::Black
            } else {
                Color::White
            };
            let next = tree
                .append_child(cursor, Some((color, Move::Pass)))
                .unwrap();
            if step % 10 == 0 {
                tree.append_child(cursor, Some((color, pt(3, 3)))).unwrap();
                forks += 1;
            }
            mainline.push(next);
            cursor = next;
        }

        let layout = TreeLayout::build(&tree);
        assert_eq!(layout.nodes.len(), 351 + forks);
        assert_eq!(layout.branch_point_count, forks);
        assert_eq!(layout.grid.len(), layout.nodes.len());
        for (col, id) in mainline.into_iter().enumerate() {
            assert_eq!(coords(&layout, id), (col, 0));
        }
    }

    #[test]
    fn skips_deleted_subtree_nodes() {
        let mut tree = GameTree::new(GameInfo::default());
        let m1 = tree.play_or_select(Color::Black, pt(3, 3));
        let branch = tree.play_or_select(Color::White, pt(15, 15));
        tree.delete_subtree(branch);

        let layout = TreeLayout::build(&tree);
        assert_eq!(layout.nodes.len(), 2);
        assert!(layout.placed_of(m1).is_some());
        assert!(layout.placed_of(branch).is_none());
    }

    #[test]
    fn tooltip_formats_black_perspective_and_truncates_utf8_comment() {
        let mut tree = GameTree::new(GameInfo::default());
        let m1 = tree.play_or_select(Color::Black, pt(15, 3));
        let _alt = tree.append_child(tree.root(), Some((Color::Black, pt(3, 3))));
        tree.get_mut(m1).unwrap().comment =
            format!("\n  {}\nSecond line", "Go commentary".repeat(20));

        let layout = TreeLayout::build(&tree);
        let placed = layout.placed_of(m1).unwrap();
        let node = tree.get(m1).unwrap();
        let update = AnalysisUpdate {
            request_id: RequestId(1),
            node_id: m1,
            node_revision: node.revision,
            is_during_search: false,
            root: RootAnalysis {
                current_player: Color::White,
                visits: 120,
                black_winrate: 0.563,
                black_score_lead: 1.4,
            },
            moves: Vec::new(),
        };

        let tip = format_node_tooltip(placed, node, 19, 19, Some(&update), None, Color::Black);
        assert!(tip.contains("Move 1 · Black Q16 (Main line 1/2)"));
        assert!(tip.contains("Black win rate 56.3% · Black score +1.4 · visits 120"));
        assert!(tip.contains("Comment:"));
        assert!(tip.ends_with('…'));
        assert!(!tip.contains("Second line"));

        let white_tip =
            format_node_tooltip(placed, node, 19, 19, Some(&update), None, Color::White);
        assert!(white_tip.contains("White win rate 43.7% · White score -1.4 · visits 120"));
    }
}
