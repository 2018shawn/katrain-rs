# KaTrain-rs

[English](readme.md) | [简体中文](README.zh-CN.md)

使用 **Rust + egui** 重写的轻量级桌面围棋复盘前端，灵感源自 [KaTrain](https://github.com/sanderland/katrain)，底层复用原生 C++ 引擎 **KataGo (Analysis Engine)**。

项目以 **高响应、低占用、强边界** 为目标：纯 Rust 实现围棋规则与 SGF 解析，`tokio` 异步引擎完全隔离在后台线程，GUI 保持事件驱动重绘（空闲时零轮询）。

<!-- 如有截图，可取消下方注释并替换为实际路径
![KaTrain-rs 界面预览](docs/screenshot.png)
-->

---

## 核心特性

### 棋盘与交互
- **高清晰度渲染**：物理像素对齐网格、标准星位、两遍式棋子与投影绘制、高对比度最后一手标记。
- **无跳动坐标显示**：支持四边 GTP 坐标（自动跳过 `I`），采用固定 1.30 格留白，切换坐标显隐时盘面尺寸与位置保持稳定。
- **直观落子与分支写入**：悬停显示合法半透明虚影或禁手红叉，底栏实时提示禁手原因与停一手；支持 9x9、13x13、19x19 预设棋盘切换。
- **响应式深色界面**：宽屏下采用「左棋盘 + 右可拖拽侧栏」，窄屏/竖屏自动切换为「上棋盘 + 下双列面板」；内置跨平台系统中文字体回退探测。

### KataGo 实时异步分析
- **线程完全隔离**：`eframe`/`egui` 运行在主线程，`tokio` 运行时托管在独立后台线程，通过显式双向 Channel（`EngineCommand` / `EngineEvent`）与唤醒回调驱动重绘。
- **快速翻谱防抖与防串位**：内置 80 ms 翻谱防抖、待发/在途同请求去重、切点抢占取消（`terminate`），并结合单调 `RequestId`、`(tree_generation, node_revision)` 打包水位与流式 `visits` 回退过滤，避免旧局面结果串写。
- **热驻留与安全回收**：懒启动引擎，暂停分析时仅取消在途查询以保持进程热驻留；支持异步停止进程，应用退出时同步清理子进程（同时启用 `kill_on_drop(true)` 与独立 `stderr` 消费防死锁）。
- **节点级缓存**：分析结果独立缓存在 UI 层（`HashMap<NodeId, CachedAnalysis>`），回翻已分析节点即时展示。

### 复盘可视化视图
- **选点叠加与变化图预览**：在棋盘上绘制候选选点圆圈与目差损失标注（KaTrain 风格分档配色）；鼠标悬停选点可隐藏其余圆圈并直接预览带编号的主要变化图（PV），左键即可落子。
- **胜率 / 目差双轴折线图**：基于 `egui_plot` 绘制，中线严格对齐黑胜率 50% 与 0 目，目差轴自动匹配对称量程；未分析区间以虚线桥接，支持点击跳手、单双曲线切换及全局 **黑 / 白视角** 联动。
- **恶手分级与快跳**：按失目统一划分为 **缓手**（$\ge 2.2$ 目）、**问题手**（$\ge 3.2$ 目）与 **恶手**（$\ge 4.8$ 目），在折线图与分支树上同步着色标记，支持标题栏按钮在恶手间快速跳转。
- **交互式变化图分支树**：采用迭代式紧凑主脊排布算法（可流畅承载 300+ 层嵌套与数千节点），配合视口裁剪与 $O(1)$ 网格命中反算；支持 45 度倒角连线、当前路径高亮、注释/分析角标点、点击跨分支跳转与一键「定位」。

### SGF 棋谱读写
- **手写解析与导出**：支持嵌套括号分支、多值属性（`AB`/`AW`）、转义字符、注释（`C`）、常见头信息（`SZ`/`KM`/`HA`/`RU`/`PB`/`PW`/`RE`/`AP`/`PL`）及贴目规范化（缺失默认 `6.5`，兼容如 `375` 换算为 `7.5`）。已通过 133 份真实棋谱（77,283 节点）批量往返回归验证。
- **便捷打开与安全保存**：支持系统原生文件对话框（`rfd`）、窗口拖放 `.sgf` 文件以及命令行参数直接启动打开；采用短名临时文件原子写入，支持未保存更改确认弹窗、标题栏 `*` 脏标记与可滚动只读节点注释展示。

---

## 快速开始

### 1. 前置要求
- **Rust 工具链**：支持 Rust **Edition 2024**。
- **KataGo 引擎**（仅 AI 分析功能需要，纯摆谱/看谱可不配置）：
  - `katago` 可执行文件（支持 `analysis` 子命令）
  - 神经网络权重文件（如 `.bin.gz`）
  - Analysis 配置文件（如 `analysis.cfg`）
- **Linux 系统依赖**（构建 `eframe` / `rfd` 需要）：
  ```bash
  # Debian / Ubuntu 示例
  sudo apt install pkg-config libxkbcommon-dev libgtk-3-dev libwayland-dev
  ```

### 2. 编译与运行
```bash
git clone https://github.com/2018shawn/katrain-rs.git
cd katrain-rs

# 启动空盘
cargo run -p katrain-app --release

# 或直接打开指定 SGF 文件
cargo run -p katrain-app --release -- path/to/game.sgf
```

### 3. 配置文件
首次启动若未检测到配置文件，程序会自动在默认路径生成带注释的模板：
- 默认路径：`~/.config/katrain-rs/config.toml`

编辑该文件填入本地 KataGo 路径（启用了 `deny_unknown_fields`，请勿拼错键名）：
```toml
katago_path = "/path/to/katago"
model_path = "/path/to/model.bin.gz"
config_path = "/path/to/analysis.cfg"
default_visits = 500
extra_args = []
```

### 4. 可选环境变量
| 变量名 | 说明 |
| :--- | :--- |
| `KATRAIN_CONFIG` | 覆写默认配置文件路径（适合多权重切换或临时联调） |
| `KATRAIN_FONT_PATH` | 指定自定义中文字体文件路径 |
| `RUST_LOG` | 覆写日志过滤级别（默认 `katrain_app=info,katago_client=info,go_core=info,warn`） |

---

## 快捷键与操作

| 输入 | 行为 |
| :--- | :--- |
| `←` / `→` | 上一手 / 下一手（沿首选分支） |
| `Shift + ←` / `Shift + →` | 快退 / 快进 10 手 |
| `PageUp` / `PageDown` | 快退 / 快进 10 手 |
| `Home` / `End` | 回到开局 / 跳至主线末尾 |
| `↑` / `↓` | 切换上一个 / 下一个同级分支（不循环回绕） |
| 棋盘区滚轮上 / 下 | 上一手 / 下一手（配合 `Shift` 快退/快进 10 手） |
| `Space` | 开始 / 暂停 KataGo 自动分析 |
| `P` | 停一手（Pass） |
| `C` | 显示 / 隐藏棋盘坐标 |
| `Ctrl/Cmd + O` | 打开 SGF 文件（也支持直接拖放到窗口） |
| `Ctrl/Cmd + S` | 保存 SGF 文件 |
| `Ctrl/Cmd + Shift + S` | 另存为 SGF 文件 |

---

## 项目架构

仓库采用 Cargo Workspace 组织，严格隔离纯领域逻辑、异步引擎通信与桌面 GUI（详见根目录 [`AGENTS.md`](AGENTS.md)）：

| Crate | 核心职责 | 主要依赖 |
| :--- | :--- | :--- |
| `crates/go-core` | 扁平棋盘、SGF/GTP 坐标转换、迭代式气与提子计算、自杀/简单劫/让子、规则与贴目规范化、Arena 索引 `GameTree`（`Vec<GameNode>` + `NodeId`）、SGF 词法语法解析与导出、局面重放 | `serde`, `thiserror`（无异步与 I/O 依赖） |
| `crates/katago-client` | KataGo 子进程生命周期管理、Analysis Engine JSON-lines 协议（显式键分派、默认锁定黑方视角）、后台 Tokio 读写循环、双向 Channel 契约、翻谱防抖与抢占调度器 | `go-core`, `tokio`, `serde`, `serde_json`, `thiserror`, `tracing` |
| `crates/katrain-app` | `eframe`/`egui` 响应式窗口、棋盘渲染与落子交互、快捷键与滚轮导航、引擎桥接与缓存、选点与 PV 叠加层、分支树面板、双轴评估折线图、TOML 配置与 SGF 文件对话框 | `go-core`, `katago-client`, `eframe`, `egui`, `egui_plot`, `rfd`, `toml`, `tracing` |

### `katrain-app` 模块概览
```text
crates/katrain-app/src/
├── main.rs              # 入口、日志初始化、配置加载与命令行 SGF 参数
├── app.rs               # 根状态 KatrainApp 与主界面编排
├── config.rs            # TOML 配置读写与默认模板生成
├── logging.rs           # tracing-subscriber 初始化
├── fonts.rs             # 系统中文字体回退探测
├── layout.rs            # 宽屏/紧凑双断点与棋盘等比居中计算
├── board_view.rs        # 棋盘网格、星位、棋子阴影与悬停预览绘制
├── navigation.rs        # 键盘快捷键与滚轮翻谱状态
├── engine.rs            # EngineClient 桥接、事件排空与按节点缓存
├── analysis_overlay.rs  # 候选选点圆圈、失目分档配色与 PV 预览
├── tree_view.rs         # 迭代式分支树布局、裁剪绘制与点击跳转
├── graph_view.rs        # egui_plot 胜率/目差双轴曲线与恶手标记
└── sgf_io.rs            # 系统文件对话框、校验与原子保存
```

---

## 开发与测试

常规验证门禁（无需本地 KataGo）：
```bash
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
```

### 按需执行的集成测试（默认 `#[ignore]`）
- **真实本地 KataGo 联调冒烟测试**：
  ```bash
  KATAGO_BIN=/path/to/katago \
  KATAGO_MODEL=/path/to/model.bin.gz \
  KATAGO_CONFIG=/path/to/analysis.cfg \
  cargo test -p katago-client --test client_smoke -- --ignored --nocapture
  ```
- **外部真实 SGF 棋谱库批量回归测试**（可选 `KATRAIN_SGF_STRICT_VARIATIONS=1` 将脏变化图重放视为失败）：
  ```bash
  KATRAIN_SGF_CORPUS_DIR=/path/to/sgf_dir \
  cargo test -p go-core --test sgf_regression -- --ignored --nocapture
  ```

---

## 当前限制与后续规划

- **已知限制**
  - `AnalyzeRequest::initial_player` 尚未跨 crate 透传，空手顺且由白方先行的固定让子局或显式 `PL` 覆写节点会按 KataGo 默认行棋方评估（日志会给出提示）。
  - SGF 节点的 `AE`（清空交叉点）属性暂未持久化；侧栏节点注释目前为只读展示。
- **计划中特性（Post-MVP）**
  - 领地热力图半透明叠加层（`include_ownership` 已在协议层预留）
  - 节点注释编辑与保存
  - 全谱后台批量分析队列
  - 降智 / 风格陪练 Bot 与恶手教学自动撤回
  - 落子音效与多语言支持（i18n）

---

## 许可证

本项目基于 [MIT License](LICENSE) 开源。

感谢 [KataGo](https://github.com/lightvector/KataGo) 与 [KaTrain](https://github.com/sanderland/katrain) 社区提供的优秀引擎与设计灵感。