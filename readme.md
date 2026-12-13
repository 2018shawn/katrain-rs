# KaTrain-rs

[English](readme.md) | [简体中文](README.zh-CN.md)

A lightweight Go game review desktop application rewritten in **Rust + egui**, inspired by [KaTrain](https://github.com/sanderland/katrain). It reuses the native C++ **KataGo Analysis Engine**.

The project aims for **responsiveness, low resource usage, and clear boundaries**: Go rules and SGF parsing are implemented in pure Rust, the `tokio` engine runtime is isolated on a background thread, and the GUI uses event-driven repainting with no idle polling.

---

## Features

### Board and interaction

- **High-resolution rendering**: pixel-aligned grid, standard star points, two-pass stone and shadow rendering, and a high-contrast last-move marker.
- **Stable coordinate display**: GTP coordinates on all four sides (skipping `I`) with fixed 1.30-grid margins, so the board size and position do not shift when coordinates are toggled.
- **Intuitive moves and variations**: hover to preview legal moves as translucent stones or illegal moves as red crosses; the status bar reports illegal-move reasons and passes. Preset board sizes include 9x9, 13x13, and 19x19.
- **Responsive dark interface**: wide windows use a board on the left with a resizable sidebar on the right; narrow or portrait windows switch to a board above two side-by-side panels. System CJK font fallbacks are detected across platforms.

### Real-time KataGo analysis

- **Thread isolation**: `eframe` / `egui` run on the main thread and the `tokio` runtime on a dedicated background thread. Explicit `EngineCommand` / `EngineEvent` channels and wake callbacks drive repainting.
- **Debounced navigation and stale-response protection**: 80 ms navigation debounce, deduplication of pending and in-flight requests, preemptive cancellation (`terminate`), monotonic `RequestId`s, `(tree_generation, node_revision)` watermarks, and filtering of streaming `visits` regressions prevent stale results from being applied.
- **Warm process and safe cleanup**: the engine starts lazily. Pausing analysis cancels in-flight queries while keeping the process warm; shutdown is asynchronous during use and cleans up the child process on application exit. `kill_on_drop(true)` and a dedicated `stderr` consumer prevent deadlocks.
- **Per-node cache**: results are cached in the UI layer (`HashMap<NodeId, CachedAnalysis>`) and shown immediately when revisiting an analyzed node.

### Review visualizations

- **Candidate overlays and PV previews**: draw candidate circles and score-loss labels on the board. Hover over a candidate to preview its numbered principal variation (PV); click to play the move.
- **Win-rate / score graph**: an `egui_plot` dual-axis graph with the midpoint aligned to 50% win rate and 0 score lead. The score axis uses a symmetric range; unanalyzed sections are bridged with dashed lines. Click to navigate, toggle either curve, and switch between **Black / White perspectives**.
- **Move severity and quick navigation**: classify moves by points lost as **Inaccuracy** (≥ 2.2), **Mistake** (≥ 3.2), or **Blunder** (≥ 4.8). Markers appear in both the graph and variation tree; use the title-bar controls to jump between flagged moves.
- **Interactive PV variation tree**: iterative compact main-spine layout supports 300+ nested levels and thousands of nodes. Viewport clipping and O(1) grid hit-testing support navigation across branches, with beveled connectors, active-path highlighting, comment / analysis markers, and a one-click **Center** action.

### SGF game records

- **Parser and exporter**: supports nested variations, multi-valued properties (`AB` / `AW`), escapes, comments (`C`), common metadata (`SZ` / `KM` / `HA` / `RU` / `PB` / `PW` / `RE` / `AP` / `PL`), and komi normalization (defaults to `6.5`; for example, `375` converts to `7.5`). Round-trip regression has been verified against 133 real games (77,283 nodes).
- **Convenient open and safe save**: use the native file dialog, drag `.sgf` files into the window, or pass a file path on the command line. Saves use a short-name temporary file and atomic replacement. Unsaved changes are confirmed before replacement; the title bar shows a `*` dirty marker, and node comments are displayed in a scrollable read-only panel.

---

## Getting started

### 1. Requirements

- **Rust toolchain**: Rust **Edition 2024**.
- **KataGo engine** (only needed for AI analysis; browsing and editing games work without it):
  - `katago` executable with the `analysis` subcommand
  - Neural-network weights (for example, `.bin.gz`)
  - Analysis configuration file (for example, `analysis.cfg`)
- **Linux system dependencies** (required to build `eframe` / `rfd`):

  ```bash
  # Debian / Ubuntu
  sudo apt install pkg-config libxkbcommon-dev libgtk-3-dev libwayland-dev
  ```

### 2. Build and run

```bash
git clone https://github.com/2018shawn/katrain-rs.git
cd katrain-rs

# Start with an empty board
cargo run -p katrain-app --release

# Or open an SGF file
cargo run -p katrain-app --release -- path/to/game.sgf
```

### 3. Configuration

On first launch, if no configuration file is found, the application creates a commented template at:

- `~/.config/katrain-rs/config.toml`

Set the local KataGo paths in that file (`deny_unknown_fields` is enabled, so make sure the key names are correct):

```toml
katago_path = "/path/to/katago"
model_path = "/path/to/model.bin.gz"
config_path = "/path/to/analysis.cfg"
default_visits = 500
extra_args = []
```

### 4. Optional environment variables

| Variable | Description |
| :--- | :--- |
| `KATRAIN_CONFIG` | Override the default configuration path (useful for switching models or temporary testing) |
| `KATRAIN_FONT_PATH` | Path to a custom CJK font |
| `RUST_LOG` | Override log filtering (default: `katrain_app=info,katago_client=info,go_core=info,warn`) |

---

## Keyboard and mouse controls

| Input | Action |
| :--- | :--- |
| `←` / `→` | Previous / next move along the preferred variation |
| `Shift + ←` / `Shift + →` | Back / forward 10 moves |
| `PageUp` / `PageDown` | Back / forward 10 moves |
| `Home` / `End` | Go to the start / end of the main line |
| `↑` / `↓` | Switch to the previous / next sibling variation (does not wrap) |
| Board scroll wheel | Previous / next move (`Shift` scrolls by 10 moves) |
| `Space` | Start / pause automatic KataGo analysis |
| `P` | Pass |
| `C` | Show / hide board coordinates |
| `Ctrl/Cmd + O` | Open an SGF file (files can also be dragged into the window) |
| `Ctrl/Cmd + S` | Save the SGF file |
| `Ctrl/Cmd + Shift + S` | Save the SGF file as |

---

## Architecture

The Cargo workspace separates pure domain logic, asynchronous engine communication, and the desktop GUI (see [`AGENTS.md`](AGENTS.md)):

| Crate | Responsibilities | Main dependencies |
| :--- | :--- | :--- |
| `crates/go-core` | Flat board, SGF / GTP coordinates, iterative liberty and capture calculations, suicide / simple ko / handicap, rules and komi normalization, arena-indexed `GameTree` (`Vec<GameNode>` + `NodeId`), SGF parsing and export, position replay | `serde`, `thiserror` (no async or I/O dependencies) |
| `crates/katago-client` | KataGo process lifecycle, Analysis Engine JSON-lines protocol (explicit field dispatch, Black-perspective default), background Tokio I/O loop, channel contract, navigation debounce and preemptive scheduler | `go-core`, `tokio`, `serde`, `serde_json`, `thiserror`, `tracing` |
| `crates/katrain-app` | Responsive `eframe` / `egui` window, board rendering and move interaction, keyboard and wheel navigation, engine bridge and cache, candidate and PV overlays, variation tree, dual-axis evaluation graph, TOML configuration and SGF dialogs | `go-core`, `katago-client`, `eframe`, `egui`, `egui_plot`, `rfd`, `toml`, `tracing` |

### `katrain-app` modules

```text
crates/katrain-app/src/
├── main.rs              # Entry point, logging, configuration, and command-line SGF path
├── app.rs               # KatrainApp root state and main UI orchestration
├── config.rs            # TOML configuration and default template
├── logging.rs           # tracing-subscriber initialization
├── fonts.rs             # System CJK font fallback detection
├── layout.rs            # Responsive breakpoints and centered board geometry
├── board_view.rs        # Board grid, star points, stone shadows, and hover previews
├── navigation.rs        # Keyboard shortcuts and wheel navigation
├── engine.rs            # EngineClient bridge, event draining, and per-node cache
├── analysis_overlay.rs  # Candidate circles, loss colors, and PV preview
├── tree_view.rs         # Iterative variation-tree layout, clipping, and click navigation
├── graph_view.rs        # egui_plot win-rate / score graph and blunder markers
└── sgf_io.rs            # Native file dialogs, validation, and atomic saves
```

---

## Development and testing

Standard checks (no local KataGo installation required):

```bash
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
```

### Optional integration tests (ignored by default)

- **Smoke test with a local KataGo installation**:

  ```bash
  KATAGO_BIN=/path/to/katago \
  KATAGO_MODEL=/path/to/model.bin.gz \
  KATAGO_CONFIG=/path/to/analysis.cfg \
  cargo test -p katago-client --test client_smoke -- --ignored --nocapture
  ```

- **Batch regression against an external SGF corpus** (set `KATRAIN_SGF_STRICT_VARIATIONS=1` to treat variation replay issues as failures):

  ```bash
  KATRAIN_SGF_CORPUS_DIR=/path/to/sgf_dir \
  cargo test -p go-core --test sgf_regression -- --ignored --nocapture
  ```

---

## Limitations and roadmap

- **Known limitations**
  - `AnalyzeRequest::initial_player` is not yet passed across crates. Fixed-handicap games with no moves where White plays first, or nodes overridden by an explicit `PL`, are analyzed using KataGo's default player (a warning is logged).
  - SGF node `AE` (clear points) is not persisted; node comments in the sidebar are currently read-only.
- **Planned post-MVP features**
  - Semi-transparent ownership heatmap overlay (`include_ownership` is reserved in the protocol)
  - Edit and save node comments
  - Background batch analysis for the full game
  - Weaker / style-practice bots and automatic takebacks for blunders
  - Move sounds and internationalization (i18n)

---

## License

This project is released under the [MIT License](LICENSE).

Thanks to the [KataGo](https://github.com/lightvector/KataGo) and [KaTrain](https://github.com/sanderland/katrain) communities for the excellent engine and design inspiration.
