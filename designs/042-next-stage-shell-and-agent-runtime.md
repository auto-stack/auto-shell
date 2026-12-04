# 042 — AutoShell 下一阶段架构设计与路线图：对标 Fish/Nushell 与 AI Agent 执行引擎

> **状态**：设计提案（v0.6 → v1.0 战略总览） · 2026-12-04  
> **基线**：基于 PLAN-081/082/084/085/086/087/088 已交付状态，以及 [REVIEW-2026-08-26](../REVIEW-2026-08-26.md)、[TODO](../TODO.md)、[DEBTS](../DEBTS.md) 现状核查。  
> **定位**：确立 AutoShell（`ash`）下一阶段的**“一核双翼”**架构演进路线——以一个跨平台、类型化、线程安全、ACE/AV 驱动的 Rust Shell 内核，同时支撑**人类日常交互终端**（追平并融合 Fish 交互体验与 Nushell 结构化数据能力）与**AI Agent 确定性安全执行引擎**（全面替代 `bash`/`pwsh`）。

---

## 0. 核心战略定位：“一核双翼”架构

AutoShell 不应该在“做给人用的 Shell”和“做给 AI Agent 用的执行器”之间二选一，也不应该把自身改造成内置 LLM 对话循环的臃肿客户端（继续坚持 [roadmap.md](../docs/roadmap.md) 决策 D2：Shell 与 Agent UI 分层）。

相反，两者的底层诉求高度同构——人类需要可读、可组合、低延迟、不坑人的终端；AI Agent 需要确定性、结构化、可审计、不失控、跨平台一致的执行层。两者共享同一内核红利：

```
┌──────────────────────────────────┐   ┌──────────────────────────────────────┐
│      翼 A：人类日常交互终端       │   │     翼 B：AI Agent 确定性执行引擎     │
│  · 实时校验高亮 / 原地 abbr       │   │  · ash agent run/check/describe-tools │
│  · SQLite 结构化历史 / 管道列补全 │   │  · ash agent serve (Stdio JSON-RPC/MCP)│
│  · 一等值类型 & 闭包高阶算子      │   │  · Token-Aware 预算 + Spill-to-File   │
│  · OSC 133 / Kitty 键盘 / 作业组  │   │  · AST 风险分级 / Checkpoint / 后台句柄│
└────────────────┬─────────────────┘   └──────────────────┬───────────────────┘
                 │                                        │
                 └───────────────────┬────────────────────┘
                                     ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│                    共享内核：跨平台类型化执行与安全底座                        │
│  1. ash-core：统一 Tokenizer/AST 诊断 + 18 AtomType + 全懒 LazyNode + 一等值  │
│  2. 安全与隔离：SecurityPolicy 多根白名单 + OS 级沙箱(Landlock/Job/AppContainer)│
│  3. 脚本运行时：ACE/AV 默认执行层 + 编译复用(~9ms) + shell_exec/shell_query    │
│  4. 进程与编码：线程安全 ShellVars + Windows CP936/UTF-8 适配 + 进程树回收    │
└─────────────────────────────────────────────────────────────────────────────┘
```

---

## 1. 当前真实基线核查（截至 PLAN-088）

在规划下一阶段之前，必须如实盘点代码库当前的真实能力与遗留债务，不把文档口号当成已交付功能。

### 1.1 已交付的硬实力

1. **跨平台内建命令与结构化管道**：80+ 内建命令（`ash/auto-shell/src/cmd/commands/`），18 种语义 `AtomType`（`ash-core/src/pipeline/atom.rs`），`LazyNode` 懒求值骨架（11/16 算子已懒化，`ash-core/src/pipeline/lazy.rs`），以及 `>` 管道 DSL（`filter`/`sort`/`select`/`group-by`/`sum`/`avg`/`min`/`max`）。
2. **ACE/AV 脚本运行时与交互复用**：Windows x64 与 Linux x64 已全入口支持显式 `--script-engine av`（PLAN-084/085/086），支持 `>` 五形态结构化互操作（PLAN-082）、跨提交状态携带（`AvSession`）及同会话编译复用缓存（PLAN-088，热路径约 9 ms，冷路径约 124 ms）。
3. **显式单条前台命令结构化结果（PLAN-087）**：`ash --result-json -c <cmd>` 与 AV `shell_exec(cmd)` 共享 `CommandResult v1`（`ash/auto-shell/src/command_result.rs`），并发收集 `stdout`/`stderr`、严格 1 MiB 预算（`MAX_RESULT_BYTES = 1_044_480`）、不回退平台 Shell、取消/超限即回收子进程。
4. **多根可写白名单与机器可解析拒绝（PLAN-081）**：`SecurityPolicy` 支持 `--writable <dir>`（写默认拒绝、读放开）、`--policy-file <json>` 三层合并、以及 `[rule=<id> path=<p>]` 机器可读拒绝段（`ash-core/src/security.rs`）。
5. **现代终端基础**：reedline 行编辑、尾部动态输出租约（PLAN-073~077）、F2 多行脚本浮层（PLAN-070）、3 层声明式补全（6 个内置 spec + `--help` 自动探测 + 历史 fuzzy ghost-text `AshHinter`）。

### 1.2 必须正视的现实债与文档漂移

| 类别 | 代码事实与位置 | 影响 |
|---|---|---|
| **文档“虚构接口”** | `README.md` 与 `docs/for-agents.md` 仍宣传 `ash agent describe-tools / describe-policy / check / run`，但 `ash/ash/src/main.rs` 中**不存在 `agent` 子命令**（仅 `plugin`/`ask`/`-c`/`-s`/脚本/REPL） | 外部 Agent 开发者按文档集成必报错 |
| **God Object 与结构债** | `ash/auto-shell/src/shell.rs` 达 ~6919 行，混合执行引擎、19 个内联 builtin、展开逻辑、脚本调度与作业控制 | 重构与并行开发冲突率高 |
| **三 Workspace 分裂** | 根仓无统一 workspace，`ash-core`、`ash`、`ash-gui/ash-server` 各自维护 `Cargo.lock` 与 `target/` | 依赖多版本共存编译、CI 缓慢 |
| **CI 覆盖缺口** | `.github/workflows/ci.yml` 仅测 `ash-core` 与 `auto-shell`，未覆盖 `ash` bin（含 `ace_script`/`ace_repl`/`command_result`/`ace_reuse`）与 `examples_av`，clippy 设 `continue-on-error: true` | 前端、终端与脚本回归无法在 CI 自动拦截 |
| **Windows 编码与注入隐患** | 全仓多处 `from_utf8_lossy` 硬编码 UTF-8，中文 Windows（CP936/GBK）外部命令输出易乱码；`ash-core/src/cmd/external.rs` 的平台 fallback 路径存在引号/元字符拼接隐患 | 中文环境可用性与外部回退健壮性受损 |
| **全局环境变量线程污染** | `ash-core/src/shell/vars.rs` 中 `set_env`/`unset_env`/`pop_scope` 直接调用进程级 `std::env::set_var` | 多会话并发或 Agent 持久化会话下存在竞争与互相污染风险 |
| **安全边界仅在用户态** | `--writable`/`--sandbox` 路径级检查只约束内建 fs 命令与 Shell 打开的重定向；外部进程（`git`/`cargo`/`python`）无 OS 级路径强制；`ls`/`find`/`du`/`tee` 与插件 `capabilities` 未强制闭环 | 作为不可信命令执行层存在逃逸面（见 [设计 038](038-multi-root-writable-policy.md) §5.5） |
| **数据模型双轨** | `PipelineData` 与 `AtomPipeline` 通过 `pipeline_convert.rs` 桥接并存 | 新命令与流式优化需要维护两套路径 |

---

## 2. 方向一：AutoShell 相对于 Fish / Nushell 的差距全景

### 2.1 总览对比矩阵

| 维度 | Fish | Nushell | AutoShell 当前（PLAN-088） | 差距定性 |
|---|---|---|---|---|
| **实时语法高亮校验** | ✅ 查 PATH/函数/alias、有效路径下划线、引号/括号错配标红 | ✅ 完整 AST 语义高亮 + 语法错误实时标红 | 🟡 `AshHighlighter` 硬编码内建表，未知命令一律涂绿、不查 PATH/路径 | **明显落后** |
| **缩写（`abbr`）** | ✅ Space/Enter 原地展开、光标定位、正则/位置/函数缩写 | ❌ 无原生 `abbr` | 🟡 仅回车提交后在 `repl.rs:1311` 展开，无法编辑前预览 | **交互落后** |
| **终端协议与多行编辑** | ✅ OSC 133、Kitty 键盘、Bracketed Paste、原生多行编辑 | ✅ reedline 原生多行 + 现代终端支持 | 🟡 多行外包给 F2 浮层；缺 OSC 133 / Kitty / Bracketed Paste | **协议落后** |
| **历史系统** | ✅ 隐私模式、多会话合并、`Alt+Up` 参数拾取 | ✅ `SqliteBackedHistory`（cwd/退出码/耗时/会话）可管道查询 | 🟡 纯文本 `FileBackedHistory` + fuzzy hinter | **结构化落后** |
| **补全生态与列感知** | ✅ 1000+ 社区补全、函数式动态补全 | ✅ 外部补全协议（Carapace/Fish）+ 记录字段补全 | 🟡 6 个内置 spec + `--help` 探测；缺外部协议与 `.field` 补全 | **生态与感知落后** |
| **值类型与管道算子** | ❌ 纯文本流 | ✅ `Filesize`/`Duration`/`DateTime`/闭包/`par-each`/`join`/`parse` | 🟡 18 `AtomType` + 基础 DSL；缺一等单位类型、闭包算子、`parse` | **表达力落后** |
| **环境与作用域** | ✅ Universal Variables 跨会话实时同步 | ✅ `overlay use/hide`、`ENV_CONVERSIONS`、作用域环境表 | 🟡 `with env()` 作用域栈，无 Universal 变量与 `overlay` | **中度落后** |
| **作业控制与流分离** | ✅ 完整 `setpgid`/`tcsetpgrp`/`Ctrl+Z`/`disown`/`wait` | ✅ 完整作业控制 + `o+e|`/`e|`/`complete` | 🟡 `job.rs` 有基础 `fg`/`bg`，缺进程组、`Ctrl+Z`、`PIPESTATUS`、流分离 | **中度落后** |
| **脚本与 Shell 统一性** | ✅ 统一脚本语法 | ✅ 单世界语言，自定义命令原生接入结构化管道 | 🟡 Shell 命令与 AutoLang/AV 双世界，需过桥互操作（PLAN-082/087） | **路线不同但需减摩** |

### 2.2 八大维度详细拆解

#### 2.2.1 交互编辑与即时反馈（对标 Fish）
1. **语义校验高亮**：`ash/ash/src/frontend/term/highlight.rs` 的 `AshHighlighter` 当前仅用静态 `HashSet` 区分内建与外部命令，既不检查命令是否在 `PATH`/alias/Auto 函数中真实存在（错误命令仍显示绿色），也不检查路径参数是否存在并加下划线，更不会在输入未闭合引号时标红预警。
2. **原地缩写（Inline `abbr`）**：`ash/ash/src/frontend/repl.rs:1311` 在用户按下 Enter 准备执行时才替换 `abbr`，用户无法在按下 Space 时看到展开后的完整命令并继续修改参数，也缺少 Fish 的正则匹配（`--regex`）、任意位置匹配（`--position anywhere`）与光标占位符。
3. **现代终端协议**：缺少 **OSC 133**（Shell Integration 语义提示符/命令块/退出码标记，影响 WezTerm/Ghostty/VS Code/Windows Terminal 的跳转与复制）、**Kitty Keyboard Protocol**（区分 `Ctrl+Enter`/`Shift+Enter` 等组合键）与 **Bracketed Paste**（粘贴多行脚本时不误触发逐行执行）。
4. **结构化历史**：`FileBackedHistory` 只存命令行文本，无法像 Nushell 的 `SqliteBackedHistory` 那样记录 `cwd`、`exit_status`、`duration_ms`、`hostname`、`session_id`，也无法执行 `history | filter .exit_code != 0`；同时缺少 Fish 的 `--private` 隐私会话模式与 `Alt+Up` 逐词拾取历史参数。

#### 2.2.2 补全生态与结构化字段感知（对标 Fish & Nushell）
1. **外部补全生态**：AutoShell 目前内置 6 个 spec（`git`/`cargo`/`docker`/`npm`/`ssh`/`env`）和 `--help` 启发式解析，覆盖率远低于 Fish（1000+ 工具）和 Nushell（通过外部 completer 协议直接接入 `carapace-bin` / `fish` / `inshellisense`）。
2. **管道上游字段名补全（高价值缺口）**：AutoShell 已有 18 种 `AtomType` 和 `AshFileEntry`/`AshProcessEntry` 等已知 schema，但在用户输入 `ls | filter .` 或 `ps | select ` 时，补全引擎尚未读取上游命令的输出 schema 来自动提示 `.name`/`.size`/`.cpu_usage` 等字段名。

#### 2.2.3 结构化数据管道与值类型系统（对标 Nushell）
1. **一等值类型与单位**：`AshFileEntry.size` 目前是裸 `i64`（`ash-core/src/data/types.rs`），Shell 变量（`ShellVars`）仅支持 `String`。缺少 `Filesize`（支持 `10mb`、`1.5gib` 比较与自动格式化）、`Duration`（`500ms`、`2hr`）、`DateTime`（时区与加减算术）、`Binary`（十六进制预览与字节切片）、`Range`（`1..10`）、`Glob`、`CellPath`（嵌套路径）、一等 `Closure` 与结构化 `Error`。
2. **高阶管道算子表达力**：
   - `each`（`ash/auto-shell/src/cmd/commands/each.rs`）目前只能传入一个字段名抽取列，不支持闭包 `{ |row| ... }`；
   - `where`（`ash/auto-shell/src/cmd/commands/where.rs`）目前仅接受 3 个位置参数且数值比较仅支持 `i32`；
   - `operators.rs` 缺少正则 `=~`/`!~`、`in`/`not-in`、计算列（`insert`/`update` 表达式）、以及 `par-each`（并行迭代）、`join`、`merge`、`flatten`、`transpose`、`rename`、`reject`、`upsert`、`reduce`、`window`、`chunks`、`explore`（交互式终端表格浏览器）。
3. **文本→结构化桥接工具链**：缺少 Nushell 极高频的 `detect columns`（自动识别 `docker ps`/`kubectl get` 等对齐文本为表）、`parse "{user}@{host}:{path}"`（模板与正则命名捕获）、`split column`、`url parse`、`path parse/relative-to`、`from ssv/ini`。
4. **全懒求值与大文件流式**：`ash-core/src/pipeline/lazy.rs` 中 `FilterAll`/`FilterAny`/`Map`/`SkipBack`/`Reverse` 五个算子仍会触发中途 `collect()`；`cat`/`grep`/`sort` 等 17 个内建命令仍使用 `read_to_string()` 全量读入内存。

#### 2.2.4 变量、作用域与环境管理
- 缺少 Fish 式的 **Universal Variables**（在一个终端修改主题/别名/路径配置后，所有已打开终端毫秒级同步）。
- 缺少 Nushell 式的 **`overlay use` / `overlay hide`**（进入项目目录或激活 virtualenv/conda/nix 环境后，可一键干净卸载，不污染全局 `PATH` 与环境变量）。
- 缺少 **`ENV_CONVERSIONS`**（把 `PATH`/`PATHEXT` 等字符串自动按平台分隔符双向映射为结构化 `List<Path>`）。

#### 2.2.5 作业控制、流分离与解析器健壮性
- **作业控制**：`ash/auto-shell/src/job.rs` 已有基础 `jobs`/`fg`/`bg`，但缺少 Unix 进程组（`setpgid`/`tcsetpgrp`）与 Windows Job Object 统一抽象、REPL 实时 `Ctrl+Z` 挂起前台进程、`disown`、`wait`、`$PIPESTATUS`（管道各段退出码数组）以及后台任务完成时的提示符异步通知。
- **流分离**：交互管道缺乏 Nushell 式的 `e|`（管道 stderr）、`o+e|`（合并流）与 `complete`（捕获完整 `{stdout, stderr, exit_code}` 记录）。
- **解析器一致性**：当前存在 `ash-core/src/parser/lexer.rs` 与 `ash-core/src/cmd/external.rs::parse_command` 两套 tokenizer，且解析器“永不报错”（未闭合引号静默吞到 EOF），导致输入失误时静默产生错误 argv。

#### 2.2.6 双世界语法摩擦与插件/分发
- **双世界摩擦**：AutoShell 采用“交互命令 + AutoLang/AV 脚本”双世界。在 AV 脚本方言中，动态记录仍不支持 `.len()` 或直接 `print`（`docs/specs/script-runtime.md` §6），且用户用 `def` 定义的自定义函数尚不能像 Nushell `def` 那样声明输入输出类型、接收管道流并自动生成 `--help` 与 Tab 补全。
- **插件与分发**：当前仅支持 `.ash` 脚本插件，无跨语言协议插件（如 Nushell 的 msgpack/json stdin-stdout 插件）；插件 `capabilities` 声明仅打印警告未强制执行；跨仓路径依赖（`../auto-lang`、`../auto-ai`）尚未解耦，阻碍单命令 `cargo install` / Homebrew / Scoop / Winget 分发。

---

## 3. 方向二：作为 AI Agent 的命令执行层（替代 `bash`/`pwsh`）

### 3.1 为什么 `bash` / `pwsh` 不适合作为 AI Agent 的工具

主流 Coding Agent（Claude Code、Codex、Cursor、auto-ai）长期依赖 `bash` 或 `pwsh` 作为唯一命令工具，存在六大结构性痛点：

1. **无边界文本流与 Token 黑洞**：`cargo test` 或 `find` 动辄输出数万行 ANSI 进度条或日志，要么撑爆上下文窗口，要么被外层粗糙截断导致关键报错丢失。
2. **跨平台语法与编码分裂**：同一任务在 Linux/macOS 用 `bash`（UTF-8），在 Windows 用 `pwsh`/`cmd`（CP936/GBK 乱码、引号转义地狱），Agent 必须为同一意图维护多套命令模板并频繁试错。
3. **短进程无状态 vs 长 PTY 脆弱性两难**：每次 `bash -c` 启动新进程会丢失 `cd`/环境变量/虚拟环境状态；改用长驻 PTY 又必须靠正则匹配提示符、处理回显与 ANSI 控制码，极易解析错位或死锁。
4. **黑名单式“假安全”**：外层 Agent 靠正则拦截 `rm -rf /`，极易被变量拼接、子 shell、`base64` 或别名绕过，且无法在内核层阻止外部命令越界写盘。
5. **交互卡死与孤儿进程树**：遇到 `git` 密码提示、`less` 分页器、`npm` 交互确认时整个工具挂死直到超时；超时 kill 父进程后，子孙进程常变成孤儿继续占用端口或文件锁。
6. **高轮次消耗与副作用盲区**：Agent 检查多个文件、跑测试再解析结果需要反复多轮 Tool Call；且命令执行完后，Agent 无法直接得知它创建/修改/删除了哪些文件，也无法原子回滚。

### 3.2 替代 `bash`/`pwsh` 必须实现的 10 项核心能力

AutoShell 已具备 `SecurityPolicy`（PLAN-081）、`CommandResult v1`（PLAN-087）与 `ACE/AV` 编译复用（PLAN-088）三大基石。在此基础上，全面替代 `bash`/`pwsh` 需要补齐以下 10 项能力：

#### 能力 1：统一 `ash agent` CLI 子命令族 & 结构化信封 v2
把文档中承诺但缺失的 `ash agent` 正式落地，并将 PLAN-087 的单条命令结果扩展到管道、链式与脚本：
- `ash agent describe-tools [--format mcp|compact]`：从 `CommandRegistry` 真实导出全部内建命令与插件工具的 JSON Schema（不再硬编码数量）。
- `ash agent describe-policy`：返回脱敏的能力位摘要（沿用 `PolicySummary`）。
- `ash agent check "<cmd>"`：AST 级静态预检，不执行任何副作用（见能力 4）。
- `ash agent run "<cmd>"`：返回**结构化信封 v2**：
  ```json
  {
    "schema_version": "2",
    "outcome": "exited | denied | not_found | timed_out | idle_timed_out | cancelled | invalid_input | failed",
    "exit_code": 0,
    "pipe_statuses": [0, 0],
    "stdout": "...",
    "stderr": "...",
    "structured": {
      "atom_type": "FileList",
      "schema": [{"name": "str"}, {"size": "filesize"}, {"type": "str"}],
      "total_rows": 142,
      "data": [{"name": "Cargo.toml", "size": 1024, "type": "file"}],
      "truncated": true
    },
    "output_handle": {
      "output_id": "out_01J...",
      "total_bytes": 2480120,
      "total_lines": 18420,
      "preview_head": "...",
      "preview_tail": "..."
    },
    "denial": { "rule_id": "writable-outside", "path": "/etc/hosts", "remediation": "..." },
    "side_effects": { "created": [], "modified": [], "deleted": [] },
    "timing": { "wall_ms": 42 }
  }
  ```
- `ash agent read-output <output_id> --offset <line> --limit <n> [--grep <pat>]`：按需分页读取溢出的长输出。

#### 能力 2：持久化有状态 Agent 会话守护进程与 MCP Server（`ash agent serve`）
解决“短进程丢状态 vs PTY 解析脆弱”的两难：
- **协议**：通过 `stdin`/`stdout` 提供 **JSON-RPC 2.0** 服务，原生支持 **MCP（Model Context Protocol）** 的 `tools/list`、`tools/call`（可直接接入 Claude Code、Cursor、Codex、auto-ai）。
- **状态持久**：会话内持久保持 `cwd`、非敏感 `env`、`overlay`、alias、后台作业表，以及 **AV 会话状态与 `PreparedSessionCache`（~9 ms 热复用）**。
- **零 PTY 脆弱性**：每次请求与响应均有严格 JSON 帧边界，彻底告别提示符正则匹配与命令行回显污染。

#### 能力 3：Token-Aware 输出预算与 Spill-to-File 分页句柄
替代 PLAN-087 超 1 MiB 即强杀子进程的粗暴策略：
- **智能预算**：支持 `--max-output-bytes`（默认如 32 KiB）与 `--max-lines`（默认如 200 行）。超出预算时**不杀进程**，而是将完整输出流式落盘至会话临时目录，向 Agent 返回 `output_id` + 头尾摘要 + 高信噪比错误行提取（如 `error:`/`FAILED`/`panic`），由 Agent 按需调用 `read-output` 检索。
- **结构化优先**：当管道输出为 `Atom` 表/记录时，优先返回 `schema + total_rows + 前 N 行样本`，避免用文本表格边框浪费 Token。
- **输出清洗**：默认剥离 ANSI 转义序列与 `\r` 覆盖式进度条噪音；遇到二进制字节流时自动转为 `{ "binary": true, "bytes": N, "sha256": "..." }` 摘要，不破坏 JSON 与模型上下文；Windows 外部命令输出按控制台代码页自动转码为 UTF-8。

#### 能力 4：AST 级静态预检与风险分级（`ash agent check`）
取代基于字符串黑名单的 `DANGER_PATTERNS`：
- 解析完整命令、管道、重定向及 AV 脚本的 AST，结合当前 `SecurityPolicy` 一次返回：
  - `decision`: `allow` / `needs_approval` / `deny`
  - `risk_level`: `read` / `write` / `exec` / `network` / `destructive`
  - `touched_paths`: 静态可推断的读写目标路径列表
  - `commands`: 涉及的内建与外部命令清单
  - `remediation`: 若被拒绝，给出机器可读的修正建议（如“目标不在 `--writable` 范围内，请改写到 `/project` 或请求会话审批”）。
- 外层 Agent（如 `auto-ai`）可据此自动放行只读命令、对 `write`/`network` 弹出精确审批卡，对 `deny` 直接自愈改写命令。

#### 能力 5：OS 级内核沙箱（落地 `designs/038` R5）
把安全边界从“用户态提醒”升级为“内核级强制”，彻底封堵外部进程逃逸：
- **Linux**：子进程 `pre_exec` 注入 **Landlock** 文件系统规则（全局/白名单只读 + `writable_roots` 可写）+ 可选网络隔离（`seccomp`/netns 落实 `--no-network`）+ `setrlimit` 限制内存/文件大小/子进程数。
- **Windows**：为每次外部执行创建 **Job Object**（绑定 `KILL_ON_JOB_CLOSE` 确保进程树彻底回收 + 内存/CPU 限额）；直调 `CreateProcess` 传参（仅在明确需要 Shell 特性时才受控进入平台解释器，消除 PowerShell 中转注入）；推进 **Restricted Token / AppContainer** 落实路径级写隔离。
- **macOS**：支持 **Seatbelt（`sandbox-exec`）** + `rlimit`。
- **内建命令补齐**：将 `ls`/`find`/`du`/`tee` 与插件 `capabilities` 全部纳入 `SecurityPolicy` 路径与权限强制检查。

#### 能力 6：非交互防卡死保障（Anti-Hang Guarantees）
确保 Agent 调用永远不会因等待人工输入而无限挂起：
- 默认配置 `stdin = Stdio::null()`（仅在显式提供 `stdin_data` 时写入并立即关闭管道）。
- 自动注入非交互环境变量：`CI=1`、`TERM=dumb`、`NO_COLOR=1`、`PAGER=cat`、`GIT_PAGER=cat`、`GIT_TERMINAL_PROMPT=0`、`DEBIAN_FRONTEND=noninteractive`、`PIP_NO_INPUT=1`。
- **双超时机制**：硬墙钟超时（`--timeout-ms`）+ 无输出空闲超时（`--idle-timeout-ms`，专门捕获挂起等待输入的进程），超时后强杀**整个进程树**并返回 `outcome: "timed_out"` 或 `"idle_timed_out"`（附带已收集到的部分输出）。

#### 能力 7：凭据隔离与输出脱敏（Secret Hygiene）
防止 Agent 在调试环境或打印日志时意外将宿主机密钥上传至云端 LLM：
- **最小环境白名单**：Agent 模式下默认仅透传安全基础环境变量（`PATH`/`HOME`/`TEMP`/`LANG` 等），隔离宿主机 `*_API_KEY`/`*_TOKEN`/`*_SECRET`/`AWS_*` 等敏感变量，仅通过显式 `--pass-env` 放行。
- **输出与审计脱敏**：`stdout`、`stderr` 与 `audit.jsonl` 在返回/落盘前经过轻量正则脱敏器，将常见凭据格式（如 `sk-...`、`ghp_...`、`AKIA...`、`Bearer ...`）替换为 `[REDACTED:<kind>]`。

#### 能力 8：一等后台作业句柄（Managed Background Jobs）
AI 启动 dev server、watch 编译或长测试时，不再靠 `nohup ... > log & sleep 2` 盲猜：
- `job_start <cmd>` → 返回 `job_id` 与 `pid`；
- `job_status <job_id>` → 运行态、退出码、累计输出行数/字节数；
- `job_tail <job_id> --cursor <n>` → 增量游标读取新输出，不重复消耗 Token；
- `job_wait <job_id> --until-pattern "Listening on" --timeout-ms 15000` → 确定性等待服务就绪；
- `job_send <job_id> <text>` / `job_kill <job_id>` → 交互投递与整树回收。

#### 能力 9：副作用追踪与可回滚检查点（Transactional Shell）
让 Agent 的试错可观测、可撤销：
- **副作用清单**：结合 AST 预判与执行前后受控目录的轻量状态比对（或 Git index/working tree diff），在信封中返回 `side_effects: { created, modified, deleted }`。
- **检查点原语**：提供 `ash agent checkpoint create / diff / restore`（Git 仓库内利用 `git write-tree` 等临时对象实现毫秒级零污染快照，不干扰用户真实 `git status`；非 Git 沙盒目录利用增量副本/硬链接），支撑外层 Agent 实现类似 [roadmap.md](../docs/roadmap.md) MS4 的 `checkpoint` 回滚语义。

#### 能力 10：AV 沙箱批处理（Code-as-Tool）+ 跨平台原子工具箱
发挥 AutoShell **独一无二的结构化脚本引擎优势**，在轮次与 Token 上碾压 `bash`/`pwsh`：
- **AV Code-as-Tool**：Agent 可单轮提交一段带指令步数预算（`InstrSteps`）和 `SecurityPolicy` 约束的 AV 脚本，利用 `shell_query`、`shell_exec` 与结构化循环在本地一次完成“搜索 → 过滤 → 校验 → 聚合”，仅把最终精简 JSON 返回给模型，实测场景下可替代 3~5 轮 `bash` 往返，同时享受 ~9 ms 编译复用。
- **三平台一致的 Agent 原子工具箱**：在现有 `ls`/`find`/`grep`/`show` 基础上，补齐 `.gitignore` 感知的高速代码搜索、`tree`（带深度与 Token 预算控制）、行范围精确读取（`show --lines 100..200`）与结构化 `patch` 编辑原语，消除 Windows/Linux 上 `rg`/`fd`/`sed`/`awk` 缺失或参数不一致的问题。

---

## 4. 分阶段实施路线图（Phase 0 → Phase 4）

> **编号约定**：以下计划号（`PLAN-089` ~ `PLAN-098`）为基于当前 [NEXT.md](../docs/plans/NEXT.md)（下一可用编号 `089`）规划的**候选计划序列**，实际立项时按 `NEXT.md` 顺延登记并在独立 `.worktrees/plan-NNN` 中实施。

| 阶段 | 主题 | 目标翼 | 候选 Plan | 核心交付物 | 前置依赖 | 验收里程碑 |
|---|---|---|---|---|---|---|
| **Phase 0** | 基线收口与工程止血 | 共享内核 | 候选 `089`、`090` | 文档止血、CI 全量化、CP936 编码、fallback 引号修复；根 workspace 合并、`shell.rs` 拆分、线程安全 `ShellVars`、分域错误、统一 tokenizer；协同上游 PLAN-986/987（AV 默认切换与 AutoVM 退役） | 无（立即可启动） | `cargo test --workspace` 全绿入 CI；中文 Windows 外部命令无乱码；`shell.rs` 职责解耦 |
| **Phase 1** | AI Agent 执行层 MVP | **翼 B（Agent）** | 候选 `091`、`092` | `ash agent` CLI 子命令族 + 信封 v2 + Spill-to-File 分页 + 双超时/防卡死/脱敏 + AST `check`；`ash agent serve`（Stdio JSON-RPC / MCP Server）+ 持久化会话 + 后台作业句柄 + 对接 `auto-ai` | Phase 0 | `auto-ai`/Claude Code 可通过 `ash agent` 或 MCP 零适配替代 `bash`/`pwsh` |
| **Phase 2** | 交互体验追平 Fish | **翼 A（人类）** | 候选 `093`、`094` | 实时 PATH/路径/引号校验高亮、原地 `abbr`、OSC 133、Kitty 键盘、Bracketed Paste；SQLite 结构化历史、Carapace/外部补全协议、管道 `AtomType` 字段名补全 | Phase 0 | `ls \| filter .<Tab>` 自动补全字段；Fish 核心日常交互手感全面齐平 |
| **Phase 3** | 结构化引擎追平 Nushell | **翼 A（人类）** | 候选 `095`、`096` | 一等值类型（`Filesize`/`Duration`/`DateTime`/闭包）、闭包 `where`/`each`/`par-each`、`join`/`parse`/`detect columns`/`e\|`/`complete`、拆除 `PipelineData` 桥、全懒/大文件流式；`overlay`、Universal 变量、Unix 进程组与真正 `Ctrl+Z`/`PIPESTATUS` | Phase 0、Phase 2（部分可并行） | 全部算子纯懒+流式运行；用户 `def` 自定义结构化命令与 `overlay` 日常可用 |
| **Phase 4** | 纵深安全与生态发布 | **双翼合流** | 候选 `097`、`098` | Linux Landlock + Windows Job Object/AppContainer + macOS Seatbelt OS 级沙箱 + 插件能力强制；Checkpoint 副作用回滚 + Agent 原子工具箱 + AV Code-as-Tool 收尾 + `explore` + 独立分发（`cargo install`/Homebrew/Scoop/Winget） | Phase 1、Phase 3 | 不可信命令无法在 OS 层越界写盘；单命令安装并作为独立产品发布 v1.0 |

### 各阶段关键动作拆解

- **Phase 0（基线收口与工程止血）**：
  - **候选 PLAN-089（止血与编码/CI 修复）**：修正 `README.md`/`docs/for-agents.md` 虚构接口描述；将 `ash` bin 测试与 `examples_av`/`parity` 纳入 `.github/workflows/ci.yml`，clippy/rustfmt 转为硬门槛；引入控制台代码页探测与 `encoding_rs` 修复 Windows CP936/GBK 乱码；修复 `external.rs` fallback 引号注入。
  - **候选 PLAN-090（内核重构与线程安全）**：合并根目录 Cargo workspace，统一 `Cargo.lock` 与 `target/`；拆分 `shell.rs`（19 个内联 builtin 迁入 `CommandRegistry`，展开逻辑与作业控制独立成模块）；重构 `ShellVars` 为“会话私有环境表 + spawn 时显式 `cmd.envs()` 注入”，彻底消除 `std::env::set_var` 全局竞争；统一 `lexer.rs` 与 `external.rs::parse_command` 为单一诊断型 tokenizer；引入 `thiserror` 分域错误枚举。
  - **上游协同**：配合 `auto-lang` PLAN-986/987 完成全平台 AV 默认切换与 AutoVM 退役，进一步瘦身二进制与编译闭环。

- **Phase 1（AI Agent 执行层 MVP — 最高 ROI）**：
  - **候选 PLAN-091（`ash agent` CLI & 防卡死/预算/脱敏）**：实现 `ash agent describe-tools / describe-policy / check / run / read-output`，落地信封 v2、Spill-to-File 溢出分页、双超时 + 进程树回收、`stdin = null` + 非交互 env 注入、以及输出/审计密钥脱敏。
  - **候选 PLAN-092（`ash agent serve` MCP/JSON-RPC 持久化服务 & 作业句柄）**：实现长驻 Stdio JSON-RPC 2.0 / MCP Server，跨调用保持 `cwd`/env/`overlay`/AV 编译缓存；实现一等后台作业句柄（`job_start`/`job_tail`/`job_wait`/`job_kill`）；打通与 `auto-ai`（`shell_exec.rs`）的新一代契约对接。

- **Phase 2（交互体验追平 Fish）**：
  - **候选 PLAN-093（Fish 级实时交互与现代终端协议）**：升级 `AshHighlighter`（异步缓存 PATH 查验、有效路径下划线、未闭合引号标红）；实现 Space/Enter 原地 `abbr`（含位置/正则/光标）；接入 OSC 133、Kitty 键盘协议与 Bracketed Paste。
  - **候选 PLAN-094（SQLite 历史与生态补全）**：落地 `SqliteBackedHistory`（支持结构化查询与 `--private` 隐私模式）；实现外部补全协议接入 `carapace`/`fish`；利用 `AtomType` schema 实现管道下游 `.field` 自动补全。

- **Phase 3（结构化引擎追平 Nushell）**：
  - **候选 PLAN-095（一等类型、闭包算子与全懒流式）**：引入 `Filesize`/`Duration`/`DateTime`/`Binary`/闭包类型；升级 `where`/`each` 支持闭包与全数值/正则运算，新增 `par-each`/`join`/`parse`/`detect columns`/`e|`/`complete`；限期拆除 `PipelineData` 桥接层；补齐 `LazyNode` 剩余 5 算子并实现大文件分块流式读取。
  - **候选 PLAN-096（环境覆盖层、通用变量与完整作业控制）**：实现 `overlay use/hide` 与 `ENV_CONVERSIONS`；实现基于文件锁/通知的跨会话 Universal 变量；补齐 Unix 进程组（`setpgid`/`tcsetpgrp`）、`Ctrl+Z` 实时挂起、`disown`、`wait` 与 `$PIPESTATUS`。

- **Phase 4（纵深安全与生态发布）**：
  - **候选 PLAN-097（OS 级内核沙箱与插件权限强制）**：落地 Linux Landlock、Windows Job Object + Restricted Token/AppContainer（直调 `CreateProcess`）、macOS Seatbelt；补齐 `ls`/`find`/`du`/`tee` 路径检查与插件 `capabilities` 强制门禁。
  - **候选 PLAN-098（事务检查点、原子工具箱与 v1.0 分发）**：实现 `checkpoint create/diff/restore` 副作用回滚、`.gitignore` 感知代码搜索/`tree`/行范围 `show`/`patch` 原子工具、AV Code-as-Tool 最佳实践与交互式 `explore`；解耦跨仓 path 依赖，发布 `cargo install`、Homebrew、Scoop、Winget 安装包。

---

## 5. 关键架构决策与取舍（Non-Goals & Trade-offs）

1. **为什么不做内置全能 LLM Agent，而是坚持“一核双翼”？**  
   沿用 [roadmap.md](../docs/roadmap.md) D2：交互式 Agent UI（全屏 Block 流式布局、多轮规划、人工审批界面）属于 `AutoCoder` / `auto-ai` / Claude Code 等上层编排器。AutoShell 把“结构化执行、安全沙箱、持久化会话、低 Token 输出”做到极致，才能被整个 AI 生态作为标准基础设施复用。
2. **为什么优先 Phase 0 + Phase 1，再做 Phase 2/3？**  
   在 AI Agent 执行层赛道上，`bash` 和 `pwsh` 存在结构性缺陷，目前没有跨平台、原生结构化且带 OS 沙箱的替代品，差异化护城河最大，且能立刻被 `auto-ai` 消费验证。Fish/Nushell 的交互与算子追平同样重要，但应在内核重构（Phase 0）和 Agent MVP（Phase 1）稳固后推进，避免在 `shell.rs` 上继续堆叠复杂度。
3. **为什么不引入 Polars / Apache Arrow 重依赖？**  
   Shell 的核心指标是冷启动速度（< 15 ms）与二进制体积。对于终端日常数据集，完成 `LazyNode` 全算子懒化与内建命令流式分块即可满足需求，无需承担 Arrow 的编译与体积代价。
4. **为什么通过外部补全协议追平生态，而不是手写 1000 个补全脚本？**  
   维护上千个第三方 CLI 的补全规则人力成本极高。保留 AutoShell 自有的 `--help` 自动探测与 `AtomType` 字段补全优势，同时通过标准外部 completer 协议直接复用 `carapace-bin` / `fish` 社区成果，是性价比最高的路径。
