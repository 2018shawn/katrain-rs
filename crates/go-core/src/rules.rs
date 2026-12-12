use crate::error::CoreError;
use crate::types::Rules;
use std::fmt;
use std::str::FromStr;

/// 缺失或非法 SGF `KM` 属性时的默认贴目值。
pub const DEFAULT_KOMI: f32 = 6.5;

const HUNDREDTHS_STONE_THRESHOLD: f64 = 100.0;
const HUNDREDTHS_STONE_STEP: f64 = 25.0;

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

/// 规范化 SGF 根节点 `KM` 字符串（等同于缺省 `AP` 标签时调用 [`normalize_komi_with_app`]）。
///
/// - 缺失、空串、非数字或非有限浮点（`NaN`/`inf`）回退到 [`DEFAULT_KOMI`]（`6.5`）。
/// - 保留 `0` / `-0.0` 为 `+0.0`。
/// - 对满足 `|km| >= 100` 且可被 `25` 整除的百分子贴目按 `(km / 100) * 2` 换算（如 `375` 转为 `7.5`）。
pub fn normalize_komi(raw: Option<&str>) -> f32 {
    normalize_komi_with_app(raw, None)
}

/// 结合 SGF `AP`（应用标识）属性规范化贴目值。
///
/// 仅在 `AP` 为 `TXWQ`（忽略大小写并剥离 `:version` 后缀）或 `AP` 缺失/为空时，
/// 启用百分子换算，将 `foxwq` 等其他显式来源保持隔离，避免不同编码规则串味。
pub fn normalize_komi_with_app(raw: Option<&str>, app: Option<&str>) -> f32 {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_KOMI;
    };
    let Ok(mut km) = text.parse::<f64>() else {
        return DEFAULT_KOMI;
    };
    if !km.is_finite() {
        return DEFAULT_KOMI;
    }

    if is_txwq_or_missing_app(app) && is_hundredths_of_stone(km) {
        km = (km / 100.0) * 2.0;
    }

    let result = km as f32;
    if !result.is_finite() {
        DEFAULT_KOMI
    } else if result == 0.0 {
        0.0
    } else {
        result
    }
}

fn is_txwq_or_missing_app(app: Option<&str>) -> bool {
    let Some(raw_app) = app.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let app_name = raw_app
        .split_once(':')
        .map_or(raw_app, |(name, _)| name.trim());
    app_name.is_empty() || app_name.eq_ignore_ascii_case("txwq")
}

fn is_hundredths_of_stone(km: f64) -> bool {
    let abs = km.abs();
    abs >= HUNDREDTHS_STONE_THRESHOLD && (abs % HUNDREDTHS_STONE_STEP) == 0.0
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
    fn normalizes_txwq_and_missing_app_while_isolating_other_apps() {
        for app in [
            None,
            Some(""),
            Some("   "),
            Some("TXWQ"),
            Some("txwq"),
            Some("TXWQ:1.0"),
            Some("txwq:2.3.1"),
        ] {
            assert_komi_eq(normalize_komi_with_app(Some("375"), app), 7.5);
            assert_komi_eq(normalize_komi_with_app(Some("0"), app), 0.0);
        }

        for other_app in [Some("foxwq"), Some("foxwq:1.0"), Some("Sabaki:0.52.0")] {
            assert_komi_eq(normalize_komi_with_app(Some("375"), other_app), 375.0);
            assert_komi_eq(normalize_komi_with_app(Some("650"), other_app), 650.0);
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
