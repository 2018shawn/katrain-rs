use go_core::{NodeId, Rules};
use katago_client::{
    AnalyzeRequest, EngineClient, EngineClientConfig, EngineCommand, EngineEvent,
    KataGoLaunchConfig,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Smoke test that drives `EngineClient` from a synchronous thread and connects to a local KataGo Analysis Engine.
///
/// Run with:
/// ```bash
/// KATAGO_BIN=/path/to/katago \
/// KATAGO_MODEL=/path/to/model.bin.gz \
/// KATAGO_CONFIG=/path/to/analysis.cfg \
/// cargo test -p katago-client --test client_smoke -- --ignored --nocapture
/// ```
#[test]
#[ignore = "Requires a local KataGo binary, model weights, and analysis.cfg"]
fn client_connects_analyzes_empty_board_and_shuts_down() {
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
    let client_cfg = EngineClientConfig::new(launch).with_report_during_search_every(0.2);

    let wakeups = Arc::new(AtomicUsize::new(0));
    let wakeups_clone = Arc::clone(&wakeups);
    let client = EngineClient::spawn_with_notifier(client_cfg, move || {
        wakeups_clone.fetch_add(1, Ordering::SeqCst);
    })
    .expect("Failed to start EngineClient");

    match client
        .recv_timeout(Duration::from_secs(60))
        .expect("Timed out waiting for Ready")
    {
        EngineEvent::Ready => {}
        other => panic!("Expected Ready as the first event, got: {other:?}"),
    }

    client
        .analyze_node(AnalyzeRequest {
            node_id: NodeId(0),
            node_revision: 0,
            board_x: 19,
            board_y: 19,
            rules: Rules::Chinese,
            komi: 7.5,
            initial_stones: Vec::new(),
            initial_player: None,
            moves: Vec::new(),
            max_visits: Some(50),
            include_ownership: false,
        })
        .expect("Failed to submit analysis request");

    let final_update = loop {
        match client
            .recv_timeout(Duration::from_secs(60))
            .expect("Timed out waiting for analysis result")
        {
            EngineEvent::Update(update) if !update.is_during_search => break update,
            EngineEvent::Update(_) => continue,
            other => panic!("Received unexpected event during analysis: {other:?}"),
        }
    };

    assert_eq!(final_update.node_id, NodeId(0));
    assert!(final_update.root.visits > 0);
    assert!(!final_update.moves.is_empty());

    client
        .send(EngineCommand::Shutdown)
        .expect("Failed to send Shutdown");
    assert_eq!(
        client
            .recv_timeout(Duration::from_secs(10))
            .expect("Timed out waiting for Exited"),
        EngineEvent::Exited { code: Some(0) }
    );
    assert!(wakeups.load(Ordering::SeqCst) >= 3);
    client.shutdown();
}
