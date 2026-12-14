# KaTrain-rs

[![CI](https://github.com/2018shawn/katrain-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/2018shawn/katrain-rs/actions/workflows/ci.yml)
![Rust Edition 2024](https://img.shields.io/badge/rust-edition%202024-orange.svg)
![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)

[English](README.md) | 简体中文

使用 **Rust + egui** 重写的轻量级桌面围棋复盘前端，底层接入原生 C++ **KataGo Analysis Engine**。

<!-- 将实机截图保存至 docs/screenshot.png 后取消下方注释即可展示 -->
<!--
<p align="center">
  <img src="docs/screenshot.png" alt="KaTrain-rs 复盘界面" width="900" />
</p>
-->

## 核心特性

- **纯 Rust 围棋规则与 SGF 引擎（`go-core`）**：
  - 支持 9×9、13×13、19×19 及自定义矩形棋盘，完整校验气、提子、自杀禁手、打劫与让子摆子。
  - 按对局规则自动规范化贴目（`chinese`、`japanese`、`korean`、`aga`、`tromp-taylor` 等，兼容百分制 `KM` 编码），基于 Arena 索引的 SGF 树支持嵌套变化分支与往返无损解析/导出。
- **双档位 KataGo 引擎分析（`katago-client` + `katrain-app`）**：
  - 通过 KataGo Analysis Engine 的 JSON-lines 协议实时流式输出候选点、胜率、目差与访问量。
  - **焦点精算 + 后台主线批量扫描**：当前聚焦节点以 `default_visits`（`priority: 0`）优先计算，同时后台并发队列以 `batch_visits`（`priority: -10`）从终局向开局自动扫描主线着手。
  - 棋盘选点按失目分色显示圆环，支持悬停预览变化图（PV）与全局黑/白方视角同步切换。
- **复盘可视化与 SGF 工作流**：
  - 交互式变化图分支树，支持分支切换与缓手/问题手/恶手分级标记。
  - 基于 `egui_plot` 的胜率/目差双轴评估曲线，支持点击跳转与失目节点定位。
  - 原生系统文件对话框（`rfd`）、拖拽打开 SGF、命令行传参启动以及未保存更改确认弹窗。
- **四语界面与多脚本字体回退**：
  - 内置 **English (`en`)**、**简体中文 (`zh-CN`)**、**日本語 (`ja`)**、**한국어 (`ko`)** 四种界面语言，默认自动识别系统区域设置（`"auto"`），运行期切换即时生效并原子保存至配置文件。
  - 启动时按简中/日文/韩文三脚本自动探测系统字体回退链，切换语言时零磁盘 I/O 重排字形优先级；兼容 Linux `NoNewPrivs` 沙箱下的 AppImage 引擎启动（自动注入 `APPIMAGE_EXTRACT_AND_RUN=1`）。

## 快速开始

### 1. 环境准备

- 支持 **edition 2024** 的 **Rust 工具链**（`rustup update stable`）
- 支持 `analysis` 子命令的 **KataGo** 可执行文件、神经网络权重（`.bin.gz`）以及 `analysis.cfg` 配置文件
- **Linux 系统依赖库**（`eframe` / `egui` / `rfd` 编译与运行所需）：

  ```bash
  sudo apt-get update && sudo apt-get install -y \
    pkg-config libgtk-3-dev libxkbcommon-dev libwayland-dev libegl1-mesa-dev libgl1-mesa-dev
  ```

### 2. 编译与运行

```bash
git clone [https://github.com/2018shawn/katrain-rs.git](https://github.com/2018shawn/katrain-rs.git)
cd katrain-rs

# 以空棋盘启动（首次运行会自动生成 ~/.config/katrain-rs/config.toml）
cargo run --release -p katrain-app

# 或直接打开指定 SGF 棋谱
cargo run --release -p katrain-app -- path/to/game.sgf
```

### 3. 配置 KataGo

首次启动时，`katrain-app` 会在 `~/.config/katrain-rs/config.toml` 生成默认配置模板（可通过 `KATRAIN_CONFIG=/path/to/config.toml` 指定其他路径）：

```toml
katago_path = "/path/to/katago"
model_path = "/path/to/model.bin.gz"
config_path = "/path/to/analysis.cfg"
default_visits = 500
batch_visits = 80
extra_args = []
language = "auto" # 可选 "auto"、"en"、"zh-CN"、"ja"、"ko"
```

可选环境变量：

- `KATRAIN_CONFIG`：自定义 `config.toml` 配置文件路径。
- `KATRAIN_FONT_PATH` / `KATRAIN_FONT_SC_PATH` / `KATRAIN_FONT_JA_PATH` / `KATRAIN_FONT_KO_PATH`：自定义全局或分语种 CJK 回退字体路径。
- `KATRAIN_BOLD_FONT_PATH`：自定义棋盘候选点数字标签粗体字体路径。
- `RUST_LOG`：日志过滤级别（默认 `katrain_app=info,katago_client=info,go_core=info,warn`）。

## 常用快捷键

| 按键 | 功能 |
| :--- | :--- |
| `←` / `→` 或鼠标滚轮 | 上一手 / 下一手（按住 `Shift` 或 `PageUp` / `PageDown` 快退/快进 10 手） |
| `Home` / `End` | 回到开局 / 跳到主线末尾 |
| `↑` / `↓` | 切换到上一个 / 下一个同级分支 |
| `Space` | 开始 / 暂停当前局面自动分析（暂停后保持引擎进程热驻留） |
| `P` | 停一手（Pass） |
| `C` | 切换棋盘坐标显示 |
| `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` | 打开 / 保存 / 另存为 SGF 棋谱 |

## 工作区架构

```text
katrain-rs/
├── .github/workflows/ci.yml   # Linux / macOS / Windows 跨平台格式、测试与 Clippy CI
├── AGENTS.md                  # AI 编程助手架构与代码规范（英文单一事实来源）
├── README.md                  # 英文项目说明
├── README.zh-CN.md            # 简体中文项目说明
└── crates/
    ├── go-core/               # 纯 Rust 棋盘、围棋规则、Arena SGF 树与解析/导出器
    ├── katago-client/         # 基于 Tokio 的异步 KataGo 子进程管理与优先级查询调度器
    └── katrain-app/           # egui/eframe 桌面界面、棋盘、评估曲线、分支树、多语言与文件读写
```

## 开发与测试

提交改动前请运行完整验证门禁：

```bash
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
```

可选的外部棋谱库回归与实机 KataGo 冒烟测试（默认标记为 `#[ignore]`）：

```bash
# 真实 SGF 棋谱库批量回归（可选：KATRAIN_SGF_STRICT_VARIATIONS=1）
KATRAIN_SGF_CORPUS_DIR=/path/to/sgf-corpus \
cargo test -p go-core --test sgf_regression -- --ignored --nocapture

# 实机 KataGo 引擎冒烟测试
KATAGO_BIN=/path/to/katago \
KATAGO_MODEL=/path/to/model.bin.gz \
KATAGO_CONFIG=/path/to/analysis.cfg \
cargo test -p katago-client --test client_smoke -- --ignored --nocapture
```

## 开源协议

MIT
