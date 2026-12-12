use go_core::{Color, Move, NodeId, Point, Rules};
use serde::{Deserialize, Serialize};

/// 单调递增的分析请求编号，用于丢弃快速翻谱时的过期回包。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RequestId(pub u64);

/// UI 发送给后台 KataGo 管理线程的完整分析请求（owned data，不借用 GameTree）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyzeRequest {
    pub node_id: NodeId,
    /// 与 `GameNode::revision` 对应，防止节点变更后写回脏数据。
    pub node_revision: u64,
    pub board_x: u8,
    pub board_y: u8,
    pub rules: Rules,
    pub komi: f32,
    pub initial_stones: Vec<(Color, Point)>,
    pub moves: Vec<(Color, Move)>,
    pub max_visits: Option<u32>,
    pub include_ownership: bool,
}

/// UI -> katago-client 指令枚举。
#[derive(Debug, Clone, PartialEq)]
pub enum EngineCommand {
    AnalyzeNode(AnalyzeRequest),
    CancelNode(NodeId),
    CancelAll,
    Shutdown,
}

/// 根节点整体评估结果（强制统一为**黑方视角**）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootAnalysis {
    pub current_player: Color,
    pub visits: u32,
    /// 黑方胜率，范围 `0.0..=1.0`。
    pub black_winrate: f64,
    /// 黑方领先目数（正数代表黑优，负数代表白优）。
    pub black_score_lead: f64,
}

/// 单个候选选点信息（强制统一为**黑方视角**）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveCandidate {
    pub mv: Move,
    pub order: u32,
    pub visits: u32,
    /// 走此步后的黑方胜率，范围 `0.0..=1.0`。
    pub black_winrate: f64,
    /// 走此步后的黑方领先目数。
    pub black_score_lead: f64,
    /// 神经网络先验概率，范围 `0.0..=1.0`。
    pub prior: f64,
    /// 主要变化图（PV）序列。
    pub pv: Vec<Move>,
}

/// 单次流式分析更新载荷。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisUpdate {
    pub request_id: RequestId,
    pub node_id: NodeId,
    pub node_revision: u64,
    /// `true` 表示搜索仍在进行中的中间回报，`false` 表示已达到目标 visits 结束。
    pub is_during_search: bool,
    pub root: RootAnalysis,
    pub moves: Vec<MoveCandidate>,
}

/// katago-client -> UI 事件枚举。
#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    Ready,
    Update(AnalysisUpdate),
    Error(String),
    Exited { code: Option<i32> },
}
