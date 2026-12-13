use tracing_subscriber::EnvFilter;

const DEFAULT_LOG_FILTER: &str = "katrain_app=info,katago_client=info,go_core=info,warn";

/// Initialize global `tracing` logging.
/// Prefer `RUST_LOG`; use the default filter if it is unset or invalid, suppressing verbose logs from third-party GUI libraries.
pub fn init_logging() {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_FILTER));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_target(true)
        .with_thread_names(true)
        .try_init();
}
