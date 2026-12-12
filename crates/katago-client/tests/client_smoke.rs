use go_core::{NodeId, Rules};
use katago_client::{
    AnalyzeRequest, EngineClient, EngineClientConfig, EngineCommand, EngineEvent,
    KataGoLaunchConfig,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// 同步线程驱动 `EngineClient` 连接本地真实 KataGo Analysis Engine 的冒烟测试。
///
/// 运行命令：
/// ```bash
/// KATAGO_BIN=/path/to/katago \
/// KATAGO_MODEL=/path/to/model.bin.gz \
/// KATAGO_CONFIG=/path/to/analysis.cfg \
/// cargo test -p katago-client --test client_smoke -- --ignored --nocapture
/// ```
#[test]
#[ignore = "需要本地安装 KataGo 二进制、权重与 analysis.cfg"]
fn client_connects_analyzes_empty_board_and_shuts_down() {
    let bin = std::env::var_os("KATAGO_BIN").expect("请设置环境变量 KATAGO_BIN");
    let model = std::env::var_os("KATAGO_MODEL").expect("请设置环境变量 KATAGO_MODEL");
    let config = std::env::var_os("KATAGO_CONFIG").expect("请设置环境变量 KATAGO_CONFIG");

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
    .expect("启动 EngineClient 失败");

    match client
        .recv_timeout(Duration::from_secs(60))
        .expect("等待 Ready 超时")
    {
        EngineEvent::Ready => {}
        other => panic!("期望首个事件为 Ready，实际：{other:?}"),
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
            moves: Vec::new(),
            max_visits: Some(50),
            include_ownership: false,
        })
        .expect("提交分析请求失败");

    let final_update = loop {
        match client
            .recv_timeout(Duration::from_secs(60))
            .expect("等待分析结果超时")
        {
            EngineEvent::Update(update) if !update.is_during_search => break update,
            EngineEvent::Update(_) => continue,
            other => panic!("分析过程中收到异常事件：{other:?}"),
        }
    };

    assert_eq!(final_update.node_id, NodeId(0));
    assert!(final_update.root.visits > 0);
    assert!(!final_update.moves.is_empty());

    client
        .send(EngineCommand::Shutdown)
        .expect("发送 Shutdown 失败");
    assert_eq!(
        client
            .recv_timeout(Duration::from_secs(10))
            .expect("等待 Exited 超时"),
        EngineEvent::Exited { code: Some(0) }
    );
    assert!(wakeups.load(Ordering::SeqCst) >= 3);
    client.shutdown();
}
