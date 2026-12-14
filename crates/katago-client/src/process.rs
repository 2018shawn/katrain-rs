use crate::error::ClientError;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;

/// Default timeout for KataGo to exit after stdin is closed.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum time to wait for the background `stderr` logging task to drain after the child exits.
const STDERR_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// Number of recent `stderr` lines retained in memory for diagnosing startup failures and timeouts.
const DEFAULT_STDERR_RING_CAPACITY: usize = 64;

/// Maximum retained size of a single `stderr` line, preventing unbounded memory use if output has no line breaks.
const MAX_STDERR_LINE_BYTES: usize = 8 * 1024;

/// Crate-internal split pipes used by the asynchronous reader and writer tasks in `client`.
pub(crate) struct ProcessParts {
    pub(crate) stdin: ChildStdin,
    pub(crate) stdout: BufReader<ChildStdout>,
    pub(crate) controller: ProcessController,
}

/// Child-process lifecycle controller decoupled from `stdin` / `stdout` (crate-internal only).
pub(crate) struct ProcessController {
    child: Child,
    stderr_task: Option<JoinHandle<()>>,
    recent_stderr: Arc<StdMutex<VecDeque<String>>>,
    shutdown_timeout: Duration,
}

impl ProcessController {
    /// Wait for the child to exit within the timeout (force-kill and reap it on timeout), then drain `stderr` and return a log snapshot.
    pub(crate) async fn shutdown(mut self) -> (Result<Option<i32>, ClientError>, Vec<String>) {
        let result = wait_or_kill_child(&mut self.child, self.shutdown_timeout).await;
        finish_stderr_task(&mut self.stderr_task).await;
        if let Ok(code) = result {
            tracing::info!(exit_code = ?code, "KataGo process exited");
        }
        let stderr_snapshot = snapshot_stderr(&self.recent_stderr);
        (result, stderr_snapshot)
    }
}

impl Drop for ProcessController {
    fn drop(&mut self) {
        if let Some(handle) = self.stderr_task.take() {
            handle.abort();
        }
        // `kill_on_drop(true)` terminates the child when `self.child` is dropped.
    }
}

/// Minimum arguments required to start a `katago analysis` child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KataGoLaunchConfig {
    pub katago_path: PathBuf,
    pub model_path: PathBuf,
    pub config_path: PathBuf,
    pub extra_args: Vec<String>,
    pub shutdown_timeout: Duration,
}

impl KataGoLaunchConfig {
    pub fn new(
        katago_path: impl Into<PathBuf>,
        model_path: impl Into<PathBuf>,
        config_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            katago_path: katago_path.into(),
            model_path: model_path.into(),
            config_path: config_path.into(),
            extra_args: Vec::new(),
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
        }
    }

    pub fn with_extra_args(mut self, extra_args: Vec<String>) -> Self {
        self.extra_args = extra_args;
        self
    }

    pub fn with_shutdown_timeout(mut self, shutdown_timeout: Duration) -> Self {
        self.shutdown_timeout = shutdown_timeout;
        self
    }

    /// Build the arguments passed to the `katago` executable (preserving non-UTF-8 paths).
    pub fn build_args(&self) -> Vec<OsString> {
        let mut args = Vec::with_capacity(5 + self.extra_args.len());
        args.push(OsString::from("analysis"));
        args.push(OsString::from("-model"));
        args.push(self.model_path.as_os_str().to_os_string());
        args.push(OsString::from("-config"));
        args.push(self.config_path.as_os_str().to_os_string());
        args.extend(self.extra_args.iter().map(OsString::from));
        args
    }

    /// Validate that the launch path is non-empty and valid; `katago_path` may be a bare command name found in `PATH`.
    pub fn validate(&self) -> Result<(), ClientError> {
        validate_executable_path(&self.katago_path)?;
        validate_required_file("model_path", &self.model_path)?;
        validate_required_file("config_path", &self.config_path)?;
        Ok(())
    }
}

/// KataGo Analysis Engine child-process handle, encapsulating private pipes and the async `stderr` consumer task.
pub struct KataGoProcess {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout: Option<BufReader<ChildStdout>>,
    stderr_task: Option<JoinHandle<()>>,
    recent_stderr: Arc<StdMutex<VecDeque<String>>>,
    shutdown_timeout: Duration,
}

impl KataGoProcess {
    /// Validate the configuration and start a `katago analysis` child process.
    /// Must be called from within a running Tokio runtime.
    pub fn spawn(config: &KataGoLaunchConfig) -> Result<Self, ClientError> {
        config.validate()?;

        let mut command = Command::new(&config.katago_path);
        command.args(config.build_args());

        #[cfg(target_os = "linux")]
        configure_appimage_env(&mut command, &config.katago_path);

        tracing::info!(
            program = %config.katago_path.display(),
            model = %config.model_path.display(),
            config = %config.config_path.display(),
            extra_args = ?config.extra_args,
            "Starting KataGo Analysis Engine"
        );

        Self::spawn_command(command, &config.katago_path, config.shutdown_timeout)
    }

    pub(crate) fn spawn_command(
        mut command: Command,
        program_for_error: &Path,
        shutdown_timeout: Duration,
    ) -> Result<Self, ClientError> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command.spawn().map_err(|source| ClientError::SpawnFailed {
            program: program_for_error.to_path_buf(),
            source,
        })?;

        let stdin = child
            .stdin
            .take()
            .ok_or(ClientError::MissingPipe { stream: "stdin" })?;
        let stdout = child
            .stdout
            .take()
            .ok_or(ClientError::MissingPipe { stream: "stdout" })?;
        let stderr = child
            .stderr
            .take()
            .ok_or(ClientError::MissingPipe { stream: "stderr" })?;

        let recent_stderr = Arc::new(StdMutex::new(VecDeque::with_capacity(
            DEFAULT_STDERR_RING_CAPACITY,
        )));
        let stderr_ring = Arc::clone(&recent_stderr);
        let stderr_task = tokio::spawn(async move {
            drain_stderr(stderr, stderr_ring).await;
        });

        Ok(Self {
            child: Some(child),
            stdin: Some(stdin),
            stdout: Some(BufReader::new(stdout)),
            stderr_task: Some(stderr_task),
            recent_stderr,
            shutdown_timeout,
        })
    }

    pub(crate) fn into_parts(mut self) -> Result<ProcessParts, ClientError> {
        let child = self.child.take().ok_or(ClientError::ProcessClosed)?;
        let stdin = self.stdin.take().ok_or(ClientError::ProcessClosed)?;
        let stdout = self.stdout.take().ok_or(ClientError::ProcessClosed)?;
        let stderr_task = self.stderr_task.take();
        let recent_stderr = Arc::clone(&self.recent_stderr);
        let shutdown_timeout = self.shutdown_timeout;

        Ok(ProcessParts {
            stdin,
            stdout,
            controller: ProcessController {
                child,
                stderr_task,
                recent_stderr,
                shutdown_timeout,
            },
        })
    }

    /// Return the OS PID of the current child process, or `None` if it has been reaped.
    pub fn id(&self) -> Option<u32> {
        self.child.as_ref().and_then(Child::id)
    }

    /// Poll whether the child process has exited without blocking.
    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ClientError> {
        let child = self.child.as_mut().ok_or(ClientError::ProcessClosed)?;
        child.try_wait().map_err(|source| ClientError::Io {
            context: "query KataGo process exit status",
            source,
        })
    }

    /// Return a snapshot of recent cached `stderr` logs (up to 64 lines).
    pub fn recent_stderr(&self) -> Vec<String> {
        snapshot_stderr(&self.recent_stderr)
    }

    /// Send a single-line JSON-lines payload to KataGo `stdin` and flush immediately.
    pub async fn write_line(&mut self, line: &str) -> Result<(), ClientError> {
        let stdin = self.stdin.as_mut().ok_or(ClientError::ProcessClosed)?;
        write_stdin_line(stdin, line).await
    }

    /// Read one line from KataGo `stdout` (removing trailing `\r\n` or `\n`); `Ok(None)` indicates EOF.
    pub async fn read_stdout_line(&mut self) -> Result<Option<String>, ClientError> {
        let stdout = self.stdout.as_mut().ok_or(ClientError::ProcessClosed)?;
        let mut line = String::new();
        let bytes = stdout
            .read_line(&mut line)
            .await
            .map_err(|source| ClientError::Io {
                context: "read a line from KataGo stdout",
                source,
            })?;
        if bytes == 0 {
            return Ok(None);
        }
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        Ok(Some(line))
    }

    /// Close `stdin` to request a graceful exit; force-terminate on timeout and wait for the process to be reaped.
    pub async fn shutdown(mut self) -> Result<Option<i32>, ClientError> {
        drop(self.stdin.take());
        let mut child = self.child.take().ok_or(ClientError::ProcessClosed)?;
        let code = wait_or_kill_child(&mut child, self.shutdown_timeout).await?;
        finish_stderr_task(&mut self.stderr_task).await;
        tracing::info!(exit_code = ?code, "KataGo process exited");
        Ok(code)
    }
}

impl Drop for KataGoProcess {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if let Some(handle) = self.stderr_task.take() {
            handle.abort();
        }
        // `kill_on_drop(true)` terminates the child when `self.child` is dropped.
    }
}

pub(crate) async fn write_stdin_line(
    stdin: &mut ChildStdin,
    line: &str,
) -> Result<(), ClientError> {
    if line.contains('\n') || line.contains('\r') {
        return Err(ClientError::InvalidRequest {
            reason: "JSON-lines request must not contain line breaks".to_string(),
        });
    }
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|source| ClientError::Io {
            context: "write payload to KataGo stdin",
            source,
        })?;
    stdin
        .write_all(b"\n")
        .await
        .map_err(|source| ClientError::Io {
            context: "write newline to KataGo stdin",
            source,
        })?;
    stdin.flush().await.map_err(|source| ClientError::Io {
        context: "flush KataGo stdin buffer",
        source,
    })
}

async fn wait_or_kill_child(
    child: &mut Child,
    shutdown_timeout: Duration,
) -> Result<Option<i32>, ClientError> {
    let status = match tokio::time::timeout(shutdown_timeout, child.wait()).await {
        Ok(result) => result.map_err(|source| ClientError::Io {
            context: "wait for KataGo process to exit",
            source,
        })?,
        Err(_) => {
            tracing::warn!(
                timeout_ms = %shutdown_timeout.as_millis(),
                "KataGo did not exit after EOF within the timeout; forcing termination"
            );
            child.kill().await.map_err(|source| ClientError::Io {
                context: "force-terminate KataGo process",
                source,
            })?;
            child.wait().await.map_err(|source| ClientError::Io {
                context: "reap terminated KataGo process",
                source,
            })?
        }
    };
    Ok(status.code())
}

async fn finish_stderr_task(stderr_task: &mut Option<JoinHandle<()>>) {
    let Some(mut handle) = stderr_task.take() else {
        return;
    };
    if tokio::time::timeout(STDERR_DRAIN_TIMEOUT, &mut handle)
        .await
        .is_err()
    {
        handle.abort();
        let _ = handle.await;
    }
}

fn snapshot_stderr(ring: &StdMutex<VecDeque<String>>) -> Vec<String> {
    let guard = ring.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.iter().cloned().collect()
}

fn validate_executable_path(path: &Path) -> Result<(), ClientError> {
    if path.as_os_str().is_empty() {
        return Err(ClientError::InvalidLaunchConfig {
            reason: "katago_path must not be empty".to_string(),
        });
    }
    let mut components = path.components();
    let is_bare_name =
        matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none();
    if !is_bare_name && !path.is_file() {
        return Err(ClientError::InvalidLaunchConfig {
            reason: format!(
                "katago_path does not exist or is not a file: {}",
                path.display()
            ),
        });
    }
    Ok(())
}

fn validate_required_file(field: &str, path: &Path) -> Result<(), ClientError> {
    if path.as_os_str().is_empty() {
        return Err(ClientError::InvalidLaunchConfig {
            reason: format!("{field} must not be empty"),
        });
    }
    if !path.is_file() {
        return Err(ClientError::InvalidLaunchConfig {
            reason: format!(
                "{field} does not exist or is not a file: {}",
                path.display()
            ),
        });
    }
    Ok(())
}

async fn drain_stderr(stderr: ChildStderr, ring: Arc<StdMutex<VecDeque<String>>>) {
    let mut reader = BufReader::new(stderr);
    let mut buf = Vec::with_capacity(256);

    loop {
        match read_line_lossy(&mut reader, &mut buf, MAX_STDERR_LINE_BYTES).await {
            Ok(Some(line)) => {
                log_stderr_line(&line);
                push_stderr_line(&ring, line);
            }
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(target: "katago_client::stderr", "Failed to read KataGo stderr: {err}");
                break;
            }
        }
    }
}

async fn read_line_lossy<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<Option<String>> {
    buf.clear();
    let mut truncated = false;

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() && !truncated {
                return Ok(None);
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

        let remaining = max_bytes.saturating_sub(buf.len());
        if remaining > 0 {
            let take = payload.len().min(remaining);
            buf.extend_from_slice(&payload[..take]);
        }
        if payload.len() > remaining {
            truncated = true;
        }

        reader.consume(consume_len);
        if found_newline {
            break;
        }
    }

    if buf.last() == Some(&b'\r') && !truncated {
        buf.pop();
    }

    let mut line = String::from_utf8_lossy(buf).into_owned();
    if truncated {
        line.push_str(" ...[truncated]");
    }
    Ok(Some(line))
}

fn push_stderr_line(ring: &StdMutex<VecDeque<String>>, line: String) {
    let mut guard = ring.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.len() >= DEFAULT_STDERR_RING_CAPACITY {
        guard.pop_front();
    }
    guard.push_back(line);
}

fn log_stderr_line(line: &str) {
    if line.contains("Uncaught exception")
        || line.contains("FATAL")
        || line.contains("ERROR")
        || line.contains("Error:")
        || line.contains("Failed to")
    {
        tracing::error!(target: "katago_client::stderr", "{line}");
    } else if line.contains("WARNING") || line.contains("Warning:") {
        tracing::warn!(target: "katago_client::stderr", "{line}");
    } else {
        tracing::info!(target: "katago_client::stderr", "{line}");
    }
}

#[cfg(target_os = "linux")]
const APPIMAGE_EXTRACT_AND_RUN_ENV: &str = "APPIMAGE_EXTRACT_AND_RUN";

#[cfg(target_os = "linux")]
fn configure_appimage_env(command: &mut Command, program: &Path) {
    if std::env::var_os(APPIMAGE_EXTRACT_AND_RUN_ENV).is_some() {
        return;
    }
    if !process_has_no_new_privs() || !is_appimage_executable(program) {
        return;
    }
    tracing::info!(
        program = %program.display(),
        "Detected NoNewPrivs=1 with an AppImage binary; setting APPIMAGE_EXTRACT_AND_RUN=1 for child process"
    );
    command.env(APPIMAGE_EXTRACT_AND_RUN_ENV, "1");
}

#[cfg(target_os = "linux")]
fn process_has_no_new_privs() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .map(|status| status_has_no_new_privs(&status))
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn status_has_no_new_privs(status: &str) -> bool {
    status.lines().any(|line| {
        line.strip_prefix("NoNewPrivs:")
            .is_some_and(|value| value.trim() == "1")
    })
}

#[cfg(target_os = "linux")]
fn is_appimage_executable(program: &Path) -> bool {
    let resolved = resolve_executable_path(program);
    let target = resolved.as_deref().unwrap_or(program);
    has_appimage_magic_file(target) || has_appimage_extension(target)
}

#[cfg(target_os = "linux")]
fn resolve_executable_path(program: &Path) -> Option<PathBuf> {
    let mut components = program.components();
    let is_bare_name =
        matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none();
    if !is_bare_name {
        return Some(program.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

#[cfg(target_os = "linux")]
fn has_appimage_magic_file(path: &Path) -> bool {
    use std::io::Read;

    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0_u8; 11];
    file.read_exact(&mut header).is_ok() && has_appimage_magic(&header)
}

#[cfg(target_os = "linux")]
fn has_appimage_magic(header: &[u8]) -> bool {
    header.len() >= 11
        && header.starts_with(b"\x7fELF")
        && matches!(&header[8..11], b"AI\x01" | b"AI\x02")
}

#[cfg(target_os = "linux")]
fn has_appimage_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("appimage"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};
    #[cfg(unix)]
    use std::time::Instant;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "katago_client_test_{}_{}_{}",
            std::process::id(),
            seq,
            name
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn build_args_puts_analysis_model_config_and_extra_args_in_order() {
        let cfg = KataGoLaunchConfig::new("/bin/katago", "/m/kata.bin.gz", "/c/analysis.cfg")
            .with_extra_args(vec![
                "-override-config".to_string(),
                "numAnalysisThreads=2".to_string(),
            ]);
        let args: Vec<String> = cfg
            .build_args()
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "analysis",
                "-model",
                "/m/kata.bin.gz",
                "-config",
                "/c/analysis.cfg",
                "-override-config",
                "numAnalysisThreads=2",
            ]
        );
    }

    #[test]
    fn validate_checks_empty_missing_and_bare_executable_paths() {
        let dir = temp_dir("validate");
        let bin = dir.join("katago");
        let model = dir.join("model.bin.gz");
        let config = dir.join("analysis.cfg");
        fs::write(&bin, b"").unwrap();
        fs::write(&model, b"").unwrap();
        fs::write(&config, b"").unwrap();

        assert!(matches!(
            KataGoLaunchConfig::new("", &model, &config).validate(),
            Err(ClientError::InvalidLaunchConfig { .. })
        ));
        assert!(matches!(
            KataGoLaunchConfig::new(dir.join("missing"), &model, &config).validate(),
            Err(ClientError::InvalidLaunchConfig { .. })
        ));
        assert!(matches!(
            KataGoLaunchConfig::new(&bin, dir.join("missing.bin.gz"), &config).validate(),
            Err(ClientError::InvalidLaunchConfig { .. })
        ));
        assert!(matches!(
            KataGoLaunchConfig::new(&bin, &model, dir.join("missing.cfg")).validate(),
            Err(ClientError::InvalidLaunchConfig { .. })
        ));
        assert!(
            KataGoLaunchConfig::new("katago", &model, &config)
                .validate()
                .is_ok()
        );
        assert!(
            KataGoLaunchConfig::new(&bin, &model, &config)
                .validate()
                .is_ok()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn read_line_lossy_handles_crlf_non_utf8_and_truncation() {
        let raw = b"alpha\n\nbeta\r\nbad \xff byte\n0123456789abcdef\ntail";
        let mut cursor = Cursor::new(raw.as_slice());
        let mut buf = Vec::new();
        let mut lines = Vec::new();

        while let Some(line) = read_line_lossy(&mut cursor, &mut buf, 12).await.unwrap() {
            lines.push(line);
        }

        assert_eq!(
            lines,
            vec![
                "alpha",
                "",
                "beta",
                "bad \u{FFFD} byte",
                "0123456789ab ...[truncated]",
                "tail",
            ]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawn_forwards_stderr_echoes_stdout_and_shuts_down_on_eof() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "echo 'info boot' >&2; printf 'bad \\377 line\\n' >&2; while IFS= read -r line; do printf '%s\\n' \"$line\"; done",
        ]);
        let mut proc =
            KataGoProcess::spawn_command(cmd, Path::new("/bin/sh"), DEFAULT_SHUTDOWN_TIMEOUT)
                .unwrap();
        let stderr_ring = Arc::clone(&proc.recent_stderr);

        assert!(matches!(
            proc.write_line("line1\nline2").await,
            Err(ClientError::InvalidRequest { .. })
        ));

        proc.write_line(r#"{"id":"1","action":"query_version"}"#)
            .await
            .unwrap();
        let echoed = proc.read_stdout_line().await.unwrap();
        assert_eq!(
            echoed.as_deref(),
            Some(r#"{"id":"1","action":"query_version"}"#)
        );

        let code = proc.shutdown().await.unwrap();
        assert_eq!(code, Some(0));

        let captured: Vec<String> = stderr_ring.lock().unwrap().iter().cloned().collect();
        assert_eq!(captured, vec!["info boot", "bad \u{FFFD} line"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_kills_unresponsive_child_after_timeout() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "exec sleep 30"]);
        let timeout = Duration::from_millis(120);
        let proc = KataGoProcess::spawn_command(cmd, Path::new("/bin/sh"), timeout).unwrap();

        let started = Instant::now();
        let code = proc.shutdown().await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(code, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn heavy_stderr_output_does_not_deadlock_child() {
        let script = "i=0; pad=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef; while [ \"$i\" -lt 1500 ]; do echo \"$pad $pad $i\" >&2; i=$((i + 1)); done; echo done";
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);
        let mut proc =
            KataGoProcess::spawn_command(cmd, Path::new("/bin/sh"), DEFAULT_SHUTDOWN_TIMEOUT)
                .unwrap();
        let stderr_ring = Arc::clone(&proc.recent_stderr);

        let line = tokio::time::timeout(Duration::from_secs(10), proc.read_stdout_line())
            .await
            .expect("Timed out reading stdout; the stderr pipe may be blocked")
            .unwrap();
        assert_eq!(line.as_deref(), Some("done"));
        assert_eq!(proc.shutdown().await.unwrap(), Some(0));

        let guard = stderr_ring.lock().unwrap();
        assert_eq!(guard.len(), DEFAULT_STDERR_RING_CAPACITY);
        assert!(guard.back().is_some_and(|last| last.ends_with("1499")));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn drop_kills_running_child() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "echo ready; exec sleep 30"]);
        let mut proc =
            KataGoProcess::spawn_command(cmd, Path::new("/bin/sh"), DEFAULT_SHUTDOWN_TIMEOUT)
                .unwrap();
        let pid = proc.id().unwrap();
        assert_eq!(
            proc.read_stdout_line().await.unwrap().as_deref(),
            Some("ready")
        );
        assert!(proc.try_wait().unwrap().is_none());

        drop(proc);

        let stat_path = format!("/proc/{pid}/stat");
        let exited = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match fs::read_to_string(&stat_path) {
                    Err(err) if err.kind() == io::ErrorKind::NotFound => return true,
                    Ok(stat) => {
                        let dead = stat
                            .rsplit_once(')')
                            .map(|(_, rest)| rest.trim_start())
                            .is_some_and(|rest| {
                                rest.starts_with('Z')
                                    || rest.starts_with('X')
                                    || rest.starts_with('x')
                            });
                        if dead {
                            return true;
                        }
                    }
                    Err(_) => {}
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or(false);

        assert!(exited, "Child process {pid} is still running after drop");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn parses_no_new_privs_from_proc_status() {
        assert!(status_has_no_new_privs("Name:\tkatrain\nNoNewPrivs:\t1\n"));
        assert!(status_has_no_new_privs("NoNewPrivs:     1"));
        assert!(!status_has_no_new_privs("NoNewPrivs:\t0\n"));
        assert!(!status_has_no_new_privs("Name:\tkatrain\n"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn detects_appimage_by_magic_or_extension() {
        let dir = temp_dir("appimage_detect");

        let renamed_type1 = dir.join("katago_v1");
        fs::write(&renamed_type1, b"\x7fELF\x02\x01\x01\x00AI\x01rest").unwrap();
        assert!(is_appimage_executable(&renamed_type1));

        let renamed_type2 = dir.join("katago_v2");
        fs::write(&renamed_type2, b"\x7fELF\x02\x01\x01\x00AI\x02rest").unwrap();
        assert!(is_appimage_executable(&renamed_type2));

        let by_ext = dir.join("KataGo.AppImage");
        fs::write(&by_ext, b"stub").unwrap();
        assert!(is_appimage_executable(&by_ext));

        let plain_elf = dir.join("katago");
        fs::write(&plain_elf, b"\x7fELF\x02\x01\x01\x00\x00\x00\x00rest").unwrap();
        assert!(!is_appimage_executable(&plain_elf));

        let tiny = dir.join("tiny");
        fs::write(&tiny, b"\x7fELF").unwrap();
        assert!(!is_appimage_executable(&tiny));

        let _ = fs::remove_dir_all(&dir);
    }
}
