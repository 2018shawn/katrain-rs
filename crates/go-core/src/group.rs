use crate::board::Board;
use crate::error::CoreError;
use crate::types::{Color, Point};

/// A connected group of stones of the same color and its deduplicated liberty set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub color: Color,
    pub stones: Vec<Point>,
    pub liberties: Vec<Point>,
}

impl Group {
    /// Return the number of liberties in this group.
    pub fn liberty_count(&self) -> usize {
        self.liberties.len()
    }

    /// Return whether this group is in atari (has exactly one liberty).
    pub fn is_atari(&self) -> bool {
        self.liberties.len() == 1
    }
}

impl Board {
    /// Find the connected group containing `start` and all its liberties using iterative DFS; return `Ok(None)` for an empty point.
    pub fn group_at(&self, start: Point) -> Result<Option<Group>, CoreError> {
        let Some(color) = self.get(start)? else {
            return Ok(None);
        };
        let Some(start_idx) = self.index(start) else {
            return Err(CoreError::OutOfBounds {
                point: start,
                width: self.width(),
                height: self.height(),
            });
        };

        let cells = self.cells();
        let board_len = cells.len();
        let mut visited_stones = vec![false; board_len];
        let mut visited_liberties = vec![false; board_len];
        let mut stack = vec![start];
        let mut stones = Vec::new();
        let mut liberties = Vec::new();

        visited_stones[start_idx] = true;

        while let Some(current) = stack.pop() {
            stones.push(current);
            for neighbor in self.neighbors(current) {
                let Some(n_idx) = self.index(neighbor) else {
                    continue;
                };
                let Some(&cell) = cells.get(n_idx) else {
                    continue;
                };
                match cell {
                    Some(c) if c == color => {
                        if !visited_stones[n_idx] {
                            visited_stones[n_idx] = true;
                            stack.push(neighbor);
                        }
                    }
                    None => {
                        if !visited_liberties[n_idx] {
                            visited_liberties[n_idx] = true;
                            liberties.push(neighbor);
                        }
                    }
                    Some(_) => {}
                }
            }
        }

        Ok(Some(Group {
            color,
            stones,
            liberties,
        }))
    }

    /// Return the number of liberties of the group at `point`; return `Ok(None)` for an empty point.
    pub fn liberties_at(&self, point: Point) -> Result<Option<usize>, CoreError> {
        Ok(self.group_at(point)?.map(|group| group.liberty_count()))
    }

    /// Return whether the group at `point` is in atari; return `Ok(false)` for an empty point.
    pub fn is_in_atari(&self, point: Point) -> Result<bool, CoreError> {
        Ok(self.group_at(point)?.is_some_and(|group| group.is_atari()))
    }

    /// Play at an empty point and immediately capture adjacent opponent groups with no liberties; return the captured stones.
    ///
    /// This primitive only plays a stone and captures; it does not check suicide or simple ko.
    /// Full move legality checks are applied by the higher-level position API.
    pub fn place_and_capture(
        &mut self,
        color: Color,
        point: Point,
    ) -> Result<Vec<Point>, CoreError> {
        if self.get(point)?.is_some() {
            return Err(CoreError::PointOccupied { point });
        }

        self.set(point, Some(color))?;
        let opponent = color.opponent();
        let mut captured = Vec::new();

        for neighbor in self.neighbors(point) {
            if self.get(neighbor)? != Some(opponent) {
                continue;
            }
            let dead_group = self
                .group_at(neighbor)?
                .filter(|group| group.liberties.is_empty());
            if let Some(group) = dead_group {
                for stone in group.stones {
                    self.set(stone, None)?;
                    captured.push(stone);
                }
            }
        }

        Ok(captured)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: u8, y: u8) -> Point {
        Point { x, y }
    }

    fn sorted(mut points: Vec<Point>) -> Vec<Point> {
        points.sort_by_key(|pt| (pt.x, pt.y));
        points
    }

    #[test]
    fn empty_and_out_of_bounds_queries() {
        let board = Board::square(9).unwrap();
        assert_eq!(board.group_at(p(4, 4)).unwrap(), None);
        assert_eq!(board.liberties_at(p(4, 4)).unwrap(), None);
        assert!(!board.is_in_atari(p(4, 4)).unwrap());

        assert!(matches!(
            board.group_at(p(9, 0)),
            Err(CoreError::OutOfBounds { .. })
        ));
        assert!(matches!(
            board.liberties_at(p(0, 9)),
            Err(CoreError::OutOfBounds { .. })
        ));
        assert!(matches!(
            board.is_in_atari(p(9, 9)),
            Err(CoreError::OutOfBounds { .. })
        ));
    }

    #[test]
    fn shared_liberties_are_counted_once() {
        let mut board = Board::square(9).unwrap();
        for pt in [p(3, 3), p(4, 3), p(3, 4)] {
            board.set(pt, Some(Color::Black)).unwrap();
        }
        let l_group = board.group_at(p(3, 3)).unwrap().unwrap();
        assert_eq!(l_group.color, Color::Black);
        assert_eq!(l_group.stones.len(), 3);
        assert_eq!(l_group.liberty_count(), 7);
        assert!(!l_group.is_atari());

        board.set(p(4, 4), Some(Color::Black)).unwrap();
        assert_eq!(board.liberties_at(p(4, 4)).unwrap(), Some(8));
    }

    #[test]
    fn corner_atari_and_capture() {
        let mut board = Board::square(9).unwrap();
        board.set(p(0, 0), Some(Color::White)).unwrap();

        let captured = board.place_and_capture(Color::Black, p(1, 0)).unwrap();
        assert!(captured.is_empty());
        assert_eq!(board.liberties_at(p(0, 0)).unwrap(), Some(1));
        assert!(board.is_in_atari(p(0, 0)).unwrap());

        let captured = board.place_and_capture(Color::Black, p(0, 1)).unwrap();
        assert_eq!(sorted(captured), vec![p(0, 0)]);
        assert_eq!(board.get(p(0, 0)).unwrap(), None);
        assert_eq!(board.get(p(0, 1)).unwrap(), Some(Color::Black));
        assert_eq!(board.liberties_at(p(0, 1)).unwrap(), Some(3));
    }

    #[test]
    fn edge_double_capture() {
        let mut board = Board::square(9).unwrap();
        for pt in [p(2, 0), p(3, 0)] {
            board.set(pt, Some(Color::White)).unwrap();
        }
        for pt in [p(1, 0), p(4, 0), p(2, 1)] {
            board.set(pt, Some(Color::Black)).unwrap();
        }

        let group = board.group_at(p(2, 0)).unwrap().unwrap();
        assert_eq!(group.stones.len(), 2);
        assert_eq!(group.liberties, vec![p(3, 1)]);
        assert!(group.is_atari());

        let captured = board.place_and_capture(Color::Black, p(3, 1)).unwrap();
        assert_eq!(sorted(captured), vec![p(2, 0), p(3, 0)]);
        assert_eq!(board.get(p(2, 0)).unwrap(), None);
        assert_eq!(board.get(p(3, 0)).unwrap(), None);
    }

    #[test]
    fn single_stone_captures_multiple_groups() {
        let mut board = Board::square(9).unwrap();
        let whites = [p(4, 3), p(4, 5), p(3, 4), p(5, 4)];
        let blacks = [
            p(3, 3),
            p(5, 3),
            p(4, 2),
            p(3, 5),
            p(5, 5),
            p(4, 6),
            p(2, 4),
            p(6, 4),
        ];
        for pt in whites {
            board.set(pt, Some(Color::White)).unwrap();
        }
        for pt in blacks {
            board.set(pt, Some(Color::Black)).unwrap();
        }
        for pt in whites {
            assert!(board.is_in_atari(pt).unwrap());
        }

        // The move is surrounded by white stones; verify that all adjacent groups without liberties are captured first.
        let captured = board.place_and_capture(Color::Black, p(4, 4)).unwrap();
        assert_eq!(sorted(captured), sorted(whites.to_vec()));
        assert_eq!(board.get(p(4, 4)).unwrap(), Some(Color::Black));
        assert_eq!(board.liberties_at(p(4, 4)).unwrap(), Some(4));
    }

    #[test]
    fn same_group_touched_on_multiple_sides_captured_once() {
        let mut board = Board::square(9).unwrap();
        let whites = [p(1, 0), p(0, 1), p(1, 1)];
        let blacks = [p(2, 0), p(2, 1), p(1, 2), p(0, 2)];
        for pt in whites {
            board.set(pt, Some(Color::White)).unwrap();
        }
        for pt in blacks {
            board.set(pt, Some(Color::Black)).unwrap();
        }

        // (0, 0) touches the same white group at (1, 0) and (0, 1); the result must not contain duplicates.
        let captured = board.place_and_capture(Color::Black, p(0, 0)).unwrap();
        assert_eq!(sorted(captured), sorted(whites.to_vec()));
    }

    #[test]
    fn rejects_occupied_and_out_of_bounds_placement() {
        let mut board = Board::square(9).unwrap();
        board.set(p(4, 4), Some(Color::Black)).unwrap();

        let err = board.place_and_capture(Color::White, p(4, 4)).unwrap_err();
        assert_eq!(err, CoreError::PointOccupied { point: p(4, 4) });
        assert_eq!(board.get(p(4, 4)).unwrap(), Some(Color::Black));

        assert!(matches!(
            board.place_and_capture(Color::White, p(9, 0)),
            Err(CoreError::OutOfBounds { .. })
        ));
    }

    #[test]
    fn iterative_traversal_handles_full_25x25_board() {
        let mut board = Board::square(25).unwrap();
        for y in 0..25 {
            for x in 0..25 {
                if (x, y) != (24, 24) {
                    board.set(p(x, y), Some(Color::Black)).unwrap();
                }
            }
        }
        let group = board.group_at(p(0, 0)).unwrap().unwrap();
        assert_eq!(group.stones.len(), 624);
        assert_eq!(group.liberties, vec![p(24, 24)]);
        assert!(group.is_atari());
    }
}
