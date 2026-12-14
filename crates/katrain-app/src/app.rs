use crate::analysis_overlay;
use crate::board_view::{self, BoardGeometry, BoardRenderParams, HoverPreview};
use crate::config::{AppConfig, LoadedConfig};
use crate::engine::{self, EngineController, EngineStatus};
use crate::fonts;
use crate::graph_view::{self, GraphViewState};
use crate::i18n::{Language, LanguageSetting};
use crate::layout::{
    BOARD_OUTER_PADDING, LayoutMetrics, LayoutMode, STATUS_BAR_HEIGHT, TOP_BAR_HEIGHT,
    compute_layout, fit_board_rect,
};
use crate::navigation::{self, NavAction, NavState, ShortcutAction, WheelNavigator};
use crate::sgf_io::{self, FileNotice, FileShortcut};
use crate::tree_view::TreeViewState;

use egui::{
    Align, Color32, CornerRadius, Frame, Label, Layout, Margin, RichText, ScrollArea, Sense,
    Stroke, Vec2,
};
use go_core::{Color, CoreError, GameInfo, GameTree, Move, NodeId, Point, Position};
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

enum PendingAction {
    NewBoard(u8),
    OpenDialog,
    OpenPath(PathBuf),
}

/// Root state for the `katrain-app` desktop application.
///
/// Hosts `EngineClient` and a `NodeId`-indexed analysis cache
/// `HashMap<NodeId, AnalysisUpdate>`, keeping the `go-core` game tree free of UI state.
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
    show_hints: bool,
    pv_notice: Option<String>,
    tree_view: TreeViewState,
    graph_view: GraphViewState,
    current_file: Option<PathBuf>,
    last_sgf_dir: Option<PathBuf>,
    is_dirty: bool,
    file_notice: Option<FileNotice>,
    pending_action: Option<PendingAction>,
    language: Language,
}

impl KatrainApp {
    pub(crate) fn new(cc: &eframe::CreationContext<'_>, loaded: LoadedConfig) -> Self {
        apply_theme(&cc.egui_ctx);
        let language = loaded.config.language.resolve();
        fonts::install_system_fonts(&cc.egui_ctx, language.cjk_script());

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
            show_hints: true,
            pv_notice: None,
            tree_view: TreeViewState::default(),
            graph_view: GraphViewState::default(),
            current_file: None,
            last_sgf_dir: None,
            is_dirty: false,
            file_notice: None,
            pending_action: None,
            language,
        }
    }

    fn reset_board(&mut self, size: u8, ctx: &egui::Context) {
        let info = GameInfo {
            board_x: size,
            board_y: size,
            ..GameInfo::default()
        };
        self.install_tree(GameTree::new(info), None, None, ctx);
    }

    fn install_tree(
        &mut self,
        tree: GameTree,
        path: Option<PathBuf>,
        file_notice: Option<FileNotice>,
        ctx: &egui::Context,
    ) {
        let (position, position_error) = replay_current(&tree);
        self.tree = tree;
        self.position = position;
        self.position_error = position_error;
        self.move_notice = current_pass_notice(&self.tree, self.language);
        self.pv_notice = None;
        self.file_notice = file_notice;
        if let Some(dir) = path.as_deref().and_then(sgf_io::non_empty_parent) {
            self.last_sgf_dir = Some(dir.to_path_buf());
        }
        self.current_file = path;
        self.is_dirty = false;
        self.pending_action = None;
        self.wheel_nav.reset();
        self.tree_view.invalidate();
        self.engine.on_tree_replaced(
            &self.tree,
            self.position.as_ref(),
            self.config.default_visits,
            ctx,
        );
        self.sync_window_title(ctx);
        ctx.request_repaint();
    }

    fn config_status_summary(&self) -> String {
        if self.config_created {
            self.language.config_created_notice(&self.config_path)
        } else if !self.config.has_engine_paths() {
            self.language.config_missing_paths_notice(&self.config_path)
        } else {
            self.language
                .config_loaded_notice(self.config.default_visits, &self.config_path)
        }
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        let lang = self.language;
        let s = lang.strings();
        egui::TopBottomPanel::top("top_bar")
            .exact_height(TOP_BAR_HEIGHT)
            .frame(panel_frame(PANEL_BG, Margin::symmetric(12, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.strong("KaTrain-rs");
                    ui.separator();
                    if ui.button(s.open).on_hover_text(s.open_tooltip).clicked() {
                        self.request_action(PendingAction::OpenDialog, ctx);
                    }
                    if ui.button(s.save).on_hover_text(s.save_tooltip).clicked() {
                        self.save_current_sgf(ctx);
                    }
                    if ui
                        .button(s.save_as)
                        .on_hover_text(s.save_as_tooltip)
                        .clicked()
                    {
                        self.save_sgf_as(ctx);
                    }
                    ui.separator();

                    let current_x = self.tree.info.board_x;
                    let current_y = self.tree.info.board_y;
                    for size in PRESET_BOARD_SIZES {
                        let selected = current_x == size && current_y == size;
                        if ui
                            .selectable_label(selected, lang.board_size_label(size))
                            .clicked()
                            && !selected
                        {
                            self.request_action(PendingAction::NewBoard(size), ctx);
                        }
                    }

                    ui.separator();
                    ui.toggle_value(&mut self.show_coords, s.coords)
                        .on_hover_text(s.coords_tooltip);
                    ui.toggle_value(&mut self.show_hints, s.hints)
                        .on_hover_text(s.hints_tooltip);

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.engine.is_running() {
                            if ui
                                .button(s.stop_engine)
                                .on_hover_text(s.stop_engine_tooltip)
                                .clicked()
                            {
                                self.engine.stop_engine_async(ctx);
                            }
                            ui.add_space(4.0_f32);
                        }

                        let has_paths = self.config.has_engine_paths();
                        let button_label = if self.engine.is_auto_analyze() {
                            s.pause_analysis
                        } else {
                            s.start_analysis
                        };
                        let disabled_hint = lang.engine_paths_missing_hint(&self.config_path);
                        if ui
                            .add_enabled(has_paths, egui::Button::new(button_label))
                            .on_hover_text(s.toggle_analysis_tooltip)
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
                        let status = self.engine.status();
                        let auto_analyze = self.engine.is_auto_analyze();
                        let batch_progress = self.engine.batch_progress();
                        let (base, color) = engine_status_badge(status, auto_analyze, lang);
                        let show_progress = if auto_analyze
                            && matches!(
                                status,
                                EngineStatus::Starting
                                    | EngineStatus::Ready
                                    | EngineStatus::Analyzing { .. }
                            ) {
                            batch_progress
                        } else {
                            None
                        };
                        let badge = if let Some((completed, total)) = show_progress {
                            ui.colored_label(
                                color,
                                lang.engine_status_with_progress(base, completed, total),
                            )
                        } else {
                            ui.colored_label(color, base)
                        };
                        if let Some(err) = self.engine.last_error() {
                            badge.on_hover_text(err);
                        } else if let Some((completed, total)) = show_progress {
                            badge.on_hover_text(
                                lang.batch_analysis_progress_tooltip(completed, total),
                            );
                        }

                        ui.add_space(6.0_f32);
                        let prev_lang = self.language;
                        egui::ComboBox::from_id_salt("language_selector")
                            .selected_text(self.language.native_name())
                            .width(88.0_f32)
                            .show_ui(ui, |ui| {
                                for option in Language::ALL {
                                    ui.selectable_value(
                                        &mut self.language,
                                        option,
                                        option.native_name(),
                                    );
                                }
                            })
                            .response
                            .on_hover_text(s.language_tooltip);
                        if self.language != prev_lang {
                            let setting = LanguageSetting::from(self.language);
                            fonts::apply_cjk_script_order(ctx, self.language.cjk_script());
                            self.pv_notice = None;
                            self.move_notice = current_pass_notice(&self.tree, self.language);
                            match self.config.save_language_at(&self.config_path, setting) {
                                Ok(()) => {
                                    self.config.language = setting;
                                }
                                Err(err) => {
                                    tracing::warn!(path = %self.config_path.display(), "{err}");
                                    self.file_notice = Some(FileNotice::error(
                                        self.language.language_save_failed_notice(&err.to_string()),
                                    ));
                                }
                            }
                            self.sync_window_title(ctx);
                            ctx.request_repaint();
                        }
                        ui.add_space(6.0_f32);
                    });
                });
            });
    }

    fn render_status_bar(&self, ctx: &egui::Context) {
        let lang = self.language;
        let (board_w, board_h) = self.last_board_px;
        let right_text = lang.status_right_label(self.last_mode.label(lang), board_w, board_h);

        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(STATUS_BAR_HEIGHT)
            .frame(panel_frame(PANEL_BG, Margin::symmetric(12, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.colored_label(MUTED_TEXT, right_text);
                        ui.separator();
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let position_error_text = self
                                .position_error
                                .as_deref()
                                .map(|err| lang.position_rebuild_error(err));
                            let (text, tooltip, color) = if let Some(err) = &position_error_text {
                                (err.clone(), Some(err.as_str()), STATUS_ERROR)
                            } else if let Some(pv) = &self.pv_notice {
                                (pv.clone(), Some(pv.as_str()), STATUS_READY_HINT)
                            } else if let Some(notice) =
                                self.file_notice.as_ref().filter(|n| n.is_error)
                            {
                                (
                                    first_non_empty_line(&notice.text).to_string(),
                                    Some(notice.text.as_str()),
                                    STATUS_ERROR,
                                )
                            } else if let Some(err) = self.engine.last_error() {
                                (
                                    first_non_empty_line(err).to_string(),
                                    Some(err),
                                    STATUS_ERROR,
                                )
                            } else if let Some(notice) = &self.move_notice {
                                (notice.clone(), None, STATUS_WARN)
                            } else if let Some(notice) = &self.file_notice {
                                (notice.text.clone(), None, STATUS_OK)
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
                                self.render_eval_graph_card(ui, "eval_graph_wide", 136.0_f32);
                                ui.add_space(8.0);
                                self.render_branch_tree_card(ui, "branch_tree_wide", 170.0_f32);
                                ui.add_space(8.0);
                                // LayoutMode::Wide
                                self.render_comment_card(ui, "comment_wide", 110.0_f32);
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

                                    self.render_eval_graph_card(
                                        left,
                                        "eval_graph_compact",
                                        88.0_f32,
                                    );
                                    right.add_space(8.0);
                                    self.render_branch_tree_card(
                                        right,
                                        "branch_tree_compact",
                                        84.0_f32,
                                    );
                                    // Keep the existing left or right column in compact mode.
                                    self.render_comment_card(left, "comment_compact", 72.0_f32);
                                });
                                ui.add_space(8.0);
                            });
                    });
            }
        }
    }

    fn render_game_info_card(&self, ui: &mut egui::Ui) {
        let lang = self.language;
        let s = lang.strings();
        let info = &self.tree.info;
        let black_name = info.player_black.as_deref().unwrap_or(s.black);
        let white_name = info.player_white.as_deref().unwrap_or(s.white);
        let depth = self.tree.get(self.tree.current()).map_or(0, |n| n.depth);
        let (next_player, black_caps, white_caps) = match &self.position {
            Some(pos) => (
                Some(pos.next_player()),
                pos.captures_black(),
                pos.captures_white(),
            ),
            None => (None, 0, 0),
        };
        let rules_key = info.rules.to_string();

        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.strong(s.game_info_title);
            ui.add_space(6.0);
            render_player_row(ui, "●", black_name, &lang.captures_label(black_caps));
            render_player_row(ui, "○", white_name, &lang.captures_label(white_caps));
            ui.separator();
            ui.label(lang.move_turn_label(depth, next_player));
            ui.colored_label(
                MUTED_TEXT,
                lang.board_meta_label(info.board_x, info.board_y, &rules_key, info.komi),
            );
            if info.handicap >= 2 {
                ui.colored_label(MUTED_TEXT, lang.handicap_label(info.handicap));
            }
            if let Some(result) = &info.result {
                ui.colored_label(MUTED_TEXT, lang.result_label(result));
            }
            ui.separator();
            self.render_analysis_summary(ui, info.board_x, info.board_y);
        });
    }

    fn render_nav_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.language;
        let s = lang.strings();
        let nav = NavState::from_tree(&self.tree);
        let can_play = self.position.is_some();
        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                if nav_button(ui, "|<", nav.can_go_back, s.nav_start_tooltip) {
                    self.navigate(NavAction::GoToRoot, ui.ctx());
                }
                if nav_button(ui, "<", nav.can_go_back, s.nav_prev_tooltip) {
                    self.navigate(NavAction::StepBack(1), ui.ctx());
                }
                if nav_button(ui, ">", nav.can_go_forward, s.nav_next_tooltip) {
                    self.navigate(NavAction::StepForward(1), ui.ctx());
                }
                if nav_button(ui, ">|", nav.can_go_forward, s.nav_end_tooltip) {
                    self.navigate(NavAction::GoToEnd, ui.ctx());
                }
                ui.separator();
                if nav_button(ui, s.pass, can_play, s.pass_tooltip) {
                    self.try_play_move(Move::Pass, ui.ctx());
                }
            });

            if nav.sibling_branch.is_some() || nav.child_count > 1 {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if let Some((index, total)) = nav.sibling_branch {
                        if nav_button(ui, "↑", index > 1, s.nav_prev_sibling_tooltip) {
                            self.navigate(NavAction::SwitchSibling(-1), ui.ctx());
                        }
                        if nav_button(ui, "↓", index < total, s.nav_next_sibling_tooltip) {
                            self.navigate(NavAction::SwitchSibling(1), ui.ctx());
                        }
                        ui.colored_label(MUTED_TEXT, lang.nav_sibling_label(index, total));
                    }
                    if nav.child_count > 1 {
                        if nav.sibling_branch.is_some() {
                            ui.separator();
                        }
                        ui.colored_label(MUTED_TEXT, lang.nav_continuations_label(nav.child_count));
                    }
                });
            }
        });
    }

    fn render_board_area(&mut self, ctx: &egui::Context) {
        let lang = self.language;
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

                let hovered_point = response
                    .hover_pos()
                    .and_then(|pos| geom.and_then(|g| g.hit_test(pos)));

                let current_analysis = self
                    .show_hints
                    .then(|| self.engine.analysis_for(&self.tree, self.tree.current()))
                    .flatten();
                let markers = match (&self.position, current_analysis) {
                    (Some(position), Some(update)) => {
                        analysis_overlay::collect_candidate_markers(position, update)
                    }
                    _ => Vec::new(),
                };
                let perspective = self.graph_view.perspective;
                let pv_preview = match (&self.position, current_analysis, hovered_point) {
                    (Some(position), Some(update), Some(point)) => {
                        analysis_overlay::find_marker(&markers, point).and_then(|marker| {
                            analysis_overlay::build_pv_preview(
                                position,
                                update,
                                marker,
                                perspective,
                                lang,
                            )
                        })
                    }
                    _ => None,
                };

                let new_pv_notice = pv_preview
                    .as_ref()
                    .map(|preview| preview.status_summary.clone());
                if self.pv_notice != new_pv_notice {
                    self.pv_notice = new_pv_notice;
                    // The status bar was already rendered this frame; repaint once when the hovered PV changes, then return to idle.
                    ctx.request_repaint();
                }

                let hover = if pv_preview.is_some() {
                    None
                } else {
                    hovered_point
                        .and_then(|point| build_hover_preview(self.position.as_ref()?, point))
                };
                if pv_preview.is_some() {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                } else if let Some(preview) = hover {
                    let icon = if preview.legal {
                        egui::CursorIcon::PointingHand
                    } else {
                        egui::CursorIcon::NotAllowed
                    };
                    ctx.set_cursor_icon(icon);
                }

                let painter = ui.painter_at(canvas_rect);
                if let Some(position) = &self.position {
                    if let Some(preview) = &pv_preview {
                        let preview_board = preview.position.board();
                        let params = BoardRenderParams {
                            width: preview_board.width(),
                            height: preview_board.height(),
                            last_move: None,
                            show_coords: self.show_coords,
                            hover: None,
                        };
                        board_view::paint_board(&painter, board_rect, params, |point| {
                            if preview.contains_stone(point) {
                                None
                            } else {
                                preview_board.get(point).ok().flatten()
                            }
                        });
                        board_view::with_snapped_board(
                            &painter,
                            board_rect,
                            preview_board.width(),
                            preview_board.height(),
                            |g, pos_of| {
                                analysis_overlay::paint_pv_preview(&painter, g, pos_of, preview);
                            },
                        );
                    } else {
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
                        if !markers.is_empty() {
                            board_view::with_snapped_board(
                                &painter,
                                board_rect,
                                board.width(),
                                board.height(),
                                |g, pos_of| {
                                    analysis_overlay::paint_candidate_markers(
                                        &painter, g, pos_of, &markers,
                                    );
                                },
                            );
                        }
                    }
                } else {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(canvas_rect), |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.colored_label(STATUS_ERROR, lang.strings().board_replay_failed);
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
            if let Some(notice) =
                format_illegal_move(&err, info.board_x, info.board_y, self.language)
            {
                self.move_notice = Some(notice);
                ctx.request_repaint();
            }
            return;
        }

        let parent_id = self.tree.current();
        let prev_child_count = self
            .tree
            .get(parent_id)
            .map_or(0, |node| node.children.len());
        self.tree.play_or_select(color, mv);
        let added_new_node = self
            .tree
            .get(parent_id)
            .is_some_and(|node| node.children.len() != prev_child_count);
        if added_new_node {
            self.tree_view.invalidate();
            self.mark_dirty(ctx);
        }
        self.file_notice = None;
        let (position, position_error) = replay_current(&self.tree);
        self.position = position;
        self.position_error = position_error;
        self.move_notice = match mv {
            Move::Pass => Some(self.language.pass_notice(color)),
            Move::Play(_) => None,
        };
        self.engine.on_current_node_changed(
            &self.tree,
            self.position.as_ref(),
            self.config.default_visits,
            ctx,
        );
        // The sidebar and status bar were already rendered this frame; repaint once to update the move, captures, and status before returning to idle.
        ctx.request_repaint();
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        if self.pending_action.is_some() || ctx.wants_keyboard_input() {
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
                    if self.config.has_engine_paths() {
                        self.engine.toggle_analysis(
                            &self.config,
                            &self.tree,
                            self.position.as_ref(),
                            ctx,
                        );
                    } else {
                        self.move_notice =
                            Some(self.language.engine_paths_missing_hint(&self.config_path));
                        ctx.request_repaint();
                    }
                }
            }
        }
    }

    fn navigate(&mut self, action: NavAction, ctx: &egui::Context) -> bool {
        if !navigation::apply_nav_action(&mut self.tree, action) {
            return false;
        }
        self.sync_after_cursor_change(ctx);
        true
    }

    fn select_node(&mut self, node_id: NodeId, ctx: &egui::Context) {
        if self.tree.current() == node_id || !self.tree.set_current(node_id) {
            return;
        }
        self.sync_after_cursor_change(ctx);
    }

    fn sync_after_cursor_change(&mut self, ctx: &egui::Context) {
        let (position, position_error) = replay_current(&self.tree);
        self.position = position;
        self.position_error = position_error;
        // Clear the notice when leaving a pass node and restore it when returning, avoiding confusion when no move marker is shown.
        self.move_notice = current_pass_notice(&self.tree, self.language);
        self.pv_notice = None;
        self.file_notice = None;
        self.engine.on_current_node_changed(
            &self.tree,
            self.position.as_ref(),
            self.config.default_visits,
            ctx,
        );
        ctx.request_repaint();
    }

    fn render_analysis_summary(&self, ui: &mut egui::Ui, board_x: u8, board_y: u8) {
        let lang = self.language;
        let s = lang.strings();
        let current_id = self.tree.current();
        if let Some(update) = self.engine.analysis_for(&self.tree, current_id) {
            let root = &update.root;
            let perspective = self.graph_view.perspective;
            ui.label(graph_view::format_eval_brief(
                root.black_winrate,
                root.black_score_lead,
                perspective,
                lang,
            ));
            ui.add_space(2.0_f32);
            render_winrate_bar(ui, root.black_winrate, perspective);
            ui.add_space(2.0_f32);

            let best = update.moves.first().map(|cand| match cand.mv {
                Move::Pass => s.pass.to_owned(),
                Move::Play(_) => engine::format_move(cand.mv, board_x, board_y),
            });
            ui.colored_label(
                MUTED_TEXT,
                lang.analysis_visits_best_line(
                    root.visits,
                    update.is_during_search,
                    best.as_deref(),
                ),
            );
            return;
        }

        let (hint, color) = match self.engine.status() {
            EngineStatus::Analyzing { node_id } if node_id == current_id => {
                (s.analysis_hint_analyzing, STATUS_READY_HINT)
            }
            EngineStatus::Starting => (s.analysis_hint_starting, STATUS_READY_HINT),
            EngineStatus::Error => (s.analysis_hint_error, STATUS_ERROR),
            EngineStatus::Unconfigured => (s.analysis_hint_unconfigured, MUTED_TEXT),
            _ => (s.analysis_hint_idle, MUTED_TEXT),
        };
        ui.colored_label(color, hint);
    }

    fn render_branch_tree_card(&mut self, ui: &mut egui::Ui, id_salt: &str, body_height: f32) {
        let lang = self.language;
        let perspective = self.graph_view.perspective;
        let mut clicked = None;
        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let tree = &self.tree;
            let engine = &self.engine;
            clicked = self.tree_view.show(
                ui,
                id_salt,
                body_height,
                tree,
                perspective,
                lang,
                |node_id| engine.analysis_for(tree, node_id),
            );
        });
        if let Some(node_id) = clicked {
            self.select_node(node_id, ui.ctx());
        }
    }

    fn render_eval_graph_card(&mut self, ui: &mut egui::Ui, id_salt: &str, body_height: f32) {
        let lang = self.language;
        let prev_perspective = self.graph_view.perspective;
        let mut clicked = None;
        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let tree = &self.tree;
            let engine = &self.engine;
            clicked = self
                .graph_view
                .show(ui, id_salt, body_height, tree, lang, |node_id| {
                    engine.analysis_for(tree, node_id)
                });
        });
        if self.graph_view.perspective != prev_perspective {
            // The game info card was already rendered this frame; repaint once to update the perspective label and win-rate bar, then return to idle.
            ui.ctx().request_repaint();
        }
        if let Some(node_id) = clicked {
            self.select_node(node_id, ui.ctx());
        }
    }

    pub fn open_sgf_path(&mut self, path: PathBuf, ctx: &egui::Context) {
        match sgf_io::read_sgf_file(&path, self.language) {
            Ok(loaded) => {
                let name = sgf_io::display_file_name(&path);
                let text =
                    self.language
                        .sgf_opened_notice(&name, loaded.game_count, loaded.node_count);
                tracing::info!(
                    path = %path.display(),
                    games = loaded.game_count,
                    nodes = loaded.node_count,
                    "Loaded SGF game"
                );
                self.install_tree(loaded.tree, Some(path), Some(FileNotice::ok(text)), ctx);
                self.engine.start_mainline_analysis(
                    &self.config,
                    &self.tree,
                    self.position.as_ref(),
                    ctx,
                );
            }
            Err(err) => {
                tracing::warn!(path = %path.display(), "{err}");
                self.file_notice = Some(FileNotice::error(err));
                ctx.request_repaint();
            }
        }
    }

    fn open_sgf_dialog(&mut self, ctx: &egui::Context) {
        let initial_dir =
            sgf_io::initial_dialog_dir(self.current_file.as_deref(), self.last_sgf_dir.as_deref());
        if let Some(path) = sgf_io::pick_open_path(initial_dir.as_deref(), self.language) {
            self.open_sgf_path(path, ctx);
        }
    }

    fn save_current_sgf(&mut self, ctx: &egui::Context) -> bool {
        if let Some(path) = self.current_file.clone() {
            self.save_sgf_to_path(path, ctx)
        } else {
            self.save_sgf_as(ctx)
        }
    }

    fn save_sgf_as(&mut self, ctx: &egui::Context) -> bool {
        let initial_dir =
            sgf_io::initial_dialog_dir(self.current_file.as_deref(), self.last_sgf_dir.as_deref());
        let default_name =
            sgf_io::default_save_filename(&self.tree.info, self.current_file.as_deref());
        let Some(path) =
            sgf_io::pick_save_path(initial_dir.as_deref(), &default_name, self.language)
        else {
            return false;
        };
        self.save_sgf_to_path(path, ctx)
    }

    fn save_sgf_to_path(&mut self, path: PathBuf, ctx: &egui::Context) -> bool {
        let path = sgf_io::ensure_sgf_extension(path);
        match sgf_io::write_sgf_file(&path, &self.tree, self.language) {
            Ok(()) => {
                let name = sgf_io::display_file_name(&path);
                tracing::info!(path = %path.display(), "Saved SGF game");
                if let Some(dir) = sgf_io::non_empty_parent(&path) {
                    self.last_sgf_dir = Some(dir.to_path_buf());
                }
                self.current_file = Some(path);
                self.is_dirty = false;
                self.file_notice = Some(FileNotice::ok(self.language.file_saved_notice(&name)));
                self.sync_window_title(ctx);
                ctx.request_repaint();
                true
            }
            Err(err) => {
                tracing::error!(path = %path.display(), "{err}");
                self.file_notice = Some(FileNotice::error(err));
                ctx.request_repaint();
                false
            }
        }
    }

    fn request_action(&mut self, action: PendingAction, ctx: &egui::Context) {
        if self.is_dirty {
            self.pending_action = Some(action);
            ctx.request_repaint();
        } else {
            self.execute_pending_action(action, ctx);
        }
    }

    fn execute_pending_action(&mut self, action: PendingAction, ctx: &egui::Context) {
        match action {
            PendingAction::NewBoard(size) => self.reset_board(size, ctx),
            PendingAction::OpenDialog => self.open_sgf_dialog(ctx),
            PendingAction::OpenPath(path) => self.open_sgf_path(path, ctx),
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped_path = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .find_map(|file| file.path.clone())
        });
        if let Some(path) = dropped_path {
            self.request_action(PendingAction::OpenPath(path), ctx);
        }
    }

    fn handle_file_shortcuts(&mut self, ctx: &egui::Context) {
        if self.pending_action.is_some() || ctx.wants_keyboard_input() {
            return;
        }
        let Some(shortcut) = ctx.input_mut(sgf_io::take_file_shortcut) else {
            return;
        };
        match shortcut {
            FileShortcut::Open => self.request_action(PendingAction::OpenDialog, ctx),
            FileShortcut::Save => {
                self.save_current_sgf(ctx);
            }
            FileShortcut::SaveAs => {
                self.save_sgf_as(ctx);
            }
        }
    }

    fn mark_dirty(&mut self, ctx: &egui::Context) {
        if !self.is_dirty {
            self.is_dirty = true;
            self.sync_window_title(ctx);
        }
    }

    fn sync_window_title(&self, ctx: &egui::Context) {
        let title = sgf_io::format_window_title(
            "KaTrain-rs",
            self.current_file.as_deref(),
            self.is_dirty,
            self.language,
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    }

    fn render_unsaved_dialog(&mut self, ctx: &egui::Context) {
        if self.pending_action.is_none() {
            return;
        }
        let lang = self.language;
        let s = lang.strings();
        let target_name = self
            .current_file
            .as_deref()
            .map(sgf_io::display_file_name)
            .unwrap_or_else(|| s.unsaved_untitled_game.to_string());
        let mut choice = None;
        egui::Window::new(s.unsaved_title)
            .id(egui::Id::new("unsaved_changes_dialog"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(lang.unsaved_prompt(&target_name));
                ui.add_space(10.0_f32);
                ui.horizontal(|ui| {
                    if ui.button(s.unsaved_save).clicked() {
                        choice = Some(0_u8);
                    }
                    if ui.button(s.unsaved_discard).clicked() {
                        choice = Some(1_u8);
                    }
                    if ui.button(s.unsaved_cancel).clicked() {
                        choice = Some(2_u8);
                    }
                });
            });
        if let Some(code) = choice
            && let Some(action) = self.pending_action.take()
        {
            match code {
                0 => {
                    if self.save_current_sgf(ctx) {
                        self.execute_pending_action(action, ctx);
                    }
                }
                1 => self.execute_pending_action(action, ctx),
                _ => {}
            }
        }
    }

    fn render_comment_card(&self, ui: &mut egui::Ui, id_salt: &str, max_height: f32) {
        let s = self.language.strings();
        let comment = self
            .tree
            .get(self.tree.current())
            .map(|node| node.comment.trim())
            .unwrap_or("");
        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.strong(s.comment_title);
            ui.add_space(2.0_f32);
            ScrollArea::vertical()
                .id_salt(id_salt)
                .max_height(max_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if comment.is_empty() {
                        ui.colored_label(MUTED_TEXT, s.comment_empty);
                    } else {
                        ui.add(Label::new(comment).wrap());
                    }
                });
        });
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
            self.config.batch_visits,
        );
        self.handle_dropped_files(ctx);
        self.handle_file_shortcuts(ctx);
        self.handle_keyboard_shortcuts(ctx);
        self.render_top_bar(ctx);
        self.render_status_bar(ctx);

        let metrics = compute_layout(ctx.available_rect().size());
        self.last_mode = metrics.mode;
        self.render_sidebar(ctx, metrics);
        self.render_board_area(ctx);
        self.render_unsaved_dialog(ctx);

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
        Err(err) => (None, Some(err.to_string())),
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

fn render_player_row(ui: &mut egui::Ui, marker: &str, name: &str, captures_text: &str) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.colored_label(MUTED_TEXT, captures_text);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(format!("{marker} {name}")).truncate());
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

fn format_illegal_move(
    err: &CoreError,
    board_x: u8,
    board_y: u8,
    lang: Language,
) -> Option<String> {
    let coord = |p: Point| {
        p.to_gtp(board_x, board_y)
            .unwrap_or_else(|_| format!("({}, {})", p.x, p.y))
    };
    match *err {
        CoreError::PointOccupied { .. } | CoreError::OutOfBounds { .. } => None,
        CoreError::Suicide { point } => Some(lang.illegal_suicide_notice(&coord(point))),
        CoreError::KoViolation { point } => Some(lang.illegal_ko_notice(&coord(point))),
        _ => Some(lang.illegal_move_other_notice(&err.to_string())),
    }
}

fn nav_button(ui: &mut egui::Ui, label: &str, enabled: bool, tooltip: &str) -> bool {
    ui.add_enabled(enabled, egui::Button::new(label))
        .on_hover_text(tooltip)
        .on_disabled_hover_text(tooltip)
        .clicked()
}

fn current_pass_notice(tree: &GameTree, lang: Language) -> Option<String> {
    match tree.get(tree.current())?.play {
        Some((color, Move::Pass)) => Some(lang.pass_notice(color)),
        _ => None,
    }
}

const fn engine_status_badge(
    status: EngineStatus,
    auto_analyze: bool,
    lang: Language,
) -> (&'static str, Color32) {
    let s = lang.strings();
    match status {
        EngineStatus::Unconfigured => (s.engine_unconfigured, STATUS_WARN),
        EngineStatus::Stopped => (s.engine_stopped, MUTED_TEXT),
        EngineStatus::Starting => (s.engine_starting, STATUS_READY_HINT),
        EngineStatus::Ready if auto_analyze => (s.engine_ready, STATUS_OK),
        EngineStatus::Ready => (s.engine_paused, STATUS_READY_HINT),
        EngineStatus::Analyzing { .. } => (s.engine_analyzing, STATUS_OK),
        EngineStatus::Error => (s.engine_error, STATUS_ERROR),
    }
}

fn first_non_empty_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_else(|| text.trim())
}

fn render_winrate_bar(ui: &mut egui::Ui, black_winrate: f64, perspective: Color) {
    let left_ratio = graph_view::side_winrate(black_winrate, perspective);
    let (left_fill, right_fill) = match perspective {
        Color::Black => (
            Color32::from_rgb(28, 30, 36),
            Color32::from_rgb(228, 226, 220),
        ),
        Color::White => (
            Color32::from_rgb(228, 226, 220),
            Color32::from_rgb(28, 30, 36),
        ),
    };
    let ratio = if left_ratio.is_finite() {
        (left_ratio as f32).clamp(0.0_f32, 1.0_f32)
    } else {
        0.0_f32
    };
    let width = ui.available_width().max(0.0_f32);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 6.0_f32), Sense::hover());
    let painter = ui.painter();
    let rounding = CornerRadius::same(3);
    painter.rect_filled(rect, rounding, right_fill);
    let left_width = rect.width() * ratio;
    if left_width > 0.0_f32 {
        let left_rect = egui::Rect::from_min_size(rect.min, Vec2::new(left_width, rect.height()));
        painter.rect_filled(left_rect, rounding, left_fill);
    }
    painter.rect_stroke(
        rect,
        rounding,
        Stroke::new(0.8_f32, BORDER_COLOR),
        egui::StrokeKind::Inside,
    );
}
