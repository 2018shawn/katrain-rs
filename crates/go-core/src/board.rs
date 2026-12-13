use crate::error::CoreError;
use crate::types::{Color, Point};
use serde::{Deserialize, Serialize};

/// Maximum supported board dimension (matches single-letter GTP columns `A..=Z`, skipping `I`).
pub const MAX_BOARD_SIZE: u8 = 25;

/// Validate that the board width and height are within `1..=MAX_BOARD_SIZE`.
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

/// Go board stored in a flat `Vec` in row-major order (`y * width + x`), with `(0, 0)` at the top-left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    width: u8,
    height: u8,
    cells: Vec<Option<Color>>,
}

impl Board {
    /// Create an empty board with the specified dimensions, including 9x9, 13x13, 19x19, and rectangles.
    pub fn new(width: u8, height: u8) -> Result<Self, CoreError> {
        validate_board_size(width, height)?;
        let len = usize::from(width) * usize::from(height);
        Ok(Self {
            width,
            height,
            cells: vec![None; len],
        })
    }

    /// Create an empty square board.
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

    /// Convert a 2D coordinate to a 1D row-major index; return `None` if out of bounds.
    pub fn index(&self, point: Point) -> Option<usize> {
        if self.in_bounds(point) {
            Some(usize::from(point.y) * usize::from(self.width) + usize::from(point.x))
        } else {
            None
        }
    }

    /// Convert a 1D row-major index back to a 2D coordinate; return `None` if out of bounds.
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

    /// Read the state at an intersection (`None` means the point is empty).
    pub fn get(&self, point: Point) -> Result<Option<Color>, CoreError> {
        let idx = self.checked_index(point)?;
        Ok(self.cells[idx])
    }

    /// Set or clear an intersection directly (without capture or legality checks).
    pub fn set(&mut self, point: Point, stone: Option<Color>) -> Result<(), CoreError> {
        let idx = self.checked_index(point)?;
        self.cells[idx] = stone;
        Ok(())
    }

    /// Clear all stones while preserving the board dimensions.
    pub fn clear(&mut self) {
        self.cells.fill(None);
    }

    /// Return the underlying read-only slice in row-major order.
    pub fn cells(&self) -> &[Option<Color>] {
        &self.cells
    }

    /// Return the in-bounds orthogonal neighbors of a point (out-of-bounds points yield an empty iterator).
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
