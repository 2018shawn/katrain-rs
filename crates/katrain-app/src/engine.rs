use crate::config::AppConfig;
use go_core::{Color, GameNode, GameTree, Move, NodeId, Point, Position};
use katago_client::{
    AnalysisUpdate, AnalyzeRequest, EngineClient, EngineClientConfig, EngineEvent,
    KataGoLaunchConfig,
};
use std::collections::HashMap;
use std::sync::mpsc::TryRecvError;
use std::thread;

/// 搜索过程中流式上报中间结果的周期（秒）。
const STREAM_REPORT_INTERVAL_SECS: f64 = 0.25_f64;

/// 将 `(tree_generation, node_revision)` 打包为单调 `u64` 透传给 `katago-client`，
/// 在不改动 `katago-client` 契约的前提下彻底阻断换谱/重开后 `NodeId(0), rev=0` 的延迟回包串位。
const NODE_REVISION_BITS: u32 = 40;
const NODE_REVISION_MASK: u64 = (1_u64 << NODE_REVISION_BITS) - 1;
const TREE_GENERATION_MASK: u64 = (1_u64 << (64 - NODE_REVISION_BITS)) - 1;

/// UI 侧可见的 KataGo 引擎会话状态。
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

/// 由 `GameTree` 与当前重放局面构造出的分析请求及可选兼容警告。
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltAnalyzeRequest {
    pub request: AnalyzeRequest,
    pub warning: Option<String>,
}

/// 托管 `EngineClient` 生命周期与按 `NodeId` 索引的分析结果缓存。
///
/// 保持 `go-core` 棋谱树纯净，所有 `EngineClient` 收发均为非阻塞调用；
/// 仅在应用退出（`on_exit`）时执行阻塞回收 `shutdown_blocking`。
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

    /// 读取指定存活节点与当前 `revision` 匹配的分析缓存（统一为**黑方视角**）。
    pub fn analysis_for(&self, tree: &GameTree, node_id: NodeId) -> Option<&AnalysisUpdate> {
        let live = tree.get(node_id)?;
        let cached = self.analyses.get(&node_id)?;
        (cached.update.node_revision == live.revision).then_some(&cached.update)
    }

    /// 启停自动分析：首次开启时懒启动后台引擎；暂停时仅发送 `CancelAll` 保持进程热驻留。
    pub fn toggle_analysis(
        &mut self,
        config: &AppConfig,
        tree: &GameTree,
        position: Option<&Position>,
        ctx: &egui::Context,
    ) {
        self.configured = config.has_engine_paths();

        if self.auto_analyze {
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
                "请先在 config.toml 中填写 katago_path、model_path 与 config_path".to_string(),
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
                    tracing::error!("启动 KataGo 失败：{err}");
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

    /// 主动关闭后台 KataGo 进程；回收动作放到短生命周期线程中执行，避免阻塞 UI 渲染帧。
    pub fn stop_engine_async(&mut self, ctx: &egui::Context) {
        self.auto_analyze = false;
        self.engine_ready = false;
        self.active_request = None;
        self.detach_client_async();
        self.status = idle_status_for(self.configured);
        ctx.request_repaint();
    }

    /// 游标切换或落子后同步分析目标；`katago-client` 调度器内部会自动执行 80 ms 防抖与抢占取消。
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

    /// 切换路数或加载新棋谱时清空本地缓存、推进代数水位并取消引擎在途查询。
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

    /// 每帧开头调用：非阻塞排空后台线程推送的全部 `EngineEvent`（零轮询）。
    pub fn poll_events(
        &mut self,
        tree: &GameTree,
        position: Option<&Position>,
        default_visits: u32,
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
            self.mark_channel_closed("KataGo 事件通道已意外断开");
            return;
        }

        if became_ready && self.auto_analyze && self.client.is_some() {
            self.sync_current_node(tree, position, default_visits);
        }
    }

    /// 应用退出钩子（`eframe::App::on_exit`）调用：发送 `Shutdown` 并等待子进程回收完毕。
    pub fn shutdown_blocking(&mut self) {
        self.auto_analyze = false;
        self.engine_ready = false;
        self.active_request = None;
        if let Some(client) = self.client.take() {
            client.shutdown();
        }
        self.status = idle_status_for(self.configured);
    }

    fn reset_for_new_tree(&mut self) {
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
                self.status = EngineStatus::Ready;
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
            self.mark_channel_closed("向 KataGo 发送分析请求失败，后台通道已关闭");
            return;
        }

        self.last_error = None;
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
                tracing::warn!("KataGo 事件报错：{message}");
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
                self.auto_analyze = false;
                self.engine_ready = false;
                self.active_request = None;
                if self.last_error.is_some() || (was_auto && code != Some(0)) {
                    self.status = EngineStatus::Error;
                    if self.last_error.is_none() {
                        self.last_error = Some(format!("KataGo 进程已意外退出（code={code:?}）"));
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
        }

        let node_id = update.node_id;
        let finished = !update.is_during_search;
        let matches_active = self
            .active_request
            .is_some_and(|req| req.node_id == node_id && req.wire_revision == expected_wire);
        let target_visits = if matches_active {
            self.active_request
                .map_or(fallback_target_visits.max(1), |req| req.target_visits)
        } else {
            fallback_target_visits.max(1)
        };

        // 解包还原为真实 `GameNode::revision`，避免向后续 #21/#23 视图泄漏内部代数编码。
        update.node_revision = live_node.revision;
        self.analyses.insert(
            node_id,
            CachedAnalysis {
                target_visits,
                update,
            },
        );
        self.last_error = None;

        if finished && matches_active {
            self.active_request = None;
            if self.engine_ready {
                self.status = EngineStatus::Ready;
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
            self.mark_channel_closed("取消 KataGo 查询失败，后台通道已关闭");
        }
    }

    fn send_cancel_all(&mut self) {
        let failed = self
            .client
            .as_ref()
            .is_some_and(|client| client.cancel_all().is_err());
        if failed {
            self.mark_channel_closed("取消 KataGo 全部查询失败，后台通道已关闭");
        }
    }

    fn mark_channel_closed(&mut self, message: &str) {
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
            tracing::warn!("创建 KataGo 关闭线程失败，已回退同步回收：{err}");
        }
    }
}

/// 从根节点沿路径构建 owned [`AnalyzeRequest`]。
///
/// - 常规对局与仅根节点含 `AB`/`AW` 的让子局保留完整 `initial_stones + moves`，维持打劫/全同历史。
/// - 若路径中存在非根节点摆子编辑，则退化为当前棋盘快照作为 `initial_stones`，避免发送错位手顺。
pub fn build_analyze_request(
    tree: &GameTree,
    node_id: NodeId,
    position: &Position,
    target_visits: u32,
    wire_revision: u64,
) -> Result<BuiltAnalyzeRequest, String> {
    let path = tree.path_from_root(node_id);
    if path.is_empty() {
        return Err(format!("无法构造分析请求：节点 NodeId({}) 无效", node_id.0));
    }

    let mut nodes: Vec<&GameNode> = Vec::with_capacity(path.len());
    for id in path {
        let Some(node) = tree.get(id) else {
            return Err(format!(
                "无法构造分析请求：路径节点 NodeId({}) 不存在",
                id.0
            ));
        };
        nodes.push(node);
    }

    let has_interior_setup = nodes
        .iter()
        .skip(1)
        .any(|node| !node.setup_black.is_empty() || !node.setup_white.is_empty());

    let (initial_stones, moves) = if has_interior_setup {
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

    let expected_next = moves
        .last()
        .map_or(Color::Black, |(color, _)| color.opponent());
    let warning = if expected_next != position.next_player() {
        Some(
            "当前节点行棋方与手顺默认推算不一致（如空手顺固定让子或显式 PL），现有 AnalyzeRequest 暂未透传 initial_player，KataGo 将按默认行棋方评估"
                .to_string(),
        )
    } else {
        None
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
            moves,
            max_visits: Some(target_visits.max(1)),
            include_ownership: false,
        },
        warning,
    })
}

/// 将着法格式化为 GTP 文本（停一手显示为 `Pass`）。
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
    fn build_analyze_request_warns_when_white_to_play_without_moves() {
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
        assert!(built.warning.is_some());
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

        // 同请求 visits 回退与更小 request_id 均被拒绝。
        assert!(!ctrl.accept_update(&tree, make_update(2, m1, wire_m1, true, 40), 500));
        assert!(!ctrl.accept_update(&tree, make_update(1, m1, wire_m1, false, 999), 500));

        // 终态回包落地后恢复 Ready，且不再被同请求后续包覆盖。
        assert!(ctrl.accept_update(&tree, make_update(2, m1, wire_m1, false, 180), 500));
        assert_eq!(ctrl.status(), EngineStatus::Ready);
        assert!(ctrl.has_completed_cache(m1, m1_rev, 500));
        assert!(!ctrl.accept_update(&tree, make_update(2, m1, wire_m1, true, 220), 500));

        // 节点修订号递增或删除后，缓存与旧回包立即失效。
        tree.invalidate_subtree(m1);
        assert!(ctrl.analysis_for(&tree, m1).is_none());
        assert!(!ctrl.accept_update(&tree, make_update(3, m1, wire_m1, false, 300), 500));
        tree.delete_subtree(m1);
        assert!(ctrl.analysis_for(&tree, m1).is_none());

        // 换谱重开后即便新根节点同为 NodeId(0) 且 revision=0，旧代数回包仍被拦截。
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
