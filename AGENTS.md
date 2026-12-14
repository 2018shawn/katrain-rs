# AGENTS.md

`KaTrain-rs` is a desktop Go review frontend rewritten in **Rust + egui**, backed by the native C++ **KataGo Analysis Engine**.
All AI coding agents MUST read and follow this document before editing repository files.
This file is maintained exclusively in English as the single source of truth.

---

## 1. Workspace Architecture & Dependency Boundaries

This repository uses Rust **edition 2024** (Cargo resolver `2`) and is split into three crates under `crates/`. Cross-layer cyclic dependencies and misplaced logic are forbidden.

| Crate | Responsibility | Allowed Dependencies | Forbidden |
| :--- | :--- | :--- | :--- |
| `crates/go-core` | Board state, Go rules (liberties, captures, suicide, simple ko, handicap setup), rule and komi normalization, Arena-indexed SGF tree, iterative SGF lexer/parser, exporter, and position replay | Pure Rust and lightweight core crates (`serde`, `thiserror`) | `tokio`, `egui`, `eframe`, file dialogs, or any I/O or async runtime dependency |
| `crates/katago-client` | KataGo subprocess lifecycle (including Linux `NoNewPrivs` AppImage fallback), Analysis Engine JSON-lines protocol, async read/write loop, typed channel bridge, query debouncing, priority-aware scheduling, deduplication, and cancellation | `go-core`, `tokio`, `serde`, `serde_json`, `thiserror`, `tracing` | Any GUI dependency; exposing `tokio` types or raw child `stdin`/`stdout` pipe handles in the public API |
| `crates/katrain-app` | `eframe`/`egui` desktop shell, responsive layout, board and analysis overlay rendering, variation tree panel, dual winrate/score graph, shortcuts, 4-language UI (`i18n`), TOML config (`~/.config/katrain-rs/config.toml`, overridden by `KATRAIN_CONFIG`), multi-script font fallback, background mainline batch analysis, and native SGF file I/O | `go-core`, `katago-client`, `eframe`, `egui`, `egui_plot`, `rfd`, `serde`, `toml`, `tracing`, `tracing-subscriber` | Computing Go rules or constructing/parsing raw KataGo JSON inside UI code |

### Key Module Layout

- `crates/katago-client/src/`: `lib.rs`, `client.rs`, `error.rs`, `message.rs`, `process.rs`, `protocol.rs`, and private `scheduler.rs`.
- `crates/katrain-app/src/`: `main.rs`, `app.rs`, `analysis_overlay.rs`, `board_view.rs`, `config.rs`, `engine.rs`, `fonts.rs`, `graph_view.rs`, `i18n/` (`mod.rs`, `en.rs`, `zh_cn.rs`, `ja.rs`, `ko.rs`), `layout.rs`, `logging.rs`, `navigation.rs`, `sgf_io.rs`, and `tree_view.rs`.

### Dependency Rules

- Declare shared dependency versions in root `Cargo.toml` under `[workspace.dependencies]` and inherit them via `{ workspace = true }`.
- Keep `eframe`, `egui`, and `egui_plot` locked to the same `0.31` minor series.
- NEVER upgrade major versions, replace chosen frameworks, or add new crates without explicit approval. If a new dependency is strictly needed, explain why before modifying `Cargo.toml`.

---

## 2. Rust Coding & Ownership Constraints

- **Arena-indexed SGF tree (mandatory)**: Store all `GameNode` entries inside `GameTree`'s `Vec<GameNode>`, referencing `parent: Option<NodeId>` and `children: Vec<NodeId>` via the newtype index `NodeId(usize)`.
- **Keep analysis out of `go-core`**: `GameNode` MUST NOT hold engine analysis directly. Store analysis caches in `katrain-app` keyed by `NodeId` (e.g., `HashMap<NodeId, CachedAnalysis>`).
- **No smart-pointer trees or unnecessary lifetimes**:
  - NEVER use `Rc<RefCell<...>>`, `Weak<RefCell<...>>`, or `Arc<Mutex<GameNode>>` to model tree links.
  - Avoid self-referential structs and unnecessary lifetime parameters (`'a`) propagating across modules.
- **Prefer clarity and `.clone()` off hot paths**: Outside per-frame rendering hot loops (e.g., building KataGo queries, switching nodes, loading config, formatting panel text), prefer owned data and `.clone()` over complex borrowing.
- **Iterative traversals only**: NEVER use recursion to traverse board groups/liberties/captures, SGF trees (parsing, export, replay, branch layout), or corpus directories. Use explicit stacks or iterative BFS/DFS to avoid stack overflow on large groups or deeply nested variations.
- **Error handling**:
  - Define typed errors with `thiserror` in library crates (`CoreError` in `go-core`, `ClientError` in `katago-client`).
  - NEVER call `.unwrap()` or `.expect()` in non-test code—especially on external inputs (SGF text, TOML config, KataGo `stdout`/`stderr`, CLI arguments, or pointer coordinates). `.unwrap()` and `.expect()` are allowed in tests.
- **`egui` 0.31 & compiler conventions**:
  - Explicitly annotate width literals passed to `egui::Stroke::new` with `_f32` (e.g., `Stroke::new(1.0_f32, color)`) to avoid `float_literal_f32_fallback` warnings.
  - Call `Color32::from_rgba_unmultiplied` only at runtime, never in `const` contexts.
  - Match `egui` / `egui_plot` 0.31 APIs (`Arc`-wrapped `FontData`, `i8` `Margin`, `u8` `CornerRadius`, explicit `StrokeKind` on `Painter::rect_stroke`, single-argument `Line::new` / `Points::new`).
  - Give wide and compact layout widgets distinct panel IDs / `id_salt` values to prevent duplicate widget ID collisions.

---

## 3. Domain Logic & Data Contracts

- **Board & coordinates**: Store intersections in a flat 1D `Vec` supporting 9×9, 13×13, 19×19, and rectangular boards. Keep SGF (`pd`) <-> GTP (`Q16`, skipping `I`) conversions centralized in `go-core`.
- **Rules & komi normalization (`go-core::rules::normalize_komi_for_rules`)**:
  - Map rule identifiers (`chinese`, `japanese`, `tromp-taylor`, etc.) to KataGo-compatible strings.
  - Default missing or invalid `KM` values to `6.5`.
  - Normalize hundredths-encoded komi by rules—do NOT reintroduce an `AP`-tag allowlist. Parse `RU` before `KM` in root game info so results are independent of property order:
    - For `|km| >= 100` divisible by `25`: convert non-multiples of `50` as hundredths of a stone (`(km / 100.0) * 2.0`, e.g., `375 -> 7.5`).
    - For multiples of `50`: convert as hundredths of a stone under `Rules::Chinese`, and as hundredths of a point (`km / 100.0`, e.g., `650 -> 6.5`) under other rules.
- **SGF parsing, export & resilience**:
  - Preserve support for nested parenthesis branches, multi-value properties (`AB`/`AW`), escape sequences (`\]`, `\\`), and empty nodes. Export followed by re-parse MUST preserve tree structure and board positions.
  - Keep navigation and variation-tree selection decoupled from `position.is_some()` (`position: Option<Position>` plus `position_error`) so users can always move away from malformed variation nodes safely.
- **Evaluation perspective**:
  - `AnalysisQuery` explicitly sets `overrideSettings.reportAnalysisWinratesAs = "BLACK"`. All winrate and score-lead values emitted by `katago-client` and cached in `katrain-app` MUST stay in **Black's perspective**.
  - UI views convert values to the user's selected Black/White viewing perspective (synchronized across the info card, winrate bar, graph, tree tooltips, and hover PV summary). Move-loss deltas MUST remain relative to the side to move's best candidate.
- **Serialization contracts**:
  - Dispatch inbound KataGo JSON lines explicitly by key (`error`, `warning`, `action`, `noResults == true`) rather than `#[serde(untagged)]`. Do NOT attach `deny_unknown_fields` to inbound protocol structs so extra fields from newer KataGo releases are ignored safely.
  - Keep `deny_unknown_fields` on `AppConfig` (`default_visits > 0`, `batch_visits > 0`) so misspelled TOML keys or invalid visit counts produce errors instead of being silently ignored.

---

## 4. `egui` & `tokio` Concurrency Rules

- **Thread isolation**: `eframe`/`egui` runs on the main thread; `katago-client` encapsulates a single-threaded (`current_thread`) `tokio` runtime on a dedicated background thread. NEVER call `block_on`, `std::thread::sleep`, or blocking I/O inside `App::update`.
- **Typed channel contract**: Communicate between the UI and engine strictly through explicit enums in `katago-client::message`:
  - `EngineCommand`: typed interactive analyze (`AnalyzeNode`), unthrottled background batch analyze (`AnalyzeBatch`), cancel, cancel-all, and shutdown requests.
  - `EngineEvent`: typed lifecycle and result events (e.g., `Ready`, `Update`, `Error`, `Exited`).
- **Event-driven repainting (zero idle polling)**:
  - Pass `egui::Context::request_repaint` via `EngineClient::spawn_with_notifier` so background events wake the UI.
  - Drain pending events inside `App::update` solely via a non-blocking `try_recv()` loop. NEVER enable unconditional continuous repainting; the app MUST remain at zero polling while idle.
- **Debouncing, priority scheduling, cancellation & anti-staleness**:
  - `katago-client`'s `QueryScheduler` enforces monotonic `RequestId` values, an 80 ms debounce window (`DEFAULT_DEBOUNCE_WINDOW`) for interactive focus queries (while dispatching `AnalyzeBatch` immediately), pending/in-flight deduplication, priority scheduling (`priority: 0` for focus queries ahead of `priority: -10` for batch queries), selective preemption (canceling only superseded focus queries or same-node batch queries so sibling in-flight batch searches stay alive), `node_revision` high-water marks (cleared on `cancel_all`), streaming visits-regression filtering, and debug-only logging for late errors on canceled requests.
  - `katrain-app`'s `EngineController` runs reverse-order mainline batch scans at `batch_visits` within a bounded concurrent in-flight window, refines focused nodes at `default_visits`, requeues promoted nodes on focus switch, prevents lower-visit streaming snapshots from downgrading completed fast-scan results, and packs the high 24 bits of `tree_generation` and the low 40 bits of `GameNode::revision` into `wire_revision` to discard delayed responses across tree/board switches.
  - Stale or superseded responses MUST be dropped—never written to the wrong node or tree.
- **Subprocess lifecycle**:
  - Spawn KataGo `analysis` via `tokio::process::Command` with `kill_on_drop(true)`.
  - On Linux (`#[cfg(target_os = "linux")]`), detect `NoNewPrivs == 1` in `/proc/self/status` and inject `APPIMAGE_EXTRACT_AND_RUN=1` for AppImage binaries when unset so sandboxed terminals can launch AppImage engines without FUSE mount errors.
  - Continuously consume `stderr` in a dedicated async task to prevent pipe-buffer deadlocks.
  - Pausing analysis cancels active searches (`CancelAll`) while keeping the engine process warm. User-triggered stop shuts down the engine asynchronously off the main thread; window close performs final cleanup in `on_exit`.

---

## 5. Language Conventions

- **Chat responses**: Reply in the same language as the user's prompt.
- **Git commits & PR titles**: Use English in Conventional Commits form `<type>(<crate>): <summary>` (subject line `<= 72` characters).
- **Code, logs & library errors**: Use English across all crates for identifiers, comments, docstrings, `tracing` logs, `CoreError`, `ClientError`, and `EngineEvent::Error` strings emitted by `katago-client` (do not add new Chinese text in these layers).
- **Agent docs (`AGENTS.md`)**: Use English.
- **UI strings & app-level notices** (`katrain-app`): Route all user-visible strings through `crates/katrain-app/src/i18n/` (`en`, `zh-CN`, `ja`, and `ko` kept in sync at compile time via `Strings`; `AppConfig.language` defaults to `"auto"` and falls back to `en`). Underlying English errors from `go-core`, `katago-client`, or OS I/O may be displayed verbatim inside localized wrappers, status bars, or tooltips.

---

## 6. Change Scope & Anti-Loop Discipline

- **Single-purpose changes**: The core 24-item MVP is complete. Restrict each task or PR to one cohesive goal touching only the relevant files and crates. Do NOT bundle unrelated refactors, drive-by reformatting, or speculative abstractions.
- **No unrequested post-MVP features**: Do not add AI bot personas, teaching auto-undo, sound effects, or territory heatmaps unless explicitly requested.
- **Font safety**: Preserve once-loaded multi-script CJK fallback loading (SC/JA/KO, with global override `KATRAIN_FONT_PATH` and per-script overrides `KATRAIN_FONT_SC_PATH`, `KATRAIN_FONT_JA_PATH`, and `KATRAIN_FONT_KO_PATH`), runtime fallback reordering via `apply_cjk_script_order` without disk I/O, and system bold candidate-label font loading (`KATRAIN_BOLD_FONT_PATH`, registered as the `bold-ui` family) with faux-bold / `Proportional` fallback so missing system fonts never trigger unregistered-family panics.
- **3-attempt circuit breaker**: If the same Rust borrow-checker, trait-bound, or async type error fails to converge after 3 consecutive fix attempts, STOP guessing. Report the root cause with the minimal compiler output and propose revisiting the interface design.

---

## 7. Mandatory Verification Gates

Before reporting completion, run the checks matching your change scope and share an accurate pass/fail summary (explicitly listing any skipped checks):

1. **Formatting**:

   ```bash
   cargo fmt --all -- --check
   ```

2. **Compilation**:

   ```bash
   cargo check --workspace
   ```

3. **Tests (required)**:
   - Single-crate change (minimum):

     ```bash
     cargo test -p go-core
     # or
     cargo test -p katago-client
     # or
     cargo test -p katrain-app
     ```

   - Cross-crate interface change or milestone wrap-up:

     ```bash
     cargo test --workspace
     ```

4. **Linting (run before committing)**:

   ```bash
   cargo clippy --workspace --all-targets
   ```

### Ignored Integration & Corpus Tests

Mark tests requiring external SGF corpora or a local KataGo binary/model with `#[ignore]`, and document required environment variables in comments. Existing suites:

```bash
# Real SGF corpus regression (optional: KATRAIN_SGF_STRICT_VARIATIONS=1)
KATRAIN_SGF_CORPUS_DIR=/path/to/sgf-corpus \
cargo test -p go-core --test sgf_regression -- --ignored --nocapture

# Live KataGo engine smoke tests (client_smoke / process_smoke)
KATAGO_BIN=/path/to/katago \
KATAGO_MODEL=/path/to/model.bin.gz \
KATAGO_CONFIG=/path/to/analysis.cfg \
cargo test -p katago-client --test client_smoke -- --ignored --nocapture
```

NEVER claim a task is complete while checks fail, assertions were silently removed or weakened, or compilation was skipped.
