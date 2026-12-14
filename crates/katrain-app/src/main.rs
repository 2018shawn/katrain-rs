mod analysis_overlay;
mod app;
mod board_view;
mod config;
mod engine;
mod fonts;
mod graph_view;
mod i18n;
mod layout;
mod logging;
mod navigation;
mod sgf_io;
mod tree_view;

use app::KatrainApp;
use config::AppConfig;
use std::process::ExitCode;

const APP_TITLE: &str = "KaTrain-rs";
const INITIAL_WINDOW_SIZE: [f32; 2] = [1280.0, 820.0];
const MIN_WINDOW_SIZE: [f32; 2] = [640.0, 480.0];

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
            "No configuration file found; generated a default template. Set the KataGo paths in config.toml."
        );
    } else {
        tracing::info!(
            path = %loaded.path.display(),
            default_visits = loaded.config.default_visits,
            extra_args = ?loaded.config.extra_args,
            "Configuration file loaded"
        );
        if !loaded.config.has_engine_paths() {
            tracing::warn!(
                path = %loaded.path.display(),
                "Configuration file still has unset paths (katago_path / model_path / config_path)"
            );
        }
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_TITLE)
            .with_inner_size(INITIAL_WINDOW_SIZE)
            .with_min_inner_size(MIN_WINDOW_SIZE),
        ..Default::default()
    };

    let initial_sgf = std::env::args_os().nth(1).map(std::path::PathBuf::from);

    match eframe::run_native(
        APP_TITLE,
        options,
        Box::new(move |cc| {
            let mut app = KatrainApp::new(cc, loaded);
            if let Some(path) = initial_sgf {
                app.open_sgf_path(path, &cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!("Failed to start GUI: {err}");
            ExitCode::FAILURE
        }
    }
}
