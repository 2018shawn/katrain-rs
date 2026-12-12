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

/// 关闭 `stdin` 后等待 KataGo 自行退出的默认超时时间。
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// 子进程退出后等待后台 `stderr` 日志任务排空的上限时间。
const STDERR_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// 内存中保留的最近 `stderr` 行数，用于启动失败或超时排查。
const DEFAULT_STDERR_RING_CAPACITY: usize = 64;

/// 单行 `stderr` 截断阈值，防止异常无换行输出耗尽内存。
const MAX_STDERR_LINE_BYTES: usize = 8 * 1024;

/// 供 `client` 异步读写双任务使用的 crate 内部管道拆分结果。
pub(crate) struct ProcessParts {
    pub(crate) stdin: ChildStdin,
    pub(crate) stdout: BufReader<ChildStdout>,
    pub(crate) controller: ProcessController,
}

/// 与 `stdin` / `stdout` 解耦后的子进程生命周期控制器（仅 crate 内部可见）。
pub(crate) struct ProcessController {
    child: Child,
    stderr_task: Option<JoinHandle<()>>,
    recent_stderr: Arc<StdMutex<VecDeque<String>>>,
    shutdown_timeout: Duration,
}

impl ProcessController {
    /// 等待子进程在超时窗口内退出（超时后强杀并回收），随后排空 `stderr` 并返回日志快照。
    pub(crate) async fn shutdown(mut self) -> (Result<Option<i32>, ClientError>, Vec<String>) {
        let result = wait_or_kill_child(&mut self.child, self.shutdown_timeout).await;
        finish_stderr_task(&mut self.stderr_task).await;
        if let Ok(code) = result {
            tracing::info!(exit_code = ?code, "KataGo 进程已退出");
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
        // `kill_on_drop(true)` 会在 `self.child` 释放时触发子进程终止信号。
    }
}

/// 启动 `katago analysis` 子进程所需的最小参数集合。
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

    /// 构造透传给 `katago` 可执行文件的参数列表（保留非 UTF-8 路径）。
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

    /// 校验启动路径非空且有效；允许 `katago_path` 为位于 `PATH` 中的裸命令名。
    pub fn validate(&self) -> Result<(), ClientError> {
        validate_executable_path(&self.katago_path)?;
        validate_required_file("model_path", &self.model_path)?;
        validate_required_file("config_path", &self.config_path)?;
        Ok(())
    }
}

/// KataGo Analysis Engine 子进程句柄，封装私有管道与 `stderr` 异步消费任务。
pub struct KataGoProcess {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout: Option<BufReader<ChildStdout>>,
    stderr_task: Option<JoinHandle<()>>,
    recent_stderr: Arc<StdMutex<VecDeque<String>>>,
    shutdown_timeout: Duration,
}

impl KataGoProcess {
    /// 校验配置并启动 `katago analysis` 子进程。
    /// 必须在存活的 Tokio 运行时上下文内调用。
    pub fn spawn(config: &KataGoLaunchConfig) -> Result<Self, ClientError> {
        config.validate()?;

        let mut command = Command::new(&config.katago_path);
        command.args(config.build_args());

        tracing::info!(
            program = %config.katago_path.display(),
            model = %config.model_path.display(),
            config = %config.config_path.display(),
            extra_args = ?config.extra_args,
            "正在启动 KataGo Analysis Engine"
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

    /// 返回当前存活子进程的 OS PID；若已被回收则返回 `None`。
    pub fn id(&self) -> Option<u32> {
        self.child.as_ref().and_then(Child::id)
    }

    /// 非阻塞轮询子进程是否已退出。
    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ClientError> {
        let child = self.child.as_mut().ok_or(ClientError::ProcessClosed)?;
        child.try_wait().map_err(|source| ClientError::Io {
            context: "查询 KataGo 进程退出状态",
            source,
        })
    }

    /// 返回近期缓存的 `stderr` 日志快照（最多 64 行）。
    pub fn recent_stderr(&self) -> Vec<String> {
        snapshot_stderr(&self.recent_stderr)
    }

    /// 向 KataGo `stdin` 发送单行 JSON-lines 负载并立即刷新。
    pub async fn write_line(&mut self, line: &str) -> Result<(), ClientError> {
        let stdin = self.stdin.as_mut().ok_or(ClientError::ProcessClosed)?;
        write_stdin_line(stdin, line).await
    }

    /// 从 KataGo `stdout` 读取一行（去除末尾 `\r\n` 或 `\n`）；返回 `Ok(None)` 表示已到 EOF。
    pub async fn read_stdout_line(&mut self) -> Result<Option<String>, ClientError> {
        let stdout = self.stdout.as_mut().ok_or(ClientError::ProcessClosed)?;
        let mut line = String::new();
        let bytes = stdout
            .read_line(&mut line)
            .await
            .map_err(|source| ClientError::Io {
                context: "读取 KataGo stdout 行",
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

    /// 先关闭 `stdin` 请求优雅退出；超时后强制终止并等待状态回收。
    pub async fn shutdown(mut self) -> Result<Option<i32>, ClientError> {
        drop(self.stdin.take());
        let mut child = self.child.take().ok_or(ClientError::ProcessClosed)?;
        let code = wait_or_kill_child(&mut child, self.shutdown_timeout).await?;
        finish_stderr_task(&mut self.stderr_task).await;
        tracing::info!(exit_code = ?code, "KataGo 进程已退出");
        Ok(code)
    }
}

impl Drop for KataGoProcess {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if let Some(handle) = self.stderr_task.take() {
            handle.abort();
        }
        // `kill_on_drop(true)` 会在 `self.child` 释放时触发子进程终止信号。
    }
}

pub(crate) async fn write_stdin_line(
    stdin: &mut ChildStdin,
    line: &str,
) -> Result<(), ClientError> {
    if line.contains('\n') || line.contains('\r') {
        return Err(ClientError::InvalidRequest {
            reason: "JSON-lines 请求内容不能包含换行符".to_string(),
        });
    }
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|source| ClientError::Io {
            context: "写入 KataGo stdin 载荷",
            source,
        })?;
    stdin
        .write_all(b"\n")
        .await
        .map_err(|source| ClientError::Io {
            context: "写入 KataGo stdin 换行符",
            source,
        })?;
    stdin.flush().await.map_err(|source| ClientError::Io {
        context: "刷新 KataGo stdin 缓冲",
        source,
    })
}

async fn wait_or_kill_child(
    child: &mut Child,
    shutdown_timeout: Duration,
) -> Result<Option<i32>, ClientError> {
    let status = match tokio::time::timeout(shutdown_timeout, child.wait()).await {
        Ok(result) => result.map_err(|source| ClientError::Io {
            context: "等待 KataGo 进程退出",
            source,
        })?,
        Err(_) => {
            tracing::warn!(
                timeout_ms = %shutdown_timeout.as_millis(),
                "KataGo 未在超时时间内响应 EOF，执行强制终止"
            );
            child.kill().await.map_err(|source| ClientError::Io {
                context: "强制终止 KataGo 进程",
                source,
            })?;
            child.wait().await.map_err(|source| ClientError::Io {
                context: "回收已终止的 KataGo 进程状态",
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
            reason: "katago_path 不能为空".to_string(),
        });
    }
    let mut components = path.components();
    let is_bare_name =
        matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none();
    if !is_bare_name && !path.is_file() {
        return Err(ClientError::InvalidLaunchConfig {
            reason: format!("katago_path 不存在或不是文件：{}", path.display()),
        });
    }
    Ok(())
}

fn validate_required_file(field: &str, path: &Path) -> Result<(), ClientError> {
    if path.as_os_str().is_empty() {
        return Err(ClientError::InvalidLaunchConfig {
            reason: format!("{field} 不能为空"),
        });
    }
    if !path.is_file() {
        return Err(ClientError::InvalidLaunchConfig {
            reason: format!("{field} 不存在或不是文件：{}", path.display()),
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
                tracing::warn!(target: "katago_client::stderr", "读取 KataGo stderr 失败：{err}");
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
            .expect("读取 stdout 超时，疑似 stderr 管道阻塞")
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

        assert!(exited, "drop 后子进程 {pid} 仍在运行");
    }
}
