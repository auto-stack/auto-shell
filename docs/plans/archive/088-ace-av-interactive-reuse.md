---
plan_id: PLAN-088
status: archived
completion_kind: delivered
feature_name: ACE AV 交互会话的编译复用
author: [agent]
created_at: 2026-12-04T03:57:46+08:00
updated_at: 2026-12-04T12:10:00+08:00
plan_revision: 1
current_step: 5
total_steps: 5
depends_on: [PLAN-085]
supersedes_spec_components:
  - docs/specs/script-runtime.md
new_spec_components: []
touched_goals: []
---

# PLAN-088 — ACE AV 交互会话的编译复用

## 0. 变更摘要

2026-12-04 r1。测量 AV 交互会话的重复编译，验证可复用的编译或实例准备结果，交付经实测的首批场景。

## 1. 目标

同一个 Shell 连续求值相同的 Auto 代码时，尽量复用编译工作，同时读取当前会话的值。首批在 Windows 实测，包含多次读取变化中的值和一次带宿主效果的提交。F2 与 Ctrl+O 检查仍能读到同一会话的提交成果。后续热点计划可直接使用这些证据。

## 2. 架构方案

`ash` 保留 Shell 及进程所有权，`AvSession` 保留状态提交语义。先探明 ACE Shell 桥公开的编译、校验与执行阶段身份。优先复用可独立验证的中间结果；若要扩展公共接口，由 AutoLang 提供按调用绑定的接口。字节码或校验结果可以复用，成功值和宿主效果每次重新产生。

## 3. 技术栈

Rust、ACE Shell bridge、AV 编译／校验身份、现有终端测试和只读计数探针。使用 debug/test 构建做兼容验证，独立安静环境记录冷、暖分布。

## 4. 需求分析与背景调查

- 用户授权设计，没有指定性能预算、实现接口或自动续轮。初始实现域是 AutoShell，跨仓接口在 T-01 定界。
- AutoShell `bcbada066ed1` 的 `run_av_submission` 经 `AvSession::program` 拼接声明、读回和保存，再提交 `run_shell_script`。失败保留先前提交。点击不同终端入口仍由一个 Shell 拥有状态。
- AutoLang `dad8b42838f0` 的 `FunctionIncrementalSession` 和 `ResidentRunner` 可供探针比较。现有通用会话规范的值携带以 int/bool 为主，Shell 现有文本、结构化值、定位和宿主回调须独立验证。 [设计 041](../../designs/041-ace-script-runtime.md) · [ash 会话规范](../specs/script-runtime.md#会话携带av) · [ACE 会话规范](../../../auto-lang/docs/specs/ace-migration/m2-sessions.md)

## 5. 详细设计

T-01 在已可运行 AV 的 Windows 基线拆出编译、验证和执行计数，选择至少一条复用路径做有界探针。固定正例是同一会话对相同表达式反复求值，表达式所读值每轮变化。相邻负例是改写声明、换会话、换目标身份和撤收权限。T-02 前冻结可复用身份、失效条件、容量和关闭释放点。若公开入口无法绕过重复编译或无法保证按次绑定宿主，交最小复现和上游 owner，关闭前不降低性能或行为验收。

复用产物与源、profile、目标、声明／类型和实际 ACE 版本相容。每次执行都读取当前绑定并检查当次权限。失效后可重新走 AV 编译和校验，已开始执行的提交只执行一次。失败、取消或关闭不提交执行结果；资源与句柄在会话关闭后释放。首版只交经实测的同会话复用，跨会话共享及 AJ/AC 调度沿设计 041 后续验收。

### 规范增量

| delta_id | 操作 | 目标 | 当前 → 交付规则 | 理由 | 验收 |
|---|---|---|---|---|---|
| SD-01 | modify | `docs/specs/script-runtime.md` | 增加已验的重复求值复用、失效和生命周期行为 | 后续热点策略可用同一基准 | AC-01～03 |
| SD-02 | modify | AutoLang `docs/specs/ace-migration/m2-sessions.md`（如需公共接口，沿原 owner 合入） | 补 Shell 消费的版本和宿主生命周期 | 保持调用身份可追溯 | AC-02～04 |

## 6. 测试设计

在 `ace_repl` 或它调用的有界测试驱动验证真实终端，复用 `ace_script` 与 `script_session` 定向回归。若改语言仓，按实现面确认 `ace-av`、`ace-facade` 和必要整合组。以下均为拟执行。

| ID | 入口和判据 | AC / owner |
|---|---|---|
| V-01 | 冻结一次冷启动和一组固定重复输入。与逐次编译正对照对拍，值随当前绑定变化，暖段至少观察到一次实际跳过编译，记录完整样本及冷、暖耗时 | AC-01 / work |
| V-02 | 换声明、会话或不兼容目标后读取新结果；拒绝权限依本次 Shell 决定；宿主写标记只发生一次。故意复用旧产物的负控被识别 | AC-02 / work |
| V-03 | 有效运行之后给错误、拒绝和取消，下一次提示符／编辑器仍读最后成功值。关闭会话后不能再使用会话资源，AutoVM 生命周期各为零 | AC-03 / work |
| V-04 | 复审将计数、独立值、版本、输入、终端入口与实际调用绑定 | AC-04 / review |

## 7. 验收标准

| ID | owner_stage | 通过条件 |
|---|---|---|
| AC-01 | work | V-01 的当前值与执行次数正确，复用能减少一次实际编译或更多 |
| AC-02 | work | V-02 失效、权限变更、值隔离和一次执行均按同版实际入口验证 |
| AC-03 | work | V-03 保持提交与恢复语义，关闭释放已证实 |
| AC-04 | review | 核冻结证据、负控敏感性、未覆盖场景和实际 Spec 增量 |
| AC-05 | merge | 合入已复审范围和可复用基准，归档原始收据摘要 |

## 8. 执行步骤

实施前在当前工具的原生 TODO 中登记任务 ID。建议工作树 `D:/autostack/.wt/shell-088/auto-shell`、分支 `codex/shell-088-av-session-reuse`。

- [x] T-01 核编译阶段与复用接口
  - owner_stage: work。用实际 Shell 脚本宿主量化冷／暖基线，验证至少一个可复用边界，产出身份、资源、关闭及失败处理的决定。AC-01～03。
- [x] T-02 接入受限的会话复用
  - owner_stage: work。需 T-01 支持结论。接入同 Shell 的前端、运行绑定和失效，落 V-01～02。
- [x] T-03 验终端和提交生命周期
  - owner_stage: work。需 T-02。以 V-03 验提示符、F2、Ctrl+O、取消与错误恢复，记录实测耗时。
- [x] T-04 独立复审
  - owner_stage: review。核 AC-04 与公共接口。
- [x] T-05 合入归档
  - owner_stage: merge。AC-05。记录可以交给后续 AJ/AC 工作的基准和限制。

## 9. 复审记录

2026-12-04，`stage: new | plan_id: PLAN-088 | plan_revision: 1 | outcome: pass | next: work/T-01`。已核 Shell 会话与通用 ACE 会话的区别，首个任务可在显式 AV 上独立开始。
2026-12-04，`stage: work | plan_id: PLAN-088 | plan_revision: 1 | outcome: pass | next: review/T-04`。在 `auto-lang`（`94e8ab89d4aa94d09a70fc240f22ebc6ced0aad9`）新增 `ShellCompileScope` / `PreparedShellScript` / `prepare_shell_script` / `execute_prepared_shell_script` 及 `ace.shell/stale-prepared` 校验；在 `auto-shell`（`403c087c8961b2074f16929bdddc744d01245542`）接入 `AvSession`（`session_id` / `schema_epoch` / `close()`）、`PreparedSessionCache`（FIFO 64 项上限）、`ASH_AV_REUSE=0` / `ASH_AV_REUSE_TRACE` 与 `Shell::close_av_session()`（`ace.shell/session-closed`），并同步 SD-01（`docs/specs/script-runtime.md`）与 SD-02（`docs/specs/ace-migration/m2-sessions.md`）。验证：`auto-lang-ace-host --lib` 2/2 passed (0.22s)；`ash --test ace_reuse` 2/2 passed (2.82s)，V-01 实测 `compile_events=4 hit_events=7`、`warm_wall_us=[138684, 8837, 9567, 9423]` vs `cold_control_wall_us=[123755, 111635, 126016, 135041, 124543]`（热路径约 9 ms，较冷路径 ~124 ms 跳过编译且无 AutoVM fallback）；`auto-shell --lib script_session` 19/19 passed；`ash --test ace_script` 27/27 passed (5.60s)；`ash --test command_result` 4/4 passed (1.62s)；`ash --test ace_repl` 6/6 passed (27.92s)。
2026-12-04，`stage: review | plan_id: PLAN-088 | plan_revision: 1 | outcome: pass | next: merge/T-05`。独立复审员核查冻结提交 `94e8ab89d4` 与 `403c087`，确认 AC-01..05、V-01..04、`ShellCompileScope`/`PreparedShellScript` 公共接口卫生及 SD-01/SD-02 文档一致性全部通过，无 workaround 或残留缺陷。
2026-12-04，`stage: merge | plan_id: PLAN-088 | plan_revision: 1 | outcome: pass | next: done`。已合入 `auto-lang` `master` 与 `auto-shell` `main` 并归档至 `docs/plans/archive/088-ace-av-interactive-reuse.md`。交付后续 AJ/AC 的基准与限制：(1) 编译缓存按 `(session_id, schema_epoch, target, capabilities, av_semantics, source_sha256)` 精确命中，仅当 carried block 或 binding key/类型判别式变化时递增 `schema_epoch`；(2) 单 Shell 缓存上限为 64 条 FIFO，`PreparedShellScript` 不携带宿主/值/取消态，可安全跨提交复用但受限于同会话精确源码/schema 匹配；(3) `ASH_AV_REUSE=0` 可作为后续回归与 A/B 性能对照开关。

## 10. 待澄清事项

可用复用接口、会话资源上限及是否需要跨仓生产者，由 T-01 的有界探针决定。Windows 验收可先行，Linux 复验在 PLAN-086 接通后另行安排。
