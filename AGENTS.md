# AGENTS.md

本项目是使用 **Rust + egui** 重写的 KaTrain 桌面围棋复盘前端，底层复用原生 C++ 引擎 **KataGo (Analysis Engine)**。
所有 AI 编程代理在修改任何代码前，必须先遵守本文件约束。

---

## 1. Workspace 架构与依赖边界

仓库严格划分为三个 crate，禁止跨层循环依赖或将逻辑塞错位置：

| Crate | 职责 | 允许的依赖范围 | 禁止事项 |
| :--- | :--- | :--- | :--- |
| `go-core` | 棋盘状态、落子规则（气/提子/自杀/劫）、贴目与规则规范化、Arena 索引 SGF 树、SGF 词法语法解析与序列化 | 仅纯 Rust 及轻量基础库（如 `thiserror`、`serde`） | 禁止引入 `tokio`、`egui`、`eframe`、文件对话框或任何 I/O / 异步运行时依赖 |
| `katago-client` | KataGo 子进程生命周期管理、Analysis Engine JSON-lines 协议、异步读写循环、查询去重与取消 | `go-core`、`tokio`、`serde`、`serde_json`、`thiserror`、`tracing` | 禁止引入任何 GUI 依赖；禁止在公共 API 中暴露底层进程 stdin/stdout 句柄 |
| `katrain-app` | `eframe`/`egui` 窗口布局、棋盘与分析叠加层绘制、分支树面板、胜率/目差折线图、快捷键、TOML 配置与文件对话框 | `go-core`、`katago-client`、`eframe`、`egui_plot`、`rfd`、`toml`、`tracing` 等 | 禁止在 UI 渲染代码中编写围棋规则计算或直接拼接/解析 KataGo JSON |

### 依赖管理规则
- 所有公共依赖版本统一声明在根目录 `Cargo.toml` 的 `[workspace.dependencies]` 中，子 crate 通过 `{ workspace = true }` 继承。
- **禁止**未经明确要求私自升级主版本、替换选定框架或引入新 crate。若确需新增依赖，先说明理由再改动。

---

## 2. Rust 编码与所有权硬约束

- **SGF 树强制使用 Arena 模式**：所有 `GameNode` 必须集中存储在 `GameTree` 的 `Vec<GameNode>` 中，使用新类型索引 `NodeId(usize)` 表达 `parent: Option<NodeId>` 与 `children: Vec<NodeId>`。
- **严禁智能指针树与复杂生命周期**：
  - 禁止使用 `Rc<RefCell<...>>`、`Weak<RefCell<...>>`、`Arc<Mutex<GameNode>>` 表达树节点关系。
  - 禁止引入自引用结构体或跨模块传播的非必要生命周期参数（`'a`）。
- **优先可读性，允许合理 `.clone()`**：在非棋盘每帧渲染热路径（如构造 KataGo 查询、切换节点、读取配置、更新 UI 面板文本）中，优先使用 owned data 和 `.clone()`，不要为了微小内存开销复杂化借用关系。
- **禁止递归遍历棋盘**：计算连通块、气数和提子必须使用**迭代 BFS/DFS**，防止异常大块导致栈溢出。
- **错误处理**：
  - 库 crate（`go-core`、`katago-client`）使用 `thiserror` 定义清晰的错误枚举。
  - 禁止对外部输入（SGF 文件内容、TOML 配置、KataGo stdout/stderr 行、用户点击坐标）使用 `.unwrap()` 或 `.expect()`；测试代码中允许使用。

---

## 3. 领域逻辑与数据契约

- **棋盘存储与坐标**：
  - 使用一维扁平 `Vec` 存储交叉点状态，支持 9×9、13×13、19×19 及矩形棋盘。
  - SGF 坐标（如 `pd`）与 GTP 坐标（如 `Q16`，注意跳过字母 `I`）互转逻辑统一收口在 `go-core`。
- **规则与贴目规范化**：
  - 规则字符串（`chinese`、`japanese`、`tromp-taylor` 等）统一映射为 KataGo 支持的字段。
  - 缺失或非法 `KM` 默认回退 `6.5`；兼容百分制贴目换算（如 `375` 转为 `7.5`）。
- **SGF 解析与导出**：
  - 必须正确处理嵌套括号分支、多值属性（`AB`/`AW`）、转义字符（`\]` 与 `\\`）以及空节点。
  - 导出后重新解析必须保持树结构与局面一致。
- **胜率/目差视角一致**：所有传递到 UI 的分析数值必须在字段命名或文档注释中明确视角（统一为黑方视角或当前落子方视角），禁止混用导致正负号反转。

---

## 4. `egui` 与 `tokio` 通信规范

- **线程隔离**：`eframe`/`egui` 运行在主线程；`tokio` 异步运行时必须托管在独立后台线程中，禁止在 UI 帧回调（`App::update`）内调用 `block_on`、`std::thread::sleep` 或任何阻塞 I/O。
- **双向 Channel 契约**：UI 与 `katago-client` 仅通过显式枚举消息通信：
  - `EngineCommand`：`AnalyzeNode`、`CancelNode`、`CancelAll`、`Shutdown`。
  - `EngineEvent`：`Ready`、`Update`、`Error`、`Exited`。
- **事件驱动重绘**：
  - 后台线程向通道写入 `EngineEvent` 后，必须主动调用 `ctx.request_repaint()` 唤醒 UI。
  - UI 主线程每帧仅通过 `try_recv()` 循环排空当前待处理事件，并将分析结果按 `NodeId` 写回对应节点；禁止开启无条件的持续轮询重绘。
- **防串位与取消**：
  - 每次提交分析请求必须分配全局单调递增的 `request_id`，并记录 `request_id -> NodeId` 映射。
  - 快速翻谱切换节点时，必须发送 `terminate` / `terminate_all` 或执行防抖（约 80ms）。
  - 收到响应时，若 `request_id` 已过期或对应节点已失效，必须直接丢弃，严禁把旧局面的胜率写到当前节点。
- **子进程安全退出**：
  - 使用 `tokio::process::Command` 启动 KataGo `analysis` 子命令，必须设置 `kill_on_drop(true)`。
  - 必须使用独立异步任务持续消费 `stderr`（避免管道缓冲区满导致子进程死锁），并在应用退出时发送 `Shutdown` 清理进程。

---

## 5. 任务边界与防死循环纪律

- **单次聚焦一个任务**：仅修改当前任务涉及的文件与 crate，禁止顺手大面积重构无关模块或调整无关文件格式。
- **MVP 范围冻结**：除非当前任务明确要求，否则不要提前实现降智/风格陪练 Bot、恶手教学自动撤回、音效、多语言 i18n、领地热力图半透明着色或全谱后台批量队列。
- **3 轮熔断机制**：如果同一处 Rust 借用检查、trait 约束或异步类型报错连续修复 3 次仍未收敛，**立刻停止盲目试错**，说明冲突根因与最小报错片段，请求重新调整接口设计。

---

## 6. 改动后必须执行的验证门禁

每次完成代码修改后，在汇报结果前**必须**按改动范围执行以下检查，并如实贴出通过/失败摘要：

1. **格式检查**：
   ```bash
   cargo fmt --all -- --check
   ```
2. **编译检查**：
   ```bash
   cargo check --workspace
   ```
3. **单元测试（必跑）**：
   - 仅改动单个 crate 时，至少运行对应包测试：
     ```bash
     cargo test -p go-core
     # 或
     cargo test -p katago-client
     ```
   - 涉及跨 crate 接口改动或阶段收尾时，必须运行全工作区测试：
     ```bash
     cargo test --workspace
     ```
4. **静态检查（建议每次提交前执行）**：
   ```bash
   cargo clippy --workspace --all-targets
   ```

### 例外说明
- 需要真实本地 KataGo 二进制和权重文件的集成测试应标记 `#[ignore]`，并在测试注释中写明运行所需的环境变量与命令。
- 禁止在测试未通过、被静默删除断言或跳过编译的情况下宣称任务完成。