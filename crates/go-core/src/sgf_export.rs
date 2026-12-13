use crate::board::validate_board_size;
use crate::error::CoreError;
use crate::rules::DEFAULT_KOMI;
use crate::tree::{GameNode, GameTree, NodeId};
use crate::types::{Color, GameInfo, Point};
use std::collections::HashSet;
use std::fmt::Write as _;

enum SerializeFrame {
    OpenTree(NodeId),
    CloseParen,
}

fn sanitize_komi(raw: f32) -> f32 {
    if !raw.is_finite() {
        DEFAULT_KOMI
    } else if raw == 0.0 {
        0.0
    } else {
        raw
    }
}

fn push_escaped_sgf_text(out: &mut String, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.push_str(r"\\"),
            ']' => out.push_str(r"\]"),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' => {
                if chars.peek() == Some(&'\r') {
                    chars.next();
                }
                out.push('\n');
            }
            other => out.push(other),
        }
    }
}

fn write_optional_text_prop(out: &mut String, ident: &str, value: Option<&str>) {
    if let Some(trimmed) = value.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(ident);
        out.push('[');
        push_escaped_sgf_text(out, trimmed);
        out.push(']');
    }
}

fn write_root_header(out: &mut String, info: &GameInfo) {
    out.push_str("GM[1]FF[4]CA[UTF-8]");
    if info.board_x == info.board_y {
        let _ = write!(out, "SZ[{}]", info.board_x);
    } else {
        let _ = write!(out, "SZ[{}:{}]", info.board_x, info.board_y);
    }
    write_optional_text_prop(out, "AP", info.application.as_deref());
    let _ = write!(out, "RU[{}]", info.rules.as_katago_str());
    let _ = write!(out, "KM[{}]", sanitize_komi(info.komi));
    if info.handicap > 0 {
        let _ = write!(out, "HA[{}]", info.handicap);
    }
    write_optional_text_prop(out, "PB", info.player_black.as_deref());
    write_optional_text_prop(out, "PW", info.player_white.as_deref());
    write_optional_text_prop(out, "RE", info.result.as_deref());
}

fn write_point_list_prop(
    out: &mut String,
    ident: &str,
    points: &[Point],
    board_x: u8,
    board_y: u8,
) -> Result<(), CoreError> {
    if points.is_empty() {
        return Ok(());
    }
    out.push_str(ident);
    for &point in points {
        let coord = point.to_sgf(board_x, board_y)?;
        out.push('[');
        out.push_str(&coord);
        out.push(']');
    }
    Ok(())
}

fn write_node(
    out: &mut String,
    node: &GameNode,
    info: &GameInfo,
    is_root: bool,
) -> Result<(), CoreError> {
    out.push(';');
    if is_root {
        write_root_header(out, info);
    }
    write_point_list_prop(out, "AB", &node.setup_black, info.board_x, info.board_y)?;
    write_point_list_prop(out, "AW", &node.setup_white, info.board_x, info.board_y)?;
    if let Some((color, mv)) = node.play {
        let coord = mv.to_sgf(info.board_x, info.board_y)?;
        out.push_str(match color {
            Color::Black => "B[",
            Color::White => "W[",
        });
        out.push_str(&coord);
        out.push(']');
    }
    if let Some(color) = node.next_player {
        out.push_str(match color {
            Color::Black => "PL[B]",
            Color::White => "PL[W]",
        });
    }
    if !node.comment.is_empty() {
        out.push_str("C[");
        push_escaped_sgf_text(out, &node.comment);
        out.push(']');
    }
    Ok(())
}

/// Serialize a game tree iteratively as SGF FF[4] text (including only live nodes and preserving branch order).
pub fn export_sgf(tree: &GameTree) -> Result<String, CoreError> {
    validate_board_size(tree.info.board_x, tree.info.board_y)?;
    let root_id = tree.root();
    if tree.get(root_id).is_none() {
        return Err(CoreError::InvalidNode { node_id: root_id });
    }

    let mut out = String::new();
    let mut visited = HashSet::new();
    let mut stack = vec![SerializeFrame::OpenTree(root_id)];

    while let Some(frame) = stack.pop() {
        match frame {
            SerializeFrame::CloseParen => out.push(')'),
            SerializeFrame::OpenTree(start_id) => {
                out.push('(');
                stack.push(SerializeFrame::CloseParen);

                let mut cursor = Some(start_id);
                while let Some(node_id) = cursor {
                    if !visited.insert(node_id) {
                        return Err(CoreError::InvalidNode { node_id });
                    }
                    let node = tree
                        .get(node_id)
                        .ok_or(CoreError::InvalidNode { node_id })?;
                    write_node(&mut out, node, &tree.info, node_id == root_id)?;

                    let live_children: Vec<NodeId> = node
                        .children
                        .iter()
                        .copied()
                        .filter(|&child_id| tree.get(child_id).is_some())
                        .collect();
                    match live_children.as_slice() {
                        [] => cursor = None,
                        [only_child] => cursor = Some(*only_child),
                        branches => {
                            for &child_id in branches.iter().rev() {
                                stack.push(SerializeFrame::OpenTree(child_id));
                            }
                            cursor = None;
                        }
                    }
                }
            }
        }
    }

    Ok(out)
}

impl GameTree {
    /// Export the current game tree as SGF FF[4] text.
    pub fn to_sgf(&self) -> Result<String, CoreError> {
        export_sgf(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sgf::parse_sgf;
    use crate::types::{Move, Rules};

    fn assert_trees_equivalent(left: &GameTree, right: &GameTree) {
        assert_eq!(left.info, right.info);
        let mut stack = vec![(left.root(), right.root())];
        while let Some((lid, rid)) = stack.pop() {
            let ln = left.get(lid).unwrap();
            let rn = right.get(rid).unwrap();
            assert_eq!(ln.play, rn.play);
            assert_eq!(ln.setup_black, rn.setup_black);
            assert_eq!(ln.setup_white, rn.setup_white);
            assert_eq!(ln.next_player, rn.next_player);
            assert_eq!(ln.comment, rn.comment);
            assert_eq!(ln.depth, rn.depth);
            assert_eq!(ln.children.len(), rn.children.len());
            for (&lc, &rc) in ln.children.iter().zip(rn.children.iter()).rev() {
                stack.push((lc, rc));
            }
        }
    }

    #[test]
    fn roundtrips_headers_nested_variations_setup_pass_pl_and_escapes() {
        let sgf = concat!(
            "(;KM[375]AB[ma][ai]AW[dd]HA[4]RU[中国规则]",
            r"PB[黑\[方\]]PW[白\\方]RE[B+R]PL[W]AP[TXWQ:1.0]SZ[13:9]",
            ";W[cc]",
            "(;B[ff];W[];;B[gg])",
            "(;B[ch]PL[B]C[试下\\[1\\]\n路径\\\\a];B[di]))",
        );

        let original = parse_sgf(sgf).unwrap();
        let exported = original.to_sgf().unwrap();
        let reparsed = parse_sgf(&exported).unwrap();

        assert_trees_equivalent(&original, &reparsed);
        assert_eq!(reparsed.to_sgf().unwrap(), exported);
    }

    #[test]
    fn preserves_app_and_normalized_komi_on_roundtrip() {
        let cases = [
            (
                "(;KM[375]AP[foxwq:1.0]RU[JP])",
                "foxwq:1.0",
                Rules::Japanese,
                7.5,
            ),
            (
                "(;KM[650]AP[TXWQ]RU[Japanese])",
                "TXWQ",
                Rules::Japanese,
                6.5,
            ),
            (
                "(;KM[375]AP[GNU Go:3.8]RU[Chinese])",
                "GNU Go:3.8",
                Rules::Chinese,
                7.5,
            ),
            (
                "(;KM[375]AP[KaTrain:1.19.0]RU[Chinese])",
                "KaTrain:1.19.0",
                Rules::Chinese,
                7.5,
            ),
        ];
        for (sgf, expected_app, expected_rules, expected_komi) in cases {
            let original = parse_sgf(sgf).unwrap();
            let exported = export_sgf(&original).unwrap();
            let reparsed = parse_sgf(&exported).unwrap();

            assert_eq!(reparsed.info.application.as_deref(), Some(expected_app));
            assert_eq!(reparsed.info.rules, expected_rules);
            assert!((reparsed.info.komi - expected_komi).abs() <= f32::EPSILON);
        }
    }

    #[test]
    fn omits_deleted_subtrees_and_flattens_remaining_single_branch() {
        let mut tree = parse_sgf("(;SZ[19];B[pd](;W[dd])(;W[dq]))").unwrap();
        let root = tree.root();
        let m1 = tree.get(root).unwrap().children[0];
        let v1 = tree.get(m1).unwrap().children[0];
        tree.delete_subtree(v1);

        let exported = tree.to_sgf().unwrap();
        assert_eq!(
            exported,
            "(;GM[1]FF[4]CA[UTF-8]SZ[19]RU[chinese]KM[6.5];B[pd];W[dq])"
        );
        let reparsed = parse_sgf(&exported).unwrap();
        assert_trees_equivalent(&tree, &reparsed);
    }

    #[test]
    fn exports_empty_tree_and_normalizes_special_header_values() {
        let default_tree = GameTree::new(GameInfo::default());
        assert_eq!(
            default_tree.to_sgf().unwrap(),
            "(;GM[1]FF[4]CA[UTF-8]SZ[19]RU[chinese]KM[6.5])"
        );

        let info = GameInfo {
            komi: -0.0,
            player_black: Some("   ".to_string()),
            player_white: Some(String::new()),
            result: Some("\t".to_string()),
            application: Some(String::new()),
            ..GameInfo::default()
        };
        let zero_sgf = GameTree::new(info).to_sgf().unwrap();
        assert!(zero_sgf.contains("KM[0]"));
        for tag in ["PB[", "PW[", "RE[", "AP["] {
            assert!(
                !zero_sgf.contains(tag),
                "unexpected tag {tag} in {zero_sgf}"
            );
        }
        let reparsed = parse_sgf(&zero_sgf).unwrap();
        assert_eq!(reparsed.info.komi, 0.0);
        assert!(reparsed.info.komi.is_sign_positive());

        for non_finite in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let tree = GameTree::new(GameInfo {
                komi: non_finite,
                ..GameInfo::default()
            });
            assert!(tree.to_sgf().unwrap().contains("KM[6.5]"));
        }
    }

    #[test]
    fn normalizes_crlf_and_cr_in_manually_constructed_comments() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        tree.get_mut(root).unwrap().comment = "a\r\nb\rc\n\rd".to_string();

        let reparsed = parse_sgf(&tree.to_sgf().unwrap()).unwrap();
        assert_eq!(reparsed.get(reparsed.root()).unwrap().comment, "a\nb\nc\nd");
    }

    #[test]
    fn rejects_invalid_board_size_and_oob_coordinates() {
        let bad_size = GameTree::new(GameInfo {
            board_x: 0,
            ..GameInfo::default()
        });
        assert!(matches!(
            bad_size.to_sgf(),
            Err(CoreError::InvalidBoardSize { .. })
        ));

        let mut bad_setup = GameTree::new(GameInfo::default());
        let root = bad_setup.root();
        bad_setup
            .get_mut(root)
            .unwrap()
            .setup_black
            .push(Point { x: 19, y: 0 });
        assert!(matches!(
            bad_setup.to_sgf(),
            Err(CoreError::OutOfBounds { .. })
        ));
    }

    #[test]
    fn exports_deep_mainline_iteratively() {
        let mut tree = GameTree::new(GameInfo::default());
        let mut cursor = tree.root();
        for step in 0..1_000_u32 {
            let color = if step % 2 == 0 {
                Color::Black
            } else {
                Color::White
            };
            cursor = tree
                .append_child(cursor, Some((color, Move::Pass)))
                .unwrap();
        }

        let exported = tree.to_sgf().unwrap();
        let reparsed = parse_sgf(&exported).unwrap();
        assert_trees_equivalent(&tree, &reparsed);
    }
}
