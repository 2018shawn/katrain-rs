use crate::error::ClientError;
use crate::message::{AnalyzeRequest, EngineEvent, RequestId};
use crate::protocol::{
    ActionRequest, AnalysisQuery, ErrorResponse, RequestMeta, WireResponse, parse_response_line,
};
use go_core::NodeId;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Default debounce window for merging consecutive `AnalyzeNode` requests during rapid navigation.
pub const DEFAULT_DEBOUNCE_WINDOW: Duration = Duration::from_millis(80);

/// KataGo scheduling priority for interactive focus queries (`AnalyzeNode`).
const FOCUS_QUERY_PRIORITY: i32 = 0;

/// KataGo scheduling priority for background mainline batch queries (`AnalyzeBatch`).
const BATCH_QUERY_PRIORITY: i32 = -10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryKind {
    Focus,
    Batch,
}

const STARTUP_CONTROL_ID: &str = "ctrl-startup";

/// Scheduler state-machine policy (created from `EngineClientConfig`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SchedulerConfig {
    pub(crate) report_during_search_every: Option<f64>,
    pub(crate) debounce_window: Duration,
    pub(crate) cancel_previous_on_analyze: bool,
}

/// Side-effect commands produced by the state machine and executed by the async session loop in `client`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SchedulerAction {
    SendLine(String),
    Emit(EngineEvent),
}

struct PendingEntry {
    request: AnalyzeRequest,
    deadline: Instant,
}

struct InFlightEntry {
    meta: RequestMeta,
    node_id: NodeId,
    node_revision: u64,
    request: AnalyzeRequest,
    last_emitted_visits: Option<u32>,
    is_batch: bool,
}

/// Synchronous state machine for scheduling KataGo queries.
///
/// Coordinates:
/// - Debouncing during rapid navigation (identical pending requests do not reset their deadlines, avoiding starvation).
/// - Deduplication of equivalent pending and in-flight requests (completed requests can be explicitly recomputed).
/// - Single-focus preemption (by default, a new request immediately terminates the old in-flight query).
/// - Three stale-response guards: live `RequestId` set, focused `active_request`, and per-node `node_revision` watermarks.
pub(crate) struct QueryScheduler {
    config: SchedulerConfig,
    ready: bool,
    next_request_id: u64,
    next_control_id: u64,
    active_request: Option<RequestId>,
    pending: Vec<PendingEntry>,
    in_flight: HashMap<RequestId, InFlightEntry>,
    node_watermarks: HashMap<NodeId, u64>,
}

impl QueryScheduler {
    pub(crate) fn new(config: SchedulerConfig) -> Self {
        Self {
            config,
            ready: false,
            next_request_id: 1,
            next_control_id: 1,
            active_request: None,
            pending: Vec::new(),
            in_flight: HashMap::new(),
            node_watermarks: HashMap::new(),
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.ready
    }

    /// Build the startup `query_version` handshake JSON line.
    pub(crate) fn start_handshake(&self) -> Result<String, ClientError> {
        ActionRequest::query_version(STARTUP_CONTROL_ID).to_json_line()
    }

    /// Return the earliest pending debounce deadline, or `None` if no request is queued.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.pending.iter().map(|entry| entry.deadline).min()
    }

    /// Handles a focus analysis request: validates revision, deduplicates,
    /// pre-validates serialization, cancels superseded queries, and debounces or dispatches.
    pub(crate) fn on_analyze(&mut self, req: AnalyzeRequest, now: Instant) -> Vec<SchedulerAction> {
        let mut actions = Vec::new();

        if self.is_stale_revision(req.node_id, req.node_revision) {
            tracing::debug!(
                node_id = req.node_id.0,
                node_revision = req.node_revision,
                "ignoring stale analysis request below node watermark"
            );
            return actions;
        }

        if self.is_duplicate(&req) {
            tracing::debug!(
                node_id = req.node_id.0,
                node_revision = req.node_revision,
                "skipping duplicate pending or in-flight analysis request"
            );
            return actions;
        }

        let provisional_id = RequestId(self.next_request_id);
        let line = match self.build_query_line(provisional_id, &req, QueryKind::Focus) {
            Ok(line) => line,
            Err(err) => {
                actions.push(SchedulerAction::Emit(EngineEvent::Error(err.to_string())));
                return actions;
            }
        };

        self.record_revision(req.node_id, req.node_revision);

        if self.config.cancel_previous_on_analyze {
            self.cancel_focus_and_node_in_flight(req.node_id, &mut actions);
            self.pending.clear();
        } else {
            self.cancel_node_in_flight(req.node_id, &mut actions);
            self.pending
                .retain(|entry| entry.request.node_id != req.node_id);
        }

        if self.config.debounce_window.is_zero() {
            // Must pass `is_batch = false` so `active_request` tracks the focus query.
            self.commit_dispatch(provisional_id, req, line, false, &mut actions);
        } else {
            self.pending.push(PendingEntry {
                request: req,
                deadline: now + self.config.debounce_window,
            });
        }

        actions
    }

    /// Dispatch all debounced requests due at or before `now`, ordered by deadline.
    pub(crate) fn flush_due(&mut self, now: Instant) -> Vec<SchedulerAction> {
        if self.pending.is_empty() {
            return Vec::new();
        }

        let mut due = Vec::new();
        let mut remaining = Vec::new();
        for entry in self.pending.drain(..) {
            if entry.deadline <= now {
                due.push(entry);
            } else {
                remaining.push(entry);
            }
        }
        self.pending = remaining;
        due.sort_by_key(|entry| entry.deadline);

        let mut actions = Vec::new();
        for entry in due {
            if self.is_stale_revision(entry.request.node_id, entry.request.node_revision) {
                tracing::debug!(
                    node_id = entry.request.node_id.0,
                    node_revision = entry.request.node_revision,
                    "Skipping dispatch because the node revision expired before the debounce deadline"
                );
                continue;
            }
            let request_id = RequestId(self.next_request_id);
            match self.build_query_line(request_id, &entry.request, QueryKind::Focus) {
                Ok(line) => {
                    self.commit_dispatch(request_id, entry.request, line, false, &mut actions)
                }
                Err(err) => {
                    actions.push(SchedulerAction::Emit(EngineEvent::Error(err.to_string())));
                }
            }
        }
        actions
    }

    /// Cancel a node's pending debounced request (remove silently) and all in-flight queries (send `terminate`).
    pub(crate) fn on_cancel_node(&mut self, node_id: NodeId) -> Vec<SchedulerAction> {
        self.pending
            .retain(|entry| entry.request.node_id != node_id);
        let mut actions = Vec::new();
        self.cancel_node_in_flight(node_id, &mut actions);
        actions
    }

    /// Cancel all pending and in-flight queries and send `terminate_all`.
    ///
    /// Also clear `node_watermarks` so a reused KataGo process can load a new SGF whose node revisions restart at 0.
    /// Late responses from the previous game are still discarded using monotonically increasing `RequestId`s.
    pub(crate) fn on_cancel_all(&mut self) -> Vec<SchedulerAction> {
        self.pending.clear();
        self.in_flight.clear();
        self.active_request = None;
        self.node_watermarks.clear();

        let control_id = self.alloc_control_id();
        match ActionRequest::terminate_all(control_id).to_json_line() {
            Ok(line) => vec![SchedulerAction::SendLine(line)],
            Err(err) => vec![SchedulerAction::Emit(EngineEvent::Error(err.to_string()))],
        }
    }

    /// Parse and handle one line of KataGo `stdout`.
    pub(crate) fn on_stdout_line(&mut self, line: &str) -> Vec<SchedulerAction> {
        let mut actions = Vec::new();
        let wire = match parse_response_line(line) {
            Ok(wire) => wire,
            Err(err) => {
                tracing::warn!(raw_line = %line, "Failed to parse KataGo output line: {err}");
                actions.push(SchedulerAction::Emit(EngineEvent::Error(format!(
                    "Failed to parse KataGo response: {err}"
                ))));
                return actions;
            }
        };

        match wire {
            WireResponse::ActionAck(ack) => {
                if !self.ready && ack.id == STARTUP_CONTROL_ID && ack.action == "query_version" {
                    self.ready = true;
                    tracing::info!(
                        version = ack.version.as_deref().unwrap_or("unknown"),
                        git_hash = ack.git_hash.as_deref().unwrap_or("unknown"),
                        "KataGo Analysis Engine is ready"
                    );
                    actions.push(SchedulerAction::Emit(EngineEvent::Ready));
                } else {
                    tracing::debug!(
                        id = %ack.id,
                        action = %ack.action,
                        terminate_id = ?ack.terminate_id,
                        "Received KataGo control-command acknowledgment"
                    );
                }
            }
            WireResponse::Analysis(resp) => {
                let Some(req_id) = RequestId::from_wire_id(&resp.id) else {
                    tracing::debug!(id = %resp.id, "Ignoring analysis response with a non-request ID format");
                    return actions;
                };
                let Some((meta, node_id, node_revision, last_visits, is_batch)) =
                    self.in_flight.get(&req_id).map(|entry| {
                        (
                            entry.meta,
                            entry.node_id,
                            entry.node_revision,
                            entry.last_emitted_visits,
                            entry.is_batch,
                        )
                    })
                else {
                    tracing::debug!(id = %resp.id, "ignoring analysis response for unknown or canceled request");
                    return actions;
                };
                if !is_batch
                    && self.config.cancel_previous_on_analyze
                    && self.active_request != Some(req_id)
                {
                    self.remove_in_flight(req_id);
                    tracing::debug!(id = %resp.id, "ignoring analysis response for non-active focus request");
                    return actions;
                }
                // Keep the existing revision check, `remove_in_flight`, and `into_update` logic unchanged.
                if self.is_stale_revision(node_id, node_revision) {
                    self.remove_in_flight(req_id);
                    tracing::debug!(
                        id = %resp.id,
                        node_id = node_id.0,
                        node_revision,
                        "Ignoring analysis response with an expired node revision"
                    );
                    return actions;
                }
                let is_during_search = resp.is_during_search;
                if !is_during_search {
                    self.remove_in_flight(req_id);
                }
                match resp.into_update(meta) {
                    Ok(update) => {
                        if is_during_search
                            && last_visits.is_some_and(|prev| update.root.visits < prev)
                        {
                            tracing::debug!(
                                id = %update.request_id.0,
                                visits = update.root.visits,
                                prev_visits = ?last_visits,
                                "Ignoring streaming intermediate analysis response with a regressed visit count"
                            );
                            return actions;
                        }
                        if let Some(entry) = is_during_search
                            .then(|| self.in_flight.get_mut(&req_id))
                            .flatten()
                        {
                            entry.last_emitted_visits = Some(update.root.visits);
                        }
                        actions.push(SchedulerAction::Emit(EngineEvent::Update(update)));
                    }
                    Err(err) => {
                        tracing::warn!(id = %req_id.0, "Failed to convert KataGo analysis response: {err}");
                        actions.push(SchedulerAction::Emit(EngineEvent::Error(format!(
                            "Failed to convert KataGo analysis response: {err}"
                        ))));
                    }
                }
            }
            WireResponse::NoResults(no_res) => {
                if let Some(req_id) = RequestId::from_wire_id(&no_res.id) {
                    self.remove_in_flight(req_id);
                }
                tracing::debug!(
                    id = %no_res.id,
                    turn_number = no_res.turn_number,
                    "KataGo returned noResults"
                );
            }
            WireResponse::Warning(warn) => {
                tracing::warn!(
                    id = ?warn.id,
                    field = ?warn.field,
                    "KataGo warning: {}",
                    warn.warning
                );
            }
            WireResponse::Error(err) => {
                if let Some(req_id) = err.id.as_deref().and_then(RequestId::from_wire_id) {
                    let was_active = self.remove_in_flight(req_id);
                    if !was_active && req_id.0 < self.next_request_id {
                        tracing::debug!(
                            id = %req_id.0,
                            error = %err.error,
                            "Ignoring KataGo error response for a cancelled or completed request"
                        );
                        return actions;
                    }
                }
                let formatted = format_wire_error(&err);
                tracing::error!("{formatted}");
                actions.push(SchedulerAction::Emit(EngineEvent::Error(formatted)));
            }
        }

        actions
    }

    /// Accepts a background batch query with zero debounce, no streaming reports,
    /// and per-node replacement only (preserving other in-flight queries).
    pub(crate) fn on_analyze_batch(&mut self, req: AnalyzeRequest) -> Vec<SchedulerAction> {
        let mut actions = Vec::new();

        if self.is_stale_revision(req.node_id, req.node_revision) {
            tracing::debug!(
                node_id = req.node_id.0,
                node_revision = req.node_revision,
                "ignoring stale batch analysis request below node watermark"
            );
            return actions;
        }

        if self.is_duplicate_for_node(&req) {
            tracing::debug!(
                node_id = req.node_id.0,
                node_revision = req.node_revision,
                "skipping duplicate batch analysis request"
            );
            return actions;
        }

        let provisional_id = RequestId(self.next_request_id);
        let line = match self.build_query_line(provisional_id, &req, QueryKind::Batch) {
            Ok(line) => line,
            Err(err) => {
                actions.push(SchedulerAction::Emit(EngineEvent::Error(err.to_string())));
                return actions;
            }
        };

        self.record_revision(req.node_id, req.node_revision);
        self.cancel_node_in_flight(req.node_id, &mut actions);
        self.pending
            .retain(|entry| entry.request.node_id != req.node_id);
        self.commit_dispatch(provisional_id, req, line, true, &mut actions);
        actions
    }

    fn alloc_control_id(&mut self) -> String {
        let id = self.next_control_id;
        self.next_control_id = self.next_control_id.wrapping_add(1).max(1);
        format!("ctrl-{id}")
    }

    fn is_stale_revision(&self, node_id: NodeId, revision: u64) -> bool {
        self.node_watermarks
            .get(&node_id)
            .is_some_and(|&watermark| revision < watermark)
    }

    fn record_revision(&mut self, node_id: NodeId, revision: u64) {
        self.node_watermarks
            .entry(node_id)
            .and_modify(|current| *current = (*current).max(revision))
            .or_insert(revision);
    }

    fn is_duplicate(&self, req: &AnalyzeRequest) -> bool {
        if self.config.cancel_previous_on_analyze {
            if let Some(pending) = self.pending.first() {
                same_request_signature(&pending.request, req)
            } else {
                // Ignore in-flight batch entries so clicking one still preempts sibling batch work.
                self.in_flight
                    .values()
                    .any(|entry| !entry.is_batch && same_request_signature(&entry.request, req))
            }
        } else {
            self.is_duplicate_for_node(req)
        }
    }

    fn is_duplicate_for_node(&self, req: &AnalyzeRequest) -> bool {
        if let Some(pending) = self
            .pending
            .iter()
            .find(|entry| entry.request.node_id == req.node_id)
        {
            same_request_signature(&pending.request, req)
        } else {
            self.in_flight.values().any(|entry| {
                entry.node_id == req.node_id && same_request_signature(&entry.request, req)
            })
        }
    }

    fn build_query_line(
        &self,
        request_id: RequestId,
        req: &AnalyzeRequest,
        kind: QueryKind,
    ) -> Result<String, ClientError> {
        let priority = match kind {
            QueryKind::Focus => FOCUS_QUERY_PRIORITY,
            QueryKind::Batch => BATCH_QUERY_PRIORITY,
        };
        let mut query = AnalysisQuery::from_request(request_id, req)?.with_priority(priority);
        if kind == QueryKind::Focus
            && let Some(seconds) = self.config.report_during_search_every
        {
            query = query.with_report_during_search_every(seconds)?;
        }
        query.to_json_line()
    }

    /// Terminates superseded focus queries and any in-flight batch query for `node_id`,
    /// preserving sibling batch searches so KataGo schedules the focus query via priority.
    fn cancel_focus_and_node_in_flight(
        &mut self,
        node_id: NodeId,
        actions: &mut Vec<SchedulerAction>,
    ) {
        let targets: Vec<RequestId> = self
            .in_flight
            .iter()
            .filter_map(|(&req_id, entry)| {
                (!entry.is_batch || entry.node_id == node_id).then_some(req_id)
            })
            .collect();
        self.cancel_request_ids(targets, actions);
    }

    fn commit_dispatch(
        &mut self,
        request_id: RequestId,
        request: AnalyzeRequest,
        line: String,
        is_batch: bool,
        actions: &mut Vec<SchedulerAction>,
    ) {
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        let meta = RequestMeta::from_request(request_id, &request);
        let node_id = request.node_id;
        let node_revision = request.node_revision;
        self.in_flight.insert(
            request_id,
            InFlightEntry {
                meta,
                node_id,
                node_revision,
                request,
                last_emitted_visits: None,
                is_batch,
            },
        );
        if !is_batch && self.config.cancel_previous_on_analyze {
            self.active_request = Some(request_id);
        }
        actions.push(SchedulerAction::SendLine(line));
    }

    fn cancel_node_in_flight(&mut self, node_id: NodeId, actions: &mut Vec<SchedulerAction>) {
        let targets: Vec<RequestId> = self
            .in_flight
            .iter()
            .filter_map(|(&req_id, entry)| (entry.node_id == node_id).then_some(req_id))
            .collect();
        self.cancel_request_ids(targets, actions);
    }

    fn cancel_request_ids(
        &mut self,
        mut targets: Vec<RequestId>,
        actions: &mut Vec<SchedulerAction>,
    ) {
        targets.sort_unstable();
        for target in targets {
            let control_id = self.alloc_control_id();
            match ActionRequest::terminate(control_id, target).to_json_line() {
                Ok(line) => {
                    actions.push(SchedulerAction::SendLine(line));
                    self.remove_in_flight(target);
                }
                Err(err) => {
                    actions.push(SchedulerAction::Emit(EngineEvent::Error(err.to_string())));
                }
            }
        }
    }

    fn remove_in_flight(&mut self, request_id: RequestId) -> bool {
        if self.active_request == Some(request_id) {
            self.active_request = None;
        }
        self.in_flight.remove(&request_id).is_some()
    }
}

fn same_request_signature(a: &AnalyzeRequest, b: &AnalyzeRequest) -> bool {
    a.node_id == b.node_id
        && a.node_revision == b.node_revision
        && a.board_x == b.board_x
        && a.board_y == b.board_y
        && a.rules == b.rules
        && normalize_f32_bits(a.komi) == normalize_f32_bits(b.komi)
        && a.initial_stones == b.initial_stones
        && a.moves == b.moves
        && a.max_visits == b.max_visits
        && a.include_ownership == b.include_ownership
}

fn normalize_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0.0_f32.to_bits()
    } else {
        value.to_bits()
    }
}

fn format_wire_error(err: &ErrorResponse) -> String {
    match (err.id.as_deref(), err.field.as_deref()) {
        (Some(id), Some(field)) => {
            format!(
                "KataGo returned an error (id={id}, field={field}): {}",
                err.error
            )
        }
        (Some(id), None) => format!("KataGo returned an error (id={id}): {}", err.error),
        (None, Some(field)) => format!("KataGo returned an error (field={field}): {}", err.error),
        (None, None) => format!("KataGo returned an error: {}", err.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use go_core::Rules;

    #[test]
    fn focus_request_uses_higher_priority_and_preserves_sibling_batch_queries() {
        let mut sched = QueryScheduler::new(SchedulerConfig {
            report_during_search_every: Some(0.25),
            debounce_window: DEFAULT_DEBOUNCE_WINDOW,
            cancel_previous_on_analyze: true,
        });
        let t0 = Instant::now();

        let b1 = sent_lines(sched.on_analyze_batch(req(10, 1, 80)));
        assert_eq!(b1.len(), 1);
        assert!(b1[0].contains(r#""id":"1""#));
        assert!(b1[0].contains(r#""priority":-10"#));
        assert!(!b1[0].contains("reportDuringSearchEvery"));

        let b2 = sent_lines(sched.on_analyze_batch(req(20, 1, 80)));
        assert_eq!(b2.len(), 1);
        assert!(b2[0].contains(r#""id":"2""#));
        assert!(b2[0].contains(r#""priority":-10"#));

        // Focusing node 10 cancels only its matching batch query (id=1), keeping sibling id=2 alive.
        let cancel_lines = sent_lines(sched.on_analyze(req(10, 1, 500), t0));
        assert_eq!(cancel_lines.len(), 1);
        assert!(cancel_lines[0].contains(r#""action":"terminate""#));
        assert!(cancel_lines[0].contains(r#""terminateId":"1""#));

        let focus_lines = sent_lines(sched.flush_due(t0 + DEFAULT_DEBOUNCE_WINDOW));
        assert_eq!(focus_lines.len(), 1);
        assert!(focus_lines[0].contains(r#""id":"3""#));
        assert!(focus_lines[0].contains(r#""maxVisits":500"#));
        assert!(focus_lines[0].contains(r#""priority":0"#));
        assert!(focus_lines[0].contains(r#""reportDuringSearchEvery":0.25"#));

        // Switching focus to node 30 cancels focus query id=3 while still preserving batch id=2.
        let switch_lines =
            sent_lines(sched.on_analyze(req(30, 1, 500), t0 + Duration::from_millis(90)));
        assert_eq!(switch_lines.len(), 1);
        assert!(switch_lines[0].contains(r#""terminateId":"3""#));

        let batch_events = emitted_events(sched.on_stdout_line(&analysis_line(2, false, 80)));
        assert!(matches!(
            batch_events.as_slice(),
            [EngineEvent::Update(u)] if u.request_id == RequestId(2) && u.node_id == NodeId(20)
        ));
        assert!(
            sched
                .on_stdout_line(&analysis_line(1, false, 80))
                .is_empty()
        );
    }

    fn default_scheduler() -> QueryScheduler {
        QueryScheduler::new(SchedulerConfig {
            report_during_search_every: None,
            debounce_window: DEFAULT_DEBOUNCE_WINDOW,
            cancel_previous_on_analyze: true,
        })
    }

    fn req(node_id: usize, revision: u64, max_visits: u32) -> AnalyzeRequest {
        AnalyzeRequest {
            node_id: NodeId(node_id),
            node_revision: revision,
            board_x: 19,
            board_y: 19,
            rules: Rules::Chinese,
            komi: 7.5,
            initial_stones: Vec::new(),
            initial_player: None,
            moves: Vec::new(),
            max_visits: Some(max_visits),
            include_ownership: false,
        }
    }

    fn analysis_line(id: u64, during_search: bool, visits: u32) -> String {
        format!(
            r#"{{"id":"{id}","isDuringSearch":{during_search},"turnNumber":0,"rootInfo":{{"currentPlayer":"B","visits":{visits},"winrate":0.55,"scoreLead":0.8}},"moveInfos":[]}}"#
        )
    }

    fn sent_lines(actions: Vec<SchedulerAction>) -> Vec<String> {
        actions
            .into_iter()
            .filter_map(|action| match action {
                SchedulerAction::SendLine(line) => Some(line),
                SchedulerAction::Emit(_) => None,
            })
            .collect()
    }

    fn emitted_events(actions: Vec<SchedulerAction>) -> Vec<EngineEvent> {
        actions
            .into_iter()
            .filter_map(|action| match action {
                SchedulerAction::SendLine(_) => None,
                SchedulerAction::Emit(event) => Some(event),
            })
            .collect()
    }

    #[test]
    fn rapid_flip_debounces_and_dispatches_only_final_node() {
        let mut sched = default_scheduler();
        let t0 = Instant::now();

        assert!(sched.on_analyze(req(1, 1, 101), t0).is_empty());
        assert_eq!(sched.next_deadline(), Some(t0 + Duration::from_millis(80)));

        assert!(
            sched
                .on_analyze(req(2, 1, 102), t0 + Duration::from_millis(30))
                .is_empty()
        );
        assert_eq!(sched.next_deadline(), Some(t0 + Duration::from_millis(110)));

        assert!(
            sched
                .on_analyze(req(3, 1, 103), t0 + Duration::from_millis(60))
                .is_empty()
        );
        assert_eq!(sched.next_deadline(), Some(t0 + Duration::from_millis(140)));

        assert!(sched.flush_due(t0 + Duration::from_millis(139)).is_empty());

        let lines = sent_lines(sched.flush_due(t0 + Duration::from_millis(140)));
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(r#""id":"1""#));
        assert!(lines[0].contains(r#""maxVisits":103"#));
        assert_eq!(sched.next_deadline(), None);
    }

    #[test]
    fn duplicate_pending_request_does_not_reset_debounce_deadline() {
        let mut sched = default_scheduler();
        let t0 = Instant::now();

        let mut first = req(5, 1, 200);
        first.komi = 0.0;
        let mut second = req(5, 1, 200);
        second.komi = -0.0;

        assert!(sched.on_analyze(first, t0).is_empty());
        let expected_deadline = t0 + Duration::from_millis(80);
        assert_eq!(sched.next_deadline(), Some(expected_deadline));

        assert!(
            sched
                .on_analyze(second, t0 + Duration::from_millis(50))
                .is_empty()
        );
        assert_eq!(sched.next_deadline(), Some(expected_deadline));

        let lines = sent_lines(sched.flush_due(expected_deadline));
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(r#""id":"1""#));
    }

    #[test]
    fn duplicate_in_flight_is_skipped_but_param_change_or_completion_dispatches() {
        let mut sched = default_scheduler();
        let t0 = Instant::now();

        sched.on_analyze(req(5, 1, 200), t0);
        assert_eq!(
            sent_lines(sched.flush_due(t0 + Duration::from_millis(80))).len(),
            1
        );

        // Identical in-flight requests are deduplicated.
        assert!(
            sched
                .on_analyze(req(5, 1, 200), t0 + Duration::from_millis(90))
                .is_empty()
        );
        assert_eq!(sched.next_deadline(), None);

        // Increasing max_visits is a new request; preempt the old query and queue this one.
        let cancel_lines =
            sent_lines(sched.on_analyze(req(5, 1, 500), t0 + Duration::from_millis(100)));
        assert_eq!(cancel_lines.len(), 1);
        assert!(cancel_lines[0].contains(r#""action":"terminate""#));
        assert!(cancel_lines[0].contains(r#""terminateId":"1""#));

        let dispatch_lines = sent_lines(sched.flush_due(t0 + Duration::from_millis(180)));
        assert_eq!(dispatch_lines.len(), 1);
        assert!(dispatch_lines[0].contains(r#""id":"2""#));
        assert!(dispatch_lines[0].contains(r#""maxVisits":500"#));

        // Allow the same position to be explicitly requested again after completion.
        let events = emitted_events(sched.on_stdout_line(&analysis_line(2, false, 500)));
        assert_eq!(events.len(), 1);

        sched.on_analyze(req(5, 1, 500), t0 + Duration::from_millis(200));
        let rerun_lines = sent_lines(sched.flush_due(t0 + Duration::from_millis(280)));
        assert_eq!(rerun_lines.len(), 1);
        assert!(rerun_lines[0].contains(r#""id":"3""#));
    }

    #[test]
    fn switching_node_preempts_in_flight_and_drops_stale_updates_and_errors() {
        let mut sched = default_scheduler();
        let t0 = Instant::now();

        sched.on_analyze(req(10, 1, 200), t0);
        assert_eq!(
            sent_lines(sched.flush_due(t0 + Duration::from_millis(80))).len(),
            1
        );

        let lines = sent_lines(sched.on_analyze(req(20, 1, 200), t0 + Duration::from_millis(100)));
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(r#""terminateId":"1""#));

        assert!(sched.on_stdout_line(&analysis_line(1, true, 50)).is_empty());
        assert!(
            sched
                .on_stdout_line(&analysis_line(1, false, 200))
                .is_empty()
        );
        assert!(
            sched
                .on_stdout_line(r#"{"id":"1","error":"terminated"}"#)
                .is_empty()
        );

        // Engine-level errors without an associated ID must still be forwarded to the UI.
        let global_err = emitted_events(sched.on_stdout_line(r#"{"error":"backend hiccup"}"#));
        assert!(matches!(
            global_err.as_slice(),
            [EngineEvent::Error(msg)] if msg.contains("backend hiccup")
        ));

        let dispatched = sent_lines(sched.flush_due(t0 + Duration::from_millis(180)));
        assert_eq!(dispatched.len(), 1);
        assert!(dispatched[0].contains(r#""id":"2""#));

        let events = emitted_events(sched.on_stdout_line(&analysis_line(2, false, 120)));
        assert!(matches!(
            events.as_slice(),
            [EngineEvent::Update(u)] if u.request_id == RequestId(2) && u.node_id == NodeId(20)
        ));
    }

    #[test]
    fn stale_node_revision_is_dropped_for_both_in_flight_and_pending() {
        let mut sched = default_scheduler();
        let t0 = Instant::now();

        // Revision 0 is valid for the root node.
        assert!(sched.on_analyze(req(0, 0, 100), t0).is_empty());
        assert!(sched.next_deadline().is_some());

        sched.on_analyze(req(7, 2, 100), t0 + Duration::from_millis(10));
        assert_eq!(
            sent_lines(sched.flush_due(t0 + Duration::from_millis(90))).len(),
            1
        );

        // Ignore the old revision rev=1 without interrupting rev=2.
        assert!(
            sched
                .on_analyze(req(7, 1, 100), t0 + Duration::from_millis(100))
                .is_empty()
        );
        let events = emitted_events(sched.on_stdout_line(&analysis_line(1, false, 100)));
        assert!(matches!(
            events.as_slice(),
            [EngineEvent::Update(u)] if u.node_id == NodeId(7) && u.node_revision == 2
        ));

        // Ignore rev=2 while rev=3 is pending; replace it if rev=4 arrives.
        sched.on_analyze(req(7, 3, 130), t0 + Duration::from_millis(120));
        assert!(
            sched
                .on_analyze(req(7, 2, 120), t0 + Duration::from_millis(130))
                .is_empty()
        );
        sched.on_analyze(req(7, 4, 140), t0 + Duration::from_millis(140));
        let lines = sent_lines(sched.flush_due(t0 + Duration::from_millis(220)));
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(r#""maxVisits":140"#));
    }

    #[test]
    fn cancel_node_drops_pending_silently_and_terminates_in_flight() {
        let mut sched = default_scheduler();
        let t0 = Instant::now();

        sched.on_analyze(req(8, 1, 100), t0);
        assert!(sched.on_cancel_node(NodeId(8)).is_empty());
        assert_eq!(sched.next_deadline(), None);

        sched.on_analyze(req(9, 1, 100), t0);
        assert_eq!(
            sent_lines(sched.flush_due(t0 + Duration::from_millis(80))).len(),
            1
        );
        let lines = sent_lines(sched.on_cancel_node(NodeId(9)));
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(r#""terminateId":"1""#));
        assert!(
            sched
                .on_stdout_line(&analysis_line(1, false, 100))
                .is_empty()
        );
    }

    #[test]
    fn cancel_all_resets_watermarks_while_still_filtering_old_request_ids() {
        let mut sched = default_scheduler();
        let t0 = Instant::now();

        sched.on_analyze(req(3, 42, 100), t0);
        assert_eq!(
            sent_lines(sched.flush_due(t0 + Duration::from_millis(80))).len(),
            1
        );

        let lines = sent_lines(sched.on_cancel_all());
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(r#""action":"terminate_all""#));

        assert!(
            sched
                .on_stdout_line(&analysis_line(1, false, 100))
                .is_empty()
        );

        // Simulate switching to a new game: allow resubmission when the same NodeId's revision returns to 1.
        sched.on_analyze(req(3, 1, 100), t0 + Duration::from_millis(100));
        let dispatched = sent_lines(sched.flush_due(t0 + Duration::from_millis(180)));
        assert_eq!(dispatched.len(), 1);
        assert!(dispatched[0].contains(r#""id":"2""#));
    }

    #[test]
    fn regressing_streaming_visits_are_dropped_without_blocking_final_update() {
        let mut sched = default_scheduler();
        let t0 = Instant::now();

        sched.on_analyze(req(1, 1, 100), t0);
        sched.flush_due(t0 + Duration::from_millis(80));

        assert_eq!(
            emitted_events(sched.on_stdout_line(&analysis_line(1, true, 100))).len(),
            1
        );
        assert!(sched.on_stdout_line(&analysis_line(1, true, 80)).is_empty());
        assert_eq!(
            emitted_events(sched.on_stdout_line(&analysis_line(1, true, 100))).len(),
            1
        );
        assert_eq!(
            emitted_events(sched.on_stdout_line(&analysis_line(1, false, 100))).len(),
            1
        );
        assert!(
            sched
                .on_stdout_line(&analysis_line(1, false, 200))
                .is_empty()
        );
    }

    #[test]
    fn invalid_request_emits_error_without_preempting_or_raising_watermark() {
        let mut sched = default_scheduler();
        let t0 = Instant::now();

        sched.on_analyze(req(1, 1, 100), t0);
        sched.flush_due(t0 + Duration::from_millis(80));

        let invalid = req(1, 99, 0);
        let actions = sched.on_analyze(invalid, t0 + Duration::from_millis(90));
        assert!(sent_lines(actions.clone()).is_empty());
        assert!(matches!(
            emitted_events(actions).as_slice(),
            [EngineEvent::Error(msg)] if msg.contains("max_visits")
        ));

        let events = emitted_events(sched.on_stdout_line(&analysis_line(1, false, 100)));
        assert!(matches!(
            events.as_slice(),
            [EngineEvent::Update(u)] if u.request_id == RequestId(1) && u.node_revision == 1
        ));
    }

    #[test]
    fn non_preemptive_mode_debounces_per_node_and_keeps_distinct_queries_in_flight() {
        let mut sched = QueryScheduler::new(SchedulerConfig {
            report_during_search_every: None,
            debounce_window: DEFAULT_DEBOUNCE_WINDOW,
            cancel_previous_on_analyze: false,
        });
        let t0 = Instant::now();

        assert!(sched.on_analyze(req(1, 1, 101), t0).is_empty());
        assert!(
            sched
                .on_analyze(req(2, 1, 102), t0 + Duration::from_millis(30))
                .is_empty()
        );
        // Repeated submissions for NodeId(1) must not postpone its 80 ms deadline.
        assert!(
            sched
                .on_analyze(req(1, 1, 101), t0 + Duration::from_millis(35))
                .is_empty()
        );

        let first = sent_lines(sched.flush_due(t0 + Duration::from_millis(80)));
        assert_eq!(first.len(), 1);
        assert!(first[0].contains(r#""id":"1""#));
        assert_eq!(sched.next_deadline(), Some(t0 + Duration::from_millis(110)));

        let second = sent_lines(sched.flush_due(t0 + Duration::from_millis(110)));
        assert_eq!(second.len(), 1);
        assert!(second[0].contains(r#""id":"2""#));

        assert_eq!(
            emitted_events(sched.on_stdout_line(&analysis_line(1, false, 101))).len(),
            1
        );
        assert_eq!(
            emitted_events(sched.on_stdout_line(&analysis_line(2, false, 102))).len(),
            1
        );
    }
}
