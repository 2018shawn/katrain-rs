use crate::board_view::BoardGeometry;
use crate::engine;
use crate::fonts;
use crate::graph_view;
use egui::{Align2, Color32, FontFamily, FontId, Painter, Pos2, Stroke, Vec2};
use go_core::{Color, Move, Point, Position};
use katago_client::{AnalysisUpdate, MoveCandidate};
use std::collections::HashMap;

/// 棋盘上最多同时展示的候选选点数量。
pub const MAX_CANDIDATE_MARKERS: usize = 10;
/// 悬停变化图预览最多推演的手数。
pub const MAX_PV_PREVIEW_STEPS: usize = 15;
/// 状态栏变化图摘要最多列出的着法数。
const MAX_STATUS_PV_MOVES: usize = 8;
/// 相对最高 visits 候选的最低保留比例，避免长尾噪声点铺满棋盘。
const MIN_RELATIVE_VISITS: f64 = 0.02;
/// 访问量非零时保底展示的前 N 个候选（兼顾流式搜索早期低 visits 阶段）。
const ALWAYS_SHOW_TOP_N: usize = 3;
/// 显示第一行目差标注的最小格距（逻辑像素）。f
const MIN_CELL_FOR_PRIMARY_TEXT: f32 = 16.0_f32;
/// 显示第二行 visits 标注的最小格距（逻辑像素）。
const MIN_CELL_FOR_SECONDARY_TEXT: f32 = 25.0_f32;
/// 显示变化图手数编号的最小格距（逻辑像素）。
const MIN_CELL_FOR_PV_NUMBER: f32 = 13.0_f32;
/// 显示变化图预览棋子微高光的最小半径（逻辑像素）。
const MIN_RADIUS_FOR_HIGHLIGHT: f32 = 4.5_f32;

const COLOR_BEST_FILL: [u8; 3] = [36, 178, 158];
const COLOR_BEST_RING: [u8; 3] = [56, 189, 248];
const COLOR_EXCELLENT: [u8; 3] = [58, 192, 114];
const COLOR_GOOD: [u8; 3] = [124, 186, 48];
const COLOR_SLIGHT: [u8; 3] = [216, 166, 36];
const COLOR_INACCURACY: [u8; 3] = [228, 122, 48];
const COLOR_MISTAKE: [u8; 3] = [222, 86, 44];
const COLOR_BLUNDER: [u8; 3] = [214, 62, 66];

/// 棋盘上单个 AI 候选选点圆圈的预处理渲染数据。
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateMarker {
    pub point: Point,
    /// 对应 `AnalysisUpdate::moves` 中的原始下标。
    pub candidate_index: usize,
    pub is_best: bool,
    pub visits: u32,
    /// 相对当前最高 visits 候选的比例，范围 `0.0..=1.0`。
    pub relative_visits: f32,
    /// 当前行棋方视角下相对最优候选的目数损失（始终 `>= 0.0`）。
    pub score_loss: f64,
    /// 走此步后的黑方胜率（`0.0..=1.0`）。
    pub black_winrate: f64,
    /// 走此步后的黑方领先目数（正数代表黑优）。
    pub black_score_lead: f64,
}

/// 变化图预览中仍停留在棋盘上的单颗新增/回落棋子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PvStone {
    pub point: Point,
    pub color: Color,
    /// 变化图内手数编号（从 1 开始；同一交点被提后回落时保留当前子的最后手号）。
    pub step: u16,
}

/// 鼠标悬停候选选点后，委托 `go-core::Position` 推演得到的变化图预览状态。
#[derive(Debug, Clone, PartialEq)]
pub struct PvPreview {
    pub anchor: Point,
    pub position: Position,
    pub stones: Vec<PvStone>,
    stones_by_point: HashMap<Point, usize>,
    /// 实际成功推演的手数（计入 `Move::Pass`）。
    pub shown_steps: usize,
    /// 候选变化图序列总长度。
    pub total_pv_steps: usize,
    /// 底栏展示用的单行摘要（按当前展示视角标注胜率与目差）。
    pub status_summary: String,
}

impl PvPreview {
    /// 判断指定交点当前是否应作为变化图预览棋子绘制。
    pub fn contains_stone(&self, point: Point) -> bool {
        self.stones_by_point.contains_key(&point)
    }
}

/// 从黑方视角分析结果中提取当前棋盘可绘制的候选选点标记（按 `order` 升序、`visits` 降序）。
pub fn collect_candidate_markers(
    position: &Position,
    update: &AnalysisUpdate,
) -> Vec<CandidateMarker> {
    let to_play = position.next_player();
    // 防止尚未补齐 `initial_player` 的空手顺固定让子局把错误行棋方的选点绘到盘面上。
    if update.root.current_player != to_play {
        return Vec::new();
    }

    let mut ranked_all: Vec<(usize, &MoveCandidate)> = update
        .moves
        .iter()
        .enumerate()
        .filter(|(_, cand)| {
            cand.visits > 0 && cand.black_score_lead.is_finite() && cand.black_winrate.is_finite()
        })
        .collect();
    if ranked_all.is_empty() {
        return Vec::new();
    }

    ranked_all.sort_by(|(idx_a, a), (idx_b, b)| {
        a.order
            .cmp(&b.order)
            .then_with(|| b.visits.cmp(&a.visits))
            .then_with(|| idx_a.cmp(idx_b))
    });

    // 基准分从全部有效候选（含 `Move::Pass`）中选取，避免终局最优为停一手时误把自填子标成 0.0 一选。
    let (best_index, best_cand) = ranked_all[0];
    let best_side_score = side_score(best_cand.black_score_lead, to_play);
    let max_visits = ranked_all
        .iter()
        .map(|(_, cand)| cand.visits)
        .max()
        .unwrap_or(1)
        .max(1);
    let min_visits = (f64::from(max_visits) * MIN_RELATIVE_VISITS)
        .ceil()
        .max(1.0) as u32;

    let board = position.board();
    let mut markers = Vec::with_capacity(MAX_CANDIDATE_MARKERS);
    for (idx, cand) in ranked_all {
        let Move::Play(point) = cand.mv else {
            continue;
        };
        if board.get(point).ok().flatten().is_some() {
            continue;
        }
        if markers
            .iter()
            .any(|existing: &CandidateMarker| existing.point == point)
        {
            continue;
        }

        let is_best = idx == best_index;
        if !is_best && markers.len() >= ALWAYS_SHOW_TOP_N && cand.visits < min_visits {
            continue;
        }

        let raw_loss = best_side_score - side_score(cand.black_score_lead, to_play);
        let score_loss = if raw_loss.is_finite() && raw_loss > 0.0 {
            raw_loss
        } else {
            0.0
        };
        let relative_visits =
            (f64::from(cand.visits) / f64::from(max_visits)).clamp(0.0, 1.0) as f32;

        markers.push(CandidateMarker {
            point,
            candidate_index: idx,
            is_best,
            visits: cand.visits,
            relative_visits,
            score_loss,
            black_winrate: cand.black_winrate,
            black_score_lead: cand.black_score_lead,
        });
        if markers.len() >= MAX_CANDIDATE_MARKERS {
            break;
        }
    }

    markers
}

/// 按棋盘交叉点查找对应的候选选点标记。
pub fn find_marker(markers: &[CandidateMarker], point: Point) -> Option<&CandidateMarker> {
    markers.iter().find(|marker| marker.point == point)
}

/// 克隆当前 `Position` 并重放候选选点的主变化图（PV），遇非法着法或上限时安全截断。
pub fn build_pv_preview(
    base: &Position,
    update: &AnalysisUpdate,
    marker: &CandidateMarker,
    perspective: Color,
) -> Option<PvPreview> {
    let candidate = update.moves.get(marker.candidate_index)?;
    let sequence = normalized_pv(candidate);
    let total_pv_steps = sequence.len();

    let mut sim = base.clone();
    let mut step_records: HashMap<Point, (Color, u16)> = HashMap::new();
    let mut played_moves = Vec::with_capacity(total_pv_steps.min(MAX_PV_PREVIEW_STEPS));

    for mv in sequence.into_iter().take(MAX_PV_PREVIEW_STEPS) {
        let color = sim.next_player();
        if sim.play(mv).is_err() {
            break;
        }
        played_moves.push(mv);
        if let Move::Play(point) = mv
            && let Ok(step) = u16::try_from(played_moves.len())
        {
            step_records.insert(point, (color, step));
        }
    }
    if played_moves.is_empty() {
        return None;
    }

    let mut stones: Vec<PvStone> = step_records
        .into_iter()
        .filter_map(|(point, (color, step))| {
            (sim.board().get(point).ok().flatten() == Some(color)).then_some(PvStone {
                point,
                color,
                step,
            })
        })
        .collect();
    stones.sort_by_key(|stone| stone.step);
    let stones_by_point = stones
        .iter()
        .enumerate()
        .map(|(idx, stone)| (stone.point, idx))
        .collect();

    let board = base.board();
    let status_summary = format_pv_status(
        marker,
        &played_moves,
        total_pv_steps,
        board.width(),
        board.height(),
        perspective,
    );

    Some(PvPreview {
        anchor: marker.point,
        position: sim,
        stones,
        stones_by_point,
        shown_steps: played_moves.len(),
        total_pv_steps,
        status_summary,
    })
}

/// 在棋盘之上绘制候选选点圆圈、目差损失与 visits 标注。
/// 在棋盘之上绘制候选选点圆圈、目差损失与 visits 标注。
pub fn paint_candidate_markers(
    painter: &Painter,
    geom: &BoardGeometry,
    pos_of: &dyn Fn(Point) -> Option<Pos2>,
    markers: &[CandidateMarker],
) {
    if geom.stone_radius <= 0.0_f32 || markers.is_empty() {
        return;
    }

    let border_width = (geom.stone_radius * 0.045_f32).clamp(0.7_f32, 1.1_f32);
    let best_ring_width = (geom.stone_radius * 0.14_f32).clamp(1.6_f32, 3.0_f32);
    let best_ring_color = with_alpha(COLOR_BEST_RING, 248);
    let best_glow_color = with_alpha(COLOR_BEST_RING, 68);

    // 反序绘制，确保排名更靠前及首选圆圈位于最顶层。
    for marker in markers.iter().rev() {
        let Some(center) = pos_of(marker.point) else {
            continue;
        };
        let weight = marker.relative_visits.clamp(0.0_f32, 1.0_f32).sqrt();
        let scale = 0.74_f32 + 0.18_f32 * weight;
        let radius = geom.stone_radius
            * if marker.is_best {
                scale.max(0.94_f32)
            } else {
                scale
            };
        let alpha = if marker.is_best {
            246
        } else {
            (228.0_f32 + 16.0_f32 * weight).round() as u8
        };

        let rgb = marker_rgb(marker);
        let shadow_offset = (radius * 0.08_f32).clamp(0.8_f32, 1.8_f32);
        painter.circle_filled(
            center + Vec2::splat(shadow_offset),
            radius,
            Color32::from_rgba_unmultiplied(18, 12, 6, 54),
        );
        if marker.is_best {
            painter.circle_stroke(
                center,
                radius + best_ring_width * 0.62_f32,
                Stroke::new(best_ring_width * 1.2_f32, best_glow_color),
            );
            painter.circle_filled(center, radius, with_alpha(rgb, alpha));
            painter.circle_stroke(
                center,
                radius + best_ring_width * 0.18_f32,
                Stroke::new(best_ring_width, best_ring_color),
            );
        } else {
            painter.circle(
                center,
                radius,
                with_alpha(rgb, alpha),
                Stroke::new(border_width, with_alpha(darken_rgb(rgb, 0.80_f32), 165)),
            );
        }

        if geom.cell_size < MIN_CELL_FOR_PRIMARY_TEXT {
            continue;
        }
        let loss_label = format_score_loss(marker.score_loss);
        let len_factor = match loss_label.len() {
            0..=3 => 1.0_f32,
            4 => 0.88_f32,
            _ => 0.76_f32,
        };
        let (primary_shadow, secondary_shadow) = text_shadow_alphas(rgb);
        let show_secondary = geom.cell_size >= MIN_CELL_FOR_SECONDARY_TEXT && radius >= 10.5_f32;
        if show_secondary {
            let primary_size = (radius * 0.66_f32 * len_factor).clamp(8.5_f32, 15.5_f32);
            let secondary_size = (radius * 0.45_f32).clamp(7.0_f32, 11.0_f32);
            paint_shadowed_text(
                painter,
                Pos2::new(center.x, center.y - radius * 0.23_f32),
                &loss_label,
                primary_size,
                252,
                primary_shadow,
                true,
            );
            paint_shadowed_text(
                painter,
                Pos2::new(center.x, center.y + radius * 0.33_f32),
                &format_visits(marker.visits),
                secondary_size,
                232,
                secondary_shadow,
                false,
            );
        } else {
            let primary_size = (radius * 0.72_f32 * len_factor).clamp(8.0_f32, 15.5_f32);
            paint_shadowed_text(
                painter,
                center,
                &loss_label,
                primary_size,
                252,
                primary_shadow,
                true,
            );
        }
    }
}

/// 两遍式绘制悬停变化图预览棋子与居中手数编号。
pub fn paint_pv_preview(
    painter: &Painter,
    geom: &BoardGeometry,
    pos_of: &dyn Fn(Point) -> Option<Pos2>,
    preview: &PvPreview,
) {
    let radius = geom.stone_radius;
    if radius <= 0.0_f32 || preview.stones.is_empty() {
        return;
    }

    let shadow_offset = (radius * 0.10_f32).clamp(1.0_f32, 2.4_f32);
    let shadow_color = Color32::from_rgba_unmultiplied(15, 10, 5, 68);
    for stone in &preview.stones {
        if let Some(center) = pos_of(stone.point) {
            painter.circle_filled(center + Vec2::splat(shadow_offset), radius, shadow_color);
        }
    }

    let rim_width = (radius * 0.06_f32).clamp(0.8_f32, 1.4_f32);
    let anchor_width = (radius * 0.13_f32).clamp(1.5_f32, 2.8_f32);
    let anchor_ring = with_alpha(COLOR_BEST_RING, 240);

    for stone in &preview.stones {
        let Some(center) = pos_of(stone.point) else {
            continue;
        };
        let (fill, rim, highlight, text_color) = match stone.color {
            Color::Black => (
                Color32::from_rgba_unmultiplied(28, 30, 35, 232),
                Color32::from_rgba_unmultiplied(10, 11, 14, 242),
                Color32::from_rgba_unmultiplied(255, 255, 255, 28),
                Color32::from_rgba_unmultiplied(245, 245, 242, 248),
            ),
            Color::White => (
                Color32::from_rgba_unmultiplied(242, 240, 234, 238),
                Color32::from_rgba_unmultiplied(112, 106, 96, 235),
                Color32::from_rgba_unmultiplied(255, 255, 255, 72),
                Color32::from_rgba_unmultiplied(22, 24, 28, 248),
            ),
        };
        painter.circle(center, radius, fill, Stroke::new(rim_width, rim));
        if radius >= MIN_RADIUS_FOR_HIGHLIGHT {
            painter.circle_filled(
                center + Vec2::new(-radius * 0.28_f32, -radius * 0.28_f32),
                radius * 0.30_f32,
                highlight,
            );
        }
        if stone.point == preview.anchor {
            painter.circle_stroke(
                center,
                radius - anchor_width * 0.35_f32,
                Stroke::new(anchor_width, anchor_ring),
            );
        }
        if geom.cell_size >= MIN_CELL_FOR_PV_NUMBER {
            let ratio = if stone.step >= 10 { 0.88_f32 } else { 1.04_f32 };
            let font_size = (radius * ratio).clamp(7.5_f32, 18.0_f32);
            painter.text(
                center,
                Align2::CENTER_CENTER,
                stone.step.to_string(),
                FontId::proportional(font_size),
                text_color,
            );
        }
    }
}

/// 将目差损失格式化为紧凑文本（折叠极小值为 `"0.0"`，杜绝 `"-0.0"`）。
pub fn format_score_loss(loss: f64) -> String {
    if !loss.is_finite() || loss <= 0.0 {
        return "0.0".to_string();
    }
    let rounded = (loss * 10.0).round() / 10.0;
    if rounded <= 0.0 {
        "0.0".to_string()
    } else if rounded >= 100.0 {
        format!("-{rounded:.0}")
    } else {
        format!("-{rounded:.1}")
    }
}

/// 将访问量压缩为适合圆圈内部显示的短标签。
pub fn format_visits(visits: u32) -> String {
    if visits >= 1_000_000 {
        let scaled = (f64::from(visits) / 100_000.0).floor() / 10.0;
        format!("{scaled:.1}M")
    } else if visits >= 10_000 {
        format!("{}k", visits / 1_000)
    } else if visits >= 1_000 {
        let scaled = (f64::from(visits) / 100.0).floor() / 10.0;
        format!("{scaled:.1}k")
    } else {
        visits.to_string()
    }
}

fn normalized_pv(candidate: &MoveCandidate) -> Vec<Move> {
    if candidate.pv.is_empty() {
        vec![candidate.mv]
    } else if candidate.pv.first().copied() == Some(candidate.mv) {
        candidate.pv.clone()
    } else {
        let mut seq = Vec::with_capacity(candidate.pv.len() + 1);
        seq.push(candidate.mv);
        seq.extend_from_slice(&candidate.pv);
        seq
    }
}

fn format_pv_status(
    marker: &CandidateMarker,
    played_moves: &[Move],
    total_pv_steps: usize,
    board_x: u8,
    board_y: u8,
    perspective: Color,
) -> String {
    let anchor = engine::format_move(Move::Play(marker.point), board_x, board_y);
    let shown = played_moves.len();
    let steps_tag = if shown < total_pv_steps {
        format!("展示 {shown}/{total_pv_steps} 手")
    } else {
        format!("共 {shown} 手")
    };
    let eval =
        graph_view::format_eval_brief(marker.black_winrate, marker.black_score_lead, perspective);
    let loss_tag = if marker.is_best {
        "一选".to_string()
    } else {
        let formatted = format_score_loss(marker.score_loss);
        format!("失 {} 目", formatted.trim_start_matches('-'))
    };
    let mut seq_parts: Vec<String> = played_moves
        .iter()
        .take(MAX_STATUS_PV_MOVES)
        .map(|&mv| engine::format_move(mv, board_x, board_y))
        .collect();
    if total_pv_steps > MAX_STATUS_PV_MOVES {
        seq_parts.push("…".to_string());
    }
    let seq = seq_parts.join(" ");
    format!(
        "变化图 {anchor}（{steps_tag}） · {eval}（{loss_tag}） · visits {} · {seq}",
        marker.visits
    )
}

fn side_score(black_score_lead: f64, player: Color) -> f64 {
    match player {
        Color::Black => black_score_lead,
        Color::White => -black_score_lead,
    }
}

fn marker_rgb(marker: &CandidateMarker) -> [u8; 3] {
    if marker.is_best {
        return COLOR_BEST_FILL;
    }
    let loss = marker.score_loss;
    if loss < 0.8 {
        COLOR_EXCELLENT
    } else if loss < 1.5 {
        COLOR_GOOD
    } else if loss < 2.2 {
        COLOR_SLIGHT
    } else if loss < 3.2 {
        COLOR_INACCURACY
    } else if loss < 4.8 {
        COLOR_MISTAKE
    } else {
        COLOR_BLUNDER
    }
}

fn with_alpha(rgb: [u8; 3], alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], alpha)
}

fn darken_rgb(rgb: [u8; 3], factor: f32) -> [u8; 3] {
    [
        (f32::from(rgb[0]) * factor)
            .clamp(0.0_f32, 255.0_f32)
            .round() as u8,
        (f32::from(rgb[1]) * factor)
            .clamp(0.0_f32, 255.0_f32)
            .round() as u8,
        (f32::from(rgb[2]) * factor)
            .clamp(0.0_f32, 255.0_f32)
            .round() as u8,
    ]
}

fn text_shadow_alphas(rgb: [u8; 3]) -> (u8, u8) {
    let luma = 0.299_f32 * f32::from(rgb[0])
        + 0.587_f32 * f32::from(rgb[1])
        + 0.114_f32 * f32::from(rgb[2]);
    if luma >= 140.0_f32 {
        (118, 92)
    } else {
        (82, 62)
    }
}

fn paint_shadowed_text(
    painter: &Painter,
    pos: Pos2,
    text: &str,
    font_size: f32,
    text_alpha: u8,
    shadow_alpha: u8,
    bold: bool,
) {
    let use_native_bold = bold && fonts::has_bold_font();
    let family = if use_native_bold {
        fonts::bold_font_family()
    } else {
        FontFamily::Proportional
    };
    let font = FontId::new(font_size, family);
    let offset_y = (font_size * 0.06_f32).clamp(0.5_f32, 1.0_f32);
    let shadow_color = Color32::from_rgba_unmultiplied(16, 20, 24, shadow_alpha);
    let text_color = Color32::from_rgba_unmultiplied(255, 255, 255, text_alpha);

    painter.text(
        Pos2::new(pos.x, pos.y + offset_y),
        Align2::CENTER_CENTER,
        text,
        font.clone(),
        shadow_color,
    );
    if bold && !use_native_bold {
        let half_dx = (font_size * 0.02_f32).clamp(0.2_f32, 0.35_f32);
        painter.text(
            Pos2::new(pos.x - half_dx, pos.y),
            Align2::CENTER_CENTER,
            text,
            font.clone(),
            text_color,
        );
        painter.text(
            Pos2::new(pos.x + half_dx, pos.y),
            Align2::CENTER_CENTER,
            text,
            font,
            text_color,
        );
    } else {
        painter.text(pos, Align2::CENTER_CENTER, text, font, text_color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use go_core::NodeId;
    use katago_client::{RequestId, RootAnalysis};

    const EPS: f64 = 1e-6;

    fn pt(x: u8, y: u8) -> Point {
        Point { x, y }
    }

    fn cand(
        mv: Move,
        order: u32,
        visits: u32,
        black_winrate: f64,
        black_score_lead: f64,
        pv: Vec<Move>,
    ) -> MoveCandidate {
        MoveCandidate {
            mv,
            order,
            visits,
            black_winrate,
            black_score_lead,
            prior: 0.1,
            pv,
        }
    }

    fn sample_update(current_player: Color, moves: Vec<MoveCandidate>) -> AnalysisUpdate {
        AnalysisUpdate {
            request_id: RequestId(1),
            node_id: NodeId(0),
            node_revision: 0,
            is_during_search: false,
            root: RootAnalysis {
                current_player,
                visits: 500,
                black_winrate: 0.5,
                black_score_lead: 0.0,
            },
            moves,
        }
    }

    #[test]
    fn computes_score_loss_from_side_to_move_without_sign_flip() {
        let black_pos = Position::new(9, 9).unwrap();
        let black_update = sample_update(
            Color::Black,
            vec![
                cand(Move::Play(pt(4, 4)), 0, 300, 0.58, 2.5, vec![]),
                cand(Move::Play(pt(2, 2)), 1, 150, 0.51, 0.8, vec![]),
                cand(Move::Play(pt(6, 6)), 2, 50, 0.59, 2.7, vec![]),
            ],
        );
        let black_markers = collect_candidate_markers(&black_pos, &black_update);
        assert_eq!(black_markers.len(), 3);
        assert!(black_markers[0].is_best);
        assert!((black_markers[0].score_loss - 0.0).abs() < EPS);
        assert!((black_markers[1].score_loss - 1.7).abs() < EPS);
        // 偶发高于 order == 0 的候选目差损失钳制到 0.0。
        assert!((black_markers[2].score_loss - 0.0).abs() < EPS);

        let mut white_pos = Position::new(9, 9).unwrap();
        white_pos.set_next_player(Color::White);
        let white_update = sample_update(
            Color::White,
            vec![
                cand(Move::Play(pt(4, 4)), 0, 320, 0.40, -2.5, vec![]),
                cand(Move::Play(pt(2, 2)), 1, 120, 0.48, -0.8, vec![]),
                cand(Move::Play(pt(6, 6)), 2, 60, 0.62, 1.0, vec![]),
            ],
        );
        let white_markers = collect_candidate_markers(&white_pos, &white_update);
        assert_eq!(white_markers.len(), 3);
        assert!((white_markers[0].score_loss - 0.0).abs() < EPS);
        assert!((white_markers[1].score_loss - 1.7).abs() < EPS);
        assert!((white_markers[2].score_loss - 3.5).abs() < EPS);
    }

    #[test]
    fn respects_pass_as_best_and_filters_occupied_zero_and_tail_candidates() {
        let mut pos = Position::new(9, 9).unwrap();
        pos.apply_setup(&[pt(0, 0)], &[]).unwrap();

        let mut moves = vec![
            cand(Move::Pass, 0, 1000, 0.70, 5.0, vec![Move::Pass]),
            cand(Move::Play(pt(0, 0)), 1, 400, 0.69, 4.9, vec![]),
            cand(Move::Play(pt(1, 0)), 2, 0, 0.68, 4.8, vec![]),
        ];
        for i in 0..12_u8 {
            let visits = if i < 4 { 100 - u32::from(i) * 10 } else { 5 };
            moves.push(cand(
                Move::Play(pt(i % 9, 1 + i / 9)),
                u32::from(i) + 3,
                visits,
                0.65,
                4.0 - f64::from(i) * 0.5,
                vec![],
            ));
        }

        let update = sample_update(Color::Black, moves);
        let markers = collect_candidate_markers(&pos, &update);
        // 仅保留 4 个 visits >= 20 的合法空点，且因 Pass 是一选，均不标 is_best。
        assert_eq!(markers.len(), 4);
        assert!(markers.iter().all(|m| !m.is_best));
        assert!((markers[0].score_loss - 1.0).abs() < EPS);
        assert!(find_marker(&markers, pt(0, 0)).is_none());
    }

    #[test]
    fn skips_markers_when_analysis_player_differs_from_position() {
        let mut pos = Position::new(9, 9).unwrap();
        pos.set_next_player(Color::White);
        let update = sample_update(
            Color::Black,
            vec![cand(Move::Play(pt(4, 4)), 0, 200, 0.5, 0.0, vec![])],
        );
        assert!(collect_candidate_markers(&pos, &update).is_empty());
    }

    #[test]
    fn builds_pv_preview_with_capture_pass_anchor_prepend_and_step_limit() {
        let mut pos = Position::new(9, 9).unwrap();
        pos.apply_setup(&[pt(1, 0)], &[pt(0, 0)]).unwrap();

        // 省略首手以验证自动补齐：1 黑(0,1)提子，2 白停一手，3 黑(0,0)粘回。
        let update = sample_update(
            Color::Black,
            vec![
                cand(
                    Move::Play(pt(0, 1)),
                    0,
                    250,
                    0.55,
                    1.2,
                    vec![Move::Pass, Move::Play(pt(0, 0))],
                ),
                cand(
                    Move::Play(pt(0, 1)),
                    1,
                    100,
                    0.55,
                    1.2,
                    vec![Move::Play(pt(0, 1))],
                ),
            ],
        );
        let markers = collect_candidate_markers(&pos, &update);
        assert_eq!(markers.len(), 1);
        let preview = build_pv_preview(&pos, &update, &markers[0], Color::Black).unwrap();
        assert_eq!(preview.shown_steps, 3);
        assert_eq!(preview.total_pv_steps, 3);
        assert_eq!(
            preview.stones,
            vec![
                PvStone {
                    point: pt(0, 1),
                    color: Color::Black,
                    step: 1,
                },
                PvStone {
                    point: pt(0, 0),
                    color: Color::Black,
                    step: 3,
                },
            ]
        );
        assert!(preview.status_summary.contains("一选"));
        assert!(preview.status_summary.contains("黑目差 +1.2"));

        let white_preview = build_pv_preview(&pos, &update, &markers[0], Color::White).unwrap();
        assert!(
            white_preview
                .status_summary
                .contains("白胜率 45.0% · 白目差 -1.2（一选）")
        );

        // 仅提子不粘回时，原盘被提白子应从预览棋盘中清除。
        let capture_only = sample_update(
            Color::Black,
            vec![cand(
                Move::Play(pt(0, 1)),
                0,
                250,
                0.55,
                1.2,
                vec![Move::Play(pt(0, 1))],
            )],
        );
        let cap_markers = collect_candidate_markers(&pos, &capture_only);
        let cap_preview =
            build_pv_preview(&pos, &capture_only, &cap_markers[0], Color::Black).unwrap();
        assert_eq!(cap_preview.position.board().get(pt(0, 0)).unwrap(), None);
        assert!(!cap_preview.contains_stone(pt(0, 0)));

        // 超出最大手数上限时安全截断并提示“展示 15/N 手”。
        let empty = Position::new(9, 9).unwrap();
        let long_pv: Vec<Move> = (0..18_u8).map(|i| Move::Play(pt(i % 9, i / 9))).collect();
        let long_update = sample_update(
            Color::Black,
            vec![cand(Move::Play(pt(0, 0)), 0, 120, 0.5, 0.0, long_pv)],
        );
        let long_markers = collect_candidate_markers(&empty, &long_update);
        let long_preview =
            build_pv_preview(&empty, &long_update, &long_markers[0], Color::Black).unwrap();
        assert_eq!(long_preview.shown_steps, MAX_PV_PREVIEW_STEPS);
        assert_eq!(long_preview.total_pv_steps, 18);
        assert!(long_preview.status_summary.contains("展示 15/18 手"));
    }

    #[test]
    fn formats_score_loss_and_visits_compactly() {
        assert_eq!(format_score_loss(-0.2), "0.0");
        assert_eq!(format_score_loss(0.0), "0.0");
        assert_eq!(format_score_loss(0.049), "0.0");
        assert_eq!(format_score_loss(0.05), "-0.1");
        assert_eq!(format_score_loss(1.24), "-1.2");
        assert_eq!(format_score_loss(99.94), "-99.9");
        assert_eq!(format_score_loss(99.95), "-100");
        assert_eq!(format_score_loss(f64::NAN), "0.0");

        assert_eq!(format_visits(999), "999");
        assert_eq!(format_visits(1_000), "1.0k");
        assert_eq!(format_visits(1_250), "1.2k");
        assert_eq!(format_visits(9_999), "9.9k");
        assert_eq!(format_visits(10_000), "10k");
        assert_eq!(format_visits(1_250_000), "1.2M");
    }

    #[test]
    fn maps_score_loss_tiers_to_expected_palette() {
        let make = |is_best: bool, score_loss: f64| CandidateMarker {
            point: pt(0, 0),
            candidate_index: 0,
            is_best,
            visits: 100,
            relative_visits: 1.0_f32,
            score_loss,
            black_winrate: 0.5,
            black_score_lead: 0.0,
        };
        assert_eq!(marker_rgb(&make(true, 0.0)), COLOR_BEST_FILL);
        assert_eq!(marker_rgb(&make(false, 0.4)), COLOR_EXCELLENT);
        assert_eq!(marker_rgb(&make(false, 1.1)), COLOR_GOOD);
        assert_eq!(marker_rgb(&make(false, 1.8)), COLOR_SLIGHT);
        assert_eq!(marker_rgb(&make(false, 2.5)), COLOR_INACCURACY);
        assert_eq!(marker_rgb(&make(false, 3.8)), COLOR_MISTAKE);
        assert_eq!(marker_rgb(&make(false, 5.2)), COLOR_BLUNDER);
    }
}
