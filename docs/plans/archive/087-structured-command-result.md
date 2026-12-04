---
plan_id: PLAN-087
status: archived
completion_kind: delivered
feature_name: CLI 与 AV 脚本的结构化命令结果
author: [agent]
created_at: 2026-12-04T03:57:46+08:00
updated_at: 2026-12-04T11:48:00+08:00
plan_revision: 1
current_step: 5
total_steps: 5
depends_on: [PLAN-085]
supersedes_spec_components:
  - docs/specs/script-runtime.md
new_spec_components:
  - docs/specs/command-result.md
touched_goals: []
---

# PLAN-087 — CLI 与 AV 脚本的结构化命令结果

## 0. 变更摘要

2026-12-04 r1。增加显式的前台命令结果接口。CLI 把结果交给 CI 或 Agent，AV 脚本通过宿主桥读取同一结果。

## 1. 目标

执行一次单条前台命令，得到分离的 stdout、stderr、子进程退出码及执行结局。脚本可以按退出码处理已运行的命令。首轮在 Windows x64 交付；管道分段状态、重定向、后台任务和终端直连另行设计。

## 2. 架构方案

沿设计 039 的结构化边界，由 Rust Shell 产生命令结果。CLI 新增 `ash --result-json -c <命令>`，AV 新增拟名 `shell_exec`，两者经同一个执行入口。延续既有 `--json` 的 Atom 输出形状及 `system()`、`>` 的行为。ACE 首版结果类型和桥版本在 T-01 结合已交记录支持冻结。

## 3. 技术栈

Rust、现有 Shell 命令解析和策略、Cargo CLI 集成测试、serde JSON、ACE Shell 宿主接口。测试使用本地确定性子进程和临时目录。

## 4. 需求分析与背景调查

- 用户授权设计，不启动实施。计划涉及 AutoShell，以及实现新 AV 调用所需的 AutoLang 公共宿主变更，后者在 T-01 确定改面。
- AutoShell `bcbada066ed1` 的 `Shell::execute_capture_for_av` 和 `ShellCallbacks::run` 复用 Shell 执行，但现行 `system()` 的单外部命令直接输出到终端。AutoLang `dad8b42838f0` 的 `shell_bridge::ShellRun` 已含字节流及状态。具体继承接口须验证。
- [设计 039](../../designs/039-shell-structured-interop.md)、[运行时规范](../specs/script-runtime.md)、[路线图 MS1](../roadmap.md#milestone-1agent-可调用)、[D-984-04](../../../auto-lang/docs/plans/KNOWN-DEBT-AND-RISKS.md)。本计划交新的可读结果接口，现有 `system()` 的例外按其规范追踪。

## 5. 详细设计

输入必须由现有解析器识别为一条受支持的普通前台命令，按正常参数和权限处理。管道、后台、重定向及串接语法在启动前具名拒绝，带引号的同样字符可作普通参数。子进程只启动一次，stdout 和 stderr 同时收集。已运行并退出 7 时，结果为 `exited`、`exit_code=7`，CLI 退出 7，脚本能继续按该值分支。未启动的权限拒绝、找不到程序以及已经取消或超预算均有不同结局，无法取得子进程正常退出码时字段为 null；CLI 沿现用的用法、权限、找不到程序与取消映射，T-01 用真实入口冻结确切数值和诊断。

JSON 版本 1 至少给 `outcome`、`exit_code`、`stdout`、`stderr` 和失败的具名诊断。stdout 只写一条 JSON，命令的 stderr 在结果字段，不直接混入数据流。AV 脚本读取等价字段。沿 ACE 文本预算与 UTF-8 校验，超预算或非法 UTF-8 具名失败，不截断为成功；若现有桥范围不同，T-01 冻结两端共同策略、上限与拒绝路径后进入实现。新入口禁止平台解释器隐式重试。

### 规范增量

| delta_id | 操作 | 目标 | 当前 → 交付规则 | 理由 | 验收 |
|---|---|---|---|---|---|
| SD-01 | add | `docs/specs/command-result.md`（新建） | 新增显式结果、输出、退出和运行资源合同 | CLI 与脚本使用同一结果 | AC-01～03 |
| SD-02 | modify | `docs/specs/script-runtime.md` | 增加 AV 结果入口并引用原有捕获行为 | 用户知道选哪个接口 | AC-01、AC-03 |

## 6. 测试设计

新 CLI 集成测试拟为 `ash/ash/tests/command_result.rs`，通过 Cargo 构建好的 `ash` 或 `ASH_TEST_BIN` 执行。AV 桥侧补入既有 `ace_script`；若修改 AutoLang，核 `ace-facade`、`ace-adapters` 的真实测试选择。测试体只启动预制程序。以下均为拟执行。

| ID | 入口和区分性判据 | AC / owner |
|---|---|---|
| V-01 | 同一辅助程序写 stdout=`out`、stderr=`err` 并退出 7；CLI 一条 JSON，AV 读回两流及 7。辅助程序追加标记恰一次 | AC-01 / work |
| V-02 | 拒绝、找不到程序、取消与资源失败分别报告；拒绝路径标记文件不存在；取消/超预算时已启动的 PID 被回收 | AC-02 / work |
| V-03 | 带引号的管道字符是参数；真正的管道、重定向、后台、串接提前拒绝；纯 `--json` 仍输出既有 Atom；旧 `system()` 通过既有控制 | AC-03 / work |
| V-04 | 并发写双流、空流、精确上限与多一字节、非法 UTF-8 分别核值、具名结果和进程终态 | AC-02 / work |

## 7. 验收标准

| ID | owner_stage | 通过条件 |
|---|---|---|
| AC-01 | work | CLI 与 AV 的结果字段有独立预期，外部命令只运行一次 |
| AC-02 | work | 非正常结局可区分，标记文件和 PID 证明策略、取消与资源边界 |
| AC-03 | work | 限定输入提前拒绝，合法参数正常，原有接口的行为经实跑维持 |
| AC-04 | review | 根据冻结二进制和公开入口复验结果合同，核 Spec 与兼容断言 |
| AC-05 | merge | 合入 Spec 与代码，归档可重放验收与当前支持范围 |

## 8. 执行步骤

实施前在当前工具的原生 TODO 中登记任务 ID。建议工作树 `D:/autostack/.wt/shell-087/auto-shell`、分支 `codex/shell-087-command-result`。

- [x] T-01 冻结结果接口和测试程序
  - owner_stage: work。核 Shell/ACE 结果类型，在 Windows 用可执行探针冻结输入语法、错误、字节预算和回收判据。确认 ABI 改面与测试组。AC-01～03。
- [x] T-02 接通 CLI 和结果收集
  - owner_stage: work。需 T-01。用现有策略和直接进程入口实现 CLI 结果并验证 V-01～04 的 CLI 部分。
- [x] T-03 接通 AV 脚本结果
  - owner_stage: work。需 T-01/02。经公共宿主适配复用结果，验双端同值、单次执行和失败不重试。AC-01～03。
- [x] T-04 冻结并复审
  - owner_stage: review。核输出和副作用判据，验证 AC-04。
- [x] T-05 合入归档
  - owner_stage: merge。AC-05，收录命令示例和实施证据。

## 9. 复审记录

2026-12-04，`stage: new | plan_id: PLAN-087 | plan_revision: 1 | outcome: pass | next: work/T-01`。已核现有捕获入口、结构化设计、D-984-04 与拟议 CLI 的兼容边界。

2026-12-04，`stage: work | plan_id: PLAN-087 | plan_revision: 1 | outcome: pass | worktree: D:/autostack/.wt/shell-087 | commits: auto-lang 9f2e23c5d0, auto-shell 11ebe8a | next: review/T-04`。
- 冻结 JSON v1 契约与 `MAX_RESULT_BYTES = 1_044_480`（1 MiB 扣除 4 KiB JSON 信封余量），实现 `ash --result-json -c` 与 AV `shell_exec(cmd)`（`auto.shell.exec.v1`）。
- 实跑验证：`ash --test command_result` 4/4（1.72s，V-01～V-04 全绿，含双端同值、单次执行、策略拒绝、not_found 127、over_budget 与 cancel PID 回收、并发双流、恰满预算与非法 UTF-8）、`ace_script` 27/27（5.36s）、`ace_repl` 6/6（24.55s）；AutoLang `ace-core --lib shell_ops` 5/5、`ace-av-core --lib shell_host` 18/18、`auto-lang-ace-host --lib` 1/1。

2026-12-04，`stage: review | plan_id: PLAN-087 | plan_revision: 1 | reviewed_commits: auto-lang 9f2e23c5d0, auto-shell 11ebe8a | outcome: pass | next: merge/T-05`。独立复审 subagent 逐项核对 `command_result.rs`、`main.rs`、`shell_ops.rs`、`shell_host.rs`、`shell_bridge.rs`、SD-01（`docs/specs/command-result.md`）、SD-02（`docs/specs/script-runtime.md`）与全部测试结果，0 workaround、0 新增告警。

2026-12-04，`stage: merge | plan_id: PLAN-087 | plan_revision: 1 | outcome: pass | merged: auto-lang master, auto-shell main 11ebe8a | next: done`。已合入双仓主线、归档至 `docs/plans/archive/087-structured-command-result.md` 并清理工作树。

## 10. 待澄清事项

公开 AV 调用名、跨桥结果表达、精确诊断和资源上限由 T-01 绑定现行契约。若现有桥能力不足，先提交最小复现和接口决策，CLI 入口可先按其可独立验证的合同完成。
