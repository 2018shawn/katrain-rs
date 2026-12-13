use serde::{Deserialize, Serialize};

/// Stone color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Color {
    Black,
    White,
}

impl Color {
    pub const fn opponent(self) -> Self {
        match self {
            Self::Black => Self::White,
            Self::White => Self::Black,
        }
    }
}

/// Board intersection coordinate (zero-based, origin at the top-left; `x` is the column and `y` is the row).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Point {
    pub x: u8,
    pub y: u8,
}

/// A single action (play a stone or pass).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Move {
    Play(Point),
    Pass,
}

/// Go rules identifier (corresponds to KataGo's `rules` field).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Rules {
    #[default]
    Chinese,
    Japanese,
    Korean,
    Aga,
    TrompTaylor,
}

/// Game metadata from common SGF root properties.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameInfo {
    pub board_x: u8,
    pub board_y: u8,
    pub komi: f32,
    pub handicap: u8,
    pub rules: Rules,
    pub player_black: Option<String>,
    pub player_white: Option<String>,
    pub result: Option<String>,
    /// Application identifier that generated the game record (SGF `AP` property).
    pub application: Option<String>,
}

impl Default for GameInfo {
    fn default() -> Self {
        Self {
            board_x: 19,
            board_y: 19,
            komi: 6.5,
            handicap: 0,
            rules: Rules::Chinese,
            player_black: None,
            player_white: None,
            result: None,
            application: None,
        }
    }
}
