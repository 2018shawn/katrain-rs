use crate::board::Board;
use crate::error::CoreError;
use crate::types::{Color, Move, Point};
use serde::{Deserialize, Serialize};

/// Complete game position with the next player, simple-ko point, and capture totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    board: Board,
    next_player: Color,
    ko_point: Option<Point>,
    captures_black: u32,
    captures_white: u32,
}

impl Position {
    /// Create an empty position with the specified dimensions; Black plays first by default.
    pub fn new(width: u8, height: u8) -> Result<Self, CoreError> {
        Ok(Self {
            board: Board::new(width, height)?,
            next_player: Color::Black,
            ko_point: None,
            captures_black: 0,
            captures_white: 0,
        })
    }

    /// Create an empty square position; Black plays first by default.
    pub fn square(size: u8) -> Result<Self, CoreError> {
        Self::new(size, size)
    }

    pub fn board(&self) -> &Board {
        &self.board
    }

    pub const fn next_player(&self) -> Color {
        self.next_player
    }

    /// Explicitly set the next player (for example, in handicap games or after reading SGF `PL`).
    pub fn set_next_player(&mut self, color: Color) {
        self.next_player = color;
    }

    /// Return the simple-ko point where `next_player` may not immediately recapture.
    pub const fn ko_point(&self) -> Option<Point> {
        self.ko_point
    }

    /// Total number of opponent (White) stones captured by Black.
    pub const fn captures_black(&self) -> u32 {
        self.captures_black
    }

    /// Total number of opponent (Black) stones captured by White.
    pub const fn captures_white(&self) -> u32 {
        self.captures_white
    }

    /// Play a legal move or pass as `next_player`, returning the captured stones.
    pub fn play(&mut self, mv: Move) -> Result<Vec<Point>, CoreError> {
        self.play_as(self.next_player, mv)
    }

    /// Play a legal move or pass as the specified color (for SGF records that may contain consecutive moves by one color).
    ///
    /// The position remains unchanged if this returns `Err`.
    pub fn play_as(&mut self, color: Color, mv: Move) -> Result<Vec<Point>, CoreError> {
        let point = match mv {
            Move::Pass => {
                self.ko_point = None;
                self.next_player = color.opponent();
                return Ok(Vec::new());
            }
            Move::Play(point) => point,
        };

        if self.board.get(point)?.is_some() {
            return Err(CoreError::PointOccupied { point });
        }
        // Only block immediate recapture by the player whose turn it is; do not reject consecutive ko captures by the capturing player in SGF.
        if self.ko_point == Some(point) && color == self.next_player {
            return Err(CoreError::KoViolation { point });
        }

        let captured = self.board.place_and_capture(color, point)?;
        let self_group = self.board.group_at(point)?;

        if captured.is_empty() && self_group.as_ref().is_none_or(|g| g.liberties.is_empty()) {
            self.board.set(point, None)?;
            return Err(CoreError::Suicide { point });
        }

        // On a legal position, simple ko requires capturing exactly one stone and leaving the new single stone with exactly one liberty at the captured point.
        let new_ko = match (captured.as_slice(), self_group.as_ref()) {
            ([captured_point], Some(group))
                if group.stones.len() == 1
                    && matches!(group.liberties.as_slice(), [lib] if lib == captured_point) =>
            {
                Some(*captured_point)
            }
            _ => None,
        };

        let count = u32::try_from(captured.len()).unwrap_or(u32::MAX);
        match color {
            Color::Black => self.captures_black = self.captures_black.saturating_add(count),
            Color::White => self.captures_white = self.captures_white.saturating_add(count),
        }

        self.ko_point = new_ko;
        self.next_player = color.opponent();
        Ok(captured)
    }

    /// Check whether `color` can play `mv` without modifying the current position.
    pub fn is_legal(&self, color: Color, mv: Move) -> bool {
        let mut trial = self.clone();
        trial.play_as(color, mv).is_ok()
    }

    /// Place or remove a single setup stone (corresponding to an SGF setup property), without capture checks or turn changes.
    ///
    /// Clear `ko_point` when the board is successfully modified.
    pub fn place_setup_stone(
        &mut self,
        point: Point,
        stone: Option<Color>,
    ) -> Result<(), CoreError> {
        self.board.set(point, stone)?;
        self.ko_point = None;
        Ok(())
    }

    /// Apply batches of black and white setup stones (SGF `AB` / `AW`) without changing the turn.
    ///
    /// Validate every coordinate before applying; reject the whole batch if any coordinate is out of bounds.
    /// Preserve `ko_point` if both slices are empty.
    pub fn apply_setup(&mut self, black: &[Point], white: &[Point]) -> Result<(), CoreError> {
        if black.is_empty() && white.is_empty() {
            return Ok(());
        }
        for &point in black.iter().chain(white.iter()) {
            if !self.board.in_bounds(point) {
                return Err(CoreError::OutOfBounds {
                    point,
                    width: self.board.width(),
                    height: self.board.height(),
                });
            }
        }
        for &point in black {
            self.board.set(point, Some(Color::Black))?;
        }
        for &point in white {
            self.board.set(point, Some(Color::White))?;
        }
        self.ko_point = None;
        Ok(())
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

    /// Build a standard center-board ko shape; Black can capture White at `(2, 2)` by playing at `(3, 2)`.
    fn ko_position() -> Position {
        let mut pos = Position::square(9).unwrap();
        let blacks = [p(2, 1), p(1, 2), p(2, 3)];
        let whites = [p(3, 1), p(2, 2), p(4, 2), p(3, 3)];
        pos.apply_setup(&blacks, &whites).unwrap();
        pos
    }

    #[test]
    fn rejects_single_stone_suicide_without_mutating_state() {
        let mut pos = Position::square(9).unwrap();
        pos.apply_setup(&[], &[p(1, 0), p(0, 1)]).unwrap();

        let err = pos.play(Move::Play(p(0, 0))).unwrap_err();
        assert_eq!(err, CoreError::Suicide { point: p(0, 0) });
        assert_eq!(pos.board().get(p(0, 0)).unwrap(), None);
        assert_eq!(pos.next_player(), Color::Black);
        assert_eq!(pos.ko_point(), None);
        assert_eq!(pos.captures_black(), 0);
        assert!(!pos.is_legal(Color::Black, Move::Play(p(0, 0))));
    }

    #[test]
    fn rejects_multi_stone_suicide_and_preserves_existing_stone() {
        let mut pos = Position::square(9).unwrap();
        pos.apply_setup(&[p(0, 0)], &[p(0, 1), p(1, 1), p(2, 0)])
            .unwrap();

        let err = pos.play(Move::Play(p(1, 0))).unwrap_err();
        assert_eq!(err, CoreError::Suicide { point: p(1, 0) });
        assert_eq!(pos.board().get(p(0, 0)).unwrap(), Some(Color::Black));
        assert_eq!(pos.board().get(p(1, 0)).unwrap(), None);
        assert_eq!(pos.next_player(), Color::Black);
    }

    #[test]
    fn allows_move_into_surrounded_point_when_it_captures() {
        let mut pos = Position::square(9).unwrap();
        pos.apply_setup(&[p(1, 0)], &[p(0, 0), p(1, 1), p(0, 2)])
            .unwrap();

        let captured = pos.play(Move::Play(p(0, 1))).unwrap();
        assert_eq!(captured, vec![p(0, 0)]);
        assert_eq!(pos.board().get(p(0, 0)).unwrap(), None);
        assert_eq!(pos.board().get(p(0, 1)).unwrap(), Some(Color::Black));
        assert_eq!(pos.captures_black(), 1);
        assert_eq!(pos.next_player(), Color::White);
    }

    #[test]
    fn enforces_simple_ko_and_allows_recapture_after_ko_threat() {
        let mut pos = ko_position();

        // Black captures to create ko.
        let captured = pos.play(Move::Play(p(3, 2))).unwrap();
        assert_eq!(captured, vec![p(2, 2)]);
        assert_eq!(pos.ko_point(), Some(p(2, 2)));
        assert_eq!(pos.next_player(), Color::White);
        assert_eq!(pos.captures_black(), 1);

        // White's immediate recapture is blocked and the position remains unchanged.
        let err = pos.play(Move::Play(p(2, 2))).unwrap_err();
        assert_eq!(err, CoreError::KoViolation { point: p(2, 2) });
        assert_eq!(pos.board().get(p(2, 2)).unwrap(), None);
        assert_eq!(pos.board().get(p(3, 2)).unwrap(), Some(Color::Black));
        assert_eq!(pos.ko_point(), Some(p(2, 2)));
        assert_eq!(pos.next_player(), Color::White);
        assert_eq!(pos.captures_white(), 0);

        // Both players make ko threats and responses.
        assert!(pos.play(Move::Play(p(7, 7))).unwrap().is_empty());
        assert_eq!(pos.ko_point(), None);
        assert!(pos.play(Move::Play(p(7, 6))).unwrap().is_empty());
        assert_eq!(pos.ko_point(), None);

        // White recaptures successfully and creates a ko point in the opposite direction.
        let recaptured = pos.play(Move::Play(p(2, 2))).unwrap();
        assert_eq!(recaptured, vec![p(3, 2)]);
        assert_eq!(pos.ko_point(), Some(p(3, 2)));
        assert_eq!(pos.next_player(), Color::Black);
        assert_eq!(pos.captures_white(), 1);

        assert_eq!(
            pos.play(Move::Play(p(3, 2))).unwrap_err(),
            CoreError::KoViolation { point: p(3, 2) }
        );
    }

    #[test]
    fn pass_clears_ko_point_and_toggles_turn() {
        let mut pos = ko_position();
        pos.play(Move::Play(p(3, 2))).unwrap();
        assert_eq!(pos.ko_point(), Some(p(2, 2)));

        assert!(pos.play(Move::Pass).unwrap().is_empty());
        assert_eq!(pos.ko_point(), None);
        assert_eq!(pos.next_player(), Color::Black);

        assert!(pos.play(Move::Pass).unwrap().is_empty());
        assert_eq!(pos.next_player(), Color::White);

        let recaptured = pos.play(Move::Play(p(2, 2))).unwrap();
        assert_eq!(recaptured, vec![p(3, 2)]);
        assert_eq!(pos.ko_point(), Some(p(3, 2)));
    }

    #[test]
    fn snapback_is_not_treated_as_ko() {
        let mut pos = Position::square(9).unwrap();
        pos.apply_setup(
            &[p(0, 1), p(1, 1), p(2, 0)],
            &[p(1, 0), p(2, 1), p(0, 2), p(1, 2)],
        )
        .unwrap();

        // Black captures the single White stone, but its own group has three stones, so this is not simple ko.
        let captured = pos.play(Move::Play(p(0, 0))).unwrap();
        assert_eq!(captured, vec![p(1, 0)]);
        assert_eq!(pos.ko_point(), None);

        // White can immediately throw in and capture all three Black stones.
        let snapback = pos.play(Move::Play(p(1, 0))).unwrap();
        assert_eq!(sorted(snapback), vec![p(0, 0), p(0, 1), p(1, 1)]);
        assert_eq!(pos.ko_point(), None);
        assert_eq!(pos.captures_white(), 3);
    }

    #[test]
    fn multi_stone_capture_does_not_set_ko() {
        let mut pos = Position::square(9).unwrap();
        pos.apply_setup(
            &[p(3, 3), p(5, 3), p(4, 2), p(3, 5), p(5, 5), p(4, 6)],
            &[p(4, 3), p(4, 5)],
        )
        .unwrap();

        let captured = pos.play(Move::Play(p(4, 4))).unwrap();
        assert_eq!(sorted(captured), vec![p(4, 3), p(4, 5)]);
        assert_eq!(pos.ko_point(), None);
        assert_eq!(pos.captures_black(), 2);
    }

    #[test]
    fn consecutive_same_color_move_may_connect_ko() {
        let mut pos = ko_position();
        pos.play(Move::Play(p(3, 2))).unwrap();
        assert_eq!(pos.ko_point(), Some(p(2, 2)));
        assert_eq!(pos.next_player(), Color::White);

        // Simulate consecutive moves by the capturing player in an SGF ko sequence.
        assert!(
            pos.play_as(Color::Black, Move::Play(p(2, 2)))
                .unwrap()
                .is_empty()
        );
        assert_eq!(pos.board().get(p(2, 2)).unwrap(), Some(Color::Black));
        assert_eq!(pos.ko_point(), None);
        assert_eq!(pos.next_player(), Color::White);
    }

    #[test]
    fn setup_stones_do_not_switch_turn_and_reject_oob_atomically() {
        let mut pos = Position::square(19).unwrap();
        let handicap = [p(3, 3), p(15, 3), p(3, 15), p(15, 15)];
        pos.apply_setup(&handicap, &[p(9, 9)]).unwrap();

        assert_eq!(pos.next_player(), Color::Black);
        for pt in handicap {
            assert_eq!(pos.board().get(pt).unwrap(), Some(Color::Black));
        }
        assert_eq!(pos.board().get(p(9, 9)).unwrap(), Some(Color::White));

        pos.set_next_player(Color::White);
        pos.place_setup_stone(p(10, 10), Some(Color::Black))
            .unwrap();
        assert_eq!(pos.next_player(), Color::White);

        // Reject the entire batch if it contains an out-of-bounds coordinate; do not leave partial setup stones.
        assert!(matches!(
            pos.apply_setup(&[p(0, 0), p(19, 0)], &[]),
            Err(CoreError::OutOfBounds { .. })
        ));
        assert_eq!(pos.board().get(p(0, 0)).unwrap(), None);

        // Empty setup batches preserve the ko point; non-empty batches clear it.
        let mut ko = ko_position();
        ko.play(Move::Play(p(3, 2))).unwrap();
        ko.apply_setup(&[], &[]).unwrap();
        assert_eq!(ko.ko_point(), Some(p(2, 2)));
        ko.apply_setup(&[p(8, 8)], &[]).unwrap();
        assert_eq!(ko.ko_point(), None);
        assert_eq!(ko.next_player(), Color::White);
    }
}
