use crate::tree::NodeId;
use crate::types::Point;
use thiserror::Error;

/// `go-core` 统一错误类型。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    #[error("棋盘尺寸无效：{width}x{height}（有效范围：1..={max}）")]
    InvalidBoardSize { width: u8, height: u8, max: u8 },

    #[error("坐标越界：({x}, {y}) 超出 {width}x{height} 棋盘范围", x = point.x, y = point.y)]
    OutOfBounds { point: Point, width: u8, height: u8 },

    #[error("交叉点已有棋子：({x}, {y})", x = point.x, y = point.y)]
    PointOccupied { point: Point },

    #[error("禁止自杀落子：({x}, {y})", x = point.x, y = point.y)]
    Suicide { point: Point },

    #[error("违反简单劫规则，不能立即提回：({x}, {y})", x = point.x, y = point.y)]
    KoViolation { point: Point },

    #[error("无效的 SGF 坐标：{input:?}")]
    InvalidSgfCoord { input: String },

    #[error("无效的 GTP 坐标：{input:?}")]
    InvalidGtpCoord { input: String },

    #[error("无法识别的围棋规则：{input:?}")]
    InvalidRules { input: String },

    #[error("SGF 解析错误（字节偏移 {offset}）：{message}")]
    InvalidSgf { offset: usize, message: String },

    #[error("棋谱节点不存在或已被删除：NodeId({id})", id = node_id.0)]
    InvalidNode { node_id: NodeId },
}
