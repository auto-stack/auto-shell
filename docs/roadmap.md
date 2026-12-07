# ash RoadMap

**版本**: v0.5 → v1.0
**最后更新**: 2026-12-07
**状态**: 战略路线图（活文档，随进展更新）
**下一阶段总设计**: [设计 042 · 对标 Fish/Nushell 与 AI Agent 执行引擎](../designs/042-next-stage-shell-and-agent-runtime.md)

---

## 愿景

**让 ash 成为 AI Agent 最安全、最可靠、最好解析结果的命令执行工具。**

ash 的独特定位：唯一同时具备 **跨平台 + 结构化输出 + 沙盒安全 + AI-ready** 的 shell。人用着顺手，AI 用着更顺手。

---

## 架构分层（核心决策）

```
┌─────────────────────────────────────┐
│  AutoCoder (AI Agent UI)            │  ← 新建：ratatui 全屏 TUI
│  - Block 流式渲染（类 Claude Code）  │
│  - 侧栏：TODO / Stats / Context     │
│  - 异步：AI 边生成边渲染            │
│  - 审批流 / checkpoint              │
└──────────────┬──────────────────────┘
               │ ash -c "..." --json
               ▼
┌─────────────────────────────────────┐
│  Ash (命令执行引擎 + 纯正 Shell)    │  ← 当前：reedline 行编辑 + 结构化管道
│  - POSIX 命令 + AutoLang 脚本       │
│  - 结构化 Atom 管道（表/记录）      │
│  - 沙盒 / 权限 / 审计               │
│  - 非交互模式（--json 输出）        │
└──────────────┬──────────────────────┘
               │
               ▼
┌─────────────────────────────────────┐
│  OS (跨平台：Windows/macOS/Linux)   │
└─────────────────────────────────────┘
```

### 为什么分层（而非把 ash 改成 Agent）

1. **技术模型冲突**：reedline（行编辑 + 滚动流）和 Block 全屏 TUI（空间布局 + 异步流式）是两种不可调和的 UI 模型。强行混在 ash 里会两头不讨好。
2. **行业先例都是分层**：Claude Code / Codex / Warp 都是"新建 Agent UI 层，调用现有 shell"，没有一个把底层 shell 改造成 Agent。
3. **职责单一**：Ash 专注"可靠执行 + 结构化 + 安全"；AutoCoder 专注"AI 工作流的最佳 TUI"。各自做到极致。
4. **与 RoadMap 契合**：MS1（非交互 + `--json`）正是 AutoCoder 调用 Ash 的接口。

### ash-gui 的定位
现有 `ash-gui`（iced GUI）继续作为独立窗口的富可视化版本存在（面向需要 GUI 窗口的场景）。AutoCoder 走 ratatui 全屏 TUI 路线（终端内 Block UI，SSH/容器友好，适合 AI Agent 主力场景）。两者并行，不冲突。

### ACE 脚本运行时

AV 是 AutoShell 的长期默认脚本执行层。PLAN-085 已交 Windows 显式 AV 的全入口接管，PLAN-986 的 Windows x64 CLI 默认候选已通过隔离安装验证，当前待合入。PLAN-984 已交 `ash-server` 显式 AV 选路，GUI 安装复验仍属 PLAN-986。各平台的默认切换和 AutoVM 退役分别由 PLAN-986、987 验收。 [设计 041](../designs/041-ace-script-runtime.md) · [PLAN-085](plans/archive/085-ace-av-windows-entrypoints.md) · [PLAN-986](../../auto-lang/docs/plans/986-ace-m2-release.md) · [PLAN-987](../../auto-lang/docs/plans/987-ace-m2-retirement.md)

### 已交付基线（PLAN-086 ~ PLAN-101）与下一阶段路线（设计 042）

PLAN-086 ~ PLAN-101 均**已归档交付**（其中 **方向一 · 翼 A 人类日常交互终端追平 Fish/Nushell** 与 **方向二 · 翼 B AI Agent 确定性执行引擎及 Linux 82/82 实机验证** 均已完成）：
- [PLAN-086 · Linux 的 AV Shell 宿主](plans/archive/086-ace-av-unix-shell-host.md)
- [PLAN-087 · 结构化命令结果](plans/archive/087-structured-command-result.md)
- [PLAN-088 · AV 交互编译复用](plans/archive/088-ace-av-interactive-reuse.md)
- [PLAN-089 · Fish 级实时交互与现代终端协议（Phase 2A）](plans/archive/089-fish-interactive-ux-and-terminal-protocols.md)
- [PLAN-090 · SQLite 结构化历史、外部补全协议与管道字段补全（Phase 2B）](plans/archive/090-sqlite-history-and-smart-completions.md)
- [PLAN-091 · Nushell 级结构化数据引擎、全懒流式管道与流分离（Phase 3A）](plans/archive/091-nushell-structured-engine-and-lazy-pipeline.md)
- [PLAN-092 · 环境覆盖层、通用变量、线程安全环境表与完整作业控制（Phase 3B）](plans/archive/092-overlays-universal-vars-and-job-control.md)
- [PLAN-093 · 工程止血：Windows CP936 编码自适应、Fallback 引号加固与 CI 全量化（Phase 0A）](plans/archive/093-encoding-fallback-hardening-and-ci.md)
- [PLAN-094 · 一等闭包表达式引擎、完整值类型、文本桥接命令与结构化 `def`（Phase 3C）](plans/archive/094-closures-value-types-bridge-and-custom-def.md)
- [PLAN-095 · 交互式 `explore` 数据浏览器与 REPL 前台 `Ctrl+Z` 挂起（Phase 3D）](plans/archive/095-explore-tui-and-repl-job-control.md)
- [PLAN-096 · Phase 0B 收官：`Command::run_atom` 倒置、流式沙箱与 `shell.rs` 拆分](plans/archive/096-phase0b-atom-primary-streaming-and-shell-split.md)
- [PLAN-097 · `ash agent` CLI、Envelope v2、Spill-to-File 与 Stdio MCP（Phase 1A）](plans/archive/097-agent-runtime-envelope-spill-and-mcp.md)
- [PLAN-098 · 一等后台作业句柄 `ash_job_*` 与二进制输出 SHA-256 摘要（Phase 1B）](plans/archive/098-agent-managed-jobs-and-binary-hygiene.md)
- [PLAN-099 · 事务检查点（Git 零污染/目录快照）与 `side_effects` 追踪（Phase 4A）](plans/archive/099-agent-checkpoints-and-side-effects.md)
- [PLAN-100 · OS 级内核沙箱 R5 与跨平台 Agent 原子工具箱（Phase 4B）](plans/archive/100-os-sandbox-r5-and-agent-atomic-toolbox.md)
- [PLAN-101 · Linux 交叉编译与 Aunix 虚拟机全功能 82/82 验证及缺陷修复](plans/archive/101-linux-cross-compile-and-aunix-vm-verification.md)

在此基线上，[设计 042](../designs/042-next-stage-shell-and-agent-runtime.md) 确立了**“一核双翼”**战略（人类日常交互终端追平 Fish/Nushell + AI Agent 确定性执行引擎替代 bash/pwsh），各 Phase 进展如下：

| 阶段 | 主题 | 实际/候选 Plan | 核心交付物 |
|---|---|---|---|
| **Phase 0** | 基线收口与工程止血 | ✅ `PLAN-093`、`PLAN-096` | ✅ Windows CP936/GB18030 自适应解码、平台 Fallback 引号加固、`Command::run_atom` 倒置、全部文件命令流式与沙箱加固、`shell.rs` 模块化拆分与 CI 全量化 |
| **Phase 1** | AI Agent 执行层 MVP | ✅ `PLAN-097`、`PLAN-098` | ✅ `ash agent` CLI + 信封 v2 + Spill-to-File 分页 + 双超时/防卡死/脱敏 + AST `check`；`ash agent serve`（Stdio JSON-RPC / MCP Server）+ 持久化会话 + 一等后台作业句柄 `ash_job_*` + 二进制 SHA-256 摘要 |
| **Phase 2** | 交互体验追平 Fish | ✅ `PLAN-089`、`PLAN-090` | ✅ 实时 PATH/路径/引号校验高亮、原地 `abbr`、OSC 133、Kitty 键盘、Bracketed Paste；SQLite 结构化历史、`--private`、`Alt+Up`/`Alt+.`、Carapace/Fish 外部补全协议、管道 `AtomType` 字段名补全 |
| **Phase 3** | 结构化引擎追平 Nushell | ✅ `PLAN-091`、`PLAN-092`、`PLAN-094`、`PLAN-095` | ✅ `Filesize`/`Duration`/`DateTime`/`bytes`/`range`、一等闭包 `{ \|r\| ... }`、`where`/`each`/`par-each`/`reduce` 等全 16 算子纯懒 + 流式、`e\|`/`o+e\|`；线程安全 `ShellVars`、`overlay`、Universal 变量、作业组与 `$PIPESTATUS`、结构化 `def`、交互式 `explore` 与 `Ctrl+Z` 挂起 |
| **Phase 4** | 纵深安全与生态发布 | ✅ `PLAN-099`、`PLAN-100`、`PLAN-101`（余包分发可选） | ✅ Linux Landlock + `setrlimit`（Aunix VM 实测内核 EACCES 拦截通过）/ Windows Job Object / macOS Seatbelt OS 级沙箱、`checkpoint`（Git 零污染 + 目录快照）与 `side_effects` 追踪、`show --lines`/`tree`/`search`/`patch` 原子工具箱；独立包管理器分发（`cargo install`/Homebrew/Scoop/Winget）按需演进 |

---

## Milestone 总览

| MS | 主题 | 交付价值 | 状态 |
|----|------|----------|------|
| **MS1** | Agent 可调用（非交互 + 稳定 + JSON） | 任何 AI/Agent 能立刻用 ash 当工具 | ✅ 完成 |
| **MS2** | 沙盒与权限控制 | AI 命令可安全执行、可审计、可撤销 | ✅ 完成（008/009）|
| **MS3** | 脚本编程能力 | ASH 能写真实自动化/CI 脚本 | ✅ 完成（010/011）|
| **MS4** | AI 原生接入（等 auto-ai） | AutoCoder + auto-ai 集成 | 阻塞（等 auto-ai） |

每个 MS **可独立交付**，不互相阻塞。MS1 完成后 ash 即对 Agent 有用。

---

## Milestone 1：Agent 可调用

**目标**：让 AI 能 `ash -c "ls | sort -w size" --json` 一次性执行并拿到结构化结果。

### 功能清单

1. **非交互执行模式**
   - `ash -c "command"`：执行单条命令并退出
   - `ash script.ash`：执行脚本文件
   - `ash < script.ash` / stdin 管道：从 stdin 读脚本
   - 无 reedline 初始化，纯执行路径（快、可重复）

2. **结构化输出（`--json`）**
   - `--json` 全局 flag：管道末端 Atom 序列化成 JSON 输出到 stdout
   - 默认（无 flag）：渲染表格/记录（人读）
   - `--format <fmt>`：扩展（json/csv/table/text），本期至少 json
   - **stdout 纪律**：数据走 stdout，诊断走 stderr

3. **退出码规范（对齐 POSIX）**
   - 0：成功
   - 1：命令执行错误
   - 2：用法错误（参数解析失败）
   - 126：命令不可执行
   - 127：命令未找到

4. **健壮性（panic 消除）**
   - 审计所有 `unwrap()`/`expect()`，corner case 返回错误而非崩溃
   - 错误传播：命令错误 → 非零退出码 + stderr 诊断
   - 确定性：同样的命令每次结果一致

### 验收标准
- [x] `ash -c "ls | sort -w size" --json` 输出合法 JSON 数组
- [x] `ash -c "ls /nonexistent"` 退出码 1，stderr 有诊断，stdout 空
- [x] `ash -c "show data.csv | grep alice"` 非交互正确执行
- [x] 全量测试通过，无 panic（用模糊/边界输入验证）
- [x] stdout 只含数据（Agent 解析不被日志污染）

### 依赖
- 无外部依赖，纯 Ash 内部改动

---

## Milestone 2：沙盒与权限控制

**目标**：AI 生成的命令在受限环境执行，可审计、可撤销。这是 ash 的**差异化护城河**（bash/PowerShell 永远不会做沙盒）。

### 功能清单

1. **命令白名单/黑名单**
   - 配置文件（`allow`/`deny` 命令列表）
   - `--allow <cmd>` / `--deny <cmd>` 命令行覆盖
   - 默认策略可配置（默认允许 vs 默认拒绝）

2. **路径沙盒**
   - `--sandbox <dir>`：cd/文件操作限制在该目录内
   - 沙盒外的绝对路径访问被拒绝
   - 符号链接穿透检测

3. **能力开关**
   - `--no-network`：禁用 http_* 等网络命令
   - `--read-only`：禁用所有写操作（rm/mv/cp/mkdir/touch 写入）
   - `--no-exec`：禁用外部命令执行

4. **审计日志**
   - `--audit <file>`：记录每条命令 + 结果 + 时间戳
   - 结构化日志（JSON lines），便于事后分析

5. **预演模式**
   - `--dry-run`：解析并显示会做什么，但不执行写操作
   - Agent 的"思考-确认"模式基础

6. **危险模式检测**
   - `rm -rf /`、`rm -rf ~`、`> /dev/sda` 等已知危险模式拦截
   - 可配置的危险模式列表

### 验收标准
- [x] `ash -c "rm -rf /" --sandbox /tmp` 被拦截
- [x] `--dry-run` 显示操作但不实际执行写
- [x] `--read-only` 下 `touch f` 被拒绝
- [x] `--audit` 生成完整命令日志

### 依赖
- 建议基于 MS1（非交互模式）做端到端验证

---

## Milestone 3：脚本编程能力

**目标**：ASH 脚本能写真实自动化/CI 任务，补齐 bash 的必修课。

### 功能清单

1. **函数定义**
   - `fn name(args) { ... }`
   - 函数参数、局部变量、返回值

2. **控制流**
   - `if`/`else if`/`else`
   - `for`（遍历数组/范围）、`while`、`break`/`continue`
   - 管道数据迭代（`ls | each { |f| ... }`，已有 each 基础）

3. **变量系统**
   - 类型化变量（不只是字符串）
   - 作用域（局部/全局）
   - 环境变量导出（`export`）

4. **错误处理（学 Nushell）**
   - `try { cmd } catch { ... }`
   - 管道错误传播（`||`、`&&`）
   - 自定义错误

5. **退出控制**
   - `return`（函数返回）
   - `exit <code>`（脚本退出码）

### 验收标准
- [x] 能写一个部署脚本（条件判断 + 循环 + 错误处理 + 函数）—— 各组件已就绪（fn/if/for/while/try-catch/system，Plan 010+011）
- [x] `ash deploy.ash` 端到端执行 —— 单元测试 + 手动脚本验证通过
- [x] try/catch 能捕获命令错误并恢复

### 依赖
- 基于 MS1 的非交互执行

---

## Milestone 4：AI 原生接入

**目标**：auto-ai 架构成熟后，AutoCoder + ash + auto-ai 完整集成。

### 功能清单

1. **AutoCoder TUI 应用**（ratatui 全屏）
   - Block 流式渲染（AI 输出边生成边更新）
   - 多 Block 布局（输入 + 多个结果 + 侧栏）
   - 侧栏：TODO / Stats / Context / 审计

2. **Agent 工作流原语**
   - `with-approval`：危险操作需人工确认
   - `checkpoint`：可回滚的检查点
   - `retry`：失败重试策略

3. **自然语言 → ash 命令**
   - AI 解析用户意图，生成 ash 命令
   - 基于 MS2 沙盒安全执行

4. **F3 AI 模式打磨**（ash 内已有的骨架）

### 阻塞条件
- **主动等待 auto-ai 架构就绪，不抢跑**。在 auto-ai 成熟前，MS1-3 让 ash 作为通用 Agent 工具可用（任何 AI 框架都能调）。

---

## 与成熟 Shell 的能力对比

### 当前真实状态（2026-12，PLAN-101 后 · v0.6-M1）

| 能力 | bash | fish | nushell | ash 当前（PLAN-101 后） | ash v1.0（设计 042） |
|---|---|---|---|---|---|
| **跨平台统一 & 编码** | ❌ | ❌ | 🟡 | ✅ 跨平台 + Windows CP936/GB18030 自适应解码 + Linux 82/82 实测 | ✅ |
| **结构化输出与管道** | ❌ | ❌ | ✅ | ✅ 一等闭包 `{ \|r\| ... }` + `Filesize`/`Duration`/`DateTime`/`bytes`/`range` + 全 16 算子纯懒 + `e\|`/`o+e\|` + `split column`/`url`/`path`/`from ssv/ini` + 交互式 `explore` | ✅ 全面齐平 |
| **实时校验高亮 & 原地 abbr** | ❌ | ✅ | 🟡 | ✅ PATH/路径/引号实时校验 + 原地 `abbr` + OSC 133 / Kitty / Paste | ✅ 全面齐平 |
| **补全生态 & 列感知** | 手写 | ✅ | ✅ | ✅ Carapace/Fish 外部协议 + 管道 `AtomType` `.field` 补全 + 自定义 `def` 补全 | ✅ 全面齐平 |
| **非交互 JSON & MCP 会话** | ❌ | ❌ | 🟡 | ✅ `ash agent` + Envelope v2 + Stdio MCP + Spill-to-File 分页 + `ash_job_*` | ✅ `ash agent` + Stdio MCP + 分页句柄 |
| **沙盒 / 权限 / 审计** | ❌ | ❌ | ❌ | ✅ **Linux 内核 Landlock + `setrlimit`（实测通过）/ Windows Job / macOS Seatbelt + 多根白名单** | ✅ **Landlock / AppContainer + Job** |
| **脚本编程能力** | ✅ | ✅ | ✅ | ✅ ACE/AV + `>` 五形态 + 编译复用 + 结构化 `def` | ✅ 全面齐平 |
| **防卡死 / 脱敏 / 回滚** | ❌ | ❌ | ❌ | ✅ **wall-clock/idle 双超时 + 整树强杀 + 凭据脱敏 + Git 零污染/目录 Checkpoint** | ✅ **双超时 + 脱敏 + Checkpoint** |

ash 的**独特定位**：以“一核双翼”架构，成为唯一同时具备 **跨平台 + 结构化管道 + OS 级沙盒 + Agent 确定性 MCP 运行时** 的 Shell。

### 当前主要差距（详见 [设计 042](../designs/042-next-stage-shell-and-agent-runtime.md)）
- **方向一（人类交互终端翼 + 共享内核 Phase 0A/0B & Phase 2-3）已全部完成**：`Command::run_atom` 主契约倒置、全部文件命令流式与沙箱加固、`shell.rs` 模块化拆分及 CI 全量门禁已就位；仅余长期的 `pipeline_convert.rs` 彻底拆除与根 workspace 合并可随后续演进顺带收口。
- **Agent 执行层（翼 B，替代 bash/pwsh）**：Phase 1A/1B 与 Phase 4A/4B 核心运行时及跨平台工具箱已通过 PLAN-097/098/099/100 全部落地（`ash agent` CLI、结构化信封 v2、Token-Aware Spill-to-File 分页、AST 风险分级预检、双超时防卡死+整树强杀、凭据脱敏+环境变量隔离、Stdio MCP 持久会话、一等后台作业句柄 `ash_job_*`、二进制输出 SHA-256 摘要、Git 零污染/非 Git 事务检查点 `checkpoint`、`side_effects` 追踪、OS 级内核沙箱 R5 及 `show --lines`/`tree`/`search`/`patch` 原子工具）；**PLAN-101** 已建立 Windows → Linux（`x86_64-unknown-linux-gnu`）交叉编译流水线（[`scripts/build-linux.ps1`](../scripts/build-linux.ps1)）并在 Aunix NixOS 虚拟机（真实内核 Landlock + `setrlimit`）完成 Stage 0~5 全功能 82/82 验证通过与 6 项实测缺陷闭环修复；仅余长期的生态独立分发（`cargo install`/Homebrew/Scoop/Winget）与可选 `ash agent checkpoint` 更细粒度优化可按需演进。

---

## 决策记录

### D1：方向 2（Agent-ready Shell）而非方向 1（现在加 AI）
- auto-ai 未就绪，抢跑会做不兼容的半成品
- Agent 调用的 shell 必须先可靠/安全，这是前置
- **决策**：先把执行侧做扎实

### D2：分层架构（Ash + AutoCoder）而非 ash 自带 Agent
- reedline（行编辑流）和 Block TUI（全屏空间布局）UI 模型冲突
- 行业先例（Claude Code/Codex/Warp）都是分层
- **决策**：Ash 纯正 Shell，AutoCoder 独立 TUI 应用

### D3：AutoCoder = ratatui TUI 而非 iced GUI
- AI Agent 场景重依赖终端（SSH/容器/远程），TUI 友好
- 复用 ash 已有的 ratatui 经验
- **决策**：AutoCoder 用 ratatui 全屏 TUI；ash-gui(iced) 作为独立窗口版本继续存在

### D4：MS1 = 非交互 + 稳定 + JSON（最优先）
- Agent 调用的最低门槛，做完即可被任何 AI 用
- 最小可验证步骤
- **决策**：MS1 先做非交互模式

### D5：输出默认表格，`--json` 显式切换
- 人/AI 各取所需，同一命令两种输出
- 不做隐式 tty 检测（避免困惑）
- **决策**：`--json` flag 显式控制

### D6：“一核双翼”战略（设计 042）
- 不在“人类交互 Shell”与“AI Agent 执行层”之间二选一，也不把 `ash` 改造成内置 LLM 循环的客户端
- **决策**：共享同一个跨平台类型化执行与安全内核，同时服务“翼 A：人类日常交互终端（Fish/Nushell 体验）”与“翼 B：AI Agent 确定性执行引擎（替代 bash/pwsh）”

### D7：优先 Phase 0 + Phase 1，抢占 AI Agent 执行层
- Agent 执行层赛道尚无跨平台 + 结构化 + OS 级沙箱的标准替代品，差异化护城河最大，且可立即被 `auto-ai`/Claude Code 消费验证
- **决策**：先完成 Phase 0（工程止血、workspace 合并、`shell.rs` 拆分、线程安全 `ShellVars`）与 Phase 1（`ash agent` + MCP + Spill-to-File + 防卡死），再推进 Phase 2/3（Fish/Nushell 追平）

### D8：通过外部补全协议追平生态
- 手写维护 1000+ 第三方工具补全脚本成本过高
- **决策**：保留自有 `--help` 探测与 `AtomType` 管道字段补全优势，同时通过标准外部 completer 协议接入 `carapace` / `fish` 生态

---

## 实施原则

1. **计划驱动**：每个 MS 拆成多个 Plan（如 `docs/plans/007-*.md`），先 plan 再 TDD 实施。
2. **可独立交付**：每个 MS 完成即有用户价值，不互相阻塞。
3. **不抢跑**：MS4 主动等 auto-ai，MS1-3 不为 AI 做特化。
4. **回归保护**：每个功能 TDD + 全量回归，保持现有测试全绿。
