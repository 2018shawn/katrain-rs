mod en;
mod ja;
mod ko;
mod zh_cn;

use crate::fonts::CjkScript;
use go_core::Color;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Active UI display language resolved for the current session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Language {
    #[default]
    En,
    ZhCn,
    Ja,
    Ko,
}

impl Language {
    pub(crate) const ALL: [Self; 4] = [Self::En, Self::ZhCn, Self::Ja, Self::Ko];

    /// Always rendered in the language's own script so users can switch back from any locale.
    pub(crate) const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::ZhCn => "简体中文",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
        }
    }

    /// Preferred CJK glyph fallback order matching this UI language.
    pub(crate) const fn cjk_script(self) -> CjkScript {
        match self {
            Self::En | Self::ZhCn => CjkScript::Sc,
            Self::Ja => CjkScript::Ja,
            Self::Ko => CjkScript::Ko,
        }
    }

    /// Static localized labels for the active language.
    pub(crate) const fn strings(self) -> &'static Strings {
        match self {
            Self::En => &en::STRINGS,
            Self::ZhCn => &zh_cn::STRINGS,
            Self::Ja => &ja::STRINGS,
            Self::Ko => &ko::STRINGS,
        }
    }

    const fn color_name(self, color: Color) -> &'static str {
        let s = self.strings();
        match color {
            Color::Black => s.black,
            Color::White => s.white,
        }
    }

    /// Compact side label suited to narrow move headers and hints.
    const fn short_color_name(self, color: Color) -> &'static str {
        match (self, color) {
            (Self::En, Color::Black) => "Black",
            (Self::En, Color::White) => "White",
            (Self::ZhCn, Color::Black) => "黑",
            (Self::ZhCn, Color::White) => "白",
            (Self::Ja, Color::Black) => "黒",
            (Self::Ja, Color::White) => "白",
            (Self::Ko, Color::Black) => "흑",
            (Self::Ko, Color::White) => "백",
        }
    }

    pub(crate) const fn layout_mode_label(self, is_wide: bool) -> &'static str {
        let s = self.strings();
        if is_wide {
            s.layout_wide
        } else {
            s.layout_compact
        }
    }

    /// Translates a canonical KataGo rule identifier (e.g. `"chinese"`, `"japanese"`).
    fn known_rules_name(self, katago_rule: &str) -> Option<&'static str> {
        let s = self.strings();
        if katago_rule.eq_ignore_ascii_case("chinese") {
            Some(s.rules_chinese)
        } else if katago_rule.eq_ignore_ascii_case("japanese") {
            Some(s.rules_japanese)
        } else if katago_rule.eq_ignore_ascii_case("korean") {
            Some(s.rules_korean)
        } else if katago_rule.eq_ignore_ascii_case("aga") {
            Some(s.rules_aga)
        } else if katago_rule.eq_ignore_ascii_case("tromp-taylor") {
            Some(s.rules_tromp_taylor)
        } else {
            None
        }
    }

    pub(crate) fn board_size_label(self, size: u8) -> String {
        match self {
            Self::En => format!("{size}×{size}"),
            Self::ZhCn | Self::Ja => format!("{size}路"),
            Self::Ko => format!("{size}줄"),
        }
    }

    pub(crate) fn captures_label(self, captures: u32) -> String {
        match self {
            Self::En => format!("Captures {captures}"),
            Self::ZhCn => format!("提子 {captures}"),
            Self::Ja => format!("アゲハマ {captures}"),
            Self::Ko => format!("사석 {captures}"),
        }
    }

    pub(crate) fn move_turn_label(self, depth: u32, next_player: Option<Color>) -> String {
        let s = self.strings();
        let turn = match next_player {
            Some(Color::Black) => s.turn_black,
            Some(Color::White) => s.turn_white,
            None => s.turn_replay_error,
        };
        match self {
            Self::En => format!("Move {depth} · {turn}"),
            Self::ZhCn => format!("第 {depth} 手 · {turn}"),
            Self::Ja => format!("{depth}手目 · {turn}"),
            Self::Ko => format!("{depth}수 · {turn}"),
        }
    }

    pub(crate) fn board_meta_label(
        self,
        width: u8,
        height: u8,
        katago_rule: &str,
        komi: f32,
    ) -> String {
        let rules = self.known_rules_name(katago_rule).unwrap_or(katago_rule);
        match self {
            Self::En => format!("{width}×{height} · {rules} · Komi {komi:.1}"),
            Self::ZhCn => format!("{width}×{height} · {rules} · 贴目 {komi:.1}"),
            Self::Ja => format!("{width}×{height} · {rules} · コミ {komi:.1}"),
            Self::Ko => format!("{width}×{height} · {rules} · 덤 {komi:.1}"),
        }
    }

    pub(crate) fn handicap_label(self, handicap: u8) -> String {
        match self {
            Self::En => format!("Handicap: {handicap}"),
            Self::ZhCn => format!("让子：{handicap}"),
            Self::Ja => format!("置石: {handicap}子"),
            Self::Ko => format!("접바둑: {handicap}점"),
        }
    }

    pub(crate) fn result_label(self, result: &str) -> String {
        match self {
            Self::En => format!("Result: {result}"),
            Self::ZhCn => format!("结果：{result}"),
            Self::Ja => format!("結果: {result}"),
            Self::Ko => format!("결과: {result}"),
        }
    }

    pub(crate) fn status_right_label(
        self,
        mode_label: &str,
        width_px: u32,
        height_px: u32,
    ) -> String {
        let idle = self.strings().idle_zero_polling;
        match self {
            Self::En => format!("{mode_label} | Board {width_px}×{height_px} px | {idle}"),
            Self::ZhCn => format!("{mode_label} | 棋盘 {width_px}×{height_px} px | {idle}"),
            Self::Ja => format!("{mode_label} | 盤面 {width_px}×{height_px} px | {idle}"),
            Self::Ko => format!("{mode_label} | 바둑판 {width_px}×{height_px} px | {idle}"),
        }
    }

    pub(crate) fn engine_paths_missing_hint(self, config_path: &Path) -> String {
        let path = config_path.display();
        match self {
            Self::En => format!("Set katago_path, model_path, and config_path in {path} first"),
            Self::ZhCn => format!("请先在 {path} 中填写 katago_path、model_path 与 config_path"),
            Self::Ja => {
                format!("先に {path} で katago_path・model_path・config_path を設定してください")
            }
            Self::Ko => {
                format!("먼저 {path}에서 katago_path, model_path, config_path를 설정하세요")
            }
        }
    }

    pub(crate) fn config_created_notice(self, config_path: &Path) -> String {
        let path = config_path.display();
        match self {
            Self::En => format!("Created default config template: {path}"),
            Self::ZhCn => format!("已生成默认配置模板：{path}"),
            Self::Ja => format!("デフォルト設定テンプレートを作成しました: {path}"),
            Self::Ko => format!("기본 설정 템플릿을 생성했습니다: {path}"),
        }
    }

    pub(crate) fn config_missing_paths_notice(self, config_path: &Path) -> String {
        let path = config_path.display();
        match self {
            Self::En => format!("Config loaded (KataGo paths not set): {path}"),
            Self::ZhCn => format!("配置已加载（待填写 KataGo 路径）：{path}"),
            Self::Ja => format!("設定を読み込みました（KataGo パス未設定）: {path}"),
            Self::Ko => format!("설정을 불러왔습니다 (KataGo 경로 미설정): {path}"),
        }
    }

    pub(crate) fn config_loaded_notice(self, default_visits: u32, config_path: &Path) -> String {
        let path = config_path.display();
        match self {
            Self::En => format!("Config loaded (default_visits={default_visits}): {path}"),
            Self::ZhCn => format!("配置已加载（default_visits={default_visits}）：{path}"),
            Self::Ja => format!("設定を読み込みました（default_visits={default_visits}）: {path}"),
            Self::Ko => format!("설정을 불러왔습니다 (default_visits={default_visits}): {path}"),
        }
    }

    pub(crate) fn position_rebuild_error(self, err: &str) -> String {
        match self {
            Self::En => format!("Failed to rebuild position: {err}"),
            Self::ZhCn => format!("局面重建失败：{err}"),
            Self::Ja => format!("局面の再構築に失敗しました: {err}"),
            Self::Ko => format!("국면 재구성에 실패했습니다: {err}"),
        }
    }

    pub(crate) fn pass_notice(self, color: Color) -> String {
        match (self, color) {
            (Self::En, Color::Black) => "Black passed".to_owned(),
            (Self::En, Color::White) => "White passed".to_owned(),
            (Self::ZhCn, Color::Black) => "黑方停一手".to_owned(),
            (Self::ZhCn, Color::White) => "白方停一手".to_owned(),
            (Self::Ja, Color::Black) => "黒がパスしました".to_owned(),
            (Self::Ja, Color::White) => "白がパスしました".to_owned(),
            (Self::Ko, Color::Black) => "흑이 패스했습니다".to_owned(),
            (Self::Ko, Color::White) => "백이 패스했습니다".to_owned(),
        }
    }

    pub(crate) fn illegal_suicide_notice(self, coord: &str) -> String {
        match self {
            Self::En => format!("{coord} is an illegal move: suicide is not allowed"),
            Self::ZhCn => format!("{coord} 为禁手：禁止自杀落子"),
            Self::Ja => format!("{coord} は着手禁止点です（自殺手）"),
            Self::Ko => format!("{coord}은(는) 착수금지(자충수)입니다"),
        }
    }

    pub(crate) fn illegal_ko_notice(self, coord: &str) -> String {
        match self {
            Self::En => {
                format!("{coord} is an illegal move: immediate ko recapture is not allowed")
            }
            Self::ZhCn => format!("{coord} 为禁手：打劫不可立即提回"),
            Self::Ja => format!("{coord} は着手禁止点です（コウのためすぐには取り返せません）"),
            Self::Ko => format!("{coord}은(는) 착수금지(패 규칙)입니다"),
        }
    }

    pub(crate) fn illegal_move_other_notice(self, err: &str) -> String {
        match self {
            Self::En => format!("Illegal move: {err}"),
            Self::ZhCn => format!("非法落子：{err}"),
            Self::Ja => format!("不正な着手です: {err}"),
            Self::Ko => format!("잘못된 착수: {err}"),
        }
    }

    pub(crate) fn nav_sibling_label(self, one_based_index: usize, total: usize) -> String {
        let is_main = one_based_index == 1;
        match (self, is_main) {
            (Self::En, true) => format!("Main line {one_based_index}/{total}"),
            (Self::En, false) => format!("Variation {one_based_index}/{total}"),
            (Self::ZhCn, true) => format!("主线 {one_based_index}/{total}"),
            (Self::ZhCn, false) => format!("分支 {one_based_index}/{total}"),
            (Self::Ja, true) => format!("本譜 {one_based_index}/{total}"),
            (Self::Ja, false) => format!("変化 {one_based_index}/{total}"),
            (Self::Ko, true) => format!("주 수순 {one_based_index}/{total}"),
            (Self::Ko, false) => format!("변화 {one_based_index}/{total}"),
        }
    }

    pub(crate) fn nav_continuations_label(self, count: usize) -> String {
        match self {
            Self::En => format!("{count} continuations"),
            Self::ZhCn => format!("前方 {count} 分支"),
            Self::Ja => format!("次の分岐: {count}"),
            Self::Ko => format!("다음 분기 {count}개"),
        }
    }

    pub(crate) fn analysis_visits_best_line(
        self,
        visits: u32,
        is_during_search: bool,
        best_move: Option<&str>,
    ) -> String {
        let mut line = match (self, is_during_search) {
            (Self::En, true) => format!("visits {visits} (searching…)"),
            (Self::En, false) => format!("visits {visits}"),
            (Self::ZhCn, true) => format!("访问 {visits}（搜索中…）"),
            (Self::ZhCn, false) => format!("访问 {visits}"),
            (Self::Ja, true) => format!("探索 {visits}（探索中…）"),
            (Self::Ja, false) => format!("探索 {visits}"),
            (Self::Ko, true) => format!("탐색 {visits} (탐색 중…)"),
            (Self::Ko, false) => format!("탐색 {visits}"),
        };
        if let Some(best) = best_move {
            let suffix = match self {
                Self::En => format!(" · Best: {best}"),
                Self::ZhCn => format!(" · 最佳：{best}"),
                Self::Ja => format!(" · 最善: {best}"),
                Self::Ko => format!(" · 최선: {best}"),
            };
            line.push_str(&suffix);
        }
        line
    }

    pub(crate) fn sgf_opened_notice(
        self,
        file_name: &str,
        game_count: usize,
        node_count: usize,
    ) -> String {
        match (self, game_count > 1) {
            (Self::En, true) if node_count == 1 => {
                format!("Opened {file_name} ({game_count} games; loaded game 1 · 1 node)")
            }
            (Self::En, true) => {
                format!(
                    "Opened {file_name} ({game_count} games; loaded game 1 · {node_count} nodes)"
                )
            }
            (Self::En, false) if node_count == 1 => format!("Opened {file_name} (1 node)"),
            (Self::En, false) => format!("Opened {file_name} ({node_count} nodes)"),
            (Self::ZhCn, true) => {
                format!(
                    "已打开 {file_name}（共 {game_count} 局，已载入第 1 局 · {node_count} 节点）"
                )
            }
            (Self::ZhCn, false) => format!("已打开 {file_name}（{node_count} 节点）"),
            (Self::Ja, true) => {
                format!(
                    "{file_name} を開きました（全{game_count}局・第1局を読み込み・{node_count}ノード）"
                )
            }
            (Self::Ja, false) => format!("{file_name} を開きました（{node_count}ノード）"),
            (Self::Ko, true) => {
                format!("{file_name} 열림 (총 {game_count}국 중 1국 불러옴 · 노드 {node_count})")
            }
            (Self::Ko, false) => format!("{file_name} 열림 (노드 {node_count})"),
        }
    }

    pub(crate) fn file_saved_notice(self, file_name: &str) -> String {
        match self {
            Self::En => format!("Saved {file_name}"),
            Self::ZhCn => format!("已保存 {file_name}"),
            Self::Ja => format!("{file_name} を保存しました"),
            Self::Ko => format!("{file_name} 저장됨"),
        }
    }

    pub(crate) fn unsaved_prompt(self, target_name: &str) -> String {
        match self {
            Self::En => {
                format!("{target_name} has unsaved moves or variations. Save before continuing?")
            }
            Self::ZhCn => format!("{target_name} 有未保存的着法或变化图，是否先保存再继续？"),
            Self::Ja => {
                format!(
                    "{target_name} には未保存の着手または変化図があります。続行前に保存しますか？"
                )
            }
            Self::Ko => {
                format!(
                    "{target_name}에 저장되지 않은 수나 변화도가 있습니다. 계속하기 전에 저장할까요?"
                )
            }
        }
    }

    pub(crate) fn language_save_failed_notice(self, err: &str) -> String {
        match self {
            Self::En => format!("Language applied, but failed to save config: {err}"),
            Self::ZhCn => format!("界面语言已切换，但保存配置失败：{err}"),
            Self::Ja => format!("言語を切り替えましたが設定の保存に失敗しました: {err}"),
            Self::Ko => format!("언어는 적용되었으나 설정 저장에 실패했습니다: {err}"),
        }
    }

    pub(crate) fn eval_brief_label(
        self,
        black_winrate: f64,
        black_score_lead: f64,
        perspective: Color,
    ) -> String {
        let (winrate, score_lead) = match perspective {
            Color::Black => (black_winrate, black_score_lead),
            Color::White => (1.0 - black_winrate, -black_score_lead),
        };
        let winrate_pct = if winrate.is_finite() {
            (winrate * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let lead = if score_lead.is_finite() {
            let rounded = (score_lead * 10.0).round() / 10.0;
            if rounded == 0.0 { 0.0 } else { rounded }
        } else {
            0.0
        };
        let side = self.color_name(perspective);
        match self {
            Self::En => format!("{side} win rate {winrate_pct:.1}% · {side} score {lead:+.1}"),
            Self::ZhCn => format!("{side}胜率 {winrate_pct:.1}% · {side}目差 {lead:+.1}"),
            Self::Ja => format!("{side}勝率 {winrate_pct:.1}% · {side}目数差 {lead:+.1}"),
            Self::Ko => format!("{side} 승률 {winrate_pct:.1}% · {side} 집 차이 {lead:+.1}"),
        }
    }

    pub(crate) fn pv_steps_label(self, shown: usize, total: usize) -> String {
        match self {
            Self::En if shown < total => format!("Showing {shown}/{total} moves"),
            Self::En if shown == 1 => "1 move".to_owned(),
            Self::En => format!("{shown} moves"),
            Self::ZhCn if shown < total => format!("显示 {shown}/{total} 手"),
            Self::ZhCn => format!("{shown} 手"),
            Self::Ja if shown < total => format!("{shown}/{total}手を表示"),
            Self::Ja => format!("{shown}手"),
            Self::Ko if shown < total => format!("{shown}/{total}수 표시"),
            Self::Ko => format!("{shown}수"),
        }
    }

    pub(crate) fn pv_loss_label(self, is_best: bool, loss_magnitude: &str) -> String {
        match (self, is_best) {
            (Self::En, true) => "Best".to_owned(),
            (Self::En, false) => format!("Loss {loss_magnitude} pts"),
            (Self::ZhCn, true) => "最佳".to_owned(),
            (Self::ZhCn, false) => format!("失 {loss_magnitude} 目"),
            (Self::Ja, true) => "最善".to_owned(),
            (Self::Ja, false) => format!("損失 {loss_magnitude}目"),
            (Self::Ko, true) => "최선".to_owned(),
            (Self::Ko, false) => format!("손실 {loss_magnitude}집"),
        }
    }

    pub(crate) fn pv_status_line(
        self,
        anchor: &str,
        steps: &str,
        eval: &str,
        loss: &str,
        visits: u32,
        seq: &str,
    ) -> String {
        match self {
            Self::En => {
                format!("PV {anchor} ({steps}) · {eval} ({loss}) · visits {visits} · {seq}")
            }
            Self::ZhCn => {
                format!("变化 {anchor}（{steps}）· {eval}（{loss}）· 访问 {visits} · {seq}")
            }
            Self::Ja => {
                format!("変化 {anchor}（{steps}）· {eval}（{loss}）· 探索 {visits} · {seq}")
            }
            Self::Ko => {
                format!("변화 {anchor} ({steps}) · {eval} ({loss}) · 탐색 {visits} · {seq}")
            }
        }
    }

    pub(crate) fn sgf_read_failed(self, path: &Path, err: &str) -> String {
        let path = path.display();
        match self {
            Self::En => format!("Failed to read file {path}: {err}"),
            Self::ZhCn => format!("读取文件 {path} 失败：{err}"),
            Self::Ja => format!("ファイル {path} の読み込みに失敗しました: {err}"),
            Self::Ko => format!("파일 {path} 읽기 실패: {err}"),
        }
    }

    pub(crate) fn sgf_not_regular_file(self, path: &Path) -> String {
        let path = path.display();
        match self {
            Self::En => format!("Selected path is not a regular file: {path}"),
            Self::ZhCn => format!("所选路径不是普通文件：{path}"),
            Self::Ja => format!("選択されたパスは通常ファイルではありません: {path}"),
            Self::Ko => format!("선택한 경로는 일반 파일이 아닙니다: {path}"),
        }
    }

    pub(crate) fn sgf_too_large(self, path: &Path, max_mib: u64) -> String {
        let path = path.display();
        match self {
            Self::En => format!("File {path} exceeds the size limit (maximum {max_mib} MiB)"),
            Self::ZhCn => format!("文件 {path} 超过大小上限（最大 {max_mib} MiB）"),
            Self::Ja => {
                format!("ファイル {path} がサイズ上限（最大 {max_mib} MiB）を超えています")
            }
            Self::Ko => format!("파일 {path}이(가) 크기 제한(최대 {max_mib} MiB)을 초과했습니다"),
        }
    }

    pub(crate) fn sgf_invalid_utf8(self, path: &Path, offset: usize) -> String {
        let path = path.display();
        match self {
            Self::En => {
                format!("File {path} is not valid UTF-8 (first invalid byte at offset {offset})")
            }
            Self::ZhCn => {
                format!("文件 {path} 不是有效的 UTF-8 编码（首个非法字节偏移 {offset}）")
            }
            Self::Ja => format!(
                "ファイル {path} は有効な UTF-8 ではありません（最初の不正バイト位置: {offset}）"
            ),
            Self::Ko => format!(
                "파일 {path}은(는) 유효한 UTF-8이 아닙니다 (첫 잘못된 바이트 위치: {offset})"
            ),
        }
    }

    pub(crate) fn sgf_parse_failed(self, path: &Path, err: &str) -> String {
        let path = path.display();
        match self {
            Self::En => format!("Failed to parse {path}: {err}"),
            Self::ZhCn => format!("解析 {path} 失败：{err}"),
            Self::Ja => format!("{path} の解析に失敗しました: {err}"),
            Self::Ko => format!("{path} 구문 분석 실패: {err}"),
        }
    }

    pub(crate) const fn sgf_no_games(self) -> &'static str {
        match self {
            Self::En => "File contains no games",
            Self::ZhCn => "文件中不包含任何棋谱",
            Self::Ja => "ファイルに棋譜が含まれていません",
            Self::Ko => "파일에 기보가 포함되어 있지 않습니다",
        }
    }

    pub(crate) fn sgf_serialize_failed(self, err: &str) -> String {
        match self {
            Self::En => format!("Failed to serialize SGF: {err}"),
            Self::ZhCn => format!("序列化 SGF 失败：{err}"),
            Self::Ja => format!("SGF の書き出し形式への変換に失敗しました: {err}"),
            Self::Ko => format!("SGF 직렬화 실패: {err}"),
        }
    }

    pub(crate) fn sgf_write_temp_failed(self, path: &Path, err: &str) -> String {
        let path = path.display();
        match self {
            Self::En => format!("Failed to write temporary file {path}: {err}"),
            Self::ZhCn => format!("写入临时文件 {path} 失败：{err}"),
            Self::Ja => format!("一時ファイル {path} の書き込みに失敗しました: {err}"),
            Self::Ko => format!("임시 파일 {path} 쓰기 실패: {err}"),
        }
    }

    pub(crate) fn sgf_save_failed(self, path: &Path, err: &str) -> String {
        let path = path.display();
        match self {
            Self::En => format!("Failed to save file {path}: {err}"),
            Self::ZhCn => format!("保存文件 {path} 失败：{err}"),
            Self::Ja => format!("ファイル {path} の保存に失敗しました: {err}"),
            Self::Ko => format!("파일 {path} 저장 실패: {err}"),
        }
    }

    pub(crate) fn move_loss_summary_label(
        self,
        score_loss: f64,
        winrate_loss_pct: f64,
        severity: Option<&str>,
    ) -> String {
        match self {
            Self::En => {
                let wr = if winrate_loss_pct > 0.0 {
                    format!("Win rate -{winrate_loss_pct:.1}%")
                } else {
                    "Win rate 0.0%".to_owned()
                };
                match severity {
                    Some(tag) => format!("Loss {score_loss:.1} pts ({wr} · {tag})"),
                    None => format!("Loss {score_loss:.1} pts ({wr})"),
                }
            }
            Self::ZhCn => {
                let wr = if winrate_loss_pct > 0.0 {
                    format!("胜率 -{winrate_loss_pct:.1}%")
                } else {
                    "胜率 0.0%".to_owned()
                };
                match severity {
                    Some(tag) => format!("失目 {score_loss:.1}（{wr} · {tag}）"),
                    None => format!("失目 {score_loss:.1}（{wr}）"),
                }
            }
            Self::Ja => {
                let wr = if winrate_loss_pct > 0.0 {
                    format!("勝率 -{winrate_loss_pct:.1}%")
                } else {
                    "勝率 0.0%".to_owned()
                };
                match severity {
                    Some(tag) => format!("損失 {score_loss:.1}目（{wr} · {tag}）"),
                    None => format!("損失 {score_loss:.1}目（{wr}）"),
                }
            }
            Self::Ko => {
                let wr = if winrate_loss_pct > 0.0 {
                    format!("승률 -{winrate_loss_pct:.1}%")
                } else {
                    "승률 0.0%".to_owned()
                };
                match severity {
                    Some(tag) => format!("손실 {score_loss:.1}집 ({wr} · {tag})"),
                    None => format!("손실 {score_loss:.1}집 ({wr})"),
                }
            }
        }
    }

    pub(crate) fn eval_visits_line(
        self,
        black_winrate: f64,
        black_score_lead: f64,
        perspective: Color,
        visits: u32,
        is_during_search: bool,
    ) -> String {
        let eval = self.eval_brief_label(black_winrate, black_score_lead, perspective);
        match (self, is_during_search) {
            (Self::En, true) => format!("{eval} · visits {visits} · searching"),
            (Self::En, false) => format!("{eval} · visits {visits}"),
            (Self::ZhCn, true) => format!("{eval} · 访问 {visits} · 搜索中"),
            (Self::ZhCn, false) => format!("{eval} · 访问 {visits}"),
            (Self::Ja, true) => format!("{eval} · 探索 {visits} · 探索中"),
            (Self::Ja, false) => format!("{eval} · 探索 {visits}"),
            (Self::Ko, true) => format!("{eval} · 탐색 {visits} · 탐색 중"),
            (Self::Ko, false) => format!("{eval} · 탐색 {visits}"),
        }
    }

    pub(crate) const fn graph_perspective_button(self, perspective: Color) -> &'static str {
        match (self, perspective) {
            (Self::En, Color::Black) => "● Black",
            (Self::En, Color::White) => "○ White",
            (Self::ZhCn, Color::Black) => "● 黑",
            (Self::ZhCn, Color::White) => "○ 白",
            (Self::Ja, Color::Black) => "● 黒",
            (Self::Ja, Color::White) => "○ 白",
            (Self::Ko, Color::Black) => "● 흑",
            (Self::Ko, Color::White) => "○ 백",
        }
    }

    pub(crate) const fn graph_perspective_tooltip(self, perspective: Color) -> &'static str {
        match (self, perspective) {
            (Self::En, Color::Black) => {
                "Current: Black's perspective (above the midpoint favors Black); click to switch to White's perspective"
            }
            (Self::En, Color::White) => {
                "Current: White's perspective (above the midpoint favors White); click to switch to Black's perspective"
            }
            (Self::ZhCn, Color::Black) => "当前为黑方视角（中线以上黑优）；点击切换为白方视角",
            (Self::ZhCn, Color::White) => "当前为白方视角（中线以上白优）；点击切换为黑方视角",
            (Self::Ja, Color::Black) => {
                "現在: 黒視点（中央線より上が黒優勢）。クリックして白視点に切り替え"
            }
            (Self::Ja, Color::White) => {
                "現在: 白視点（中央線より上が白優勢）。クリックして黒視点に切り替え"
            }
            (Self::Ko, Color::Black) => {
                "현재: 흑 시점(중앙선 위가 흑 유리). 클릭하여 백 시점으로 전환"
            }
            (Self::Ko, Color::White) => {
                "현재: 백 시점(중앙선 위가 백 유리). 클릭하여 흑 시점으로 전환"
            }
        }
    }

    pub(crate) const fn graph_series_toggle_tooltip(
        self,
        active: bool,
        can_disable: bool,
    ) -> &'static str {
        match (self, active, can_disable) {
            (Self::En, true, false) => "At least one curve must remain enabled",
            (Self::En, true, true) => "Click to hide this curve",
            (Self::En, false, _) => "Click to show this curve",
            (Self::ZhCn, true, false) => "至少需保留一条曲线显示",
            (Self::ZhCn, true, true) => "点击隐藏该曲线",
            (Self::ZhCn, false, _) => "点击显示该曲线",
            (Self::Ja, true, false) => "少なくとも1つのグラフを表示する必要があります",
            (Self::Ja, true, true) => "クリックしてこの曲線を非表示",
            (Self::Ja, false, _) => "クリックしてこの曲線を表示",
            (Self::Ko, true, false) => "최소 하나의 그래프는 표시되어야 합니다",
            (Self::Ko, true, true) => "클릭하여 이 곡선 숨기기",
            (Self::Ko, false, _) => "클릭하여 이 곡선 표시",
        }
    }

    pub(crate) const fn graph_no_flagged_ahead(self) -> &'static str {
        match self {
            Self::En => "No inaccuracy or worse ahead (>= 2.2 pts)",
            Self::ZhCn => "后续暂无失目 ≥ 2.2 的问题手",
            Self::Ja => "この先に緩手以上（2.2目以上の損失）はありません",
            Self::Ko => "이후에 완착 이상(2.2집 이상 손실)이 없습니다",
        }
    }

    pub(crate) fn graph_jump_next_flagged(self, depth: u32) -> String {
        match self {
            Self::En => format!("Jump to next flagged move: {depth}"),
            Self::ZhCn => format!("跳到下一处问题手：第 {depth} 手"),
            Self::Ja => format!("次の問題手へ移動: {depth}手目"),
            Self::Ko => format!("다음 문제수로 이동: {depth}수"),
        }
    }

    pub(crate) const fn graph_no_flagged_behind(self) -> &'static str {
        match self {
            Self::En => "No inaccuracy or worse behind (>= 2.2 pts)",
            Self::ZhCn => "此前暂无失目 ≥ 2.2 的问题手",
            Self::Ja => "これ以前に緩手以上（2.2目以上の損失）はありません",
            Self::Ko => "이전에 완착 이상(2.2집 이상 손실)이 없습니다",
        }
    }

    pub(crate) fn graph_jump_prev_flagged(self, depth: u32) -> String {
        match self {
            Self::En => format!("Jump to previous flagged move: {depth}"),
            Self::ZhCn => format!("跳到上一处问题手：第 {depth} 手"),
            Self::Ja => format!("前の問題手へ移動: {depth}手目"),
            Self::Ko => format!("이전 문제수로 이동: {depth}수"),
        }
    }

    pub(crate) const fn graph_flagged_count_tooltip(self) -> &'static str {
        match self {
            Self::En => {
                "Number of inaccuracies, mistakes, and blunders with >= 2.2 points lost on the current line"
            }
            Self::ZhCn => "当前变化线上失目 ≥ 2.2 的缓手、问题手与恶手总数",
            Self::Ja => "現在の手順上にある2.2目以上損失した手（緩手・疑問手・悪手）の合計",
            Self::Ko => "현재 수순에서 2.2집 이상 손실한 수(완착·의문수·악수)의 개수",
        }
    }

    pub(crate) fn graph_empty_hint(self, perspective: Color) -> String {
        match self {
            Self::En => format!(
                "Enable analysis to display {}'s win-rate and score curves",
                self.color_name(perspective)
            ),
            Self::ZhCn => format!(
                "开启分析后显示{}胜率与目差曲线",
                self.color_name(perspective)
            ),
            Self::Ja => format!(
                "解析を開始すると{}視点の勝率・目数差グラフを表示します",
                self.short_color_name(perspective)
            ),
            Self::Ko => format!(
                "분석을 시작하면 {} 시점 승률·집 차이 그래프가 표시됩니다",
                self.short_color_name(perspective)
            ),
        }
    }

    pub(crate) const fn graph_unanalyzed_tooltip(self) -> &'static str {
        match self {
            Self::En => "Not analyzed (click to navigate)",
            Self::ZhCn => "尚未分析（点击跳转）",
            Self::Ja => "未解析（クリックして移動）",
            Self::Ko => "미분석 (클릭하여 이동)",
        }
    }

    pub(crate) const fn node_root_header(self) -> &'static str {
        match self {
            Self::En => "Root (start)",
            Self::ZhCn => "根节点（开局）",
            Self::Ja => "ルート（開始局面）",
            Self::Ko => "루트 (시작 국면)",
        }
    }

    pub(crate) fn node_move_header(self, depth: u32, color: Color, coord: &str) -> String {
        let side = self.short_color_name(color);
        match self {
            Self::En => format!("Move {depth} · {side} {coord}"),
            Self::ZhCn => format!("第 {depth} 手 · {side} {coord}"),
            Self::Ja => format!("{depth}手目 · {side} {coord}"),
            Self::Ko => format!("{depth}수 · {side} {coord}"),
        }
    }

    pub(crate) fn node_setup_header(self, depth: u32) -> String {
        match self {
            Self::En => format!("Node {depth} · setup / empty node"),
            Self::ZhCn => format!("节点 {depth} · 摆子 / 空节点"),
            Self::Ja => format!("ノード {depth} · 置石 / 空ノード"),
            Self::Ko => format!("노드 {depth} · 배치 / 빈 노드"),
        }
    }

    pub(crate) fn node_sibling_suffix(self, sibling_index: usize, sibling_count: usize) -> String {
        let index = sibling_index.saturating_add(1);
        let is_main = sibling_index == 0;
        match (self, is_main) {
            (Self::En, true) => format!(" (Main line {index}/{sibling_count})"),
            (Self::En, false) => format!(" (Variation {index}/{sibling_count})"),
            (Self::ZhCn, true) => format!("（主线 {index}/{sibling_count}）"),
            (Self::ZhCn, false) => format!("（分支 {index}/{sibling_count}）"),
            (Self::Ja, true) => format!("（本譜 {index}/{sibling_count}）"),
            (Self::Ja, false) => format!("（変化 {index}/{sibling_count}）"),
            (Self::Ko, true) => format!(" (주 수순 {index}/{sibling_count})"),
            (Self::Ko, false) => format!(" (변화 {index}/{sibling_count})"),
        }
    }

    pub(crate) fn node_comment_preview(self, comment: &str) -> String {
        match self {
            Self::En => format!("Comment: {comment}"),
            Self::ZhCn => format!("注释：{comment}"),
            Self::Ja => format!("コメント: {comment}"),
            Self::Ko => format!("해설: {comment}"),
        }
    }

    pub(crate) fn tree_summary_label(self, node_count: usize, branch_count: usize) -> String {
        match (self, branch_count) {
            (Self::En, 0) if node_count == 1 => "1 node".to_owned(),
            (Self::En, 0) => format!("{node_count} nodes"),
            (Self::En, 1) if node_count == 1 => "1 node · 1 branch".to_owned(),
            (Self::En, 1) => format!("{node_count} nodes · 1 branch"),
            (Self::En, _) => format!("{node_count} nodes · {branch_count} branches"),
            (Self::ZhCn, 0) => format!("{node_count} 节点"),
            (Self::ZhCn, _) => format!("{node_count} 节点 · {branch_count} 分支点"),
            (Self::Ja, 0) => format!("{node_count}ノード"),
            (Self::Ja, _) => format!("{node_count}ノード · {branch_count}分岐"),
            (Self::Ko, 0) => format!("노드 {node_count}"),
            (Self::Ko, _) => format!("노드 {node_count} · 분기 {branch_count}"),
        }
    }

    /// Append compact `completed/total` batch progress to an engine status badge.
    pub(crate) fn engine_status_with_progress(
        self,
        base: &str,
        completed: usize,
        total: usize,
    ) -> String {
        match self {
            Self::En => format!("{base} ({completed}/{total})"),
            Self::ZhCn => format!("{base}（{completed}/{total}）"),
            Self::Ja => format!("{base}（{completed}/{total}）"),
            Self::Ko => format!("{base} ({completed}/{total})"),
        }
    }

    /// Hover tooltip describing background mainline batch analysis progress.
    pub(crate) fn batch_analysis_progress_tooltip(self, completed: usize, total: usize) -> String {
        match self {
            Self::En => format!("Background mainline analysis: {completed}/{total} nodes analyzed"),
            Self::ZhCn => format!("后台主线分析：已分析 {completed}/{total} 个节点"),
            Self::Ja => format!("バックグラウンド本譜解析: {completed}/{total} ノード完了"),
            Self::Ko => format!("주 수순 백그라운드 분석: {completed}/{total}개 노드 완료"),
        }
    }
}

/// Persisted language preference in `config.toml` (`"auto"` resolves from environment locale).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) enum LanguageSetting {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "en")]
    En,
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[serde(rename = "ja")]
    Ja,
    #[serde(rename = "ko")]
    Ko,
}

impl LanguageSetting {
    pub(crate) fn resolve(self) -> Language {
        match self {
            Self::Auto => detect_system_language(),
            Self::En => Language::En,
            Self::ZhCn => Language::ZhCn,
            Self::Ja => Language::Ja,
            Self::Ko => Language::Ko,
        }
    }
}

impl From<Language> for LanguageSetting {
    fn from(language: Language) -> Self {
        match language {
            Language::En => Self::En,
            Language::ZhCn => Self::ZhCn,
            Language::Ja => Self::Ja,
            Language::Ko => Self::Ko,
        }
    }
}

/// Zero-dependency locale probe checking `LC_ALL`, `LC_MESSAGES`, then `LANG`.
///
/// Follows POSIX precedence: the first non-empty variable wins (e.g. `LC_ALL=C`
/// falls back directly to English instead of inspecting `LANG`).
fn detect_system_language() -> Language {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(raw) = std::env::var(key).ok().filter(|v| !v.trim().is_empty()) {
            return parse_locale_tag(&raw).unwrap_or(Language::En);
        }
    }
    Language::En
}

/// Parses a POSIX or BCP-47 locale tag (such as `zh_CN.UTF-8` or `ja-JP`) into a supported language.
fn parse_locale_tag(raw: &str) -> Option<Language> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_modifier = trimmed.split(['.', '@']).next().unwrap_or(trimmed);
    let primary = without_modifier
        .split(['-', '_'])
        .next()
        .unwrap_or(without_modifier);

    if primary.eq_ignore_ascii_case("en") {
        Some(Language::En)
    } else if primary.eq_ignore_ascii_case("zh") {
        Some(Language::ZhCn)
    } else if primary.eq_ignore_ascii_case("ja") || primary.eq_ignore_ascii_case("jp") {
        Some(Language::Ja)
    } else if primary.eq_ignore_ascii_case("ko") || primary.eq_ignore_ascii_case("kr") {
        Some(Language::Ko)
    } else {
        None
    }
}

/// Static UI string table enforced across every locale module at compile time.
pub(crate) struct Strings {
    // Top bar
    pub(crate) open: &'static str,
    pub(crate) open_tooltip: &'static str,
    pub(crate) save: &'static str,
    pub(crate) save_tooltip: &'static str,
    pub(crate) save_as: &'static str,
    pub(crate) save_as_tooltip: &'static str,
    pub(crate) coords: &'static str,
    pub(crate) coords_tooltip: &'static str,
    pub(crate) hints: &'static str,
    pub(crate) hints_tooltip: &'static str,
    pub(crate) start_analysis: &'static str,
    pub(crate) pause_analysis: &'static str,
    pub(crate) toggle_analysis_tooltip: &'static str,
    pub(crate) stop_engine: &'static str,
    pub(crate) stop_engine_tooltip: &'static str,
    pub(crate) language_tooltip: &'static str,

    // Engine status badges
    pub(crate) engine_unconfigured: &'static str,
    pub(crate) engine_stopped: &'static str,
    pub(crate) engine_starting: &'static str,
    pub(crate) engine_ready: &'static str,
    pub(crate) engine_analyzing: &'static str,
    pub(crate) engine_paused: &'static str,
    pub(crate) engine_error: &'static str,

    // Status bar & layout modes
    pub(crate) layout_wide: &'static str,
    pub(crate) layout_compact: &'static str,
    pub(crate) idle_zero_polling: &'static str,

    // Game info & analysis summary
    pub(crate) game_info_title: &'static str,
    pub(crate) black: &'static str,
    pub(crate) white: &'static str,
    pub(crate) turn_black: &'static str,
    pub(crate) turn_white: &'static str,
    pub(crate) turn_replay_error: &'static str,
    pub(crate) analysis_hint_analyzing: &'static str,
    pub(crate) analysis_hint_starting: &'static str,
    pub(crate) analysis_hint_error: &'static str,
    pub(crate) analysis_hint_unconfigured: &'static str,
    pub(crate) analysis_hint_idle: &'static str,
    pub(crate) rules_chinese: &'static str,
    pub(crate) rules_japanese: &'static str,
    pub(crate) rules_korean: &'static str,
    pub(crate) rules_aga: &'static str,
    pub(crate) rules_tromp_taylor: &'static str,

    // Navigation & board fallback
    pub(crate) nav_start_tooltip: &'static str,
    pub(crate) nav_prev_tooltip: &'static str,
    pub(crate) nav_next_tooltip: &'static str,
    pub(crate) nav_end_tooltip: &'static str,
    pub(crate) nav_prev_sibling_tooltip: &'static str,
    pub(crate) nav_next_sibling_tooltip: &'static str,
    pub(crate) pass: &'static str,
    pub(crate) pass_tooltip: &'static str,
    pub(crate) board_replay_failed: &'static str,

    // Evaluation graph
    pub(crate) graph_title: &'static str,
    pub(crate) graph_winrate: &'static str,
    pub(crate) graph_score: &'static str,
    pub(crate) severity_inaccuracy: &'static str,
    pub(crate) severity_mistake: &'static str,
    pub(crate) severity_blunder: &'static str,

    // Variation tree
    pub(crate) tree_title: &'static str,
    pub(crate) tree_locate: &'static str,
    pub(crate) tree_locate_tooltip: &'static str,

    // Comment card
    pub(crate) comment_title: &'static str,
    pub(crate) comment_empty: &'static str,

    // SGF file dialogs & unsaved prompt
    pub(crate) dialog_open_sgf_title: &'static str,
    pub(crate) dialog_save_sgf_title: &'static str,
    pub(crate) dialog_sgf_filter: &'static str,
    pub(crate) unsaved_title: &'static str,
    pub(crate) unsaved_untitled_game: &'static str,
    pub(crate) unsaved_save: &'static str,
    pub(crate) unsaved_discard: &'static str,
    pub(crate) unsaved_cancel: &'static str,
    pub(crate) window_title_untitled: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    struct SettingWrapper {
        #[serde(default)]
        language: LanguageSetting,
    }

    #[test]
    fn parses_common_posix_and_bcp47_locale_tags() {
        assert_eq!(parse_locale_tag("en"), Some(Language::En));
        assert_eq!(parse_locale_tag("en_US.UTF-8"), Some(Language::En));
        assert_eq!(parse_locale_tag("zh_CN.UTF-8"), Some(Language::ZhCn));
        assert_eq!(parse_locale_tag("zh-Hans-CN"), Some(Language::ZhCn));
        assert_eq!(parse_locale_tag("zh_TW.UTF-8"), Some(Language::ZhCn));
        assert_eq!(parse_locale_tag("ja_JP.utf8"), Some(Language::Ja));
        assert_eq!(parse_locale_tag("ja-JP"), Some(Language::Ja));
        assert_eq!(parse_locale_tag("ko_KR.UTF-8"), Some(Language::Ko));
        assert_eq!(parse_locale_tag("ko_KR@euro"), Some(Language::Ko));

        for unsupported in ["", "   ", "C", "POSIX", "fr_FR.UTF-8"] {
            assert_eq!(parse_locale_tag(unsupported), None, "tag: {unsupported:?}");
        }
    }

    #[test]
    fn maps_languages_to_expected_cjk_scripts() {
        assert_eq!(Language::En.cjk_script(), CjkScript::Sc);
        assert_eq!(Language::ZhCn.cjk_script(), CjkScript::Sc);
        assert_eq!(Language::Ja.cjk_script(), CjkScript::Ja);
        assert_eq!(Language::Ko.cjk_script(), CjkScript::Ko);
    }

    #[test]
    fn roundtrips_language_setting_in_toml() {
        let default_parsed: SettingWrapper = toml::from_str("").unwrap();
        assert_eq!(default_parsed.language, LanguageSetting::Auto);

        let cases = [
            ("auto", LanguageSetting::Auto),
            ("en", LanguageSetting::En),
            ("zh-CN", LanguageSetting::ZhCn),
            ("ja", LanguageSetting::Ja),
            ("ko", LanguageSetting::Ko),
        ];
        for (raw, expected) in cases {
            let parsed: SettingWrapper = toml::from_str(&format!("language = \"{raw}\"")).unwrap();
            assert_eq!(parsed.language, expected);
            let encoded = toml::to_string(&parsed).unwrap();
            let reparsed: SettingWrapper = toml::from_str(&encoded).unwrap();
            assert_eq!(reparsed, parsed);
        }
    }

    #[test]
    fn every_locale_populates_non_empty_strings() {
        for lang in Language::ALL {
            assert!(!lang.native_name().is_empty());

            let s = lang.strings();
            let fields = [
                s.open,
                s.open_tooltip,
                s.save,
                s.save_tooltip,
                s.save_as,
                s.save_as_tooltip,
                s.coords,
                s.coords_tooltip,
                s.hints,
                s.hints_tooltip,
                s.start_analysis,
                s.pause_analysis,
                s.toggle_analysis_tooltip,
                s.stop_engine,
                s.stop_engine_tooltip,
                s.language_tooltip,
                s.engine_unconfigured,
                s.engine_stopped,
                s.engine_starting,
                s.engine_ready,
                s.engine_analyzing,
                s.engine_paused,
                s.engine_error,
                s.layout_wide,
                s.layout_compact,
                s.idle_zero_polling,
                s.game_info_title,
                s.black,
                s.white,
                s.turn_black,
                s.turn_white,
                s.turn_replay_error,
                s.analysis_hint_analyzing,
                s.analysis_hint_starting,
                s.analysis_hint_error,
                s.analysis_hint_unconfigured,
                s.analysis_hint_idle,
                s.rules_chinese,
                s.rules_japanese,
                s.rules_korean,
                s.rules_aga,
                s.rules_tromp_taylor,
                s.nav_start_tooltip,
                s.nav_prev_tooltip,
                s.nav_next_tooltip,
                s.nav_end_tooltip,
                s.nav_prev_sibling_tooltip,
                s.nav_next_sibling_tooltip,
                s.pass,
                s.pass_tooltip,
                s.board_replay_failed,
                s.graph_title,
                s.graph_winrate,
                s.graph_score,
                s.severity_inaccuracy,
                s.severity_mistake,
                s.severity_blunder,
                s.tree_title,
                s.tree_locate,
                s.tree_locate_tooltip,
                s.comment_title,
                s.comment_empty,
                s.dialog_open_sgf_title,
                s.dialog_save_sgf_title,
                s.dialog_sgf_filter,
                s.unsaved_title,
                s.unsaved_untitled_game,
                s.unsaved_save,
                s.unsaved_discard,
                s.unsaved_cancel,
                s.window_title_untitled,
            ];
            assert!(
                fields.iter().all(|text| !text.trim().is_empty()),
                "blank UI string found in locale {lang:?}"
            );

            for rule in ["chinese", "japanese", "korean", "aga", "tromp-taylor"] {
                assert!(lang.known_rules_name(rule).is_some());
            }
            assert!(lang.known_rules_name("unknown").is_none());
        }
    }

    #[test]
    fn formats_labels_per_locale() {
        assert_eq!(Language::En.board_size_label(19), "19×19");
        assert_eq!(Language::ZhCn.board_size_label(19), "19路");
        assert_eq!(Language::Ja.board_size_label(19), "19路");
        assert_eq!(Language::Ko.board_size_label(19), "19줄");

        assert_eq!(
            Language::Ja.move_turn_label(12, Some(Color::Black)),
            "12手目 · 黒番"
        );
        assert_eq!(
            Language::Ko.move_turn_label(12, Some(Color::White)),
            "12수 · 백 차례"
        );
        assert_eq!(
            Language::ZhCn.analysis_visits_best_line(120, true, Some("Q16")),
            "访问 120（搜索中…） · 最佳：Q16"
        );
        assert_eq!(
            Language::En.sgf_opened_notice("demo.sgf", 2, 1),
            "Opened demo.sgf (2 games; loaded game 1 · 1 node)"
        );
    }

    #[test]
    fn batch_progress_labels_cover_all_languages() {
        assert_eq!(
            Language::En.engine_status_with_progress("Engine: analyzing…", 3, 12),
            "Engine: analyzing… (3/12)"
        );
        assert_eq!(
            Language::ZhCn.engine_status_with_progress("引擎：分析中…", 3, 12),
            "引擎：分析中…（3/12）"
        );
        assert_eq!(
            Language::En.batch_analysis_progress_tooltip(3, 12),
            "Background mainline analysis: 3/12 nodes analyzed"
        );
        assert_eq!(
            Language::ZhCn.batch_analysis_progress_tooltip(3, 12),
            "后台主线分析：已分析 3/12 个节点"
        );
        for lang in Language::ALL {
            assert!(
                lang.engine_status_with_progress("Base", 2, 5)
                    .contains("2/5")
            );
            assert!(lang.batch_analysis_progress_tooltip(2, 5).contains("2/5"));
        }
    }
}
