use crate::tree::NodeId;
use crate::types::Point;
use thiserror::Error;

/// Common error type for `go-core`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    #[error("Invalid board size: {width}x{height} (valid range: 1..={max})")]
    InvalidBoardSize { width: u8, height: u8, max: u8 },

    #[error("Coordinate out of bounds: ({x}, {y}) exceeds the {width}x{height} board", x = point.x, y = point.y)]
    OutOfBounds { point: Point, width: u8, height: u8 },

    #[error("Intersection is occupied: ({x}, {y})", x = point.x, y = point.y)]
    PointOccupied { point: Point },

    #[error("Suicide move is not allowed: ({x}, {y})", x = point.x, y = point.y)]
    Suicide { point: Point },

    #[error("Simple ko violation: immediate recapture is not allowed at ({x}, {y})", x = point.x, y = point.y)]
    KoViolation { point: Point },

    #[error("Invalid SGF coordinate: {input:?}")]
    InvalidSgfCoord { input: String },

    #[error("Invalid GTP coordinate: {input:?}")]
    InvalidGtpCoord { input: String },

    #[error("Unrecognized Go rules: {input:?}")]
    InvalidRules { input: String },

    #[error("SGF parse error at byte offset {offset}: {message}")]
    InvalidSgf { offset: usize, message: String },

    #[error("Game node does not exist or has been deleted: NodeId({id})", id = node_id.0)]
    InvalidNode { node_id: NodeId },
}
