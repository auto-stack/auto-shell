---
plan_id: PLAN-086
status: archived
completion_kind: delivered
feature_name: Linux 的 ACE AV Shell 宿主
author: [agent]
created_at: 2026-12-04T03:57:46+08:00
updated_at: 2026-12-04T11:32:00+08:00
plan_revision: 2
current_step: 5
total_steps: 5
depends_on: [PLAN-085]
supersedes_spec_components:
  - docs/specs/script-runtime.md
new_spec_components: []
touched_goals: []
---

# PLAN-086 — Linux 的 ACE AV Shell 宿主

## 0. 变更摘要

2026-12-04 r2。迁移 Shell 专用 ACE/AV 宿主桥，交付 Linux 安装与终端证据，并复验 Windows。macOS 短期缺少验证设备，待具备环境后沿发布路线单独安排实机验收。

## 1. 目标

让已支持的 CLI 脚本、提示符、F2 与 Ctrl+O 在 Linux 显式选 AV 时使用同一个 Shell 会话，能运行外部命令、处理权限与取消并正常退出。从真实安装目录启动 Linux 候选，并通过 Windows 回归验证共享桥变更。安装默认切换继续由 PLAN-986 验收，旧执行器移除由 PLAN-987 验收。

## 2. 架构方案

以设计 041 的 Shell 宿主边界为准。让可移植 Shell 桥进入可独立编译的 ACE 宿主范围，与 Windows 专用 FFI 装配解耦。AutoShell 继续拥有工作目录、策略、子进程和终端。优先复用上游现成可移植接口，若不存在则在 AutoLang 承担最小的公共桥拆分。

## 3. 技术栈

Rust/Cargo、ACE `ShellHost`、Windows 真实控制台、Linux PTY、现有发行工作流。Linux 使用已登记的 Aunix 裸机或等效真实 Linux 环境。

## 4. 需求分析与背景调查

- 用户授权本轮设计下一批计划。涉及 AutoShell 及必要的 AutoLang 宿主桥变更；具体 pin 在开工时核实。未给预算或自动续轮授权。
- 用户确认短期没有 macOS 验证设备。本期交付范围为 Linux，Windows 用于既有行为回归。macOS 的产品验证留在设计 041 的发布路线，具备设备后单独确认目标架构及候选安装方式。
- 静态基线 AutoShell `bcbada066ed1` 与 AutoLang `dad8b42838f0`。AutoShell 的 `script_engine_av::execute` 在非 Windows 返回 `ace.host/lane-unavailable`，AutoLang 的 `auto-lang-ace-host/src/lib.rs` 有 crate 级 `cfg(windows)`。独立 `av-repl` 的 Linux 证据属于不同入口。
- [现行规范](../specs/script-runtime.md)、[设计 041](../../designs/041-ace-script-runtime.md)、[PLAN-085](archive/085-ace-av-windows-entrypoints.md)、[PLAN-986](../../../auto-lang/docs/plans/986-ace-m2-release.md)、[PLAN-987](../../../auto-lang/docs/plans/987-ace-m2-retirement.md)。PLAN-986 已有 Windows x64 CLI 隔离安装证据，GUI 安装与旧 ABI 各有原 owner。

## 5. 详细设计

用同一个 Shell 适配器构造 AV 请求，平台差异留给现有进程、权限及终端实现。执行链为安装后的 `ash` → `Shell` → `run_shell_script` → 平台进程／Atom 管道。T-01 以真实 Linux 编译和宿主调用定位依赖闭包，核对目标 triple、安装方式，以及 Windows FFI 是否跨入 Shell 桥。探针如果证明需新增上游能力，先记录上游接口、负责人、具名拒绝和最小复现。

Linux 终端验证从独立 `ASH_HOME` 启动，检查启动脚本、提示符、编辑器和正常退出。挂起运行用受控本地子进程，通过 PID 证明 Ctrl+C 后进程已回收。给 PLAN-986 的交接明确 Linux 候选 SHA、实际安装路径、回归结果及适用入口，并附 Windows 回归证据。macOS 交接条目记为待实机验证。

### 规范增量

| delta_id | 操作 | 目标 | 当前 → 交付规则 | 理由 | 验收 |
|---|---|---|---|---|---|
| SD-01 | modify | `docs/specs/script-runtime.md` | Windows 可用 → 加入真实验过的 Linux AV 入口和平台差异 | 发布范围可验证 | AC-01～03 |
| SD-02 | modify | AutoLang `docs/specs/ace-migration/replacement-scope-and-evidence.md`（如有宿主公共面变动，沿原 owner 合入） | 记录 Shell 专用桥可移植的已验目标与调用边界 | 消费者可冻结依赖 | AC-01、AC-04 |

## 6. 测试设计

AutoShell 复用 `cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script` 与 Windows `ace_repl`。Linux 增设 PTY 用例，装包验证传 `ASH_TEST_BIN`，从源码树外运行。AutoLang 若有改动，T-01 以 `cargo t --list` 核冻结 `ace-facade`、`ace-adapters` 的适用范围与必要整合组。以下为拟执行检查。

| ID | 入口与判据 | AC / owner |
|---|---|---|
| V-01 | Linux 启动实际安装的候选，文件和 stdin 各输出 `42`。`source` 后提示符、F2 与 Ctrl+O 逐次读取同一绑定。AV 有实际派发且旧构造、注册、派发全为零 | AC-01 / work |
| V-02 | Linux 从真实终端取消正在执行的受控子进程，退出后检查 PID 已回收、后续写操作未执行、先前绑定可读。另用策略拒绝断言零文件副作用和零旧派发 | AC-02 / work |
| V-03 | Windows 同一候选的 AV 与显式 AutoVM 正对照保持有效。Linux 如保留可运行的 AutoVM 入口，用同版正对照确认观察有效 | AC-03 / work |
| V-04 | Linux 目标 manifest 与实际被启动的安装文件、依赖和运行记录逐项对应，Windows 回归绑定同一源码版本 | AC-04 / review |

## 7. 验收标准

| ID | owner_stage | 通过条件 |
|---|---|---|
| AC-01 | work | V-01 的 Linux 源码、实际安装和 REPL 全链可重放，记录 AV 值与旧运行时计数 |
| AC-02 | work | V-02 实际拒绝越权、回收子进程，恢复同一会话 |
| AC-03 | work | V-03 守住 Windows 已交行为，故障和不支持表述具名 |
| AC-04 | review | 独立复审候选，核 Linux 安装、Windows 回归和 Spec，缺所需环境的项目保持待验 |
| AC-05 | merge | 合入已复审的 Spec 和实现，将 Linux 安装和 Windows 回归的冻结证据交给 PLAN-986/987 并归档 |

## 8. 执行步骤

实施前在当前工具的原生 TODO 中登记任务 ID。建议工作树 `D:/autostack/.wt/shell-086/auto-shell`、分支 `codex/shell-086-portable-av`，AutoLang/AutoAI 采用同组依赖树。

- [x] T-01 确认宿主与平台依赖
  - owner_stage: work。核两个 Cargo 面、Linux 拆桥探针和候选安装身份。冻结 Linux 目标、待上游改动、验证命令及 V-01～03。
- [x] T-02 接通 Linux Shell 桥
  - owner_stage: work。需 T-01。复用 Shell 的状态和权限适配，将独立安装的 Linux CLI 跑过 V-01/02。
- [x] T-03 回归 Windows 并核交付身份
  - owner_stage: work。需 T-01、T-02 的共享桥实现。执行 V-03，绑定 Linux 安装与 Windows 测试产物的来源。
- [x] T-04 复审平台证据
  - owner_stage: review。绑定源和产物验 AC-04。
- [x] T-05 合入归档并交接
  - owner_stage: merge。AC-05。将安装与默认切换接收条件写入 PLAN-986，退役消费约束交 PLAN-987。

## 9. 复审记录

2026-12-04，`stage: new | plan_id: PLAN-086 | plan_revision: 1 | outcome: pass | next: work/T-01`。历史草案静态核对了编译门、运行时规范和发行边界，当时拟在 Linux 后验收 macOS。

2026-12-04，`stage: new | plan_id: PLAN-086 | plan_revision: 2 | outcome: pass | next: work/T-01`。按用户确认的设备条件修订交付范围。更新 T-01、T-03、V-01～04 与 AC-01～05 的平台适用范围，保留任务 ID 和原 0/5 进度。以 Linux 安装、Windows 回归和发布交接作为本计划的完成条件。

2026-12-04，`stage: work | plan_id: PLAN-086 | plan_revision: 2 | outcome: pass | worktree: D:/autostack/.wt/shell-086 | commits: auto-lang bf9512fb7e, auto-shell d86b27a | next: review/T-04`。
- **Linux x64（WSL2 Ubuntu 22.04 `x86_64-unknown-linux-gnu`）**：独立安装 `/home/visus/ash-install-086/bin/ash`（SHA-256 `e1896530f41731e3efad9c4947a04623872ded568cf322d5be0668bfeb743473`）。`ASH_TEST_BIN=/home/visus/ash-install-086/bin/ash` 下 `ace_repl_linux` 3/3（V-01/V-02/V-03，3.51s）、`ace_script` 25/25（3.32s）；`auto-lang-ace-host --lib` 1/1、`ace-av-core --lib shell_host` 18/18。
- **Windows x64**：`ace_script` 27/27（6.50s）、`ace_repl` 6/6（26.88s）、`auto-lang-ace-host --lib` 1/1、`ace-av-core --lib shell_host` 18/18；`auto-shell --lib` 760/761（`test_auto_expression_execution` 为既有 AutoVM 基线 `<obj#4000000>` 差异，与本次改动无关）。

2026-12-04，`stage: review | plan_id: PLAN-086 | plan_revision: 2 | reviewed_commits: auto-lang bf9512fb7e, auto-shell d86b27a | outcome: pass | next: merge/T-05`。独立复审 subagent 核对 `bf9512fb7e` 与 `d86b27a` 全部代码、Spec（SD-01 `docs/specs/script-runtime.md`、SD-02 `auto-lang/docs/specs/ace-migration/replacement-scope-and-evidence.md`）、V-01～V-04 覆盖与 `cfg` 门控，确认 0 workaround、0 新增告警、macOS 保持待实机验证。

2026-12-04，`stage: merge | plan_id: PLAN-086 | plan_revision: 2 | outcome: pass | merged: auto-lang master c3c2c9f3e7, auto-shell main d86b27a | handoff: PLAN-986, PLAN-987 | next: done`。已合入双仓主线、写入 PLAN-986/987 交接条目、归档至 `docs/plans/archive/086-ace-av-unix-shell-host.md` 并清理工作树与临时产物。

## 10. 待澄清事项

T-01 核实 Linux runner、发布架构及 ACE Shell 桥依赖。macOS 待有真实设备后，由 PLAN-986 的平台发布线安排独立实机验收。
