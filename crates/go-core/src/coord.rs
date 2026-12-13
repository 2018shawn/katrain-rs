use crate::board::validate_board_size;
use crate::error::CoreError;
use crate::types::{Move, Point};

/// Standard GTP column letters (25 columns, skipping `I`).
const GTP_COLUMNS: &[u8; 25] = b"ABCDEFGHJKLMNOPQRSTUVWXYZ";

fn sgf_byte_to_axis(byte: u8) -> Option<u8> {
    match byte {
        b'a'..=b'z' => Some(byte - b'a'),
        b'A'..=b'Z' => Some(byte - b'A' + 26),
        _ => None,
    }
}

fn check_point_in_bounds(point: Point, width: u8, height: u8) -> Result<(), CoreError> {
    if point.x < width && point.y < height {
        Ok(())
    } else {
        Err(CoreError::OutOfBounds {
            point,
            width,
            height,
        })
    }
}

impl Point {
    /// Parse a two-letter SGF coordinate (`aa` is the top-left corner).
    pub fn from_sgf(input: &str, board_x: u8, board_y: u8) -> Result<Self, CoreError> {
        validate_board_size(board_x, board_y)?;
        let [bx, by] = input.as_bytes() else {
            return Err(CoreError::InvalidSgfCoord {
                input: input.to_string(),
            });
        };
        let (Some(x), Some(y)) = (sgf_byte_to_axis(*bx), sgf_byte_to_axis(*by)) else {
            return Err(CoreError::InvalidSgfCoord {
                input: input.to_string(),
            });
        };
        let point = Self { x, y };
        check_point_in_bounds(point, board_x, board_y)?;
        Ok(point)
    }

    /// Format as a two-letter SGF coordinate (for example, `(15, 3)` on 19x19 -> `"pd"`).
    pub fn to_sgf(self, board_x: u8, board_y: u8) -> Result<String, CoreError> {
        validate_board_size(board_x, board_y)?;
        check_point_in_bounds(self, board_x, board_y)?;
        let mut out = String::with_capacity(2);
        out.push(char::from(b'a' + self.x));
        out.push(char::from(b'a' + self.y));
        Ok(out)
    }

    /// Parse a GTP coordinate (case-insensitive, skips column `I`, rows start at `1` from the bottom).
    pub fn from_gtp(input: &str, board_x: u8, board_y: u8) -> Result<Self, CoreError> {
        validate_board_size(board_x, board_y)?;
        let (&col_byte, row_bytes) =
            input
                .as_bytes()
                .split_first()
                .ok_or_else(|| CoreError::InvalidGtpCoord {
                    input: input.to_string(),
                })?;

        let col_upper = col_byte.to_ascii_uppercase();
        let x = GTP_COLUMNS
            .iter()
            .position(|&c| c == col_upper)
            .ok_or_else(|| CoreError::InvalidGtpCoord {
                input: input.to_string(),
            })? as u8;

        if row_bytes.is_empty() || row_bytes[0] == b'0' || !row_bytes.iter().all(u8::is_ascii_digit)
        {
            return Err(CoreError::InvalidGtpCoord {
                input: input.to_string(),
            });
        }

        let row_str = std::str::from_utf8(row_bytes).map_err(|_| CoreError::InvalidGtpCoord {
            input: input.to_string(),
        })?;
        let row: u8 = row_str.parse().map_err(|_| CoreError::InvalidGtpCoord {
            input: input.to_string(),
        })?;

        if row > board_y {
            return Err(CoreError::OutOfBounds {
                point: Self { x, y: row },
                width: board_x,
                height: board_y,
            });
        }

        let point = Self {
            x,
            y: board_y - row,
        };
        check_point_in_bounds(point, board_x, board_y)?;
        Ok(point)
    }

    /// Format as an uppercase GTP coordinate (for example, `(15, 3)` on 19x19 -> `"Q16"`).
    pub fn to_gtp(self, board_x: u8, board_y: u8) -> Result<String, CoreError> {
        validate_board_size(board_x, board_y)?;
        check_point_in_bounds(self, board_x, board_y)?;
        let col = char::from(GTP_COLUMNS[usize::from(self.x)]);
        let row = board_y - self.y;
        Ok(format!("{col}{row}"))
    }
}

impl Move {
    /// Parse an SGF move; an empty string or `"tt"` on boards up to 19x19 is parsed as `Move::Pass`.
    pub fn from_sgf(input: &str, board_x: u8, board_y: u8) -> Result<Self, CoreError> {
        validate_board_size(board_x, board_y)?;
        if input.is_empty() || (input == "tt" && board_x <= 19 && board_y <= 19) {
            return Ok(Self::Pass);
        }
        Point::from_sgf(input, board_x, board_y).map(Self::Play)
    }

    /// Format an SGF FF[4] move; `Move::Pass` is serialized as an empty string.
    pub fn to_sgf(self, board_x: u8, board_y: u8) -> Result<String, CoreError> {
        validate_board_size(board_x, board_y)?;
        match self {
            Self::Pass => Ok(String::new()),
            Self::Play(point) => point.to_sgf(board_x, board_y),
        }
    }

    /// Parse a GTP move; `"pass"` (case-insensitive) is parsed as `Move::Pass`.
    pub fn from_gtp(input: &str, board_x: u8, board_y: u8) -> Result<Self, CoreError> {
        validate_board_size(board_x, board_y)?;
        if input.eq_ignore_ascii_case("pass") {
            return Ok(Self::Pass);
        }
        Point::from_gtp(input, board_x, board_y).map(Self::Play)
    }

    /// Format as a GTP / KataGo move string; `Move::Pass` is serialized as `"pass"`.
    pub fn to_gtp(self, board_x: u8, board_y: u8) -> Result<String, CoreError> {
        validate_board_size(board_x, board_y)?;
        match self {
            Self::Pass => Ok("pass".to_string()),
            Self::Play(point) => point.to_gtp(board_x, board_y),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_roundtrip(w: u8, h: u8, x: u8, y: u8, sgf: &str, gtp: &str) {
        let p = Point { x, y };
        assert_eq!(Point::from_sgf(sgf, w, h).unwrap(), p);
        assert_eq!(p.to_sgf(w, h).unwrap(), sgf);
        assert_eq!(Point::from_gtp(gtp, w, h).unwrap(), p);
        assert_eq!(p.to_gtp(w, h).unwrap(), gtp);

        let mv = Move::Play(p);
        assert_eq!(Move::from_sgf(sgf, w, h).unwrap(), mv);
        assert_eq!(mv.to_sgf(w, h).unwrap(), sgf);
        assert_eq!(Move::from_gtp(gtp, w, h).unwrap(), mv);
        assert_eq!(mv.to_gtp(w, h).unwrap(), gtp);
    }

    #[test]
    fn converts_19x19_corners_tengen_and_star_point() {
        assert_roundtrip(19, 19, 0, 0, "aa", "A19");
        assert_roundtrip(19, 19, 18, 0, "sa", "T19");
        assert_roundtrip(19, 19, 0, 18, "as", "A1");
        assert_roundtrip(19, 19, 18, 18, "ss", "T1");
        assert_roundtrip(19, 19, 9, 9, "jj", "K10");
        assert_roundtrip(19, 19, 15, 3, "pd", "Q16");
    }

    #[test]
    fn converts_9x9_13x13_and_25x25() {
        assert_roundtrip(9, 9, 0, 0, "aa", "A9");
        assert_roundtrip(9, 9, 4, 4, "ee", "E5");
        assert_roundtrip(9, 9, 8, 8, "ii", "J1");

        assert_roundtrip(13, 13, 0, 0, "aa", "A13");
        assert_roundtrip(13, 13, 6, 6, "gg", "G7");
        assert_roundtrip(13, 13, 12, 12, "mm", "N1");

        assert_roundtrip(25, 25, 24, 0, "ya", "Z25");
        assert_roundtrip(25, 25, 24, 24, "yy", "Z1");
    }

    #[test]
    fn converts_rectangular_board_and_checks_bounds() {
        assert_roundtrip(13, 9, 0, 0, "aa", "A9");
        assert_roundtrip(13, 9, 12, 0, "ma", "N9");
        assert_roundtrip(13, 9, 0, 8, "ai", "A1");
        assert_roundtrip(13, 9, 12, 8, "mi", "N1");

        for sgf in ["na", "aj"] {
            assert!(matches!(
                Point::from_sgf(sgf, 13, 9),
                Err(CoreError::OutOfBounds { .. })
            ));
        }
        for gtp in ["O1", "A10"] {
            assert!(matches!(
                Point::from_gtp(gtp, 13, 9),
                Err(CoreError::OutOfBounds { .. })
            ));
        }
    }

    #[test]
    fn gtp_skips_letter_i_and_accepts_lowercase() {
        assert_roundtrip(19, 19, 7, 9, "hj", "H10");
        assert_roundtrip(19, 19, 8, 9, "ij", "J10");
        assert_eq!(
            Point::from_gtp("q16", 19, 19).unwrap(),
            Point { x: 15, y: 3 }
        );

        for invalid in ["I10", "i1"] {
            assert!(matches!(
                Point::from_gtp(invalid, 19, 19),
                Err(CoreError::InvalidGtpCoord { .. })
            ));
        }
    }

    #[test]
    fn handles_pass_in_sgf_and_gtp() {
        assert_eq!(Move::from_sgf("", 19, 19).unwrap(), Move::Pass);
        assert_eq!(Move::from_sgf("tt", 19, 19).unwrap(), Move::Pass);
        assert_eq!(Move::from_sgf("tt", 9, 9).unwrap(), Move::Pass);
        assert_eq!(
            Move::from_sgf("tt", 20, 20).unwrap(),
            Move::Play(Point { x: 19, y: 19 })
        );
        assert_eq!(Move::Pass.to_sgf(19, 19).unwrap(), "");

        assert_eq!(Move::from_gtp("pass", 19, 19).unwrap(), Move::Pass);
        assert_eq!(Move::from_gtp("PASS", 19, 19).unwrap(), Move::Pass);
        assert_eq!(Move::Pass.to_gtp(19, 19).unwrap(), "pass");
    }

    #[test]
    fn rejects_malformed_and_out_of_bounds_inputs() {
        for bad_sgf in ["", "a", "abc", "p1", " p"] {
            assert!(matches!(
                Point::from_sgf(bad_sgf, 19, 19),
                Err(CoreError::InvalidSgfCoord { .. })
            ));
        }
        for oob_sgf in ["ta", "at", "tt", "zz", "AA"] {
            assert!(matches!(
                Point::from_sgf(oob_sgf, 19, 19),
                Err(CoreError::OutOfBounds { .. })
            ));
        }
        for bad_gtp in [
            "", "A", "A0", "A01", "A-1", "A+1", "16", "AA1", " Q16", "pass",
        ] {
            assert!(matches!(
                Point::from_gtp(bad_gtp, 19, 19),
                Err(CoreError::InvalidGtpCoord { .. })
            ));
        }
        for oob_gtp in ["A20", "U1"] {
            assert!(matches!(
                Point::from_gtp(oob_gtp, 19, 19),
                Err(CoreError::OutOfBounds { .. })
            ));
        }
        assert!(matches!(
            Move::from_sgf("aa", 0, 19),
            Err(CoreError::InvalidBoardSize { .. })
        ));
        assert!(matches!(
            Move::from_gtp("A1", 26, 19),
            Err(CoreError::InvalidBoardSize { .. })
        ));
    }
}
