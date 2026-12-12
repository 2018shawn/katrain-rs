mod config;
mod logging;

use config::AppConfig;
use std::process::ExitCode;

fn main() -> ExitCode {
    logging::init_logging();

    let loaded = match AppConfig::load_or_create() {
        Ok(loaded) => loaded,
        Err(err) => {
            tracing::error!("{err}");
            return ExitCode::FAILURE;
        }
    };

    if loaded.created {
        tracing::info!(
            path = %loaded.path.display(),
            "未检测到配置文件，已自动生成默认模板，请填写 KataGo 路径后重新运行"
        );
    } else {
        tracing::info!(
            path = %loaded.path.display(),
            default_visits = loaded.config.default_visits,
            extra_args = ?loaded.config.extra_args,
            "已加载配置文件"
        );
        if !loaded.config.has_engine_paths() {
            tracing::warn!(
                path = %loaded.path.display(),
                "配置文件中仍有未填写的路径（katago_path / model_path / config_path）"
            );
        }
    }

    ExitCode::SUCCESS
}
