use crate::error::CoreError;
use crate::types::Rules;
use std::fmt;
use std::str::FromStr;

/// Default komi when the SGF `KM` property is missing or invalid.
pub const DEFAULT_KOMI: f32 = 6.5;

const HUNDREDTHS_KOMI_THRESHOLD: f64 = 100.0;
const HUNDREDTHS_STONE_STEP: f64 = 25.0;
const HUNDREDTHS_HALF_POINT_STEP: f64 = 50.0;

impl Rules {
    /// Return the canonical rules string supported by KataGo Analysis Engine.
    pub const fn as_katago_str(self) -> &'static str {
        match self {
            Self::Chinese => "chinese",
            Self::Japanese => "japanese",
            Self::Korean => "korean",
            Self::Aga => "aga",
            Self::TrompTaylor => "tromp-taylor",
        }
    }

    /// Parse the SGF `RU` property; fall back to `Rules::default()` (`Rules::Chinese`) if missing or unrecognized.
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

/// Normalize the SGF root `KM` string (uses [`Rules::Chinese`] with [`normalize_komi_for_rules`] by default).
///
/// - Missing, empty, non-numeric, or non-finite values (`NaN` / `inf`) fall back to [`DEFAULT_KOMI`] (`6.5`).
/// - Normalize `0` / `-0.0` to `+0.0`.
/// - Convert percentage-style komi values where `|km| >= 100` and `km` is divisible by `25`.
pub fn normalize_komi(raw: Option<&str>) -> f32 {
    normalize_komi_for_rules(raw, Rules::Chinese)
}

/// Normalize the SGF root `KM` string according to the game [`Rules`].
///
/// Do not rely on an `AP` allowlist: Tencent and Fox Go records may have their `AP` overwritten when exported
/// or resaved by KaTrain / GNU Go, while the original percentage-style `KM` value is preserved.
/// - Convert values with `|km| >= 100` that are divisible by `25`:
///   - If `|km| % 50 != 0` (for example, `375`, `325`, `275`), treat the value as hundredths of a point: `(km / 100) * 2`.
///   - If `|km| % 50 == 0` (for example, `650`, `550`, `750`, `300`), use the rules to disambiguate:
///     [`Rules::Chinese`] treats the value as hundredths of a point `(km / 100) * 2`; other rules treat it as tenths `km / 100`.
/// - Missing, empty, non-numeric, or non-finite values (including `f32` overflow) fall back to [`DEFAULT_KOMI`] (`6.5`).
/// - Normalize `0` / `-0.0` to `+0.0`.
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

        // Keep values below the threshold or not divisible by 25 unchanged to avoid incorrect conversions.
        assert_komi_eq(normalize_komi(Some("75")), 75.0);
        assert_komi_eq(normalize_komi(Some("-75")), -75.0);
        assert_komi_eq(normalize_komi(Some("99")), 99.0);
        assert_komi_eq(normalize_komi(Some("110")), 110.0);
        assert_komi_eq(normalize_komi(Some("375.5")), 375.5);
    }

    #[test]
    fn normalizes_hundredths_komi_according_to_rules() {
        // Chinese rules: convert hundredths of a point (divide by 50).
        assert_komi_eq(normalize_komi_for_rules(Some("375"), Rules::Chinese), 7.5);
        assert_komi_eq(normalize_komi_for_rules(Some("300"), Rules::Chinese), 6.0);
        assert_komi_eq(normalize_komi_for_rules(Some("0"), Rules::Chinese), 0.0);

        // Japanese counting rules: multiples of 50 are treated as tenths (divide by 100).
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
            // Values ending in 25 or 75 cannot be valid half-point komi; treat them as hundredths of a point.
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
