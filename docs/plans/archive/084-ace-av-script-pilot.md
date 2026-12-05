---
plan_id: PLAN-084
status: archived
completion_kind: delivered
feature_name: AutoShell AV 脚本接入试点
author: [agent]
created_at: 2026-11-28T08:15:23+08:00
updated_at: 2026-11-29T19:10:00+08:00
plan_revision: 1
current_step: 6
total_steps: 6
supersedes_spec_components: []
new_spec_components:
  - docs/specs/script-runtime.md
touched_goals: []
---

# PLAN-084 — AutoShell AV 脚本接入试点

## 0. 变更摘要

在 Windows 的真实 `ash` CLI 中接入可显式选择的 ACE/AV 执行路径。先证明标准输入脚本能调用 Rust Shell 并访问管道记录，再跑脚本文件和真实终端里的交互会话。首轮向 auto-lang 的 PLAN-984/SHELL 提交对应证据。

## 1. 目标

- `ash -s` 和 `ash <file.ash>` 能用 AV 执行同一试点脚本。脚本使用现有语法进行文本捕获、访问结构化结果和报告失败。
- 交互式 AutoScript 能在同一 Shell 中多轮读写状态。执行中按 Ctrl-C 后能回到提示符，已启动的前台子进程得到回收。
- AV 选路、权限、错误和会话清理可独立验证。Windows 为首验平台。
- 发布默认切换、旧引擎退役、完整旧脚本兼容、其他平台、GUI/Agent 迁移以及 A2R/AJ/AC 交付另行验收。普通 `ash -c` 作为 Rust 命令路径的回归对照。

## 2. 架构方案

沿 [设计 041](../../../designs/041-ace-script-runtime.md) 在 `auto-shell` 的脚本执行边界接入 ACE。CLI 进程显式选 AV，Rust Shell 保有命令执行和终端。批处理使用合适的公开工程或脚本入口，交互使用满足试点能力的公开 AV 会话。具体接口及两入口的复用方式由 T-01 根据真实行为确定。

脚本侧保留 `system()` 文本捕获与 `>` 结构化查询的区别。回调经原 Shell 权限和执行路径，AV 执行错误终止本次求值并按入口契约报告。执行过程不尝试换引擎重跑。原 CLI 默认仍选择旧路径，先用显式候选完成验收。

## 3. 技术栈

- 产品入口为 [`ash` crate](../../../ash/ash/Cargo.toml)，宿主实现位于 [`auto-shell` crate](../../../ash/auto-shell/Cargo.toml)。沿用现有 Rust 命令、Atom 管道和终端。
- ACE 候选接口来自 auto-lang 的 `auto-lang-core` 和 `auto-lang-ace-host`。以发布在主线的公开嵌入接口与 T-01 的真调用为依据。
- 回归沿用 Cargo 集成测试及生成的 `CARGO_BIN_EXE_ash`。Windows 交互入口使用可发送真实 Ctrl-C、可观察进程状态的终端或 ConPTY。

## 4. 需求分析与背景调查

**授权范围**为修订 auto-shell 设计和相关文档并起草首轮计划。2026-11-28 用户确认 AV 是长期动态执行层，热点以后由 AJ 和 AC 接管。当前任务交付为设计和计划文档。

**执行授权**（2026-11-28，`/goal 完成计划084`，经 `/auto-plan-goal`）：用户授权整条链路——在本计划工作树内实施（含创建）、独立复审、已批准合同内的有界返修，以及合入（规范落盘、归档、清树、落地检查）。该授权不改变目标、验收标准、阈值、兼容承诺、仓库/动作范围或预算；合入仍须绑定当前 `plan_revision` 与已复审提交的最终 `pass`。

**授权扩展**（2026-11-28，第 13 轮，用户经结构化提问答复）：

1. 解除方向选 §10 的 (a)：补 auto-lang 接口，保持本计划的目标与验收不变。
2. 实施方：授权本会话在 auto-lang 另起计划（经 auto-plan-new，含 ISA 评审），在独立工作树实施并落主线，再回到本计划。
3. 分支提交去向：现在单独合入 main。先走独立流程——对当前依赖主干重新验证、独立复审，再 ff-only 落地。main 检出上与本计划无关的未提交改动（`editor_overlay/mod.rs` 的 F5 别名与 `README.md`）不属于本计划，落地不触碰它们；它们的归属仍需其属主处理。
4. 计划起草文档（本计划文件、`designs/041`、`NEXT.md`、`roadmap.md`、`for-internal.md`、`designs/037`）尚未入库，由谁提交用户未答复，仍待定。

- auto-shell 主线基线为 `46bf489753ac`。[`main.rs`](../../../ash/ash/src/main.rs) 的 stdin、脚本文件和交互分支分别创建或持有 Shell。[`shell.rs`](../../../ash/auto-shell/src/shell.rs) 用 `AutovmReplSession` 求值，并从会话读变量、函数和显示结果。[`host.rs`](../../../ash/auto-shell/src/host.rs) 的旧桥限定在调用线程和求值期间。
- [设计 039](../../../designs/039-shell-structured-interop.md) 和 [PLAN-082](082-shell-structured-interop.md) 定义了原脚本的捕获与命令块行为。试点用同一源码，保留独立预期。现有 `ash` 的输出作为对照。
- auto-lang 调研基线为 `7a6aab5a4a67`。该仓 PLAN-984/EMBED 已实测通用宿主、项目入口、有限的会话隔离与权限拒绝，PLAN-985 的 M2A-08 已有主线收据 `95c7fbad8`。PLAN-984/SHELL 仍待验收。其完整范围还包括原闭包、`try/catch`、结构化管道和产品回归。本试点按实际覆盖行交证据。
- auto-lang 的 `docs/specs/ace-migration/m2-os-apps.md` 记录了参考工程入口对 argv/stdin 的具名拒绝。这里的 `ash -s` 应由 Shell 读 stdin 得到源码，再交 ACE。`docs/specs/ace-migration/m2-sessions.md` 所述参考会话以 int/bool 为主，未覆盖本试点要求的持久文本、结构化值和宿主回调。取消、状态和回调需由 T-01 核实适用路径。
- auto-shell 当前无 `docs/specs/`。现有设计与源码用于确定当前行为，本计划拟在交付时新增脚本运行时规范。

## 5. 详细设计

- **选路与输入。** 在 CLI 启动时选择脚本执行层。T-01 冻结试点开关及失败诊断，并登记参与的 CLI 入口。未选择候选时沿当前默认路径。显式选择 AV 后，能力缺失、拒绝和运行错误由该路径报告。复用现有脚本预处理，使 `>` 语法糖走同一套展开规则。
- **值和错误。** 试点固定 UTF-8 文本、Shell 退出状态及能在脚本里索引和访问字段的记录数组。以 [设计 039](../../../designs/039-shell-structured-interop.md) 的可观察行为为基准。对空结果、权限拒绝和绑定或求值失败分别记录预期。继续由 Shell 决定输出目的地、脚本退出和诊断呈现。
- **回调、状态与取消。** 回调仅能访问当前求值关联的 Shell 及其权限。T-01 核查 ACE 执行与回调的线程、请求/会话生命周期、取消和关闭。T-02/T-03 实现对应所有权边界。已关闭或取消的请求不能触发迟到的 Shell 动作。试点中的读写和进程效果必须走现有 Shell 策略，权限未绑定时明确拒绝。
- **能力核对。** T-01 用同一真实脚本的最小组成验证文本、记录、回调、会话持久和取消所用的公开接口，并记录提交、实际接口、输出、错误、线程以及剩余缺口。若能力只能在互不组合的专用入口运行，报告缺失公共接面和最小复现，按相应 auto-lang owner 交接。受影响的 T-02/T-03 验收等接口可用后继续。

### 规范增量

| delta_id | 操作 | 目标 | 当前与交付规则 | 理由 | 验收 |
|---|---|---|---|---|---|
| SD-01 | add | `docs/specs/script-runtime.md` | 从设计决策补为已实测的 CLI 选路、Shell 回调/值、错误、会话、取消和平台契约，逐项注明支持范围 | 给发布、嵌入消费者和后续 AJ/AC 行为回归提供依据 | AC-01～05 |

## 6. 测试设计

以下均为拟执行。T-01 在隔离目录冻结实际开关、栈版本和测试调用。T-02/T-03 将正反例接到真实 CLI。新回归目标拟为 `ash/ash/tests/ace_script.rs`，可并入现有等价目标。按稳定用例 ID 保留具体入口与结果。

| 用例 | 验收 / 实施 | 输入和实际入口 | 独立预期 |
|---|---|---|---|
| V-01 | AC-01 / T-02 | 在隔离目录放 `a.txt`、`b.txt`，同一份脚本分别送入 `ash -s` 和 `ash <file.ash>`。脚本用 `var rows = > ls \| sort .name`、读取两个 `.name` 字段，并用 `system("echo marker")` 捕获文本。 | 观察到公开 AV 执行入口和两类 Rust 回调。stdout 为 `a.txt:b.txt\nmarker\n`（允许平台换行差异），stderr 为空，退出 0。 |
| V-02 | AC-02 / T-02 | stdin 试点脚本通过 `system()` 尝试在 `--read-only` 下创建隔离标记文件。另用合法空查询、无效 Auto 代码及显式不可用的 AV 宿主测试拒绝。 | 权限拒绝和源码/宿主错误有 stderr 诊断且非零退出，标记文件不存在。合法空查询结果为空数组且成功。失败的脚本不会被换到 AutoVM 重跑（追踪记录是判据）；单条命令内部经 PowerShell 的解析链是 Shell 既有行为，不是脚本重跑（第一轮复审 R-06、R-14 后改写）。 |
| V-03 | AC-03 / T-03 | 在真实终端启动候选 `ash`，通过 F2 提交定义文本（以及 `int`、`bool`、`float`、函数、`type`）的片段，下一次提交读取文本并访问宿主管道记录；其间插入失败的、`exit` 的、不可携带的提交与后到的 `type` 声明。另开会话验证隔离。 | 同一会话输出预设 UTF-8 文本和所选记录字段（及标量、函数、类型的使用结果）。新会话无法读取前一会话的绑定。失败的、`exit` 的、不可携带的提交之后，先前成功的绑定仍可读取，它们自己声明的绑定与函数不存在；后到的 `type` 声明可用。 |
| V-04 | AC-03 / T-03 | 在同一交互候选会话运行经 Shell 启动可控前台测试子进程的脚本，等待该进程发出就绪信号、再等到晚于车道缺省墙钟（2 秒）的 2.5 秒后发送 Ctrl-C。 | 观察到对应子进程已退出并完成回收，取消后的后续宿主动作没有产生预设副作用，提示符恢复且下一次合法执行成功。关闭后到达的回调同样没有副作用。 |
| V-05 | AC-04 / T-04 | 在隔离目录运行正常 Rust `ash -c` 管道，分别开启和关闭候选选项。运行现有管道及 CLI 测试。 | 原命令结果、stderr 和退出行为按现有预期通过。缺平台或终端环境的用例具名记录。 |

现有回归入口为 `cargo test --manifest-path ash/Cargo.toml -p auto-shell` 和 `cargo test --manifest-path ash/Cargo.toml -p ash`。新增目标落地后用 `cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script` 重放相应集成用例。自动化终端驱动与命令由 T-03 固化。测试使用隔离的 cwd、配置和进程，取实际引擎观察、stdout、stderr、退出码以及资源终态。

## 7. 验收标准

| ID | owner_stage | 通过条件 |
|---|---|---|
| AC-01 | work | V-01 从两个真实 CLI 入口跑通。相同 Auto 源经 AV 执行，准确观察 Rust 宿主的文本与结构化结果。 |
| AC-02 | work | V-02 按独立断言区分空结果、权限拒绝和执行错误。失败后的文件状态和调用计数符合预期。 |
| AC-03 | work | V-03/V-04 通过真实终端验证状态、会话隔离、取消后资源回收与继续使用。 |
| AC-04 | work | V-05 按现有判据通过，冻结验证命令、平台、Shell 和 ACE 版本，说明可回交 PLAN-984/SHELL 的逐项证据。 |
| AC-05 | review | 独立重放 V-01～05，核对正反例、引擎归属、资源终态和 SD-01 与实现的对应关系。 |
| AC-06 | merge | 交付提交与复审证据对应，规范和归档计划可读，PLAN-984/SHELL 收到可定位的证据与未覆盖项。 |

## 8. 执行步骤

着手实施时，在当前工具提供 TODO 跟踪的情况下先登记这些任务 ID。拟使用 `D:/autostack/.wt/shell-084/auto-shell` 和分支 `codex/shell-084-ace-av`。T-01 就绪，实际 worktree 与基线由执行阶段确认。

- [x] T-01 核对 AV 嵌入接口
  - owner_stage: work。用现有 Rust CLI 与已交付 ACE 嵌入接口做有界探针，给出 §5 所列接口和能力结论，冻结 V-01～05 的候选开关、入口及观察方法。V-01/V-03/V-04 的实际缺口有归属和最小复现。关联 AC-01～03。
  - 2026-11-28 完成，证据见下方「T-01 冻结记录与能力核对」。结论：文本/console/取消可用；**带文本或记录载荷的宿主回调车道、可携带文本的会话车道在 auto-lang 主线公开接口上缺席**（ACE-CB-1、ACE-CB-2、ACE-REC-1、ACE-SES-1、ACE-SES-2），V-01～04 所需能力缺口已具名并附最小复现，归 auto-lang。按 §5「受影响的 T-02/T-03 验收等接口可用后继续」，T-02～T-06 本轮未实施，验收条件不变。附带交付：基线修复提交 `a68d4aa`（§8.1）。
- [x] T-02 接入批处理脚本
  - owner_stage: work。依赖 T-01 的批处理和宿主结果。接 `-s` 和脚本文件，交付文本捕获、管道结构化值、权限、诊断和退出行为。跑 V-01/V-02，兑现 AC-01/02。
  - **部分交付，未完成**（2026-11-28，`0616b05`）：切片 A——不依赖回调接口的选路、诊断、退出与零回退，见 §8.7。文本捕获与管道结构化值依赖宿主回调车道（ACE-CB-1、ACE-CB-2、ACE-REC-1），V-01/V-02 未兑现；按 §5 等接口可用后继续。
  - **2026-11-28 完成**（`491731f`，规范 `f052702`）：auto-lang PLAN-1150 交付宿主回调车道后，`av` 候选换到它的公开桥 `run_shell_script`。V-01 从两个入口通过（试点脚本的 `>` 结构化查询与 `system()` 文本捕获），V-02 的权限拒绝、宿主失败、空查询、源码错误各自可辨且没有回退。实测记录见 §8.10。
- [x] T-03 接入交互会话和取消
  - owner_stage: work。消费 T-01 的会话与取消结论，复用 T-02 的回调和权限。固化真实终端驱动，跑 V-03/V-04，兑现 AC-03。
  - **2026-11-29 完成**（代码 `563928e`、`b018b01`，规范 `0f636e0`）：auto-lang PLAN-1157 交付状态携带内建后，`ash --script-engine av` 的交互会话按提交携带绑定（前导源码还原块声明、类型化读取还原绑定、保存尾巴交出每个绑定，只有成功的提交改变会话）；Ctrl+C 取消在途回转——子进程被回收、取消点之后的宿主调用不发生、提示符回来、会话继续可用。V-03/V-04 在真实控制台上通过（`ace_repl` 3 例全绿，5.14s），实测记录见 §8.11，SD-02 已按实测写进规范（§2～§8）。
- [x] T-04 跑回归并准备证据
  - owner_stage: work。依赖 T-02/T-03。跑 V-05 与全部本计划用例，记录独立预期和两仓提交身份，起草 SD-01 及供 PLAN-984/SHELL 使用的逐项证据。兑现 AC-04。
  - **部分交付，未完成**（2026-11-28，`082bb09`）：SD-01 草稿 `docs/specs/script-runtime.md` 的稳定部分（选路、预处理、结局、观察面、平台、逐项支持范围与当前方言）；V-05 的 `-c` 对照一条已通过（§8.7）。见 §8.8。Shell 回调、结构化值、会话与取消四项在规范中标「未支持」；全部用例的重放与 PLAN-984/SHELL 逐项证据仍依赖 T-02 余下部分与 T-03。PLAN-984/SHELL 的逐项覆盖表已按当前状态起草（§8.9，`f515da6`）。
  - **继续交付，未完成**（2026-11-28，`f052702`）：SD-01 按 T-02 余下部分的实测改写——宿主回调与结构化值改为已交付（新的 §6），`exit` 的退出码、策略拒绝的结局、新车道的方言都按实测写明；§8.9 的覆盖表同步更新。会话与取消两项仍标「未支持」，等 T-03。
  - **继续交付，未完成**（2026-11-29，`0f636e0`）：SD-02 把会话与取消两项按 T-03 的实测改为已交付（规范新的「会话携带」「取消」两小节，§2、§3、§4、§5、§7、§8 同步）；§8.9 的「取消子进程回收」改为已覆盖。余下：全部用例的重放与 PLAN-984/SHELL 的逐项证据。
  - **2026-11-29 完成**（代码尖端 `8b68213`，其后只有文档提交）：全部用例在当前尖端重放——`ace_script` 14 例、`ace_repl` 3 例全绿，`-p ash` 175 例全绿，`-p auto-shell` 819 过 1 红（既有的 `test_auto_expression_execution`）；五个受控变异各让恰好一条对应用例变红；验证命令、平台、两仓提交身份与 PLAN-984/SHELL 的逐项证据见 §8.12 与 §8.9。兑现 AC-04。
- [x] T-05 独立复审
  - owner_stage: review。基于冻结提交重放 V-01～05，核对 AC-01～04、受影响入口及 SD-01。兑现 AC-05。
  - 第一轮（对 `fcf1929`）、第二轮（对 `2ab59de`）、第三轮（对 `20ea977`）、第四轮（对 `c8eac30`）、第五轮（对 `18ae499`）、第六轮（对 `03939e4`）、第七轮（对 `da5d5d7`）、第八轮（对 `acf8b52`）、第九轮（对 `7a1e958`）、第十轮（对 `cf58d1f`）、第十一轮（对 `864c9e0`）、第十二轮（对 `ff6b0b8`）与第十三轮（对 `0216fe4`）都是 `needs_fix`，发现与返修见 §8.13～§8.26 与 §9。
  - **2026-11-29 通过**（第十四轮，评审 `e022e9b`，规范 `313aa7f`）：`VERDICT: pass`，绑定 `plan_revision: 1`、`reviewed_commit: e022e9b`。V-01～V-05 与四套件重放绿（`ace_script` 22、`ace_repl` 5、`-p ash` 184/1 既有、`-p auto-shell` 827/1 既有），R-82 的全部形状在四条通路上被拒且不落盘，`0216fe4 → e022e9b` 的字节级变异让新用例变红。三条备注（R-87～R-89）只涉及措辞与证据质量，已在送审后的文档提交里按建议处置，见 §8.27。兑现 AC-05。
- [x] T-06 合入和归档
  - owner_stage: merge。核冻结结果与规范，归档时更新计划及关联文档内的相对链接，交付 PLAN-984/SHELL 引用。兑现 AC-06。
  - **2026-11-29 完成**：落地 `1eaa7b9`（ff-only；rebase 后 59/59 逐补丁相等），归档提交 `b7a03c6`（`status: archived`、`completion_kind: delivered`、计划内与指向本计划的链接改写），merge 收据 `PLAN-084:r1` 见 §9；清理：worktree `D:/autostack/auto-shell/.worktrees/plan-084-dev` 移除（wt-guard clean、构建产物随之删除）、分支 `plan-084-dev`（曾为 `1eaa7b9`）删除、`plan-artifacts/plan-084/` 按 2026-10-31 的 delete-at-merge 裁定整 scope 删除（357 MB；每轮评审结论、哈希、时长、变异与探针结论已折叠进 §8.13～§8.27 与 §9），registry 无新增持有。AC-06 兑现；PLAN-984/SHELL 的逐项证据与未覆盖项见 §8.9 与 §10。

### T-01 冻结记录与能力核对（2026-11-28）

执行授权见 §4。原始证据在仓外 `D:/autostack/plan-artifacts/plan-084/`（不入库），本节是其耐久摘要。

#### 8.1 身份

- auto-shell：worktree `D:/autostack/auto-shell/.worktrees/plan-084-dev`，分支 `plan-084-dev`，base `46bf489`，当前提交 `a68d4aa`（基线修复）。§8 草拟的 `.wt/shell-084` 与 `codex/…` 未采用：沿本仓 082/083 惯例，依赖经 `.worktrees/` 组级既有 junction 解析到各仓主干检出。
- auto-lang：主干检出 `master` @ `91c89c82927df9cb9eca605acec3ae7e15ee8550`（代码路径干净，仅 docs 有未提交改动）。自调研基线 `7a6aab5a4a67` 起，`crates/auto-lang-ace-host`、`ace_entry.rs`、`ace_session.rs` 零改动，变动只在 `experimental/ace` 引擎内部。
- auto-ai：主干 `main` @ `2f60fb88`。平台 Windows x64，rustc 1.98.0。
- 探针：仓外 consumer `plan-artifacts/plan-084/probe`（path deps 仅 `auto-lang-core` 与 `auto-lang-ace-host`），9 条腿 101 条记录。重放：在该目录 `cargo build` 后 `p084-ace-probe <boot|value|console|sys|text|provider|cb|gap|session|all> <scratch>`。记录文件 `t01-probe-records.log` sha256 `b01a44c331afc3e982034d8e805b4ff43d66d42a53e14b3291c6c687a54788a3`；探针源 `probe/src/main.rs` sha256 `23de288c40fe98b596f96bc4e717725e4ce361a5ea642bbf981e1cf27a0ea018`。

#### 8.2 基线修复（计划外前置，auto-shell 侧）

主线基线 `46bf489` 在当前 auto-lang 主干上**无法解析依赖**：`ash/ash/Cargo.toml` 与 `ash/auto-shell/Cargo.toml` 仍声明 `auto-lang` 的 `with-file-history`，该特性已由 auto-lang PLAN-901（`3a04f0d24`，2026-10-31）删除；lock 仍钉 `auto-lang 0.1.0`（现为 0.2.0）。「现有 Rust CLI」因此编不出来，V-01～05 均无对照。

修复（`plan-084-dev` @ `a68d4aa`，提交说明 `fix(build)`）：

1. 两处 `auto-lang` 依赖去掉 `features = ["with-file-history"]`。
2. `auto-shell` 增加直接依赖 `auto-lang-core`；`shell.rs` 的 `auto_lang::error::AutoResult` 改为 `auto_lang_core::AutoResult`（兼容 crate 已不公开导出 `error`）。这是全工作区唯一的源码报错（E0603）。
3. `ash/Cargo.lock` 随 auto-lang 主干刷新。

真实 CLI 的旧路径对照（隔离 cwd，仅 `a.txt`、`b.txt`；脚本在 cwd 之外）：

| 用例 | 入口 | stdout | stderr | exit |
|---|---|---|---|---|
| O1 试点脚本 | `ash -s < pilot.ash` | `a.txt:b.txt\nmarker\n` | 空 | 0 |
| O2 试点脚本 | `ash pilot.ash` | `a.txt:b.txt\nmarker\n` | 空 | 0 |
| O3 改写体 | `ASH_DUMP_BLOCK=1` | — | 见下 | 0 |
| O4 `--read-only` 下 `system("touch probe-marker.txt")` | `ash -s` | `\n` | `Error: security: write command 'touch' blocked by --read-only [rule=read-only]`；标记文件未创建 | **0** |
| O5 `var rows = > nosuchcmd_zz \| sort .name` | `ash -s` | `len=0\n` | PowerShell「找不到命令」文本 | 0 |
| O6 非法 Auto 代码 | `ash -s` | 空 | `Error: aborting due to 1 previous error` | 1 |
| O7 空脚本 | `ash -s` | 空 | 空 | 0 |
| O8 `ls \| sort .name` | `ash -c` | 表格（ANSI） | 空 | 0 |

O1/O2 与 V-01 的独立预期一致。O3 改写后的程序体：

```
var rows = shell_query("ls | sort .name")
print(rows[0].name + ":" + rows[1].name)
var marker = system("echo marker")
print(marker)
```

O4 与 O5 是**现有**脚本路径的行为（`system()` 把错误吞成空串、不闩锁 `script_had_error`；未知外部命令回退到 PowerShell），不在本计划修改范围。但 V-02 要求 AV 路径「权限拒绝……非零退出」，AV 路径不得照搬 O4。

**单独落地**（2026-11-28，用户选定「现在单独合入 main」，见 §4 授权扩展）：

- 落地前验证：在临时检出 `.worktrees/verify-084-baseline`（已移除）上，对 auto-lang 主干 `dca68441d` 重新验证 `a68d4aa`。`cargo build --locked -p ash` 通过（2m02s），lock 未被改动；`cargo test --locked --no-fail-fast -p auto-shell` 804 通过 / 1 失败，`-p ash` 157 通过 / 1 失败，失败项与 §8.6 相同，无新增。
- 独立复审（另一上下文，只读静态审查）：无 FAIL。确认了上游事实（`with-file-history` 由 `3a04f0d24` 删除且此前已是空特性；`error` 自 `0cc618dad` 起不再公开导出；直接依赖 `auto-lang-core` 不可避免）、diff 恰如所述、lock 无悬空引用。它指出 `ash/Cargo.toml` 头注释两处过时，已用后续提交更正。
- 落地：main 由 `46bf489` 快进到 `3b8352a`，即 `a68d4aa` 加只改注释的 `3b8352a`。main 检出上无关的未提交改动原样保留。
- 落地后检查：`ash` 不在 PATH，主检出没有 target 目录，也没有发行产物，因此没有需要重建的过期构建物。临时工作树经 `wt-guard.ps1` 报告 clean 后移除，`fix-084-baseline` 分支已删除。
- `plan-084-dev` 仍基于 `a68d4aa`，比 main 的顶端少一个只改注释的提交；T-06 合入时随 rebase 对齐。

复审同时发现、本修复**不覆盖**的相邻坏点，见 §10。

#### 8.3 能力矩阵（真调用）

接口：`run_ace`、`run_sys_script`、`run_ace_text`、`run_ace_project`、`ace_session_create/op`、provider 注册。

| 试点脚本成分 | 公开接口 | 实测 | 记录 |
|---|---|---|---|
| UTF-8 文本：字面量、`+`、`print`/`eprint` | console 车道（grants `console.stdout`、`console.stderr`）；`run_sys_script`；`run_ace_text` | 可用，输出字节经 `AceConsoleReport` 捕获。console 车道接受**顶层语句**；sys 车道要求 `fn main()` | C1–C3、C8、D1–D2、D5、E1–E2 |
| 未授权的 `print` | console 车道无 grant | `Denied(host.unauthorized)`，dispatches=0 | C4 |
| 字符串作为入口返回值 | `run_ace` 纯量车道 | `source.unsupported: type 'str' is not part of this source profile` | B2 |
| 记录数组与字段读取 | sys、console 车道 | sys：`verify.view-escape: an owned field view is only consumed by '.len()' in this profile`；console：`type` 不在 profile；`rows[0].name` 下标写法不在 profile | D4、C5、D6 |
| 宿主回调：文本入、标量出 | foreign provider（`register_source_provider`，真 rustc cdylib） | 可用：`cb_text_len("echo marker")`=11，运行期拼接的 `&str` 亦可；**在调用方线程同步执行**（提供者记录的 tid 与宿主主线程相同）；零参函数不可用（`foreign.arity`） | H1–H3、H5、H7、F2 |
| 同步运行的取消 | `AceRequest.cancel` | 入口预检与**执行中**均被观察：50ms 置位后 50.5ms 返回 `Cancelled`，零输出 | C6、C9、H6 |
| 预算 | `AceRequest.wall` | wall 可调；**指令步数固定 100 万**（`ResourceDenied(InstrSteps)`），请求面不可调 | C7、S24、S26 |
| 会话持久 int/bool | `ace_session_create/op` | 可用；隔离成立；出错后可继续；`fn` 定义可跨提交 | S2–S3、S10–S11、S15–S22 |
| 会话异步取消 | `EvalAsync`、`CancelEval`、`Result` | 不轮询直接取消得 `Cancelled`，会话随后可用；**仅在 `Result` 轮询时推进** | S25–S40 |
| 会话关闭 | `Close` | 迟到 op 得 `session/unknown` | S32–S33 |
| 工程面（参照） | `run_ace_project` | 原 stdlib math 与 text 模块跨包得 4904 | A4 |

**方言覆盖**（console 车道的顶层语句，即今天一份无回调脚本可以包含什么；探针 `dialect` 腿，记录 `t01-probe-dialect.log`）：

| 写法 | 实测 | 记录 |
|---|---|---|
| 顶层 `var`（int/str/bool 推断）、重新赋值、负数 | 可用 | K01、K02、K06、K26、K27 |
| `print`/`eprint`：int、str、bool、UTF-8 中文、转义 | 可用；`print` 追加换行 | C1–C3、K15、K16、K25 |
| 字符串 `+`、`==`、`&&`、`||`、`if/else`、`//` 注释 | 可用 | K02、K06、K19、K23–K25 |
| 带类型标注的 `fn` 与调用 | 可用 | K03 |
| `for <条件> {}`、`.len()` | 可用 | K05 的提示、K08、K26 |
| 整数除法 | 截断：`7 / 2` 得 3 | K17a |
| 无类型参数或隐式返回的 `fn` | `source.unsupported: function return type annotation (int/i32/bool or a record type) is required` | K04、K20 |
| `while` | `source.unsupported: 'while' is not part of this source profile; conditional loops use for <condition> { ... }` | K05 |
| `for … in`、列表字面量 | `source.syntax` | K07、K09、K28 |
| 浮点字面量 | `source.unsupported: suffixed/radix/float numeric literal 7.5 is not part of this source profile` | K17b |
| `.to_uint()`、`.split()`、`.lines()` | `bind/source.undefined: no builtin method … in this profile` | K18、K21、K22 |
| `rows[0].name` | `source.syntax: method .name requires parentheses` | K10 |
| `system(…)`、`exit(…)` | `bind/source.undefined: no function named …`。整份程序在执行前被拒，排在前面的 `print` 也不输出 | K12、K14 |

仓内 35 个示例脚本全部依赖宿主回调（`system(`、`>` 形态或 `exit(`）；无回调脚本目前只有自写的最小样例。

#### 8.4 缺口、最小复现与归属

缺口均在 auto-lang `91c89c82` 主线的公开接口上真调用复现，记录号可直接重放。

| 缺口 ID | 影响 | 最小复现（实测原文） | 归属 |
|---|---|---|---|
| ACE-CB-1 宿主回调无文本或记录返回车道 | V-01（`system()` 文本捕获、`shell_query()` 记录数组）、V-02（权限拒绝、空查询） | provider 源 `pub fn system(cmd: &str) -> String` 得 `rust-import.owned-text: fn 'system' returns an owned String; owned text crossing needs the allocator lane (T-13/T-15)`（G1）；`-> Vec<i32>` 得 `rust-import.owned-list`（G2）；`-> Row` 得 `rust-import.domain: importable returns are i32, bool, Option<i32>`（G3）；两个 `&str` 入参得 `rust-import.domain: two view parameters`（G4） | auto-lang：`auto-bindgen::rust_import` 返回域与 foreign 车道，或 `HostCall` 指令扩展 |
| ACE-CB-2 回调不可与 console 组合，且依赖 rustc 产物 | V-01 同一脚本既回调又 `print` | `Denied(ace.console/foreign-unsupported: console+provider composition is outside the frozen T-02 surface)`（F3、H4）；provider 须经 `register_source_provider` 调 rustc 生成 cdylib（H1，326–575ms） | auto-lang `auto-lang-ace-host` |
| ACE-REC-1 记录字段视图不可作为文本消费 | `rows[0].name` 参与拼接输出 | sys 车道 `rows.get(0).name + ":" + …` 得 `verify.view-escape: an owned field view is only consumed by '.len()' in this profile`（D4） | auto-lang ACE 前端 profile |
| ACE-SES-1 会话车道仅 int/bool 标量，无 console 与回调 | V-03（文本、记录状态）、V-04（经 Shell 启动子进程） | `Eval "var s str = \"a.txt:b.txt\""` 得 `session.edit/SignatureOrContextDrift`（S4）；`Eval "\"a.txt\""` 得 `session.edit/InvalidEdit: … string literal "a.txt" is not part of this source profile`（S7）；`system`、`shell_query`、`print` 同样被拒（S9、S12–S13） | auto-lang `session_bridge`（m2-sessions 已登记的边界） |
| ACE-SES-2 会话同步取消仅入口预检，异步仅在轮询时推进 | V-04（Ctrl-C 中断阻塞在宿主回调里的求值） | `Eval{cancel: 已置位}` 得 `Cancelled`（S23）；`EvalAsync` 后 200ms 不轮询，首次 `Result` 才得到结果（S39–S40） | 同上 |
| ACE-LIM-1 指令步数预算不可经请求调整 | 真实脚本的规模上限；不阻断试点脚本 | console 长循环得 `ResourceDenied(InstrSteps: execution exceeded 1000000 instruction steps)`（首轮 C7、S24；S26） | auto-lang `ace_entry` 请求面 |
| ACE-DIALECT-1 AV console profile 与 ash 脚本方言不对齐 | 无类型函数、`while`、`for … in`、列表字面量、浮点、字符串方法均不可用；仓内示例脚本因此都跑不了 | 见 §8.3 方言覆盖（K04–K28） | auto-lang ACE 前端 profile。完整旧脚本兼容按 §1 另行验收；试点脚本只涉及 `rows[0].name`，已含于 ACE-REC-1 |

名为 `system`、`shell_query` 的 native 在任何车道都不存在：sys 车道得 `source.module-symbol: app::main: unknown function 'system'`（D3）。

上游已知背景：auto-lang PLAN-982 §9（2026-11-18 round 52）为 `read_line()` 得出同一结论——MIR 的 `HostCall` 是单实参、`Unit` 返回指令，「零参、带返回值都直接不合规」，属 ISA 级扩展，须单独立项与 ISA 评审；`docs/plans/KNOWN-DEBT-AND-RISKS.md` L184–186 登记了「多字段宿主返回」债务（owner 981，与 UI058 联冻）。auto-lang 近期在途计划 1135–1149 未覆盖本缺口。

对 PLAN-084 的影响：§5 规定「受影响的 T-02/T-03 验收等接口可用后继续」。T-02、T-03 与依赖它们的 T-04～T-06 本轮不实施，验收条件保持不变。

#### 8.5 冻结：候选开关、入口与观察方法

供 T-02/T-03 在接口到位后执行。

- **候选开关**：全局 CLI 标志 `--script-engine <autovm|av>`，预扫描（同 `--json`，可出现在任意位置）；默认 `autovm`，现路径不变。未知值时输出 `ash: unknown script engine '<x>'` 并以 2 退出，脚本不执行（对齐上游门口的具名拒绝，不做默认切换）。`-c` 是 Rust 命令路径而非脚本入口，标志对其无效应（V-05 对照）。
- **入口**：`ash -s`、`ash <script>`，以及交互态 F2 AutoScript 编辑器的提交（`Repl::execute_script_with_header` → `Shell::execute_script_content`）。三者共用脚本预处理层，`>` 五形态的展开规则不变。切片 A 只接通前两个入口；交互态在 T-03 交付前以具名用法错误拒绝（§8.7）。
- **观察方法**：
  - V-01、V-02：集成测试 `ash/ash/tests/ace_script.rs` 以 `CARGO_BIN_EXE_ash` 起真实进程，隔离 cwd（pid 限定目录），取 stdout/stderr 字节、退出码与文件系统终态。
  - 引擎归属与零回退：环境门控追踪 `ASH_ENGINE_TRACE=<file>`，每次脚本引擎派发追加一行 `engine=<av|autovm> entry=<stdin|file|repl|command> outcome=<…>`。候选用例断言恰一行 `engine=av`、零行 `engine=autovm`；失败路径（权限拒绝、源码错误、宿主错误）之后无重试派发、无副作用文件。
  - 改写体核对沿用 `ASH_DUMP_BLOCK=1`（O3）。
  - V-03、V-04：真实控制台驱动，候选为 ConPTY（`CreatePseudoConsole`，向输入管道写按键记录与 `\x03`）；备选 `AttachConsole` 加 `GenerateConsoleCtrlEvent`。由 T-03 固化。就绪信号为受控子进程先落标记文件再长睡；断言子进程已退出、取消后的宿主动作无副作用、提示符恢复且下一次合法执行成功。
  - 若最终接口沿用 provider 车道，预编译产物按测试纪律放在显式预构建阶段，日常测试不得调用 rustc。

#### 8.6 本轮测试记录

| 模块 / 实际范围 | 结果与计数 | 准备（构建） | 执行 | 清理 | 总墙钟 |
|---|---|---|---|---|---|
| `cargo test -p auto-shell`（首遍，未带 `--no-fail-fast`） | lib 736 通过 / 1 失败；集成目标未运行 | 未单独计时 | lib 3.85s | 无 | 1m46s |
| `cargo test -p ash`（首遍，未带 `--no-fail-fast`） | lib 135 通过 / 1 失败；集成目标未运行 | 未单独计时 | lib 0.04s | 无 | 9.2s |
| `cargo test --no-fail-fast -p auto-shell` | **804 通过 / 1 失败**；0 跳过 | 复用首遍产物 | lib 3.69s；10 个集成目标合计 2.64s；doctest 0 | 无 | 10.5s |
| `cargo test --no-fail-fast -p ash` | **157 通过 / 1 失败**；0 跳过 | 复用首遍产物 | lib 0.03s；集成目标 36.9s（parity 34.39s、examples_smoke 2.47s）；doctest 0 | 无 | 38.8s |
| 探针 9 腿（仓外工具） | 101 条记录，9 个进程均 exit 0 | 依赖闭包冷构建 2m05s，其后增量 13.8s 与 2.6s | 单腿 <5s | scratch 目录留在 plan-artifacts 作用域内 | 约 8s |

- 占用检查：开跑时机器上另有 PLAN-1149 的 `nextest -p ace-av --test conformance` 与一个 `ace-av` release 构建，均处于执行或收尾阶段（CPU 19%，空闲内存 11.6GB）；本会话构建与测试均限 `-j 6`，等待 0 秒。
- 两个失败均为既有问题，与基线修复和本计划无关，未顺手修改：
  - `auto-shell` `shell::tests::test_auto_expression_execution`：`[1, 2, 3]` 的显示结果为 `<obj#4000000>` 而非 `[1, 2, 3]`（`autovm_persistent.rs:1254`）。auto-lang 主干行为漂移造成的用户可见回归，需单独路由。
  - `ash` `frontend::tail_cmd::tests::spill_writes_readable_unique_files`：两次落盘落在同一毫秒导致文件名相同（今日两遍均失败）。083 归档已记过同一现象。
- 首轮（T-01）新增仓内用例：无，V-01～V-05 未执行。切片 A 的新增用例与 V-05 见 §8.7。

#### 8.7 T-02 切片 A（`0616b05`）

T-02 中不依赖宿主回调接口的部分。用户尚未就 §10 作出选择（本轮的结构化提问未获答复）；这部分在两个解除方向下都要用，且落在已授权范围内，故先行交付。T-02 其余部分与 T-03 保持受阻，验收条件不变。

交付：

- `auto-shell`：`script_engine.rs`（`ScriptEngine{AutoVm,Av}`、`ScriptEntry{Stdin,File,Repl}`）与 `script_engine_av.rs`（AV 执行器）；`Shell::set_script_engine`、`Shell::execute_script_content_as`。`auto-shell` 以目标门控依赖 `auto-lang-ace-host`（该 crate 仅 Windows）。
- 选路：`--script-engine <autovm|av>` 全局标志，默认 `autovm`，现路径不变。未知名或缺值：stderr 用法错误、exit 2、脚本不执行。`-c` 不受影响。
- 预处理复用：同一个 `>` 五形态改写循环的收集模式——`flush_auto_block` 在收集模式下把块并入一个程序，不送 AutoVM。收集时空行与注释行保留为空行，诊断行号与原脚本对齐。
- 执行：一个 `AceRequest`（console 车道，grants `console.stdout` 与 `console.stderr`），调用方线程同步；console 字节写真实 stdout/stderr。
- 结局：`Success` → 退出 0；其余五种 → stderr 一行 `Error: script engine 'av': …`，退出 1。诊断里出现宿主回调名时附提示 `the installed ACE interface has no host-callback lane (PLAN-084 ACE-CB-1)`。
- 具名拒绝的不支持项：预处理期 heredoc 命令行（整份一脚本无法保序）；交互态 `--script-engine av`（T-03 未交付）。非 Windows 目标上 ACE 车道缺席，代码路径同样具名拒绝，本轮未在非 Windows 上执行。
- 观察：`ASH_ENGINE_TRACE=<file>`，每次脚本引擎派发追加一行 `engine=<autovm|av> entry=<stdin|file|repl> outcome=<ok|error|empty|<stage/code>|unsupported/heredoc>`。
- 支持范围：§8.3 方言覆盖。含 `system`、`shell_query`、`shell_run`、`export`、`exit` 的脚本——包括全部示例脚本与试点脚本——在 `av` 路径上执行前整体拒绝。

真实 CLI 实测（隔离 cwd，仅 `a.txt`、`b.txt`）：

| 场景 | `--script-engine av` | 默认引擎（对照） |
|---|---|---|
| 无回调脚本 `print("a.txt:b.txt")`、`print("marker")`，`-s` 与文件 | `a.txt:b.txt\nmarker\n`，stderr 空，exit 0；trace `engine=av entry=stdin` 或 `file`，`outcome=ok` | 未单测 |
| `var x = 7.5` | `text diagnostic `source.unsupported` (line 1 …)`，exit 1 | — |
| `print("before")`、`system("echo marker")`、`print(marker)` | stdout 空；`bind diagnostic `source.undefined` (line 2 …): no function named `system` …` 加提示，exit 1；trace 仅一行 `engine=av` | `before\nmarker\n`，exit 0；trace `engine=autovm … outcome=ok` |
| `> echo hi`、`print("after")` | stdout 空；`no function named `shell_run``，exit 1 | — |
| 试点脚本 | stdout 空，无 `ls` 表格；`text diagnostic `source.syntax` (line 2 …): method `.name` requires parentheses`，exit 1 | `a.txt:b.txt\nmarker\n`，exit 0 |
| `cat <<EOF` heredoc | `heredoc command line `cat` has no ordering-preserving form …`，exit 1 | — |
| 空脚本、仅注释 | exit 0，无输出；trace `outcome=empty` | — |
| `print(1 / 0)`、`print("unreachable")` | `run diagnostic `av.trap/DivByZero` (line 1 …)`，`unreachable` 未输出，exit 1 | — |
| V-05：`ash -c` 三条管道（`ls \| sort .name`、`echo hello`、`nosuchcmd_zz`） | 与默认引擎的 stdout、stderr 逐字节相同，退出码相同；无引擎派发 | 同左 |

测试（`cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script -- --nocapture --test-threads=1`）：

| 新用例 | 行为与判据 | profile | 实测耗时 | 结果 |
|---|---|---|---|---|
| `switch_rejects_unknown_names_and_missing_values` | 未知名、缺值、把选项当值：exit 2，脚本不跑，无派发 | dev/test，真实 `ash.exe` 子进程 | 42 ms | pass |
| `interactive_session_is_refused_by_name_on_the_candidate` | `--script-engine av` 无脚本入口：exit 2，具名信息，无 REPL 横幅 | 同上 | 16 ms | pass |
| `v05_rust_command_path_is_identical_with_the_flag_on_and_off` | 三条 `-c` 管道开关前后 stdout、stderr、退出码相同，无引擎派发 | 同上 | 623 ms | pass |
| `v05_default_engine_still_runs_the_pilot_script` | 默认引擎与显式 `autovm` 下试点脚本输出不变；trace 恰三行 `engine=autovm` | 同上 | 158 ms | pass |
| `av_runs_a_callback_free_script_from_stdin_and_file` | 无回调脚本经 `-s` 与文件（标志在脚本名前后）输出精确一致，trace 三行 `engine=av` | 同上 | 222 ms | pass |
| `av_diagnostics_name_the_unsupported_construct_and_its_line` | `eprint` 落 stderr；浮点字面量得第 2 行诊断并 exit 1；`DivByZero` 使后续语句不输出 | 同上 | 222 ms | pass |
| `av_empty_and_comment_only_scripts_are_no_ops` | 空脚本与仅注释：exit 0，trace `outcome=empty` | 同上 | 67 ms | pass |
| `av_refuses_heredoc_command_lines_by_name` | heredoc 行具名拒绝，什么都不执行 | 同上 | 48 ms | pass |
| `av_bridge_native_is_refused_before_running_and_never_falls_back` | 含 `system()` 的脚本在 `av` 下连 `before` 都不输出、恰一行 `engine=av`；默认引擎对照打印全文 | 同上 | 133 ms | pass |
| `av_gt_forms_never_reach_the_shell_command_path` | `> echo hi` 得 `shell_run` 诊断，无任何输出 | 同上 | 68 ms | pass |
| `av_pilot_script_fails_closed_with_a_single_dispatch` | 试点脚本在 `av` 下 fail-closed，两个入口各恰一行 `engine=av` | 同上 | 143 ms | pass |
| `script_engine::tests::parse_accepts_exactly_the_two_names`、`default_is_autovm_and_names_round_trip`（`-p auto-shell --lib`） | 两个规范名之外一律 `None`；默认 `AutoVm`，名称往返 | dev/test | 两例合计，目标墙钟 0.74s | pass |

- 判据区分力：受控变异（AV 失败后静默回退 AutoVM）使 4 例变红——`av_bridge_native…`、`av_diagnostics…`、`av_gt_forms…`、`av_pilot_script…`；还原后全绿。
- 回归（`cargo test --no-fail-fast`）：`-p auto-shell` 806 通过 / 1 失败，`-p ash` 168 通过 / 1 失败。失败项与 §8.6 相同，无新增。示例脚本冒烟 35/35 通过，说明预处理循环的改动未影响旧路径。
- 构建与执行：工作区首编 1m24s（含 ACE 依赖闭包，一次 E0382 中止）加 13.4s；`ace_script` 目标首跑 1.7s（一次 E0521 中止），通过的一轮合计 3.1s，其中执行 1.75s；回归两入口墙钟 1m53s 与 55.8s，含测试目标构建。
- 占用检查：开跑时另有 8 个 cargo/rustc 进程（CPU 45–56%，空闲内存 10.7–11.3GB）；本会话一律 `-j 6`，等待 0 秒。
- `ash/ash/tests/ace_script.rs` sha256 `ab7793e9eceb508214925de1a08846ae49b4bbf9b46da84e743ae7d2cd8b4395`。

#### 8.8 SD-01 草稿与补充方言证据（`082bb09`）

第 3～5 轮的回执写过「已无可独立推进的工作」，这个判断不准确：T-04 里 SD-01 的稳定部分不依赖解除方向，本轮补上。T-04 其余部分与 T-03 的阻塞不变。

交付：

- `docs/specs/script-runtime.md`（SD-01，本仓首个 module Spec）：范围、引擎选路、入口与预处理、`av` 路径的执行与结局、观察面、逐项支持范围与当前方言、验证入口。宿主回调、结构化值、会话标「未支持」，取消标「未接入」，逐项指向 §8.4 的缺口编号。sha256 `d0373b5301cb943ccb643897ff311ef5cd5428497caa7595e86c23b12b5909ca`。
- 引擎追踪把智能命令的脚本体记为 `entry=command`（`ScriptEntry::Command`），不再与交互提交混同。
- 规范里指向 `designs/041` 与本计划的链接，要等这两份仍未入库的文档提交后才能解析（见 §10）。

补充的方言实测（真实 CLI，`--script-engine av -s`）：

| 写法 | 实测 |
|---|---|
| `fn label(n int) Str { if n >= 2 && n < 10 { return "mid" } return "edge" }` 加顶层 `for i < 4 {}` 循环与 `.len()` | 可用，输出 `mid`、`3` |
| `fn f(name Str) Str { return "hi " + name }`、`fn f() str { return "hi" }`、`fn same(a Str, b Str) bool`、`!` | 可用 |
| 顶层语句之后再声明函数 | `text/source.entry-order: declarations must precede the script statement sequence` |
| `fn echo(name Str) Str { return name }` | `verify/verify.ownership-required`：借用的参数不能当自有值返回 |
| `var x = 7.5`、`while`、无类型 `fn`、`[1, 2]`、`for … in`、`.split()` | 依次得 `text/source.unsupported`、`text/source.unsupported`、`text/source.unsupported`、`text/source.syntax`、`text/source.syntax`、`bind/source.undefined` |
| `print` 与 `eprint` 交错 | 两个流分别缓冲：先全部 stdout，再全部 stderr |
| 长循环 | `resource denied (InstrSteps): execution exceeded 1000000 instruction steps`，exit 1，约 0.5s |

测试（`cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script -- --nocapture --test-threads=1`，14 例全绿）：

| 新用例 | 行为与判据 | profile | 实测耗时 | 结果 |
|---|---|---|---|---|
| `av_dialect_subset_and_its_named_exclusions` | 支持的方言子集精确输出；排除项各得具名诊断，按诊断码与追踪行钉住。首版 8 项（`082bb09`），`f515da6` 补闭包与 `try/catch` 后为 10 项 | dev/test，真实 `ash.exe` 子进程 | 763 ms；补齐后 1075 ms | pass |
| `av_streams_are_flushed_stdout_first_then_stderr` | stdout 为 `out1\nout2\n`，stderr 为 `err1\n` | 同上 | 112 ms | pass |
| `av_instruction_budget_is_a_named_failure` | 超过指令步数上限：后续语句不输出，exit 1，trace `resource/InstrSteps` | 同上 | 338 ms | pass |

- 回归（`cargo test --no-fail-fast`）：`-p auto-shell` 806 通过 / 1 既有失败；`-p ash` 172 通过 / 0 失败。§8.6 记过的毫秒级文件名抖动本轮未复现，确认它是时序性的。
- 构建与执行：`ace_script` 目标一轮合计 44.5s，含 `auto-shell` 重编，其中执行 4.40s；回归两入口墙钟 1m39s 与 1m49s，含测试目标构建。
- 占用检查：本轮开跑前没有按测试纪律单独复查占用，是流程上的遗漏；回归结束后补查为另有 3 个 cargo/rustc 进程、CPU 13%、空闲内存 16.1GB。本会话一律 `-j 6`，等待 0 秒。
- `ash/ash/tests/ace_script.rs` 与 `docs/specs/script-runtime.md` 在 `082bb09` 之后的 `f515da6` 里又各改一处（方言排除补两项）。当前 sha256：`ace_script.rs` 为 `ce31d724b20444f89af96c9f077de862106575e80a91164abf097728578b5051`，规范为 `b952fd3a3995e9838e2705b99983c227d8e5258536d7fb83d76ee6f18b205b04`。`f515da6` 后 `ace_script` 14/14，合计 4.54s；开跑前占用检查为 CPU 21%、另有 4 个构建进程，等待 0 秒。

#### 8.9 PLAN-984/SHELL 逐项覆盖证据（当前状态，`491731f` 规范 `f052702`；`取消子进程回收` 一行按 T-03 更新）

对应 auto-lang PLAN-984 的 V-B-SHELL 与 AC-B-SHELL。逐项说明 084 今天覆盖了什么、没覆盖什么；行首有测试名的可在 `ash/ash/tests/ace_script.rs` 里定位。

| 984/SHELL 验收项 | 084 当前状态 | 依据 |
|---|---|---|
| 原脚本闭包 | **部分覆盖**。带类型的闭包值可用（`fn(x int) int {…}`，打印 42）；无类型闭包 `fn(x) {…}` 是 `text/source.syntax`。换到普通 Auto 源码车道后这一项从不可用变为部分可用 | `av_dialect_subset_and_its_named_exclusions` |
| try/catch | **部分覆盖**。能编译并运行，`try/finally` 可用；语言陷阱（除零）接不住，以 `run/av.trap/DivByZero` 结束。默认引擎上 `try/catch` 可用 | 同上 |
| 结构化管道结果与独立 expected 相符 | **已覆盖**。试点脚本 `var rows = > ls | sort .name` 读两条记录的 `.name`、`system("echo marker")` 捕获文本，在 `av` 上从 stdin 与文件两个入口都得 `a.txt:b.txt\nmarker\n`、stderr 空、exit 0，与默认引擎相同 | `v01_pilot_script_runs_on_av_from_stdin_and_file`；对照 `v05_default_engine_still_runs_the_pilot_script` |
| read-only 拒绝不触写 | **已覆盖**。`--read-only` 下 `system("touch marker.txt")` 在 `av` 上以诊断结束（`shell.denied: security: write command 'touch' blocked by --read-only`）、exit 1，标记文件不存在，其后的语句不执行 | `v02_permission_empty_query_and_errors_are_told_apart_without_fallback` |
| 失败的脚本不换引擎重跑 | **已覆盖（AutoVM 这一半有判据）**。权限拒绝、宿主失败、源码错误的脚本都只有一行 `engine=av` 的派发记录，stdout 为空；受控变异只使 V-02 变红。单条命令内部经 PowerShell 的解析链是 Shell 既有行为，两个引擎相同 | `v02_…` 的追踪断言；§8.10 的变异检查；§8.13 |
| 取消子进程回收 | **已覆盖**。交互候选会话里 `system("ping -n 60 …")` 启动的 `PING.EXE` 在 Ctrl+C（控制台事件）后退出并被回收，取消点之后的 `system()` 没有产生文件，提示符回来、下一次提交成功、Shell 存活，Shell 被结束之后也没有迟到的副作用；被 Ctrl+C 打断的命令不再经 PowerShell/CMD 重跑 | `v04_ctrl_c_cancels_the_run_and_reaps_the_child`（§8.11） |

两点与默认引擎有关的对照，供对方判断「原行为」是什么：

- `--read-only` 下 `system("touch …")` 在默认引擎上打印安全拒绝、不创建文件，但退出码是 0、脚本继续（§8.2 的 O4）；`av` 候选上同一脚本退出 1、其后的语句不执行。V-02 里留有这条对照。
- 仓内 35 个示例脚本依赖宿主回调；回调车道落地后它们在 `av` 上的逐个可用性没有测过，方言差异见 SD-01 §7。

2026-11-29 按同样状态再核一遍：`取消子进程回收` 由 T-03 覆盖（§8.11）；`真实错误不系统 shell 回退` 一行按第一轮复审（R-06、R-14）改名为`失败的脚本不换引擎重跑`并把判据说准；其余各行不变。这份表是当前状态，不是交付；T-04 把它与全部用例的最终重放一起交 PLAN-984/SHELL。

#### 8.10 T-02 余下部分（`491731f`）

承接 auto-lang 的 PLAN-1150（交付提交 `f217fe68e`，已合入其 master）：`shell.host/1` 内建目录与公开桥 `run_shell_script`。本仓的 `av` 候选从 console 车道换到这座桥。

交付：

- `auto-shell`：`script_engine_av.rs` 经 `run_shell_script` 执行一次，`ShellCallbacks` 实现 `ShellHost`——`run`/`shell_run` 走捕获，`query` 走 `execute_query` 并按 `to_json` 的渲染交回记录，`last_status` 读 Shell 的上一次退出码，`export` 写 Shell 的环境。回调都经同一个 Shell、沿默认引擎原生所走的路径，策略、参数插值与渲染不随引擎变。
- 策略拒绝不再被吞成空输出：`Shell::execute_capture_for_av` 与 `execute_query_for_av` 仿智能体入口的做法，压掉 Shell 自己的打印、把拒绝原因作为宿主的拒绝交回。脚本以 `run/av.error` 的诊断结束，CLI 退出 1。默认引擎沿旧行为（拒绝后继续、退出 0），这是既有缺口，本计划不改，规范里写明并留了对照用例。
- `exit(code)`：桥把它交回为 `av.exit`，`ShellHostImpl::request_exit` 走 Shell 既有的退出锁存，CLI 以脚本自己的码退出。
- `shell_run` 捕获的输出由执行器写进 console，按程序顺序（auto-lang 侧 PLAN-1150 第一轮复审 R-01 的修复）。
- 车道换成普通 Auto 源码车道后方言变宽（浮点字面量、列表字面量、`.split()`、无类型函数、带类型的闭包、范围 for），三条旧用例当初钉的是 console 车道，按实测改写：`av_diagnostics…` 的「不支持的构造」从浮点字面量换成 `while`，`av_dialect_subset_and_its_named_exclusions` 的可用集与排除表整表更新，`av_instruction_budget…` 的超限消息换成调度车道的措辞。

真实 CLI 实测（隔离 cwd，仅 `a.txt`、`b.txt`）：

| 场景 | `--script-engine av` | 默认引擎（对照） |
|---|---|---|
| 试点脚本 | `a.txt:b.txt\nmarker\n`，stderr 空，exit 0；`-s` 与文件相同 | 相同 |
| `> echo hi` 夹在两条 `print` 之间 | `before\nhi\nafter\n`，exit 0 | 未单测 |
| `print("before")`、`exit(3)`、`print("after")` | `before\n`，exit 3，stderr 空 | 未单测 |
| `--read-only` 下 `system("touch marker.txt")` 再打印 | stdout 空；`Error: script engine 'av': run diagnostic \`av.error\` (line 1 …): shell.denied: security: write command 'touch' blocked by --read-only`，exit 1，标记文件不存在 | 打印同一行拒绝后继续，`unreachable` 照常输出，exit 0 |
| `system("nosuchcmd_zz")` | stdout 空；诊断带 `shell.failed: program not found`，exit 1 | PowerShell 的报错照出，脚本继续，exit 0 |
| `var rows = > ls \| grep zzz_no_match` 再打印 | `ok\n`，exit 0 | — |
| 方言探针两轮共 64 条（`t02b-dialect.log`、`t02b-dialect-2.log`），另有三批零散核对 | 可用与不可用的逐条结果已写进 SD-01 §7；f-string 的插值写法是 `${name}`，与默认引擎一致 | 抽查 2 条一致 |

测试（`cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script -- --nocapture --test-threads=1`，15 例全绿，4.3s）：

| 新增或改写的用例 | 行为与判据 | profile | 实测耗时 | 结果 |
|---|---|---|---|---|
| `v01_pilot_script_runs_on_av_from_stdin_and_file`（新） | 试点脚本经 `-s` 与文件：输出 `a.txt:b.txt\nmarker\n`，stderr 空，exit 0；追踪恰两行 `engine=av … outcome=ok` | dev/test，真实 `ash.exe` 子进程 | 195 ms | pass |
| `av_gt_line_output_reaches_the_console_in_program_order`（新） | `> echo hi` 的输出按程序顺序进入 console：`before\nhi\nafter\n` | 同上 | 81 ms | pass |
| `av_exit_code_is_the_scripts_own_request`（新） | `exit(3)`：`before\n`，exit 3，追踪 `outcome=exit/3` | 同上 | 82 ms | pass |
| `v02_permission_empty_query_and_errors_are_told_apart_without_fallback`（新） | 权限拒绝、宿主失败、空查询、源码错误各自可辨；追踪恰五行（含默认引擎的对照一行），候选项全是 `engine=av` | 同上 | 584 ms | pass |
| `av_diagnostics_name_the_unsupported_construct_and_its_line`（改） | 「不支持的构造」改为 `while`：第 3 行的 `text/source.unsupported`，什么都不输出 | 同上 | 242 ms | pass |
| `av_dialect_subset_and_its_named_exclusions`（改） | 可用集扩到无类型函数、带类型闭包、列表、范围 for、f-string、浮点、`.split()`；排除表 10 项按诊断码与消息片段钉住 | 同上 | 960 ms | pass |
| `av_instruction_budget_is_a_named_failure`（改） | 超限消息改为 `scheduler multiplex exceeded the fuel budget`，追踪仍是 `resource/InstrSteps` | 同上 | 905 ms | pass |

- 判据区分力：受控变异（让 `system`/`shell_run` 上的策略拒绝被吞成空输出）使 15 例中恰 V-02 一例变红（14 过 1 败），还原后全绿。
- 回归（`cargo test --no-fail-fast`）：`-p auto-shell` 806 通过 / 1 失败，`-p ash` 全部通过。失败项与 §8.6 相同（`test_auto_expression_execution`），无新增。
- 构建与执行：`ash/target` 自 §8.7 后被删，工作区冷构建 2m20s（等机器空闲用了约 18 分钟）；`ace_script` 目标一轮合计 4.3s。占用检查：开跑前另有别的会话在构建，等到空闲才启动；此后的小步重建都与别的会话的测试重叠过，并发一律 `-j 6`。
- `ash/ash/tests/ace_script.rs` sha256 `31aa98434a755b7713553c471da960359a32b2c88c56a26b6c9a71bc69df5bb6`；`script_engine_av.rs` `0244795cb0baeb479680b9eb637dbcd6e7ed592bc03fe43bb43a579132019c0b`；SD-01 `91c98064d0a2e2c25158aadf3fe771bef5ecb451f0a4a7d0b88acb8863ded152`。
- 写用例时改正的四处女的错：`shell_run` 的输出会进 console，V-21 式的期望里漏了它一行（已修）；`while` 的行号是 3 不是 2；追踪行数把默认引擎的对照行数漏了；无类型函数 `double(n) { n * 2 }` 的参数类型推不出来（`add(n, m) { n + m }` 可以），可用集改用后者；f-string 的 `{name}` 是字面量。

#### 8.11 T-03 交互会话与取消（代码 `563928e`、`b018b01`，规范 `0f636e0`）

承接 auto-lang 的 [PLAN-1157](../../../../auto-lang/docs/plans/archive/1157-ace-shell-host-state-carry.md)（2026-11-29 七轮独立复审后通过第 9 版，快进合入 auto-lang master，交付提交 `5d72517f3`，已归档）：`shell.host/1` 的六个状态携带内建与公开桥 `ShellHost::save`/`load`（`StateValue { Text, Int, Bool, Float, Records }`，默认拒绝 `state carry is not supported by this host`）。PLAN-1157 §10 的移交项与 auto-lang 债务 D-1157-01～03 见 §10。

交付：

- `auto-shell`：`script_session.rs` 的 `AvSession`——会话的携带表与块声明。`program(submission)` 把一次提交拼成一个程序：前导（已声明的块按首次声明顺序以**源码**重新声明、携带的绑定按类型读回）、提交原文、保存尾巴（作用域内每个顶层绑定一句 `state_save`；闭包字面量初始化的绑定擦除不了，不保存）。`stage`/`commit`：运行先把保存写进暂存表，只有成功的运行才并回会话。名字接管双向：提交声明 `fn X` 时绑定 `X` 让出，声明 `var X` 时块 `X` 让出。只有空白或注释的提交不运行（记 `empty`）。`RunOutcome { Success, Cancelled, Exit(i32), Failed(i32) }`。
- `script_engine_av.rs`：`RunOptions { cancel, carry, first_line, user_lines }`；`ShellCallbacks` 实现 `ShellHost::save`/`load`（没有携带表时沿用桥的拒绝）；诊断的行号从提交起算，落在会话加的前导或尾巴里时不报行号而说「in the session's declarations or saves around it」；被 Ctrl+C 打断的命令以普通结果交回（状态码照常），运行在取消标志上以 `Cancelled` 结束，不是宿主失败。
- `shell.rs`：`execute_script_in_session`（与脚本入口同一个预处理遍）；`execute_capture_for_av` 执行命令时暂时放下 REPL 的 AutoScript 锁，并在运行已取消时不再经 PowerShell/CMD 回退（ash-core 新增 `execute_external_if`，带一个「要不要回退」的谓词；`execute_external` 的行为不变）。
- `signal.rs`：`AvRunGuard`（运行在途时 ash 忽略 Ctrl+C，处理函数抬起这次运行的取消标志）与 `run_cancelled`。
- `ash`：`Repl::set_script_engine`；`--script-engine av` 不再拒绝交互（`main.rs`，在 `repl.run()` 之前选引擎）。提示符处直接输入的行、Ctrl+O、AI 对话不变。

真实控制台实测（`cargo test --manifest-path ash/Cargo.toml -p ash --test ace_repl -- --nocapture --test-threads=1`，3 例全绿，5.14s；此前连跑三轮也全绿）：

| 用例 | 行为与判据 | profile | 实测耗时 | 结果 |
|---|---|---|---|---|
| `the_default_engine_runs_an_editor_submission`（对照） | 默认引擎：F2 提交 `print("repl-" + "smoke")` 后屏幕出现 `repl-smoke`（运行时拼出的文本，编辑器的回显满足不了它），恰一次派发 `engine=autovm entry=repl outcome=ok`，Shell 存活 | dev/test，真实 `ash.exe` 子进程 | 490 ms | pass |
| `v03_the_candidate_session_carries_bindings_across_submissions` | 六次提交：定义 `rows`（`> ls \| sort .name` 的记录）与 `greeting`（「你好」）并打印 `你好:a.txt`；下一次 `print(greeting + "/" + rows[1].name)` 得 `你好/b.txt`；`var n = missing + 1` 得 `bind/source.undefined`（行号 1，从前导之后起算），`unreachable-text` 没出现；`var narrow = [1u8]` 在会话的保存处得 `bind/source.shell-host-argument`（``(`u8`): only `int` has a typed read``，「in the session's declarations or saves around it」），`unreachable-list` 没出现；再读得 `你好?b.txt`。追踪恰六行 `engine=av entry=repl`（ok、ok、bind/source.undefined、ok、bind/source.shell-host-argument、ok）。第二个 `ash`：`print(state_load_text("greeting"))` 得 `nothing saved under \`greeting\``，屏幕上没有「你好」 | 同上 | 3250 ms | pass |
| `v04_ctrl_c_cancels_the_run_and_reaps_the_child` | 提交 `system("ping -n 60 127.0.0.1")` 与 `system("cmd /c echo late> late.txt")`；进程表里出现父进程为 ash 的 `PING.EXE`，控制台是熟模式；`GenerateConsoleCtrlEvent(CTRL_C_EVENT)` 后屏幕出现「已取消」，`ping` 不再存活，`late.txt` 不存在；下一次提交 `print("after-" + "cancel")` 得 `after-cancel`，提示符回来；追踪 `outcome=cancelled` 后 `outcome=ok`；Shell 存活；结束 Shell 300ms 后仍没有 `late.txt` | 同上 | 1401 ms | pass |

- 判据区分力：下面「写用例时改正的错」里的每一条都是这些判据抓到的——AutoScript 锁让 `system()` 的命令进 Auto VM（V-04 等不到子进程）、PowerShell 回退重启被打断的 `ping`（V-04 等不到「已取消」且子进程不退出）、读屏漂移（V-03 等不到 `你好:a.txt`）、提示符竞争（对照的派发计数差一）。
- 单元：`script_session` 14 例（本步新增 `a_binding_declared_now_takes_its_name_over_from_a_block`、`the_preamble_is_the_program_without_the_submission_and_its_saves`、`a_submission_of_comments_only_is_blank`；`a_block_declared_now_takes_its_name_over_from_a_binding` 扩到提交之后的程序）。
- 哈希（sha256 前 16 位）：`ace_repl.rs` `d56e127d91da803d`；`console_driver.rs` `3b75133c880f76e7`；`script_session.rs` `095bda53b412f326`；`script_engine_av.rs` `8121e9fec91c2b83`；`signal.rs` `af3f628f72e48393`；ash-core `external.rs` `ddc6f9c7b25d5589`；SD-02 `2b32c85a5f921aeb`。
- 构建与执行：PLAN-1157 落地后依赖重编，`ace_repl` 目标首次构建 45s，此后增量 1～2s；三轮 `ace_repl` 各 4.3s。占用检查：机器 CPU 45%（其他 ZCode 会话），没有别的构建在跑，`-j 4`。

终端驱动（固化在 `ash/ash/tests/support/console_driver.rs`）的事实（2026-11-29 实测，证据 `plan-artifacts/plan-084/pty/`）：

- ConPTY 在这台机器上不挂接：带 `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` 的子进程落到另一个 conhost 上。可用的是 `CREATE_NEW_CONSOLE` 起一个隐藏窗口的真实控制台，测试 `AttachConsole(child_pid)`（控制台在进程创建后片刻才就绪，要重试），按键经 `WriteConsoleInputW`，屏幕经 `ReadConsoleOutputCharacterW`。
- 键盘编码的两个坑：标点只送 UnicodeChar、不送虚拟键码（`-` 的 0x2D 是 Insert 键，`(`、`"` 同理）；环境块是 UTF-16 时 `CreateProcessW` 要带 `CREATE_UNICODE_ENVIRONMENT`（否则错误 87）。
- 屏幕要逐行读：双宽字符（横幅与提示里的 CJK）按一个字符返回，跨行整块读会逐行漂移，把 `你好:a.txt` 这样的等待文本切断——本步实测「按键没有进编辑器」的假象就是这个造成的。
- 提示符：等屏幕最后一行是 `>` 再数追踪行——`~/.ashrc` 的启动派发（`engine=autovm entry=repl`）在横幅之后才被记录。
- Ctrl+C：合成的按键事件在脚本运行期间不产生控制台事件（没有人读控制台），要用 `GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0)`；「忽略 Ctrl+C」的标志被子进程继承，起 ash 之前清掉、起完再设回；`ping` 对事件立刻退出；PowerShell 的 `Start-Sleep` 与 `cmd /c pause` 吞掉它，不能当子进程。

写用例时改正的错（都是实测之后）：

1. **AutoScript 锁**：F2 会话在提交运行期间持有 AutoScript 锁，`execute_inner` 把每一行都送去 Auto VM，`system("ping -n 60 127.0.0.1")` 被当成 Auto 表达式（`Expected infix operator, got 60`）。候选上：回调里的命令在执行时暂时放下锁。这也是默认引擎交互式 `system()` 死锁的根因（§10）。
2. **PowerShell 回退重跑**：直接执行的命令以非零退出时，ash-core 的 `execute_external` 会经 PowerShell 再跑一遍——被 Ctrl+C 打断的 `ping` 立刻以 `powershell -NoProfile -Command "ping …"` 子进程的身份重启，没有人再取消它，运行要等它跑完才结束。候选上：运行已取消时不再回退，并把被打断的命令交回成普通结果，让运行以 `Cancelled` 结束。提示符处的单条命令走带实时输出的那条路，本来就不回退。
3. **读屏漂移与提示符竞争**：见上。

发现（不在本计划范围，记入 §10）：默认引擎交互式 `system()` 的死锁；ash-core 自己的单元测试在基面上编不过（`auto_val::Value` 没有 `as_uint`）；`frontend::tail_cmd::tests::spill_writes_readable_unique_files` 在整轮 `-p ash --lib` 里红、单跑绿（待 T-04 与基面对照）。

#### 8.12 T-04 全量重放与证据（2026-11-29，代码尖端 `8b68213`）

验证命令与身份（冻结，供 PLAN-984/SHELL 回交）：

- 平台：Windows x64（10.0.26200.9974），PowerShell 与 `ping` 为系统自带；Rust 工具链沿 `ash/rust-toolchain`（未在本步改动），`--offline`、`-j 4`。
- auto-shell：分支 `plan-084-dev`，基线 `46bf489`，代码尖端 `8b68213`（本记录所在的提交在其后，只改文档）；基线修复单独合入 main（`a68d4aa`、`3b8352a`）。
- auto-lang：master `4743bbd6c`（PLAN-1150 交付 `f217fe68e`、PLAN-1157 交付 `5d72517f3`，均已归档）；ash 经 `.worktrees/auto-lang` 这条 junction 依赖主检出。
- 命令：`cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script`；`… --test ace_repl`；回归 `cargo test --offline -j 4 --no-fail-fast -p ash` 与 `-p auto-shell`（在 `ash/` 下）。

结果：

| 范围 | 结果 | 用时 | 证据 |
|---|---|---|---|
| `ace_script`（V-01、V-02、V-05 及选路/结局/方言用例） | 14 例全绿 | 2.20s | `plan-artifacts/plan-084/t04-ash-regress-2.log` |
| `ace_repl`（对照、V-03、V-04） | 3 例全绿 | 6.93s（三轮单独跑各 4.3～5.1s） | 同上 |
| `-p ash`（含上面两组与 `ls_render`、`parity`、`examples_*`、`renderer_golden`、`completion_runtime`、lib 单元） | 175 过、0 红 | 50s | `t04-ash-regress-2.log` |
| `-p auto-shell`（lib 单元与全部集成目标） | 820 过、1 红 | 47s | `t04-auto-shell-regress.log` |

- 那 1 条红是 §8.6 既有的 `shell::tests::test_auto_expression_execution`（本计划前后相同；§10）。与 §8.10 的记录相比，`-p auto-shell` 从 806 过变为 820 过，多的 14 条是 T-03 的 `script_session` 单元用例（该文件在切片 A 里新增）。第一轮复审 R-07 指出这里原先少算了一条。
- `-p ash` 第一次整轮（`t04-ash-regress.log`）有两处红，都不是产品缺陷：其一，`ace_repl` 在默认的并行线程下两例红（`open CONIN$: 句柄无效`）——驱动要让测试进程离开自己的控制台再挂到 Shell 的控制台上，三例同时做就互相抢；已让这一文件的用例排队（`bb4bef1`），并在打不开控制台句柄时结束 Shell（`8b68213`；此前那次失败留下了一个 `ash.exe`，占着二进制让下一次构建失败）。其二，lib 单元里 `frontend::tail_cmd::tests::within_limit_freezes_full` 红——`tail_cmd.rs` 没被本计划改过，原因是同一文件里的 `env_override_changes_threshold` 改进程级的 `ASH_TAIL_FREEZE_MAX`，与读它的两条用例并发（前一轮红的是 `spill_writes_readable_unique_files`，同一原因）；单独跑这组 9 例全绿。记入 §10。第二轮两处都没有再红。
- ash-core 自己的单元测试在基面上就编不过（§10）；本计划对它的改动经 `ash` 的构建与 V-04 覆盖。

判据区分力（五个受控变异，`plan-artifacts/plan-084/mutations.py`，日志 `t04-mutations.log`；每个变异构建并跑 `ace_repl` 后用 git 还原，最后还原态 3 例全绿）：

| 变异 | 预期 | 实测 |
|---|---|---|
| M1 回调里的命令不放下 AutoScript 锁 | V-04 红（子进程起不来） | V-04 红，其余两例绿 |
| M2 被打断的命令仍经回退重跑（谓词恒真） | V-04 红 | V-04 红，其余两例绿 |
| M3 被打断的命令交回成宿主失败 | V-04 红 | V-04 红，其余两例绿 |
| M4 会话不生成保存尾巴 | V-03 红 | V-03 红，其余两例绿 |
| M5 Ctrl+C 时不保护 Shell（没有 `AvRunGuard`） | V-04 红 | V-04 红，其余两例绿 |

与 §8.10 的变异检查（V-02）合计，V-01～V-05 各有能让它变红的错误实现。

T-04 时的哈希（sha256 前 16 位，`8b68213`；最新见 §8.14）：`ace_script.rs` `ad3f344c605b00eb`；`ace_repl.rs` `8b3eefc7fe76822a`；`console_driver.rs` `081162d1b27c6eea`；`script_session.rs` `095bda53b412f326`；`script_engine_av.rs` `8121e9fec91c2b83`；`signal.rs` `af3f628f72e48393`；`shell.rs` `6bcf40199ada041b`；`repl.rs` `5c21f20f9d31f06c`；`main.rs` `6a56e1c53859fa93`；ash-core `external.rs` `ddc6f9c7b25d5589`；SD `2b32c85a5f921aeb`（`docs/specs/script-runtime.md`）。

未覆盖与具名记录（交 PLAN-984/SHELL 时一并说明）：

- 平台只有 Windows x64；`auto-lang-ace-host` 只在 Windows 编译，其他目标上 `av` 路径具名拒绝（代码路径，未实测）。
- 仓内 35 个示例脚本在 `av` 上的逐个可用性没有测过（§8.9）。
- 「标志不进入 `$@`」只经代码路径（规范 §7）。
- 只有空白或注释的交互提交不运行（`empty`）只经代码路径与单元用例，没有控制台用例。
- 交互会话里 `exit(code)`、heredoc 的拒绝、`--read-only` 等策略的组合没有控制台用例（CLI 入口各有）；它们走与 CLI 相同的回调与预处理，规范按代码路径写明。

#### 8.13 T-05 第一轮复审与返修 1（2026-11-29，评审 `fcf1929`，返修 `be81fd3`、`3931a9e`，规范 `01c9cdd`）

独立复审（独立上下文；报告 `plan-artifacts/plan-084/review/review-report.md`）在冻结提交上重放：`ace_script` 14/14（三遍）、`ace_repl` 3/3、`-p ash` 与 `-p auto-shell` 整轮各两遍，另写 20 个控制台探针与一组 CLI 探针。结论 `needs_fix`：实现与用例相符，规范有两句被代码否定、漏了一条改变取消结局的上限。它顺带确认了 AutoScript 锁的根因（基线上 F2 的 `system()` 确实进了 Auto VM；默认引擎的死锁它复现了一次）、修复只在 `execute_capture_for_av` 里、`execute_external` 对既有调用者不变、§8.12 的十一个哈希与各处数字。处置如下，每条都以返修后的用例或复审自己的探针为据。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-01 规范说命令非零退出不是错误，`av` 上却结束脚本（`findstr` 无匹配 → `shell.failed: Command failed with exit code: 1`） | 阻断 | 选规范的本意：`ShellCallbacks::run` 把「跑了且以非零退出」交回成 `ShellRun { status }`，脚本继续、`system_status()` 读到那个码；只有根本没能执行的命令仍是宿主失败。候选的捕获下，跑了的命令不再经 PowerShell/CMD 重跑（命令的效果只发生一次；ash-core 的 `execute_external_if` 把直接执行的错误交给谓词，其他调用者的回退不变）。用例 `av_nonzero_exit_is_a_result_and_the_command_runs_once`（`count.txt` 恰一行）、`av_command_that_cannot_run_is_still_a_host_failure` |
| R-02 每个宿主调用被车道的缺省墙钟 2 秒封顶：`ping` 跑 3 秒后以 `resource/ExecutionWall` 结束；Ctrl+C 晚于 2 秒是资源失败不是取消 | 阻断 | ash 传 `AceRequest.wall` = 一天（默认引擎上的脚本没有时限）。用例 `av_long_host_calls_are_not_capped_at_two_seconds`；V-04 的 Ctrl+C 改在 2.5 秒 |
| R-03 `type` 声明不被携带；实测还发现：会话一旦携带绑定，后到的提交里任何 `type` 声明都因 `text/source.entry-order` 失败 | 该修 | 扫描器的块关键字改成 Auto 的 `fn`、`type`、`enum`（`record`、`struct` 不是关键字）；提交的前导声明（第一条语句之前的块声明）排在读回的绑定之前，其余文本的行号不变（`ProgramLines` 记三段各占几行，取代 `first_line`）。单元 `a_type_declaration_is_a_carried_block_ahead_of_its_users`、`a_block_declared_now_is_not_replayed_ahead_of_itself`、`the_lines_say_where_the_submission_sits`；V-03 加两腿（后到的 `type` 得 `q-1`，重新声明被携带的 `type` 得 `r-2`）；仓外探针：重新声明被携带函数使用的 `type`，携带的函数看到新类型 |
| R-04 落在文本末尾的诊断被说成「in the session's declarations or saves around it」，CLI 入口也一样 | 该修 | 文本末尾（括号、字符串、块没闭合）的诊断记在文本最后一行；CLI 入口不再出现那句。用例 `av_diagnostic_at_the_end_of_the_text_names_its_last_line` |
| R-05 几条「已实测」没有具名用例 | 该修 | 补齐：V-03 带 `int`/`bool`/`float`、函数与 `type`（`twice-6`、`on-true`、`ratio-1.5`、`note-7`），失败的、`exit` 的提交声明的绑定与函数断言不存在；V-04 取消的提交声明的绑定断言不存在；`export`（`av_export_reaches_the_shell_environment`）、`system_status()`（R-01 的用例）。「回调在途时不被打断」与「每次调用 1 MiB」在规范里改标为 auto-lang PLAN-1157 的实测、本仓按代码路径 |
| R-06 `system()` 对外部命令并不捕获 stdout（两个引擎都是，只有内建如 `echo` 被捕获）；「零回退」按命令说不对 | 该修 | 规范 §6、§4、§7 与 §8.9 第 5 行按实测改写：只有注册的与内建的命令被捕获，外部命令的输出直接写到终端、调用交回空串；零回退是脚本级的，命令内部的 PowerShell 解析链与引擎无关 |
| R-07 §8.12 的计数差一 | 该修 | 820 过、多 14 条（已改） |
| R-08 元组按键位取回，`pair[1]` 是陷阱 | 该修 | 规范写明：`{"0":…,"1":…}`，用 `pair["1"]` |
| R-09 卫生：`--bash-compat` 两行帮助文本被误改缩进；两处新增行不合 rustfmt；`ace_script.rs` 有 19 处 | 该修 | 缩进复原；`main.rs` 7→7、`shell.rs` 91→91、`repl.rs` 33→32、`external.rs` 11→11（基面对基面），本计划新建的文件全部干净 |
| R-10 `-p ash` 整轮的既有抖动里还有 `examples_parity`（夹具目录按纳秒命名，两个线程读到同一纳秒） | 备注 | 记入 §10 |
| R-11～R-17 | 备注 | `已取消` 后面有红色 ✗ 状态标记、`let` 读回成 `var`、闭包绑定下一次提交不存在、300 ms 是有界观察、提示符处的 Ctrl+C 事件会结束 Shell（既有）、`Cancelled` 的 CLI 格是不可达——都写进规范或 §10；计划的 front matter 与 T-04 的条目顺序已改 |

返修 1 后在 `3931a9e` 上重放（`plan-artifacts/plan-084/r1-*.log`）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 19 例全绿（14 + 第一轮补的 5） | 2.25s |
| `ace_repl` | 3 例全绿：对照 0.47s、V-03（十一次提交）7.3s、V-04（Ctrl+C 在 2.5 秒）4.5s | 12.3s |
| `-p ash`（`--no-fail-fast`） | 180 过、0 红（作者一轮；复审在 `2ab59de` 上两轮都是 179 过、1 红，红的是 §10 既有的 `tail_cmd` 抖动——这个数不是稳定性质） | 约 55s |
| `-p auto-shell`（`--no-fail-fast`） | 822 过、1 红（既有的 `test_auto_expression_execution`） | 约 50s |
| `script_session` 单元 | 16 例 | <0.1s |

写返修时自己踩的一个坑：通过 shell heredoc 写进 Python 的 `\n` 到了文件里成了真换行（七处字符字面量、一处 `format!`），编译报 `character constant must be escaped`——改用文件形式的脚本重写后才对。记在这里免得再踩。

#### 8.14 T-05 第二轮复审与返修 2（2026-11-29，评审 `2ab59de`，返修 `9b3af8f`，规范 `869776f`）

第二轮独立复审（同一评审人、独立上下文；报告 `plan-artifacts/plan-084/review-2/review-report.md`）：第一轮的两条阻断都被它的探针证实修好（非零退出在 CLI 与会话里都是结果、命令只跑一次；Ctrl+C 在 3.5 秒仍是 `cancelled`，6 秒的宿主调用能跑完），R-05、R-07、R-08、R-10～R-17 关闭；没有阻断，六条该修，另有六条备注。它同时确认：默认引擎在那条路径之外不变（回退谓词对候选捕获之外的调用者恒真、非零命令在默认引擎上仍跑两遍、`execute_external` 不变），rustfmt 与基面逐文件相符，没有残留进程。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-18 规范说只有「根本没能执行」才是宿主失败，内建命令失败（`cat` 找不到文件、`cd` 不存在的目录、`ls` 的未知选项）在 `av` 上却结束脚本 | 该修 | 选与外部命令一致的契约：跑了但失败的内建命令也是结果（`system_status()` 读到 1，脚本继续）；只有程序不存在才是宿主失败——Shell 记下 `last_command_missing`（按运行器自己的报告「program not found」，诊断包装不暴露 io 错误本身，所以认的是这行字）。用例 `av_failing_builtin_is_a_result`，单元 `a_missing_program_is_told_from_a_missing_file` |
| R-19 前导的 `fn` 从不算前导声明（参数表的括号被当成语句），`pub` 也不算：带绑定时 `fn` 后接 `type`/`enum` 以 `text/source.entry-order` 失败 | 该修 | 扫描块声明时不再把头部与体内的记号记作语句（`in_declaration`）；`pub` 从它自己起算、并让随后的声明算语句开始。单元 `a_declaration_header_is_not_a_statement_and_pub_starts_the_declaration`；V-03 加两腿（`t-3`、`p-4`） |
| R-20 没有体的 `type` 别名（`type Id = int`）让会话把那次提交的其余部分每次重放（副作用也重放） | 该修 | `block_from` 对没有体的声明在行尾（或 `;`）停下；别名作为块声明携带。单元 `a_braceless_type_alias_ends_with_its_line` |
| R-21 会话里没闭合的 `(` 或字符串仍被说成「in the session's declarations or saves around it」（只有没闭合的 `fn` 给最后一行） | 该修 | 没闭合的构造把保存尾巴吞了进去：`text` 阶段、落在第一条保存行或之后的诊断算文本的，记在文本最后一行（`ProgramLines::last_line`）；非 `text` 阶段的保存尾巴诊断仍是会话的。V-03 加两腿 |
| R-22 `shell_run` 行与 `Success` 行仍承诺捕获与程序顺序；外部命令的输出直接到终端，先于缓冲的 `print` | 该修 | 规范两行按 `system` 行的方式限定：内建的输出被捕获并保序，外部的输出立刻到终端、调用交回退出码 |
| R-23 计划的身份过期：「最终哈希」是 `fcf1929` 的（11 个文件里 8 个已变）；§9 收据写 auto-lang `4743bbd6c`，而返修 1 的重放用的是它 12:29 之后的代码（主线已到 `7432eea92`） | 该修 | 本节末尾是 `9b3af8f` 的哈希与 auto-lang 主线 `7432eea92`（经 junction 依赖主检出，构建时就是它）；§8.12 的哈希标明是 T-04 时的 |
| R-24 `system_status()`「命令没能执行时是 1」观察不到，且它是跨提交保留的 | 备注 | 规范改成「Shell 的上一次退出码，跨提交保留」 |
| R-25 V-04 只断言了取消的提交的绑定，注释却提到函数 | 备注 | V-04 加一腿：`late_fn` 是 `bind/source.undefined`（追踪四行） |
| R-26 「提交的声明排在最前」不对：它在其他携带的块之后、读回之前 | 备注 | 规范改准（携带的函数靠前向引用看到它） |
| R-27 §6 首句「沿默认引擎原生所走的路径」与非零命令不重跑一句冲突 | 备注 | 改成指向各行 |
| R-28 「3 秒的 `ping`」：用例跑的是 `ping -n 3`，约 2 秒 | 备注 | 用例改成 `ping -n 4`（约 3 秒），规范照实写 |
| R-29 `-p ash` 180/0 没有复现（两轮 179/1，`tail_cmd` 抖动，单独跑 12 次里 10 次） | 备注 | §8.13 的表注明作者一轮与复审的差别；抖动本身在 §10 |

返修 2 后在 `9b3af8f` 上重放（`plan-artifacts/plan-084/review-2/r2-*.log`；auto-lang 主线 `7432eea92`）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 20 例全绿（19 + `av_failing_builtin_is_a_result`） | 3.25s |
| `ace_repl` | 3 例全绿：对照 0.47s、V-03（十五次提交）9.1s、V-04（Ctrl+C 在 2.5 秒）4.8s | 14.3s |
| `-p ash`（`--no-fail-fast`） | 181 过、0 红（一轮） | 约 55s |
| `-p auto-shell`（`--no-fail-fast`） | 825 过、1 红（既有的 `test_auto_expression_execution`） | 约 50s |
| `script_session` 单元 | 18 例；`shell` 单元加 `a_missing_program_is_told_from_a_missing_file` | <0.1s |

哈希（sha256 前 16 位，`9b3af8f`）：`ace_script.rs` `b6e295b09a0b4d6f`；`ace_repl.rs` `189e4a1dcb79e364`；`console_driver.rs` `081162d1b27c6eea`；`script_session.rs` `f6577c0a21c83ea4`；`script_engine_av.rs` `de0642ea736a78dd`；`signal.rs` `af3f628f72e48393`；`shell.rs` `2baa7dc9ff16de2b`；`repl.rs` `5c21f20f9d31f06c`；`main.rs` `49e6903277b8492f`；ash-core `external.rs` `a3a651d304693833`。规范在 `869776f`。

写返修 2 时踩的坑，留给后来的人：在 bash 里用 heredoc 写带反引号的提交说明，反引号会被当成命令替换吃掉（这次用 `--amend -F` 补回）；miette 的 `IntoDiagnostic` 在 `Result` 上，包装后的报告 `chain()` 里拿不回 `io::Error`（`downcast_ref` 是 `None`），只有显示文本。

#### 8.15 T-05 第三轮复审与返修 3（2026-11-29，评审 `20ea977`，返修 `07cc5e0`，规范 `d7b2683`）

第三轮独立复审（同一评审人、独立上下文；报告 `plan-artifacts/plan-084/review-3/review-report.md`）：第二轮十二条在实际报告的形态上都关闭（失败的內建是结果、`fn` 后接 `type`/`pub type` 在带绑定时可用、无体别名不再重放其余提交、没闭合的构造记在文本最后一行、`shell_run`/`Success` 行限定、身份到期）；没有阻断，三条该修（其中两条是返修 2 自己引入的），一条措辞，另有五条备注。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-30 策略在路径上的拒绝（`--read-only` 下的重定向目标、`--sandbox` 外的读写）变成静默结果（状态 1、脚本继续、没有诊断），规范仍说拒绝结束脚本 | 该修（返修 2 的回归） | 路径一级的拒绝也认作拒绝：`DeniedReason` 实现 `miette::Diagnostic`，`denied_path` 用 `Report::new` 构造，`execute_capture_for_av`/`execute_query_for_av` 在 `Err` 的链上按类型认出它，交回 `AvCaptureError::Denied`（诊断仍是 Shell 的原文）。按类型认，不按文本。单元 `a_path_refusal_is_told_from_an_execution_error`；用例 `av_path_level_refusal_is_a_denial_and_ends_the_script`；`--sandbox` 的重定向经探针（`probes.log`：`shell.denied … [rule=sandbox-outside …]`，退出 1，文件不存在） |
| R-31 「只有程序不存在才是宿主失败」只在裸名的单条命令（或 `&&`/`\|\|` 链）上成立：带路径的写法（`.\x.exe`）、重定向后面、pipeline 与后台里，同一个缺失程序都是结果（重定向 1、pipeline 与后台 0） | 该修 | 分类挪到还拿着 `io::Error` 的地方：ash-core 的 `not_started` 把 `ErrorKind::NotFound` 包成 `ProgramNotFound`（类型化诊断，显示文本不变），`try_execute_command`、三个 `try_spawn_*`、`try_execute_*`、`spawn_external_chained`、`spawn_external_background` 与 shell 的重定向执行都改用它；`is_missing_program` 改成按类型转下界，捕获在最终错误上再读一次标志（不经过单条命令分支的路径也认）。用例 `av_command_that_cannot_run_is_still_a_host_failure` 加 `.\nosuch_zz.exe` 与 `nosuchcmd_zz > out_zz.txt` 两腿；单元断言带路径的写法是同一个报告、文本不变 |
| R-31（同一发现的后半）pipeline 的段与后台任务：回退起来的是 PowerShell/CMD，ash 不等它的退出码，`nosuchcmd_zz \| cat` 是状态 0 的结果 | 契约选择 | 规范按实际写明：这两种执行形态在直接启动找不到程序时交给平台回退，按结果交回（`dir` 之类只有平台 Shell 认识的命令正靠它可用——单条与 `dir \| cat` 都是，探针）。没有把回退也改成宿主失败：那会让 `dir \| …` 在候选上失效，而候选只在失败处理上不同于默认引擎，不该改变哪些命令可用。pipeline/后台的探针记在 `plan-artifacts/plan-084/repair-3/probes.log`，没有用例 |
| R-32 大括号写在下一行的声明（车道接受）被行尾切断：带携带绑定时提交立刻失败；空会话里能跑，之后每次提交都失败 | 该修（R-20 的回归） | `block_from` 在还没见到大括号的行尾向前看（跳过空白与注释）：下一个有效字符是 `{` 就继续；声明头里 `(`/`[` 未闭合时也不按行结束。单元 `a_declaration_body_may_open_on_a_later_line`（`fn`、`type`、注释变体、跨行头，带与不带携带绑定）；控制台用例 `a_declaration_body_on_the_next_line_runs_and_is_carried`（5 次提交，含「下一次还能调用」） |
| R-33 「宿主失败只有一种」与规范自己的 `state_load` 一句、与 R-31 冲突；「只有根本没能执行的命令」漏了 Shell 解析不了的命令行 | 措辞 | 规范重写「权限与失败」：拒绝的两个来源；宿主失败按能成立的规则写（执行链上一个进程都没能起来，裸名与路径两种写法、重定向与链都算，诊断是 runner 原文——裸名 `program not found`、带路径是操作系统的 `os error 2`/`3`）；pipeline 的段与后台是结果；`state_load` 读没保存过的键是桥自己的宿主失败；解析不了的行是结果（探针：`system_status()` 读到 0）；只在 cwd 的程序按裸名调用也报程序不存在（R-34） |
| R-34 只在 cwd、裸名调用的程序报「程序不存在」，措辞略宽 | 备注 | 行为对（它确实没跑：Rust 与 PowerShell 都不在 cwd 里找）；规范补一句 |
| R-35 `ai::suggest` 的两条用例共用进程级 `PENDING`，并行时翻红一次 | 备注 | §10 路由（`ai/` 本计划未碰） |
| R-36 默认引擎 `ash -s` 在字符串里有非法转义时挂住（两次，退出码 124） | 备注 | §10 路由；候选上同一脚本是 `text.invalid-escape` 诊断，默认引擎的那条路径本计划未改（按代码路径） |
| R-37 `ash -c '.\some.exe'` 把文件当脚本读（两个引擎都是，基线如此） | 备注 | §10 路由 |
| R-38 `-p ash` 181/0 再次没有复现 | 备注 | 本节的表按实跑记；抖动的机制在本机更明确（见 §10 的 `tail_cmd` 条：同一毫秒的两个溢出文件名） |

返修 3 后在 `07cc5e0` 上重放（`plan-artifacts/plan-084/repair-3/*.log`；auto-lang 主线 `7432eea92`，依赖制品未重建）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 21 例全绿（20 + `av_path_level_refusal_is_a_denial_and_ends_the_script`；宿主失败用例加两条腿） | 3.34s |
| `ace_repl` | 4 例全绿：对照 0.47s、R-32 腿 2.35s、V-03（十五次提交）9.18s、V-04（Ctrl+C 在 2.5 秒）4.85s | 16.9s |
| `-p ash`（`--no-fail-fast`） | 182 过、1 红（`frontend::tail_cmd::tests::spill_writes_readable_unique_files`，本机单独跑 5 次红 4 次：两次溢出的文件名落在同一毫秒；本计划未碰该文件） | 约 65s |
| `-p auto-shell`（`--no-fail-fast`） | 827 过、1 红（既有的 `test_auto_expression_execution`） | 约 50s |
| `script_session` 单元 | 19 例（加 `a_declaration_body_may_open_on_a_later_line`）；`shell` 单元加 `a_path_refusal_is_told_from_an_execution_error`，`a_missing_program_is_told_from_a_missing_file` 改成按类型断言 | <0.1s |

探针（`plan-artifacts/plan-084/repair-3/probes.log`，同一 `ash.exe`）：R-31 的路径写法（`shell.failed: … (os error 2)`）、重定向（`program not found`）、带路径的 `&&` 链、缺失程序的 pipeline 与后台（结果、状态 0）、`dir | cat` 仍有输出、R-33 的两种解析失败（状态 0）、R-30 的 `--sandbox` 拒绝（`shell.denied`，退出 1）。

哈希（sha256 前 16 位，`07cc5e0`）：`ace_script.rs` `abfb0f526af72d3c`；`ace_repl.rs` `ba16bcfaf8304204`；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `353b017e62c45c6b`；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `db1f5abef1fd6c46`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`；ash-core `security.rs` `0aa104425dd63ddb`（本轮新进清单）。规范在 `d7b2683`。

写返修 3 时学到的：`miette::miette!(Struct { .. })` 走的是 ad-hoc 包装（`MessageError<M>`），`chain()` 里的项按标准库的 `downcast_ref` 认不出 `M`——`Report::new` 加 `impl Diagnostic` 才让类型在链上可见（R-30 的第一次尝试因此失败，单元用例立即红）。另外，这里工具的命令层会把 `printf '%s'` 参数里的 `\\` 吃掉一个（探针写了三次才用 `\x5c` 写对），带反斜杠的脚本探针要用 `\x5c` 拼。

#### 8.16 T-05 第四轮复审与返修 4（2026-11-29，评审 `c8eac30`，返修 `b74fb30`，规范 `6a2833f`）

第四轮独立复审（报告 `plan-artifacts/plan-084/review-4/review-report.md`）：R-30～R-33 在实际报告的形态上关闭，且用简报点名的形状去打破未果（路径一级的拒绝在 `system`/`shell_run`/`shell_query`、CLI 与会话里都结束脚本；缺失程序的每种写法与上下文都按规范分类；大括号在下一行的各种布局整段携带、行号精确）。没有阻断，两条该修——R-39 是规范承诺了、代码没有做的一处真实绕过——另有三条备注。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-39 路径策略从不作用于外部命令的重定向目标：`--read-only` + `system("cmd /c echo hi > f")` 写出 `f` 并退出 0；`--sandbox` 写（与 `<` 读）到沙箱外；`--writable` 写到所有根之外。规范第 75 行与 §7 把这些形状列为拒绝 | 该修（高） | `execute_external_with_redirect` 在打开 `redirect.stdin/stdout/stderr` 之前逐个 `resolve_path`（stdin 用 `for_write=false`，stdout/stderr 用 `true`），拒绝产生的 `denied_path` 报告经 `is_path_refusal` 变成 `AvCaptureError::Denied`：脚本以 `shell.denied` 结束、什么也不写。同一个洞对默认引擎一并补上（`--read-only`/`--sandbox` 下的外部重定向现在也被拒）。用例 `av_path_level_refusal_is_a_denial_and_ends_the_script` 加三条外部腿（read-only 的 stdout、sandbox 的写、sandbox 的 stdin 读）；会话腿 `a_path_level_refusal_ends_a_session_submission`（ace_repl 新增） |
| R-40 第 75 行「默认引擎下同一命令打印同一行拒绝后按空输出继续」只对命令名一级成立；路径一级在默认引擎上是静默的（没有诊断行，状态 1，脚本继续，什么也不写） | 该修（低） | 规范按来源拆开写；V-02 的对照仍只覆盖命令名一级（照实说） |
| R-41 回调里 `source` 一个脚本（或 `.\` 前缀的现有文件被当脚本读）会再进一次脚本引擎，被车道以 `denied host.reentry` 拒绝；外层脚本继续，`system_status()` 读到 1，CLI 因脚本级锁存退出 1，追踪多一条 `entry=repl` 记录 | 备注 | 文档化，不改行为：§4 加一句（这张表是一次派发自己的结局）、§5 加嵌套记录、§6 加 `source` 条目。默认引擎在同一形状上挂住，并入 §10 默认引擎那条 |
| R-42 计划新增的一行测试代码有 `unused_mut` 告警（`script_session.rs:1239`） | 备注 | 去掉 `mut`；其余同类告警都在 auto-lang 的源码里 |
| R-43 宿主失败的重定向在程序启动前就把目标截断（与 bash 相同）；计划新用例没看这个文件 | 备注 | 文档化并钉住：用例先写入 `important`，失败后断言目标是空的 |

返修 4 后在 `b74fb30` 上重放（`plan-artifacts/plan-084/repair-4/*.log`；auto-lang 主线 `c646dbf6`，相对 `7432eea92` 只有文档改动）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 21 例全绿（两条腿加宽：外部重定向的三条形状；宿主失败用例断言目标被截断） | 3.33s |
| `ace_repl` | 5 例全绿：对照 0.47s、R-32 腿 2.33s、会话拒绝腿 1.05s、V-03（十五次提交）9.59s、V-04（Ctrl+C 在 2.5 秒）4.93s | 18.4s |
| `-p ash`（`--no-fail-fast`） | 184 过、0 红（这一轮 `tail_cmd` 的抖动没有出现；第四轮复审在它那边见到 183/0 与 181/2，同一毫秒撞名） | 约 65s |
| `-p auto-shell`（`--no-fail-fast`） | 827 过、1 红（既有的 `test_auto_expression_execution`） | 约 55s |
| 单元 | `script_session` 19 例、`shell` 的两条修复用例全绿；`unused_mut` 告警已清 | <0.1s |

哈希（sha256 前 16 位，`b74fb30`）：`ace_script.rs` `3e0e2f2e4cb11bb4`；`ace_repl.rs` `a6ab6fb97b0c0581`；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `a45ac68a4732d26b`；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `56c6e009802f7391`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`（未变）；ash-core `security.rs` `0aa104425dd63ddb`（未变）。规范在 `6a2833f`。

这一轮值得记住的：R-30 的返修用内建 `echo` 做腿，正好绕过了唯一的缺口——外部命令的重定向走的是另一条打开文件的路径（`execute_external_with_redirect`），它当时连 `resolve_path` 都没有。规范写「路径一级的拒绝」时，代码里的每条路径都要有腿；一条腿只证明那一条。另外，第四轮复审把默认引擎的静默行为量了出来，这说明「默认引擎不变」这类断言也要按来源分，不能整句概括。

#### 8.17 T-05 第五轮复审与返修 5（2026-11-29，评审 `18ae499`，返修 `7b5c2a3`，规范 `821389b`）

第五轮独立复审（报告 `plan-artifacts/plan-084/review-5/review-report.md`）：R-40～R-43 关闭（默认引擎那句按实测成立；嵌套 `source` 的四处描述与实测逐字相符；计划文件里没有 `unused_mut`；重定向目标的截断已文档化并钉住）。一条阻断（R-44）——返修 4 只覆盖 Shell 自己解析重定向的那条路，pipeline 段与 `shell_query` 的重定向仍由平台 Shell 打开——与一条该修（R-45），另有两条备注。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-44 `shell_query("cmd /c echo hi > ../outside2.txt")` 在 `--sandbox`/`--writable` 下写到外面并退出 0；pipeline 段的重定向（`system`/`shell_run`）在 `--read-only` 下写出文件。返修 4 的 `resolve_path` 只在 `execute_external_with_redirect` 里，这两条路从不经过它 | 阻断 | `execute_pipeline_to_atom` 在每个段的派发前解析该段的重定向并逐个 `resolve_path`（新 `check_redirect_targets`，stdin 读、stdout/stderr 写；结果只用来检查，不接管打开，平台 Shell 仍按原文执行）——拒绝产生的报告仍是 `denied_path`，经 `is_path_refusal` 结束候选的脚本。CLI 用例加 `shell_query` 与 pipeline 段两条腿；会话用例加 `shell_query` 与 `shell_run` 的 pipeline 两条腿 |
| R-45 `resolve_path` 把 Windows 设备名规范化成字面文件：`> NUL` 建出名为 `NUL` 的文件、`--read-only` 下 `> NUL`/`2>NUL` 被误拒、`< NUL` 失败。内建的重定向（`apply_output_redirect`）本来就有这个毛病，返修 4 把它扩到了外部命令与默认引擎 | 该修（高） | `resolve_path` 对设备名原样返回：不做策略检查、不规范化。内建、外部、默认引擎一并生效。用例在 `--read-only` 下跑 `echo x > NUL` 与 `cmd /c echo x > NUL`，断言成功且目录里没有名为 `NUL` 的文件。**设备名的名单以 §8.18 为准**：原名、末尾的点忽略、不含 `CLOCK$`、带扩展名的是普通文件（本行的初版把 `CLOCK$` 与扩展名也算进去，后被 R-49、R-53 改正） |
| R-46 `ls ..`/`find ..`/`du ..` 在 `--sandbox` 下仍读沙箱外，`tee` 写到外面，`..\` 前缀脚本的读取不经过 `resolve_path`；规范第 77 行的「`--sandbox` 外的读写」没有限定 | 备注 | 规范把范围写准（策略作用于 Shell 自己解析并打开的文件；上述遍历/`tee`/脚本读取是既有缺口），§10 加一条路由 |
| R-47 §10 的默认引擎挂起只写了 `.\` 前缀文件的写法，没写 `system("source lib.ash")` | 备注 | §10 条目补上（两种拼法都挂，实测 `timeout` 124） |

返修 5 后在 `7b5c2a3` 上重放（`plan-artifacts/plan-084/repair-5/*.log`；auto-lang 主线 `c646dbf6`）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 21 例全绿（拒绝用例加 query/pipeline 两条腿与 `NUL` 两条腿） | 3.3s |
| `ace_repl` | 5 例全绿：对照 0.49s、R-32 腿 2.38s、会话拒绝腿 1.86s（四次派发）、V-03 9.41s、V-04 4.80s | 18.6s |
| `-p ash`（`--no-fail-fast`） | 181 过、3 红（`tail_cmd` 的 `spill_writes_readable_unique_files` 与 `examples_parity` 的 `ls_equivalence`/`find_maxdepth_equivalence`）。复核（§8.18 的 R-52）：`examples_parity` 的两条单独跑 3+1 次全绿；`within_limit_freezes_full` 本机单独跑 4 次全绿，而第六轮复审在其环境里 5 次红 4 次——这个家族的红依赖环境与负载，机制见 §10 | 约 70s |
| `-p auto-shell`（`--no-fail-fast`） | 827 过、1 红（既有的 `test_auto_expression_execution`） | 约 55s |
| 单元 | 不变（`script_session` 19、`shell` 修复用例） | <0.1s |

哈希（sha256 前 16 位，`7b5c2a3`）：`ace_script.rs` `2d0ce0ca4acd28eb`；`ace_repl.rs` `77aa1f8b3db445e0`；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `a45ac68a4732d26b`（未变）；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `8c04065a262fca85`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`（未变）；ash-core `security.rs` `0aa104425dd63ddb`（未变）。规范在 `821389b`。

这一轮的两个教训：同一条规则在 Shell 里有三条独立通路（单条命令、pipeline 段、query），修一条不等于修全——「路径一级的拒绝」要在每条通路上都有腿（这一轮三条都接到了同一个 `check_redirect_targets`）。另外，「把路径规范化」不是无害的整理动作：Windows 的设备名在 `\\?\` 形式下会变成字面文件，策略与规范化都必须先认出它们不是路径。

#### 8.18 T-05 第六轮复审与返修 6（2026-11-29，评审 `03939e4`，返修 `9f24d61`，规范 `d5dc521`）

第六轮独立复审（报告 `plan-artifacts/plan-084/review-6/review-report.md`）：返修 5 在它点名的三条通路上正确——`system`、`system` 里的 pipeline、`shell_query`、`shell_run`、`shell_run` 里的 pipeline，`>`/`>>`/`2>`/`2>>` 在 `--read-only` 与根外都被拒，`<` 放行，根内的各形态照常；`NUL` 恢复为设备；引号里的 `>`、`2>&1`、`$VAR` 目标、带空格的路径、根内 `..` 与无重定向的管道都没有误拒。两条阻断：还有第四条派发通路（后台任务）从不解析重定向；返修 5 引入的设备名扩展名规则在这台机器上是错的（`NUL.txt` 是普通文件）。另有两条措辞与一条记录不准。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-48 后台任务（`cmd &`）把整行交给平台 Shell，它打开重定向；`execute_background` 只做了命令名检查。`--read-only` 下 `system("cmd /c echo hi > f &")` 写出 `f`，CLI 与会话都是 `outcome=ok`、无诊断 | 阻断 | `execute_background` 在派发前也调 `check_redirect_targets`（与另外三条通路同一个检查）；拒绝经 `is_path_refusal` 结束候选脚本。CLI 用例加后台腿、会话用例加一次派发 |
| R-49 `is_windows_device` 剥掉扩展名，但在这台 Windows 上 `NUL.txt`/`CON.txt`/`NUL.log` 是普通文件：`--read-only` 下它们被写、`> ../NUL.txt` 能写进沙箱/根外；规范与 §8.17 还写着「带扩展名也算」 | 阻断（返修 5 引入） | 设备名只认原名（任意目录、大小写不敏感），不再剥扩展名——`NUL.txt` 照常路径检查、`--read-only` 下被拒。用例加 `> NUL.txt` 一条腿；规范与 §8.17 的措辞改正（这台机器实测：`NUL.txt` 建出 4 字节文件，`NUL` 不建文件） |
| R-50 外部命令的实参里被引号包住的 `>`（`findstr "x>y"`）ash 不当作重定向，`parse_command` 去引号后平台 Shell 仍会当作重定向 | 备注 | 规范的范围句列出这条既有缺口（返修 12 之后不再是缺口：结构规则按行拒绝，见 §10），§10 路由给 `parse_command`/平台回退的属主 |
| R-51 规范第 77 行的默认引擎句只对单条命令的重定向成立：`shell_query(... > f)` 在默认引擎上打印 `Error: security: …`、状态 0、退出 0；`shell_run(...)` 打印后退出 1 | 该修（措辞） | 改为按路径分开写：默认引擎的呈现不在契约内；单条命令的重定向拒绝是静默的，命令名一级的打印后继续、退出 0（V-02 的对照），pipeline 段与 query 上的拒绝打印一行、状态与退出码按调用方（实测 query 0、`shell_run` 1） |
| R-52 §8.17 写「四条单独跑 4/4 绿」不实：那 4 次是 `examples_parity` 的两条（3+1），`tail_cmd` 的两条没跑；复审量到 `within_limit_freezes_full` 单独跑 5 次红 4 次（本机 4 次全绿） | 备注 | §8.17 的行程表改正；§10 的 `tail_cmd` 条目写明这个用例不只依赖并发，环境与负载也参与 |

返修 6 后在 `9f24d61` 上重放（`plan-artifacts/plan-084/repair-6/*.log`；auto-lang 主线 `c646dbf6`）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 21 例全绿（拒绝用例加后台与 `NUL.txt` 两条腿） | 3.3s |
| `ace_repl` | 5 例全绿：对照 0.49s、R-32 腿 2.38s、会话拒绝腿 2.25s（五次派发）、V-03 9.31s、V-04 6.92s | 21.4s |
| `-p ash`（`--no-fail-fast`） | 183 过、1 红（`tail_cmd` 的 `spill_writes_readable_unique_files`） | 约 65s |
| `-p auto-shell`（`--no-fail-fast`） | 826 过、2 红（既有的 `test_auto_expression_execution` 与 `ai::suggest` 的 `PENDING` 抖动，两者在前几轮单独跑都是绿的） | 约 55s |
| 单元 | 不变（`script_session` 19、`shell` 修复用例） | <0.1s |

哈希（sha256 前 16 位，`9f24d61`）：`ace_script.rs` `7604b3bf99e68b84`；`ace_repl.rs` `3fb30960d53b6501`；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `a45ac68a4732d26b`（未变）；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `53d4fd6f24e8c1bb`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`（未变）；ash-core `security.rs` `0aa104425dd63ddb`（未变）。规范在 `d5dc521`。

现在四条从脚本可达的派发通路（单条命令、pipeline 段、query/`shell_query`、后台任务）都在派发前过同一个 `check_redirect_targets`；heredoc 的读取路径在 `av` 上不可达（预处理按名拒绝），live-tail 的启动只由 REPL 提示符安装（按代码路径）。两个教训：这类规则的通路要枚举到「谁打开文件」为止，第四条的漏掉是因为只数了前三条；设备名的「带扩展名也算」是按 Windows 文档推的，没有实测——平台细节必须量，规范里写的每个细节都要有实测或代码路径撑着。

#### 8.19 T-05 第七轮复审与返修 7（2026-11-29，评审 `da5d5d7`，返修 `649e2b5`，规范 `88d326d`）

第七轮独立复审（报告 `plan-artifacts/plan-084/review-7/review-report.md`）：返修 6 关闭 R-48 与 R-49 的扩展名部分（40 条扩展名探针、22 条后台重定向探针、全部设备名、`<` 放行、根内各形态、误拒清单都符合；V-01～V-05 与整包重放通过）。两条阻断：`CLOCK$` 被当成设备，但这台机器上它是普通文件（整张名单里只有它建出文件），query 通路因此能在 `--read-only` 下写出、`../CLOCK$` 能出沙箱；平台打开的目标里 `%VAR%`/`%CD%` 由平台展开，ash 检查的是字面量，`--sandbox`/`--writable` 可被 `%CD%/../x` 绕过。另有一条措辞与三条备注。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-53 `CLOCK$` 在设备名单里，但本机 `cmd /c echo y > CLOCK$` 建出真实文件（`CON` 写控制台、`PRN`/`AUX`/`COM1`/`LPT9` 以 `os error 2` 失败，都不建文件）；`shell_query` 保留 `$`，于是 `--read-only` 下写出、`../CLOCK$` 写出沙箱 | 阻断 | 从 `is_windows_device` 与规范里去掉 `CLOCK$`；现在 `CLOCK$` 是普通文件名（且带 `$`，见 R-54 的 fail-closed 规则），`--read-only` 下被拒。用例加 `shell_query("cmd /c echo hi > CLOCK$")` 一条腿（query 通路才保留 `$`，`system` 的可变替换会吃掉它，那条腿是「因为错的原因通过」） |
| R-54 平台打开的目标里 `%VAR%`/`%CD%`（PowerShell 的 `$env:`/`$(…)`/反引号）由平台展开：ash 解析字面量、判为「在根内」，平台却打开根外 | 阻断 | 新增 `check_platform_target`：路径限制生效时，目标含 `%`/`$`/反引号/`!` 一律拒绝（`shell.denied`、`rule=expansion`）——无法忠实复现平台的展开，就 fail closed；没有路径限制时照旧交给平台展开（既有行为）。用例加 `%CD%/../p084_escape.txt` 在 `--sandbox` 下被拒且不落盘 |
| R-56 `NUL.`（末尾的点）在本机是设备，但返修 6 的整名比较把它当文件，`--read-only` 下被误拒（`03939e4` 时可用） | 备注 | 比较前按 Windows 的规则去掉末尾的点与空格（`NUL.` → `NUL`），不剥扩展名（`NUL.txt` 仍是文件）。用例在 `--read-only` 下跑 `echo x > NUL.` 与 `cmd /c echo x > NUL.` |
| R-55 默认引擎那句对 `system()` 里的 pipeline 不成立（实测静默、状态 1、退出 0），后台形态没提 | 该修（措辞） | 规范改成按回调列（`system()` 三种形态都静默；`shell_query` 打印、状态 0、退出 0；`shell_run` 打印、状态 1、退出 1；命令名一级打印、状态 1、退出 0） |
| R-57 §8.18 说「§8.17 的措辞改正」，但 §8.17 的 R-45 行没动 | 备注 | §8.17 的 R-45 行标注「设备名名单以 §8.18 为准」（原名、末尾点忽略、不含 `CLOCK$`、带扩展名的是文件） |
| R-58 进程替换 `<(...)` 的临时文件写在系统临时目录、不经过路径检查 | 备注 | 加进规范的范围句与 §10 的路径策略路由 |

返修 7 后在 `649e2b5` 上重放（`plan-artifacts/plan-084/repair-7/*.log`；auto-lang 主线 `c646dbf6`）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 21 例全绿（拒绝用例加 `NUL.`、`CLOCK$`、`%CD%` 三组腿） | 3.3s |
| `ace_repl` | 5 例全绿：对照 0.48s、R-32 腿 2.37s、会话拒绝腿 2.24s、V-03 9.10s、V-04 4.82s | 19.0s |
| `-p ash`（`--no-fail-fast`） | 184 过、0 红（本轮这一次；第八轮复审的同一套件另一次跑出过两条既有的 `tail_cmd` 抖动，§8.20 的 R-63） | 约 65s |
| `-p auto-shell`（`--no-fail-fast`） | 827 过、1 红（既有的 `test_auto_expression_execution`） | 约 55s |
| 单元 | 不变（`script_session` 19、`shell` 修复用例） | <0.1s |

哈希（sha256 前 16 位，`649e2b5`）：`ace_script.rs` `4f9083faae132d81`；`ace_repl.rs` `3fb30960d53b6501`（未变）；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `a45ac68a4732d26b`（未变）；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `b5544fac2936e8fb`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`（未变）；ash-core `security.rs` `0aa104425dd63ddb`（未变）。规范在 `88d326d`。

这一轮的两个教训：设备名不能按文档的名单猜——`CLOCK$` 在这台机器上是文件，名单里每一个都要量（复审逐个量过，只有它建出文件）；「平台 Shell 打开的文件」与「ash 打开的文件」语义不同——前者会先展开变量，检查字面量不等于检查落点。复现不了平台的展开时，fail closed 是唯一诚实的做法，并且要把这一点写进规范，而不是留在检查的假设里。

#### 8.20 T-05 第八轮复审与返修 8（2026-11-29，评审 `acf8b52`，返修 `6e3bd70`，规范 `ae2a72d`）

第八轮独立复审（报告 `plan-artifacts/plan-084/review-8/review-report.md`）：R-53 关闭（22 个设备名逐个量过，只有 `CLOCK$` 建出文件；`--read-only` 与根外、四条通路都拒）、R-54（四条通路与会话里含展开记号的目标都被拒，无策略时平台展开照旧）、R-55（八种形态重测，新的按回调表逐行相符）、R-56（`NUL.`/`NUL `/`NUL...`/`CON.` 是设备，`NUL.txt`/`NUL.log`/`nul.txt` 是文件）、R-57、R-58 关闭。两条阻断：一条平台打开的行里可能有第二个重定向（`a && b > f &`），而 `parse_redirect` 只看一个；`cd` 在行内会改变平台解析目标的目录，检查用的却是 ash 的 cwd。另有三条备注，并更正了它自己上一轮的两处推理（导出的变量**会**进子进程环境——`std::env::set_var`；本轮的 diff 是 4 个文件）。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-59 复合的后台行/段里只检查一个重定向：`system("cmd /c echo hi > ../x && echo b > in.txt &")` 在 `--sandbox`/`--writable` 下写出根外、退出 0、无诊断（也绕过 `rule=expansion`） | 阻断 | `check_redirect_targets` 在路径限制生效时，若这一行既有重定向又有命令分隔符（`|`、`\|\|`、`&&`、单个 `&`；引号内与 fd 复制 `>&`/`<&` 不算），整行拒绝（`rule=compound`）；没有限制时照旧。用例：`&&` 后台行与 `cd .. & … >` 两条在 `--sandbox` 下被拒、不落盘；`> NUL 2>&1` 在 `--read-only` 下仍通过 |
| R-60 `cd` 在平台行内改变解析目录：`cmd /c cd <dir> & echo hi > x.txt` 在 pipeline 段、`shell_query` 或后台上写到别处（没有 `..`、没有展开记号） | 阻断 | 同一条复合规则覆盖（`cd … & … > f` 是复合行）：ash 不重放平台的分隔与 `cd`，整行 fail closed |
| R-61 fail-closed 规则会误拒根内合法名字（含 `%`/`$`/反引号/`!`），`--read-only` 下连 `<` 读目标也被拒；规范只写了规则、没写代价，消息把单个 `%` 说成「shell 展开」 | 备注 | 读目标只在 `--sandbox`/`--writable` 下适用这条规则（`--read-only` 不限制读）；消息改成「含平台 Shell 可能展开的字符」；规范写明代价（限制生效时合法名字也被拒，fail closed） |
| R-62 `CONIN$`/`CONOUT$` 在本机是设备，但不在规范的名单里（今天只被 `$` 规则顺带拦住） | 备注 | 加进设备名单；设备目标直接跳过展开规则（不是文件、没有策略） |
| R-63 §8.19 的 `-p ash`「184 过、0 红」偏乐观：同一套件另一次跑出过两条既有的 `tail_cmd` 抖动 | 备注 | §8.19 的行改成「本轮这一次」并注明复审的另一次 |
| R-64 程序按自身逻辑写文件（`powershell -Command Set-Content`、`cmd /c copy`）在 `--read-only` 下仍能写 | 备注 | 加进规范的范围句与 §10 的缺口列表（策略按命令名拦，不审计程序内部的文件操作） |

返修 8 后在 `6e3bd70` 上重放（`plan-artifacts/plan-084/repair-8/*.log`；auto-lang 主线 `c646dbf6`）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 21 例全绿（拒绝用例加复合行两条腿与 `2>&1` 的对照） | 3.3s |
| `ace_repl` | 5 例全绿：对照 0.49s、R-32 腿 2.4s、会话拒绝腿 2.2s、V-03 9.1s、V-04 4.8s | 19.2s |
| `-p ash`（`--no-fail-fast`） | 184 过、0 红 | 约 65s |
| `-p auto-shell`（`--no-fail-fast`） | 827 过、1 红（既有的 `test_auto_expression_execution`） | 约 55s |
| 单元 | 不变（`script_session` 19、`shell` 修复用例） | <0.1s |

哈希（sha256 前 16 位，`6e3bd70`）：`ace_script.rs` `9218b4d921b5f863`；`ace_repl.rs` `3fb30960d53b6501`（未变）；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `a45ac68a4732d26b`（未变）；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `2fbbbc9b39aa8ed6`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`（未变）；ash-core `security.rs` `0aa104425dd63ddb`（未变）。规范在 `ae2a72d`。

这一轮的教训：平台 Shell 打开的不是「一个目标」，是「一段程序」——同一行里的第二个重定向、`cd` 之后的重定向都落在别处。要么忠实重放平台的分隔与 `cd`（ash 做不到），要么整行 fail closed；这一轮选后者，并把它写成一条具名规则。凡是「ash 只看得懂一部分、平台看得懂全部」的输入，规范里都要说清楚哪些部分不在检查内。

#### 8.21 T-05 第九轮复审与返修 9（2026-11-29，评审 `7a1e958`，返修 `04063b9`，规范 `258e3ac`）

第九轮独立复审（报告 `plan-artifacts/plan-084/review-9/review-report.md`）：返修 8 对字面分隔符关闭了 R-59/R-60（四条通路×三种标志都拒；引号、`2>&1`、普通管道、无策略形态都没被误伤），R-61～R-64 的记录关闭，重放全绿（`ace_script` 21/21、`ace_repl` 5/5、`-p ash` 184/0、`-p auto-shell` 827/1 既有）。两条阻断，都是「检查解析的是字面行、平台解析的是别的东西」这一类：数字文件描述符的重定向（`0>`、`3>`…、`3>&1`）`parse_redirect` 不建模；cmd 会先替换 `%VAR%`，替换出来的重定向/分隔符在字面行里不存在，检查直接返回。两条备注：`--read-only` 下只有读重定向的复合行被误拒；`2>&1` 的对照腿在单条命令上，根本没进检查。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-65 数字 fd 重定向（`0>`、`3>`…`9>`、`3>&1`）`parse_redirect` 看不见，平台照开：`--sandbox`/`--writable` 下写出根外，`--read-only` 下 `3> NUL` 也写出（pipeline、`shell_query`、后台与会话） | 阻断 | `has_unmodelled_fd`：平台打开的行里，`>`/`2>`/`2>&1` 之外的「数字紧跟 `>` 且在词边界」整行拒绝（`rule=fd-redirect`，路径限制生效时）。用例：`shell_query("cmd /c echo hi 3> ../p084_fd.txt")` 在 `--sandbox` 下被拒、不落盘 |
| R-66 cmd 先替换 `%VAR%`：`export("P084", "> ../x")` 之后 `system("cmd /c echo hi %P084% &")` 在 `--sandbox`/`--writable`/`--read-only` 下写出根外，字面行里没有任何操作符，检查直接返回 | 阻断 | `expand_percent`：路径限制生效时先按 cmd 的规则替换（`%CD%` 是本 Shell 的目录，其余取自子进程环境——`export` 写在那里；未定义保持字面，`%%` 与落单的 `%` 不动），再对被替换后的行做重定向、复合与目标检查。没有可见重定向的**外部命令**（单条命令通路）也进这条检查——平台会打开替换出来的文件。用例：单条与后台两种形态在 `--sandbox` 下被拒、不落盘 |
| R-67 `--read-only` 下只有读重定向的复合行被误拒（该策略不限制读） | 备注 | 复合规则只在「重定向会写」或「读也被限制」（`--sandbox`/`--writable`）时生效；`--read-only` 下 `cmd /c findstr a < NUL &` 照常运行。用例 |
| R-68 `2>&1` 的对照腿是单条命令，根本不进 `has_compound_operator`，误处理也测不出来 | 备注 | 改成 `shell_query("cmd /c echo hi > NUL 2>&1")`（平台打开的行） |
| PowerShell 回退会把命令文本里的 `$env:…`/`$(…)`/反引号展开（可能变成重定向），ash 不模拟 PowerShell 的解析 | 与 R-54 同类 | 写进规范的缺口列表与 §10 路由；本轮的 `expand_percent` 只模拟 cmd 的 `%` |

返修 9 后在 `04063b9` 上重放（`plan-artifacts/plan-084/repair-9/*.log`；auto-lang 主线 `c646dbf6`）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 21 例全绿（拒绝用例加 fd、`%VAR%` 单条与后台、`--read-only` 读复合行四组腿） | 3.3s |
| `ace_repl` | 5 例全绿：对照 0.49s、R-32 腿 2.4s、会话拒绝腿 2.2s、V-03 9.1s、V-04 4.8s | 19.1s |
| `-p ash`（`--no-fail-fast`） | 183 过、1 红（`tail_cmd` 的同一毫秒撞名） | 约 65s |
| `-p auto-shell`（`--no-fail-fast`） | 827 过、1 红（既有的 `test_auto_expression_execution`） | 约 55s |
| 单元 | 不变（`script_session` 19、`shell` 修复用例） | <0.1s |

哈希（sha256 前 16 位，`04063b9`）：`ace_script.rs` `ac423ea31b594f7f`；`ace_repl.rs` `3fb30960d53b6501`（未变）；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `a45ac68a4732d26b`（未变）；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `56ba2a365280642a`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`（未变）；ash-core `security.rs` `0aa104425dd63ddb`（未变）。规范在 `258e3ac`。

这一轮的教训：检查要看「平台将要执行的文本」，不是「用户写的文本」。cmd 的 `%` 替换是真能重放的一步（环境加 `%CD%`，未定义保持字面），做出来比拒绝所有 `%` 好——既关掉了注入，也没有误拒 `%` 字面量；而 PowerShell 的 `$`/反引号解析复现不了，就只能具名写进缺口。数字 fd 这类「解析器不认识的合法语法」也一样：不建模就整行 fail closed，且要把这条规则写进规范。

#### 8.22 T-05 送审自查补记（2026-11-29，返修 `c23ffcd`，规范 `81363e8`）

第九轮复审之后、第十轮送审之前，按同一类问题自查，补上一处：`parse_redirect` 每条命令只留一个重定向，而 `%VAR%` 展开可以给一条**已经有重定向**的命令再加上第二个（`export("P084", "> ../x")` + `system("cmd /c echo hi > inside.txt %P084%")`）：第一个由 ash 打开，第二个由 cmd 打开，检查看不到第二个。修法：不再依赖 `parse_redirect` 的目标，改为在被替换后的行上扫描**每一个**重定向目标（引号内不算，`>>`/`2>` 算，`>&`/`<&` 没有路径），逐个检查；外部命令的单条命令行无论有没有可见重定向都走这条检查。用例：该形状在 `--sandbox` 下被拒、`../p084_second.txt` 未生成。

重放（`plan-artifacts/plan-084/repair-10/*.log`）：`ace_script` 21/21（3.3s）、`ace_repl` 5/5（19.0s）、`-p ash` 183/1（`tail_cmd`）、`-p auto-shell` 827/1（既有）。

哈希（sha256 前 16 位，`c23ffcd`）：`ace_script.rs` `5853eb030a7fcc40`；`shell.rs` `7380f3e5b4d3f168`；其余九个与 §8.21 相同。规范在 `81363e8`。

教训：`parse_redirect` 是 Shell 自己执行重定向用的解析器，不是「平台会打开什么」的完整模型；检查要用后者，写法就是扫描目标，而不是复用前者的结果。

#### 8.23 T-05 第十轮复审与返修 10（2026-11-29，评审 `cf58d1f`，返修 `6f57af9`，规范 `76e203c`）

第十轮独立复审（报告 `plan-artifacts/plan-084/review-10/review-report.md`）：R-65～R-68 在它们报告的形状上关闭；V-01～V-05 与整包重放通过（`ace_script` 21/21 3.60s、`ace_repl` 5/5 19.54s、`-p ash` 183/1、`-p auto-shell` 827/1 既有）。两条阻断是返修 9 的检查器自己的毛病：引号与转义按 bash/PowerShell 而不是 cmd 读；`%VAR:…%` 参数替换不建模。一条该修：复合规则在改造时丢了策略门。三条记录备注（`^>` 误拒、两条腿不咬）。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-69 扫描器把 `\` 当 `"` 的转义、把 `'` 当引号（bash/PowerShell 的规则）：`cmd /c echo "a\" > f` 在 cmd 里引号已闭合、`f` 被写，而检查还在「引号内」 | 阻断 | 扫描器改按 cmd 读：只有 `"` 是引号，`'` 与 `\` 是普通字符，`^` 转义下一个字符（`scanner_quote_step`，三个扫描器共用）。用例：该形状在 `--sandbox` 下被拒、不落盘 |
| R-70 `%VAR:old=new%`/`%VAR:~n,m%` 不被建模：导出值经参数替换注入重定向，检查看不到 | 阻断 | `has_parameter_substitution`：百分号对内含 `:` 时，路径限制下整行拒绝（`rule=expansion`）。用例 |
| R-71 复合规则在 `04063b9` 里丢了 `path_policy_active()` 门：无策略时复合行也被拒（`shell_query("cmd /c echo a & echo b > nb.txt")`、`ash -c`） | 该修 | 门恢复；用例在无标志下跑复合行并通过、`nb.txt` 落盘 |
| R-72 脱字符转义（`^>`）被当成重定向而误拒 | 备注 | 不靠文档兜：扫描器按 cmd 跳过 `^` 后的字符（`^>` 不是重定向），不再误拒 |
| R-73 R-67 的腿用尾部 `&`，而它在 `execute_inner` 就被当作后台后缀剥掉，根本到不了复合检查 | 备注 | 用例改成段内的裸 `&`（`cmd /c findstr a < NUL & echo b | findstr c`），`--read-only` 下通过 |
| R-74 R-65 的腿只带一个重定向，旧检查（`parse_redirect`）本来也会拒，`7a1e958` 上就能过 | 备注 | 改成 `> ../p084_fd.txt 3> inside_zz.txt`：`parse_redirect` 只留一个（留的是里面的那个），扫描器两个都看，`7a1e958` 上会漏、现在被拒 |
| R-75 规范把外部命令的单条命令行说成「平台打开」；它解析到的那一个其实是 ash 打开 | 备注 | 措辞改准：ash 打开自己解析到的那一个，检查覆盖整行每个目标（因此比「只查自己打开的」更严） |

顺带删掉了 R-65 那条独立的数字 fd 规则：扫描器已经逐个看目标（数字后面那个 `>` 也在内），而 `>&`/`<&` 的文件描述符复制没有路径——规则冗余，且会把 `5>f`（f 在根内）误拒。

返修 10 后在 `6f57af9` 上重放（`plan-artifacts/plan-084/repair-11/*.log`；auto-lang 主线 `c646dbf6`）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 21 例全绿（拒绝用例加反斜杠引号、参数替换、无策略复合行三组腿，改 fd 与读复合两条腿） | 3.3s |
| `ace_repl` | 5 例全绿：对照 0.49s、R-32 腿 2.4s、会话拒绝腿 2.2s、V-03 9.1s、V-04 4.8s | 18.9s |
| `-p ash`（`--no-fail-fast`） | 183 过、1 红（`tail_cmd` 的同一毫秒撞名） | 约 65s |
| `-p auto-shell`（`--no-fail-fast`） | 827 过、1 红（既有的 `test_auto_expression_execution`） | 约 55s |
| 单元 | 不变（`script_session` 19、`shell` 修复用例） | <0.1s |

哈希（sha256 前 16 位，`6f57af9`）：`ace_script.rs` `d0bcdf077f6fcaaa`；`ace_repl.rs` `3fb30960d53b6501`（未变）；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `a45ac68a4732d26b`（未变）；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `e109aa381b3836c5`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`（未变）；ash-core `security.rs` `0aa104425dd63ddb`（未变）。规范在 `76e203c`。

这一轮的两个教训：引号与转义是 cmd 的，不是 bash 的——检查器读的必须是平台的语言，「按习惯写」又一次错在没量（`"a\" > f` 在 cmd 里是真重定向）。另外，腿也会「看起来在测」：R-65 的旧腿测的形状旧检查也会拒，直到换成 `parse_redirect` 真会丢的那一个才咬住；改造检查器时要一并检查哪些腿已经失去意义。

#### 8.24 T-05 第十一轮复审与返修 11（2026-11-29，评审 `864c9e0`，返修 `6d42688`，规范 `87185d6`）

第十一轮独立复审（报告 `plan-artifacts/plan-084/review-11/review-report.md`）：R-69/R-70/R-71 与第十轮的备注在四条通路、三种标志上都关闭；V-01～V-05 与整包重放通过（`ace_script` 21/21 3.30s、`ace_repl` 5/5 18.91s、`-p ash` 183/1、`-p auto-shell` 827/1 既有）。一条阻断：cmd 会把目标里的 `^` 去掉（`> ^..\f` 对它是 `..\f`），检查却按字面解析——`^..` 被当成一个目录名，落在根内，平台却写到根外；一条备注：单引号那处误拒的代价没有写进规范。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-76 cmd 去掉目标里的 `^`：`> ^..\f` 对 cmd 是 `..\f`（根外），字面解析是 `^..` 目录（根内）——`shell_query`、pipeline 段、后台在 `--sandbox`/`--writable` 下写出根外，退出 0、无诊断；`--read-only` 因写一律拒而无事，单条命令由 ash 打开也安全 | 阻断 | `redirect_targets` 读无引号目标时也按 cmd 去掉 `^` 并取下一个字符字面（引号内 `^` 是字面量，不处理）。用例：该形状在 `--sandbox` 下被拒、根外不落盘 |
| R-77 「单引号是普通字符」让 `cmd /c echo 'a > b'` 在 `--read-only` 下被拒（路径记成 `…\b'`），而 ash 交给平台的是重新加引号的 `"a > b"`、什么也不写；规范没写这处代价 | 备注 | 规范写明：ash 交给平台的是重新加引号的参数，检查按行里看到的样子判定，所以单引号里的 `>` 在限制下按重定向拒绝，即便平台最后当字面量——fail closed 的代价 |

返修 11 后在 `6d42688` 上重放（`plan-artifacts/plan-084/repair-12/*.log`；auto-lang 主线 `c646dbf6`）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 21 例全绿（拒绝用例加脱字符目标一条腿） | 4.5s |
| `ace_repl` | 5 例全绿：对照、R-32 腿、会话拒绝腿、V-03、V-04 都通过 | 22.2s |
| `-p ash`（`--no-fail-fast`） | 182 过、2 红（`tail_cmd` 的两条，既有的同毫秒撞名与阈值抖动） | 约 65s |
| `-p auto-shell`（`--no-fail-fast`） | 827 过、1 红（既有的 `test_auto_expression_execution`） | 约 55s |
| 单元 | 不变（`script_session` 19、`shell` 修复用例） | <0.1s |

哈希（sha256 前 16 位，`6d42688`）：`ace_script.rs` `bc12ff9faef90a6a`；`ace_repl.rs` `3fb30960d53b6501`（未变）；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `a45ac68a4732d26b`（未变）；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `f9642a4ed40d2e62`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`（未变）；ash-core `security.rs` `0aa104425dd63ddb`（未变）。规范在 `87185d6`。

这一轮的教训：平台的词法一步都不能少——`^` 不只在命令行里转义，也在目标里，去掉它之后才是 cmd 真正打开的名字。十一轮下来，这类洞越来越窄（命令名 → 目标 → 目标里的转义），但每一条都是「检查读的文本与平台读的文本差一步」。如果再来一条，就不再补词法：限制生效时，平台打开的路径（pipeline 段、`shell_query` 的行、后台）不接受重定向，整行拒绝，单条命令的重定向仍由 ash 自己打开——结构取代解析。

#### 8.25 T-05 第十二轮复审与返修 12——结构取代解析（2026-11-29，评审 `ff6b0b8`，返修 `da85bf4`，规范 `b26a745`）

第十二轮独立复审（报告 `plan-artifacts/plan-084/review-12/review-report.md`）：R-76/R-77 关闭；两条阻断，同一个根因——检查读的文本不是平台解析的文本（平台先去掉引号与 `^`、替换 `%VAR%`）：`shell_query("cmd /c echo hi > \"\"..\\..\\f")` 与 `> "^..\\..\\f"` 在四条通路、三种标志下写出根外，退出 0、无诊断。这正是 §8.24 预告的情况，本轮按决定换结构。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-78 空引号目标：`> ""..\..\f`。ash 的解析把引号去掉后目标为空（或拼成别的名字），检查看的是空目标；平台把去引号后的文本拼起来，`f` 在根外。引号名加续写（`> "x"..\..\..\..\f`）同理 | 阻断 | 结构规则（见下）：平台打开的行里出现任何 `>` 就整行拒绝 |
| R-79 引号里或紧邻引号的 `^`：`> "^..\..\f"`、`> ^"..\..\f"`、`2>"^..\..\f"`。检查按字面看引号/脱字符，平台去引号后又去掉 `^` | 阻断 | 同上（`^` 也在拒绝字符集里） |
| R-80 规范的成本列表漏了 `%`（它也在 `rule=expansion` 的拒绝字符里） | 备注 | 新规则的成本句把 `%` 写进去（现在的字符集是 `>`、`<`、`%`、`$`、反引号、`!`、`^`） |
| R-81 单条命令在限制下也拒绝含 `^` 的剩余文本，即使 ash 自己会把文件写在根内 | 备注 | 结构规则只检查「本 Shell 打开的定向之外剩下的文本」：重定向由 ash 打开、目标按策略检查，剩余文本不含 `^` 时照常运行（`> ^..\..\c` 是这种形状：目标解析回根内、照常写；`> ^..\f` 因为 `^..` 目录不存在而以 `os error 3` 结束、不落盘——是目标本身不可用，不是规则误拒）——这处误拒随新规则消失 |

新规则（写进规范）：路径限制生效时，平台打开的行（pipeline 段、`shell_query` 的行、后台任务，以及外部单条命令里本 Shell 打开的定向之外剩下的文本）不得出现重定向或展开/转义记号——`>`、`<`（`--read-only` 只管写，此时 `<` 不算）、`%`、`$`、反引号、`!`、`^`；`>&`/`<&` 的文件描述符复制不算。命中即整行拒绝（`rule=platform-line`）。Shell 自己打开的重定向（内建、注册命令、Auto 命令、单条外部命令解析到的）仍逐个检查目标。删除了为追 cmd 词法而写的 `expand_percent`、`redirect_targets`、`scanner_quote_step`、`has_compound_operator`、`has_parameter_substitution`、`check_platform_target`，以及 `rule=compound`、`rule=expansion`、`rule=fd-redirect` 三条旧规则（净减 226 行）。

代价（规范写明）：限制下平台打开的路径里连字面量 `>`、`%`、`^` 都拒；单条命令的剩余文本也拒这些字符（如 `cmd /c echo 100%`）。`2>&1`/`>&2`/`<&0` 不受影响；要在限制下写文件，用单条命令的重定向（`system("cmd /c echo x > f")`），ash 自己打开、目标按策略检查。

返修 12 时在本机重放（auto-lang 主线 `c646dbf6`）：`ace_script` 21/21（3.3s）、`ace_repl` 5/5（19.0s）、`-p ash` 183/1（`tail_cmd`）、`-p auto-shell` 827/1（既有）；当时的日志没有留存，返修 13 之后按 §8.26 的 `repair-13/*.log` 重跑（22 例）。

哈希（sha256 前 16 位，`da85bf4`）：`ace_script.rs` `9c80de8ffededb75`；`ace_repl.rs` `3fb30960d53b6501`（未变）；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `a45ac68a4732d26b`（未变）；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `9dcbba365fbf9f2d`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`（未变）；ash-core `security.rs` `0aa104425dd63ddb`（未变）。规范在 `b26a745`。

这一轮的结论：十二轮、每轮一条词法差异，说明「忠实重放平台解析」这条路走不通——cmd 的词法不是可以逐轮补齐的清单。要么完整实现它（做不到），要么在边界上说「这类输入我不接」。选后者：规则一条、可证明、可测，代价写在规范里。这也是一个可交付的形状：限制下的安全边界清晰，不受限时行为不变。

#### 8.26 T-05 第十三轮复审与返修 13（2026-11-29，评审 `0216fe4`，返修 `432cb12`，规范 `313aa7f`）

第十三轮独立复审（报告 `plan-artifacts/plan-084/review-13/review-report.md`）：结构规则在三条平台通路上关闭了第三到第十二轮的全部形状，删除干净（六个辅助函数与三条旧规则名都不在了，没有死代码、告警不变），能力边界与代价按实测成立（`system("cmd /c echo x > f")` 在根内可用、根外被拒，无重定向的管道照常，无标志时行为不变）。一处绕过在平台通路之外：单条命令上 `parse_redirect` 对空引号目标返回「没有重定向」，随后执行的是**原文**，检查的却是清理后的文本——`> ""..\x` 在 `--read-only`、`--sandbox`、`--writable` 下都写出根外（`>>`、`2>`、`2>>`、`<`、`''`、`&&` 链的组合同理）。另有两条该修（新规则没有一条能咬住它的腿；§8.25 引用的重放目录当时不存在）与两条备注（§10 的过期句、`2>&1`/`>&2`/`<&0` 的说法）。处置如下。

| 发现 | 级别 | 处置 |
|---|---|---|
| R-82 单条命令：检查跑在 `clean_input` 上，而「没有重定向」的两个分支执行 `input`；空引号目标让 `parse_redirect` 返回 `None` 并把 `>` 从清理文本里丢掉，平台于是打开它 | 阻断 | 没有接管重定向时检查原文（`let checked = if redirect.is_some() { clean_input } else { input }`）。用例 `av_empty_quoted_target_on_a_single_command_is_refused`：七种写形状 × 三种限制、一种读形状、两个对照（无标志时确实写到根外；根内由 ash 打开的重定向照常） |
| R-83 返修 12 没有一条能区分新旧规则的腿（`dup` 腿在 `ff6b0b8` 上也过） | 该修 | 拒绝用例加一条平台通路腿（`shell_query` 里空引号目标，`--sandbox` 下被拒、不落盘）；它只在结构规则下成立，旧模型会放过 |
| R-84 §8.25 引用的 `plan-artifacts/plan-084/repair-13/*.log` 当时不存在 | 该修 | §8.25 改为「当时未留存」，`repair-13/` 在返修 13 补跑后生成，日志见本节（`ace-script.log` 只有 `test result` 汇总行，另三个是完整输出；用例数见本节表格与 `ace_script.rs` 的 22 个 `#[test]`） |
| R-85 §10 的过期句（说规范列着已被删除的引号缺口）；§8.25 的 R-81 例子 `> ^..\f` 并不会「照常运行」 | 备注 | §10 已是「不再是缺口」的写法（核对确认）；§8.25 的 R-81 例子改成 `> ^..\..\c`（解析回根内、照常写），并写明 `> ^..\f` 以 `os error 3` 结束是目标不可用、不是规则误拒 |
| R-86 「`2>&1`/`>&2`/`<&0` 不受影响」在单条命令上不成立：`>&2`/`<&0` 先经 ash 自己的解析器（`&2`/`&0` 被当成文件名） | 备注 | 规范写明：平台行上 `2>&1` 照常；单条命令的 `>&2`/`<&0` 是 ash 解析器的既有行为，与本规则无关。§7 的 Shell 行补上「单条外部命令里本 Shell 未接管的剩余文本」 |

**关于工作树被并发写入。** 本轮复审期间（18:22–18:27），`ash/auto-shell/src/shell.rs` 与 `ash/ash/tests/ace_script.rs` 出现了未提交的改动，内容正是 R-82 的修法（一行选择检查对象）与一个覆盖七种写形状、读形状与两个对照的用例，格式也在几分钟内被修成 rustfmt 干净。本会话逐行核对（只有这两处、没有隐藏改动）、构建、跑两侧套件与 rustfmt 后采用并提交（`432cb12` 的说明里记了来源），另外补了平台通路的腿（R-83）与对照的 `trim()`（`echo hi >` 会带一个尾空格）。写入者来源不明（不是本会话；复审代理否认改过工作树）。本会话在提交前后都核对了 `git status`，`432cb12` 的内容就是上面这些；但这是本计划执行过程中的一个真实风险，已在这里记明。

返修 13 后在 `432cb12` 上重放（`plan-artifacts/plan-084/repair-13/*.log`；auto-lang 主线 `c646dbf6`）：

| 范围 | 结果 | 用时 |
|---|---|---|
| `ace_script` | 22 例全绿（21 + `av_empty_quoted_target_on_a_single_command_is_refused`；拒绝用例加空引号目标的平台腿） | 3.3s |
| `ace_repl` | 5 例全绿（对照、R-32 腿、会话拒绝腿、V-03、V-04） | 18.9s |
| `-p ash`（`--no-fail-fast`） | 184 过、1 红（`tail_cmd` 的同一毫秒撞名） | 约 65s |
| `-p auto-shell`（`--no-fail-fast`） | 826 过、2 红（既有的 `test_auto_expression_execution` 与 `ai::suggest` 的 `PENDING` 抖动） | 约 55s |

哈希（sha256 前 16 位，`432cb12`）：`ace_script.rs` `345e4ee9fd0a50f7`；`ace_repl.rs` `3fb30960d53b6501`（未变）；`console_driver.rs` `081162d1b27c6eea`（未变）；`script_session.rs` `a45ac68a4732d26b`（未变）；`script_engine_av.rs` `de0642ea736a78dd`（未变）；`signal.rs` `af3f628f72e48393`（未变）；`shell.rs` `d71809ecc808e8b4`；`repl.rs` `5c21f20f9d31f06c`（未变）；`main.rs` `49e6903277b8492f`（未变）；ash-core `external.rs` `8cb6c2a40ce10d26`（未变）；ash-core `security.rs` `0aa104425dd63ddb`（未变）。规范在 `313aa7f`。

这一轮的教训：结构规则本身是干净的，绕过出在「检查的变量与执行的变量不是同一个」——这不是词法问题，是控制流问题；一处 `if redirect.is_some() { clean } else { input }` 的差别。另一个教训是流程：本计划的工作树在复审期间被一个来源不明的进程写过；即使内容正确，也必须逐行核对、独立构建、记录来源——「工作树是干净的」这句话只能由 `git status` 在提交前后各说一次。

#### 8.27 T-05 第十四轮复审——通过（2026-11-29，评审 `e022e9b`，规范 `313aa7f`）

第十四轮独立复审（报告 `plan-artifacts/plan-084/review-14/review-report.md`）：**`VERDICT: pass`**，绑定 `plan_revision: 1`、`reviewed_commit: e022e9b869f38b54b75c5deb10b671806c7bfb13`。轮次差异 `0216fe4..e022e9b` 为 4 个文件、+238/−7，与送审简报相符；§8.19～§8.26 的 77 个文件哈希逐个对各自提交复算全对，工作树在复审全程 `git status` 为零行（上一轮的并发写入没有重现）。复审自己驱动了空引号目标家族：七种写形状 × 三种限制、读形状、无标志对照，在单条命令、pipeline 段、`shell_query`、后台四条通路上全部 `rule=platform-line`、exit 1、根外不落盘；把 `0216fe4` 的 `shell.rs` 字节级还原成变异后，新用例在第一个 `--read-only` 形状上变红（`after-r82`），恢复后哈希回到 `d71809ec…`。对简报的五个问题，它逐个给出「检查的字符串 = 执行的字符串」的调用点表（单条两条分支、pipeline 段、`shell_query`、后台、`&&` 段、会话），并确认无标志时所有形状行为不变、`2>&1` 在任何通路上都不被拒。

重放（`plan-artifacts/plan-084/review-14/*.log`，同一 `ash.exe`）：`ace_script` 22/22（3.3s）、`ace_repl` 5/5（19.8s，`--test-threads=1`）、`-p ash` 184/1（既有 `tail_cmd`）、`-p auto-shell` 827/1（既有 `test_auto_expression_execution`）。它另记一次观察：紧随测试 profile 构建之后的第一次 `ace_script` 在 10.54s 报了 3 条红（含 `v02_…`、`v05_rust_command_path_…`），其后三次都是 22/22（3.29～3.46s），归因于构建负载下的 10 秒 `ASH_TIMEOUT`，未能复现；记在这里供后来遇到时对照。

三条备注（都不是契约问题）与处置：

| 发现 | 级别 | 处置 |
|---|---|---|
| R-87 §7 支持表的 Shell 行里「设备名除外」写在结构规则之后，读起来像是结构规则也除外设备名；实测 `shell_query("cmd /c echo hi > NUL")` 在 `--sandbox` 下按结构规则被拒（那是正确的） | 备注 | 规范该格改写：设备名只对 Shell 自己打开的目标不检查；平台打开的行里字面量 `>` 照样拒 |
| R-88 `repair-13/ace-script.log` 只有 97 字节的 `test result` 汇总行，看不出跑了哪 22 条（其余三个日志是完整输出） | 备注 | §8.26 的 R-84 行写明该文件是汇总行，并指向本节表格与 `ace_script.rs` 的 22 个 `#[test]` |
| R-89 §8.20 的 R-50 行仍说规范的范围句列着引号里的 `>` 缺口，而返修 12 已把该缺口从规范里去掉（§10 的现行条目是对的） | 备注 | R-50 行加交叉引用：返修 12 之后不再是缺口 |

**送审后的文档提交（文档专用，`reviewed_commit` 的后代）**：上面三条处置、本节、T-05 的收尾与 front matter 的 `status: reviewed` 一起构成一个只改 `docs/` 的提交。按 merge 的「documentation-only descendant」规则，它可以是交付提交，前提是代码与依赖与 `e022e9b` 完全一致——落地时核对了 `e022e9b` 之后没有代码路径的改动（`git diff --stat` 只有上述文档），规范的新哈希记在 §9 的 merge 收据里。

## 9. 复审记录

- 2026-11-28，`stage: new | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | next: work/T-01`。已核对现有 CLI、旧桥、ACE 接面与上游分工。T-01～06、AC-01～06 待实施或验收。本记录是计划交接。
- 2026-11-28，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: blocked | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: a68d4aa | dependency_revisions: auto-lang master 91c89c82；auto-ai main 2f60fb88 | task_ids: T-01 完成；T-02～T-04 未实施 | evidence: §8 冻结记录（8.1–8.6）| blockers: ACE-CB-1、ACE-CB-2、ACE-REC-1、ACE-SES-1、ACE-SES-2 | next_responsible_role: user`。
  - work 阶段负责的 AC 结果：无。AC-01～04 均依赖 T-02/T-03，未实施。
  - 已完成：T-01 真调用探针与能力矩阵（8.3）；缺口具名、最小复现与归属（8.4）；候选开关、入口与观察方法冻结（8.5）；基线修复提交 `a68d4aa`（8.2）。
  - 未完成与原因：T-02、T-03 所需的宿主回调（文本与记录载荷）和可携带文本的会话车道不在 auto-lang 主线公开接口上。按 §5「受影响的 T-02/T-03 验收等接口可用后继续」，本轮不实施；在接口形状未定之前铺设 T-02 接线属于推测性工作，未做。
  - 既有失败 2 项（8.6）与主检出上非 084 的 WIP（`ash/ash/src/frontend/editor_overlay/mod.rs` 的 F5 别名及配套 `README.md` 改动，2026-10-13；未跟踪的 `ash-cli-demo-2026-09-29/`）均已原样保留，未触碰；合入前需其属主自行路由。
  - 工作树保留在 `a68d4aa`（干净），供接口到位后由同一目标恢复。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 1 | from: drafting | to: work | status: executing | outcome: blocked | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: a68d4aa | next: user`。授权链见 §4；阻塞与解除条件见 §10。
- 2026-11-28，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: blocked | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 0616b05 | dependency_revisions: auto-lang master 91c89c82；auto-ai main 2f60fb88 | task_ids: T-01 完成；T-02 部分交付（切片 A）；T-03、T-04 未实施 | evidence: §8.7 | blockers: ACE-CB-1、ACE-CB-2、ACE-REC-1、ACE-SES-1、ACE-SES-2 | next_responsible_role: user`。
  - work 阶段负责的 AC 结果：AC-04 的 V-05 一条已通过（§8.7），AC-04 整体未兑现；AC-01～03、AC-05、AC-06 未兑现。
  - 本轮新增：T-02 切片 A（`0616b05`）——选路、诊断、退出码、引擎追踪与零回退，13 个新用例全绿，判据经变异检查，回归无新增失败。它不依赖回调接口，在 §10 的两个解除方向下都要用；T-02 其余部分与 T-03 的阻塞不变。
  - work 阶段范围内的未完成项：T-02 的文本捕获、管道结构化值与 V-01/V-02；T-03 全部；T-04 的 SD-01 与逐项证据。原因同上一条回执。
  - 工作树保留在 `0616b05`（干净）。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 2 | from: work | to: work | status: executing | outcome: blocked | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: 0616b05 | next: user`。本轮是宿主的自动续轮，没有用户输入：§10 仍无答复，结构化提问（解除方向、实施方、基线修复去向）未获回答。按 work 技能「continue unaffected work」交付了 T-02 切片 A；阻塞项未动，验收条件未改。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 3 | from: work | to: work | status: executing | outcome: waiting | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: 0616b05 | next: user`。宿主自动续轮，无用户输入，§10 仍无答复。已无可独立推进的工作：T-02 余下部分与 T-03 等 auto-lang 接口，T-04 按计划依赖 T-02/T-03，T-05、T-06 以其完成为前提。本轮只重读计划与 §10、核对工作树，未做阶段工作，未跑检查；工作树仍在 `0616b05`（干净）。等待轮 1/3。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 4 | from: work | to: work | status: executing | outcome: waiting | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: 0616b05 | next: user`。宿主自动续轮，无用户输入，§10 仍无答复。状态与上一轮相同；本轮只重读计划与 §10、核对工作树，未做阶段工作，未跑检查。等待轮 2/3。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 5 | from: work | to: work | status: executing | outcome: blocked | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: 0616b05 | next: user`。连续三个等待轮（第 3～5 轮）都没有用户输入，按 goal 技能的等待上限标记阻塞。本轮同样只重读计划与 §10、核对工作树，未做阶段工作，未跑检查。计划保持 `executing`，工作树保留在 `0616b05`（干净），可用同一目标恢复。
  - 待用户答复的三个问题：
    1. 解除方向：(a) 由 auto-lang 另起计划，在主线交付 ACE-CB-1、ACE-CB-2、ACE-REC-1、ACE-SES-1 及执行中可观察的会话取消，084 验收不变；或 (b) 经 auto-plan-new 改写试点目标与验收。
    2. 若选 (a)，实施方是谁：其他会话或负责人，还是授权本会话在 auto-lang 新建计划。
    3. 基线修复 `a68d4aa`（及切片 A `0616b05`）是单独合入 main，还是随 084 合入。
- 2026-11-28，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: blocked | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 082bb09 | dependency_revisions: auto-lang master 91c89c82；auto-ai main 2f60fb88 | task_ids: T-01 完成；T-02 部分交付（切片 A）；T-04 部分交付（SD-01 草稿、V-05 一条）；T-03 未实施 | evidence: §8.7、§8.8 | blockers: ACE-CB-1、ACE-CB-2、ACE-REC-1、ACE-SES-1、ACE-SES-2 | next_responsible_role: user`。
  - work 阶段负责的 AC 结果：AC-04 的 V-05 一条与 SD-01 草稿已有，AC-04 整体未兑现；AC-01～03、AC-05、AC-06 未兑现。
  - 本轮新增：SD-01 草稿（`082bb09`）与 3 个新用例，共 16 个新用例全绿；回归 `-p ash` 172 通过 / 0 失败，`-p auto-shell` 806 通过 / 1 既有失败。
  - 未完成项：T-02 的文本捕获、管道结构化值与 V-01/V-02；T-03 全部；T-04 的全部用例重放与 PLAN-984/SHELL 逐项证据。原因同前：等 auto-lang 接口。
  - 工作树保留在 `082bb09`（干净）。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 6 | from: work | to: work | status: executing | outcome: blocked | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: 082bb09 | next: user`。宿主自动续轮，无用户输入，§10 仍无答复。第 3～5 轮写「已无可独立推进的工作」不准确，本轮更正并交付 SD-01 草稿。至此已确认没有可在不改验收、不改仓库范围的前提下推进的工作；阻塞不变。
- 2026-11-28，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: blocked | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: f515da6 | dependency_revisions: auto-lang master 91c89c82；auto-ai main 2f60fb88 | task_ids: T-01 完成；T-02 部分交付（切片 A）；T-04 部分交付（SD-01 草稿、V-05 一条、PLAN-984/SHELL 逐项覆盖表）；T-03 未实施 | evidence: §8.7～§8.9 | blockers: ACE-CB-1、ACE-CB-2、ACE-REC-1、ACE-SES-1、ACE-SES-2 | next_responsible_role: user`。
  - 本轮新增：PLAN-984/SHELL 逐项覆盖表（§8.9）与闭包、`try/catch` 两项方言排除（`f515da6`）。上一条回执「已确认没有可独立推进的工作」漏了这一项，本轮补齐。
  - 未完成项不变：T-02 的文本捕获、管道结构化值与 V-01/V-02；T-03 全部；T-04 的全部用例重放。原因同前：等 auto-lang 接口。
  - 工作树保留在 `f515da6`（干净）。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 7 | from: work | to: work | status: executing | outcome: blocked | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: f515da6 | next: user`。宿主自动续轮，无用户输入，§10 仍无答复。逐项核对 §8 的六项任务后，已没有可在不改验收、不改仓库范围的前提下推进的工作；后续轮次只记等待回执。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 8 | from: work | to: work | status: executing | outcome: waiting | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: f515da6 | next: user`。宿主自动续轮，无用户输入，§10 仍无答复。只重读计划与 §10、核对工作树，未做阶段工作，未跑检查；工作树仍在 `f515da6`（干净）。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 9 | from: work | to: work | status: executing | outcome: waiting | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: f515da6 | next: user`。宿主自动续轮，无用户输入，§10 仍无答复。状态与上一轮相同；只重读计划与 §10、核对工作树，未做阶段工作，未跑检查。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 10 | from: work | to: work | status: executing | outcome: blocked | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: f515da6 | next: user`。第 8～10 轮连续三个等待轮都没有用户输入，按 goal 技能的等待上限再次标记阻塞。本轮同样只重读计划与 §10、核对工作树，未做阶段工作，未跑检查。计划保持 `executing`，工作树保留在 `f515da6`（干净），可用同一目标恢复。
  - 待用户答复的四个问题：
    1. 解除方向：(a) 由 auto-lang 另起计划，在主线交付 ACE-CB-1、ACE-CB-2、ACE-REC-1、ACE-SES-1 及执行中可观察的会话取消，084 验收不变；或 (b) 经 auto-plan-new 改写试点目标与验收。
    2. 若选 (a)，实施方是谁：其他会话或负责人，还是授权本会话在 auto-lang 新建计划。
    3. 分支 `plan-084-dev` 上的四个提交（`a68d4aa`、`0616b05`、`082bb09`、`f515da6`）是单独合入 main，还是随 084 合入。
    4. 尚未入库的计划起草文档（本计划文件、`designs/041`、`NEXT.md`、`roadmap.md` 等）由谁提交。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 11 | from: work | to: work | status: executing | outcome: waiting | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: f515da6 | next: user`。宿主自动续轮，无用户输入，§10 仍无答复。四个待答问题同上一条回执。只重读计划与 §10、核对工作树，未做阶段工作，未跑检查；工作树仍在 `f515da6`（干净）。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 12 | from: work | to: work | status: executing | outcome: blocked | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: f515da6 | next: user`。第 12 轮，到达 goal 技能的默认轮数上限；仍有工作未完成，按规则报告最后已验证的阶段并停止，不自行延长上限。宿主自动续轮，无用户输入，§10 仍无答复；本轮只重读计划与 §10、核对工作树，未做阶段工作，未跑检查。
  - 最后已验证的阶段：work，`plan-084-dev` @ `f515da6`（干净，4 个提交）。最近一次验证：`ace_script` 14/14；`cargo test --no-fail-fast -p ash` 172 通过 / 0 失败，`-p auto-shell` 806 通过 / 1 既有失败（§8.8）。
  - 解除阻塞所需答复同第 10 轮回执的四个问题。答复后以同一目标恢复，从 T-02 余下部分起，沿用现有工作树。
- 2026-11-28，`stage: goal | plan_id: PLAN-084 | plan_revision: 1 | round: 13 | from: work | to: work | status: executing | outcome: pass | worktree: D:/autostack/auto-shell/.worktrees/plan-084-dev | commit: f515da6 | next: work`。用户经结构化提问答复：解除方向 (a)，授权本会话在 auto-lang 另起计划实施，分支提交现在单独合入 main（§4 授权扩展）。第 12 轮到达默认轮数上限后收到的用户答复重新武装了循环；阻塞从「等用户决定」转为「等 auto-lang 计划落主线」。
  - 本轮完成：基线修复单独落地 main（`3b8352a`，§8.2）；独立复审无 FAIL；临时检出与分支已清理。
  - 下一动作：在 auto-lang 走 L2 流程——设计文档、取号建计划、独立工作树实施、独立复审、落主线；之后回到本计划的 T-02 余下部分。
  - 2026-11-28 12:10 进度：auto-lang 侧已立项 PLAN-1150（Design 62 阶段 1），T-01～T-04 完成并提交在 `plan-1150-dev`；仓外消费者以真实宿主跑通本计划 V-01 的试点脚本原文。详见 §10。另：为缓解磁盘压力，删除了本计划工作树的 `ash/target`（45 GB 的被忽略构建产物），恢复 T-02 时需重建，冷构建约 3 分钟。

- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 563928e（切片 A `c04b4c8`，V-03 的一腿 `b018b01`）| spec_commit: 0f636e0 | dependency_revisions: auto-lang master 4743bbd6c（含 PLAN-1150 `f217fe68e`、PLAN-1157 `5d72517f3`） | task_ids: T-01、T-02 完成；T-03 完成；T-04 部分交付 | evidence: §8.11 | next: work/T-04`。
  - work 阶段负责的 AC 结果：AC-03 由 V-03/V-04 兑现（真实控制台，`ace_repl` 3 例全绿）；AC-01、AC-02 仍由 §8.10 的 V-01/V-02 兑现；AC-04 待 T-04 的全量重放。
  - 本步没有改目标、验收与阈值；SD-02 只把实测到的行为写进规范。计划文件与 `designs/041` 自本步起随分支入库（§4 第 4 条的归属问题仍待用户答复，入库不改变它）。

- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 8b68213（T-03 `563928e`…`8b68213`）| spec_commit: 0f636e0 | dependency_revisions: auto-lang master 4743bbd6c | task_ids: T-01～T-04 完成 | evidence: §8.11、§8.12、§8.9 | next: review/T-05`。
  - work 阶段负责的 AC 结果：AC-01～AC-04 全部由工作树内的用例兑现（`ace_script` 14 例、`ace_repl` 3 例、五个变异）；AC-05（评审）、AC-06（合入）待后续阶段。未改目标、验收与阈值。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: fcf1929 | outcome: needs_fix | next: work/T-03（返修 1）`。独立复审（报告 `plan-artifacts/plan-084/review/review-report.md`）：V-01～V-05 在冻结提交上重放通过，实现与用例相符；两条阻断（规范说非零退出不是错误而代码结束脚本；车道缺省 2 秒墙钟封顶宿主调用、晚于 2 秒的 Ctrl+C 变成资源失败）、七条该修、八条备注，全部处置见 §8.13。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 3931a9e（返修 1：`be81fd3`、`3931a9e`）| spec_commit: 01c9cdd | dependency_revisions: auto-lang master 4743bbd6c | task_ids: T-01～T-04 完成；T-05 返修 1 完成 | evidence: §8.13 | next: review/T-05（第二轮）`。
  - 返修 1 没有改目标与验收；V-03/V-04 的输入与预期按补上的腿写细（§6），SD-02 按实测改正。验收阈值不变。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: 2ab59de | outcome: needs_fix | next: work/T-03（返修 2）`。第二轮独立复审（报告 `plan-artifacts/plan-084/review-2/review-report.md`）：第一轮的两条阻断已修好并经它的探针证实；没有阻断，六条该修（内建失败仍是宿主失败、前导 `fn`/`pub`、无体的 `type` 别名重放、会话里没闭合构造的诊断位置、`shell_run`/`Success` 的捕获与保序措辞、身份过期）、六条备注，处置见 §8.14。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 9b3af8f（返修 2）| spec_commit: 869776f | dependency_revisions: auto-lang master 7432eea92（返修 1 的重放也跑在它 12:29 之后的代码上，上一条收据写的 4743bbd6c 是当时的归档尖端） | task_ids: T-01～T-04 完成；T-05 返修 2 完成 | evidence: §8.14 | next: review/T-05（第三轮）`。
  - 返修 2 没有改目标与验收；V-04 的输入按补上的腿写细。验收阈值不变。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: 20ea977 | outcome: needs_fix | next: work/T-03（返修 3）`。第三轮独立复审（报告 `plan-artifacts/plan-084/review-3/review-report.md`）：第二轮的十二条在实际报告的形态上关闭，没有阻断，三条该修（路径一级的拒绝变成静默结果；缺失程序的分类只在裸名单条命令上成立；大括号在下一行的声明被行尾切断，后两条是返修 2 引入的）、一条措辞、五条备注，处置见 §8.15。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 07cc5e0（返修 3）| spec_commit: d7b2683 | dependency_revisions: auto-lang master 7432eea92 | task_ids: T-01～T-04 完成；T-05 返修 3 完成 | evidence: §8.15 | next: review/T-05（第四轮）`。
  - 返修 3 没有改目标与验收；规范按实测把宿主机失败的适用范围写准（两种写法、重定向与链；pipeline 与后台是结果），并写明路径一级的拒绝与会话声明的大括号位置。验收阈值不变。
  - 一处契约选择留给复审判断：pipeline 的段与后台任务在直接启动找不到程序时交给平台回退、按结果交回（§8.15 的 R-31 行）。若复审认为这仍应与单条命令一致地算宿主失败，需要把回退决定下推到流式启动处——那会让 `dir | …` 在候选上失效，属于另一轮的行为改动，本返修没有做。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: c8eac30 | outcome: needs_fix | next: work/T-03（返修 4）`。第四轮独立复审（报告 `plan-artifacts/plan-084/review-4/review-report.md`）：R-30～R-33 关闭且未能用简报点名的形状打破；两条该修（外部命令的重定向目标从不经过路径策略，规范却承诺了——一处真实绕过；默认引擎那句按来源不成立）、三条备注，处置见 §8.16。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: b74fb30（返修 4）| spec_commit: 6a2833f | dependency_revisions: auto-lang master c646dbf6（相对返修 3 构建用的 7432eea92 只有文档改动） | task_ids: T-01～T-04 完成；T-05 返修 4 完成 | evidence: §8.16 | next: review/T-05（第五轮）`。
  - 返修 4 没有改目标与验收；它补上的是规范已经承诺、代码没做的一条路径（外部命令的重定向目标），并把默认引擎的静默行为、嵌套 `source` 的拒绝与重定向目标的截断写准。验收阈值不变。
  - 这条修复对默认引擎也生效（`--read-only`/`--sandbox`/`--writable` 下的外部重定向现在被拒），是有意的行为变化；`-p ash` 184/0、`-p auto-shell` 827/1 里没有新增红。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: 18ae499 | outcome: needs_fix | next: work/T-03（返修 5）`。第五轮独立复审（报告 `plan-artifacts/plan-084/review-5/review-report.md`）：R-40～R-43 关闭；一条阻断（pipeline 段与 `shell_query` 的重定向仍由平台 Shell 打开，R-44）、一条该修（设备名被规范化成字面文件，R-45）、两条备注，处置见 §8.17。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 7b5c2a3（返修 5）| spec_commit: 821389b | dependency_revisions: auto-lang master c646dbf6 | task_ids: T-01～T-04 完成；T-05 返修 5 完成 | evidence: §8.17 | next: review/T-05（第六轮）`。
  - 返修 5 没有改目标与验收；它把路径策略接到 pipeline 段与 query 两条独立通路上，并让设备名不再被当成路径。`-p ash` 181/3 与 `-p auto-shell` 827/1 的三条红都是既有的抖动/既有失败（第六轮 R-52 更正了单独复跑的记录，见 §8.18）。
  - 设备名修复对默认引擎与内建重定向也生效（`> NUL` 在 `--read-only` 下从此可用、不再建出字面文件），是有意的行为变化。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: 03939e4 | outcome: needs_fix | next: work/T-03（返修 6）`。第六轮独立复审（报告 `plan-artifacts/plan-084/review-6/review-report.md`）：返修 5 的三条通路正确；两条阻断（第四条派发通路——后台任务——从不解析重定向；返修 5 的设备名扩展名规则在这台机器上是错的，`NUL.txt` 是普通文件）、一条措辞与两条备注，处置见 §8.18。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 9f24d61（返修 6）| spec_commit: d5dc521 | dependency_revisions: auto-lang master c646dbf6 | task_ids: T-01～T-04 完成；T-05 返修 6 完成 | evidence: §8.18 | next: review/T-05（第七轮）`。
  - 返修 6 没有改目标与验收；四条从脚本可达的派发通路现在都在派发前过同一个 `check_redirect_targets`，设备名只认原名。`-p ash` 183/1、`-p auto-shell` 826/2 的红都是既有的抖动/既有失败。
  - 设备名规则收紧后，`NUL.txt` 这类带扩展名的名字回到路径检查（`--read-only` 下被拒），`NUL` 本身仍是设备；两处都是实测。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: da5d5d7 | outcome: needs_fix | next: work/T-03（返修 7）`。第七轮独立复审（报告 `plan-artifacts/plan-084/review-7/review-report.md`）：返修 6 关闭 R-48 与 R-49 的扩展名部分；两条阻断（设备名单里的 `CLOCK$` 在本机是普通文件；平台会展开目标里的 `%VAR%`/`%CD%`，检查字面量不等于检查落点）、一条措辞与三条备注，处置见 §8.19。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 649e2b5（返修 7）| spec_commit: 88d326d | dependency_revisions: auto-lang master c646dbf6 | task_ids: T-01～T-04 完成；T-05 返修 7 完成 | evidence: §8.19 | next: review/T-05（第八轮）`。
  - 返修 7 没有改目标与验收；设备名单按本机实测收紧（去掉 `CLOCK$`、末尾点按 Windows 规则忽略），平台打开的目标里有展开记号时在路径限制下 fail closed。`-p ash` 184/0、`-p auto-shell` 827/1。
  - 新增的 `rule=expansion` 拒绝是规范里写明的一条（fail closed），不是实现细节。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: acf8b52 | outcome: needs_fix | next: work/T-03（返修 8）`。第八轮独立复审（报告 `plan-artifacts/plan-084/review-8/review-report.md`）：R-53～R-58 关闭；两条阻断（复合行里只检查一个重定向；`cd` 改变平台解析目录）、三条备注与两条记录备注，处置见 §8.20。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 6e3bd70（返修 8）| spec_commit: ae2a72d | dependency_revisions: auto-lang master c646dbf6 | task_ids: T-01～T-04 完成；T-05 返修 8 完成 | evidence: §8.20 | next: review/T-05（第九轮）`。
  - 返修 8 没有改目标与验收；复合行在路径限制下整行 fail closed（`rule=compound`），`CONIN$`/`CONOUT$` 进设备名单，展开规则按读写适用范围收紧并写明代价。`-p ash` 184/0、`-p auto-shell` 827/1（既有）。
  - `rule=compound` 与 `rule=expansion` 都是规范里写明的 fail-closed 规则，不是实现细节；它们的代价（限制生效时拒绝更多）写在同一条规范里。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: 7a1e958 | outcome: needs_fix | next: work/T-03（返修 9）`。第九轮独立复审（报告 `plan-artifacts/plan-084/review-9/review-report.md`）：返修 8 对字面分隔符关闭 R-59/R-60；两条阻断（数字 fd 重定向不被建模；cmd 的 `%VAR%` 替换能造出字面行里不存在的重定向）、两条备注，处置见 §8.21。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 04063b9（返修 9）| spec_commit: 258e3ac | dependency_revisions: auto-lang master c646dbf6 | task_ids: T-01～T-04 完成；T-05 返修 9 完成 | evidence: §8.21 | next: review/T-05（第十轮）`。
  - 返修 9 没有改目标与验收；检查改在「平台将要执行的文本」上（cmd 的 `%VAR%` 替换被忠实重放，数字 fd 与 PowerShell 的 `$` 分别按规则/缺口处理）。`-p ash` 183/1（`tail_cmd`）、`-p auto-shell` 827/1（既有）。
  - `rule=fd-redirect` 是规范里写明的 fail-closed 规则；PowerShell 的 `$`/反引号展开作为既有缺口写进规范与 §10。（返修 10 删掉了这条规则——扫描器逐个看目标，它冗余；见 §8.23。）

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: cf58d1f | outcome: needs_fix | next: work/T-03（返修 10）`。第十轮独立复审（报告 `plan-artifacts/plan-084/review-10/review-report.md`）：R-65～R-68 关闭；两条阻断（扫描器按 bash/PowerShell 读引号与转义；`%VAR:…%` 参数替换不建模）、一条该修（复合规则丢了策略门）、三条记录备注，处置见 §8.23。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 6f57af9（返修 10）| spec_commit: 76e203c | dependency_revisions: auto-lang master c646dbf6 | task_ids: T-01～T-04 完成；T-05 返修 10 完成 | evidence: §8.23 | next: review/T-05（第十一轮）`。
  - 返修 10 没有改目标与验收；扫描器改按 cmd 读（只有 `"` 是引号、`^` 转义）、参数替换在限制下整行拒绝、复合规则恢复策略门，数字 fd 的独立规则由逐目标扫描取代。`-p ash` 183/1（`tail_cmd`）、`-p auto-shell` 827/1（既有）。
  - 本轮同时修正了 §8.21 里 `rule=fd-redirect` 的说法：那条规则不再存在。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: 864c9e0 | outcome: needs_fix | next: work/T-03（返修 11）`。第十一轮独立复审（报告 `plan-artifacts/plan-084/review-11/review-report.md`）：R-69/R-70/R-71 与第十轮备注关闭；一条阻断（cmd 去掉目标里的 `^`，检查按字面解析）与一条备注（单引号误拒的代价未写明），处置见 §8.24。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 6d42688（返修 11）| spec_commit: 87185d6 | dependency_revisions: auto-lang master c646dbf6 | task_ids: T-01～T-04 完成；T-05 返修 11 完成 | evidence: §8.24 | next: review/T-05（第十二轮）`。
  - 返修 11 没有改目标与验收；目标里的 `^` 按 cmd 去掉后再检查，单引号那处代价写进规范。`-p ash` 182/2（`tail_cmd` 两条）、`-p auto-shell` 827/1（既有）。
  - 这是同类词法偏差的最后一处补丁：§8.24 结尾记下了「再来一条就换结构」的决定。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: ff6b0b8 | outcome: needs_fix | next: work/T-03（返修 12）`。第十二轮独立复审（报告 `plan-artifacts/plan-084/review-12/review-report.md`）：R-76/R-77 关闭；两条阻断同一根因（检查读的文本不是平台解析的文本：空引号目标、引号里的 `^`），两条备注，处置见 §8.25。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: da85bf4（返修 12）| spec_commit: b26a745 | dependency_revisions: auto-lang master c646dbf6 | task_ids: T-01～T-04 完成；T-05 返修 12 完成 | evidence: §8.25 | next: review/T-05（第十三轮）`。
  - 返修 12 没有改目标与验收；平台打开的行改成结构规则（限制下出现重定向/展开/转义记号即整行拒绝，`rule=platform-line`），删掉 226 行 cmd 词法模拟与三条旧规则。`-p ash` 183/1（`tail_cmd`）、`-p auto-shell` 827/1（既有）。
  - 这一轮是契约层面的改变（限制下平台路径不再接受重定向），写进了规范的同一条并附代价；评审若认为边界过宽，需要回到工作阶段重新讨论，而不是在返修里放宽。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | reviewed_commit: 0216fe4 | outcome: needs_fix | next: work/T-03（返修 13）`。第十三轮独立复审（报告 `plan-artifacts/plan-084/review-13/review-report.md`）：结构规则在三条平台通路上关闭了第三到第十二轮的全部形状、删除干净、代价成立；一条阻断（单条命令上检查跑在 `clean_input`、执行的是原文，空引号目标因此逃逸）、两条该修（新规则没有腿、§8.25 的重放目录不存在）与两条备注；另报告了复审期间工作树被外部进程写入，处置见 §8.26。
- 2026-11-29，`stage: work | plan_id: PLAN-084 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | base_commit: 46bf489 | code_commit: 432cb12（返修 13）| spec_commit: 313aa7f | dependency_revisions: auto-lang master c646dbf6 | task_ids: T-01～T-04 完成；T-05 返修 13 完成 | evidence: §8.26 | next: review/T-05（第十四轮）`。
  - 返修 13 没有改目标与验收；单条命令在未接管重定向时检查原文，平台通路补了一条能咬住结构规则的腿。`-p ash` 184/1（`tail_cmd`）、`-p auto-shell` 826/2（既有 + `ai::suggest` 抖动）。
  - 本轮采用了工作树上一处来源不明的并发改动（内容为 R-82 的修法与一个用例）；已逐行核对、独立构建与重放后提交，并在 §8.26 与本条提交说明里记明来源。这是执行风险，不是评审结论的一部分。

- 2026-11-29，`stage: review | plan_id: PLAN-084 | plan_revision: 1 | review_scope: final | reviewer_identity: 独立上下文（第十四轮复审代理，报告 plan-artifacts/plan-084/review-14/review-report.md；同会话未参与实现）| reviewed_commit: e022e9b | base_commit: 46bf489 | dependency_revisions: auto-lang master c646dbf6 | spec_inputs: docs/specs/script-runtime.md @ 313aa7f（sha256 前 16 位 dbd98b330a9ad517）| outcome: pass | worktree_path: D:/autostack/auto-shell/.worktrees/plan-084-dev | branch: plan-084-dev | acceptance_results: AC-01 pass、AC-02 pass、AC-03 pass、AC-04 pass、AC-05 pass（V-01～V-05 与 R-82 全形状逐条重放，见 §8.27）；AC-06 待 merge | pending_closeout_gates: 落地后的 main 冒烟、归档链接核对、worktree/分支/plan-artifacts 清理 | findings: R-87、R-88、R-89（均为备注，只涉措辞与证据质量）| evidence: §8.27、review-14/*.log | next: merge/T-06`。
  - 这是本计划第一个 `pass`，绑定 `plan_revision: 1` 与 `reviewed_commit: e022e9b`；工作树全程未被改动，上一轮报告的并发写入没有重现。
  - 三条备注已在送审后的一个文档专用提交里处置（R-87 规范格子改写、R-88 记录里注明汇总行、R-89 历史行加交叉引用），见 §8.27。该提交只改 `docs/`，代码与依赖与 `e022e9b` 相同，按 merge 的 documentation-only descendant 规则作为交付提交的文档后代。

- 2026-11-29，`stage: merge | plan_id: PLAN-084 | plan_revision: 1 | delivery_commit: 1eaa7b9 | outcome: pass`。收据键 `PLAN-084:r1`。
  - `prepared`：评审通过的 `reviewed_commit` `e022e9b`（代码尖端 `432cb12`、规范 `313aa7f`）；main 基线 `3b8352a`（比分支多一个纯注释提交 `ash/Cargo.toml` 头注释）；规范目标 `docs/specs/script-runtime.md` 已在分支内；交付提交是评审提交的**文档后代** `1eaa7b9`——`git diff e022e9b..1eaa7b9 -- ash ash-core designs` 只有一处：main 自己的 `3b8352a`（`ash/Cargo.toml` 头注释，纯注释），与 `3b8352a` 的补丁逐字相同（`diff <(git diff 3b8352a~1 3b8352a) <(git diff e022e9b 1eaa7b9 -- ash)` 无差）；其余只有 `docs/` 与本计划的记录。符合 merge 的 documentation-only descendant 规则（`b7a03c6` 的说明写成「diff 为空」，此处按实测更正）。
  - `landed`：分支 rebase 到 `3b8352a` 后与 rebase 前**逐补丁相等**（`git range-diff a68d4aa..bad6df4 3b8352a..1eaa7b9`：59/59 全部 `=`，没有 `!`/`<`/`>`），旧→新映射可见于同一输出（`e022e9b→3e8d24f`、`432cb12→87b98c7`、`313aa7f→3132d25`、`bad6df4→1eaa7b9`）；main 以 `--ff-only` 前进到 `1eaa7b9`：`git rev-list --merges 3b8352a..HEAD` 为 0，`git rev-parse main plan-084-dev` 两者相同，共 59 个提交。
  - `canonical_verified`：`docs/specs/script-runtime.md` 在 main 上（`313aa7f` 的规范内容 + 指向归档计划的链接），sha256 前 16 位 `eac0b81699d4c3e4`；`designs/041-ace-script-runtime.md` 的链接改到 `docs/plans/archive/084-…`，sha256 `f34f74d8a7c156aa`。main 冒烟：`cargo test --offline -j 4 -p ash --test ace_script` 22/22（3.54s），工作树里别的属主的未提交改动（`README.md`、`editor_overlay/mod.rs`、`designs/037`、`docs/for-internal.md`、`docs/plans/NEXT.md`、`docs/roadmap.md`）原样保留、未触碰。
  - `cleaned` 补记（并发收尾核对，2026-11-29）：本轮收尾期间另一个会话在同一计划上并行走完了同一套 merge（`b7a03c6` 归档、`c5fd9c6` 收据），并在我这边的 main 冒烟排队时删除了 `plan-artifacts/plan-084/` 整 scope（review-14 报告原件随之删除，结论已在本文件 §8.27 与本节）。核对：`b7a03c6` 恰好把工作树里未提交的归档移动与链接改写一并提交；`1eaa7b9` 在 main 上、分支已删、worktree 已移除、scope 已删。两处缺口由本会话补齐并复核：registry 补记 `auto-shell/PLAN-084`（上一条 `cleaned` 已改）；AC-06 的「PLAN-984/SHELL 收到」落到 auto-lang `0a30e76c1`——`docs/plans/archive/984-ace-m2-os-apps.md` 的 984/SHELL 节新增「084/SHELL交付收据」，列出可定位证据（本文件 §8.9、§8.10～§8.27、§9 的第十四轮 `pass`）与覆盖/部分覆盖/未覆盖项。main 冒烟由该会话在 `1eaa7b9` 上执行并记 `ace_script` 22/22（3.54s），本会话以 main 的 `ash/target` 构建时间（18:58 建、19:02 出 `ash.exe`）与 `ace_script.rs` 哈希 `345e4ee9fd0a50f7…` 复核其可信。本会话在落地后的 main（`be13d5e` 之前一步、代码同 `1eaa7b9`）上亲手重放：`ace_script` 22/22（3.33s）、`ace_repl` 5/5（30.07s；V-03 19.3s、V-04 5.4s、R-32 腿 2.47s、会话拒绝腿 2.36s、对照 0.53s——当时机器上另有 3 个 `rustc`/2 个 `cargo` 并发，V-03 在空载下历次是 9.1～9.6s；这组是真实控制台用例，时长随负载翻倍，与 §10 的 `tail_cmd` 同类，需要时单独重跑）。主检出上四份未提交簿记的处理：`docs/plans/NEXT.md` 与 `docs/roadmap.md` 的内容纯粹属于本计划，收尾以 `94c32ef` 提交（NEXT 记 084 已归档、下一个 085；roadmap 链接指向归档）；`docs/for-internal.md` 与 `designs/037` 的 diff 混有无关改写，未提交、仍归其属主（见 §10）；`for-internal.md` 里的 084 链接已在工作树中单独改到归档路径。本会话归档时临时改过的其余指针已还原成属主原文。
  - `archived`：`docs/plans/archive/084-ace-av-script-pilot.md`（sha256 前 16 位 `53398aa6b20cc9bc` 在写收据前；本提交后由计划自身内容决定），`status: archived`、`completion_kind: delivered`；计划内相对链接按新层级改写（`../../designs`→`../../../designs`、`../../ash`→`../../../ash`、`archive/082-…`→`082-…`、auto-lang 的路径各加一层）；主检出的未跟踪草稿（`designs/041` 与旧计划文件）在落地前核对为与分支版本相同/被取代后移除。
  - `cleaned`：worktree `D:/autostack/auto-shell/.worktrees/plan-084-dev` 在移除前复核干净（`git -C … status --porcelain` 为空）、分支已合入（`git merge-base --is-ancestor plan-084-dev main`）、`wt-guard.ps1` 报告无 reparse point，然后 `git worktree remove` 与 `git branch -d plan-084-dev`（曾为 `1eaa7b9`）；组目录 `.worktrees` 保留（还有别的计划的 worktree）；`plan-artifacts/plan-084/`（357 MB，含 review-14 的探针与日志）按 2026-10-31 的 delete-at-merge 裁定整 scope 删除，registry `.retention/policy.json` 的 `merge_closeouts` 由本计划补记一条 `auto-shell/PLAN-084`（`action: deleted`、`delivery.auto-shell: 1eaa7b9`、归档路径、`holds: []`），`last_merge_closeout` 同步。长期证据（每轮的 `VERDICT`、发现与处置、哈希、时长、变异与探针结论）都在 §8.13～§8.27、§9 与 §10；评审报告原件按裁定随 scope 删除。

## 10. 待澄清事项

- 首轮批处理和交互是否能经现有公开接口共享脚本生命周期，以及交互文本/记录状态能否与 Shell 回调、子进程取消组合。由 T-01 提交实际入口、复现和结论。若需要更改 auto-lang 公共接口，明确具名变更与 owner 后交接，保留本试点相应验收条件。
  - 2026-11-28 T-01 结论：**不能**。批处理缺宿主回调的文本与记录返回车道（ACE-CB-1、ACE-CB-2、ACE-REC-1）；交互会话仅携带 int/bool，无 console 与回调（ACE-SES-1、ACE-SES-2）。实际入口、复现与归属见 §8.4。
- **[阻塞，待用户决定]** 宿主回调车道与会话文本车道缺失（2026-11-28，T-01）。本计划的仓库范围是 auto-shell，补这两条车道是 auto-lang 的 ISA 级扩展，超出本计划授权。解除条件二选一：
  - (a) auto-lang 在主线交付 ACE-CB-1、ACE-CB-2、ACE-REC-1、ACE-SES-1 及执行中可观察的会话取消，之后以同一目标恢复本计划的 work 阶段（从 T-02 起，沿用 `plan-084-dev` 工作树）。
  - (b) 用户改写试点目标或验收（例如首轮只覆盖无回调的纯 Auto 脚本），经 auto-plan-new 做计划修订。在此之前本计划不改验收条件。选此项前请留意：按 §8.3 的方言覆盖，这个范围目前很窄——仓内 35 个示例脚本无一适用；切片 A（§8.7）已覆盖其中的选路与执行部分。
  - **2026-11-28 用户已选定 (a)**，并授权本会话在 auto-lang 另起计划实施（§4 授权扩展）。阻塞已于 2026-11-28 解除：宿主回调车道（ACE-CB-1、ACE-CB-2、ACE-REC-1）由 auto-lang PLAN-1150 交付并合入主线；本计划从 T-02 余下部分恢复。
  - 承接计划是 auto-lang 的 [PLAN-1150](../../../../auto-lang/docs/plans/archive/1150-ace-host-shell-callback-lane.md)（[Design 62](../../../../auto-lang/docs/design/62-ace-host-callback-lane.md) 阶段 1），**已交付**：2026-11-28 三轮独立终审后通过（第 3 版），快进合入 auto-lang master，交付提交 `f217fe68e`，归档于 `docs/plans/archive/`。五个固定组相对基面零回归，本计划 V-01 的试点脚本原文经仓外消费者以真实宿主跑通（`a.txt:b.txt\nmarker\n`，stderr 空）。接口形状见下一条；完整的交接说明在该计划归档文件的 T-07 条目下。本计划 T-02 余下部分的代码与用例已写进工作树（`ShellCallbacks` 实现 `ShellHost`、切到 `run_shell_script`、`exit(code)` 的退出码映射），待构建验证。
  - 接口形状（供本计划 T-02 恢复时使用；2026-11-28 按 auto-lang 返修后的实现更新）：`auto_lang_ace_host::shell_bridge::run_shell_script(&AceRequest, &mut dyn ShellHost)`。脚本按普通 Auto 源码编译，**顶层语句就是脚本体，不需要 `fn main`**；`system`、`shell_query` 等裸名仅在能力位 `shell.host/1` 请求时解析，入口已代为请求。`ShellHost` 有四个方法：`run(cmd) -> Result<ShellRun{status, stdout, stderr}, ShellHostError>`（`system` 取 stdout；`shell_run` 取两条流与退出码，流由执行器写进 console 捕获、按程序顺序，宿主自己不打印）、`last_status() -> i32`（宿主报告的最近一次执行的退出码，`run` 与 `query` 两条路径都算，`system_status()` 返回它）、`query(cmd) -> Result<String, ShellHostError>`（`shell_query` 交回记录的 JSON 数组；默认是 `query_from_run(cmd)`，取 `run` 的 stdout；有结构化查询路径的宿主覆写它，只对一部分命令走结构化路径的以 `self.query_from_run(cmd)` 回退——在覆写里调用 `query` 本身会无限递归）、`export(k, v)`。`AceRequest` 里 `console` 是 console 的唯一授权来源，`grants` 必须为空，`provider`、argv、stdin 文本、非默认入口、额外能力位都会被具名拒绝。前端在标准 VM 栈的线程上编译，执行在调用方线程，所以 ash 可以在 1 MiB 的主线程上调用。记录可 `rows[0].name`。`exit(code)` 映射为 `HostFailure { code: "av.exit", message: "process exit requested: <code>" }`。
  - 本计划的会话缺口（ACE-SES-1、ACE-SES-2）仍在：那是 Design 62 的阶段 2，尚未立项。
  - **2026-11-29 会话缺口已交付**：auto-lang 的 [PLAN-1157](../../../../auto-lang/docs/plans/archive/1157-ace-shell-host-state-carry.md)（Design 62 阶段 2）交付 `shell.host/1` 的六个状态携带内建与 `ShellHost::save`/`load`，2026-11-29 第七轮独立复审通过（第 9 版），快进合入 auto-lang master `5d72517f3` 并归档；本计划的 T-03 据此完成（§8.11）。它登记的三条债务在 auto-lang 的 `KNOWN-DEBT-AND-RISKS.md`：D-1157-01（`bstr_1064` 的两条墙钟断言随负载翻红）、D-1157-02（`Dyn` 元素容器里的 `i64` 读回时超出 32 位静默变成双精度；`u64` 在保存处被拒）、D-1157-03（嵌套列表字面量在公开桥缺省 16 MiB 前端栈上 194 层起让进程中止）。
- **[需路由，非本计划范围]** 基线修复已单独落地 main（`3b8352a`，§8.2）。其余既有问题仍待其属主处理：
  - `ash-gui/ash-server/Cargo.toml` 仍声明已在上游退役的 `with-file-history` 与 `ui-iced`，其 lock 仍钉 `auto-lang 0.1.0`。它是独立工作区，本次修复不覆盖，按现状无法解析。
  - `tests/auto-parity/a2r-shell` 的 lock 仍钉 `auto-lang 0.1.0`，是否还能对 0.2.0 编译未验证。
  - `shell::tests::test_auto_expression_execution` 失败：REPL 对数组字面量的显示退化为 `<obj#…>`（§8.6）。它会让 `cargo test -p auto-shell` 整体报红，CI 的同名步骤也会红。
  - CI 从 GitHub 拉取 auto-lang，而本地 `origin/master` 落后本地 master 426 个提交，CI 的实际结果无法在本地判定。
  - `ash/Cargo.toml` 头注释里「三个成员」一段早已过时（`ash-tui` 已在 PLAN-071 并入），与本次改动无关，未改。
- **[合入前置，T-06，部分解决]** 本计划的起草簿记原来只在主检出的未提交/未跟踪状态。T-06 把属于本计划的部分入库：计划文件、`designs/041-ace-script-runtime.md`、`docs/specs/script-runtime.md` 与指向本计划的链接改写。`docs/plans/NEXT.md`、`docs/roadmap.md`、`docs/for-internal.md`、`designs/037` 的路线更新是主检出上别的属主的未提交改动（§4 第 3、4 条），T-06 起初没有提交它们；收尾时 `docs/plans/NEXT.md`（下一个编号 085、084 记「已归档」，消除「084 仍可用」的撞号风险）与 `docs/roadmap.md`（ACE 段，链接指向归档）两份内容纯粹属于本计划的簿记由 `94c32ef` 提交；`docs/for-internal.md` 与 `designs/037` 的未提交 diff 混着与本计划无关的改写（auto-shell 库描述、037 头部定位段），没有一并提交，仍归其属主；其中 `for-internal.md` 那条指向 `plans/084-…` 的链接已在工作树里单独改为 `plans/archive/084-…`（只此一处，未提交，链接按归档位置解析通过），`designs/037` 没有直接的 084 链接（它指向 041，041 的链接已指向归档）。

- **[需路由，非本计划范围]** 默认引擎交互式 `system()` 死锁（2026-11-29，T-03 探针，`plan-artifacts/plan-084/pty/cdb-hang.txt`）：F2 提交运行期间 REPL 持有 AutoScript 锁，`execute_inner` 把 `system()` 的命令送去 `execute_auto`，`ShellHostBridge::system`（`host.rs:138`，持有 `HostState` 的互斥锁）→ … → `ShellHostImpl::begin_run` 再次锁同一把不可重入的锁。两半都来自 Plan 011（`77c062e`），早于本计划。候选路径的回调是 `ShellCallbacks { shell }`，不经那把锁，并在执行命令时暂时放下锁。建议路由给默认引擎宿主桥的属主。
- **[需路由，非本计划范围]** ash-core 自己的单元测试在基面上编不过（2026-11-29，T-03）：`cd ash-core && cargo test --lib` 得 `E0599: no method named as_uint found for enum auto_val::Value`。本计划对 ash-core 的改动（`execute_external_if`）经 `ash` 的构建与 `ace_repl` 覆盖；ash-core 自身的测试归它的属主。
- **[需路由，非本计划范围]** `frontend::tail_cmd` 的单元用例会翻红，两层原因（2026-11-29，T-03/T-04/第三轮与第六轮复审各见到）：(1) `env_override_changes_threshold` 改进程级的 `ASH_TAIL_FREEZE_MAX`，与读它的 `within_limit_freezes_full` 在并行轮次里相撞；第六轮复审还量到 `within_limit_freezes_full` 单独跑 5 次红 4 次、本机单独跑 4 次全绿——所以它不只依赖并发，环境与负载也参与；(2) `spill_writes_readable_unique_files` 只按毫秒给溢出文件命名，两次调用落在同一毫秒就撞名——返修 3 在本机单独跑 5 次红 4 次，失败信息是同一路径（`ash-freeze-<millis>.log`），与并发无关。整轮 `-p ash` 因此常见 1～3 红。本计划没有碰 `tail_cmd.rs`。建议路由给它的属主：溢出名加进程内序号（(2) 的修法），阈值用例串行或不经过进程环境（(1) 的修法）。
- **[交接给嵌入宿主的后续]** 会话携带的三个边界（PLAN-1157 实测，SD-02 §6 写明）：保存量的是 JSON 文本，装进容器的 `system()` 输出不按长度计步——30 万行装进对象字面量一次 `run` 之后就超过 1 MiB（`DynTypeNodes`），所以会话里携带很大的命令输出要装在裸绑定里或先裁剪；`\u` 转义的代理对读回两个替换字符，宿主携带非 BMP 文本要写 UTF-8（ash 的 `Carried::Text` 经 `serde_json` 写出原始 UTF-8，不受影响）；类型里有不可携带叶子的绑定让整次提交失败。

- **[需路由，非本计划范围]** `tests/examples_parity.rs` 在整轮 `-p ash` 里随负载抖红（2026-11-29，第一轮复审 R-10）：`ls_equivalence` 与 `find_maxdepth_equivalence` 共用一个夹具目录——目录名是 pid 加纳秒，两个线程会读到同一纳秒（复审量到约 13% 的同步轮次；单独跑 30 次里 1 次）。建议路由给它的属主（夹具目录名加进程内的序号）。
- **[需路由，非本计划范围]** 提示符处收到控制台的 Ctrl+C 事件会结束 Shell（两个引擎都是，`ctrl_handler` 在没有运行在途时返回 0；基线如此；第一轮复审 R-15 用探针复现，退出码 `0xC000013A`）。本计划的「Shell 存活」只对在途的 `av` 运行成立。建议路由给 REPL 信号处理的属主。
- **[需路由，非本计划范围]** `ai::suggest` 的两条单元用例共用进程级 `PENDING`（`suggest.rs:22`，`take_pending_drains_so_not_shown_twice` 与 `take_pending_is_none_when_empty` 在并行线程上填充并取走它）：第三轮复审在整轮 `-p auto-shell` 里见到一次翻红，单独跑 10 次全绿。`ai/` 本计划未碰。建议路由给它的属主（每条用例持有自己的表，或加锁）。
- **[需路由，非本计划范围]** 默认引擎 `ash -s` 在两种脚本上挂住：字符串里有非法转义（2026-11-29，第三轮复审 R-36：`system(".\hello.bat")` 无输出，`timeout` 下两次都是 124），以及 `system()` 里再进一次脚本引擎（第四轮复审 R-41 的 `system(".\note.txt")` 与第五轮复审 R-47 的 `system("source lib.ash")`：都无输出，120 秒后被结束）。候选上两者都有结局：前者是 `text.invalid-escape` 诊断，后者是嵌套派发被拒（`denied host.reentry`，§6）。默认引擎的那条路径本计划未改。建议路由给默认引擎脚本入口的属主。
- **[需路由，非本计划范围]** 路径策略只覆盖 Shell 自己解析的路径：`ls ..`/`find ..`/`du ..` 在 `--sandbox` 下仍遍历沙箱外，`tee` 在 `--sandbox` 下写到沙箱外（只有 `--read-only` 按命令名拦它），`try_source_script_path` 读 `..\` 前缀脚本不经过 `resolve_path`，进程替换 `<(...)` 的临时文件写在系统临时目录、不经过路径检查，程序按自身逻辑写文件（`powershell -Command Set-Content`、`cmd /c copy`）也不检查——策略按命令名拦，不审计程序内部的文件操作（2026-11-29，第五轮复审 R-46、第七轮复审 R-58、第八轮复审 R-64）。引号里的 `>` 与 `$`/`!` 已由返修 12 的结构规则按行拒绝，不再是缺口。这些都不是本计划新增的，SD-02 已把范围写准（§6 的拒绝条目）。建议路由给策略（PLAN-081）、相应文件命令与 `parse_command`/平台回退的属主。
- **[需路由，非本计划范围]** `ash -c '.\some.exe'` 把该文件当脚本读并报「stream did not contain valid UTF-8」（两个引擎都是，退出 1；第三轮复审 R-37）。这是 `try_source_script_path` 对 `.\` 前缀的既有处理，与本计划的选路无关。建议路由给脚本入口的属主。
