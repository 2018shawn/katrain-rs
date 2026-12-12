use crate::config::{AppConfig, LoadedConfig};
use crate::fonts;
use crate::layout::{
    BOARD_OUTER_PADDING, LayoutMetrics, LayoutMode, STATUS_BAR_HEIGHT, TOP_BAR_HEIGHT,
    compute_layout, fit_board_rect,
};

use egui::{
    Align, Color32, CornerRadius, Frame, Label, Layout, Margin, RichText, ScrollArea, Sense,
    Stroke, Vec2,
};

use crate::board_view::{self, BoardGeometry, BoardRenderParams, HoverPreview};
use go_core::{Color, CoreError, GameInfo, GameTree, Move, Point, Position};
use std::path::PathBuf;

const PRESET_BOARD_SIZES: [u8; 3] = [9, 13, 19];

const PANEL_BG: Color32 = Color32::from_rgb(30, 32, 36);
const CANVAS_BG: Color32 = Color32::from_rgb(22, 24, 28);
const CARD_BG: Color32 = Color32::from_rgb(38, 41, 47);
const BORDER_COLOR: Color32 = Color32::from_rgb(58, 62, 71);
const MUTED_TEXT: Color32 = Color32::from_rgb(156, 163, 175);

const STATUS_WARN: Color32 = Color32::from_rgb(234, 179, 8);
const STATUS_READY_HINT: Color32 = Color32::from_rgb(147, 197, 253);
const STATUS_ERROR: Color32 = Color32::from_rgb(248, 113, 113);

/// `katrain-app` 桌面端根状态。
///
/// 后续在清单 #20 中挂载 `EngineClient` 与按 `NodeId` 索引的分析缓存
/// `HashMap<NodeId, AnalysisUpdate>`，保持 `go-core` 棋谱树纯净。
pub(crate) struct KatrainApp {
    config: AppConfig,
    config_path: PathBuf,
    config_created: bool,
    tree: GameTree,
    position: Option<Position>,
    position_error: Option<String>,
    last_mode: LayoutMode,
    last_board_px: (u32, u32),
    show_coords: bool,
    move_notice: Option<String>,
}

impl KatrainApp {
    pub(crate) fn new(cc: &eframe::CreationContext<'_>, loaded: LoadedConfig) -> Self {
        apply_theme(&cc.egui_ctx);
        fonts::install_system_cjk_fallback(&cc.egui_ctx);

        let tree = GameTree::new(GameInfo::default());
        let (position, position_error) = replay_current(&tree);

        Self {
            config: loaded.config,
            config_path: loaded.path,
            config_created: loaded.created,
            tree,
            position,
            position_error,
            show_coords: true,
            last_mode: LayoutMode::Wide,
            last_board_px: (0, 0),
            move_notice: None,
        }
    }

    fn reset_board(&mut self, size: u8) {
        let info = GameInfo {
            board_x: size,
            board_y: size,
            ..GameInfo::default()
        };
        self.tree = GameTree::new(info);
        let (position, position_error) = replay_current(&self.tree);
        self.position = position;
        self.position_error = position_error;
        self.move_notice = None;
    }

    fn config_status_summary(&self) -> String {
        if self.config_created {
            format!("已生成默认配置模板：{}", self.config_path.display())
        } else if !self.config.has_engine_paths() {
            format!(
                "配置已加载（待填写 KataGo 路径）：{}",
                self.config_path.display()
            )
        } else {
            format!(
                "配置已加载（default_visits={}）：{}",
                self.config.default_visits,
                self.config_path.display()
            )
        }
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar")
            .exact_height(TOP_BAR_HEIGHT)
            .frame(panel_frame(PANEL_BG, Margin::symmetric(12, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.strong("KaTrain-rs");
                    ui.separator();
                    disabled_button(ui, "打开 SGF", "将在清单 #24 接入系统文件对话框");
                    disabled_button(ui, "保存 SGF", "将在清单 #24 接入系统文件对话框");
                    ui.separator();

                    let current_x = self.tree.info.board_x;
                    let current_y = self.tree.info.board_y;
                    for size in PRESET_BOARD_SIZES {
                        let selected = current_x == size && current_y == size;
                        if ui.selectable_label(selected, format!("{size}路")).clicked() && !selected
                        {
                            self.reset_board(size);
                        }
                    }

                    ui.separator();
                    ui.toggle_value(&mut self.show_coords, "坐标");

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        disabled_button(ui, "开始分析", "将在清单 #20 桥接 KataGo 后台引擎");
                        ui.add_space(6.0);
                        let (label, color) = if self.config.has_engine_paths() {
                            ("引擎：待连接 (#20)", STATUS_READY_HINT)
                        } else {
                            ("引擎：未配置路径", STATUS_WARN)
                        };
                        ui.colored_label(color, label);
                    });
                });
            });
    }

    fn render_status_bar(&self, ctx: &egui::Context) {
        let (board_w, board_h) = self.last_board_px;
        let right_text = format!(
            "{} | 棋盘 {board_w}×{board_h} px | 空闲零轮询",
            self.last_mode.label()
        );

        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(STATUS_BAR_HEIGHT)
            .frame(panel_frame(PANEL_BG, Margin::symmetric(12, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.colored_label(MUTED_TEXT, right_text);
                        ui.separator();
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let (text, color) = if let Some(err) = &self.position_error {
                                (err.clone(), STATUS_ERROR)
                            } else if let Some(notice) = &self.move_notice {
                                (notice.clone(), STATUS_WARN)
                            } else {
                                (self.config_status_summary(), MUTED_TEXT)
                            };
                            ui.add(Label::new(RichText::new(text).color(color)).truncate());
                        });
                    });
                });
            });
    }

    fn render_sidebar(&mut self, ctx: &egui::Context, metrics: LayoutMetrics) {
        match metrics.mode {
            LayoutMode::Wide => {
                egui::SidePanel::right("right_sidebar")
                    .resizable(true)
                    .default_width(metrics.panel_default)
                    .width_range(metrics.panel_min..=metrics.panel_max)
                    .frame(panel_frame(PANEL_BG, Margin::same(10)))
                    .show(ctx, |ui| {
                        ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                self.render_game_info_card(ui);
                                ui.add_space(8.0);
                                self.render_nav_card(ui);
                                ui.add_space(8.0);
                                render_placeholder_card(
                                    ui,
                                    "胜率 / 目差曲线",
                                    "待 #23 接入 egui_plot 双折线图",
                                    150.0,
                                );
                                ui.add_space(8.0);
                                render_placeholder_card(
                                    ui,
                                    "变化图分支树",
                                    "待 #22 绘制交互式分支树",
                                    170.0,
                                );
                                ui.add_space(8.0);
                                self.render_comment_card(ui);
                            });
                    });
            }
            LayoutMode::Compact => {
                egui::TopBottomPanel::bottom("bottom_sidebar")
                    .resizable(true)
                    .default_height(metrics.panel_default)
                    .height_range(metrics.panel_min..=metrics.panel_max)
                    .frame(panel_frame(PANEL_BG, Margin::same(10)))
                    .show(ctx, |ui| {
                        ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.columns(2, |columns| {
                                    let [left, right] = columns else {
                                        return;
                                    };
                                    self.render_game_info_card(left);
                                    left.add_space(8.0);
                                    self.render_nav_card(left);

                                    render_placeholder_card(
                                        right,
                                        "胜率 / 目差曲线",
                                        "待 #23 接入 egui_plot",
                                        84.0,
                                    );
                                    right.add_space(8.0);
                                    render_placeholder_card(
                                        right,
                                        "变化图分支树",
                                        "待 #22 绘制分支树",
                                        84.0,
                                    );
                                });
                                ui.add_space(8.0);
                                self.render_comment_card(ui);
                            });
                    });
            }
        }
    }

    fn render_game_info_card(&self, ui: &mut egui::Ui) {
        let info = &self.tree.info;
        let black_name = info.player_black.as_deref().unwrap_or("黑方");
        let white_name = info.player_white.as_deref().unwrap_or("白方");
        let depth = self.tree.get(self.tree.current()).map_or(0, |n| n.depth);
        let (turn_label, black_caps, white_caps) = match &self.position {
            Some(pos) => {
                let turn = match pos.next_player() {
                    Color::Black => "黑方行棋",
                    Color::White => "白方行棋",
                };
                (turn, pos.captures_black(), pos.captures_white())
            }
            None => ("局面重放异常", 0, 0),
        };

        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.strong("对局信息");
            ui.add_space(6.0);
            render_player_row(ui, "●", black_name, black_caps);
            render_player_row(ui, "○", white_name, white_caps);
            ui.separator();
            ui.label(format!("第 {depth} 手 · {turn_label}"));
            ui.colored_label(
                MUTED_TEXT,
                format!(
                    "{}×{} · {} · 贴目 {:.1}",
                    info.board_x, info.board_y, info.rules, info.komi
                ),
            );
            if info.handicap >= 2 {
                ui.colored_label(MUTED_TEXT, format!("让子：{}", info.handicap));
            }
            if let Some(result) = &info.result {
                ui.colored_label(MUTED_TEXT, format!("结果：{result}"));
            }
        });
    }

    fn render_nav_card(&mut self, ui: &mut egui::Ui) {
        let nav_hint = "将在清单 #19 绑定翻谱与快捷键";
        let can_play = self.position.is_some();
        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                disabled_button(ui, "|<", nav_hint);
                disabled_button(ui, "<", nav_hint);
                disabled_button(ui, ">", nav_hint);
                disabled_button(ui, ">|", nav_hint);
                ui.separator();
                if ui
                    .add_enabled(can_play, egui::Button::new("停一手"))
                    .clicked()
                {
                    self.try_play_move(Move::Pass, ui.ctx());
                }
            });
        });
    }

    fn render_comment_card(&self, ui: &mut egui::Ui) {
        let comment = self
            .tree
            .get(self.tree.current())
            .map(|node| node.comment.as_str())
            .unwrap_or_default();

        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.strong("节点注释");
            ui.add_space(4.0);
            if comment.is_empty() {
                ui.colored_label(MUTED_TEXT, "当前节点暂无注释");
            } else {
                ui.label(comment);
            }
        });
    }

    fn render_board_area(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::default().fill(CANVAS_BG).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                let canvas_rect = ui.available_rect_before_wrap();
                let response = ui.allocate_rect(canvas_rect, Sense::click());

                let board_x = self.tree.info.board_x;
                let board_y = self.tree.info.board_y;
                let board_rect = fit_board_rect(canvas_rect, board_x, board_y, BOARD_OUTER_PADDING);
                self.last_board_px = rounded_size(board_rect.size());

                let geom = BoardGeometry::compute(board_rect, board_x, board_y);
                if response.clicked_by(egui::PointerButton::Primary)
                    && let Some(point) = response
                        .interact_pointer_pos()
                        .and_then(|pos| geom.and_then(|g| g.hit_test(pos)))
                {
                    self.try_play_move(Move::Play(point), ctx);
                }

                let hover = response
                    .hover_pos()
                    .and_then(|pos| geom.and_then(|g| g.hit_test(pos)))
                    .and_then(|point| build_hover_preview(self.position.as_ref()?, point));
                if let Some(preview) = hover {
                    let icon = if preview.legal {
                        egui::CursorIcon::PointingHand
                    } else {
                        egui::CursorIcon::NotAllowed
                    };
                    ctx.set_cursor_icon(icon);
                }

                let painter = ui.painter_at(canvas_rect);
                if let Some(position) = &self.position {
                    let board = position.board();
                    let params = BoardRenderParams {
                        width: board.width(),
                        height: board.height(),
                        last_move: self.last_move_point(),
                        show_coords: self.show_coords,
                        hover,
                    };
                    board_view::paint_board(&painter, board_rect, params, |point| {
                        board.get(point).ok().flatten()
                    });
                } else {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(canvas_rect), |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.colored_label(STATUS_ERROR, "当前节点局面重放失败");
                        });
                    });
                }
            });
    }

    fn last_move_point(&self) -> Option<Point> {
        let node = self.tree.get(self.tree.current())?;
        match node.play {
            Some((_, Move::Play(point))) => Some(point),
            _ => None,
        }
    }

    fn try_play_move(&mut self, mv: Move, ctx: &egui::Context) {
        let Some(current_pos) = &self.position else {
            return;
        };
        let color = current_pos.next_player();
        let mut probe = current_pos.clone();
        if let Err(err) = probe.play(mv) {
            let info = &self.tree.info;
            if let Some(notice) = format_illegal_move(&err, info.board_x, info.board_y) {
                self.move_notice = Some(notice);
                ctx.request_repaint();
            }
            return;
        }

        self.tree.play_or_select(color, mv);
        let (position, position_error) = replay_current(&self.tree);
        self.position = position;
        self.position_error = position_error;
        self.move_notice = match mv {
            Move::Pass => Some(format!("{}停一手", color_label(color))),
            Move::Play(_) => None,
        };
        // 侧栏与底栏在本帧较早阶段已渲染，补绘 1 帧同步手数、提子与状态提示后恢复零轮询。
        ctx.request_repaint();
    }
}

impl eframe::App for KatrainApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let prev_mode = self.last_mode;
        let prev_board_px = self.last_board_px;

        self.render_top_bar(ctx);
        self.render_status_bar(ctx);

        let metrics = compute_layout(ctx.available_rect().size());
        self.last_mode = metrics.mode;
        self.render_sidebar(ctx, metrics);
        self.render_board_area(ctx);

        // 仅在首帧或窗口尺寸变更导致像素读数变化时补绘 1 帧，随后保持空闲零轮询。
        if self.last_mode != prev_mode || self.last_board_px != prev_board_px {
            ctx.request_repaint();
        }
    }
}

fn replay_current(tree: &GameTree) -> (Option<Position>, Option<String>) {
    match tree.current_position() {
        Ok(pos) => (Some(pos), None),
        Err(err) => (None, Some(format!("局面重建失败：{err}"))),
    }
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = PANEL_BG;
    visuals.window_fill = PANEL_BG;
    visuals.extreme_bg_color = CANVAS_BG;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_COLOR);
    ctx.set_visuals(visuals);
}

fn panel_frame(fill: Color32, inner_margin: Margin) -> Frame {
    Frame::default()
        .fill(fill)
        .inner_margin(inner_margin)
        .stroke(Stroke::new(1.0_f32, BORDER_COLOR))
}

fn card_frame() -> Frame {
    Frame::default()
        .fill(CARD_BG)
        .stroke(Stroke::new(1.0_f32, BORDER_COLOR))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(10))
}

fn disabled_button(ui: &mut egui::Ui, label: &str, hint: &str) {
    ui.add_enabled(false, egui::Button::new(label))
        .on_disabled_hover_text(hint);
}

fn render_player_row(ui: &mut egui::Ui, marker: &str, name: &str, captures: u32) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.colored_label(MUTED_TEXT, format!("提子 {captures}"));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(format!("{marker} {name}")).truncate());
            });
        });
    });
}

fn render_placeholder_card(ui: &mut egui::Ui, title: &str, hint: &str, body_height: f32) {
    card_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.strong(title);
        ui.add_space(4.0);
        let width = ui.available_width().max(0.0);
        ui.allocate_ui(Vec2::new(width, body_height), |ui| {
            ui.centered_and_justified(|ui| {
                ui.colored_label(MUTED_TEXT, hint);
            });
        });
    });
}

fn rounded_size(size: Vec2) -> (u32, u32) {
    (
        size.x.max(0.0).round() as u32,
        size.y.max(0.0).round() as u32,
    )
}

fn build_hover_preview(position: &Position, point: Point) -> Option<HoverPreview> {
    if position.board().get(point).ok().flatten().is_some() {
        return None;
    }
    let color = position.next_player();
    let mut probe = position.clone();
    let legal = probe.play(Move::Play(point)).is_ok();
    Some(HoverPreview {
        point,
        color,
        legal,
    })
}

fn format_illegal_move(err: &CoreError, board_x: u8, board_y: u8) -> Option<String> {
    let coord = |p: Point| {
        p.to_gtp(board_x, board_y)
            .unwrap_or_else(|_| format!("({}, {})", p.x, p.y))
    };
    match *err {
        CoreError::PointOccupied { .. } | CoreError::OutOfBounds { .. } => None,
        CoreError::Suicide { point } => Some(format!("{} 不可落子：禁止自杀", coord(point))),
        CoreError::KoViolation { point } => {
            Some(format!("{} 不可落子：打劫不能立即提回", coord(point)))
        }
        _ => Some(format!("无法落子：{err}")),
    }
}

const fn color_label(color: Color) -> &'static str {
    match color {
        Color::Black => "黑方",
        Color::White => "白方",
    }
}
