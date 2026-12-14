use crate::config::AppConfig;
use go_core::{Color, GameNode, GameTree, Move, NodeId, Point, Position};
use katago_client::{
    AnalysisUpdate, AnalyzeRequest, EngineClient, EngineClientConfig, EngineEvent,
    KataGoLaunchConfig,
};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::TryRecvError;
use std::thread;

/// Maximum number of concurrent background mainline queries kept in flight.
const BATCH_IN_FLIGHT_LIMIT: usize = 8;

/// Interval in seconds for streaming intermediate search results.
const STREAM_REPORT_INTERVAL_SECS: f64 = 0.25_f64;

/// Pack `(tree_generation, node_revision)` into a monotonically increasing `u64` for `katago-client`,
/// preventing stale responses from a replaced or reopened game from matching `NodeId(0), rev=0` without changing the client contract.
const NODE_REVISION_BITS: u32 = 40;
const NODE_REVISION_MASK: u64 = (1_u64 << NODE_REVISION_BITS) - 1;
const TREE_GENERATION_MASK: u64 = (1_u64 << (64 - NODE_REVISION_BITS)) - 1;

/// KataGo engine session state visible to the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineStatus {
    Unconfigured,
    Stopped,
    Starting,
    Ready,
    Analyzing { node_id: NodeId },
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveRequest {
    node_id: NodeId,
    wire_revision: u64,
    target_visits: u32,
}

#[derive(Debug, Clone)]
struct CachedAnalysis {
    target_visits: u32,
    update: AnalysisUpdate,
}

/// Analysis request built from `GameTree` and the current replayed position, with an optional compatibility warning.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltAnalyzeRequest {
    pub request: AnalyzeRequest,
    pub warning: Option<String>,
}

/// Manages the `EngineClient` lifecycle and analysis results cached by `NodeId`.
///
/// Keeps the `go-core` game tree free of engine state; all `EngineClient` sends and receives are non-blocking.
/// Blocking cleanup via `shutdown_blocking` is only performed when the application exits (`on_exit`).
pub struct EngineController {
    configured: bool,
    client: Option<EngineClient>,
    engine_ready: bool,
    auto_analyze: bool,
    status: EngineStatus,
    last_error: Option<String>,
    tree_generation: u64,
    active_request: Option<ActiveRequest>,
    analyses: HashMap<NodeId, CachedAnalysis>,
    batch_queue: VecDeque<NodeId>,
    in_flight_batch: Vec<ActiveRequest>,
    batch_total: usize,
}

impl EngineController {
    pub fn new(configured: bool) -> Self {
        Self {
            configured,
            client: None,
            engine_ready: false,
            auto_analyze: false,
            status: idle_status_for(configured),
            last_error: None,
            tree_generation: 1,
            active_request: None,
            analyses: HashMap::new(),
            batch_queue: VecDeque::new(),
            in_flight_batch: Vec::new(),
            batch_total: 0,
        }
    }

    pub const fn status(&self) -> EngineStatus {
        self.status
    }

    pub const fn is_auto_analyze(&self) -> bool {
        self.auto_analyze
    }

    pub const fn is_running(&self) -> bool {
        self.client.is_some()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Read the cached analysis for the specified live node if its revision matches (always **Black's perspective**).
    pub fn analysis_for(&self, tree: &GameTree, node_id: NodeId) -> Option<&AnalysisUpdate> {
        let live = tree.get(node_id)?;
        let cached = self.analyses.get(&node_id)?;
        (cached.update.node_revision == live.revision).then_some(&cached.update)
    }

    /// Toggle automatic analysis: start the background engine lazily, and send only `CancelAll` when paused so the process stays warm.
    pub fn toggle_analysis(
        &mut self,
        config: &AppConfig,
        tree: &GameTree,
        position: Option<&Position>,
        ctx: &egui::Context,
    ) {
        self.configured = config.has_engine_paths();

        if self.auto_analyze {
            self.clear_batch();
            self.auto_analyze = false;
            self.active_request = None;
            self.send_cancel_all();
            if self.client.is_some() {
                self.status = if self.engine_ready {
                    EngineStatus::Ready
                } else {
                    EngineStatus::Starting
                };
            }
            ctx.request_repaint();
            return;
        }

        if !self.configured {
            self.status = EngineStatus::Unconfigured;
            self.last_error = Some(
                "Set katago_path, model_path, and config_path in config.toml first".to_string(),
            );
            ctx.request_repaint();
            return;
        }

        self.last_error = None;
        if self.client.is_none() {
            let launch = KataGoLaunchConfig::new(
                &config.katago_path,
                &config.model_path,
                &config.config_path,
            )
            .with_extra_args(config.extra_args.clone());
            let client_cfg = EngineClientConfig::new(launch)
                .with_report_during_search_every(STREAM_REPORT_INTERVAL_SECS);

            let repaint_ctx = ctx.clone();
            match EngineClient::spawn_with_notifier(client_cfg, move || {
                repaint_ctx.request_repaint();
            }) {
                Ok(client) => {
                    self.client = Some(client);
                    self.engine_ready = false;
                    self.auto_analyze = true;
                    self.active_request = None;
                    self.status = EngineStatus::Starting;
                }
                Err(err) => {
                    tracing::error!("Failed to start KataGo: {err}");
                    self.auto_analyze = false;
                    self.engine_ready = false;
                    self.active_request = None;
                    self.status = EngineStatus::Error;
                    self.last_error = Some(err.to_string());
                }
            }
            ctx.request_repaint();
            return;
        }

        self.auto_analyze = true;
        if self.engine_ready {
            self.sync_current_node(tree, position, config.default_visits);
        } else {
            self.status = EngineStatus::Starting;
        }
        ctx.request_repaint();
    }

    /// Stop the background KataGo process; perform cleanup on a short-lived thread to avoid blocking UI rendering.
    pub fn stop_engine_async(&mut self, ctx: &egui::Context) {
        self.clear_batch();
        self.auto_analyze = false;
        self.engine_ready = false;
        self.active_request = None;
        self.detach_client_async();
        self.status = idle_status_for(self.configured);
        ctx.request_repaint();
    }

    /// Synchronize the analysis target after navigation or a move; the `katago-client` scheduler applies 80 ms debouncing and preemption.
    pub fn on_current_node_changed(
        &mut self,
        tree: &GameTree,
        position: Option<&Position>,
        default_visits: u32,
        ctx: &egui::Context,
    ) {
        if !self.auto_analyze || !self.engine_ready || self.client.is_none() {
            return;
        }
        self.sync_current_node(tree, position, default_visits);
        ctx.request_repaint();
    }

    /// Clear the local cache, advance the generation watermark, and cancel in-flight queries when changing board size or loading a new game.
    pub fn on_tree_replaced(
        &mut self,
        tree: &GameTree,
        position: Option<&Position>,
        default_visits: u32,
        ctx: &egui::Context,
    ) {
        self.reset_for_new_tree();
        if self.client.is_some() {
            self.send_cancel_all();
            if self.client.is_some() {
                if self.auto_analyze && self.engine_ready {
                    self.sync_current_node(tree, position, default_visits);
                } else if self.engine_ready {
                    self.status = EngineStatus::Ready;
                }
            }
        }
        ctx.request_repaint();
    }

    /// Called at the start of each frame to drain all `EngineEvent`s from the background thread without blocking (no polling).
    pub fn poll_events(
        &mut self,
        tree: &GameTree,
        position: Option<&Position>,
        default_visits: u32,
        batch_visits: u32,
    ) {
        let mut events = Vec::new();
        let mut disconnected = false;

        if let Some(client) = &self.client {
            loop {
                match client.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        let mut became_ready = false;
        for event in events {
            if self.handle_event(tree, event, default_visits) {
                became_ready = true;
            }
        }

        if disconnected && self.client.is_some() {
            self.mark_channel_closed("KataGo event channel disconnected unexpectedly");
            return;
        }

        if became_ready && self.auto_analyze && self.client.is_some() {
            self.sync_current_node(tree, position, default_visits);
        }

        if became_ready && self.auto_analyze && self.client.is_some() {
            self.sync_current_node(tree, position, default_visits);
        }
        if self.auto_analyze
            && self.engine_ready
            && self.client.is_some()
            && self.active_request.is_none()
        {
            self.pump_batch_queue(tree, batch_visits);
        }
    }

    /// Called by the application-exit hook (`eframe::App::on_exit`): send `Shutdown` and wait for the child process to be reaped.
    pub fn shutdown_blocking(&mut self) {
        self.clear_batch();
        self.auto_analyze = false;
        self.engine_ready = false;
        self.active_request = None;
        if let Some(client) = self.client.take() {
            client.shutdown();
        }
        self.status = idle_status_for(self.configured);
    }

    fn reset_for_new_tree(&mut self) {
        self.clear_batch();
        self.analyses.clear();
        self.active_request = None;
        self.tree_generation = (self.tree_generation.wrapping_add(1) & TREE_GENERATION_MASK).max(1);
    }

    fn sync_current_node(
        &mut self,
        tree: &GameTree,
        position: Option<&Position>,
        default_visits: u32,
    ) {
        let target_visits = default_visits.max(1);
        let current_id = tree.current();
        let (Some(pos), Some(node)) = (position, tree.get(current_id)) else {
            self.cancel_active_if_needed();
            if self.engine_ready && self.client.is_some() {
                self.status = self.current_analyzing_status();
            }
            return;
        };

        let wire_revision = encode_wire_revision(self.tree_generation, node.revision);
        if self.active_request
            == Some(ActiveRequest {
                node_id: current_id,
                wire_revision,
                target_visits,
            })
        {
            return;
        }

        if self.has_completed_cache(current_id, node.revision, target_visits) {
            self.cancel_active_if_needed();
            if self.engine_ready && self.client.is_some() {
                self.status = EngineStatus::Ready;
            }
            return;
        }

        let built = match build_analyze_request(tree, current_id, pos, target_visits, wire_revision)
        {
            Ok(built) => built,
            Err(reason) => {
                tracing::warn!("{reason}");
                self.cancel_active_if_needed();
                if self.engine_ready && self.client.is_some() {
                    self.status = EngineStatus::Ready;
                }
                return;
            }
        };

        if let Some(warning) = built.warning {
            tracing::warn!(node_id = current_id.0, "{warning}");
        }

        let send_failed = self
            .client
            .as_ref()
            .is_some_and(|client| client.analyze_node(built.request).is_err());
        if send_failed {
            self.mark_channel_closed(
                "Failed to send analysis request to KataGo: background channel is closed",
            );
            return;
        }

        self.last_error = None;
        self.requeue_batch_node(current_id);
        self.active_request = Some(ActiveRequest {
            node_id: current_id,
            wire_revision,
            target_visits,
        });
        self.status = EngineStatus::Analyzing {
            node_id: current_id,
        };
    }

    fn handle_event(
        &mut self,
        tree: &GameTree,
        event: EngineEvent,
        fallback_target_visits: u32,
    ) -> bool {
        match event {
            EngineEvent::Ready => {
                self.engine_ready = true;
                self.last_error = None;
                self.status = EngineStatus::Ready;
                true
            }
            EngineEvent::Update(update) => {
                self.accept_update(tree, update, fallback_target_visits);
                false
            }
            EngineEvent::Error(message) => {
                tracing::warn!("KataGo event error: {message}");
                if self.engine_ready && !self.in_flight_batch.is_empty() {
                    self.send_cancel_all();
                }
                self.clear_batch();
                self.last_error = Some(message);
                self.active_request = None;
                self.status = if self.engine_ready {
                    EngineStatus::Ready
                } else {
                    EngineStatus::Error
                };
                false
            }
            EngineEvent::Exited { code } => {
                self.detach_client_async();
                let was_auto = self.auto_analyze;
                self.clear_batch();
                self.auto_analyze = false;
                self.engine_ready = false;
                self.active_request = None;
                if self.last_error.is_some() || (was_auto && code != Some(0)) {
                    self.status = EngineStatus::Error;
                    if self.last_error.is_none() {
                        self.last_error = Some(format!(
                            "KataGo process exited unexpectedly (code={code:?})"
                        ));
                    }
                } else {
                    self.status = idle_status_for(self.configured);
                }
                false
            }
        }
    }

    fn accept_update(
        &mut self,
        tree: &GameTree,
        mut update: AnalysisUpdate,
        fallback_target_visits: u32,
    ) -> bool {
        let Some(live_node) = tree.get(update.node_id) else {
            return false;
        };
        let expected_wire = encode_wire_revision(self.tree_generation, live_node.revision);
        if update.node_revision != expected_wire {
            return false;
        }
        if let Some(existing) = self.analyses.get(&update.node_id)
            && existing.update.node_revision == live_node.revision
        {
            if update.request_id < existing.update.request_id {
                return false;
            }
            if update.request_id == existing.update.request_id
                && (!existing.update.is_during_search
                    || (update.is_during_search
                        && update.root.visits < existing.update.root.visits))
            {
                return false;
            }
            // Do not overwrite a completed fast batch result with an earlier, lower-visit streaming snapshot.
            if update.is_during_search
                && !existing.update.is_during_search
                && update.root.visits < existing.update.root.visits
            {
                return false;
            }
        }

        let node_id = update.node_id;
        let finished = !update.is_during_search;
        let matches_active = self
            .active_request
            .is_some_and(|req| req.node_id == node_id && req.wire_revision == expected_wire);
        let batch_idx = self
            .in_flight_batch
            .iter()
            .position(|req| req.node_id == node_id && req.wire_revision == expected_wire);
        let target_visits = if matches_active {
            self.active_request
                .map_or(fallback_target_visits.max(1), |req| req.target_visits)
        } else if let Some(idx) = batch_idx {
            self.in_flight_batch[idx].target_visits
        } else {
            fallback_target_visits.max(1)
        };

        // Restore the actual `GameNode::revision` so internal generation encoding does not leak into views #21 / #23.
        update.node_revision = live_node.revision;
        self.analyses.insert(
            node_id,
            CachedAnalysis {
                target_visits,
                update,
            },
        );
        self.last_error = None;

        if finished {
            if matches_active {
                self.active_request = None;
            }
            if let Some(idx) = batch_idx {
                self.in_flight_batch.remove(idx);
            }
            if self.engine_ready {
                self.status = self.current_analyzing_status();
            }
        }
        true
    }

    fn has_completed_cache(&self, node_id: NodeId, node_revision: u64, target_visits: u32) -> bool {
        self.analyses.get(&node_id).is_some_and(|cached| {
            cached.update.node_revision == node_revision
                && !cached.update.is_during_search
                && cached.target_visits >= target_visits
        })
    }

    fn cancel_active_if_needed(&mut self) {
        let Some(active) = self.active_request.take() else {
            return;
        };
        let failed = self
            .client
            .as_ref()
            .is_some_and(|client| client.cancel_node(active.node_id).is_err());
        if failed {
            self.mark_channel_closed("Failed to cancel KataGo query: background channel is closed");
        }
    }

    fn send_cancel_all(&mut self) {
        let failed = self
            .client
            .as_ref()
            .is_some_and(|client| client.cancel_all().is_err());
        if failed {
            self.mark_channel_closed(
                "Failed to cancel all KataGo queries: background channel is closed",
            );
        }
    }

    fn mark_channel_closed(&mut self, message: &str) {
        self.clear_batch();
        self.detach_client_async();
        self.auto_analyze = false;
        self.engine_ready = false;
        self.active_request = None;
        self.status = EngineStatus::Error;
        if self.last_error.is_none() {
            self.last_error = Some(message.to_string());
        }
    }

    fn detach_client_async(&mut self) {
        let Some(client) = self.client.take() else {
            return;
        };
        let spawned = thread::Builder::new()
            .name("katago-shutdown".to_string())
            .spawn(move || {
                client.shutdown();
            });
        if let Err(err) = spawned {
            tracing::warn!(
                "Failed to create KataGo shutdown thread; falling back to synchronous cleanup: {err}"
            );
        }
    }

    fn pump_batch_queue(&mut self, tree: &GameTree, batch_visits: u32) {
        let target_visits = batch_visits.max(1);
        while self.in_flight_batch.len() < BATCH_IN_FLIGHT_LIMIT {
            let Some(node_id) = self.batch_queue.pop_front() else {
                break;
            };
            if self
                .in_flight_batch
                .iter()
                .any(|req| req.node_id == node_id)
            {
                continue;
            }
            let Some(node) = tree.get(node_id) else {
                continue;
            };
            if self.has_completed_cache(node_id, node.revision, target_visits) {
                continue;
            }
            let Ok(pos) = tree.position_at(node_id) else {
                continue;
            };
            let wire_revision = encode_wire_revision(self.tree_generation, node.revision);
            let Ok(built) =
                build_analyze_request(tree, node_id, &pos, target_visits, wire_revision)
            else {
                continue;
            };
            if let Some(warning) = built.warning {
                tracing::warn!(node_id = node_id.0, "{warning}");
            }
            let send_failed = self
                .client
                .as_ref()
                .is_some_and(|client| client.analyze_batch(built.request).is_err());
            if send_failed {
                self.mark_channel_closed("向 KataGo 发送批量分析请求失败，后台通道已关闭");
                return;
            }
            self.last_error = None;
            self.in_flight_batch.push(ActiveRequest {
                node_id,
                wire_revision,
                target_visits,
            });
        }
        if self.engine_ready {
            self.status = self.current_analyzing_status();
        }
    }

    /// Add the current game record's main line (following `children[0]` from the root node) to the background sequential analysis queue;
    /// if a path has been configured but automatic analysis has not yet been enabled, start the engine automatically.
    pub fn start_mainline_analysis(
        &mut self,
        config: &AppConfig,
        tree: &GameTree,
        position: Option<&Position>,
        ctx: &egui::Context,
    ) {
        self.configured = config.has_engine_paths();
        if !self.configured {
            return;
        }
        self.batch_queue = collect_mainline_nodes(tree);
        self.batch_total = self.batch_queue.len();
        if !self.auto_analyze {
            self.toggle_analysis(config, tree, position, ctx);
        }
        if self.auto_analyze
            && self.engine_ready
            && self.client.is_some()
            && self.active_request.is_none()
        {
            self.pump_batch_queue(tree, config.batch_visits);
        }
        ctx.request_repaint();
    }

    /// Returns `(completed, total)` node counts for the active background mainline batch scan.
    pub fn batch_progress(&self) -> Option<(usize, usize)> {
        let remaining = self.batch_queue.len() + self.in_flight_batch.len();
        if remaining == 0 {
            return None;
        }
        let total = self.batch_total.max(remaining);
        let completed = total.saturating_sub(remaining);
        Some((completed, total))
    }

    fn clear_batch(&mut self) {
        self.batch_queue.clear();
        self.in_flight_batch.clear();
        self.batch_total = 0;
    }

    /// Returns only the promoted node to the front of the batch queue because
    /// `QueryScheduler` keeps sibling in-flight batch queries alive via priority.
    fn requeue_batch_node(&mut self, node_id: NodeId) {
        if let Some(idx) = self
            .in_flight_batch
            .iter()
            .position(|req| req.node_id == node_id)
        {
            let req = self.in_flight_batch.remove(idx);
            if !self.batch_queue.contains(&req.node_id) {
                self.batch_queue.push_front(req.node_id);
            }
        }
    }

    fn current_analyzing_status(&self) -> EngineStatus {
        if let Some(active) = self.active_request {
            EngineStatus::Analyzing {
                node_id: active.node_id,
            }
        } else if let Some(batch) = self.in_flight_batch.first() {
            EngineStatus::Analyzing {
                node_id: batch.node_id,
            }
        } else {
            EngineStatus::Ready
        }
    }
}

/// Build an owned [`AnalyzeRequest`] along the path from the root.
///
/// - Regular games and handicap games with `AB` / `AW` only at the root retain the full `initial_stones + moves` history for ko and superko.
/// - If setup stones were edited below the root, use the current board snapshot as `initial_stones` to avoid sending a misaligned move sequence.
pub fn build_analyze_request(
    tree: &GameTree,
    node_id: NodeId,
    position: &Position,
    target_visits: u32,
    wire_revision: u64,
) -> Result<BuiltAnalyzeRequest, String> {
    let path = tree.path_from_root(node_id);
    if path.is_empty() {
        return Err(format!(
            "Failed to build analysis request: invalid node NodeId({})",
            node_id.0
        ));
    }

    let mut nodes: Vec<&GameNode> = Vec::with_capacity(path.len());
    for id in path {
        let Some(node) = tree.get(id) else {
            return Err(format!(
                "Failed to build analysis request: path node NodeId({}) does not exist",
                id.0
            ));
        };
        nodes.push(node);
    }

    let has_interior_setup = nodes
        .iter()
        .skip(1)
        .any(|node| !node.setup_black.is_empty() || !node.setup_white.is_empty());

    let (mut initial_stones, mut moves) = if has_interior_setup {
        (snapshot_board_stones(position), Vec::new())
    } else {
        let mut initial = Vec::new();
        if let Some(root) = nodes.first() {
            for &point in &root.setup_black {
                upsert_initial_stone(&mut initial, Color::Black, point);
            }
            for &point in &root.setup_white {
                upsert_initial_stone(&mut initial, Color::White, point);
            }
        }
        let mut history = Vec::with_capacity(nodes.len());
        for node in &nodes {
            if let Some(play) = node.play {
                history.push(play);
            }
        }
        (initial, history)
    };

    let next_player = position.next_player();
    if moves
        .last()
        .is_some_and(|(last_color, _)| last_color.opponent() != next_player)
    {
        initial_stones = snapshot_board_stones(position);
        moves.clear();
    }

    let initial_player = if moves.is_empty() {
        (next_player != Color::Black).then_some(next_player)
    } else {
        moves
            .first()
            .and_then(|(first_color, _)| (*first_color == Color::White).then_some(Color::White))
    };

    let info = &tree.info;
    Ok(BuiltAnalyzeRequest {
        request: AnalyzeRequest {
            node_id,
            node_revision: wire_revision,
            board_x: info.board_x,
            board_y: info.board_y,
            rules: info.rules,
            komi: info.komi,
            initial_stones,
            initial_player,
            moves,
            max_visits: Some(target_visits.max(1)),
            include_ownership: false,
        },
        warning: None,
    })
}

/// Format a move as GTP text (`Pass` is used for a pass).
pub fn format_move(mv: Move, board_x: u8, board_y: u8) -> String {
    match mv {
        Move::Play(point) => point
            .to_gtp(board_x, board_y)
            .unwrap_or_else(|_| format!("({}, {})", point.x, point.y)),
        Move::Pass => "Pass".to_string(),
    }
}

const fn idle_status_for(configured: bool) -> EngineStatus {
    if configured {
        EngineStatus::Stopped
    } else {
        EngineStatus::Unconfigured
    }
}

const fn encode_wire_revision(tree_generation: u64, node_revision: u64) -> u64 {
    ((tree_generation & TREE_GENERATION_MASK) << NODE_REVISION_BITS)
        | (node_revision & NODE_REVISION_MASK)
}

fn upsert_initial_stone(stones: &mut Vec<(Color, Point)>, color: Color, point: Point) {
    if let Some(entry) = stones.iter_mut().find(|(_, existing)| *existing == point) {
        entry.0 = color;
    } else {
        stones.push((color, point));
    }
}

fn snapshot_board_stones(position: &Position) -> Vec<(Color, Point)> {
    let board = position.board();
    let mut stones = Vec::new();
    for y in 0..board.height() {
        for x in 0..board.width() {
            let point = Point { x, y };
            if let Ok(Some(color)) = board.get(point) {
                stones.push((color, point));
            }
        }
    }
    stones
}

fn collect_mainline_nodes(tree: &GameTree) -> VecDeque<NodeId> {
    let mut nodes = Vec::new();
    let mut cursor = Some(tree.root());
    while let Some(node_id) = cursor {
        let Some(node) = tree.get(node_id) else {
            break;
        };
        nodes.push(node_id);
        cursor = node.children.first().copied();
    }
    nodes.into_iter().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use go_core::{GameInfo, Rules};
    use katago_client::{RequestId, RootAnalysis};

    fn make_update(
        request_id: u64,
        node_id: NodeId,
        wire_revision: u64,
        is_during_search: bool,
        visits: u32,
    ) -> AnalysisUpdate {
        AnalysisUpdate {
            request_id: RequestId(request_id),
            node_id,
            node_revision: wire_revision,
            is_during_search,
            root: RootAnalysis {
                current_player: Color::Black,
                visits,
                black_winrate: 0.56,
                black_score_lead: 1.4,
            },
            moves: Vec::new(),
        }
    }

    fn build_line_tree(moves: &[(Color, (u8, u8))]) -> (GameTree, Vec<NodeId>) {
        let mut tree = GameTree::new(GameInfo::default());
        let mut nodes = vec![tree.root()];
        for &(color, (x, y)) in moves {
            let id = tree.play_or_select(color, Move::Play(Point { x, y }));
            nodes.push(id);
        }
        (tree, nodes)
    }

    fn finish_active(
        ctrl: &mut EngineController,
        tree: &GameTree,
        request_id: u64,
        visits: u32,
    ) -> NodeId {
        let active = ctrl.active_request.expect("expected active focus request");
        assert!(ctrl.accept_update(
            tree,
            make_update(
                request_id,
                active.node_id,
                active.wire_revision,
                false,
                visits,
            ),
            active.target_visits,
        ));
        active.node_id
    }

    fn finish_batch(
        ctrl: &mut EngineController,
        tree: &GameTree,
        node_id: NodeId,
        request_id: u64,
        visits: u32,
    ) {
        let req = ctrl
            .in_flight_batch
            .iter()
            .copied()
            .find(|entry| entry.node_id == node_id)
            .expect("expected node to be in in_flight_batch");
        // Pass fallback_target_visits = 1 to verify accept_update uses the tracked batch target.
        assert!(ctrl.accept_update(
            tree,
            make_update(request_id, req.node_id, req.wire_revision, false, visits),
            1,
        ));
    }

    fn in_flight_ids(ctrl: &EngineController) -> Vec<NodeId> {
        ctrl.in_flight_batch.iter().map(|req| req.node_id).collect()
    }

    #[test]
    fn collect_mainline_nodes_follows_primary_branch_regardless_of_cursor() {
        let (mut tree, main) = build_line_tree(&[
            (Color::Black, (3, 3)),
            (Color::White, (15, 3)),
            (Color::Black, (3, 15)),
        ]);
        // 在第 1 手创建次分支并将游标留在分支内，仍应只收集主线（终局倒序）。
        assert!(tree.set_current(main[1]));
        let _variation = tree.play_or_select(Color::White, Move::Play(Point { x: 15, y: 15 }));

        let collected: Vec<NodeId> = collect_mainline_nodes(&tree).into_iter().collect();
        let expected: Vec<NodeId> = main.into_iter().rev().collect();
        assert_eq!(collected, expected);
    }

    #[test]
    fn manual_navigation_preserves_sibling_batch_and_upgrades_fast_cache() {
        let (mut tree, main) = build_line_tree(&[(Color::Black, (3, 3)), (Color::White, (15, 3))]);
        let mut ctrl = EngineController::new(true);
        ctrl.engine_ready = true;
        ctrl.auto_analyze = true;
        ctrl.batch_queue = collect_mainline_nodes(&tree);

        // Reverse mainline order ([main[2], main[1], main[0]]) starts at batch_visits = 80.
        ctrl.pump_batch_queue(&tree, 80);
        assert!(ctrl.batch_queue.is_empty());
        assert_eq!(in_flight_ids(&ctrl), vec![main[2], main[1], main[0]]);
        assert_eq!(ctrl.status(), EngineStatus::Analyzing { node_id: main[2] });

        // Focusing in-flight main[0] at default_visits = 500 requeues only main[0].
        assert!(tree.set_current(main[0]));
        let pos_0 = tree.current_position().unwrap();
        ctrl.sync_current_node(&tree, Some(&pos_0), 500);
        assert_eq!(in_flight_ids(&ctrl), vec![main[2], main[1]]);
        assert_eq!(
            ctrl.batch_queue.iter().copied().collect::<Vec<_>>(),
            vec![main[0]]
        );
        assert_eq!(ctrl.batch_progress(), Some((0, 3)));
        assert_eq!(ctrl.status(), EngineStatus::Analyzing { node_id: main[0] });

        // Sibling batch main[2] finishing while main[0] is focused preserves focus status.
        finish_batch(&mut ctrl, &tree, main[2], 1, 80);
        assert_eq!(in_flight_ids(&ctrl), vec![main[1]]);
        assert_eq!(ctrl.status(), EngineStatus::Analyzing { node_id: main[0] });
        let rev_2 = tree.get(main[2]).unwrap().revision;
        assert!(ctrl.has_completed_cache(main[2], rev_2, 80));
        assert!(!ctrl.has_completed_cache(main[2], rev_2, 500));

        // Finishing main[0] at 500 satisfies batch_visits = 80, so repumping skips it.
        assert_eq!(finish_active(&mut ctrl, &tree, 2, 500), main[0]);
        assert_eq!(ctrl.status(), EngineStatus::Analyzing { node_id: main[1] });
        ctrl.pump_batch_queue(&tree, 80);
        assert!(ctrl.batch_queue.is_empty());
        assert_eq!(in_flight_ids(&ctrl), vec![main[1]]);

        // Clicking fast-scanned main[2] refines it to 500 visits while keeping main[1] in flight.
        assert!(tree.set_current(main[2]));
        let pos_2 = tree.current_position().unwrap();
        ctrl.sync_current_node(&tree, Some(&pos_2), 500);
        assert_eq!(in_flight_ids(&ctrl), vec![main[1]]);
        let wire_2 = ctrl.active_request.unwrap().wire_revision;

        // Low-visit streaming snapshot must not downgrade the completed 80-visit cache.
        assert!(!ctrl.accept_update(&tree, make_update(3, main[2], wire_2, true, 30), 500));
        assert_eq!(ctrl.analysis_for(&tree, main[2]).unwrap().root.visits, 80);
        assert!(ctrl.accept_update(&tree, make_update(3, main[2], wire_2, true, 120), 500));
        assert_eq!(ctrl.analysis_for(&tree, main[2]).unwrap().root.visits, 120);
        assert_eq!(finish_active(&mut ctrl, &tree, 3, 500), main[2]);
        assert!(ctrl.has_completed_cache(main[2], rev_2, 500));

        // Navigating to main[0] (already cached at 500) leaves in-flight batch untouched.
        assert!(tree.set_current(main[0]));
        ctrl.sync_current_node(&tree, Some(&pos_0), 500);
        assert!(ctrl.active_request.is_none());
        assert_eq!(in_flight_ids(&ctrl), vec![main[1]]);

        finish_batch(&mut ctrl, &tree, main[1], 4, 80);
        ctrl.pump_batch_queue(&tree, 80);
        assert_eq!(ctrl.batch_progress(), None);
        assert!(ctrl.active_request.is_none());
        assert_eq!(ctrl.status(), EngineStatus::Ready);
    }

    #[test]
    fn pump_batch_queue_respects_in_flight_limit_and_refills() {
        let moves: Vec<_> = (0..BATCH_IN_FLIGHT_LIMIT + 1)
            .map(|i| {
                let color = if i % 2 == 0 {
                    Color::Black
                } else {
                    Color::White
                };
                // Leave every odd row empty so alternating stones never capture each other.
                (color, ((i % 19) as u8, ((i / 19) * 2) as u8))
            })
            .collect();
        let (tree, main) = build_line_tree(&moves);

        let mut ctrl = EngineController::new(true);
        ctrl.engine_ready = true;
        ctrl.auto_analyze = true;
        ctrl.batch_queue = VecDeque::from(main.clone());

        ctrl.pump_batch_queue(&tree, 200);
        assert_eq!(ctrl.in_flight_batch.len(), BATCH_IN_FLIGHT_LIMIT);
        assert_eq!(ctrl.batch_queue.len(), 2);
        assert_eq!(ctrl.batch_progress(), Some((0, main.len())));
        assert_eq!(in_flight_ids(&ctrl), main[..BATCH_IN_FLIGHT_LIMIT]);

        finish_batch(&mut ctrl, &tree, main[1], 1, 200);
        ctrl.pump_batch_queue(&tree, 200);
        assert_eq!(ctrl.in_flight_batch.len(), BATCH_IN_FLIGHT_LIMIT);
        assert_eq!(ctrl.batch_queue.len(), 1);
        assert_eq!(
            ctrl.in_flight_batch.last().map(|req| req.node_id),
            Some(main[BATCH_IN_FLIGHT_LIMIT])
        );

        let promoted = main[2];
        ctrl.requeue_batch_node(promoted);
        assert_eq!(ctrl.in_flight_batch.len(), BATCH_IN_FLIGHT_LIMIT - 1);
        assert!(!in_flight_ids(&ctrl).contains(&promoted));
        assert_eq!(ctrl.batch_queue.front().copied(), Some(promoted));
        assert_eq!(ctrl.batch_queue.len(), 2);
    }

    #[test]
    fn batch_queue_clears_on_reset_error_exit_and_pause() {
        let (tree, main) = build_line_tree(&[(Color::Black, (3, 3)), (Color::White, (15, 3))]);
        let ctx = egui::Context::default();
        let seed = |ctrl: &mut EngineController| {
            let wire_0 =
                encode_wire_revision(ctrl.tree_generation, tree.get(main[0]).unwrap().revision);
            ctrl.engine_ready = true;
            ctrl.auto_analyze = true;
            ctrl.in_flight_batch = vec![ActiveRequest {
                node_id: main[0],
                wire_revision: wire_0,
                target_visits: 200,
            }];
            ctrl.batch_queue = VecDeque::from(main[1..].to_vec());
            assert_eq!(ctrl.batch_progress(), Some((0, 3)));
        };

        let mut ctrl = EngineController::new(true);
        seed(&mut ctrl);
        ctrl.reset_for_new_tree();
        assert!(ctrl.in_flight_batch.is_empty());
        assert_eq!(ctrl.batch_progress(), None);

        seed(&mut ctrl);
        ctrl.handle_event(&tree, EngineEvent::Error("boom".to_string()), 200);
        assert!(ctrl.in_flight_batch.is_empty());
        assert_eq!(ctrl.batch_progress(), None);

        seed(&mut ctrl);
        ctrl.handle_event(&tree, EngineEvent::Exited { code: Some(1) }, 200);
        assert!(ctrl.in_flight_batch.is_empty());
        assert_eq!(ctrl.batch_progress(), None);

        seed(&mut ctrl);
        ctrl.stop_engine_async(&ctx);
        assert!(ctrl.in_flight_batch.is_empty());
        assert_eq!(ctrl.batch_progress(), None);

        seed(&mut ctrl);
        ctrl.toggle_analysis(&AppConfig::default(), &tree, None, &ctx);
        assert!(!ctrl.is_auto_analyze());
        assert!(ctrl.in_flight_batch.is_empty());
        assert_eq!(ctrl.batch_progress(), None);

        let mut unconfigured = EngineController::new(false);
        unconfigured.start_mainline_analysis(&AppConfig::default(), &tree, None, &ctx);
        assert_eq!(unconfigured.status(), EngineStatus::Unconfigured);
        assert!(unconfigured.in_flight_batch.is_empty());
        assert_eq!(ctrl.batch_progress(), None);
    }

    #[test]
    fn build_analyze_request_dedups_root_setup_and_preserves_moves() {
        let info = GameInfo {
            board_x: 13,
            board_y: 13,
            komi: 7.5,
            rules: Rules::Japanese,
            ..GameInfo::default()
        };
        let mut tree = GameTree::new(info);
        let root = tree.root();
        let overlap = Point { x: 3, y: 3 };
        let black_only = Point { x: 9, y: 9 };
        let root_node = tree.get_mut(root).unwrap();
        root_node
            .setup_black
            .extend_from_slice(&[overlap, black_only]);
        root_node.setup_white.push(overlap);

        let m1 = tree.play_or_select(Color::Black, Move::Play(Point { x: 6, y: 6 }));
        let m2 = tree.play_or_select(Color::White, Move::Pass);
        let pos = tree.current_position().unwrap();

        let built = build_analyze_request(&tree, m2, &pos, 300, 42).unwrap();
        assert!(built.warning.is_none());
        assert_eq!(built.request.node_id, m2);
        assert_eq!(built.request.node_revision, 42);
        assert_eq!(built.request.board_x, 13);
        assert_eq!(built.request.board_y, 13);
        assert_eq!(built.request.rules, Rules::Japanese);
        assert_eq!(built.request.komi, 7.5);
        assert_eq!(built.request.max_visits, Some(300));
        assert_eq!(
            built.request.initial_stones,
            vec![(Color::White, overlap), (Color::Black, black_only)]
        );
        assert_eq!(
            built.request.moves,
            vec![
                (Color::Black, Move::Play(Point { x: 6, y: 6 })),
                (Color::White, Move::Pass),
            ]
        );
        assert_ne!(m1, m2);
    }

    #[test]
    fn build_analyze_request_snapshots_board_when_interior_setup_exists() {
        let mut tree = GameTree::new(GameInfo {
            board_x: 9,
            board_y: 9,
            ..GameInfo::default()
        });
        let m1 = tree.play_or_select(Color::Black, Move::Play(Point { x: 2, y: 2 }));
        let edited = tree.append_child(m1, None).unwrap();
        tree.get_mut(edited)
            .unwrap()
            .setup_white
            .push(Point { x: 6, y: 6 });
        let pos = tree.position_at(edited).unwrap();

        let built = build_analyze_request(&tree, edited, &pos, 100, 9).unwrap();
        assert!(built.request.moves.is_empty());
        assert_eq!(
            built.request.initial_stones,
            vec![
                (Color::Black, Point { x: 2, y: 2 }),
                (Color::White, Point { x: 6, y: 6 }),
            ]
        );
    }

    #[test]
    fn build_analyze_request_sets_initial_player_when_white_to_play_without_moves() {
        let mut tree = GameTree::new(GameInfo {
            handicap: 2,
            ..GameInfo::default()
        });
        let root = tree.root();
        tree.get_mut(root)
            .unwrap()
            .setup_black
            .extend_from_slice(&[Point { x: 3, y: 15 }, Point { x: 15, y: 3 }]);
        let pos = tree.current_position().unwrap();
        assert_eq!(pos.next_player(), Color::White);

        let built = build_analyze_request(&tree, root, &pos, 200, 1).unwrap();
        assert_eq!(built.request.initial_player, Some(Color::White));
        assert!(built.warning.is_none());
    }

    #[test]
    fn controller_filters_regression_stale_revision_deleted_and_cross_tree_updates() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        let m1 = tree.play_or_select(Color::Black, Move::Play(Point { x: 15, y: 3 }));
        let m1_rev = tree.get(m1).unwrap().revision;

        let mut ctrl = EngineController::new(true);
        assert_eq!(ctrl.status(), EngineStatus::Stopped);
        assert!(ctrl.handle_event(&tree, EngineEvent::Ready, 500));
        assert_eq!(ctrl.status(), EngineStatus::Ready);

        let wire_m1 = encode_wire_revision(ctrl.tree_generation, m1_rev);
        ctrl.active_request = Some(ActiveRequest {
            node_id: m1,
            wire_revision: wire_m1,
            target_visits: 500,
        });
        ctrl.status = EngineStatus::Analyzing { node_id: m1 };

        assert!(ctrl.accept_update(&tree, make_update(2, m1, wire_m1, true, 80), 500));
        assert_eq!(ctrl.analysis_for(&tree, m1).unwrap().root.visits, 80);
        assert_eq!(ctrl.analysis_for(&tree, m1).unwrap().node_revision, m1_rev);

        // Reject both visit-count regressions for the same request and lower request IDs.
        assert!(!ctrl.accept_update(&tree, make_update(2, m1, wire_m1, true, 40), 500));
        assert!(!ctrl.accept_update(&tree, make_update(1, m1, wire_m1, false, 999), 500));

        // Restore Ready after the final response and do not overwrite it with later responses for the same request.
        assert!(ctrl.accept_update(&tree, make_update(2, m1, wire_m1, false, 180), 500));
        assert_eq!(ctrl.status(), EngineStatus::Ready);
        assert!(ctrl.has_completed_cache(m1, m1_rev, 500));
        assert!(!ctrl.accept_update(&tree, make_update(2, m1, wire_m1, true, 220), 500));

        // Invalidate cached results and old responses immediately when a node revision changes or the node is deleted.
        tree.invalidate_subtree(m1);
        assert!(ctrl.analysis_for(&tree, m1).is_none());
        assert!(!ctrl.accept_update(&tree, make_update(3, m1, wire_m1, false, 300), 500));
        tree.delete_subtree(m1);
        assert!(ctrl.analysis_for(&tree, m1).is_none());

        // After replacing or reopening a game, reject responses from the previous generation even if the new root is NodeId(0) with revision 0.
        let old_root_wire = encode_wire_revision(ctrl.tree_generation, 0);
        let new_tree = GameTree::new(GameInfo::default());
        ctrl.reset_for_new_tree();
        assert!(!ctrl.accept_update(
            &new_tree,
            make_update(4, root, old_root_wire, false, 100),
            500
        ));
        let new_root_wire = encode_wire_revision(ctrl.tree_generation, 0);
        assert!(ctrl.accept_update(
            &new_tree,
            make_update(5, root, new_root_wire, false, 100),
            500
        ));
    }

    #[test]
    fn format_move_handles_gtp_and_pass() {
        assert_eq!(
            format_move(Move::Play(Point { x: 15, y: 3 }), 19, 19),
            "Q16"
        );
        assert_eq!(format_move(Move::Pass, 19, 19), "Pass");
    }
}
