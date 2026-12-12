use crate::error::CoreError;
use crate::types::{Color, Point};
use serde::{Deserialize, Serialize};

/// 支持的最大单边路数（与标准单字母 GTP 列坐标 `A..=Z` 跳过 `I` 对齐）。
pub const MAX_BOARD_SIZE: u8 = 25;

/// 校验棋盘宽高是否在 `1..=MAX_BOARD_SIZE` 范围内。
pub fn validate_board_size(width: u8, height: u8) -> Result<(), CoreError> {
    if width == 0 || height == 0 || width > MAX_BOARD_SIZE || height > MAX_BOARD_SIZE {
        return Err(CoreError::InvalidBoardSize {
            width,
            height,
            max: MAX_BOARD_SIZE,
        });
    }
    Ok(())
}

/// 基于一维扁平 `Vec` 存储的围棋棋盘（行优先：`y * width + x`，左上角为 `(0, 0)`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    width: u8,
    height: u8,
    cells: Vec<Option<Color>>,
}

impl Board {
    /// 创建指定宽高的空棋盘，支持 9/13/19 路及矩形尺寸。
    pub fn new(width: u8, height: u8) -> Result<Self, CoreError> {
        validate_board_size(width, height)?;
        let len = usize::from(width) * usize::from(height);
        Ok(Self {
            width,
            height,
            cells: vec![None; len],
        })
    }

    /// 创建正方形空棋盘。
    pub fn square(size: u8) -> Result<Self, CoreError> {
        Self::new(size, size)
    }

    pub const fn width(&self) -> u8 {
        self.width
    }

    pub const fn height(&self) -> u8 {
        self.height
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub const fn in_bounds(&self, point: Point) -> bool {
        point.x < self.width && point.y < self.height
    }

    /// 将二维坐标转换为一维行优先索引；越界返回 `None`。
    pub fn index(&self, point: Point) -> Option<usize> {
        if self.in_bounds(point) {
            Some(usize::from(point.y) * usize::from(self.width) + usize::from(point.x))
        } else {
            None
        }
    }

    /// 将一维行优先索引还原为二维坐标；越界返回 `None`。
    pub fn point_from_index(&self, idx: usize) -> Option<Point> {
        if idx < self.cells.len() {
            let width = usize::from(self.width);
            Some(Point {
                x: (idx % width) as u8,
                y: (idx / width) as u8,
            })
        } else {
            None
        }
    }

    /// 读取交叉点状态（`None` 表示空点）。
    pub fn get(&self, point: Point) -> Result<Option<Color>, CoreError> {
        let idx = self.checked_index(point)?;
        Ok(self.cells[idx])
    }

    /// 直接设置或清空交叉点状态（不做提子与禁手校验）。
    pub fn set(&mut self, point: Point, stone: Option<Color>) -> Result<(), CoreError> {
        let idx = self.checked_index(point)?;
        self.cells[idx] = stone;
        Ok(())
    }

    /// 清空棋盘上所有棋子，保留尺寸。
    pub fn clear(&mut self) {
        self.cells.fill(None);
    }

    /// 返回底层一维只读切片（行优先排列）。
    pub fn cells(&self) -> &[Option<Color>] {
        &self.cells
    }

    /// 返回指定点在棋盘内的上下左右邻接点（越界返回空迭代器）。
    pub fn neighbors(&self, point: Point) -> impl Iterator<Item = Point> + use<> {
        let w = self.width;
        let h = self.height;
        let items = if point.x < w && point.y < h {
            [
                point.x.checked_sub(1).map(|x| Point { x, y: point.y }),
                (point.x + 1 < w).then_some(Point {
                    x: point.x + 1,
                    y: point.y,
                }),
                point.y.checked_sub(1).map(|y| Point { x: point.x, y }),
                (point.y + 1 < h).then_some(Point {
                    x: point.x,
                    y: point.y + 1,
                }),
            ]
        } else {
            [None, None, None, None]
        };
        items.into_iter().flatten()
    }

    fn checked_index(&self, point: Point) -> Result<usize, CoreError> {
        self.index(point).ok_or(CoreError::OutOfBounds {
            point,
            width: self.width,
            height: self.height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_standard_and_rectangular_boards() {
        for size in [9, 13, 19] {
            let board = Board::square(size).unwrap();
            assert_eq!(board.width(), size);
            assert_eq!(board.height(), size);
            assert_eq!(board.len(), usize::from(size) * usize::from(size));
            assert!(!board.is_empty());
        }

        let rect = Board::new(13, 9).unwrap();
        assert_eq!(rect.width(), 13);
        assert_eq!(rect.height(), 9);
        assert_eq!(rect.len(), 117);
    }

    #[test]
    fn rejects_invalid_board_sizes() {
        for (w, h) in [
            (0, 19),
            (19, 0),
            (0, 0),
            (MAX_BOARD_SIZE + 1, 19),
            (19, MAX_BOARD_SIZE + 1),
        ] {
            assert!(matches!(
                Board::new(w, h),
                Err(CoreError::InvalidBoardSize { .. })
            ));
        }
    }

    #[test]
    fn get_set_clear_and_index_roundtrip() {
        let mut board = Board::new(13, 9).unwrap();
        let p = Point { x: 12, y: 8 };
        let idx = board.index(p).unwrap();
        assert_eq!(idx, 116);
        assert_eq!(board.point_from_index(idx), Some(p));
        assert_eq!(board.point_from_index(117), None);

        assert_eq!(board.get(p).unwrap(), None);
        board.set(p, Some(Color::Black)).unwrap();
        assert_eq!(board.get(p).unwrap(), Some(Color::Black));
        assert_eq!(board.cells()[idx], Some(Color::Black));

        board.set(p, Some(Color::White)).unwrap();
        assert_eq!(board.get(p).unwrap(), Some(Color::White));

        board.clear();
        assert_eq!(board.get(p).unwrap(), None);

        for oob in [Point { x: 13, y: 0 }, Point { x: 0, y: 9 }] {
            assert_eq!(board.index(oob), None);
            assert!(matches!(board.get(oob), Err(CoreError::OutOfBounds { .. })));
            assert!(matches!(
                board.set(oob, Some(Color::Black)),
                Err(CoreError::OutOfBounds { .. })
            ));
        }
    }

    #[test]
    fn neighbors_match_position() {
        let board = Board::new(9, 13).unwrap();
        assert_eq!(board.neighbors(Point { x: 0, y: 0 }).count(), 2);
        assert_eq!(board.neighbors(Point { x: 8, y: 12 }).count(), 2);
        assert_eq!(board.neighbors(Point { x: 4, y: 0 }).count(), 3);
        assert_eq!(board.neighbors(Point { x: 4, y: 6 }).count(), 4);
        assert_eq!(board.neighbors(Point { x: 9, y: 0 }).count(), 0);
    }
}
