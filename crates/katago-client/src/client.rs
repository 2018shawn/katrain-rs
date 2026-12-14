use crate::error::ClientError;
use crate::message::{AnalyzeRequest, EngineCommand, EngineEvent};
use crate::process::{
    KataGoLaunchConfig, KataGoProcess, ProcessController, ProcessParts, write_stdin_line,
};
use crate::scheduler::{DEFAULT_DEBOUNCE_WINDOW, QueryScheduler, SchedulerAction, SchedulerConfig};
use go_core::NodeId;
use std::io;
#[cfg(all(test, unix))]
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::{self, JoinHandle as ThreadJoinHandle};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Default timeout for the startup `query_version` handshake acknowledgment.
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

const READER_CHANNEL_CAPACITY: usize = 128;
const WRITER_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
const READER_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_STDOUT_LINE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_STDERR_LINES: usize = 8;

type NotifyFn = Arc<dyn Fn() + Send + Sync>;

/// `EngineClient` runtime options.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineClientConfig {
    pub launch: KataGoLaunchConfig,
    /// Interval in seconds for streaming intermediate search results; `None` returns only the final result.
    pub report_during_search_every: Option<f64>,
    /// Timeout for the startup `query_version` response; use `None` for long-running tasks such as initial OpenCL tuning.
    pub startup_timeout: Option<Duration>,
    /// Debounce window for consecutive `AnalyzeNode` requests; `Duration::ZERO` dispatches immediately.
    pub debounce_window: Duration,
    /// Whether a new valid `AnalyzeNode` request automatically cancels in-flight queries for other nodes (enabled by default for single-focus review).
    pub cancel_previous_on_analyze: bool,
}

impl EngineClientConfig {
    pub fn new(launch: KataGoLaunchConfig) -> Self {
        Self {
            launch,
            report_during_search_every: None,
            startup_timeout: Some(DEFAULT_STARTUP_TIMEOUT),
            debounce_window: DEFAULT_DEBOUNCE_WINDOW,
            cancel_previous_on_analyze: true,
        }
    }

    pub fn with_report_during_search_every(mut self, seconds: f64) -> Self {
        self.report_during_search_every = Some(seconds);
        self
    }

    pub fn with_startup_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.startup_timeout = timeout;
        self
    }

    pub fn with_debounce_window(mut self, window: Duration) -> Self {
        self.debounce_window = window;
        self
    }

    pub fn with_cancel_previous_on_analyze(mut self, enabled: bool) -> Self {
        self.cancel_previous_on_analyze = enabled;
        self
    }

    /// Validate the child process path and runtime timeout / streaming options.
    pub fn validate(&self) -> Result<(), ClientError> {
        self.launch.validate()?;
        self.validate_runtime_options()
    }

    fn validate_runtime_options(&self) -> Result<(), ClientError> {
        match self.report_during_search_every {
            Some(seconds) if !seconds.is_finite() || seconds <= 0.0 => {
                return Err(ClientError::InvalidLaunchConfig {
                    reason: format!(
                        "report_during_search_every must be a finite floating-point number greater than 0, got {seconds}"
                    ),
                });
            }
            _ => {}
        }
        if self
            .startup_timeout
            .is_some_and(|timeout| timeout.is_zero())
        {
            return Err(ClientError::InvalidLaunchConfig {
                reason: "startup_timeout must be greater than 0 (pass None to disable the timeout)"
                    .to_string(),
            });
        }
        Ok(())
    }

    fn scheduler_config(&self) -> SchedulerConfig {
        SchedulerConfig {
            report_during_search_every: self.report_during_search_every,
            debounce_window: self.debounce_window,
            cancel_previous_on_analyze: self.cancel_previous_on_analyze,
        }
    }
}

/// KataGo async client handle for the UI and synchronous callers.
///
/// Hosts a Tokio runtime on a dedicated OS thread and exposes only non-blocking bidirectional message channels,
/// avoiding blocking I/O on the rendering thread and keeping process pipe handles private.
pub struct EngineClient {
    cmd_tx: Option<UnboundedSender<EngineCommand>>,
    event_rx: Receiver<EngineEvent>,
    thread: Option<ThreadJoinHandle<()>>,
}

impl EngineClient {
    /// Validate the configuration and start a KataGo engine session on a dedicated background thread (without a wake callback).
    pub fn spawn(config: EngineClientConfig) -> Result<Self, ClientError> {
        config.validate()?;
        let launch = config.launch.clone();
        Self::spawn_with_factory(config, None, move || KataGoProcess::spawn(&launch))
    }

    /// Validate the configuration and start a session; call `on_event` each time an [`EngineEvent`] is written successfully
    /// to the event channel (used by `katrain-app` to call `egui::Context::request_repaint`).
    pub fn spawn_with_notifier<F>(
        config: EngineClientConfig,
        on_event: F,
    ) -> Result<Self, ClientError>
    where
        F: Fn() + Send + Sync + 'static,
    {
        config.validate()?;
        let launch = config.launch.clone();
        Self::spawn_with_factory(config, Some(Arc::new(on_event)), move || {
            KataGoProcess::spawn(&launch)
        })
    }

    #[cfg(all(test, unix))]
    fn spawn_command(
        command: tokio::process::Command,
        program_for_error: &Path,
        config: EngineClientConfig,
        notify: Option<NotifyFn>,
    ) -> Result<Self, ClientError> {
        config.validate_runtime_options()?;
        let program = program_for_error.to_path_buf();
        let shutdown_timeout = config.launch.shutdown_timeout;
        Self::spawn_with_factory(config, notify, move || {
            KataGoProcess::spawn_command(command, &program, shutdown_timeout)
        })
    }

    fn spawn_with_factory<F>(
        config: EngineClientConfig,
        notify: Option<NotifyFn>,
        factory: F,
    ) -> Result<Self, ClientError>
    where
        F: FnOnce() -> Result<KataGoProcess, ClientError> + Send + 'static,
    {
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel();
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), ClientError>>(1);
        let emitter = EventEmitter {
            tx: event_tx,
            notify,
        };

        let handle = thread::Builder::new()
            .name("katago-engine".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(source) => {
                        let _ = init_tx.send(Err(ClientError::Io {
                            context: "initialize Tokio async runtime",
                            source,
                        }));
                        return;
                    }
                };

                runtime.block_on(async move {
                    let process = match factory() {
                        Ok(process) => process,
                        Err(err) => {
                            let _ = init_tx.send(Err(err));
                            return;
                        }
                    };
                    if init_tx.send(Ok(())).is_err() {
                        let _ = process.shutdown().await;
                        return;
                    }
                    run_session(process, config, cmd_rx, emitter).await;
                });
            })
            .map_err(|source| ClientError::Io {
                context: "create KataGo background thread",
                source,
            })?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                cmd_tx: Some(cmd_tx),
                event_rx,
                thread: Some(handle),
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err(ClientError::ProcessClosed)
            }
        }
    }

    /// Send an engine control or analysis command without blocking.
    pub fn send(&self, command: EngineCommand) -> Result<(), ClientError> {
        let tx = self.cmd_tx.as_ref().ok_or(ClientError::ProcessClosed)?;
        tx.send(command).map_err(|_| ClientError::ProcessClosed)
    }

    /// Convenience wrapper for submitting a single-node analysis request.
    pub fn analyze_node(&self, request: AnalyzeRequest) -> Result<(), ClientError> {
        self.send(EngineCommand::AnalyzeNode(request))
    }

    /// Submits a background batch analysis request without debounce or global preemption.
    pub fn analyze_batch(&self, request: AnalyzeRequest) -> Result<(), ClientError> {
        self.send(EngineCommand::AnalyzeBatch(request))
    }

    /// Convenience wrapper for cancelling all queued and in-flight queries for a node.
    pub fn cancel_node(&self, node_id: NodeId) -> Result<(), ClientError> {
        self.send(EngineCommand::CancelNode(node_id))
    }

    /// Cancel all queued and in-flight engine queries and reset node revision watermarks (call before switching to a new SGF).
    pub fn cancel_all(&self) -> Result<(), ClientError> {
        self.send(EngineCommand::CancelAll)
    }

    /// Try to receive an engine event without blocking (called each frame by the UI thread).
    pub fn try_recv(&self) -> Result<EngineEvent, TryRecvError> {
        self.event_rx.try_recv()
    }

    /// Wait for the next engine event until a timeout (for integration tests or command-line tools; do not call from a UI frame callback).
    pub fn recv_timeout(&self, timeout: Duration) -> Result<EngineEvent, RecvTimeoutError> {
        self.event_rx.recv_timeout(timeout)
    }

    /// Drain all currently available events from the channel without blocking.
    pub fn drain_events(&self) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.event_rx.try_recv() {
            events.push(event);
        }
        events
    }

    /// Send [`EngineCommand::Shutdown`] and wait for the background thread and KataGo child process to shut down.
    pub fn shutdown(mut self) {
        self.stop_and_join();
    }

    fn stop_and_join(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(EngineCommand::Shutdown);
        }
        let Some(handle) = self.thread.take() else {
            return;
        };
        if handle.thread().id() != thread::current().id() && handle.join().is_err() {
            tracing::error!("KataGo background thread terminated unexpectedly");
        }
    }
}

impl Drop for EngineClient {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

struct EventEmitter {
    tx: Sender<EngineEvent>,
    notify: Option<NotifyFn>,
}

impl EventEmitter {
    fn emit(&self, event: EngineEvent) {
        if self.tx.send(event).is_err() {
            return;
        }
        if let Some(notify) = &self.notify {
            notify();
        }
    }
}

enum ReaderEvent {
    Line(String),
    ProtocolError(String),
    IoError(io::Error),
}

enum StdoutRead {
    Line(String),
    TooLong { limit_bytes: usize },
    InvalidUtf8,
    Eof,
}

fn dispatch_actions(
    actions: Vec<SchedulerAction>,
    writer_tx: &UnboundedSender<String>,
    emitter: &EventEmitter,
) -> bool {
    for action in actions {
        match action {
            SchedulerAction::SendLine(line) => {
                if writer_tx.send(line).is_err() {
                    return false;
                }
            }
            SchedulerAction::Emit(event) => emitter.emit(event),
        }
    }
    true
}

async fn run_session(
    process: KataGoProcess,
    config: EngineClientConfig,
    mut cmd_rx: UnboundedReceiver<EngineCommand>,
    emitter: EventEmitter,
) {
    let ProcessParts {
        stdin,
        stdout,
        controller,
    } = match process.into_parts() {
        Ok(parts) => parts,
        Err(err) => {
            emitter.emit(EngineEvent::Error(err.to_string()));
            emitter.emit(EngineEvent::Exited { code: None });
            return;
        }
    };

    let (writer_tx, writer_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (writer_err_tx, mut writer_err_rx) = oneshot::channel::<ClientError>();
    let writer_handle = tokio::spawn(run_writer(stdin, writer_rx, writer_err_tx));

    let (reader_tx, mut reader_rx) =
        tokio::sync::mpsc::channel::<ReaderEvent>(READER_CHANNEL_CAPACITY);
    let reader_handle = tokio::spawn(run_reader(stdout, reader_tx));

    let mut scheduler = QueryScheduler::new(config.scheduler_config());
    let mut requested_shutdown = false;
    let mut fatal_prefix: Option<String> = None;

    match scheduler.start_handshake() {
        Ok(line) => {
            if writer_tx.send(line).is_err() {
                fatal_prefix = Some(
                    "Failed to send KataGo startup handshake: stdin writer task exited early"
                        .to_string(),
                );
            }
        }
        Err(err) => {
            fatal_prefix = Some(format!(
                "Failed to serialize KataGo startup handshake: {err}"
            ));
        }
    }

    let startup_timeout_enabled = config.startup_timeout.is_some();
    let startup_sleep = tokio::time::sleep(config.startup_timeout.unwrap_or(Duration::ZERO));
    tokio::pin!(startup_sleep);

    let debounce_sleep = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(debounce_sleep);
    let mut armed_deadline: Option<Instant> = None;
    let mut writer_err_active = true;

    if fatal_prefix.is_none() {
        loop {
            let next_deadline = scheduler.next_deadline();
            if next_deadline != armed_deadline {
                if let Some(deadline) = next_deadline {
                    debounce_sleep
                        .as_mut()
                        .reset(tokio::time::Instant::from_std(deadline));
                }
                armed_deadline = next_deadline;
            }

            tokio::select! {
                biased;

                maybe_cmd = cmd_rx.recv() => {
                    let actions = match maybe_cmd {
                        Some(EngineCommand::Shutdown) | None => {
                            requested_shutdown = true;
                            break;
                        }
                        Some(EngineCommand::AnalyzeNode(req)) => {
                            scheduler.on_analyze(req, Instant::now())
                        }
                        Some(EngineCommand::CancelNode(node_id)) => {
                            scheduler.on_cancel_node(node_id)
                        }
                        Some(EngineCommand::CancelAll) => scheduler.on_cancel_all(),
                        Some(EngineCommand::AnalyzeBatch(req)) => scheduler.on_analyze_batch(req),
                    };
                    if !dispatch_actions(actions, &writer_tx, &emitter) {
                        fatal_prefix = Some(
                            "Failed to dispatch command to KataGo write queue: stdin writer task has exited".to_string(),
                        );
                        break;
                    }
                }

                () = &mut debounce_sleep, if armed_deadline.is_some() => {
                    let now = armed_deadline
                        .take()
                        .map_or_else(Instant::now, |due| Instant::now().max(due));
                    let actions = scheduler.flush_due(now);
                    if !dispatch_actions(actions, &writer_tx, &emitter) {
                        fatal_prefix = Some(
                            "Failed to dispatch debounced analysis request to KataGo write queue: stdin writer task has exited"
                                .to_string(),
                        );
                        break;
                    }
                }

                maybe_read = reader_rx.recv() => {
                    match maybe_read {
                        Some(ReaderEvent::Line(line)) => {
                            let actions = scheduler.on_stdout_line(&line);
                            if !dispatch_actions(actions, &writer_tx, &emitter) {
                                fatal_prefix = Some(
                                    "Failed to write to stdin queue while processing KataGo response".to_string(),
                                );
                                break;
                            }
                        }
                        Some(ReaderEvent::ProtocolError(msg)) => {
                            tracing::warn!("{msg}");
                            emitter.emit(EngineEvent::Error(msg));
                        }
                        Some(ReaderEvent::IoError(err)) => {
                            fatal_prefix = Some(format!("Failed to read KataGo stdout: {err}"));
                            break;
                        }
                        None => break,
                    }
                }

                writer_res = &mut writer_err_rx, if writer_err_active => {
                    writer_err_active = false;
                    if let Ok(err) = writer_res {
                        fatal_prefix = Some(err.to_string());
                        break;
                    }
                }

                () = &mut startup_sleep, if startup_timeout_enabled && !scheduler.is_ready() => {
                    let ms = config.startup_timeout.map_or(0, |d| d.as_millis());
                    fatal_prefix = Some(format!("Timed out waiting for KataGo query_version handshake ({ms} ms)"));
                    break;
                }
            }
        }
    }

    drop(reader_rx);
    let (exit_result, recent_stderr) = reap_session(
        writer_tx,
        writer_handle,
        reader_handle,
        controller,
        config.launch.shutdown_timeout,
    )
    .await;
    let suffix = format_stderr_suffix(&recent_stderr);

    match exit_result {
        Ok(code) => {
            if let Some(prefix) = fatal_prefix {
                emitter.emit(EngineEvent::Error(format!("{prefix}{suffix}")));
            } else if !requested_shutdown && !scheduler.is_ready() {
                emitter.emit(EngineEvent::Error(format!(
                    "KataGo exited before completing the startup handshake (exit_code={code:?}){suffix}"
                )));
            } else if !requested_shutdown && code != Some(0) {
                emitter.emit(EngineEvent::Error(format!(
                    "KataGo exited unexpectedly (exit_code={code:?}){suffix}"
                )));
            }
            emitter.emit(EngineEvent::Exited { code });
        }
        Err(err) => {
            let message = match fatal_prefix {
                Some(prefix) => format!("{prefix}; failed to reap process: {err}{suffix}"),
                None => format!("{err}{suffix}"),
            };
            emitter.emit(EngineEvent::Error(message));
            emitter.emit(EngineEvent::Exited { code: None });
        }
    }
}

async fn run_writer(
    mut stdin: ChildStdin,
    mut rx: UnboundedReceiver<String>,
    err_tx: oneshot::Sender<ClientError>,
) {
    while let Some(line) = rx.recv().await {
        if let Err(err) = write_stdin_line(&mut stdin, &line).await {
            let _ = err_tx.send(err);
            return;
        }
    }
}

async fn run_reader(
    mut stdout: BufReader<ChildStdout>,
    tx: tokio::sync::mpsc::Sender<ReaderEvent>,
) {
    let mut buf = Vec::with_capacity(4 * 1024);
    loop {
        let event =
            match read_stdout_line_bounded(&mut stdout, &mut buf, MAX_STDOUT_LINE_BYTES).await {
                Ok(StdoutRead::Line(line)) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    ReaderEvent::Line(line)
                }
                Ok(StdoutRead::TooLong { limit_bytes }) => ReaderEvent::ProtocolError(format!(
                    "KataGo stdout line exceeded the {limit_bytes}-byte limit and was discarded"
                )),
                Ok(StdoutRead::InvalidUtf8) => ReaderEvent::ProtocolError(
                    "KataGo stdout contained invalid UTF-8 bytes; discarded the line".to_string(),
                ),
                Ok(StdoutRead::Eof) => break,
                Err(err) => {
                    let _ = tx.send(ReaderEvent::IoError(err)).await;
                    break;
                }
            };
        if tx.send(event).await.is_err() {
            break;
        }
    }
}

async fn read_stdout_line_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<StdoutRead> {
    buf.clear();
    let mut overflowed = false;

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() && !overflowed {
                return Ok(StdoutRead::Eof);
            }
            break;
        }

        let (consume_len, found_newline) = match available.iter().position(|&b| b == b'\n') {
            Some(idx) => (idx + 1, true),
            None => (available.len(), false),
        };
        let payload = if found_newline {
            &available[..consume_len - 1]
        } else {
            &available[..consume_len]
        };

        if !overflowed {
            if buf.len().saturating_add(payload.len()) > max_bytes {
                overflowed = true;
                buf.clear();
            } else {
                buf.extend_from_slice(payload);
            }
        }

        reader.consume(consume_len);
        if found_newline {
            break;
        }
    }

    if overflowed {
        return Ok(StdoutRead::TooLong {
            limit_bytes: max_bytes,
        });
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }

    match std::str::from_utf8(buf) {
        Ok(text) => Ok(StdoutRead::Line(text.to_owned())),
        Err(_) => Ok(StdoutRead::InvalidUtf8),
    }
}

async fn reap_session(
    writer_tx: UnboundedSender<String>,
    mut writer_handle: JoinHandle<()>,
    mut reader_handle: JoinHandle<()>,
    controller: ProcessController,
    shutdown_timeout: Duration,
) -> (Result<Option<i32>, ClientError>, Vec<String>) {
    drop(writer_tx);
    let writer_budget = shutdown_timeout.min(WRITER_DRAIN_TIMEOUT);
    if tokio::time::timeout(writer_budget, &mut writer_handle)
        .await
        .is_err()
    {
        writer_handle.abort();
        let _ = writer_handle.await;
    }

    let outcome = controller.shutdown().await;

    if tokio::time::timeout(READER_DRAIN_TIMEOUT, &mut reader_handle)
        .await
        .is_err()
    {
        reader_handle.abort();
        let _ = reader_handle.await;
    }

    outcome
}

fn format_stderr_suffix(lines: &[String]) -> String {
    let start = lines.len().saturating_sub(MAX_ERROR_STDERR_LINES);
    let tail = &lines[start..];
    if tail.is_empty() {
        String::new()
    } else {
        format!("; recent stderr:\n{}", tail.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::message::RequestId;
    #[cfg(unix)]
    use go_core::{Color, Move, Point, Rules};
    #[cfg(unix)]
    use std::fs;
    use std::io::Cursor;
    #[cfg(unix)]
    use std::path::PathBuf;
    #[cfg(unix)]
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    #[cfg(unix)]
    use tokio::process::Command;

    #[cfg(unix)]
    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    #[cfg(unix)]
    static LOG_COUNTER: AtomicU64 = AtomicU64::new(0);

    #[cfg(unix)]
    fn temp_log_path(tag: &str) -> PathBuf {
        let seq = LOG_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "katago_client_{tag}_{}_{}.log",
            std::process::id(),
            seq
        ))
    }

    #[cfg(unix)]
    fn sample_request(node_id: NodeId) -> AnalyzeRequest {
        AnalyzeRequest {
            node_id,
            node_revision: 1,
            board_x: 19,
            board_y: 19,
            rules: Rules::Chinese,
            komi: 7.5,
            initial_stones: Vec::new(),
            initial_player: None,
            moves: Vec::new(),
            max_visits: Some(200),
            include_ownership: false,
        }
    }

    #[cfg(unix)]
    fn dummy_config() -> EngineClientConfig {
        EngineClientConfig::new(KataGoLaunchConfig::new(
            "/bin/sh",
            "model.bin.gz",
            "analysis.cfg",
        ))
    }

    #[cfg(unix)]
    fn immediate_concurrent_config() -> EngineClientConfig {
        dummy_config()
            .with_debounce_window(Duration::ZERO)
            .with_cancel_previous_on_analyze(false)
    }

    #[test]
    fn config_validation_rejects_invalid_runtime_options() {
        let base = EngineClientConfig::new(KataGoLaunchConfig::new(
            "/bin/sh",
            "model.bin.gz",
            "analysis.cfg",
        ));
        assert_eq!(base.debounce_window, DEFAULT_DEBOUNCE_WINDOW);
        assert!(base.cancel_previous_on_analyze);
        assert!(base.validate_runtime_options().is_ok());
        assert!(
            base.clone()
                .with_report_during_search_every(0.25)
                .with_startup_timeout(None)
                .with_debounce_window(Duration::ZERO)
                .with_cancel_previous_on_analyze(false)
                .validate_runtime_options()
                .is_ok()
        );

        for bad in [0.0, -0.1, f64::NAN, f64::INFINITY] {
            assert!(matches!(
                base.clone()
                    .with_report_during_search_every(bad)
                    .validate_runtime_options(),
                Err(ClientError::InvalidLaunchConfig { .. })
            ));
        }
        assert!(matches!(
            base.with_startup_timeout(Some(Duration::ZERO))
                .validate_runtime_options(),
            Err(ClientError::InvalidLaunchConfig { .. })
        ));
    }

    #[tokio::test]
    async fn read_stdout_line_bounded_handles_crlf_utf8_and_overflow() {
        let raw = b"ok\n\r\ncrlf\r\nbad\xffline\n123456789\ntail";
        let mut cursor = Cursor::new(raw.as_slice());
        let mut buf = Vec::new();

        assert!(matches!(
            read_stdout_line_bounded(&mut cursor, &mut buf, 8)
                .await
                .unwrap(),
            StdoutRead::Line(ref s) if s == "ok"
        ));
        assert!(matches!(
            read_stdout_line_bounded(&mut cursor, &mut buf, 8)
                .await
                .unwrap(),
            StdoutRead::Line(ref s) if s.is_empty()
        ));
        assert!(matches!(
            read_stdout_line_bounded(&mut cursor, &mut buf, 8)
                .await
                .unwrap(),
            StdoutRead::Line(ref s) if s == "crlf"
        ));
        assert!(matches!(
            read_stdout_line_bounded(&mut cursor, &mut buf, 8)
                .await
                .unwrap(),
            StdoutRead::InvalidUtf8
        ));
        assert!(matches!(
            read_stdout_line_bounded(&mut cursor, &mut buf, 8)
                .await
                .unwrap(),
            StdoutRead::TooLong { limit_bytes: 8 }
        ));
        assert!(matches!(
            read_stdout_line_bounded(&mut cursor, &mut buf, 8)
                .await
                .unwrap(),
            StdoutRead::Line(ref s) if s == "tail"
        ));
        assert!(matches!(
            read_stdout_line_bounded(&mut cursor, &mut buf, 8)
                .await
                .unwrap(),
            StdoutRead::Eof
        ));
    }

    #[cfg(unix)]
    #[test]
    fn handshake_streaming_updates_notifier_and_graceful_shutdown() {
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *query_version*)
      printf '%s\n' '{"id":"ctrl-startup","action":"query_version","version":"1.16.0","git_hash":"abc"}'
      ;;
    *'"id":"1"'*)
      printf '%s\n' '{"id":"1","isDuringSearch":true,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":50,"winrate":0.52,"scoreLead":0.3},"moveInfos":[]}'
      printf '%s\n' '{"id":"1","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":200,"winrate":0.55,"scoreLead":0.8},"moveInfos":[{"move":"Q16","order":0,"visits":200,"winrate":0.55,"scoreLead":0.8,"prior":0.25,"pv":["Q16"]}]}'
      printf '%s\n' '{"id":"1","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":999,"winrate":0.99,"scoreLead":9.9},"moveInfos":[]}'
      ;;
  esac
done
"#;
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);

        let wakeups = Arc::new(AtomicUsize::new(0));
        let wakeups_clone = Arc::clone(&wakeups);
        let notify: NotifyFn = Arc::new(move || {
            wakeups_clone.fetch_add(1, Ordering::SeqCst);
        });

        let cfg = dummy_config().with_report_during_search_every(0.25);
        let client =
            EngineClient::spawn_command(cmd, Path::new("/bin/sh"), cfg, Some(notify)).unwrap();

        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Ready
        );

        client.analyze_node(sample_request(NodeId(7))).unwrap();

        let first = client.recv_timeout(TEST_TIMEOUT).unwrap();
        let EngineEvent::Update(partial) = first else {
            panic!("Expected a streaming intermediate Update, got: {first:?}");
        };
        assert_eq!(partial.request_id, RequestId(1));
        assert_eq!(partial.node_id, NodeId(7));
        assert!(partial.is_during_search);
        assert_eq!(partial.root.current_player, Color::Black);
        assert_eq!(partial.root.visits, 50);

        let second = client.recv_timeout(TEST_TIMEOUT).unwrap();
        let EngineEvent::Update(final_update) = second else {
            panic!("Expected a final Update, got: {second:?}");
        };
        assert!(!final_update.is_during_search);
        assert_eq!(final_update.root.visits, 200);
        assert_eq!(final_update.moves.len(), 1);
        assert_eq!(final_update.moves[0].mv, Move::Play(Point { x: 15, y: 3 }));

        client.send(EngineCommand::Shutdown).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Exited { code: Some(0) }
        );
        assert!(wakeups.load(Ordering::SeqCst) >= 4);
        assert!(client.drain_events().is_empty());
        client.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn rapid_flip_debounces_to_latest_node_only() {
        let log_path = temp_log_path("debounce");
        let script = r#"
log="$1"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$log"
  case "$line" in
    *query_version*)
      printf '%s\n' '{"id":"ctrl-startup","action":"query_version","version":"1.16.0"}'
      ;;
    *'"id":"1"'*)
      printf '%s\n' '{"id":"1","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":103,"winrate":0.54,"scoreLead":0.5},"moveInfos":[]}'
      ;;
  esac
done
"#;
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(script).arg("_").arg(&log_path);

        let cfg = dummy_config().with_debounce_window(Duration::from_millis(120));
        let client = EngineClient::spawn_command(cmd, Path::new("/bin/sh"), cfg, None).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Ready
        );

        for (node_id, visits) in [(1, 101), (2, 102), (3, 103)] {
            let mut req = sample_request(NodeId(node_id));
            req.max_visits = Some(visits);
            client.analyze_node(req).unwrap();
        }

        let event = client.recv_timeout(TEST_TIMEOUT).unwrap();
        assert!(matches!(
            event,
            EngineEvent::Update(u) if u.request_id == RequestId(1) && u.node_id == NodeId(3)
        ));

        client.send(EngineCommand::Shutdown).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Exited { code: Some(0) }
        );
        client.shutdown();

        let recorded = fs::read_to_string(&log_path).unwrap();
        let _ = fs::remove_file(&log_path);
        assert!(!recorded.contains(r#""maxVisits":101"#));
        assert!(!recorded.contains(r#""maxVisits":102"#));
        assert!(recorded.contains(r#""maxVisits":103"#));
    }

    #[cfg(unix)]
    #[test]
    fn switching_node_preempts_in_flight_and_drops_stale_updates() {
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *query_version*)
      printf '%s\n' '{"id":"ctrl-startup","action":"query_version","version":"1.16.0"}'
      ;;
    *'"id":"1"'*)
      printf '%s\n' '{"id":"1","isDuringSearch":true,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":10,"winrate":0.5,"scoreLead":0.0},"moveInfos":[]}'
      ;;
    *'"terminateId":"1"'*)
      printf '%s\n' '{"id":"ctrl-1","action":"terminate","terminateId":"1"}'
      printf '%s\n' '{"id":"1","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":999,"winrate":0.99,"scoreLead":9.9},"moveInfos":[]}'
      printf '%s\n' '{"id":"1","error":"terminated"}'
      ;;
    *'"id":"2"'*)
      printf '%s\n' '{"id":"2","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":50,"winrate":0.46,"scoreLead":-0.6},"moveInfos":[]}'
      ;;
  esac
done
"#;
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);

        let cfg = dummy_config().with_debounce_window(Duration::ZERO);
        let client = EngineClient::spawn_command(cmd, Path::new("/bin/sh"), cfg, None).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Ready
        );

        client.analyze_node(sample_request(NodeId(10))).unwrap();
        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Update(u) if u.request_id == RequestId(1) && u.node_id == NodeId(10)
        ));

        client.analyze_node(sample_request(NodeId(20))).unwrap();
        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Update(u)
                if u.request_id == RequestId(2)
                    && u.node_id == NodeId(20)
                    && u.root.visits == 50
        ));

        client.send(EngineCommand::Shutdown).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Exited { code: Some(0) }
        );
        client.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn duplicate_request_while_in_flight_is_deduplicated() {
        let log_path = temp_log_path("dedup");
        let script = r#"
log="$1"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$log"
  case "$line" in
    *query_version*)
      printf '%s\n' '{"id":"ctrl-startup","action":"query_version","version":"1.16.0"}'
      ;;
    *'"id":"1"'*)
      printf '%s\n' '{"id":"1","isDuringSearch":true,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":10,"winrate":0.5,"scoreLead":0.0},"moveInfos":[]}'
      ;;
    *'"id":"2"'*)
      printf '%s\n' '{"id":"2","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":40,"winrate":0.53,"scoreLead":0.4},"moveInfos":[]}'
      ;;
  esac
done
"#;
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(script).arg("_").arg(&log_path);

        let cfg = dummy_config().with_debounce_window(Duration::ZERO);
        let client = EngineClient::spawn_command(cmd, Path::new("/bin/sh"), cfg, None).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Ready
        );

        client.analyze_node(sample_request(NodeId(5))).unwrap();
        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Update(u) if u.request_id == RequestId(1) && u.node_id == NodeId(5)
        ));

        // Repeatedly submitting an identical request that is still running should be silently ignored.
        client.analyze_node(sample_request(NodeId(5))).unwrap();
        client.analyze_node(sample_request(NodeId(5))).unwrap();

        client.analyze_node(sample_request(NodeId(6))).unwrap();
        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Update(u) if u.request_id == RequestId(2) && u.node_id == NodeId(6)
        ));

        client.send(EngineCommand::Shutdown).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Exited { code: Some(0) }
        );
        client.shutdown();

        let recorded = fs::read_to_string(&log_path).unwrap();
        let _ = fs::remove_file(&log_path);
        let query_count = recorded
            .lines()
            .filter(|line| line.contains(r#""rules""#))
            .count();
        assert_eq!(query_count, 2, "Actual write log:\n{recorded}");
    }

    #[cfg(unix)]
    #[test]
    fn stale_node_revision_is_ignored_until_cancel_all_resets_watermarks() {
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *query_version*)
      printf '%s\n' '{"id":"ctrl-startup","action":"query_version","version":"1.16.0"}'
      ;;
    *'"action":"terminate_all"'*)
      printf '%s\n' '{"id":"ctrl-1","action":"terminate_all"}'
      ;;
    *'"id":"1"'*)
      printf '%s\n' '{"id":"1","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":20,"winrate":0.51,"scoreLead":0.1},"moveInfos":[]}'
      ;;
    *'"id":"2"'*)
      printf '%s\n' '{"id":"2","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":25,"winrate":0.52,"scoreLead":0.2},"moveInfos":[]}'
      ;;
    *'"id":"3"'*)
      printf '%s\n' '{"id":"3","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":30,"winrate":0.53,"scoreLead":0.3},"moveInfos":[]}'
      ;;
  esac
done
"#;
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);

        let cfg = dummy_config().with_debounce_window(Duration::ZERO);
        let client = EngineClient::spawn_command(cmd, Path::new("/bin/sh"), cfg, None).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Ready
        );

        let mut rev5 = sample_request(NodeId(7));
        rev5.node_revision = 5;
        client.analyze_node(rev5).unwrap();
        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Update(u)
                if u.request_id == RequestId(1)
                    && u.node_id == NodeId(7)
                    && u.node_revision == 5
        ));

        let mut stale_rev3 = sample_request(NodeId(7));
        stale_rev3.node_revision = 3;
        client.analyze_node(stale_rev3).unwrap();

        client.analyze_node(sample_request(NodeId(8))).unwrap();
        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Update(u) if u.request_id == RequestId(2) && u.node_id == NodeId(8)
        ));

        client.cancel_all().unwrap();
        client.analyze_node(sample_request(NodeId(7))).unwrap();
        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Update(u)
                if u.request_id == RequestId(3)
                    && u.node_id == NodeId(7)
                    && u.node_revision == 1
        ));

        client.send(EngineCommand::Shutdown).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Exited { code: Some(0) }
        );
        client.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn cancel_node_and_cancel_all_send_terminate_and_drop_late_updates() {
        let log_path = temp_log_path("cancel");

        let script = r#"
log="$1"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$log"
  case "$line" in
    *query_version*)
      printf '%s\n' '{"id":"ctrl-startup","action":"query_version","version":"1.16.0"}'
      ;;
    *'"terminateId":"1"'*)
      printf '%s\n' '{"id":"ctrl-1","action":"terminate","terminateId":"1"}'
      printf '%s\n' '{"id":"1","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":10,"winrate":0.9,"scoreLead":5.0},"moveInfos":[]}'
      ;;
    *'"action":"terminate_all"'*)
      printf '%s\n' '{"id":"ctrl-2","action":"terminate_all"}'
      printf '%s\n' '{"id":"2","turnNumber":0,"noResults":true}'
      ;;
    *'"id":"3"'*)
      printf '%s\n' '{"id":"3","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":30,"winrate":0.48,"scoreLead":-0.4},"moveInfos":[]}'
      ;;
  esac
done
"#;
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(script).arg("_").arg(&log_path);

        let client = EngineClient::spawn_command(
            cmd,
            Path::new("/bin/sh"),
            immediate_concurrent_config(),
            None,
        )
        .unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Ready
        );

        client.analyze_node(sample_request(NodeId(10))).unwrap();
        client.cancel_node(NodeId(10)).unwrap();
        client.analyze_node(sample_request(NodeId(20))).unwrap();
        client.cancel_all().unwrap();
        client.analyze_node(sample_request(NodeId(30))).unwrap();

        let next = client.recv_timeout(TEST_TIMEOUT).unwrap();
        let EngineEvent::Update(update) = next else {
            panic!(
                "Expected the cancelled response to be skipped and an Update for id=3, got: {next:?}"
            );
        };
        assert_eq!(update.request_id, RequestId(3));
        assert_eq!(update.node_id, NodeId(30));

        client.send(EngineCommand::Shutdown).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Exited { code: Some(0) }
        );
        client.shutdown();

        let recorded = fs::read_to_string(&log_path).unwrap();
        let _ = fs::remove_file(&log_path);
        assert!(recorded.contains(r#""action":"terminate""#));
        assert!(recorded.contains(r#""terminateId":"1""#));
        assert!(recorded.contains(r#""action":"terminate_all""#));
    }

    #[cfg(unix)]
    #[test]
    fn recoverable_errors_do_not_terminate_session() {
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *query_version*)
      printf '%s\n' '{"id":"ctrl-startup","action":"query_version","version":"1.16.0"}'
      ;;
    *'"id":"1"'*)
      printf '%s\n' '{not-json'
      printf '%s\n' '{"id":"1","field":"maxVisits","warning":"clamped"}'
      printf '%s\n' '{"id":"1","isDuringSearch":false,"turnNumber":0,"rootInfo":{"currentPlayer":"B","visits":20,"winrate":0.6,"scoreLead":1.2},"moveInfos":[]}'
      ;;
    *'"id":"2"'*)
      printf '%s\n' '{"id":"2","field":"rules","error":"unsupported rules"}'
      ;;
  esac
done
"#;
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);

        let client = EngineClient::spawn_command(
            cmd,
            Path::new("/bin/sh"),
            immediate_concurrent_config(),
            None,
        )
        .unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Ready
        );

        // Local validation failures must not consume a request ID or close the session.
        let mut invalid = sample_request(NodeId(1));
        invalid.max_visits = Some(0);
        client.analyze_node(invalid).unwrap();
        client.analyze_node(sample_request(NodeId(2))).unwrap();
        client.analyze_node(sample_request(NodeId(3))).unwrap();

        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Error(msg) if msg.contains("max_visits")
        ));
        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Error(msg) if msg.contains("Failed to parse KataGo response")
        ));
        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Update(u) if u.request_id == RequestId(1) && u.root.visits == 20
        ));
        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Error(msg)
                if msg.contains("id=2, field=rules") && msg.contains("unsupported rules")
        ));

        client.send(EngineCommand::Shutdown).unwrap();
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Exited { code: Some(0) }
        );
        client.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn premature_exit_before_ready_emits_error_with_stderr_and_exited() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "echo 'fatal: missing weights' >&2; exit 42"]);

        let client =
            EngineClient::spawn_command(cmd, Path::new("/bin/sh"), dummy_config(), None).unwrap();

        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Error(msg) if msg.contains("fatal: missing weights")
        ));
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Exited { code: Some(42) }
        );
        client.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn startup_timeout_kills_stalled_process() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "exec sleep 30"]);

        let launch = KataGoLaunchConfig::new("/bin/sh", "model.bin.gz", "analysis.cfg")
            .with_shutdown_timeout(Duration::from_millis(120));
        let cfg =
            EngineClientConfig::new(launch).with_startup_timeout(Some(Duration::from_millis(120)));

        let started = Instant::now();
        let client = EngineClient::spawn_command(cmd, Path::new("/bin/sh"), cfg, None).unwrap();

        assert!(matches!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Error(msg) if msg.contains("Timed out waiting for KataGo query_version handshake")
        ));
        assert_eq!(
            client.recv_timeout(TEST_TIMEOUT).unwrap(),
            EngineEvent::Exited { code: None }
        );
        assert!(started.elapsed() < Duration::from_secs(3));
        client.shutdown();
    }
}
