use crate::board::Board;
use crate::error::CoreError;
use crate::types::{Color, Move, Point};
use serde::{Deserialize, Serialize};

/// 附带行棋权、简单劫点与累计提子数的完整对局局面。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    board: Board,
    next_player: Color,
    ko_point: Option<Point>,
    captures_black: u32,
    captures_white: u32,
}

impl Position {
    /// 创建指定宽高的空局面，默认黑先。
    pub fn new(width: u8, height: u8) -> Result<Self, CoreError> {
        Ok(Self {
            board: Board::new(width, height)?,
            next_player: Color::Black,
            ko_point: None,
            captures_black: 0,
            captures_white: 0,
        })
    }

    /// 创建正方形空局面，默认黑先。
    pub fn square(size: u8) -> Result<Self, CoreError> {
        Self::new(size, size)
    }

    pub fn board(&self) -> &Board {
        &self.board
    }

    pub const fn next_player(&self) -> Color {
        self.next_player
    }

    /// 显式设定下一手行棋方（例如让子局或读取 SGF `PL` 属性后调用）。
    pub fn set_next_player(&mut self, color: Color) {
        self.next_player = color;
    }

    /// 返回当前禁止 `next_player` 立即提回的简单劫点。
    pub const fn ko_point(&self) -> Option<Point> {
        self.ko_point
    }

    /// 黑方累计提走的对方（白）棋子数。
    pub const fn captures_black(&self) -> u32 {
        self.captures_black
    }

    /// 白方累计提走的对方（黑）棋子数。
    pub const fn captures_white(&self) -> u32 {
        self.captures_white
    }

    /// 由当前 `next_player` 执行一手合法着法或停一手，返回被提棋子列表。
    pub fn play(&mut self, mv: Move) -> Result<Vec<Point>, CoreError> {
        self.play_as(self.next_player, mv)
    }

    /// 指定行棋方执行一手合法着法或停一手（用于重放可能出现同色连下的 SGF 棋谱）。
    ///
    /// 若返回 `Err`，局面状态保持不变。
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
        // 仅拦截轮次方的立即提回，避免 SGF 中提劫方连续粘劫时被误判。
        if self.ko_point == Some(point) && color == self.next_player {
            return Err(CoreError::KoViolation { point });
        }

        let captured = self.board.place_and_capture(color, point)?;
        let self_group = self.board.group_at(point)?;

        if captured.is_empty() && self_group.as_ref().is_none_or(|g| g.liberties.is_empty()) {
            self.board.set(point, None)?;
            return Err(CoreError::Suicide { point });
        }

        // 简单劫充要条件（合法局面上）：仅提对方 1 子，且己方新落子为单子并仅剩该被提点 1 口气。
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

    /// 检查 `color` 执行 `mv` 是否合法，不修改当前局面。
    pub fn is_legal(&self, color: Color, mv: Move) -> bool {
        let mut trial = self.clone();
        trial.play_as(color, mv).is_ok()
    }

    /// 放置或清除单个固定摆子（对应 SGF 摆子属性），不触发提子校验与轮次切换。
    ///
    /// 成功修改棋盘后会清空 `ko_point`。
    pub fn place_setup_stone(
        &mut self,
        point: Point,
        stone: Option<Color>,
    ) -> Result<(), CoreError> {
        self.board.set(point, stone)?;
        self.ko_point = None;
        Ok(())
    }

    /// 批量应用固定黑白摆子（对应 SGF 的 `AB` / `AW`），不触发轮次切换。
    ///
    /// 写入前统一校验所有坐标，任一坐标越界时整批拒绝；若切片均为空则原样保留 `ko_point`。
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

    /// 构造标准中腹劫形，黑落 `(3, 2)` 即可提掉白 `(2, 2)`。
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

        // 黑提劫
        let captured = pos.play(Move::Play(p(3, 2))).unwrap();
        assert_eq!(captured, vec![p(2, 2)]);
        assert_eq!(pos.ko_point(), Some(p(2, 2)));
        assert_eq!(pos.next_player(), Color::White);
        assert_eq!(pos.captures_black(), 1);

        // 白立即提回被拦截，状态不变
        let err = pos.play(Move::Play(p(2, 2))).unwrap_err();
        assert_eq!(err, CoreError::KoViolation { point: p(2, 2) });
        assert_eq!(pos.board().get(p(2, 2)).unwrap(), None);
        assert_eq!(pos.board().get(p(3, 2)).unwrap(), Some(Color::Black));
        assert_eq!(pos.ko_point(), Some(p(2, 2)));
        assert_eq!(pos.next_player(), Color::White);
        assert_eq!(pos.captures_white(), 0);

        // 双方寻劫、应劫
        assert!(pos.play(Move::Play(p(7, 7))).unwrap().is_empty());
        assert_eq!(pos.ko_point(), None);
        assert!(pos.play(Move::Play(p(7, 6))).unwrap().is_empty());
        assert_eq!(pos.ko_point(), None);

        // 白成功回提并反向产生劫点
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

        // 黑提掉扑入的单白子，但自身连成 3 子块，不构成简单劫
        let captured = pos.play(Move::Play(p(0, 0))).unwrap();
        assert_eq!(captured, vec![p(1, 0)]);
        assert_eq!(pos.ko_point(), None);

        // 白可立即倒扑提走 3 颗黑子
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

        // 模拟 SGF 中提劫方连续落子粘劫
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

        // 含越界坐标时整批失败，不残留部分摆子
        assert!(matches!(
            pos.apply_setup(&[p(0, 0), p(19, 0)], &[]),
            Err(CoreError::OutOfBounds { .. })
        ));
        assert_eq!(pos.board().get(p(0, 0)).unwrap(), None);

        // 空摆子保留劫点，非空摆子清空劫点
        let mut ko = ko_position();
        ko.play(Move::Play(p(3, 2))).unwrap();
        ko.apply_setup(&[], &[]).unwrap();
        assert_eq!(ko.ko_point(), Some(p(2, 2)));
        ko.apply_setup(&[p(8, 8)], &[]).unwrap();
        assert_eq!(ko.ko_point(), None);
        assert_eq!(ko.next_player(), Color::White);
    }
}
