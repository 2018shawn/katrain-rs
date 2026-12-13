use katago_client::{KataGoLaunchConfig, KataGoProcess, parse_response_line};
use std::path::PathBuf;
use std::time::Duration;

/// Smoke test that connects to a local KataGo Analysis Engine.
///
/// Required environment variables:
/// - `KATAGO_BIN`: path to the katago executable (or a command name in PATH)
/// - `KATAGO_MODEL`: path to the neural network weights (for example, `.bin.gz`)
/// - `KATAGO_CONFIG`: path to the `analysis.cfg` file
///
/// Run with:
/// ```bash
/// KATAGO_BIN=/path/to/katago \
/// KATAGO_MODEL=/path/to/model.bin.gz \
/// KATAGO_CONFIG=/path/to/analysis.cfg \
/// cargo test -p katago-client --test process_smoke -- --ignored --nocapture
/// ```
#[tokio::test]
#[ignore = "Requires a local KataGo binary, model weights, and analysis.cfg"]
async fn katago_starts_answers_query_version_and_exits_cleanly() {
    let bin = std::env::var_os("KATAGO_BIN").expect("Set the KATAGO_BIN environment variable");
    let model =
        std::env::var_os("KATAGO_MODEL").expect("Set the KATAGO_MODEL environment variable");
    let config =
        std::env::var_os("KATAGO_CONFIG").expect("Set the KATAGO_CONFIG environment variable");

    let launch = KataGoLaunchConfig::new(
        PathBuf::from(bin),
        PathBuf::from(model),
        PathBuf::from(config),
    );
    let mut proc = KataGoProcess::spawn(&launch).expect("Failed to start KataGo");

    let query = r#"{"id":"startup-check","action":"query_version"}"#;
    proc.write_line(query)
        .await
        .expect("Failed to write query_version");

    let response_line = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match proc.read_stdout_line().await {
                Ok(Some(line)) if line.trim().is_empty() => continue,
                Ok(Some(line)) => return line,
                Ok(None) => panic!(
                    "KataGo exited before returning query_version; recent stderr:\n{}",
                    proc.recent_stderr().join("\n")
                ),
                Err(err) => panic!("Failed to read KataGo stdout: {err}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "Timed out waiting for KataGo query_version response; recent stderr:\n{}",
            proc.recent_stderr().join("\n")
        )
    });

    if let Err(err) = parse_response_line(&response_line) {
        panic!("parse_response_line failed: {err}; raw line: {response_line}");
    }
    let value: serde_json::Value =
        serde_json::from_str(&response_line).expect("Response should be valid JSON");
    assert_eq!(
        value["id"], "startup-check",
        "Raw response: {response_line}"
    );
    assert_eq!(
        value["action"], "query_version",
        "Raw response: {response_line}"
    );

    let exit_code = proc.shutdown().await.expect("Failed to shut down KataGo");
    assert_eq!(
        exit_code,
        Some(0),
        "Expected KataGo to exit with status code 0 after EOF"
    );
}
