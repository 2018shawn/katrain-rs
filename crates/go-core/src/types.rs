use serde::{Deserialize, Serialize};

/// 棋子颜色。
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

/// 棋盘交叉点坐标（0-based，左上角为原点，x 为列，y 为行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Point {
    pub x: u8,
    pub y: u8,
}

/// 单步动作（落子或停一手）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Move {
    Play(Point),
    Pass,
}

/// 围棋规则标识（对应 KataGo `rules` 字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Rules {
    #[default]
    Chinese,
    Japanese,
    Korean,
    Aga,
    TrompTaylor,
}

/// 对局元信息（来自 SGF 根节点常见头字段）。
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
    /// 生成该棋谱的应用标识（SGF 中的 `AP`）。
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
