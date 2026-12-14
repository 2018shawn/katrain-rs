use go_core::{Color, Move, NodeId, Point, Rules};
use serde::{Deserialize, Serialize};

/// Monotonically increasing analysis request ID used to discard stale responses during rapid navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RequestId(pub u64);

/// Complete analysis request sent from the UI to the background KataGo manager thread (owned data; does not borrow `GameTree`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyzeRequest {
    pub node_id: NodeId,
    /// Corresponds to `GameNode::revision` and prevents stale results from being written after a node changes.
    pub node_revision: u64,
    pub board_x: u8,
    pub board_y: u8,
    pub rules: Rules,
    pub komi: f32,
    pub initial_stones: Vec<(Color, Point)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_player: Option<Color>,
    pub moves: Vec<(Color, Move)>,
    pub max_visits: Option<u32>,
    pub include_ownership: bool,
}

/// Commands sent from the UI to katago-client.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineCommand {
    AnalyzeNode(AnalyzeRequest),
    /// Enqueues a background batch analysis request immediately without debounce or global preemption.
    AnalyzeBatch(AnalyzeRequest),
    CancelNode(NodeId),
    CancelAll,
    Shutdown,
}

/// Overall root-position evaluation (always normalized to **Black's perspective**).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootAnalysis {
    pub current_player: Color,
    pub visits: u32,
    /// Black's win rate in `0.0..=1.0`.
    pub black_winrate: f64,
    /// Black's score lead (positive means Black is ahead; negative means White is ahead).
    pub black_score_lead: f64,
}

/// Information for one candidate move (always normalized to **Black's perspective**).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveCandidate {
    pub mv: Move,
    pub order: u32,
    pub visits: u32,
    /// Black's win rate after this move, in `0.0..=1.0`.
    pub black_winrate: f64,
    /// Black's score lead after this move.
    pub black_score_lead: f64,
    /// Neural-network prior probability in `0.0..=1.0`.
    pub prior: f64,
    /// Principal variation (PV) sequence.
    pub pv: Vec<Move>,
}

/// Payload for one streaming analysis update.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisUpdate {
    pub request_id: RequestId,
    pub node_id: NodeId,
    pub node_revision: u64,
    /// `true` for an intermediate result while searching; `false` when the target visit count is reached.
    pub is_during_search: bool,
    pub root: RootAnalysis,
    pub moves: Vec<MoveCandidate>,
}

/// Events sent from katago-client to the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    Ready,
    Update(AnalysisUpdate),
    Error(String),
    Exited { code: Option<i32> },
}
