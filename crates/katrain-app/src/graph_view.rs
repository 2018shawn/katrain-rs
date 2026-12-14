use crate::i18n::Language;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Painter, PointerButton,
    Pos2, Rect, RichText, Stroke, Ui, Vec2, Vec2b,
};
use egui_plot::{
    Line, LineStyle, MarkerShape, Plot, PlotBounds, PlotPoint, PlotPoints, PlotTransform, PlotUi,
    Points,
};
use go_core::{Color, GameNode, GameTree, Move, NodeId};
use katago_client::AnalysisUpdate;
use std::collections::HashSet;

const LOSS_INACCURACY: f64 = 2.2;
const LOSS_MISTAKE: f64 = 3.2;
const LOSS_BLUNDER: f64 = 4.8;

const MIN_VISIBLE_MOVES: usize = 10;
const DEFAULT_SCORE_SPAN: f64 = 20.0;
const SCORE_SPANS: [f64; 8] = [10.0, 20.0, 30.0, 50.0, 80.0, 120.0, 200.0, 400.0];
const X_TICK_STEPS: [usize; 8] = [1, 2, 5, 10, 20, 25, 50, 100];
const Y_PAD: f64 = 6.0;
const X_PAD_RATIO: f64 = 0.032;
const MIN_X_PAD: f64 = 0.45;
const MIN_X_TICK_SPACING_PX: f32 = 38.0_f32;
const COMPACT_HEIGHT_THRESHOLD: f32 = 100.0_f32;
const AXIS_FONT_SIZE: f32 = 10.0_f32;
const TICK_STUB_LEN: f32 = 3.0_f32;
const TICK_LABEL_GAP: f32 = 6.0_f32;
const Y_AXIS_MARGIN: i8 = 34;
const EDGE_MARGIN_X: i8 = 8;
const PLOT_MARGIN_TOP: i8 = 5;
const PLOT_MARGIN_BOTTOM: i8 = 16;

const CANVAS_BG: Color32 = Color32::from_rgb(24, 27, 32);
const CANVAS_BORDER: Color32 = Color32::from_rgb(56, 62, 72);
const HEADER_MUTED: Color32 = Color32::from_rgb(156, 163, 175);

const WINRATE_COLOR: Color32 = Color32::from_rgb(56, 189, 248);
const WINRATE_AXIS_COLOR: Color32 = Color32::from_rgb(138, 196, 224);
const SCORE_COLOR: Color32 = Color32::from_rgb(74, 222, 128);
const SCORE_AXIS_COLOR: Color32 = Color32::from_rgb(136, 209, 162);
const X_AXIS_COLOR: Color32 = Color32::from_rgb(148, 156, 170);
const BASELINE_COLOR: Color32 = Color32::from_rgb(112, 122, 138);

/// Severity colors, matching the final three candidate-marker tiers in `#21`.
const COLOR_INACCURACY: Color32 = Color32::from_rgb(228, 122, 48);
const COLOR_MISTAKE: Color32 = Color32::from_rgb(222, 86, 44);
const COLOR_BLUNDER: Color32 = Color32::from_rgb(214, 62, 66);

/// Score and win-rate loss for a move (converted for the player who made the move; always non-negative).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveLoss {
    /// Score loss relative to the parent position (always `>= 0.0`).
    pub score_loss: f64,
    /// Win-rate loss relative to the parent position (`0.0..=1.0`).
    pub winrate_loss: f64,
    pub severity: MoveSeverity,
}

/// Move severity levels (thresholds match the `2.2 / 3.2 / 4.8` point tiers in `#21`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MoveSeverity {
    Normal,
    Inaccuracy,
    Mistake,
    Blunder,
}

impl MoveSeverity {
    pub fn from_score_loss(score_loss: f64) -> Self {
        if !score_loss.is_finite() || score_loss < LOSS_INACCURACY {
            Self::Normal
        } else if score_loss < LOSS_MISTAKE {
            Self::Inaccuracy
        } else if score_loss < LOSS_BLUNDER {
            Self::Mistake
        } else {
            Self::Blunder
        }
    }

    pub const fn is_flagged(self) -> bool {
        !matches!(self, Self::Normal)
    }

    pub(crate) const fn label(self, lang: Language) -> Option<&'static str> {
        let s = lang.strings();
        match self {
            Self::Normal => None,
            Self::Inaccuracy => Some(s.severity_inaccuracy),
            Self::Mistake => Some(s.severity_mistake),
            Self::Blunder => Some(s.severity_blunder),
        }
    }

    pub const fn color(self) -> Color32 {
        match self {
            Self::Normal => SCORE_COLOR,
            Self::Inaccuracy => COLOR_INACCURACY,
            Self::Mistake => COLOR_MISTAKE,
            Self::Blunder => COLOR_BLUNDER,
        }
    }
}

/// Compare parent and current root evaluations from Black's perspective and calculate score and win-rate loss for the player who moved.
pub fn evaluate_move_loss(
    node: &GameNode,
    parent_analysis: Option<&AnalysisUpdate>,
    node_analysis: Option<&AnalysisUpdate>,
) -> Option<MoveLoss> {
    let (color, _) = node.play?;
    let parent = &parent_analysis?.root;
    let current = &node_analysis?.root;
    if !parent.black_score_lead.is_finite()
        || !current.black_score_lead.is_finite()
        || !parent.black_winrate.is_finite()
        || !current.black_winrate.is_finite()
    {
        return None;
    }
    // Avoid false blunder reports when an empty move sequence has a mismatched parent player because `initial_player` is not yet populated.
    if parent.current_player != color {
        return None;
    }

    let score_delta =
        side_score(parent.black_score_lead, color) - side_score(current.black_score_lead, color);
    let winrate_delta =
        side_winrate(parent.black_winrate, color) - side_winrate(current.black_winrate, color);
    let score_loss = score_delta.max(0.0);
    let winrate_loss = winrate_delta.clamp(0.0, 1.0);
    Some(MoveLoss {
        score_loss,
        winrate_loss,
        severity: MoveSeverity::from_score_loss(score_loss),
    })
}

/// Format a move-loss summary for graph and variation-tree tooltips (normalizing `-0.0`).
pub(crate) fn format_move_loss_summary(loss: MoveLoss, lang: Language) -> String {
    let score = round_tenth_non_negative(loss.score_loss);
    let wr_pct = round_tenth_non_negative(loss.winrate_loss * 100.0);
    lang.move_loss_summary_label(score, wr_pct, loss.severity.label(lang))
}

/// Format win rate and score lead for the specified perspective (normalizing `-0.0`) for the graph, game info card, and variation-tree tooltips.
pub(crate) fn format_eval_brief(
    black_winrate: f64,
    black_score_lead: f64,
    perspective: Color,
    lang: Language,
) -> String {
    lang.eval_brief_label(black_winrate, black_score_lead, perspective)
}

/// Display toggles for the win-rate / score dual-line graph.
pub struct GraphViewState {
    pub show_winrate: bool,
    pub show_score: bool,
    pub perspective: Color,
}

impl Default for GraphViewState {
    fn default() -> Self {
        Self {
            show_winrate: true,
            show_score: true,
            perspective: Color::Black,
        }
    }
}

impl GraphViewState {
    /// Render the title bar, line toggles, previous/next flagged-move buttons, and the `egui_plot` dual-line graph.
    /// Return the target `NodeId` when the user clicks the graph or a flagged-move navigation button.
    pub fn show<'a, F>(
        &mut self,
        ui: &mut Ui,
        id_salt: &str,
        body_height: f32,
        tree: &GameTree,
        lang: Language,
        mut analysis_of: F,
    ) -> Option<NodeId>
    where
        F: FnMut(NodeId) -> Option<&'a AnalysisUpdate>,
    {
        if !self.show_winrate && !self.show_score {
            self.show_winrate = true;
        }

        let current_id = tree.current();
        let samples = collect_line_samples(tree, current_id, &mut analysis_of);
        let current_step = samples
            .iter()
            .position(|sample| sample.node_id == current_id)
            .unwrap_or(0);

        let flagged_steps: Vec<usize> = samples
            .iter()
            .filter_map(|sample| {
                sample
                    .move_loss
                    .is_some_and(|loss| loss.severity.is_flagged())
                    .then_some(sample.step)
            })
            .collect();
        let prev_flagged = prev_flagged_step(&flagged_steps, current_step);
        let next_flagged = next_flagged_step(&flagged_steps, current_step);

        let max_abs_score = samples
            .iter()
            .filter_map(|sample| sample.black_score_lead.map(f64::abs))
            .fold(0.0_f64, f64::max);
        let score_span = choose_score_span(max_abs_score);

        let s = lang.strings();
        let mut selected = None;
        ui.horizontal(|ui| {
            ui.strong(s.graph_title);
            let can_disable = self.show_winrate && self.show_score;
            series_toggle(
                ui,
                s.graph_winrate,
                WINRATE_COLOR,
                &mut self.show_winrate,
                can_disable,
                lang,
            );
            series_toggle(
                ui,
                s.graph_score,
                SCORE_COLOR,
                &mut self.show_score,
                can_disable,
                lang,
            );
            perspective_toggle(ui, &mut self.perspective, lang);

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let next_hint = next_flagged.and_then(|step| samples.get(step)).map_or_else(
                    || lang.graph_no_flagged_ahead().to_string(),
                    |sample| lang.graph_jump_next_flagged(sample.depth),
                );
                if ui
                    .add_enabled(next_flagged.is_some(), egui::Button::new("›").small())
                    .on_hover_text(&next_hint)
                    .on_disabled_hover_text(&next_hint)
                    .clicked()
                    && let Some(step) = next_flagged
                    && let Some(sample) = samples.get(step)
                {
                    selected = Some(sample.node_id);
                }

                let prev_hint = prev_flagged.and_then(|step| samples.get(step)).map_or_else(
                    || lang.graph_no_flagged_behind().to_string(),
                    |sample| lang.graph_jump_prev_flagged(sample.depth),
                );
                if ui
                    .add_enabled(prev_flagged.is_some(), egui::Button::new("‹").small())
                    .on_hover_text(&prev_hint)
                    .on_disabled_hover_text(&prev_hint)
                    .clicked()
                    && let Some(step) = prev_flagged
                    && let Some(sample) = samples.get(step)
                {
                    selected = Some(sample.node_id);
                }

                if !flagged_steps.is_empty() {
                    ui.colored_label(COLOR_MISTAKE, format!("● {}", flagged_steps.len()))
                        .on_hover_text(lang.graph_flagged_count_tooltip());
                }
            });
        });
        ui.add_space(4.0_f32);

        let perspective = self.perspective;
        let winrate_raw: Vec<(usize, f64)> = samples
            .iter()
            .filter_map(|sample| {
                sample.black_winrate.map(|wr| {
                    (
                        sample.step,
                        (side_winrate(wr, perspective) * 100.0).clamp(0.0, 100.0),
                    )
                })
            })
            .collect();
        let score_raw: Vec<(usize, f64)> = samples
            .iter()
            .filter_map(|sample| {
                sample.black_score_lead.map(|lead| {
                    (
                        sample.step,
                        score_to_plot_y(side_score(lead, perspective), score_span),
                    )
                })
            })
            .collect();
        let has_any_analysis = !winrate_raw.is_empty() || !score_raw.is_empty();

        let winrate_runs = split_series_runs(&winrate_raw);
        let score_runs = split_series_runs(&score_raw);

        let mut inaccuracy_pts = Vec::new();
        let mut mistake_pts = Vec::new();
        let mut blunder_pts = Vec::new();
        for sample in &samples {
            let Some(loss) = sample.move_loss else {
                continue;
            };
            if !loss.severity.is_flagged() {
                continue;
            }
            // Prefer the score curve (severity is based on score loss); use win rate only when the score curve is disabled.
            let y = if self.show_score {
                sample
                    .black_score_lead
                    .map(|lead| score_to_plot_y(side_score(lead, perspective), score_span))
            } else {
                sample
                    .black_winrate
                    .map(|wr| (side_winrate(wr, perspective) * 100.0).clamp(0.0, 100.0))
            };
            let Some(y) = y else {
                continue;
            };
            let coord = [sample.step as f64, y];
            match loss.severity {
                MoveSeverity::Normal => {}
                MoveSeverity::Inaccuracy => inaccuracy_pts.push(coord),
                MoveSeverity::Mistake => mistake_pts.push(coord),
                MoveSeverity::Blunder => blunder_pts.push(coord),
            }
        }

        let last_step = samples.len().saturating_sub(1);
        let max_step = last_step.max(MIN_VISIBLE_MOVES);
        let max_x = max_step as f64;
        let x_pad = (max_x * X_PAD_RATIO).max(MIN_X_PAD);
        let bounds = PlotBounds::from_min_max([-x_pad, -Y_PAD], [max_x + x_pad, 100.0 + Y_PAD]);

        let board_x = tree.info.board_x;
        let board_y = tree.info.board_y;
        let samples_ref = &samples;
        let show_winrate = self.show_winrate;
        let show_score = self.show_score;
        let y_ticks: &[f64] = if body_height >= COMPACT_HEIGHT_THRESHOLD {
            &[0.0, 25.0, 50.0, 75.0, 100.0]
        } else {
            &[0.0, 50.0, 100.0]
        };
        let inner_margin = Margin {
            left: if show_winrate {
                Y_AXIS_MARGIN
            } else {
                EDGE_MARGIN_X
            },
            right: if show_score {
                Y_AXIS_MARGIN
            } else {
                EDGE_MARGIN_X
            },
            top: PLOT_MARGIN_TOP,
            bottom: PLOT_MARGIN_BOTTOM,
        };
        let plot_height = (body_height - f32::from(inner_margin.top + inner_margin.bottom)
            + 8.0_f32)
            .max(60.0_f32);

        let cursor_color = Color32::from_rgba_unmultiplied(226, 232, 240, 200);
        let hover_color = Color32::from_rgba_unmultiplied(148, 163, 184, 115);
        let winrate_gap_color = Color32::from_rgba_unmultiplied(56, 189, 248, 115);
        let score_gap_color = Color32::from_rgba_unmultiplied(74, 222, 128, 115);

        Frame::default()
            .fill(CANVAS_BG)
            .corner_radius(CornerRadius::same(4))
            .stroke(Stroke::new(1.0_f32, CANVAS_BORDER))
            .inner_margin(inner_margin)
            .show(ui, |ui| {
                let avail_width = ui.available_width().max(1.0_f32);
                let data_width_px = avail_width / (1.0_f32 + 2.0_f32 * (x_pad / max_x) as f32);
                let x_ticks = compute_x_ticks(max_step, data_width_px);

                let plot_response = Plot::new(id_salt)
                    .width(avail_width)
                    .height(plot_height)
                    .show_background(false)
                    .show_axes(Vec2b::FALSE)
                    .show_grid(Vec2b::FALSE)
                    .show_x(false)
                    .show_y(false)
                    .allow_drag(Vec2b::FALSE)
                    .allow_zoom(Vec2b::FALSE)
                    .allow_scroll(Vec2b::FALSE)
                    .allow_boxed_zoom(false)
                    .allow_double_click_reset(false)
                    .set_margin_fraction(Vec2::ZERO)
                    .label_formatter(move |_name, point| {
                        let Some(step) = snap_step(point.x, samples_ref.len()) else {
                            return String::new();
                        };
                        let Some(sample) = samples_ref.get(step) else {
                            return String::new();
                        };
                        format_sample_tooltip(sample, board_x, board_y, perspective, lang)
                    })
                    .show(ui, |plot_ui| {
                        plot_ui.set_plot_bounds(bounds);
                        paint_plot_frame_and_grid(plot_ui, max_step, &x_ticks);

                        let hovered_step = plot_ui
                            .pointer_coordinate()
                            .and_then(|pt| snap_step(pt.x, samples_ref.len()));
                        if let Some(step) = hovered_step
                            && step != current_step
                        {
                            let x = step as f64;
                            paint_plot_segment(
                                plot_ui,
                                [x, 0.0],
                                [x, 100.0],
                                hover_color,
                                1.0_f32,
                                LineStyle::Solid,
                            );
                        }

                        let curr_x = current_step as f64;
                        paint_plot_segment(
                            plot_ui,
                            [curr_x, 0.0],
                            [curr_x, 100.0],
                            cursor_color,
                            1.4_f32,
                            LineStyle::Solid,
                        );

                        if show_winrate {
                            for bridge in winrate_runs.gap_bridges {
                                plot_ui.line(
                                    Line::new(PlotPoints::new(bridge.to_vec()))
                                        .color(winrate_gap_color)
                                        .width(1.1_f32)
                                        .style(LineStyle::Dashed { length: 3.5_f32 })
                                        .allow_hover(false),
                                );
                            }
                        }
                        if show_score {
                            for bridge in score_runs.gap_bridges {
                                plot_ui.line(
                                    Line::new(PlotPoints::new(bridge.to_vec()))
                                        .color(score_gap_color)
                                        .width(1.1_f32)
                                        .style(LineStyle::Dashed { length: 3.5_f32 })
                                        .allow_hover(false),
                                );
                            }
                        }

                        if show_winrate {
                            for run in winrate_runs.solid_runs {
                                plot_ui.line(
                                    Line::new(PlotPoints::new(run))
                                        .color(WINRATE_COLOR)
                                        .width(1.8_f32)
                                        .allow_hover(false),
                                );
                            }
                            if !winrate_runs.anchor_points.is_empty() {
                                plot_ui.points(
                                    Points::new(PlotPoints::new(winrate_runs.anchor_points))
                                        .color(WINRATE_COLOR)
                                        .radius(2.3_f32)
                                        .filled(true)
                                        .allow_hover(false),
                                );
                            }
                        }

                        if show_score {
                            for run in score_runs.solid_runs {
                                plot_ui.line(
                                    Line::new(PlotPoints::new(run))
                                        .color(SCORE_COLOR)
                                        .width(1.8_f32)
                                        .allow_hover(false),
                                );
                            }
                            if !score_runs.anchor_points.is_empty() {
                                plot_ui.points(
                                    Points::new(PlotPoints::new(score_runs.anchor_points))
                                        .color(SCORE_COLOR)
                                        .radius(2.3_f32)
                                        .filled(true)
                                        .allow_hover(false),
                                );
                            }
                        }

                        if !inaccuracy_pts.is_empty() {
                            plot_ui.points(
                                Points::new(PlotPoints::new(inaccuracy_pts))
                                    .color(COLOR_INACCURACY)
                                    .shape(MarkerShape::Circle)
                                    .radius(3.2_f32)
                                    .filled(true)
                                    .allow_hover(false),
                            );
                        }
                        if !mistake_pts.is_empty() {
                            plot_ui.points(
                                Points::new(PlotPoints::new(mistake_pts))
                                    .color(COLOR_MISTAKE)
                                    .shape(MarkerShape::Circle)
                                    .radius(4.0_f32)
                                    .filled(true)
                                    .allow_hover(false),
                            );
                        }
                        if !blunder_pts.is_empty() {
                            plot_ui.points(
                                Points::new(PlotPoints::new(blunder_pts))
                                    .color(COLOR_BLUNDER)
                                    .shape(MarkerShape::Diamond)
                                    .radius(4.8_f32)
                                    .filled(true)
                                    .allow_hover(false),
                            );
                        }

                        if let Some(curr) = samples_ref.get(current_step) {
                            let x = curr.step as f64;
                            if show_winrate && let Some(wr) = curr.black_winrate {
                                let y = (side_winrate(wr, perspective) * 100.0).clamp(0.0, 100.0);
                                plot_ui.points(
                                    Points::new(vec![[x, y]])
                                        .color(WINRATE_COLOR)
                                        .radius(3.6_f32)
                                        .filled(true)
                                        .allow_hover(false),
                                );
                            }
                            if show_score && let Some(lead) = curr.black_score_lead {
                                let y = score_to_plot_y(side_score(lead, perspective), score_span);
                                plot_ui.points(
                                    Points::new(vec![[x, y]])
                                        .color(SCORE_COLOR)
                                        .radius(3.6_f32)
                                        .filled(true)
                                        .allow_hover(false),
                                );
                            }
                        }

                        hovered_step
                    });

                let plot_rect = *plot_response.transform.frame();
                let outer_rect = Rect::from_min_max(
                    Pos2::new(
                        plot_rect.left() - f32::from(inner_margin.left),
                        plot_rect.top() - f32::from(inner_margin.top),
                    ),
                    Pos2::new(
                        plot_rect.right() + f32::from(inner_margin.right),
                        plot_rect.bottom() + f32::from(inner_margin.bottom),
                    ),
                );
                let axis_painter = ui.painter_at(ui.clip_rect().intersect(outer_rect));
                let axis_spec = AxisSpec {
                    show_winrate,
                    show_score,
                    score_span,
                    max_x,
                    y_ticks,
                    x_ticks: &x_ticks,
                };
                paint_axes(&axis_painter, &plot_response.transform, &axis_spec);

                if !has_any_analysis {
                    let top_left = plot_response
                        .transform
                        .position_from_point(&PlotPoint::new(0.0, 100.0));
                    let bottom_right = plot_response
                        .transform
                        .position_from_point(&PlotPoint::new(max_x, 0.0));
                    let data_rect = Rect::from_two_pos(top_left, bottom_right);
                    let clip_rect = ui.clip_rect().intersect(data_rect);
                    let wrap_width = data_rect.width() - 12.0_f32;
                    if clip_rect.width() > 0.0_f32
                        && clip_rect.height() > 0.0_f32
                        && wrap_width > 16.0_f32
                    {
                        let hint_color = Color32::from_rgba_unmultiplied(156, 163, 175, 190);
                        let mut job = egui::text::LayoutJob::simple(
                            lang.graph_empty_hint(perspective),
                            FontId::proportional(11.0_f32),
                            hint_color,
                            wrap_width,
                        );
                        job.halign = Align::Center;
                        let painter = ui.painter_at(clip_rect);
                        let galley = painter.layout_job(job);
                        let text_pos = data_rect.center() - galley.rect.center().to_vec2();
                        painter.galley(text_pos, galley, hint_color);
                    }
                }

                if plot_response.inner.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }

                if selected.is_none()
                    && plot_response.response.clicked_by(PointerButton::Primary)
                    && let Some(pos) = plot_response.response.interact_pointer_pos()
                {
                    let coord: PlotPoint = plot_response.transform.value_from_position(pos);
                    if let Some(step) = snap_step(coord.x, samples.len())
                        && let Some(sample) = samples.get(step)
                    {
                        selected = Some(sample.node_id);
                    }
                }
            });

        selected
    }
}

struct AxisSpec<'a> {
    show_winrate: bool,
    show_score: bool,
    score_span: f64,
    max_x: f64,
    y_ticks: &'a [f64],
    x_ticks: &'a [usize],
}

fn paint_plot_frame_and_grid(plot_ui: &mut PlotUi<'_>, max_step: usize, x_ticks: &[usize]) {
    let max_x = max_step as f64;
    let frame_color = Color32::from_rgba_unmultiplied(96, 105, 120, 145);
    let minor_h_color = Color32::from_rgba_unmultiplied(84, 92, 106, 72);
    let minor_v_color = Color32::from_rgba_unmultiplied(84, 92, 106, 48);

    for y in [25.0, 75.0] {
        paint_plot_segment(
            plot_ui,
            [0.0, y],
            [max_x, y],
            minor_h_color,
            0.8_f32,
            LineStyle::Solid,
        );
    }
    for &tick in x_ticks {
        if tick == 0 || tick == max_step {
            continue;
        }
        let x = tick as f64;
        paint_plot_segment(
            plot_ui,
            [x, 0.0],
            [x, 100.0],
            minor_v_color,
            0.8_f32,
            LineStyle::Solid,
        );
    }
    paint_plot_segment(
        plot_ui,
        [0.0, 50.0],
        [max_x, 50.0],
        BASELINE_COLOR,
        1.0_f32,
        LineStyle::Dashed { length: 4.0_f32 },
    );

    paint_plot_segment(
        plot_ui,
        [0.0, 0.0],
        [max_x, 0.0],
        frame_color,
        1.0_f32,
        LineStyle::Solid,
    );
    paint_plot_segment(
        plot_ui,
        [0.0, 100.0],
        [max_x, 100.0],
        frame_color,
        1.0_f32,
        LineStyle::Solid,
    );
    paint_plot_segment(
        plot_ui,
        [0.0, 0.0],
        [0.0, 100.0],
        frame_color,
        1.0_f32,
        LineStyle::Solid,
    );
    paint_plot_segment(
        plot_ui,
        [max_x, 0.0],
        [max_x, 100.0],
        frame_color,
        1.0_f32,
        LineStyle::Solid,
    );
}

fn paint_plot_segment(
    plot_ui: &mut PlotUi<'_>,
    start: [f64; 2],
    end: [f64; 2],
    color: Color32,
    width: f32,
    style: LineStyle,
) {
    plot_ui.line(
        Line::new(PlotPoints::new(vec![start, end]))
            .color(color)
            .width(width)
            .style(style)
            .allow_hover(false),
    );
}

fn paint_axes(painter: &Painter, transform: &PlotTransform, spec: &AxisSpec<'_>) {
    let to_screen = |x: f64, y: f64| transform.position_from_point(&PlotPoint::new(x, y));
    let data_left = to_screen(0.0, 0.0).x;
    let data_right = to_screen(spec.max_x, 0.0).x;
    let data_bottom = to_screen(0.0, 0.0).y;
    let font = FontId::proportional(AXIS_FONT_SIZE);
    let tick_stroke = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(112, 122, 138, 165));

    for &y_val in spec.y_ticks {
        let y_px = to_screen(0.0, y_val).y;
        if spec.show_winrate {
            painter.line_segment(
                [
                    Pos2::new(data_left - TICK_STUB_LEN, y_px),
                    Pos2::new(data_left, y_px),
                ],
                tick_stroke,
            );
            painter.text(
                Pos2::new(data_left - TICK_LABEL_GAP, y_px),
                Align2::RIGHT_CENTER,
                format!("{y_val:.0}%"),
                font.clone(),
                WINRATE_AXIS_COLOR,
            );
        }
        if spec.show_score {
            painter.line_segment(
                [
                    Pos2::new(data_right, y_px),
                    Pos2::new(data_right + TICK_STUB_LEN, y_px),
                ],
                tick_stroke,
            );
            painter.text(
                Pos2::new(data_right + TICK_LABEL_GAP, y_px),
                Align2::LEFT_CENTER,
                format_score_label(plot_y_to_score(y_val, spec.score_span)),
                font.clone(),
                SCORE_AXIS_COLOR,
            );
        }
    }

    for &tick in spec.x_ticks {
        let x_px = to_screen(tick as f64, 0.0).x;
        painter.line_segment(
            [
                Pos2::new(x_px, data_bottom),
                Pos2::new(x_px, data_bottom + TICK_STUB_LEN),
            ],
            tick_stroke,
        );
        painter.text(
            Pos2::new(x_px, data_bottom + TICK_STUB_LEN + 2.0_f32),
            Align2::CENTER_TOP,
            tick.to_string(),
            font.clone(),
            X_AXIS_COLOR,
        );
    }
}

fn compute_x_ticks(max_step: usize, width_px: f32) -> Vec<usize> {
    if max_step == 0 {
        return vec![0];
    }
    let max_intervals = if width_px.is_finite() && width_px > 0.0_f32 {
        ((width_px / MIN_X_TICK_SPACING_PX).floor() as usize).clamp(2, 8)
    } else {
        4
    };
    let min_step = max_step.div_ceil(max_intervals).max(1);
    let step = X_TICK_STEPS
        .iter()
        .copied()
        .find(|&candidate| candidate >= min_step)
        .unwrap_or_else(|| min_step.div_ceil(100).saturating_mul(100));

    let mut ticks = Vec::new();
    let mut value = 0_usize;
    while value <= max_step {
        ticks.push(value);
        let Some(next) = value.checked_add(step) else {
            break;
        };
        value = next;
    }
    ticks
}

fn format_score_label(score: f64) -> String {
    let rounded = score.round();
    if rounded.abs() < 0.5 {
        "0".to_string()
    } else {
        format!("{rounded:+.0}")
    }
}

struct LineSample {
    step: usize,
    node_id: NodeId,
    depth: u32,
    is_root: bool,
    play: Option<(Color, Move)>,
    black_winrate: Option<f64>,
    black_score_lead: Option<f64>,
    visits: u32,
    is_during_search: bool,
    move_loss: Option<MoveLoss>,
}

#[derive(Debug, Default, PartialEq)]
struct SeriesRuns {
    solid_runs: Vec<Vec<[f64; 2]>>,
    gap_bridges: Vec<[[f64; 2]; 2]>,
    anchor_points: Vec<[f64; 2]>,
}

fn collect_active_line_ids(tree: &GameTree, current_id: NodeId) -> Vec<NodeId> {
    let mut ids = tree.path_from_root(current_id);
    if ids.is_empty() {
        let root = tree.root();
        if tree.get(root).is_some() {
            ids.push(root);
        } else {
            return ids;
        }
    }

    let mut visited: HashSet<NodeId> = ids.iter().copied().collect();
    while let Some(&tail) = ids.last() {
        let next = tree.get(tail).and_then(|node| {
            node.children
                .iter()
                .copied()
                .find(|&cid| tree.get(cid).is_some())
        });
        let Some(next_id) = next else {
            break;
        };
        if !visited.insert(next_id) {
            break;
        }
        ids.push(next_id);
    }
    ids
}

fn collect_line_samples<'a, F>(
    tree: &GameTree,
    current_id: NodeId,
    analysis_of: &mut F,
) -> Vec<LineSample>
where
    F: FnMut(NodeId) -> Option<&'a AnalysisUpdate>,
{
    let ids = collect_active_line_ids(tree, current_id);
    let mut samples = Vec::with_capacity(ids.len());
    let mut prev_analysis: Option<&'a AnalysisUpdate> = None;

    for (step, node_id) in ids.into_iter().enumerate() {
        let Some(node) = tree.get(node_id) else {
            continue;
        };
        let analysis = analysis_of(node_id);
        let move_loss = evaluate_move_loss(node, prev_analysis, analysis);
        let (black_winrate, black_score_lead, visits, is_during_search) = match analysis {
            Some(update) => (
                update
                    .root
                    .black_winrate
                    .is_finite()
                    .then_some(update.root.black_winrate),
                update
                    .root
                    .black_score_lead
                    .is_finite()
                    .then_some(update.root.black_score_lead),
                update.root.visits,
                update.is_during_search,
            ),
            None => (None, None, 0, false),
        };
        samples.push(LineSample {
            step,
            node_id,
            depth: node.depth,
            is_root: node.parent.is_none(),
            play: node.play,
            black_winrate,
            black_score_lead,
            visits,
            is_during_search,
            move_loss,
        });
        prev_analysis = analysis;
    }

    samples
}

fn split_series_runs(points: &[(usize, f64)]) -> SeriesRuns {
    let mut out = SeriesRuns::default();
    if points.is_empty() {
        return out;
    }

    let mut current_run: Vec<[f64; 2]> = Vec::new();
    for (idx, &(step, y)) in points.iter().enumerate() {
        let coord = [step as f64, y];
        let prev_adj = idx > 0 && points[idx - 1].0.saturating_add(1) == step;
        let next_adj = idx + 1 < points.len() && step.saturating_add(1) == points[idx + 1].0;

        if idx > 0 && !prev_adj {
            if current_run.len() >= 2 {
                out.solid_runs.push(std::mem::take(&mut current_run));
            } else {
                current_run.clear();
            }
            let (prev_step, prev_y) = points[idx - 1];
            out.gap_bridges.push([[prev_step as f64, prev_y], coord]);
        }
        current_run.push(coord);

        if (!prev_adj && !next_adj)
            || (idx > 0 && !prev_adj)
            || (idx + 1 < points.len() && !next_adj)
        {
            out.anchor_points.push(coord);
        }
    }

    if current_run.len() >= 2 {
        out.solid_runs.push(current_run);
    }
    out
}

fn choose_score_span(max_abs_score: f64) -> f64 {
    if !max_abs_score.is_finite() || max_abs_score <= 0.0 {
        return DEFAULT_SCORE_SPAN;
    }
    let target = max_abs_score * 1.12;
    SCORE_SPANS
        .iter()
        .copied()
        .find(|&span| span >= target)
        .unwrap_or_else(|| (target / 20.0).ceil() * 20.0)
}

fn score_to_plot_y(black_score_lead: f64, span: f64) -> f64 {
    (50.0 + (black_score_lead / span) * 50.0).clamp(0.0, 100.0)
}

fn plot_y_to_score(y: f64, span: f64) -> f64 {
    ((y - 50.0) / 50.0) * span
}

fn snap_step(x: f64, len: usize) -> Option<usize> {
    if len == 0 || !x.is_finite() {
        return None;
    }
    let last = (len - 1) as f64;
    if x < -0.6 || x > last + 0.6 {
        return None;
    }
    Some(x.round().clamp(0.0, last) as usize)
}

fn prev_flagged_step(flagged: &[usize], current_step: usize) -> Option<usize> {
    flagged
        .iter()
        .copied()
        .rev()
        .find(|&step| step < current_step)
}

fn next_flagged_step(flagged: &[usize], current_step: usize) -> Option<usize> {
    flagged.iter().copied().find(|&step| step > current_step)
}

fn series_toggle(
    ui: &mut Ui,
    label: &str,
    color: Color32,
    active: &mut bool,
    can_disable: bool,
    lang: Language,
) {
    let (text_color, fill, stroke_color) = if *active {
        (
            color,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 34),
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 150),
        )
    } else {
        (
            HEADER_MUTED,
            Color32::TRANSPARENT,
            Color32::from_rgba_unmultiplied(110, 118, 132, 110),
        )
    };
    let button = egui::Button::new(RichText::new(label).color(text_color).small())
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke_color));
    let hint = lang.graph_series_toggle_tooltip(*active, can_disable);
    if ui.add(button).on_hover_text(hint).clicked() && (!*active || can_disable) {
        *active = !*active;
    }
}

fn perspective_toggle(ui: &mut Ui, perspective: &mut Color, lang: Language) {
    let (text_color, fill, stroke_color) = match *perspective {
        Color::Black => (
            Color32::from_rgb(241, 245, 249),
            Color32::from_rgb(32, 36, 44),
            Color32::from_rgb(138, 146, 160),
        ),
        Color::White => (
            Color32::from_rgb(244, 243, 239),
            Color32::from_rgba_unmultiplied(236, 234, 228, 38),
            Color32::from_rgb(220, 217, 210),
        ),
    };
    let label = lang.graph_perspective_button(*perspective);
    let hint = lang.graph_perspective_tooltip(*perspective);
    let button = egui::Button::new(RichText::new(label).color(text_color).small())
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke_color));
    if ui.add(button).on_hover_text(hint).clicked() {
        *perspective = match *perspective {
            Color::Black => Color::White,
            Color::White => Color::Black,
        };
    }
}

fn format_sample_tooltip(
    sample: &LineSample,
    board_x: u8,
    board_y: u8,
    perspective: Color,
    lang: Language,
) -> String {
    let header = if sample.is_root {
        lang.node_root_header().to_string()
    } else if let Some((color, mv)) = sample.play {
        let coord = match mv {
            Move::Pass => lang.strings().pass.to_string(),
            Move::Play(point) => point
                .to_gtp(board_x, board_y)
                .unwrap_or_else(|_| format!("({}, {})", point.x, point.y)),
        };
        lang.node_move_header(sample.depth, color, &coord)
    } else {
        lang.node_setup_header(sample.depth)
    };

    let mut lines = vec![header];
    match (sample.black_winrate, sample.black_score_lead) {
        (Some(wr), Some(lead)) => {
            lines.push(lang.eval_visits_line(
                wr,
                lead,
                perspective,
                sample.visits,
                sample.is_during_search,
            ));
        }
        _ => {
            lines.push(lang.graph_unanalyzed_tooltip().to_string());
        }
    }
    if let Some(loss) = sample.move_loss {
        lines.push(format_move_loss_summary(loss, lang));
    }
    lines.join("\n")
}
fn side_score(black_score_lead: f64, color: Color) -> f64 {
    match color {
        Color::Black => black_score_lead,
        Color::White => -black_score_lead,
    }
}

pub fn side_winrate(black_winrate: f64, color: Color) -> f64 {
    match color {
        Color::Black => black_winrate,
        Color::White => 1.0 - black_winrate,
    }
}

fn round_tenth_non_negative(value: f64) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        return 0.0;
    }
    let rounded = (value * 10.0).round() / 10.0;
    if rounded <= 0.0 { 0.0 } else { rounded }
}

#[cfg(test)]
mod tests {
    use super::*;
    use go_core::{GameInfo, Point};
    use katago_client::{RequestId, RootAnalysis};

    const EPS: f64 = 1e-6;

    fn pt(x: u8, y: u8) -> Move {
        Move::Play(Point { x, y })
    }

    fn update_for(
        node_id: NodeId,
        current_player: Color,
        black_winrate: f64,
        black_score_lead: f64,
    ) -> AnalysisUpdate {
        AnalysisUpdate {
            request_id: RequestId(1),
            node_id,
            node_revision: 0,
            is_during_search: false,
            root: RootAnalysis {
                current_player,
                visits: 200,
                black_winrate,
                black_score_lead,
            },
            moves: Vec::new(),
        }
    }

    #[test]
    fn evaluate_move_loss_respects_side_to_move_and_thresholds() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        let b1 = tree.play_or_select(Color::Black, pt(15, 3));
        let w2 = tree.play_or_select(Color::White, pt(3, 3));
        let b3 = tree.play_or_select(Color::Black, pt(15, 15));

        let u_root = update_for(root, Color::Black, 0.55, 2.0);
        let u_b1 = update_for(b1, Color::White, 0.40, -1.2);
        let u_w2 = update_for(w2, Color::Black, 0.62, 4.1);
        let u_b3 = update_for(b3, Color::White, 0.68, 5.5);

        assert_eq!(
            evaluate_move_loss(tree.get(root).unwrap(), None, Some(&u_root)),
            None
        );

        let loss_b1 =
            evaluate_move_loss(tree.get(b1).unwrap(), Some(&u_root), Some(&u_b1)).unwrap();
        assert!((loss_b1.score_loss - 3.2).abs() < EPS);
        assert!((loss_b1.winrate_loss - 0.15).abs() < EPS);
        assert_eq!(loss_b1.severity, MoveSeverity::Mistake);

        let loss_w2 = evaluate_move_loss(tree.get(w2).unwrap(), Some(&u_b1), Some(&u_w2)).unwrap();
        assert!((loss_w2.score_loss - 5.3).abs() < EPS);
        assert!((loss_w2.winrate_loss - 0.22).abs() < EPS);
        assert_eq!(loss_w2.severity, MoveSeverity::Blunder);

        let loss_b3 = evaluate_move_loss(tree.get(b3).unwrap(), Some(&u_w2), Some(&u_b3)).unwrap();
        assert!((loss_b3.score_loss - 0.0).abs() < EPS);
        assert!((loss_b3.winrate_loss - 0.0).abs() < EPS);
        assert_eq!(loss_b3.severity, MoveSeverity::Normal);

        let mismatched = update_for(root, Color::White, 0.55, 2.0);
        assert_eq!(
            evaluate_move_loss(tree.get(b1).unwrap(), Some(&mismatched), Some(&u_b1)),
            None
        );

        assert_eq!(MoveSeverity::from_score_loss(2.19), MoveSeverity::Normal);
        assert_eq!(MoveSeverity::from_score_loss(2.2), MoveSeverity::Inaccuracy);
        assert_eq!(MoveSeverity::from_score_loss(3.2), MoveSeverity::Mistake);
        assert_eq!(MoveSeverity::from_score_loss(4.8), MoveSeverity::Blunder);
        assert_eq!(
            MoveSeverity::from_score_loss(f64::NAN),
            MoveSeverity::Normal
        );
    }

    #[test]
    fn collect_active_line_extends_past_current_along_preferred_child() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        let m1 = tree.play_or_select(Color::Black, pt(3, 3));
        let _m2 = tree.play_or_select(Color::White, pt(15, 3));

        assert!(tree.set_current(m1));
        let v2 = tree.play_or_select(Color::White, pt(15, 15));
        let v3 = tree.play_or_select(Color::Black, pt(3, 15));
        assert!(tree.set_current(v2));
        let _v3_alt = tree.play_or_select(Color::Black, pt(9, 9));

        assert_eq!(collect_active_line_ids(&tree, v2), vec![root, m1, v2, v3]);
    }

    #[test]
    fn split_series_runs_separates_contiguous_segments_gaps_and_anchors() {
        let contiguous = split_series_runs(&[(0, 50.0), (1, 52.0), (2, 48.0)]);
        assert_eq!(contiguous.solid_runs.len(), 1);
        assert!(contiguous.gap_bridges.is_empty());
        assert!(contiguous.anchor_points.is_empty());

        let single = split_series_runs(&[(3, 61.0)]);
        assert!(single.solid_runs.is_empty());
        assert!(single.gap_bridges.is_empty());
        assert_eq!(single.anchor_points, vec![[3.0, 61.0]]);

        let sparse = split_series_runs(&[(0, 50.0), (1, 51.0), (5, 40.0), (8, 45.0), (9, 44.0)]);
        assert_eq!(sparse.solid_runs.len(), 2);
        assert_eq!(
            sparse.gap_bridges,
            vec![[[1.0, 51.0], [5.0, 40.0]], [[5.0, 40.0], [8.0, 45.0]]]
        );
        assert_eq!(
            sparse.anchor_points,
            vec![[1.0, 51.0], [5.0, 40.0], [8.0, 45.0]]
        );
    }

    #[test]
    fn compute_x_ticks_picks_uniform_readable_intervals() {
        assert_eq!(compute_x_ticks(0, 200.0_f32), vec![0]);
        assert_eq!(compute_x_ticks(10, 215.0_f32), vec![0, 2, 4, 6, 8, 10]);
        assert_eq!(compute_x_ticks(17, 215.0_f32), vec![0, 5, 10, 15]);
        assert_eq!(compute_x_ticks(200, 215.0_f32), vec![0, 50, 100, 150, 200]);
        assert_eq!(compute_x_ticks(400, 80.0_f32), vec![0, 200, 400]);
        assert_eq!(compute_x_ticks(17, f32::NAN), vec![0, 5, 10, 15]);
    }

    #[test]
    fn score_span_and_coordinate_roundtrip_preserve_even_baseline() {
        assert!((choose_score_span(0.0) - DEFAULT_SCORE_SPAN).abs() < EPS);
        assert!((choose_score_span(4.2) - 10.0).abs() < EPS);
        assert!((choose_score_span(18.0) - 30.0).abs() < EPS);
        assert!((choose_score_span(45.0) - 80.0).abs() < EPS);
        assert!((choose_score_span(410.0) - 460.0).abs() < EPS);

        let span = 30.0;
        assert!((score_to_plot_y(0.0, span) - 50.0).abs() < EPS);
        let mapped = score_to_plot_y(-12.5, span);
        assert!((plot_y_to_score(mapped, span) + 12.5).abs() < EPS);
    }

    #[test]
    fn adjacent_flagged_and_snap_step_behave_without_wraparound() {
        let flagged = [4, 9, 15];
        assert_eq!(prev_flagged_step(&flagged, 4), None);
        assert_eq!(prev_flagged_step(&flagged, 9), Some(4));
        assert_eq!(prev_flagged_step(&flagged, 12), Some(9));
        assert_eq!(next_flagged_step(&flagged, 4), Some(9));
        assert_eq!(next_flagged_step(&flagged, 12), Some(15));
        assert_eq!(next_flagged_step(&flagged, 15), None);

        assert_eq!(snap_step(0.0, 0), None);
        assert_eq!(snap_step(-0.7, 5), None);
        assert_eq!(snap_step(-0.2, 5), Some(0));
        assert_eq!(snap_step(2.49, 5), Some(2));
        assert_eq!(snap_step(2.51, 5), Some(3));
        assert_eq!(snap_step(4.7, 5), None);
    }

    #[test]
    fn format_move_loss_summary_avoids_negative_zero_and_attaches_tag() {
        let mild = MoveLoss {
            score_loss: 0.04,
            winrate_loss: 0.0002,
            severity: MoveSeverity::Normal,
        };
        assert_eq!(
            format_move_loss_summary(mild, Language::En),
            "Loss 0.0 pts (Win rate 0.0%)"
        );

        let blunder = MoveLoss {
            score_loss: 5.44,
            winrate_loss: 0.168,
            severity: MoveSeverity::Blunder,
        };
        assert_eq!(
            format_move_loss_summary(blunder, Language::En),
            "Loss 5.4 pts (Win rate -16.8% · Blunder)"
        );
        assert_eq!(
            format_move_loss_summary(blunder, Language::Ja),
            "損失 5.4目（勝率 -16.8% · 悪手）"
        );
    }

    #[test]
    fn tooltip_switches_between_black_and_white_perspective() {
        let sample = LineSample {
            step: 1,
            node_id: NodeId(1),
            depth: 1,
            is_root: false,
            play: Some((Color::Black, pt(15, 3))),
            black_winrate: Some(0.625),
            black_score_lead: Some(2.4),
            visits: 300,
            is_during_search: false,
            move_loss: None,
        };
        let black_tip = format_sample_tooltip(&sample, 19, 19, Color::Black, Language::En);
        assert!(black_tip.contains("Black win rate 62.5% · Black score +2.4 · visits 300"));

        let white_tip = format_sample_tooltip(&sample, 19, 19, Color::White, Language::En);
        assert!(white_tip.contains("White win rate 37.5% · White score -2.4 · visits 300"));

        let zh_tip = format_sample_tooltip(&sample, 19, 19, Color::Black, Language::ZhCn);
        assert!(zh_tip.contains("第 1 手 · 黑 Q16"));
        assert!(zh_tip.contains("黑方胜率 62.5% · 黑方目差 +2.4 · 访问 300"));

        assert!(format_eval_brief(0.5, 0.0, Color::White, Language::En).contains("score +0.0"));
        assert!(format_eval_brief(0.5, -0.04, Color::Black, Language::En).contains("score +0.0"));
    }
}
