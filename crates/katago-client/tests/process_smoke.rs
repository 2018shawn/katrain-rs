use katago_client::{KataGoLaunchConfig, KataGoProcess, parse_response_line};
use std::path::PathBuf;
use std::time::Duration;

/// 连接本地真实 KataGo Analysis Engine 的冒烟测试。
///
/// 所需环境变量：
/// - `KATAGO_BIN`: katago 可执行文件路径（或 PATH 中的命令名）
/// - `KATAGO_MODEL`: 神经网络权重文件路径（如 `.bin.gz`）
/// - `KATAGO_CONFIG`: `analysis.cfg` 配置文件路径
///
/// 运行命令：
/// ```bash
/// KATAGO_BIN=/path/to/katago \
/// KATAGO_MODEL=/path/to/model.bin.gz \
/// KATAGO_CONFIG=/path/to/analysis.cfg \
/// cargo test -p katago-client --test process_smoke -- --ignored --nocapture
/// ```
#[tokio::test]
#[ignore = "需要本地安装 KataGo 二进制、权重与 analysis.cfg"]
async fn katago_starts_answers_query_version_and_exits_cleanly() {
    let bin = std::env::var_os("KATAGO_BIN").expect("请设置环境变量 KATAGO_BIN");
    let model = std::env::var_os("KATAGO_MODEL").expect("请设置环境变量 KATAGO_MODEL");
    let config = std::env::var_os("KATAGO_CONFIG").expect("请设置环境变量 KATAGO_CONFIG");

    let launch = KataGoLaunchConfig::new(
        PathBuf::from(bin),
        PathBuf::from(model),
        PathBuf::from(config),
    );
    let mut proc = KataGoProcess::spawn(&launch).expect("启动 KataGo 失败");

    let query = r#"{"id":"startup-check","action":"query_version"}"#;
    proc.write_line(query)
        .await
        .expect("写入 query_version 失败");

    let response_line = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match proc.read_stdout_line().await {
                Ok(Some(line)) if line.trim().is_empty() => continue,
                Ok(Some(line)) => return line,
                Ok(None) => panic!(
                    "KataGo 在返回 query_version 前提前退出，最近 stderr：\n{}",
                    proc.recent_stderr().join("\n")
                ),
                Err(err) => panic!("读取 KataGo stdout 失败：{err}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "等待 KataGo query_version 响应超时，最近 stderr：\n{}",
            proc.recent_stderr().join("\n")
        )
    });

    if let Err(err) = parse_response_line(&response_line) {
        panic!("parse_response_line 解析失败：{err}；原始行：{response_line}");
    }
    let value: serde_json::Value = serde_json::from_str(&response_line).expect("响应应为合法 JSON");
    assert_eq!(value["id"], "startup-check", "原始响应：{response_line}");
    assert_eq!(
        value["action"], "query_version",
        "原始响应：{response_line}"
    );

    let exit_code = proc.shutdown().await.expect("关闭 KataGo 失败");
    assert_eq!(exit_code, Some(0), "期望 KataGo 在 EOF 后以状态码 0 退出");
}
