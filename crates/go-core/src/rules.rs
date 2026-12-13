use crate::error::CoreError;
use crate::types::Rules;
use std::fmt;
use std::str::FromStr;

/// 缺失或非法 SGF `KM` 属性时的默认贴目值。
pub const DEFAULT_KOMI: f32 = 6.5;

const HUNDREDTHS_KOMI_THRESHOLD: f64 = 100.0;
const HUNDREDTHS_STONE_STEP: f64 = 25.0;
const HUNDREDTHS_HALF_POINT_STEP: f64 = 50.0;

impl Rules {
    /// 返回 KataGo Analysis Engine 支持的规范规则简写字符串。
    pub const fn as_katago_str(self) -> &'static str {
        match self {
            Self::Chinese => "chinese",
            Self::Japanese => "japanese",
            Self::Korean => "korean",
            Self::Aga => "aga",
            Self::TrompTaylor => "tromp-taylor",
        }
    }

    /// 解析 SGF `RU` 属性值；缺失或无法识别时回退到 `Rules::default()`（`Rules::Chinese`）。
    pub fn parse_or_default(raw: Option<&str>) -> Self {
        raw.and_then(|value| value.parse().ok()).unwrap_or_default()
    }
}

impl fmt::Display for Rules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_katago_str())
    }
}

impl FromStr for Rules {
    type Err = CoreError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let trimmed = input.trim();
        match trimmed {
            "中国" | "中国规则" | "中文" | "数子" | "数子法" => {
                return Ok(Self::Chinese);
            }
            "日本" | "日本规则" | "日文" | "数目" | "数目法" => {
                return Ok(Self::Japanese);
            }
            "韩国" | "韩国规则" | "韩文" => return Ok(Self::Korean),
            _ => {}
        }

        let normalized: String = trimmed
            .chars()
            .filter(|c| !c.is_ascii_whitespace() && *c != '-' && *c != '_')
            .map(|c| c.to_ascii_lowercase())
            .collect();

        match normalized.as_str() {
            "chinese" | "cn" | "chn" | "chineseogs" | "chinesekgs" => Ok(Self::Chinese),
            "japanese" | "jp" | "jpn" => Ok(Self::Japanese),
            "korean" | "kr" | "kor" => Ok(Self::Korean),
            "aga" | "us" | "american" => Ok(Self::Aga),
            "tromptaylor" | "tt" => Ok(Self::TrompTaylor),
            _ => Err(CoreError::InvalidRules {
                input: input.to_string(),
            }),
        }
    }
}

/// 规范化 SGF 根节点 `KM` 字符串（默认按 [`Rules::Chinese`] 调用 [`normalize_komi_for_rules`]）。
///
/// - 缺失、空串、非数字或非有限浮点（`NaN`/`inf`）回退到 [`DEFAULT_KOMI`]（`6.5`）。
/// - 保留 `0` / `-0.0` 为 `+0.0`。
/// - 对满足 `|km| >= 100` 且可被 `25` 整除的百分制贴目按 [`normalize_komi_for_rules`] 换算。
pub fn normalize_komi(raw: Option<&str>) -> f32 {
    normalize_komi_for_rules(raw, Rules::Chinese)
}

/// 结合对局规则 [`Rules`] 规范化 SGF 根节点 `KM` 字符串。
///
/// 不依赖 `AP` 标签白名单（腾讯/野狐棋谱在导谱或经 KaTrain / GNU Go 另存后 `AP` 常被覆写，
/// 但原始百分制 `KM` 会被原样保留）：
/// - 对 `|km| >= 100` 且可被 `25` 整除的数值启用百分制换算：
///   - `|km| % 50 != 0`（如 `375`、`325`、`275`）一律按百分子换算为 `(km / 100) * 2`。
///   - `|km| % 50 == 0`（如 `650`、`550`、`750`、`300`）按规则区分：
///     [`Rules::Chinese`] 视为百分子 `(km / 100) * 2`，其余规则视为百分目 `km / 100`。
/// - 缺失、空串、非数字或非有限浮点（含转 `f32` 后溢出）回退到 [`DEFAULT_KOMI`]（`6.5`）。
/// - 保留 `0` / `-0.0` 为 `+0.0`。
pub fn normalize_komi_for_rules(raw: Option<&str>, rules: Rules) -> f32 {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_KOMI;
    };
    let Ok(raw_km) = text.parse::<f64>() else {
        return DEFAULT_KOMI;
    };
    if !raw_km.is_finite() {
        return DEFAULT_KOMI;
    }

    let km = normalize_hundredths_komi(raw_km, rules);
    let result = km as f32;
    if !result.is_finite() {
        DEFAULT_KOMI
    } else if result == 0.0 {
        0.0
    } else {
        result
    }
}

fn normalize_hundredths_komi(km: f64, rules: Rules) -> f64 {
    let abs = km.abs();
    if abs < HUNDREDTHS_KOMI_THRESHOLD || (abs % HUNDREDTHS_STONE_STEP) != 0.0 {
        return km;
    }
    if matches!(rules, Rules::Chinese) || (abs % HUNDREDTHS_HALF_POINT_STEP) != 0.0 {
        (km / 100.0) * 2.0
    } else {
        km / 100.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_komi_eq(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() <= f32::EPSILON,
            "expected komi {expected}, got {actual}"
        );
    }

    #[test]
    fn maps_rules_to_katago_strings_and_roundtrips() {
        let cases = [
            (Rules::Chinese, "chinese"),
            (Rules::Japanese, "japanese"),
            (Rules::Korean, "korean"),
            (Rules::Aga, "aga"),
            (Rules::TrompTaylor, "tromp-taylor"),
        ];
        for (rule, expected) in cases {
            assert_eq!(rule.as_katago_str(), expected);
            assert_eq!(rule.to_string(), expected);
            assert_eq!(expected.parse::<Rules>().unwrap(), rule);
        }
    }

    #[test]
    fn parses_rule_aliases_and_case_variants() {
        let cases = [
            ("Chinese", Rules::Chinese),
            ("  CHINESE ", Rules::Chinese),
            ("cn", Rules::Chinese),
            ("chinese-ogs", Rules::Chinese),
            ("chinese_kgs", Rules::Chinese),
            ("中国", Rules::Chinese),
            ("中国规则", Rules::Chinese),
            ("Japanese", Rules::Japanese),
            ("JP", Rules::Japanese),
            ("日本规则", Rules::Japanese),
            ("Korean", Rules::Korean),
            ("kr", Rules::Korean),
            ("韩国规则", Rules::Korean),
            ("AGA", Rules::Aga),
            ("american", Rules::Aga),
            ("Tromp-Taylor", Rules::TrompTaylor),
            ("tromp_taylor", Rules::TrompTaylor),
            ("Tromp Taylor", Rules::TrompTaylor),
            ("tromptaylor", Rules::TrompTaylor),
            ("TT", Rules::TrompTaylor),
        ];
        for (raw, expected) in cases {
            assert_eq!(raw.parse::<Rules>().unwrap(), expected, "input: {raw:?}");
            assert_eq!(Rules::parse_or_default(Some(raw)), expected);
        }
    }

    #[test]
    fn rejects_unknown_rules_and_falls_back_to_default() {
        for bad in ["", "   ", "unknown", "ing", "nz"] {
            assert_eq!(
                bad.parse::<Rules>().unwrap_err(),
                CoreError::InvalidRules {
                    input: bad.to_string(),
                }
            );
            assert_eq!(Rules::parse_or_default(Some(bad)), Rules::Chinese);
        }
        assert_eq!(Rules::parse_or_default(None), Rules::Chinese);
    }

    #[test]
    fn normalizes_standard_zero_and_negative_komi() {
        assert_komi_eq(normalize_komi(Some("6.5")), 6.5);
        assert_komi_eq(normalize_komi(Some("7.5")), 7.5);
        assert_komi_eq(normalize_komi(Some(" 7.5 ")), 7.5);
        assert_komi_eq(normalize_komi(Some("+6.5")), 6.5);
        assert_komi_eq(normalize_komi(Some("0.5")), 0.5);
        assert_komi_eq(normalize_komi(Some("5")), 5.0);
        assert_komi_eq(normalize_komi(Some("-0.5")), -0.5);
        assert_komi_eq(normalize_komi(Some("-6.5")), -6.5);
        assert_komi_eq(normalize_komi(Some("-7.5")), -7.5);

        for raw_zero in ["0", "0.0", "-0", "-0.0"] {
            let zero = normalize_komi(Some(raw_zero));
            assert_komi_eq(zero, 0.0);
            assert!(zero.is_sign_positive(), "expected +0.0 for {raw_zero:?}");
        }
    }

    #[test]
    fn normalizes_hundredths_of_stone_komi_and_respects_threshold() {
        assert_komi_eq(normalize_komi(Some("375")), 7.5);
        assert_komi_eq(normalize_komi(Some("375.0")), 7.5);
        assert_komi_eq(normalize_komi(Some("325")), 6.5);
        assert_komi_eq(normalize_komi(Some("275")), 5.5);
        assert_komi_eq(normalize_komi(Some("100")), 2.0);
        assert_komi_eq(normalize_komi(Some("-375")), -7.5);

        // 未达阈值或非 25 整数倍时保持原值，避免误换算
        assert_komi_eq(normalize_komi(Some("75")), 75.0);
        assert_komi_eq(normalize_komi(Some("-75")), -75.0);
        assert_komi_eq(normalize_komi(Some("99")), 99.0);
        assert_komi_eq(normalize_komi(Some("110")), 110.0);
        assert_komi_eq(normalize_komi(Some("375.5")), 375.5);
    }

    #[test]
    fn normalizes_hundredths_komi_according_to_rules() {
        // 中国规则：按百分子（÷ 50）换算
        assert_komi_eq(normalize_komi_for_rules(Some("375"), Rules::Chinese), 7.5);
        assert_komi_eq(normalize_komi_for_rules(Some("300"), Rules::Chinese), 6.0);
        assert_komi_eq(normalize_komi_for_rules(Some("0"), Rules::Chinese), 0.0);

        // 数目法规则：50 的倍数按百分目（÷ 100）换算
        for rule in [
            Rules::Japanese,
            Rules::Korean,
            Rules::Aga,
            Rules::TrompTaylor,
        ] {
            assert_komi_eq(normalize_komi_for_rules(Some("650"), rule), 6.5);
            assert_komi_eq(normalize_komi_for_rules(Some("550"), rule), 5.5);
            assert_komi_eq(normalize_komi_for_rules(Some("750"), rule), 7.5);
            assert_komi_eq(normalize_komi_for_rules(Some("100"), rule), 1.0);
            assert_komi_eq(normalize_komi_for_rules(Some("-650"), rule), -6.5);
            assert_komi_eq(normalize_komi_for_rules(Some("6.5"), rule), 6.5);
            // 尾数 25/75 不可能是合法 0.5 步长目数，统一按百分子换算
            assert_komi_eq(normalize_komi_for_rules(Some("375"), rule), 7.5);
        }
    }

    #[test]
    fn falls_back_to_default_on_missing_or_invalid_komi() {
        assert_komi_eq(normalize_komi(None), DEFAULT_KOMI);
        for bad in [
            "", "   ", "abc", "7.5目", "6,5", "--6.5", "NaN", "nan", "inf", "-inf", "infinity",
            "1e300",
        ] {
            assert_komi_eq(normalize_komi(Some(bad)), DEFAULT_KOMI);
        }
    }
}
