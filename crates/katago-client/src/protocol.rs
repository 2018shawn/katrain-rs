use crate::error::ClientError;
use crate::message::{AnalysisUpdate, AnalyzeRequest, MoveCandidate, RequestId, RootAnalysis};
use go_core::board::validate_board_size;
use go_core::{Color, Move, NodeId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

impl RequestId {
    /// Encode as the `id` string used by the KataGo JSON protocol.
    pub fn to_wire_id(self) -> String {
        self.0.to_string()
    }

    /// Strictly parse a non-negative decimal ID produced by [`Self::to_wire_id`].
    pub fn from_wire_id(raw: &str) -> Option<Self> {
        if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        raw.parse::<u64>().ok().map(Self)
    }
}

/// Stone color marker in the KataGo Analysis Engine protocol (`"B"` / `"W"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WireColor {
    #[serde(rename = "B")]
    Black,
    #[serde(rename = "W")]
    White,
}

impl WireColor {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Black => "B",
            Self::White => "W",
        }
    }
}

impl From<Color> for WireColor {
    fn from(color: Color) -> Self {
        match color {
            Color::Black => Self::Black,
            Color::White => Self::White,
        }
    }
}

impl From<WireColor> for Color {
    fn from(color: WireColor) -> Self {
        match color {
            WireColor::Black => Self::Black,
            WireColor::White => Self::White,
        }
    }
}

/// Perspective used by KataGo's `reportAnalysisWinratesAs` for win rates and score leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ReportPerspective {
    /// Always report from Black's perspective (the default override used for queries in this project).
    #[default]
    Black,
    /// Always report from White's perspective.
    White,
    /// Report from the perspective of the player to move (`rootInfo.currentPlayer`).
    #[serde(rename = "SIDETOMOVE")]
    SideToMove,
}

/// Subset of KataGo `overrideSettings` attached to a single query.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_analysis_winrates_as: Option<ReportPerspective>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_time: Option<f64>,
}

impl OverrideSettings {
    /// Force evaluations to use Black's perspective, regardless of the local `analysis.cfg` perspective setting.
    pub const fn black_perspective() -> Self {
        Self {
            report_analysis_winrates_as: Some(ReportPerspective::Black),
            max_time: None,
        }
    }
}

/// Single analysis query JSON object sent to KataGo Analysis Engine stdin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisQuery {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub initial_stones: Vec<(WireColor, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_player: Option<WireColor>,
    /// Always serialize explicitly as `"moves":[]`, even when there are no moves.
    pub moves: Vec<(WireColor, String)>,
    pub rules: String,
    pub komi: f32,
    pub board_x_size: u8,
    pub board_y_size: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analyze_turns: Option<Vec<usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_visits: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_ownership: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_during_search_every: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub override_settings: Option<OverrideSettings>,
}

impl AnalysisQuery {
    /// Build a protocol query from the internal [`AnalyzeRequest`], forcing Black's perspective by default.
    pub fn from_request(request_id: RequestId, req: &AnalyzeRequest) -> Result<Self, ClientError> {
        validate_board_size(req.board_x, req.board_y)?;
        let komi = validate_finite_komi(req.komi)?;
        if req.max_visits == Some(0) {
            return Err(ClientError::InvalidRequest {
                reason: "max_visits must be greater than 0".to_string(),
            });
        }

        let mut initial_stones = Vec::with_capacity(req.initial_stones.len());
        for &(color, point) in &req.initial_stones {
            let coord = point.to_gtp(req.board_x, req.board_y)?;
            initial_stones.push((WireColor::from(color), coord));
        }

        let mut moves = Vec::with_capacity(req.moves.len());
        for &(color, mv) in &req.moves {
            let coord = mv.to_gtp(req.board_x, req.board_y)?;
            moves.push((WireColor::from(color), coord));
        }

        Ok(Self {
            id: request_id.to_wire_id(),
            initial_stones,
            initial_player: req.initial_player.map(WireColor::from),
            moves,
            rules: req.rules.as_katago_str().to_string(),
            komi,
            board_x_size: req.board_x,
            board_y_size: req.board_y,
            analyze_turns: None,
            max_visits: req.max_visits,
            priority: None,
            include_ownership: req.include_ownership.then_some(true),
            report_during_search_every: None,
            override_settings: Some(OverrideSettings::black_perspective()),
        })
    }

    /// Explicitly set the initial player to move (for fixed-handicap games or SGF `PL`).
    pub fn with_initial_player(mut self, color: Color) -> Self {
        self.initial_player = Some(WireColor::from(color));
        self
    }

    /// Set the interval, in seconds, for streaming intermediate search results (must be finite and positive).
    pub fn with_report_during_search_every(mut self, seconds: f64) -> Result<Self, ClientError> {
        validate_positive_seconds("report_during_search_every", seconds)?;
        self.report_during_search_every = Some(seconds);
        Ok(self)
    }

    /// Set the maximum search time override for a query (in seconds; must be finite and positive).
    pub fn with_max_time(mut self, seconds: f64) -> Result<Self, ClientError> {
        validate_positive_seconds("max_time", seconds)?;
        self.override_settings.get_or_insert_default().max_time = Some(seconds);
        Ok(self)
    }

    /// Sets the KataGo scheduling priority (higher values are picked up first by free analysis threads).
    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = Some(priority);
        self
    }

    /// Serialize as a single-line JSON string without a trailing newline.
    pub fn to_json_line(&self) -> Result<String, ClientError> {
        validate_finite_komi(self.komi)?;
        if let Some(seconds) = self.report_during_search_every {
            validate_positive_seconds("report_during_search_every", seconds)?;
        }
        if let Some(seconds) = self.override_settings.as_ref().and_then(|s| s.max_time) {
            validate_positive_seconds("max_time", seconds)?;
        }
        serialize_json_line(self)
    }
}

/// Control command sent to KataGo Analysis Engine stdin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action")]
pub enum ActionRequest {
    #[serde(rename = "terminate")]
    Terminate {
        id: String,
        #[serde(rename = "terminateId")]
        terminate_id: String,
        #[serde(rename = "turnNumbers", skip_serializing_if = "Option::is_none")]
        turn_numbers: Option<Vec<usize>>,
    },
    #[serde(rename = "terminate_all")]
    TerminateAll {
        id: String,
        #[serde(rename = "turnNumbers", skip_serializing_if = "Option::is_none")]
        turn_numbers: Option<Vec<usize>>,
    },
    #[serde(rename = "query_version")]
    QueryVersion { id: String },
}

impl ActionRequest {
    pub fn terminate(control_id: impl Into<String>, target: RequestId) -> Self {
        Self::Terminate {
            id: control_id.into(),
            terminate_id: target.to_wire_id(),
            turn_numbers: None,
        }
    }

    pub fn terminate_all(control_id: impl Into<String>) -> Self {
        Self::TerminateAll {
            id: control_id.into(),
            turn_numbers: None,
        }
    }

    pub fn query_version(control_id: impl Into<String>) -> Self {
        Self::QueryVersion {
            id: control_id.into(),
        }
    }

    /// Serialize as a single-line JSON string without a trailing newline.
    pub fn to_json_line(&self) -> Result<String, ClientError> {
        serialize_json_line(self)
    }
}

/// Core fields from KataGo's raw `rootInfo` response (other fields are ignored for forward compatibility).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RootInfo {
    pub current_player: WireColor,
    pub visits: u32,
    pub winrate: f64,
    pub score_lead: f64,
}

/// Core fields for one entry in KataGo's raw `moveInfos` response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveInfo {
    #[serde(rename = "move")]
    pub mv: String,
    pub order: u32,
    pub visits: u32,
    pub winrate: f64,
    pub score_lead: f64,
    pub prior: f64,
    #[serde(default)]
    pub pv: Vec<String>,
}

/// KataGo regular or streaming analysis response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisResponse {
    pub id: String,
    #[serde(default)]
    pub is_during_search: bool,
    pub turn_number: usize,
    pub root_info: RootInfo,
    #[serde(default)]
    pub move_infos: Vec<MoveInfo>,
    #[serde(default)]
    pub ownership: Option<Vec<f64>>,
}

/// End-of-query response when a query is terminated or produces no results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoResultsResponse {
    pub id: String,
    pub turn_number: usize,
    #[serde(default)]
    pub is_during_search: bool,
    pub no_results: bool,
}

/// Acknowledgment for a control command (`terminate`, `terminate_all`, or `query_version`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionAck {
    pub id: String,
    pub action: String,
    #[serde(rename = "terminateId", default)]
    pub terminate_id: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub git_hash: Option<String>,
}

/// KataGo error response (top-level JSON parsing errors may omit `id` and `field`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: String,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub field: Option<String>,
}

/// KataGo non-fatal warning response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarningResponse {
    pub warning: String,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub field: Option<String>,
}

/// Strongly typed wire message parsed from one line of KataGo stdout JSON.
#[derive(Debug, Clone, PartialEq)]
pub enum WireResponse {
    Analysis(AnalysisResponse),
    NoResults(NoResultsResponse),
    ActionAck(ActionAck),
    Error(ErrorResponse),
    Warning(WarningResponse),
}

impl WireResponse {
    /// Return the raw `id` carried by the response (may be absent on global error lines).
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Analysis(resp) => Some(resp.id.as_str()),
            Self::NoResults(resp) => Some(resp.id.as_str()),
            Self::ActionAck(ack) => Some(ack.id.as_str()),
            Self::Error(err) => err.id.as_deref(),
            Self::Warning(warn) => warn.id.as_deref(),
        }
    }

    /// Parse `id` as a strongly typed request ID if it matches the [`RequestId`] format.
    pub fn request_id(&self) -> Option<RequestId> {
        self.id().and_then(RequestId::from_wire_id)
    }
}

/// Minimal metadata stored for in-flight queries so raw responses can be converted back to [`AnalysisUpdate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestMeta {
    pub request_id: RequestId,
    pub node_id: NodeId,
    pub node_revision: u64,
    pub board_x: u8,
    pub board_y: u8,
    pub perspective: ReportPerspective,
}

impl RequestMeta {
    /// Build metadata using the default settings of [`AnalysisQuery::from_request`] (Black's perspective).
    pub const fn from_request(request_id: RequestId, req: &AnalyzeRequest) -> Self {
        Self {
            request_id,
            node_id: req.node_id,
            node_revision: req.node_revision,
            board_x: req.board_x,
            board_y: req.board_y,
            perspective: ReportPerspective::Black,
        }
    }
}

/// Dispatch and parse a line of KataGo stdout JSON into [`WireResponse`] based on its discriminator field.
pub fn parse_response_line(line: &str) -> Result<WireResponse, ClientError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(ClientError::InvalidResponse {
            reason: "Response line is empty".to_string(),
        });
    }

    let value: Value = serde_json::from_str(trimmed)?;
    let Some(obj) = value.as_object() else {
        return Err(ClientError::InvalidResponse {
            reason: "KataGo response must be a top-level JSON object".to_string(),
        });
    };

    if obj.contains_key("error") {
        return Ok(WireResponse::Error(serde_json::from_value(value)?));
    }
    if obj.contains_key("warning") {
        return Ok(WireResponse::Warning(serde_json::from_value(value)?));
    }
    if obj.contains_key("action") {
        return Ok(WireResponse::ActionAck(serde_json::from_value(value)?));
    }
    if obj.get("noResults").and_then(Value::as_bool) == Some(true) {
        return Ok(WireResponse::NoResults(serde_json::from_value(value)?));
    }
    Ok(WireResponse::Analysis(serde_json::from_value(value)?))
}

impl AnalysisResponse {
    /// Validate the response `id`, GTP coordinates, and floating-point values; normalize to **Black's perspective** using `meta.perspective`.
    /// Stable-sort candidate moves by ascending `order`.
    pub fn into_update(&self, meta: RequestMeta) -> Result<AnalysisUpdate, ClientError> {
        let expected_id = meta.request_id.to_wire_id();
        if self.id != expected_id {
            return Err(ClientError::InvalidResponse {
                reason: format!(
                    "Response id mismatch: expected {expected_id:?}, got {:?}",
                    self.id
                ),
            });
        }
        validate_board_size(meta.board_x, meta.board_y)?;

        let current_player = Color::from(self.root_info.current_player);
        let (black_winrate, black_score_lead) = normalize_eval(
            self.root_info.winrate,
            self.root_info.score_lead,
            current_player,
            meta.perspective,
        )?;

        let mut moves = Vec::with_capacity(self.move_infos.len());
        for info in &self.move_infos {
            let mv = Move::from_gtp(&info.mv, meta.board_x, meta.board_y)?;
            let (move_wr, move_score) = normalize_eval(
                info.winrate,
                info.score_lead,
                current_player,
                meta.perspective,
            )?;
            let prior = normalize_zero(require_finite("prior", info.prior)?.clamp(0.0, 1.0));

            let mut pv = Vec::with_capacity(info.pv.len());
            for step in &info.pv {
                pv.push(Move::from_gtp(step, meta.board_x, meta.board_y)?);
            }

            moves.push(MoveCandidate {
                mv,
                order: info.order,
                visits: info.visits,
                black_winrate: move_wr,
                black_score_lead: move_score,
                prior,
                pv,
            });
        }
        moves.sort_by_key(|candidate| candidate.order);

        Ok(AnalysisUpdate {
            request_id: meta.request_id,
            node_id: meta.node_id,
            node_revision: meta.node_revision,
            is_during_search: self.is_during_search,
            root: RootAnalysis {
                current_player,
                visits: self.root_info.visits,
                black_winrate,
                black_score_lead,
            },
            moves,
        })
    }
}

fn validate_finite_komi(komi: f32) -> Result<f32, ClientError> {
    if !komi.is_finite() {
        return Err(ClientError::InvalidRequest {
            reason: format!("Komi must be a finite floating-point number, got {komi}"),
        });
    }
    Ok(if komi == 0.0 { 0.0 } else { komi })
}

fn validate_positive_seconds(field: &str, seconds: f64) -> Result<(), ClientError> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err(ClientError::InvalidRequest {
            reason: format!(
                "{field} must be a finite floating-point number greater than 0, got {seconds}"
            ),
        });
    }
    Ok(())
}

fn serialize_json_line<T: Serialize>(payload: &T) -> Result<String, ClientError> {
    let line = serde_json::to_string(payload)?;
    if line.contains('\n') || line.contains('\r') {
        return Err(ClientError::InvalidRequest {
            reason: "Serialized JSON contains an unescaped line break".to_string(),
        });
    }
    Ok(line)
}

fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

fn require_finite(field: &str, value: f64) -> Result<f64, ClientError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(ClientError::InvalidResponse {
            reason: format!("Field {field} is not a finite floating-point number: {value}"),
        })
    }
}

fn normalize_eval(
    winrate: f64,
    score_lead: f64,
    current_player: Color,
    perspective: ReportPerspective,
) -> Result<(f64, f64), ClientError> {
    let winrate = require_finite("winrate", winrate)?;
    let score_lead = require_finite("scoreLead", score_lead)?;
    let invert = match perspective {
        ReportPerspective::Black => false,
        ReportPerspective::White => true,
        ReportPerspective::SideToMove => current_player == Color::White,
    };
    let (black_winrate, black_score_lead) = if invert {
        (1.0 - winrate, -score_lead)
    } else {
        (winrate, score_lead)
    };
    Ok((
        normalize_zero(black_winrate.clamp(0.0, 1.0)),
        normalize_zero(black_score_lead),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use go_core::{Point, Rules};
    use serde_json::json;

    fn sample_request() -> AnalyzeRequest {
        AnalyzeRequest {
            node_id: NodeId(7),
            node_revision: 3,
            board_x: 19,
            board_y: 19,
            rules: Rules::Chinese,
            komi: 7.5,
            initial_stones: Vec::new(),
            initial_player: None,
            moves: Vec::new(),
            max_visits: None,
            include_ownership: false,
        }
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() <= 1e-12,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn serializes_minimal_query_keeping_empty_moves_and_black_override() {
        let mut req = sample_request();
        req.komi = -0.0;
        let query = AnalysisQuery::from_request(RequestId(1), &req).unwrap();
        let line = query.to_json_line().unwrap();
        let value: Value = serde_json::from_str(&line).unwrap();

        assert_eq!(value["id"], json!("1"));
        assert_eq!(value["moves"], json!([]));
        assert_eq!(value["rules"], json!("chinese"));
        assert_eq!(value["komi"], json!(0.0));
        assert_eq!(value["boardXSize"], json!(19));
        assert_eq!(value["boardYSize"], json!(19));
        assert_eq!(
            value["overrideSettings"],
            json!({ "reportAnalysisWinratesAs": "BLACK" })
        );
        for omitted in [
            "initialStones",
            "initialPlayer",
            "analyzeTurns",
            "maxVisits",
            "includeOwnership",
            "reportDuringSearchEvery",
            "priority",
        ] {
            assert!(value.get(omitted).is_none(), "unexpected field {omitted}");
        }
    }

    #[test]
    fn serializes_full_rectangular_query_with_pass_and_options() {
        let req = AnalyzeRequest {
            node_id: NodeId(12),
            node_revision: 9,
            board_x: 13,
            board_y: 9,
            rules: Rules::TrompTaylor,
            komi: 6.5,
            initial_stones: vec![(Color::Black, Point { x: 8, y: 0 })],
            initial_player: Some(Color::White),
            moves: vec![
                (Color::White, Move::Play(Point { x: 12, y: 8 })),
                (Color::Black, Move::Pass),
            ],
            max_visits: Some(400),
            include_ownership: true,
        };
        let query = AnalysisQuery::from_request(RequestId(42), &req)
            .unwrap()
            .with_initial_player(Color::White)
            .with_report_during_search_every(0.25)
            .unwrap()
            .with_max_time(5.0)
            .unwrap()
            .with_priority(-10);

        let line = query.to_json_line().unwrap();
        assert!(!line.contains('\n'));
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["id"], json!("42"));
        assert_eq!(value["initialStones"], json!([["B", "J9"]]));
        assert_eq!(value["initialPlayer"], json!("W"));
        assert_eq!(value["moves"], json!([["W", "N1"], ["B", "pass"]]));
        assert_eq!(value["rules"], json!("tromp-taylor"));
        assert_eq!(value["komi"], json!(6.5));
        assert_eq!(value["boardXSize"], json!(13));
        assert_eq!(value["boardYSize"], json!(9));
        assert_eq!(value["maxVisits"], json!(400));
        assert_eq!(value["includeOwnership"], json!(true));
        assert_eq!(value["reportDuringSearchEvery"], json!(0.25));
        assert_eq!(value["priority"], json!(-10));
        assert_eq!(
            value["overrideSettings"],
            json!({ "reportAnalysisWinratesAs": "BLACK", "maxTime": 5.0 })
        );
    }

    #[test]
    fn rejects_invalid_query_inputs() {
        let mut bad_size = sample_request();
        bad_size.board_x = 0;
        assert!(matches!(
            AnalysisQuery::from_request(RequestId(1), &bad_size),
            Err(ClientError::Core(_))
        ));

        let mut oob_move = sample_request();
        oob_move.board_x = 9;
        oob_move.board_y = 9;
        oob_move
            .moves
            .push((Color::Black, Move::Play(Point { x: 9, y: 0 })));
        assert!(matches!(
            AnalysisQuery::from_request(RequestId(1), &oob_move),
            Err(ClientError::Core(_))
        ));

        for bad_komi in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut req = sample_request();
            req.komi = bad_komi;
            assert!(matches!(
                AnalysisQuery::from_request(RequestId(1), &req),
                Err(ClientError::InvalidRequest { .. })
            ));
        }

        let mut zero_visits = sample_request();
        zero_visits.max_visits = Some(0);
        assert!(matches!(
            AnalysisQuery::from_request(RequestId(1), &zero_visits),
            Err(ClientError::InvalidRequest { .. })
        ));

        for bad_sec in [0.0, -0.5, f64::NAN, f64::INFINITY] {
            let q = AnalysisQuery::from_request(RequestId(1), &sample_request()).unwrap();
            assert!(q.with_report_during_search_every(bad_sec).is_err());
            let q = AnalysisQuery::from_request(RequestId(1), &sample_request()).unwrap();
            assert!(q.with_max_time(bad_sec).is_err());
        }
    }

    #[test]
    fn serializes_actions_and_validates_wire_request_ids() {
        assert_eq!(RequestId(0).to_wire_id(), "0");
        assert_eq!(RequestId::from_wire_id("0"), Some(RequestId(0)));
        assert_eq!(RequestId::from_wire_id("98765"), Some(RequestId(98765)));
        for invalid in ["", "+1", "-1", " 1", "term-1", "99999999999999999999999"] {
            assert_eq!(RequestId::from_wire_id(invalid), None);
        }

        let term: Value = serde_json::from_str(
            &ActionRequest::terminate("term-1", RequestId(42))
                .to_json_line()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            term,
            json!({ "id": "term-1", "action": "terminate", "terminateId": "42" })
        );

        let term_all: Value = serde_json::from_str(
            &ActionRequest::terminate_all("term-2")
                .to_json_line()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            term_all,
            json!({ "id": "term-2", "action": "terminate_all" })
        );

        let ver: Value = serde_json::from_str(
            &ActionRequest::query_version("ver-1")
                .to_json_line()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(ver, json!({ "id": "ver-1", "action": "query_version" }));
    }

    #[test]
    fn parses_analysis_response_ignores_unknown_fields_and_sorts_moves() {
        let line = r#"{
            "id": "15",
            "isDuringSearch": true,
            "turnNumber": 2,
            "rootInfo": {
                "currentPlayer": "W",
                "visits": 250,
                "winrate": 0.46,
                "scoreLead": -0.8,
                "symHash": "abc",
                "humanWinrate": 0.5
            },
            "moveInfos": [
                {
                    "move": "pass",
                    "order": 1,
                    "visits": 10,
                    "winrate": 0.62,
                    "scoreLead": 2.4,
                    "prior": 0.01,
                    "pv": ["pass", "pass"],
                    "edgeVisits": 11
                },
                {
                    "move": "Q16",
                    "order": 0,
                    "visits": 240,
                    "winrate": 0.45,
                    "scoreLead": -0.9,
                    "prior": 0.34,
                    "pv": ["Q16", "D4"],
                    "lcb": 0.42
                }
            ],
            "extraTopLevel": [1, 2, 3]
        }"#;

        let wire = parse_response_line(line).unwrap();
        assert_eq!(wire.id(), Some("15"));
        assert_eq!(wire.request_id(), Some(RequestId(15)));

        let WireResponse::Analysis(resp) = wire else {
            panic!("expected Analysis variant");
        };
        let meta = RequestMeta::from_request(RequestId(15), &sample_request());
        let update = resp.into_update(meta).unwrap();

        assert_eq!(update.request_id, RequestId(15));
        assert_eq!(update.node_id, NodeId(7));
        assert_eq!(update.node_revision, 3);
        assert!(update.is_during_search);
        assert_eq!(update.root.current_player, Color::White);
        assert_eq!(update.root.visits, 250);
        assert_close(update.root.black_winrate, 0.46);
        assert_close(update.root.black_score_lead, -0.8);

        assert_eq!(update.moves.len(), 2);
        assert_eq!(update.moves[0].order, 0);
        assert_eq!(update.moves[0].mv, Move::Play(Point { x: 15, y: 3 }));
        assert_eq!(
            update.moves[0].pv,
            vec![
                Move::Play(Point { x: 15, y: 3 }),
                Move::Play(Point { x: 3, y: 15 }),
            ]
        );
        assert_eq!(update.moves[1].order, 1);
        assert_eq!(update.moves[1].mv, Move::Pass);
    }

    #[test]
    fn normalizes_all_reporting_perspectives_to_black() {
        let make_resp = |player: WireColor, wr: f64, score: f64| AnalysisResponse {
            id: "9".to_string(),
            is_during_search: false,
            turn_number: 1,
            root_info: RootInfo {
                current_player: player,
                visits: 100,
                winrate: wr,
                score_lead: score,
            },
            move_infos: vec![MoveInfo {
                mv: "D4".to_string(),
                order: 0,
                visits: 100,
                winrate: 0.75,
                score_lead: 3.5,
                prior: 0.5,
                pv: vec!["D4".to_string()],
            }],
            ownership: None,
        };

        let cases = [
            (
                WireColor::White,
                ReportPerspective::Black,
                0.65,
                2.0,
                0.65,
                2.0,
                0.75,
                3.5,
            ),
            (
                WireColor::Black,
                ReportPerspective::White,
                0.65,
                2.0,
                0.35,
                -2.0,
                0.25,
                -3.5,
            ),
            (
                WireColor::Black,
                ReportPerspective::SideToMove,
                0.65,
                2.0,
                0.65,
                2.0,
                0.75,
                3.5,
            ),
            (
                WireColor::White,
                ReportPerspective::SideToMove,
                0.65,
                2.0,
                0.35,
                -2.0,
                0.25,
                -3.5,
            ),
        ];

        for (player, perspective, wr, score, exp_wr, exp_score, exp_m_wr, exp_m_score) in cases {
            let mut meta = RequestMeta::from_request(RequestId(9), &sample_request());
            meta.perspective = perspective;
            let update = make_resp(player, wr, score).into_update(meta).unwrap();
            assert_close(update.root.black_winrate, exp_wr);
            assert_close(update.root.black_score_lead, exp_score);
            assert_close(update.moves[0].black_winrate, exp_m_wr);
            assert_close(update.moves[0].black_score_lead, exp_m_score);
        }

        let mut white_meta = RequestMeta::from_request(RequestId(9), &sample_request());
        white_meta.perspective = ReportPerspective::White;
        let zero_update = make_resp(WireColor::White, 1.0, 0.0)
            .into_update(white_meta)
            .unwrap();
        assert_eq!(zero_update.root.black_winrate, 0.0);
        assert!(zero_update.root.black_winrate.is_sign_positive());
        assert_eq!(zero_update.root.black_score_lead, 0.0);
        assert!(zero_update.root.black_score_lead.is_sign_positive());
    }

    #[test]
    fn parses_non_analysis_wire_messages() {
        let no_res = parse_response_line(r#"{"id":"4","turnNumber":3,"noResults":true}"#).unwrap();
        assert_eq!(
            no_res,
            WireResponse::NoResults(NoResultsResponse {
                id: "4".to_string(),
                turn_number: 3,
                is_during_search: false,
                no_results: true,
            })
        );

        let ack = parse_response_line(
            r#"{"id":"ver-1","action":"query_version","version":"1.16.0","git_hash":"deadbeef"}"#,
        )
        .unwrap();
        assert_eq!(ack.request_id(), None);
        assert!(
            matches!(ack, WireResponse::ActionAck(a) if a.version.as_deref() == Some("1.16.0"))
        );

        let warn =
            parse_response_line(r#"{"id":"4","field":"maxVisits","warning":"clamped"}"#).unwrap();
        assert!(matches!(warn, WireResponse::Warning(w) if w.warning == "clamped"));

        let global_err = parse_response_line(r#"{"error":"could not parse json"}"#).unwrap();
        assert_eq!(global_err.id(), None);
        assert!(matches!(global_err, WireResponse::Error(e) if e.field.is_none()));

        let false_no_res = parse_response_line(
            r#"{"id":"5","turnNumber":0,"noResults":false,"rootInfo":{"currentPlayer":"B","visits":1,"winrate":0.5,"scoreLead":0.0},"moveInfos":[]}"#,
        )
        .unwrap();
        assert!(matches!(false_no_res, WireResponse::Analysis(_)));
    }

    #[test]
    fn rejects_malformed_and_mismatched_responses() {
        for bad in [
            "",
            "   \n",
            "[]",
            "123",
            "\"ok\"",
            "{not-json",
            r#"{"id":"1"}"#,
        ] {
            assert!(
                parse_response_line(bad).is_err(),
                "expected error for {bad:?}"
            );
        }

        let line = r#"{"id":"2","turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":10,"winrate":0.5,"scoreLead":0.0},"moveInfos":[{"move":"I10","order":0,"visits":10,"winrate":0.5,"scoreLead":0.0,"prior":0.2,"pv":[]}]}"#;
        let WireResponse::Analysis(resp) = parse_response_line(line).unwrap() else {
            panic!("expected Analysis");
        };

        let wrong_id = RequestMeta::from_request(RequestId(1), &sample_request());
        assert!(matches!(
            resp.into_update(wrong_id),
            Err(ClientError::InvalidResponse { .. })
        ));

        let right_id = RequestMeta::from_request(RequestId(2), &sample_request());
        assert!(matches!(
            resp.into_update(right_id),
            Err(ClientError::Core(_))
        ));

        let nan_resp = AnalysisResponse {
            id: "2".to_string(),
            is_during_search: false,
            turn_number: 0,
            root_info: RootInfo {
                current_player: WireColor::Black,
                visits: 1,
                winrate: f64::NAN,
                score_lead: 0.0,
            },
            move_infos: Vec::new(),
            ownership: None,
        };
        assert!(matches!(
            nan_resp.into_update(right_id),
            Err(ClientError::InvalidResponse { .. })
        ));
    }

    #[test]
    fn forwards_request_initial_player_into_query() {
        let mut req = sample_request();
        req.initial_player = Some(Color::White);
        let query = AnalysisQuery::from_request(RequestId(3), &req).unwrap();
        let value: Value = serde_json::from_str(&query.to_json_line().unwrap()).unwrap();
        assert_eq!(value["initialPlayer"], json!("W"));
    }
}
