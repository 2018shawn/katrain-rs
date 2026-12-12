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
use crate::engine::{self, EngineController, EngineStatus};
use crate::navigation::{self, NavAction, NavState, ShortcutAction, WheelNavigator};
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
const STATUS_OK: Color32 = Color32::from_rgb(74, 222, 128);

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
    wheel_nav: WheelNavigator,
    engine: EngineController,
}

impl KatrainApp {
    pub(crate) fn new(cc: &eframe::CreationContext<'_>, loaded: LoadedConfig) -> Self {
        apply_theme(&cc.egui_ctx);
        fonts::install_system_cjk_fallback(&cc.egui_ctx);

        let tree = GameTree::new(GameInfo::default());
        let (position, position_error) = replay_current(&tree);
        let engine = EngineController::new(loaded.config.has_engine_paths());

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
            wheel_nav: WheelNavigator::default(),
            engine,
        }
    }

    fn reset_board(&mut self, size: u8, ctx: &egui::Context) {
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
        self.wheel_nav.reset();
        self.engine.on_tree_replaced(
            &self.tree,
            self.position.as_ref(),
            self.config.default_visits,
            ctx,
        );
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
                            self.reset_board(size, ctx);
                        }
                    }

                    ui.separator();
                    ui.toggle_value(&mut self.show_coords, "坐标");

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.engine.is_running() {
                            if ui
                                .button("停止")
                                .on_hover_text("关闭 KataGo 后台进程")
                                .clicked()
                            {
                                self.engine.stop_engine_async(ctx);
                            }
                            ui.add_space(4.0_f32);
                        }

                        let has_paths = self.config.has_engine_paths();
                        let button_label = if self.engine.is_auto_analyze() {
                            "暂停分析"
                        } else {
                            "开始分析"
                        };
                        let disabled_hint = format!(
                            "请先在 {} 中填写 katago_path、model_path 与 config_path",
                            self.config_path.display()
                        );
                        if ui
                            .add_enabled(has_paths, egui::Button::new(button_label))
                            .on_hover_text("切换当前局面自动分析 (Space)；暂停后保持引擎进程热驻留")
                            .on_disabled_hover_text(disabled_hint)
                            .clicked()
                        {
                            self.engine.toggle_analysis(
                                &self.config,
                                &self.tree,
                                self.position.as_ref(),
                                ctx,
                            );
                        }

                        ui.add_space(6.0_f32);
                        let (label, color) = engine_status_badge(
                            self.engine.status(),
                            self.engine.is_auto_analyze(),
                        );
                        let badge = ui.colored_label(color, label);
                        if let Some(err) = self.engine.last_error() {
                            badge.on_hover_text(err);
                        }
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
                            let (text, tooltip, color) = if let Some(err) = &self.position_error {
                                (err.clone(), Some(err.as_str()), STATUS_ERROR)
                            } else if let Some(err) = self.engine.last_error() {
                                (
                                    first_non_empty_line(err).to_string(),
                                    Some(err),
                                    STATUS_ERROR,
                                )
                            } else if let Some(notice) = &self.move_notice {
                                (notice.clone(), None, STATUS_WARN)
                            } else {
                                (self.config_status_summary(), None, MUTED_TEXT)
                            };
                            let label =
                                ui.add(Label::new(RichText::new(text).color(color)).truncate());
                            if let Some(full) = tooltip {
                                label.on_hover_text(full);
                            }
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
            ui.separator();
            self.render_analysis_summary(ui, info.board_x, info.board_y);
        });
    }
    fn render_nav_card(&mut self, ui: &mut egui::Ui) {
        let nav = NavState::from_tree(&self.tree);
        let can_play = self.position.is_some();
        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                if nav_button(ui, "|<", nav.can_go_back, "回到开局 (Home)") {
                    self.navigate(NavAction::GoToRoot, ui.ctx());
                }
                if nav_button(
                    ui,
                    "<",
                    nav.can_go_back,
                    "上一手 (← / 滚轮上；Shift+← 或 PageUp 快退 10 手)",
                ) {
                    self.navigate(NavAction::StepBack(1), ui.ctx());
                }
                if nav_button(
                    ui,
                    ">",
                    nav.can_go_forward,
                    "下一手 (→ / 滚轮下；Shift+→ 或 PageDown 快进 10 手)",
                ) {
                    self.navigate(NavAction::StepForward(1), ui.ctx());
                }
                if nav_button(ui, ">|", nav.can_go_forward, "跳至主线末尾 (End)") {
                    self.navigate(NavAction::GoToEnd, ui.ctx());
                }
                ui.separator();
                if nav_button(ui, "停一手", can_play, "停一手 (P)") {
                    self.try_play_move(Move::Pass, ui.ctx());
                }
            });

            if nav.sibling_branch.is_some() || nav.child_count > 1 {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if let Some((index, total)) = nav.sibling_branch {
                        if nav_button(ui, "↑", index > 1, "上一个同级分支 (↑)") {
                            self.navigate(NavAction::SwitchSibling(-1), ui.ctx());
                        }
                        if nav_button(ui, "↓", index < total, "下一个同级分支 (↓)") {
                            self.navigate(NavAction::SwitchSibling(1), ui.ctx());
                        }
                        let kind = if index == 1 { "主线" } else { "分支" };
                        ui.colored_label(MUTED_TEXT, format!("{kind} {index}/{total}"));
                    }
                    if nav.child_count > 1 {
                        if nav.sibling_branch.is_some() {
                            ui.separator();
                        }
                        ui.colored_label(MUTED_TEXT, format!("前方 {} 分支", nav.child_count));
                    }
                });
            }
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

                if response.hovered() {
                    let wheel_actions = ctx.input_mut(|input| {
                        navigation::take_wheel_actions(input, &mut self.wheel_nav)
                    });
                    for action in wheel_actions {
                        self.navigate(action, ctx);
                    }
                } else {
                    self.wheel_nav.reset();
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
        self.engine.on_current_node_changed(
            &self.tree,
            self.position.as_ref(),
            self.config.default_visits,
            ctx,
        );
        // 侧栏与底栏在本帧较早阶段已渲染，补绘 1 帧同步手数、提子与状态提示后恢复零轮询。
        ctx.request_repaint();
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let actions = ctx.input_mut(navigation::take_keyboard_actions);
        for action in actions {
            match action {
                ShortcutAction::Nav(nav) => {
                    self.navigate(nav, ctx);
                }
                ShortcutAction::Pass => {
                    self.try_play_move(Move::Pass, ctx);
                }
                ShortcutAction::ToggleCoords => {
                    self.show_coords = !self.show_coords;
                    ctx.request_repaint();
                }
                ShortcutAction::ToggleAnalysis => {
                    self.engine.toggle_analysis(
                        &self.config,
                        &self.tree,
                        self.position.as_ref(),
                        ctx,
                    );
                }
            }
        }
    }

    fn navigate(&mut self, action: NavAction, ctx: &egui::Context) -> bool {
        if !navigation::apply_nav_action(&mut self.tree, action) {
            return false;
        }
        let (position, position_error) = replay_current(&self.tree);
        self.position = position;
        self.position_error = position_error;
        // 离开停一手节点时清掉旧提示，翻回停一手节点时重新提示，避免无圆环产生困惑。
        self.move_notice = current_pass_notice(&self.tree);
        ctx.request_repaint();
        true
    }

    fn render_analysis_summary(&self, ui: &mut egui::Ui, board_x: u8, board_y: u8) {
        let current_id = self.tree.current();
        if let Some(update) = self.engine.analysis_for(&self.tree, current_id) {
            let root = &update.root;
            let win_pct = (root.black_winrate * 100.0).clamp(0.0, 100.0);
            ui.label(format!(
                "黑胜率 {win_pct:.1}% · 黑目差 {:+.1}",
                root.black_score_lead
            ));
            ui.add_space(2.0_f32);
            render_winrate_bar(ui, root.black_winrate);
            ui.add_space(2.0_f32);

            let phase = if update.is_during_search {
                "（搜索中…）"
            } else {
                ""
            };
            let best = update
                .moves
                .first()
                .map(|cand| format!(" · 首选 {}", engine::format_move(cand.mv, board_x, board_y)))
                .unwrap_or_default();
            ui.colored_label(MUTED_TEXT, format!("visits {}{phase}{best}", root.visits));
            return;
        }

        let (hint, color) = match self.engine.status() {
            EngineStatus::Analyzing { node_id } if node_id == current_id => {
                ("AI 正在分析当前局面…", STATUS_READY_HINT)
            }
            EngineStatus::Starting => ("正在等待 KataGo 启动握手…", STATUS_READY_HINT),
            EngineStatus::Error => ("引擎异常（悬停底栏查看详情）", STATUS_ERROR),
            EngineStatus::Unconfigured => ("未配置 KataGo 路径", MUTED_TEXT),
            _ => ("按 Space 或点击「开始分析」", MUTED_TEXT),
        };
        ui.colored_label(color, hint);
    }
}

impl eframe::App for KatrainApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let prev_mode = self.last_mode;
        let prev_board_px = self.last_board_px;

        self.engine.poll_events(
            &self.tree,
            self.position.as_ref(),
            self.config.default_visits,
        );
        self.handle_keyboard_shortcuts(ctx);
        self.render_top_bar(ctx);
        self.render_status_bar(ctx);

        let metrics = compute_layout(ctx.available_rect().size());
        self.last_mode = metrics.mode;
        self.render_sidebar(ctx, metrics);
        self.render_board_area(ctx);

        if self.last_mode != prev_mode || self.last_board_px != prev_board_px {
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.engine.shutdown_blocking();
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

fn nav_button(ui: &mut egui::Ui, label: &str, enabled: bool, tooltip: &str) -> bool {
    ui.add_enabled(enabled, egui::Button::new(label))
        .on_hover_text(tooltip)
        .on_disabled_hover_text(tooltip)
        .clicked()
}

fn current_pass_notice(tree: &GameTree) -> Option<String> {
    match tree.get(tree.current())?.play {
        Some((color, Move::Pass)) => Some(format!("{}停一手", color_label(color))),
        _ => None,
    }
}

const fn engine_status_badge(status: EngineStatus, auto_analyze: bool) -> (&'static str, Color32) {
    match status {
        EngineStatus::Unconfigured => ("引擎：未配置路径", STATUS_WARN),
        EngineStatus::Stopped => ("引擎：未启动", MUTED_TEXT),
        EngineStatus::Starting => ("引擎：启动中…", STATUS_READY_HINT),
        EngineStatus::Ready if auto_analyze => ("引擎：就绪", STATUS_OK),
        EngineStatus::Ready => ("引擎：已暂停", STATUS_READY_HINT),
        EngineStatus::Analyzing { .. } => ("引擎：分析中…", STATUS_OK),
        EngineStatus::Error => ("引擎：异常", STATUS_ERROR),
    }
}

fn first_non_empty_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_else(|| text.trim())
}

fn render_winrate_bar(ui: &mut egui::Ui, black_winrate: f64) {
    let ratio = (black_winrate as f32).clamp(0.0_f32, 1.0_f32);
    let width = ui.available_width().max(0.0_f32);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 6.0_f32), Sense::hover());
    let painter = ui.painter();
    let rounding = CornerRadius::same(3);
    painter.rect_filled(rect, rounding, Color32::from_rgb(228, 226, 220));
    let black_width = rect.width() * ratio;
    if black_width > 0.0_f32 {
        let black_rect = egui::Rect::from_min_size(rect.min, Vec2::new(black_width, rect.height()));
        painter.rect_filled(black_rect, rounding, Color32::from_rgb(28, 30, 36));
    }
    painter.rect_stroke(
        rect,
        rounding,
        Stroke::new(0.8_f32, BORDER_COLOR),
        egui::StrokeKind::Inside,
    );
}
