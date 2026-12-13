use crate::error::CoreError;
use crate::position::Position;
use crate::tree::{GameNode, GameTree, NodeId};
use crate::types::Color;

/// Replay the unique path from the root to `target` and return the complete position at that node.
///
/// Apply each node in this order:
/// 1. Apply setup stones `AB` / `AW` in batches (preserve the current simple-ko point if both are empty).
/// 2. If the root has fixed handicap stones (`HA >= 2`, at least one black stone, and no white stones)
///    and no explicit `PL`, set White to play; free-handicap games without root setup stones remain Black to play.
/// 3. If the node contains a move or pass, apply it with `Position::play_as` (supporting consecutive moves by the same color).
/// 4. If the node explicitly declares `PL`, override the next player after applying the node.
pub fn replay_position(tree: &GameTree, target: NodeId) -> Result<Position, CoreError> {
    let path = tree.path_from_root(target);
    if path.is_empty() {
        return Err(CoreError::InvalidNode { node_id: target });
    }

    let mut pos = Position::new(tree.info.board_x, tree.info.board_y)?;
    for (index, node_id) in path.into_iter().enumerate() {
        let node = tree
            .get(node_id)
            .ok_or(CoreError::InvalidNode { node_id })?;
        apply_node(&mut pos, node, index == 0, tree.info.handicap)?;
    }
    Ok(pos)
}

fn apply_node(
    pos: &mut Position,
    node: &GameNode,
    is_root: bool,
    handicap: u8,
) -> Result<(), CoreError> {
    pos.apply_setup(&node.setup_black, &node.setup_white)?;
    if is_root
        && handicap >= 2
        && !node.setup_black.is_empty()
        && node.setup_white.is_empty()
        && node.next_player.is_none()
    {
        pos.set_next_player(Color::White);
    }
    if let Some((color, mv)) = node.play {
        pos.play_as(color, mv)?;
    }
    if let Some(color) = node.next_player {
        pos.set_next_player(color);
    }
    Ok(())
}

impl GameTree {
    /// Rebuild the complete position at the specified node, including the board, next player, simple-ko point, and capture totals.
    pub fn position_at(&self, target: NodeId) -> Result<Position, CoreError> {
        replay_position(self, target)
    }

    /// Rebuild the complete position at the node pointed to by `current()`.
    pub fn current_position(&self) -> Result<Position, CoreError> {
        replay_position(self, self.current())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sgf::parse_sgf;
    use crate::types::Point;

    fn pt(x: u8, y: u8) -> Point {
        Point { x, y }
    }

    #[test]
    fn replays_mainline_and_isolates_sibling_variations() {
        let mut tree = parse_sgf("(;SZ[9]AW[aa];B[ba](;B[ab])(;W[ab]))").unwrap();
        let root = tree.root();
        let m1 = tree.get(root).unwrap().children[0];
        let v_capture = tree.get(m1).unwrap().children[0];
        let v_save = tree.get(m1).unwrap().children[1];

        let root_pos = tree.position_at(root).unwrap();
        assert_eq!(root_pos.board().get(pt(0, 0)).unwrap(), Some(Color::White));
        assert_eq!(root_pos.next_player(), Color::Black);

        let cap_pos = replay_position(&tree, v_capture).unwrap();
        assert_eq!(cap_pos.board().get(pt(0, 0)).unwrap(), None);
        assert_eq!(cap_pos.board().get(pt(1, 0)).unwrap(), Some(Color::Black));
        assert_eq!(cap_pos.board().get(pt(0, 1)).unwrap(), Some(Color::Black));
        assert_eq!(cap_pos.captures_black(), 1);
        assert_eq!(cap_pos.next_player(), Color::White);

        let save_pos = tree.position_at(v_save).unwrap();
        assert_eq!(save_pos.board().get(pt(0, 0)).unwrap(), Some(Color::White));
        assert_eq!(save_pos.board().get(pt(0, 1)).unwrap(), Some(Color::White));
        assert_eq!(save_pos.captures_black(), 0);
        assert_eq!(save_pos.next_player(), Color::Black);

        assert!(tree.set_current(v_capture));
        assert_eq!(tree.current_position().unwrap(), cap_pos);
    }

    #[test]
    fn handles_fixed_handicap_free_handicap_and_explicit_pl() {
        let fixed = parse_sgf("(;SZ[19]HA[4]AB[dd][pd][dp][pp])").unwrap();
        let fixed_pos = fixed.current_position().unwrap();
        assert_eq!(fixed_pos.next_player(), Color::White);
        assert_eq!(
            fixed_pos.board().get(pt(15, 3)).unwrap(),
            Some(Color::Black)
        );

        let forced_black = parse_sgf("(;SZ[19]HA[4]AB[dd][pd][dp][pp]PL[B])").unwrap();
        assert_eq!(
            forced_black.current_position().unwrap().next_player(),
            Color::Black
        );

        let free_handicap = parse_sgf("(;SZ[19]HA[2];B[pd];B[dp])").unwrap();
        assert_eq!(
            free_handicap.current_position().unwrap().next_player(),
            Color::Black
        );
        let b1 = free_handicap.get(free_handicap.root()).unwrap().children[0];
        let b2 = free_handicap.get(b1).unwrap().children[0];
        assert_eq!(
            free_handicap.position_at(b2).unwrap().next_player(),
            Color::White
        );

        let tsumego = parse_sgf("(;SZ[9]AB[dd][ed]AW[df][ef])").unwrap();
        assert_eq!(
            tsumego.current_position().unwrap().next_player(),
            Color::Black
        );

        let interior_pl = parse_sgf("(;SZ[9];B[ee]PL[B])").unwrap();
        let n1 = interior_pl.get(interior_pl.root()).unwrap().children[0];
        assert_eq!(
            interior_pl.position_at(n1).unwrap().next_player(),
            Color::Black
        );
    }

    #[test]
    fn preserves_ko_across_empty_node_and_rejects_immediate_recapture() {
        let sgf = "(;SZ[9]AB[cb][bc][cd]AW[db][cc][ec][dd];B[dc];C[思考中];W[cc])";
        let tree = parse_sgf(sgf).unwrap();
        let capture_node = tree.get(tree.root()).unwrap().children[0];
        let comment_node = tree.get(capture_node).unwrap().children[0];
        let illegal_recapture = tree.get(comment_node).unwrap().children[0];

        let after_comment = tree.position_at(comment_node).unwrap();
        assert_eq!(after_comment.ko_point(), Some(pt(2, 2)));
        assert_eq!(after_comment.captures_black(), 1);
        assert_eq!(after_comment.next_player(), Color::White);

        assert_eq!(
            tree.position_at(illegal_recapture).unwrap_err(),
            CoreError::KoViolation { point: pt(2, 2) }
        );
    }

    #[test]
    fn matches_replayed_positions_after_export_roundtrip() {
        let sgf = "(;SZ[9]HA[2]AB[cg][gc];W[ee](;B[ec];W[eg])(;B[ce];W[ge]))";
        let original = parse_sgf(sgf).unwrap();
        let reparsed = parse_sgf(&original.to_sgf().unwrap()).unwrap();

        let orig_m1 = original.get(original.root()).unwrap().children[0];
        let repr_m1 = reparsed.get(reparsed.root()).unwrap().children[0];
        for branch in 0..2 {
            let orig_b = original.get(orig_m1).unwrap().children[branch];
            let orig_leaf = original.get(orig_b).unwrap().children[0];
            let repr_b = reparsed.get(repr_m1).unwrap().children[branch];
            let repr_leaf = reparsed.get(repr_b).unwrap().children[0];
            assert_eq!(
                original.position_at(orig_leaf).unwrap(),
                reparsed.position_at(repr_leaf).unwrap()
            );
        }
    }

    #[test]
    fn rejects_invalid_deleted_nodes_and_illegal_moves() {
        let mut tree = parse_sgf("(;SZ[9];B[dd];W[ee])").unwrap();
        let m1 = tree.get(tree.root()).unwrap().children[0];
        let m2 = tree.get(m1).unwrap().children[0];
        tree.delete_subtree(m1);

        assert_eq!(
            tree.position_at(m1).unwrap_err(),
            CoreError::InvalidNode { node_id: m1 }
        );
        assert_eq!(
            tree.position_at(m2).unwrap_err(),
            CoreError::InvalidNode { node_id: m2 }
        );
        assert_eq!(
            tree.position_at(NodeId(999)).unwrap_err(),
            CoreError::InvalidNode {
                node_id: NodeId(999),
            }
        );

        let occupied = parse_sgf("(;SZ[9];B[dd];W[dd])").unwrap();
        let o1 = occupied.get(occupied.root()).unwrap().children[0];
        let o2 = occupied.get(o1).unwrap().children[0];
        assert_eq!(
            occupied.position_at(o2).unwrap_err(),
            CoreError::PointOccupied { point: pt(3, 3) }
        );

        let suicide = parse_sgf("(;SZ[9]AW[ba][ab];B[aa])").unwrap();
        let s1 = suicide.get(suicide.root()).unwrap().children[0];
        assert_eq!(
            suicide.position_at(s1).unwrap_err(),
            CoreError::Suicide { point: pt(0, 0) }
        );
    }
}
