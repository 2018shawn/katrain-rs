use go_core::CoreError;
use std::io;
use std::path::PathBuf;
use thiserror::Error;

/// `katago-client` 统一错误类型。
#[derive(Debug, Error)]
pub enum ClientError {
    #[error("无效的分析请求：{reason}")]
    InvalidRequest { reason: String },

    #[error("无效的 KataGo 启动配置：{reason}")]
    InvalidLaunchConfig { reason: String },

    #[error("启动 KataGo 进程失败（{}）：{source}", program.display())]
    SpawnFailed {
        program: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("无法获取 KataGo 子进程 {stream} 管道")]
    MissingPipe { stream: &'static str },

    #[error("KataGo 进程 I/O 失败（{context}）：{source}")]
    Io {
        context: &'static str,
        #[source]
        source: io::Error,
    },

    #[error("KataGo 标准输入通道已关闭")]
    ProcessClosed,

    #[error("棋盘或坐标转换失败：{0}")]
    Core(#[from] CoreError),

    #[error("KataGo 协议 JSON 序列化/反序列化失败：{0}")]
    Json(#[from] serde_json::Error),

    #[error("无效的 KataGo 响应：{reason}")]
    InvalidResponse { reason: String },
}
