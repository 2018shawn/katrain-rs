use tracing_subscriber::EnvFilter;

const DEFAULT_LOG_FILTER: &str = "katrain_app=info,katago_client=info,go_core=info,warn";

/// 初始化全局 `tracing` 日志输出。
/// 优先读取 `RUST_LOG`；未设置或表达式非法时回退到默认级别，抑制第三方 GUI 库的冗余日志。
pub fn init_logging() {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_FILTER));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_target(true)
        .with_thread_names(true)
        .try_init();
}
