use go_core::{
    Color, GameTree, Move, NodeId, Point, Rules, export_sgf, parse_sgf, parse_sgf_collection,
    replay_position,
};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_REPORTED_PER_BUCKET: usize = 20;

struct BuiltinCase {
    name: &'static str,
    sgf: &'static str,
    expected_games: usize,
}

#[derive(Default)]
struct FileOutcome {
    games: usize,
    nodes: usize,
    parse_error: Option<String>,
    structure_errors: Vec<String>,
    roundtrip_errors: Vec<String>,
    mainline_replay_errors: Vec<String>,
    variation_replay_errors: Vec<String>,
    komi_counts: BTreeMap<String, usize>,
}

#[derive(Default)]
struct CorpusReport {
    total_files: usize,
    utf8_files: usize,
    total_games: usize,
    total_nodes: usize,
    io_errors: Vec<String>,
    non_utf8: Vec<String>,
    panics: Vec<String>,
    parse_errors: Vec<String>,
    structure_errors: Vec<String>,
    roundtrip_errors: Vec<String>,
    mainline_replay_errors: Vec<String>,
    variation_replay_errors: Vec<String>,
    komi_counts: BTreeMap<String, usize>,
}

impl CorpusReport {
    fn merge(&mut self, outcome: FileOutcome) {
        self.total_games += outcome.games;
        self.total_nodes += outcome.nodes;
        if let Some(err) = outcome.parse_error {
            self.parse_errors.push(err);
        }
        self.structure_errors.extend(outcome.structure_errors);
        self.roundtrip_errors.extend(outcome.roundtrip_errors);
        self.mainline_replay_errors
            .extend(outcome.mainline_replay_errors);
        self.variation_replay_errors
            .extend(outcome.variation_replay_errors);
        for (key, count) in outcome.komi_counts {
            *self.komi_counts.entry(key).or_insert(0) += count;
        }
    }

    fn has_failures(&self, strict_variations: bool) -> bool {
        !self.io_errors.is_empty()
            || !self.non_utf8.is_empty()
            || !self.panics.is_empty()
            || !self.parse_errors.is_empty()
            || !self.structure_errors.is_empty()
            || !self.roundtrip_errors.is_empty()
            || !self.mainline_replay_errors.is_empty()
            || (strict_variations && !self.variation_replay_errors.is_empty())
    }
}

fn verify_tree_structure(tree: &GameTree) -> Result<usize, String> {
    let root_id = tree.root();
    let Some(root) = tree.get(root_id) else {
        return Err(format!(
            "Root node NodeId({}) is missing or deleted",
            root_id.0
        ));
    };
    if root.parent.is_some() {
        return Err(format!(
            "Root node has an invalid parent: {:?}",
            root.parent
        ));
    }
    if root.depth != 0 {
        return Err(format!("Root node depth should be 0, got {}", root.depth));
    }

    let mut visited = HashSet::new();
    let mut stack = vec![root_id];
    while let Some(node_id) = stack.pop() {
        if !visited.insert(node_id) {
            return Err(format!(
                "Cycle or duplicate reference detected: NodeId({})",
                node_id.0
            ));
        }
        let Some(node) = tree.get(node_id) else {
            return Err(format!("Node NodeId({}) is inaccessible", node_id.0));
        };
        let expected_child_depth = node
            .depth
            .checked_add(1)
            .ok_or_else(|| format!("Depth overflow at node NodeId({})", node_id.0))?;
        for &child_id in node.children.iter().rev() {
            let Some(child) = tree.get(child_id) else {
                return Err(format!(
                    "NodeId({}) references invalid child NodeId({})",
                    node_id.0, child_id.0
                ));
            };
            if child.parent != Some(node_id) {
                return Err(format!(
                    "NodeId({}) has parent {:?}, expected Some(NodeId({}))",
                    child_id.0, child.parent, node_id.0
                ));
            }
            if child.depth != expected_child_depth {
                return Err(format!(
                    "NodeId({}) has depth {}, expected {expected_child_depth}",
                    child_id.0, child.depth
                ));
            }
            stack.push(child_id);
        }
    }

    Ok(visited.len())
}

fn mainline_leaf_id(tree: &GameTree) -> NodeId {
    let mut cursor = tree.root();
    while let Some(first_child) = tree
        .get(cursor)
        .and_then(|node| node.children.first().copied())
    {
        cursor = first_child;
    }
    cursor
}

fn verify_mainline_and_variation_replays(tree: &GameTree) -> (Option<String>, Option<String>) {
    let mainline_leaf = mainline_leaf_id(tree);
    let format_err = |leaf_id: NodeId, err: go_core::CoreError| {
        let depth = tree.get(leaf_id).map_or(0, |node| node.depth);
        format!(
            "Failed to replay leaf node NodeId({}) (depth={depth}): {err}",
            leaf_id.0
        )
    };

    let mainline_err = replay_position(tree, mainline_leaf)
        .err()
        .map(|err| format_err(mainline_leaf, err));

    let mut variation_err = None;
    for leaf_id in collect_leaf_ids(tree) {
        if leaf_id == mainline_leaf {
            continue;
        }
        if let Err(err) = replay_position(tree, leaf_id) {
            variation_err = Some(format_err(leaf_id, err));
            break;
        }
    }

    (mainline_err, variation_err)
}

fn check_trees_equivalent(left: &GameTree, right: &GameTree) -> Result<(), String> {
    if left.info != right.info {
        return Err(format!(
            "GameInfo mismatch: left={:?}, right={:?}",
            left.info, right.info
        ));
    }
    let mut stack = vec![(left.root(), right.root())];
    while let Some((lid, rid)) = stack.pop() {
        let ln = left
            .get(lid)
            .ok_or_else(|| format!("Original tree is missing node NodeId({})", lid.0))?;
        let rn = right
            .get(rid)
            .ok_or_else(|| format!("Round-trip tree is missing node NodeId({})", rid.0))?;
        if ln.play != rn.play
            || ln.setup_black != rn.setup_black
            || ln.setup_white != rn.setup_white
            || ln.next_player != rn.next_player
            || ln.comment != rn.comment
            || ln.depth != rn.depth
            || ln.children.len() != rn.children.len()
        {
            return Err(format!(
                "Node content mismatch (orig=NodeId({}), reparsed=NodeId({}))",
                lid.0, rid.0
            ));
        }
        for (&lc, &rc) in ln.children.iter().zip(rn.children.iter()).rev() {
            stack.push((lc, rc));
        }
    }
    Ok(())
}

fn collect_leaf_ids(tree: &GameTree) -> Vec<NodeId> {
    let mut leaves = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node_id) = stack.pop() {
        let Some(node) = tree.get(node_id) else {
            continue;
        };
        if node.children.is_empty() {
            leaves.push(node_id);
        } else {
            for &child_id in node.children.iter().rev() {
                stack.push(child_id);
            }
        }
    }
    leaves
}

fn verify_export_roundtrip(tree: &GameTree) -> Result<GameTree, String> {
    let first_export = export_sgf(tree).map_err(|err| format!("First SGF export failed: {err}"))?;
    let reparsed =
        parse_sgf(&first_export).map_err(|err| format!("Failed to reparse exported SGF: {err}"))?;
    check_trees_equivalent(tree, &reparsed)?;
    let second_export =
        export_sgf(&reparsed).map_err(|err| format!("Second SGF export failed: {err}"))?;
    if first_export != second_export {
        return Err("Second export is not idempotent".to_string());
    }
    Ok(reparsed)
}

fn inspect_sgf_text(label: &str, content: &str) -> FileOutcome {
    let mut outcome = FileOutcome::default();
    let trees = match parse_sgf_collection(content) {
        Ok(trees) if !trees.is_empty() => trees,
        Ok(_) => {
            outcome.parse_error = Some(format!("{label}: parser returned an empty collection"));
            return outcome;
        }
        Err(err) => {
            outcome.parse_error = Some(format!("{label}: {err}"));
            return outcome;
        }
    };

    outcome.games = trees.len();
    for (game_idx, tree) in trees.iter().enumerate() {
        let tag = format!("{label}#{}", game_idx + 1);
        match verify_tree_structure(tree) {
            Ok(node_count) => outcome.nodes += node_count,
            Err(err) => {
                outcome.structure_errors.push(format!("{tag}: {err}"));
                continue;
            }
        }
        if let Err(err) = verify_export_roundtrip(tree) {
            outcome.roundtrip_errors.push(format!("{tag}: {err}"));
        }
        let (mainline_err, variation_err) = verify_mainline_and_variation_replays(tree);
        if let Some(err) = mainline_err {
            outcome.mainline_replay_errors.push(format!("{tag}: {err}"));
        }
        if let Some(err) = variation_err {
            outcome
                .variation_replay_errors
                .push(format!("{tag}: {err}"));
        }
        let komi_key = format!("({}, {})", tree.info.rules, tree.info.komi);
        *outcome.komi_counts.entry(komi_key).or_insert(0) += 1;
    }
    outcome
}

fn collect_sgf_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)
            .map_err(|err| format!("Failed to read directory {}: {err}", dir.display()))?;
        for entry_res in entries {
            let entry = entry_res
                .map_err(|err| format!("Failed to iterate directory {}: {err}", dir.display()))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|err| format!("Failed to read file type for {}: {err}", path.display()))?;
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("sgf"))
            {
                files.push(path);
            }
        }
    }

    files.sort();
    Ok(files)
}

fn panic_payload_to_string(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        (*msg).to_string()
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        msg.clone()
    } else {
        "Unknown panic payload".to_string()
    }
}

fn print_bucket(title: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    eprintln!(
        "\n[{title}] {} items (showing the first {}):",
        items.len(),
        items.len().min(MAX_REPORTED_PER_BUCKET)
    );
    for item in items.iter().take(MAX_REPORTED_PER_BUCKET) {
        eprintln!("  - {item}");
    }
}

fn builtin_cases() -> Vec<BuiltinCase> {
    vec![
        BuiltinCase {
            name: "ogs_sabaki_variations_and_markup",
            sgf: concat!(
                "(;GM[1]FF[4]CA[UTF-8]AP[Sabaki:0.52.2]SZ[19]RU[chinese-ogs]KM[7.5]",
                "DT[2026-03-15]EV[Online Match]PB[Alice]BR[3d]PW[Bob]WR[3d]",
                "TM[600]OT[5x30 byo-yomi]RE[B+2.5]",
                ";B[pd]BL[598.2];W[dd]WL[595.0]",
                ";B[pp]BL[592.1]C[星位开局 (含括号;分号)]",
                ";W[dp]WL[589.4]TR[pd]SQ[dd]CR[pp]MA[dp]LB[qf:A][nc:B]",
                "(;B[fq];W[cn];B[jp])",
                "(;B[qf];W[nc](;B[qd];W[pb])(;B[rd];W[qc])))",
            ),
            expected_games: 1,
        },
        BuiltinCase {
            name: "txwq_bom_crlf_komi_375",
            sgf: concat!(
                "\u{feff}(;GM[1]FF[4]CA[UTF-8]KM[375]HA[0]RU[中国规则]",
                "PB[柯\\[测试\\]]PW[申\\\\测试]RE[W+R]SZ[19]AP[TXWQ:1.0]\r\n",
                ";B[qd]C[第一行\\\r\n第二行：打入\\[好手\\]，尾部反斜杠\\\\]\r\n",
                ";W[dc]\r\n;B[pq]\r\n;W[oc]\r\n;B[cp]\r\n;W[pe])",
            ),
            expected_games: 1,
        },
        BuiltinCase {
            name: "foxwq_explicit_app_isolation",
            sgf: concat!(
                "(;GM[1]FF[4]AP[foxwq:2.1]SZ[19]RU[JP]KM[375]",
                "PB[FoxBlack]PW[FoxWhite]RE[B+T]",
                ";B[dd];W[pp];B[dp];W[pd])",
            ),
            expected_games: 1,
        },
        BuiltinCase {
            name: "kgs_handicap_4_japanese",
            sgf: concat!(
                "(;GM[1]FF[4]AP[CGoban:3]SZ[19]HA[4]KM[0.5]RU[Japanese]",
                "AB[dd][pd][dp][pp]PB[Student]PW[Teacher]RE[W+4.5]",
                ";W[qf];B[nc];W[rd];B[qc])",
            ),
            expected_games: 1,
        },
        BuiltinCase {
            name: "tsumego_compressed_setup_ko_and_variations",
            sgf: concat!(
                "(;GM[1]FF[4]SZ[9]RU[Chinese]KM[0]",
                "AB[aa:ca][cb][bc][cd]AW[db][cc][ec][dd]",
                ";B[dc]",
                "(;W[hh];B[hg];W[cc])",
                "(;B[cc])",
                "(;W[gg]PL[W];W[gh]))",
            ),
            expected_games: 1,
        },
        BuiltinCase {
            name: "ff3_mixed_case_and_legacy_pass",
            sgf: concat!(
                "(;GaMe[1]FileFormat[3]SiZe[9]KoMi[5.5]RUles[Japanese]",
                "CoPyright[1996]AddBlack[cc][gg]",
                ";;Black[ee];White[tt];Black[];)",
            ),
            expected_games: 1,
        },
        BuiltinCase {
            name: "rectangular_13x9_aga",
            sgf: "(;GM[1]FF[4]SZ[13:9]RU[AGA]KM[6.5];B[aa];W[ma];B[ai];W[mi])",
            expected_games: 1,
        },
        BuiltinCase {
            name: "board_20x20_tt_is_play",
            sgf: "(;GM[1]FF[4]SZ[20]RU[Tromp-Taylor]KM[7.5];B[tt];W[aa])",
            expected_games: 1,
        },
        BuiltinCase {
            name: "multi_game_collection",
            sgf: "(;SZ[9]PB[G1B]PW[G1W];B[ee];W[cc])\n\n(;SZ[13]PB[G2B]PW[G2W];B[gg](;W[dd])(;W[jj]))\n",
            expected_games: 2,
        },
        BuiltinCase {
            name: "foxwq_literal_crlf_delimiters",
            sgf: r"(;GM[1]FF[4]\r\nSZ[19]\r\nGN[测试 <解说>]\r\n;B[pd]\r\n;W[dd])",
            expected_games: 1,
        },
        BuiltinCase {
            name: "txwq_japanese_komi_650",
            sgf: "(;GM[1]FF[4]AP[TXWQ]SZ[19]RU[Japanese]KM[650]HA[0];B[pd];W[dd])",
            expected_games: 1,
        },
        BuiltinCase {
            name: "resaved_txwq_chinese_komi_375",
            sgf: "(;GM[1]FF[4]AP[KaTrain:1.19.0]SZ[19]RU[Chinese]KM[375]HA[0];B[pd];W[dd])",
            expected_games: 1,
        },
    ]
}

#[test]
fn builtin_real_world_sgf_corpus_roundtrips_and_replays() {
    for case in builtin_cases() {
        let trees = parse_sgf_collection(case.sgf)
            .unwrap_or_else(|err| panic!("Failed to parse sample {}: {err}", case.name));
        assert_eq!(
            trees.len(),
            case.expected_games,
            "Unexpected game count for sample {}",
            case.name
        );

        for (idx, tree) in trees.iter().enumerate() {
            verify_tree_structure(tree).unwrap_or_else(|err| {
                panic!(
                    "Invalid structure in sample {}#{}: {err}",
                    case.name,
                    idx + 1
                )
            });
            let reparsed = verify_export_roundtrip(tree).unwrap_or_else(|err| {
                panic!(
                    "Round trip failed for sample {}#{}: {err}",
                    case.name,
                    idx + 1
                )
            });

            let orig_leaves = collect_leaf_ids(tree);
            let repr_leaves = collect_leaf_ids(&reparsed);
            assert_eq!(orig_leaves.len(), repr_leaves.len());
            for (orig_leaf, repr_leaf) in orig_leaves.into_iter().zip(repr_leaves) {
                let orig_pos = replay_position(tree, orig_leaf).unwrap_or_else(|err| {
                    panic!(
                        "Failed to replay original-tree leaf NodeId({}) in sample {}#{}: {err}",
                        orig_leaf.0,
                        case.name,
                        idx + 1
                    )
                });
                let repr_pos = replay_position(&reparsed, repr_leaf).unwrap_or_else(|err| {
                    panic!(
                        "Failed to replay round-trip-tree leaf NodeId({}) in sample {}#{}: {err}",
                        repr_leaf.0,
                        case.name,
                        idx + 1
                    )
                });
                assert_eq!(
                    orig_pos,
                    repr_pos,
                    "Leaf position differs after round trip for sample {}#{}",
                    case.name,
                    idx + 1
                );
            }
        }
    }
}

#[test]
fn builtin_dialect_semantics_match_expectations() {
    let cases = builtin_cases();
    let get_case = |name: &str| {
        cases
            .iter()
            .find(|case| case.name == name)
            .unwrap_or_else(|| panic!("Missing sample {name}"))
            .sgf
    };

    let txwq = parse_sgf(get_case("txwq_bom_crlf_komi_375")).unwrap();
    assert_eq!(txwq.info.rules, Rules::Chinese);
    assert!((txwq.info.komi - 7.5).abs() <= f32::EPSILON);
    assert_eq!(txwq.info.player_black.as_deref(), Some("柯[测试]"));
    assert_eq!(txwq.info.player_white.as_deref(), Some("申\\测试"));
    let first_move = txwq.get(txwq.root()).unwrap().children[0];
    assert_eq!(
        txwq.get(first_move).unwrap().comment,
        "第一行第二行：打入[好手]，尾部反斜杠\\"
    );

    let foxwq = parse_sgf(get_case("foxwq_explicit_app_isolation")).unwrap();
    assert_eq!(foxwq.info.rules, Rules::Japanese);
    assert!((foxwq.info.komi - 7.5).abs() <= f32::EPSILON);

    let txwq_jp = parse_sgf(get_case("txwq_japanese_komi_650")).unwrap();
    assert_eq!(txwq_jp.info.rules, Rules::Japanese);
    assert!((txwq_jp.info.komi - 6.5).abs() <= f32::EPSILON);

    let resaved = parse_sgf(get_case("resaved_txwq_chinese_komi_375")).unwrap();
    assert_eq!(resaved.info.rules, Rules::Chinese);
    assert!((resaved.info.komi - 7.5).abs() <= f32::EPSILON);

    let handicap = parse_sgf(get_case("kgs_handicap_4_japanese")).unwrap();
    assert_eq!(
        handicap.current_position().unwrap().next_player(),
        Color::White
    );

    let board20 = parse_sgf(get_case("board_20x20_tt_is_play")).unwrap();
    let b20_first = board20.get(board20.root()).unwrap().children[0];
    assert_eq!(
        board20.get(b20_first).unwrap().play,
        Some((Color::Black, Move::Play(Point { x: 19, y: 19 })))
    );
}

#[test]
fn malformed_and_corrupted_sgfs_return_errors_without_panicking() {
    let deep_nesting = format!("{}{}", "(;".repeat(4_100), ")".repeat(4_100));
    let samples = [
        "",
        "   \r\n\t ",
        "\u{feff}   ",
        "(",
        ")",
        "()",
        "(;B[aa]",
        "(;B[aa]))",
        "((;B[aa]))",
        "(;B[aa])trailing",
        "leading(;B[aa])",
        "(;b[aa])",
        "(;B)",
        "(;C[unclosed)",
        r"(;C[escaped\])",
        r"(;C[dangling\",
        "(;B[aa]W[bb])",
        "(;B[aa][bb])",
        "(;GM[2];B[aa])",
        "(;PL[Z])",
        "(;AB[cc:aa])",
        "(;SZ[0])",
        "(;SZ[26])",
        "(;SZ[19:0])",
        "(;SZ[abc])",
        "(;SZ[1:2:3])",
        "(;SZ[9];B[jj])",
        "(;B[1a])",
        r"(;GM[1]\xSZ[19])",
        r"(;GM[1]\)",
        deep_nesting.as_str(),
    ];

    for sample in samples {
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| parse_sgf_collection(sample)));
        let parsed =
            outcome.unwrap_or_else(|_| panic!("Malformed input caused a panic: {sample:?}"));
        assert!(
            parsed.is_err(),
            "Malformed input unexpectedly parsed successfully: {sample:?}"
        );
    }
}

#[test]
#[ignore = "Requires a real SGF directory (set KATRAIN_SGF_CORPUS_DIR or add files under crates/go-core/tests/fixtures/real)"]
fn batch_regression_on_real_sgf_corpus() {
    let corpus_dir = std::env::var_os("KATRAIN_SGF_CORPUS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/real"));

    assert!(
        corpus_dir.is_dir(),
        "Real SGF directory not found: {} (create it and add .sgf files, or set KATRAIN_SGF_CORPUS_DIR)",
        corpus_dir.display()
    );

    let files = collect_sgf_files(&corpus_dir).unwrap_or_else(|err| panic!("{err}"));
    assert!(
        !files.is_empty(),
        "No .sgf files found in directory {}",
        corpus_dir.display()
    );

    let started = Instant::now();
    let mut report = CorpusReport {
        total_files: files.len(),
        ..CorpusReport::default()
    };

    for path in &files {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) => {
                report.io_errors.push(format!("{}: {err}", path.display()));
                continue;
            }
        };
        let content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(err) => {
                report.non_utf8.push(format!(
                    "{} (invalid UTF-8 at byte offset {})",
                    path.display(),
                    err.utf8_error().valid_up_to()
                ));
                continue;
            }
        };

        report.utf8_files += 1;
        let label = path.display().to_string();
        match panic::catch_unwind(AssertUnwindSafe(|| inspect_sgf_text(&label, &content))) {
            Ok(outcome) => report.merge(outcome),
            Err(payload) => report
                .panics
                .push(format!("{label}: {}", panic_payload_to_string(payload))),
        }
    }

    eprintln!(
        "=== SGF Batch Regression Report ({}) ===\nFiles: {} (UTF-8: {}, non-UTF-8: {}) | Games: {} | Nodes: {} | Elapsed: {:.2?}",
        corpus_dir.display(),
        report.total_files,
        report.utf8_files,
        report.non_utf8.len(),
        report.total_games,
        report.total_nodes,
        started.elapsed(),
    );
    eprintln!("Rules and komi distribution: {:?}", report.komi_counts);

    print_bucket("PANIC", &report.panics);
    print_bucket("I/O errors", &report.io_errors);
    print_bucket("Non-UTF-8 encoding", &report.non_utf8);
    print_bucket("Parse failures", &report.parse_errors);
    print_bucket("Tree structure errors", &report.structure_errors);
    print_bucket("Export round-trip mismatches", &report.roundtrip_errors);

    let strict_variations = std::env::var_os("KATRAIN_SGF_STRICT_VARIATIONS")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    print_bucket(
        "Main-line position replay failures",
        &report.mainline_replay_errors,
    );
    print_bucket(
        "Variation position replay failures (warnings by default; set KATRAIN_SGF_STRICT_VARIATIONS=1 to fail)",
        &report.variation_replay_errors,
    );

    assert!(
        !report.has_failures(strict_variations),
        "Real-game batch regression reported failures; see the categories above"
    );
}

#[test]
fn deep_variation_nesting_over_256_roundtrips_and_replays() {
    let mut sgf = String::from("(;GM[1]FF[4]SZ[19]");
    for step in 0..300_usize {
        sgf.push_str(["(;B[])(;B[]", "(;W[])(;W[]"][step % 2]);
    }
    sgf.push_str(&")".repeat(301));

    let tree = parse_sgf(&sgf).unwrap();
    assert_eq!(verify_tree_structure(&tree).unwrap(), 601);
    let reparsed = verify_export_roundtrip(&tree).unwrap();

    let deepest = |t: &GameTree| {
        let mut cursor = t.root();
        while let Some(last_child) = t.get(cursor).and_then(|n| n.children.last().copied()) {
            cursor = last_child;
        }
        cursor
    };
    let orig_leaf = deepest(&tree);
    let repr_leaf = deepest(&reparsed);
    assert_eq!(tree.get(orig_leaf).unwrap().depth, 300);
    assert_eq!(
        replay_position(&tree, orig_leaf).unwrap(),
        replay_position(&reparsed, repr_leaf).unwrap()
    );
}
