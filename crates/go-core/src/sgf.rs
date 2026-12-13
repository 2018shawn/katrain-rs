use crate::board::validate_board_size;
use crate::error::CoreError;
use crate::rules::normalize_komi_for_rules;
use crate::tree::{GameNode, GameTree};
use crate::types::{Color, GameInfo, Move, Point, Rules};

const UTF8_BOM: char = '\u{feff}';
const MAX_VARIATION_DEPTH: usize = 4096;

#[derive(Debug)]
struct RawProperty {
    offset: usize,
    ident: String,
    values: Vec<String>,
}

#[derive(Debug)]
struct RawNode {
    properties: Vec<RawProperty>,
}

#[derive(Debug)]
struct RawTree {
    offset: usize,
    nodes: Vec<RawNode>,
    variations: Vec<RawTree>,
}

impl Drop for RawTree {
    fn drop(&mut self) {
        let mut stack = std::mem::take(&mut self.variations);
        while let Some(mut subtree) = stack.pop() {
            stack.append(&mut subtree.variations);
        }
    }
}

fn sgf_error(offset: usize, message: impl Into<String>) -> CoreError {
    CoreError::InvalidSgf {
        offset,
        message: message.into(),
    }
}

struct Parser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        let pos = if input.starts_with(UTF8_BOM) {
            UTF8_BOM.len_utf8()
        } else {
            0
        };
        Self {
            input,
            bytes: input.as_bytes(),
            pos,
        }
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_char(&self) -> Option<char> {
        self.input.get(self.pos..)?.chars().next()
    }

    fn bump_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn unexpected_char_desc(&self) -> String {
        match self.peek_char() {
            Some(ch) => format!("{ch:?}"),
            None => "end of input".to_string(),
        }
    }

    fn skip_whitespace(&mut self) {
        loop {
            if self
                .peek_byte()
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c))
            {
                self.pos += 1;
                continue;
            }
            // Accept literal escaped line breaks (`\r` / `\n`) emitted outside property values by some exporters.
            if matches!(self.bytes.get(self.pos..), Some([b'\\', b'r' | b'n', ..])) {
                self.pos += 2;
                continue;
            }
            break;
        }
    }

    fn parse_collection(&mut self) -> Result<Vec<RawTree>, CoreError> {
        self.skip_whitespace();
        if self.peek_byte().is_none() {
            return Err(sgf_error(
                self.pos,
                "SGF input is empty; expected a game tree",
            ));
        }

        let mut trees = Vec::new();
        while let Some(byte) = self.peek_byte() {
            if byte != b'(' {
                return Err(sgf_error(
                    self.pos,
                    format!(
                        "Expected '(' to start a game tree, found {}",
                        self.unexpected_char_desc()
                    ),
                ));
            }
            trees.push(self.parse_game_tree()?);
            self.skip_whitespace();
        }
        Ok(trees)
    }

    fn parse_game_tree(&mut self) -> Result<RawTree, CoreError> {
        let mut stack: Vec<RawTree> = Vec::new();

        loop {
            if stack.len() >= MAX_VARIATION_DEPTH {
                return Err(sgf_error(
                    self.pos,
                    format!("Variation nesting exceeds the limit ({MAX_VARIATION_DEPTH})"),
                ));
            }

            let offset = self.pos;
            if self.peek_byte() != Some(b'(') {
                return Err(sgf_error(
                    self.pos,
                    format!("Expected '(', found {}", self.unexpected_char_desc()),
                ));
            }
            self.pos += 1;

            let nodes = self.parse_sequence()?;
            stack.push(RawTree {
                offset,
                nodes,
                variations: Vec::new(),
            });

            loop {
                self.skip_whitespace();
                match self.peek_byte() {
                    Some(b'(') => break,
                    Some(b')') => {
                        self.pos += 1;
                        let Some(finished) = stack.pop() else {
                            return Err(sgf_error(self.pos, "Invalid variation stack state"));
                        };
                        if let Some(parent) = stack.last_mut() {
                            parent.variations.push(finished);
                        } else {
                            return Ok(finished);
                        }
                    }
                    _ => {
                        return Err(sgf_error(
                            self.pos,
                            format!(
                                "Expected '(' (child variation) or ')' (end of variation), found {}",
                                self.unexpected_char_desc()
                            ),
                        ));
                    }
                }
            }
        }
    }

    fn parse_sequence(&mut self) -> Result<Vec<RawNode>, CoreError> {
        self.skip_whitespace();
        if self.peek_byte() != Some(b';') {
            return Err(sgf_error(
                self.pos,
                format!(
                    "Expected ';' to start a node, found {}",
                    self.unexpected_char_desc()
                ),
            ));
        }

        let mut nodes = Vec::new();
        while self.peek_byte() == Some(b';') {
            nodes.push(self.parse_node()?);
            self.skip_whitespace();
        }
        Ok(nodes)
    }

    fn parse_node(&mut self) -> Result<RawNode, CoreError> {
        self.pos += 1; // Skip ';'.
        let mut properties = Vec::new();

        loop {
            self.skip_whitespace();
            match self.peek_byte() {
                Some(b';' | b'(' | b')') | None => break,
                Some(b) if b.is_ascii_uppercase() => properties.push(self.parse_property()?),
                _ => {
                    return Err(sgf_error(
                        self.pos,
                        format!(
                            "Expected a property name, ';', '(' or ')', found {}",
                            self.unexpected_char_desc()
                        ),
                    ));
                }
            }
        }

        Ok(RawNode { properties })
    }

    fn parse_property(&mut self) -> Result<RawProperty, CoreError> {
        let offset = self.pos;
        let mut ident = String::new();

        // Support mixed-case SGF FF[1]-FF[3] property names (for example, CoPyright -> CP) by keeping uppercase letters only.
        while let Some(byte) = self.peek_byte() {
            if !byte.is_ascii_alphabetic() {
                break;
            }
            if byte.is_ascii_uppercase() {
                ident.push(char::from(byte));
            }
            self.pos += 1;
        }

        self.skip_whitespace();
        if self.peek_byte() != Some(b'[') {
            return Err(sgf_error(
                self.pos,
                format!(
                    "Property {ident:?} is missing a '[' value list, found {}",
                    self.unexpected_char_desc()
                ),
            ));
        }

        let mut values = Vec::new();
        while self.peek_byte() == Some(b'[') {
            values.push(self.parse_prop_value()?);
            self.skip_whitespace();
        }

        Ok(RawProperty {
            offset,
            ident,
            values,
        })
    }

    fn parse_prop_value(&mut self) -> Result<String, CoreError> {
        let start = self.pos;
        self.pos += 1; // Skip '['.
        let mut value = String::new();

        while let Some(ch) = self.bump_char() {
            match ch {
                ']' => return Ok(value),
                '\\' => {
                    let Some(escaped) = self.bump_char() else {
                        return Err(sgf_error(
                            start,
                            "Unexpected end of property value after escape character '\\'",
                        ));
                    };
                    match escaped {
                        // SGF FF[4] line continuation: remove a backslash immediately followed by a line break.
                        '\r' => {
                            if self.peek_byte() == Some(b'\n') {
                                self.pos += 1;
                            }
                        }
                        '\n' => {
                            if self.peek_byte() == Some(b'\r') {
                                self.pos += 1;
                            }
                        }
                        other => value.push(other),
                    }
                }
                '\r' => {
                    if self.peek_byte() == Some(b'\n') {
                        self.pos += 1;
                    }
                    value.push('\n');
                }
                '\n' => {
                    if self.peek_byte() == Some(b'\r') {
                        self.pos += 1;
                    }
                    value.push('\n');
                }
                other => value.push(other),
            }
        }

        Err(sgf_error(start, "Unterminated property value; missing ']'"))
    }
}

/// Parse SGF text and return the first game tree (the cursor remains at the root).
///
/// Validate subsequent game trees and trailing non-whitespace content instead of silently ignoring truncated or malformed input.
pub fn parse_sgf(input: &str) -> Result<GameTree, CoreError> {
    parse_sgf_collection(input)?
        .into_iter()
        .next()
        .ok_or_else(|| sgf_error(0, "SGF input is empty; expected a game tree"))
}

/// Parse an SGF collection containing one or more top-level game trees.
pub fn parse_sgf_collection(input: &str) -> Result<Vec<GameTree>, CoreError> {
    let mut parser = Parser::new(input);
    let raw_trees = parser.parse_collection()?;
    raw_trees.into_iter().map(build_game_tree).collect()
}

fn build_game_tree(raw_tree: RawTree) -> Result<GameTree, CoreError> {
    let Some(first_node) = raw_tree.nodes.first() else {
        return Err(sgf_error(
            raw_tree.offset,
            "Game tree is missing its root node",
        ));
    };
    let info = parse_game_info(first_node)?;
    let board_x = info.board_x;
    let board_y = info.board_y;

    let mut tree = GameTree::new(info);
    let root_id = tree.root();
    let mut stack = vec![(None, raw_tree)];

    while let Some((parent, mut subtree)) = stack.pop() {
        let offset = subtree.offset;
        let nodes = std::mem::take(&mut subtree.nodes);
        let variations = std::mem::take(&mut subtree.variations);
        let mut cursor = parent;
        for raw_node in nodes {
            let node_id = match cursor {
                None => root_id,
                Some(parent_id) => tree.append_child(parent_id, None).ok_or_else(|| {
                    sgf_error(offset, "Failed to append a child to the game tree")
                })?,
            };
            let node = tree
                .get_mut(node_id)
                .ok_or_else(|| sgf_error(offset, "Invalid game tree node index"))?;
            apply_raw_node(node, &raw_node, board_x, board_y)?;
            cursor = Some(node_id);
        }

        if let Some(tail_id) = cursor {
            for variation in variations.into_iter().rev() {
                stack.push((Some(tail_id), variation));
            }
        }
    }

    Ok(tree)
}

fn find_first_raw_value<'a>(properties: &'a [RawProperty], key: &str) -> Option<(usize, &'a str)> {
    properties
        .iter()
        .find(|prop| prop.ident == key)
        .and_then(|prop| prop.values.first().map(|v| (prop.offset, v.as_str())))
}

fn find_non_empty_trimmed(properties: &[RawProperty], key: &str) -> Option<String> {
    find_first_raw_value(properties, key)
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn parse_axis(axis: &str, raw: &str, label: &str, offset: usize) -> Result<u8, CoreError> {
    let trimmed = axis.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(sgf_error(offset, format!("Invalid {label} in SZ[{raw}]")));
    }
    trimmed
        .parse::<u8>()
        .map_err(|_| sgf_error(offset, format!("Invalid {label} in SZ[{raw}]")))
}

fn parse_board_size(raw: &str, offset: usize) -> Result<(u8, u8), CoreError> {
    let trimmed = raw.trim();
    let (width, height) = match trimmed.split_once(':') {
        Some((w_str, h_str)) => (
            parse_axis(w_str, raw, "board width", offset)?,
            parse_axis(h_str, raw, "board height", offset)?,
        ),
        None => {
            let size = parse_axis(trimmed, raw, "board size", offset)?;
            (size, size)
        }
    };
    validate_board_size(width, height)?;
    Ok((width, height))
}

fn parse_game_info(root: &RawNode) -> Result<GameInfo, CoreError> {
    let props = &root.properties;

    if let Some((offset, gm)) = find_first_raw_value(props, "GM") {
        let trimmed = gm.trim();
        if !trimmed.is_empty() && trimmed != "1" {
            return Err(sgf_error(
                offset,
                format!("Unsupported SGF game type GM[{gm}] (only Go GM[1] is supported)"),
            ));
        }
    }

    let (board_x, board_y) = match find_first_raw_value(props, "SZ") {
        Some((offset, raw)) if !raw.trim().is_empty() => parse_board_size(raw, offset)?,
        _ => (19, 19),
    };

    let application = find_non_empty_trimmed(props, "AP");
    let rules = Rules::parse_or_default(find_first_raw_value(props, "RU").map(|(_, value)| value));
    let raw_komi = find_first_raw_value(props, "KM").map(|(_, value)| value);
    let komi = normalize_komi_for_rules(raw_komi, rules);
    let handicap = find_first_raw_value(props, "HA")
        .and_then(|(_, raw)| raw.trim().parse::<u8>().ok())
        .unwrap_or(0);
    let rules = Rules::parse_or_default(find_first_raw_value(props, "RU").map(|(_, value)| value));

    Ok(GameInfo {
        board_x,
        board_y,
        komi,
        handicap,
        rules,
        player_black: find_non_empty_trimmed(props, "PB"),
        player_white: find_non_empty_trimmed(props, "PW"),
        result: find_non_empty_trimmed(props, "RE"),
        application,
    })
}

fn parse_point_list_value(
    raw: &str,
    board_x: u8,
    board_y: u8,
    offset: usize,
    out: &mut Vec<Point>,
) -> Result<(), CoreError> {
    if raw.is_empty() {
        return Ok(());
    }
    if let Some((start_str, end_str)) = raw.split_once(':') {
        let start = Point::from_sgf(start_str, board_x, board_y)?;
        let end = Point::from_sgf(end_str, board_x, board_y)?;
        if start.x > end.x || start.y > end.y {
            return Err(sgf_error(
                offset,
                format!("Invalid SGF compressed point range: {raw:?}"),
            ));
        }
        for y in start.y..=end.y {
            for x in start.x..=end.x {
                out.push(Point { x, y });
            }
        }
    } else {
        out.push(Point::from_sgf(raw, board_x, board_y)?);
    }
    Ok(())
}

fn parse_move_property(
    prop: &RawProperty,
    color: Color,
    board_x: u8,
    board_y: u8,
    slot: &mut Option<(Color, Move)>,
) -> Result<(), CoreError> {
    if slot.is_some() {
        return Err(sgf_error(
            prop.offset,
            "A node contains multiple move properties (B/W)",
        ));
    }
    let [raw_move] = prop.values.as_slice() else {
        return Err(sgf_error(
            prop.offset,
            format!(
                "Move property {} must contain exactly one value",
                prop.ident
            ),
        ));
    };
    let mv = Move::from_sgf(raw_move, board_x, board_y)?;
    *slot = Some((color, mv));
    Ok(())
}

fn parse_player_color(raw: &str, offset: usize) -> Result<Option<Color>, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else if trimmed.eq_ignore_ascii_case("B") {
        Ok(Some(Color::Black))
    } else if trimmed.eq_ignore_ascii_case("W") {
        Ok(Some(Color::White))
    } else {
        Err(sgf_error(
            offset,
            format!("Invalid next-player property PL[{raw}]"),
        ))
    }
}

fn apply_raw_node(
    node: &mut GameNode,
    raw: &RawNode,
    board_x: u8,
    board_y: u8,
) -> Result<(), CoreError> {
    for prop in &raw.properties {
        match prop.ident.as_str() {
            "B" => parse_move_property(prop, Color::Black, board_x, board_y, &mut node.play)?,
            "W" => parse_move_property(prop, Color::White, board_x, board_y, &mut node.play)?,
            "AB" => {
                for raw_point in &prop.values {
                    parse_point_list_value(
                        raw_point,
                        board_x,
                        board_y,
                        prop.offset,
                        &mut node.setup_black,
                    )?;
                }
            }
            "AW" => {
                for raw_point in &prop.values {
                    parse_point_list_value(
                        raw_point,
                        board_x,
                        board_y,
                        prop.offset,
                        &mut node.setup_white,
                    )?;
                }
            }
            "PL" => {
                let [raw_player] = prop.values.as_slice() else {
                    return Err(sgf_error(
                        prop.offset,
                        "Next-player property PL must contain exactly one value",
                    ));
                };
                if let Some(color) = parse_player_color(raw_player, prop.offset)? {
                    node.next_player = Some(color);
                }
            }
            "C" => {
                for text in &prop.values {
                    if !node.comment.is_empty() {
                        node.comment.push('\n');
                    }
                    node.comment.push_str(text);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: u8, y: u8) -> Point {
        Point { x, y }
    }

    fn mv(x: u8, y: u8) -> Move {
        Move::Play(pt(x, y))
    }

    fn assert_komi_eq(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() <= f32::EPSILON,
            "expected komi {expected}, got {actual}"
        );
    }

    #[test]
    fn parses_headers_independently_of_property_order_and_strips_bom() {
        let sgf = "\u{feff}(;KM[375]AB[ma][ai]HA[4]RU[中国规则]PB[黑方]PW[白方]RE[B+R]PL[W]AP[TXWQ:1.0]SZ[13:9])";
        let tree = parse_sgf(sgf).unwrap();

        assert_eq!(tree.current(), tree.root());
        assert_eq!(tree.info.board_x, 13);
        assert_eq!(tree.info.board_y, 9);
        assert_komi_eq(tree.info.komi, 7.5);
        assert_eq!(tree.info.handicap, 4);
        assert_eq!(tree.info.rules, Rules::Chinese);
        assert_eq!(tree.info.player_black.as_deref(), Some("黑方"));
        assert_eq!(tree.info.player_white.as_deref(), Some("白方"));
        assert_eq!(tree.info.result.as_deref(), Some("B+R"));
        assert_eq!(tree.info.application.as_deref(), Some("TXWQ:1.0"));

        let root = tree.get(tree.root()).unwrap();
        assert_eq!(root.setup_black, vec![pt(12, 0), pt(0, 8)]);
        assert_eq!(root.next_player, Some(Color::White));

        let fox = parse_sgf("(;KM[375]AP[foxwq:1.0]RU[JP])").unwrap();
        assert_komi_eq(fox.info.komi, 7.5);
        assert_eq!(fox.info.rules, Rules::Japanese);
        assert_eq!(fox.info.application.as_deref(), Some("foxwq:1.0"));

        let txwq_jp = parse_sgf("(;KM[650]RU[Japanese]AP[TXWQ])").unwrap();
        assert_komi_eq(txwq_jp.info.komi, 6.5);
        assert_eq!(txwq_jp.info.rules, Rules::Japanese);

        for resaved_app in ["GNU Go:3.8", "KaTrain:1.19.0"] {
            let sgf = format!("(;AP[{resaved_app}]RU[Chinese]KM[375])");
            let parsed = parse_sgf(&sgf).unwrap();
            assert_komi_eq(parsed.info.komi, 7.5);
        }

        let no_app = parse_sgf("(;KM[375])").unwrap();
        assert_komi_eq(no_app.info.komi, 7.5);
        assert_eq!(no_app.info.application, None);

        let fallback = parse_sgf("(;SZ[]KM[]HA[bad]PB[  ]PW[]RE[])").unwrap();
        assert_eq!(fallback.info.board_x, 19);
        assert_eq!(fallback.info.board_y, 19);
        assert_komi_eq(fallback.info.komi, 6.5);
        assert_eq!(fallback.info.handicap, 0);
        assert_eq!(fallback.info.player_black, None);
        assert_eq!(fallback.info.player_white, None);
        assert_eq!(fallback.info.result, None);
    }

    #[test]
    fn parses_nested_variations_preserving_sibling_order() {
        let sgf = "(;GM[1]FF[4];B[pd](;W[dd](;B[pp])(;B[dp];W[qn]))(;W[dq];B[co]))";
        let tree = parse_sgf(sgf).unwrap();
        let root = tree.get(tree.root()).unwrap();
        assert_eq!(root.play, None);
        assert_eq!(root.children.len(), 1);

        let m1 = tree.get(root.children[0]).unwrap();
        assert_eq!(m1.play, Some((Color::Black, mv(15, 3))));
        assert_eq!(m1.depth, 1);
        assert_eq!(m1.children.len(), 2);

        let v1 = tree.get(m1.children[0]).unwrap();
        let v2 = tree.get(m1.children[1]).unwrap();
        assert_eq!(v1.play, Some((Color::White, mv(3, 3))));
        assert_eq!(v1.depth, 2);
        assert_eq!(v2.play, Some((Color::White, mv(3, 16))));
        assert_eq!(v2.depth, 2);

        let v1a = tree.get(v1.children[0]).unwrap();
        let v1b = tree.get(v1.children[1]).unwrap();
        let v1b1 = tree.get(v1b.children[0]).unwrap();
        assert_eq!(v1a.play, Some((Color::Black, mv(15, 15))));
        assert_eq!(v1b.play, Some((Color::Black, mv(3, 15))));
        assert_eq!(v1b1.play, Some((Color::White, mv(16, 13))));
        assert_eq!(v1b1.depth, 4);

        let v2a = tree.get(v2.children[0]).unwrap();
        assert_eq!(v2a.play, Some((Color::Black, mv(2, 14))));
        assert_eq!(v2a.depth, 3);
    }

    #[test]
    fn parses_multi_value_and_compressed_setup_stones() {
        let sgf = "(;SZ[9] AB[dd] [fd] AB[] AB[aa:cb] AW[gg][hh:hh])";
        let tree = parse_sgf(sgf).unwrap();
        let root = tree.get(tree.root()).unwrap();

        assert_eq!(
            root.setup_black,
            vec![
                pt(3, 3),
                pt(5, 3),
                pt(0, 0),
                pt(1, 0),
                pt(2, 0),
                pt(0, 1),
                pt(1, 1),
                pt(2, 1),
            ]
        );
        assert_eq!(root.setup_white, vec![pt(6, 6), pt(7, 7)]);
    }

    #[test]
    fn handles_comment_escapes_chinese_text_and_line_endings() {
        let escaped = r#"(;C[黑棋打入\[好手\]，结尾反斜杠\\])"#;
        let tree = parse_sgf(escaped).unwrap();
        assert_eq!(
            tree.get(tree.root()).unwrap().comment,
            "黑棋打入[好手]，结尾反斜杠\\"
        );

        let newlines = "(\n;C[a\\\nb\\\r\nc\r\nd\re\n\rf]C[第二段]\r\n)";
        let tree = parse_sgf(newlines).unwrap();
        assert_eq!(
            tree.get(tree.root()).unwrap().comment,
            "abc\nd\ne\nf\n第二段"
        );
    }

    #[test]
    fn parses_empty_nodes_passes_interior_pl_and_ff3_ident() {
        let empty = parse_sgf("(;)").unwrap();
        assert!(empty.get(empty.root()).unwrap().children.is_empty());

        let seq = parse_sgf("(;CoPyright[2026];;B[]PL[b];W[tt]PL[];)").unwrap();
        let root = seq.get(seq.root()).unwrap();
        let n1 = seq.get(root.children[0]).unwrap();
        let n2 = seq.get(n1.children[0]).unwrap();
        let n3 = seq.get(n2.children[0]).unwrap();
        let n4 = seq.get(n3.children[0]).unwrap();

        assert_eq!(n1.play, None);
        assert_eq!(n2.play, Some((Color::Black, Move::Pass)));
        assert_eq!(n2.next_player, Some(Color::Black));
        assert_eq!(n3.play, Some((Color::White, Move::Pass)));
        assert_eq!(n3.next_player, None);
        assert_eq!(n4.play, None);

        let board20 = parse_sgf("(;SZ[20];B[tt])").unwrap();
        let first = board20
            .get(board20.get(board20.root()).unwrap().children[0])
            .unwrap();
        assert_eq!(first.play, Some((Color::Black, mv(19, 19))));
    }

    #[test]
    fn parses_multi_game_collection() {
        let input = "(;PB[Alpha];B[aa])\n(;PB[Beta];B[bb])";
        let games = parse_sgf_collection(input).unwrap();
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].info.player_black.as_deref(), Some("Alpha"));
        assert_eq!(games[1].info.player_black.as_deref(), Some("Beta"));

        let first = parse_sgf(input).unwrap();
        assert_eq!(first.info.player_black.as_deref(), Some("Alpha"));
    }

    #[test]
    fn rejects_malformed_sgf_and_nesting_overflow() {
        let cases = [
            "",
            "   \r\n  ",
            "()",
            "(;B[aa]",
            "(;B[aa]))",
            "(;B[aa])junk",
            "((;B[aa]))",
            "(;bad[1])",
            "(;B)",
            "(;C[unclosed)",
            r#"(;C[unclosed\])"#,
            r#"(;C[eof\"#,
            "(;B[aa]W[bb])",
            "(;B[aa][bb])",
            "(;GM[2];B[aa])",
            "(;PL[X])",
            "(;PL[B][W])",
            "(;AB[ba:aa])",
            "(;SZ[abc])",
            "(;SZ[19:19:19])",
            "(;SZ[+19])",
        ];
        for bad in cases {
            assert!(
                matches!(parse_sgf(bad), Err(CoreError::InvalidSgf { .. })),
                "expected InvalidSgf for {bad:?}"
            );
        }

        let deep = format!(
            "{}{}",
            "(;".repeat(MAX_VARIATION_DEPTH + 1),
            ")".repeat(MAX_VARIATION_DEPTH + 1)
        );
        match parse_sgf(&deep).unwrap_err() {
            CoreError::InvalidSgf { message, .. } => assert!(message.contains("nesting")),
            other => panic!("expected nesting InvalidSgf, got {other:?}"),
        }
    }

    #[test]
    fn rejects_invalid_board_size_and_coordinates() {
        assert!(matches!(
            parse_sgf("(;SZ[0])"),
            Err(CoreError::InvalidBoardSize { .. })
        ));
        assert!(matches!(
            parse_sgf("(;SZ[26])"),
            Err(CoreError::InvalidBoardSize { .. })
        ));
        assert!(matches!(
            parse_sgf("(;AB[jj]SZ[9])"),
            Err(CoreError::OutOfBounds { .. })
        ));
        assert!(matches!(
            parse_sgf("(;B[z1])"),
            Err(CoreError::InvalidSgfCoord { .. })
        ));
    }

    #[test]
    fn tolerates_literal_escaped_newlines_outside_values_and_deep_nesting() {
        let escaped_nl = r"(;GM[1]FF[4]\r\nSZ[19]\n;B[pd]\r;W[dd])";
        let tree = parse_sgf(escaped_nl).unwrap();
        let m1 = tree.get(tree.root()).unwrap().children[0];
        let m2 = tree.get(m1).unwrap().children[0];
        assert_eq!(tree.get(m1).unwrap().play, Some((Color::Black, mv(15, 3))));
        assert_eq!(tree.get(m2).unwrap().play, Some((Color::White, mv(3, 3))));

        for bad in [r"(;GM[1]\xSZ[19])", r"(;GM[1]\tSZ[19])", r"(;GM[1]\)"] {
            assert!(
                matches!(parse_sgf(bad), Err(CoreError::InvalidSgf { .. })),
                "expected InvalidSgf for {bad:?}"
            );
        }

        let deep = format!("{}{}", "(;".repeat(300), ")".repeat(300));
        let deep_tree = parse_sgf(&deep).unwrap();
        let mut cursor = deep_tree.root();
        while let Some(&child) = deep_tree.get(cursor).unwrap().children.first() {
            cursor = child;
        }
        assert_eq!(deep_tree.get(cursor).unwrap().depth, 299);
    }
}
