# KaTrain-rs

[![CI](https://github.com/2018shawn/katrain-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/2018shawn/katrain-rs/actions/workflows/ci.yml)
![Rust Edition 2024](https://img.shields.io/badge/rust-edition%202024-orange.svg)
![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)

English | [简体中文](README.zh-CN.md)

A fast, lightweight desktop Go (Weiqi / Baduk) review frontend rewritten in **Rust + egui**, backed by the native C++ **KataGo Analysis Engine**.

<!-- Uncomment after adding a real screenshot at docs/screenshot.png -->
<!--
<p align="center">
  <img src="docs/screenshot.png" alt="KaTrain-rs Review Interface" width="900" />
</p>
-->

## Features

- **Pure-Rust Go Rules & SGF Engine (`go-core`)**:
  - Supports 9×9, 13×13, 19×19, and custom rectangular boards with full liberty, capture, suicide, simple ko, and handicap placement validation.
  - Rule-aware komi normalization (`chinese`, `japanese`, `tromp-taylor`, etc.) and Arena-indexed SGF tree with nested variation branches and round-trip parsing/export.
- **Dual-Tier KataGo Analysis (`katago-client` + `katrain-app`)**:
  - Streams live candidate moves, winrate, score lead, and visit counts over KataGo's JSON-lines Analysis Engine protocol.
  - **Focus + Background Batch Analysis**: Interactive focus queries run at `default_visits` (`priority: 0`) while a bounded concurrent background queue scans mainline moves from endgame to opening at `batch_visits` (`priority: -10`).
  - Score-loss colored candidate rings on the board, interactive principal variation (PV) hover previews, and synchronized Black/White viewing perspectives.
- **Review Visualization & SGF Workflow**:
  - Interactive variation tree with branch switching and blunder severity markers.
  - Dual-axis winrate and score-lead evaluation graph (`egui_plot`) with click-to-jump navigation and inaccuracy/mistake/blunder indicators.
  - Native file dialogs (`rfd`), drag-and-drop SGF loading, CLI file argument support, and unsaved-changes prompts.
- **Multi-Language UI & Multi-Script Font Fallback**:
  - Built-in UI localization for **English (`en`)**, **简体中文 (`zh-CN`)**, **日本語 (`ja`)**, and **한국어 (`ko`)** with automatic locale detection (`"auto"`) and instant runtime switching.
  - Automatic system CJK fallback loading across SC/JA/KO scripts, plus Linux `NoNewPrivs` AppImage compatibility (`APPIMAGE_EXTRACT_AND_RUN=1`).

## Quick Start

### 1. Prerequisites

- **Rust toolchain** supporting **edition 2024** (`rustup update stable`)
- **KataGo** binary compiled with the `analysis` subcommand, a neural network model (`.bin.gz`), and an `analysis.cfg` file
- **Linux system libraries** (for `eframe` / `egui` / `rfd`):

  ```bash
  sudo apt-get update && sudo apt-get install -y \
    pkg-config libgtk-3-dev libxkbcommon-dev libwayland-dev libegl1-mesa-dev libgl1-mesa-dev
  ```

### 2. Build & Run

```bash
git clone [https://github.com/2018shawn/katrain-rs.git](https://github.com/2018shawn/katrain-rs.git)
cd katrain-rs

# Launch with an empty board (auto-creates ~/.config/katrain-rs/config.toml on first run)
cargo run --release -p katrain-app

# Or open an SGF file directly
cargo run --release -p katrain-app -- path/to/game.sgf
```

### 3. Configure KataGo

On first launch, `katrain-app` generates `~/.config/katrain-rs/config.toml` (override the location with `KATRAIN_CONFIG=/path/to/config.toml`):

```toml
katago_path = "/path/to/katago"
model_path = "/path/to/model.bin.gz"
config_path = "/path/to/analysis.cfg"
default_visits = 500
batch_visits = 80
extra_args = []
language = "auto" # "auto", "en", "zh-CN", "ja", or "ko"
```

Optional environment variables:

- `KATRAIN_CONFIG`: Custom path to `config.toml`.
- `KATRAIN_FONT_PATH` / `KATRAIN_FONT_SC_PATH` / `KATRAIN_FONT_JA_PATH` / `KATRAIN_FONT_KO_PATH`: Custom CJK fallback font overrides.
- `KATRAIN_BOLD_FONT_PATH`: Custom bold font for board candidate move labels.
- `RUST_LOG`: Tracing log filter (default: `katrain_app=info,katago_client=info,go_core=info,warn`).

## Workspace Architecture

```text
katrain-rs/
├── .github/workflows/ci.yml   # Cross-platform format, test, and Clippy CI
├── AGENTS.md                  # Architecture and coding constraints for AI agents
└── crates/
    ├── go-core/               # Pure Rust board, Go rules, Arena SGF tree, parser/exporter
    ├── katago-client/         # Async Tokio KataGo subprocess & priority query scheduler
    └── katrain-app/           # egui/eframe desktop UI, board, graph, tree, i18n, SGF I/O
```

## Development & Testing

Run the full verification suite before submitting changes:

```bash
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
```

Optional ignored integration and SGF corpus regression tests:

```bash
# Real SGF corpus regression (optional: KATRAIN_SGF_STRICT_VARIATIONS=1)
KATRAIN_SGF_CORPUS_DIR=/path/to/sgf-corpus \
cargo test -p go-core --test sgf_regression -- --ignored --nocapture

# Live KataGo engine smoke tests
KATAGO_BIN=/path/to/katago \
KATAGO_MODEL=/path/to/model.bin.gz \
KATAGO_CONFIG=/path/to/analysis.cfg \
cargo test -p katago-client --test client_smoke -- --ignored --nocapture
```

## License

MIT
