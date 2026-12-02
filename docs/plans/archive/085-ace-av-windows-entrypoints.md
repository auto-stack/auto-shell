---
plan_id: PLAN-085
status: archived
completion_kind: delivered
feature_name: Windows AV 接管 AutoShell 全部脚本入口
author: [agent]
created_at: 2026-12-02T02:12:03+08:00
updated_at: 2026-12-02T10:47:58+08:00
plan_revision: 1
current_step: 7
total_steps: 7
supersedes_spec_components:
  - docs/specs/script-runtime.md
new_spec_components: []
touched_goals: []
---

# PLAN-085 — Windows AV 接管 AutoShell 全部脚本入口

## 0. 变更摘要

承接 PLAN-084 的 AV 试点。在 Windows 上把同一套引擎选路贯穿 `ash` CLI 和 Rust 的 `auto_shell::Shell` 嵌入接口。显式选择 AV 后，从启动、配置和插件加载到脚本、交互与工具求值，再到进程退出，AutoVM 初始化与派发计数均须为零。

## 1. 目标

- 引擎在创建任何受其控制的 Shell 或工具线程前选定。Windows 上所有经这些 Shell 执行 Auto 脚本或表达式的公开入口使用所选 AV。
- 同一 Shell 的启动脚本、插件函数、`source`、提示符和脚本编辑器共享会话状态。独立嵌入实例和 AI 工具线程保留自己的状态，继承调用方的引擎及适用权限。
- 保留已验脚本、命令、输出、退出码、权限和取消行为。对现有 35 个示例及 CLI 回归建立逐项兼容结果，确定默认切换所需的上游能力。
- 发布默认仍按现有规范选择 AutoVM。其他平台、GUI 前端及其外部后端的产品接线、正式默认切换和删除旧执行器分后续阶段验收，见[设计 041](../../../designs/041-ace-script-runtime.md#4-接入与发布顺序)。

## 2. 架构方案

保留 Rust CLI、命令执行、权限与终端管理。将引擎选择落在 Shell 创建边界，将 AV 会话的所有权落在持有它的 Shell，CLI 编辑器和其他调用者使用同一个会话入口。已有的公开 `shell.host/1` 和 `run_shell_script` 是首选依赖。沿用 PLAN-084 的状态携带、诊断和回调行为，T-01 用真实入口验证适合复用的部分。

普通 Rust 命令继续按原路径执行。启动入口、智能命令或工具中创建的辅助 Shell 也要接收已选引擎。显式 AV 运行遇到源码或能力错误时，由原入口返回具名错误，脚本不会换引擎重跑。

## 3. 技术栈

- Windows x64 上的 Rust/Cargo、`ash`、`auto-shell`、`ash-core` 与现有 ACE 公开宿主。
- 沿用 `ash/ash/tests/ace_script.rs`、`ace_repl.rs`、`support/console_driver.rs` 和 Cargo 的真实 CLI 测试入口。
- 嵌入和 AI 验证复用 `auto-shell` 的工具线程、求值测试及本地可控输入。实际模型推理与网络不是验收依赖。

## 4. 需求分析与背景调查

**授权范围。** 用户于 2026-12-02 确认先做 Windows 全入口接管，要求选 AV 后 AutoVM 零初始化、零派发，并将跨平台默认切换和彻底删除 AutoVM 写入设计。本轮授权为 auto-shell 设计和计划；未启动实施。后续若须调整 auto-lang 公共接口，由实际缺口所属计划承接。

执行授权补记（2026-12-02）：用户要求从 T-01 开始实施 Windows 接管，使用同版本 AutoVM 正对照，核验零初始化、零注册和零派发。实施工作树为 `D:/autostack/.wt/shell-085/auto-shell`，分支 `codex/shell-085-ace-av`，基线 `d84635e725c0`。依赖使用同组 detached 工作树，auto-lang `718fd3ec58fc`、auto-ai `2f60fb88bb6e`。主检出已有编辑器代码和文档改动，实施树从提交创建。

| 来源 | 当前观察 |
|---|---|
| auto-shell `d84635e725c0`，[运行时规范](../../specs/script-runtime.md)及[PLAN-084 §8.9](084-ace-av-script-pilot.md) | Windows 已验 stdin、文件、F2 编辑器、结构化结果及交互 Ctrl-C。默认仍是 AutoVM，提示符输入、Ctrl+O 和 AI 等需补接管。 |
| [CLI `main.rs`](../../../ash/ash/src/main.rs) 与 [REPL](../../../ash/ash/src/frontend/repl.rs) | REPL 在 `Repl::new()` 内加载启动文件和插件，`main` 之后才设置选路。普通 `-c` 和提前返回的 `ask` 也各有入口。AV 的交互状态目前由 `Repl` 单独持有。 |
| [`Shell`](../../../ash/auto-shell/src/shell.rs) 与 [`AvSession`](../../../ash/auto-shell/src/script_session.rs) | Shell 构造无条件初始化 AutoVM 并注册旧宿主。`session_run`、结果格式化、变量读取和函数发现仍依赖旧会话。脚本内容已有 AV 分支，导入和命令触发需要逐个确认。 |
| [AI 工具线程](../../../ash/auto-shell/src/ash_command_tool.rs)、[`ash ask`](../../../ash/auto-shell/src/ai/ask.rs) 与 [SmartCommand](../../../ash/auto-shell/src/smart_command/executor.rs) | 工具线程与部分上下文或注册表查询各自创建 Shell。SmartCommand 执行使用传入的 Shell，并注入位置参数。 |
| auto-lang `061dd8795c9f`、PLAN-1150/1157 和 PLAN-984/SHELL | 公开宿主和状态携带已交付。其应用覆盖依 PLAN-084 的本仓证据，后续需要分别交接仍影响产品的方言和宿主能力。 |

## 5. 详细设计

### 引擎所有权与入口

- **创建与关闭。** CLI 的解析结果或嵌入方的显式设置在初始化前交给 Shell。整个 AV 模式产品进程及其工具工作线程没有旧会话构造、旧宿主注册或旧执行器调用。沿用已有对象的线程和权限边界，通过验收区分独立 Shell、工具请求和关闭时的状态生命周期。
- **会话共享。** Shell 在自己的生命周期内管理 AV 状态。启动文件、插件函数、`source`、提示符 Auto 表达式、F2、Ctrl+O、函数调用及脚本求值在同一 Shell 中看见相应状态。批处理的每个进程和独立嵌入实例自行创建会话。普通 Rust 命令路径仍可直接执行，命令间接触发脚本时使用其所属 Shell 的引擎。
- **边界语义。** 覆盖命令语法自动判别、函数注册与发现、变量插值、位置参数、错误与输出映射。复用宿主策略与取消。失败、拒绝或取消的求值保留此前已提交的会话状态；权限拒绝无被拒绝的副作用。对已经执行且可见的外部动作，保留现有 Shell 约定。
- **入口清单。** T-01 对照 CLI、Rust 嵌入调用点和真实测试列出入口、所属 Shell、期望效果与观察点。至少含启动脚本、插件函数、直接 `source`、按路径执行和函数自动加载、提示符、F2、Ctrl+O、stdin、文件、`-c` 普通命令和间接脚本、SmartCommand、`ash ask` 及交互 AI 触发的求值/工具线程、公开 Rust 求值接口。核查只读命令注册信息时的临时 Shell 也是否错误启动旧引擎。
- **兼容分母。** T-01 固定 084 的 35 个示例、PLAN-984/SHELL 的适用义务与既有 CLI 回归。逐项记录旧版对照、AV 结果、独立预期及归属。重点复核闭包、`try/catch`、heredoc、嵌套 `source`、跨提交值的类型与精度。085 必须跑通每个入口的现有语法代表用例。已知方言差异按具名诊断、复现和 owner 移交默认切换，不计兼容通过；阻断入口正常用法的差额须在 085 关闭后才能验收。其余产品语义差异经本阶段记录进入发布门槛。

### 两个独立的零值

在实际旧会话构造和旧执行器调用处观测事件或计数，按进程、线程和入口核对。T-01 定位实际构造、宿主注册、求值调用及可能绕过出口的生产路径，确定跟踪或测试探针。现有 `ASH_ENGINE_TRACE` 提供入口身份和结果，可与探针组合。证据至少证明：

1. AV 路径从构造前到关闭，AutoVM 构造（含启动配置和工具线程）及旧宿主注册均为零，旧执行器派发为零。
2. 同版显式选择 `autovm` 的正对照分别命中构造和派发，以证明观察器有效。纯 Rust `-c` 的 AV 对照走命令路径，脚本求值次数也为零。
3. 对实际求值入口观察 AV 派发和独立业务结果。失败入口同时核对诊断、退出或会话恢复。单靠缺失的旧追踪行、空日志或选择标志不能证明零初始化。

### 规范增量

| delta_id | 操作 | 目标 | 当前与交付规则 | 理由 | 验收 |
|---|---|---|---|---|---|
| SD-01 | modify | `docs/specs/script-runtime.md` | 将显式 AV 从 084 的 stdin、文件、F2 扩展至已验的 Windows 全入口。增加引擎创建前选定、会话所有权、两类零值观察和逐项兼容结果 | 给默认切换、嵌入调用和旧引擎退役提供可复验的产品证据 | AC-01～06 |

## 6. 测试设计

以下用例待实施。T-01 冻结入口表与真实命令，新增测试补进现有测试目标。各用例在隔离配置、目录、进程和工具输入下执行。

| 用例 | 验收与实施 | 实际入口及观察结果 |
|---|---|---|
| V-01 初始化与派发 | AC-01 / T-02 | 启动显式 AV 的真实 CLI，走启动配置、纯 Rust `-c`、`-s`、文件、错误脚本和关闭；同版用显式 AutoVM 跑构造与派发正对照。每个 AV 进程旧构造、旧宿主注册和旧派发计数均为零，含命令模式的提前分支；AV 脚本有 AV 结果，纯 Rust 路径无脚本派发。 |
| V-02 交互跨入口 | AC-02 / T-03 | 启动文件和插件分别定义返回固定值的函数，再用 `source` 加载另一函数。真实终端从提示符、F2、Ctrl+O 读回函数和状态，也按路径执行一份脚本及触发函数自动加载。断言函数值、变量修改、结构化结果和 AV 轨迹；新会话无先前绑定。 |
| V-03 命令与工具 | AC-03 / T-04 | 真实 `-c` 间接脚本、SmartCommand、显式 AV 的 Rust 嵌入和 AI 工具工厂/工作线程用本地输入求值。核对参数、返回值、会话归属和权限；子线程继承引擎，旧执行器观测均为零。 |
| V-04 错误与取消 | AC-04 / T-03、T-04 | 错误源码、策略拒绝及真实终端 Ctrl-C。断言诊断、失败状态、被拒动作零副作用；在途子进程退出且被回收、后续宿主动作未运行、先前绑定可读、合法下一次求值成功。 |
| V-05 兼容回归 | AC-05 / T-05 | 现有 35 个示例和适用 CLI 回归在同版旧路径与 Windows AV 上形成逐项结果，使用独立输出、退出及副作用判据。原语料的排除条件与理由保留，每处差异有可重放输入和归属。 |

已存在的入口：

```powershell
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_repl
cargo test --manifest-path ash/Cargo.toml -p ash --test examples_smoke
cargo test --manifest-path ash/Cargo.toml -p auto-shell
```

`examples_smoke` 当前使用普通入口。AV 用例启用方式和语料分母由 T-01 冻结、T-05 接入，旧版通过结果单独记账。独立复审绑定两仓提交、实际二进制、运行配置与正反例。

## 7. 验收标准

| ID | owner_stage | 通过条件 |
|---|---|---|
| AC-01 | work | V-01 的每个 AV 进程在整个生命周期内 AutoVM 构造、旧宿主注册、旧执行器派发各为零，显式 AutoVM 正对照确认观察有效。 |
| AC-02 | work | V-02 的启动、导入、提示符及编辑器入口实跑 AV，同 Shell 的交互结果、函数、插值和状态符合独立预期。 |
| AC-03 | work | V-03 经产品和公开嵌入入口证明引擎和权限沿所有派生 Shell 传递。专用线程不初始化或执行 AutoVM。 |
| AC-04 | work | V-04 具名区分脚本错误、权限拒绝和取消，核对无越权副作用、资源回收、已提交状态可读及恢复。 |
| AC-05 | work | V-05 有全部规定语料的结果和差异归属，各入口的代表性用例通过。已验和未覆盖项可供 PLAN-984/SHELL 及默认切换使用。 |
| AC-06 | review | 独立复验 Windows 用例及有效的 AutoVM 正对照，核查生产调用点、进程/线程覆盖、证据与 SD-01。 |
| AC-07 | merge | 合入复审对应的交付版本和 SD-01，归档并更新计划引用，记录 PLAN-984/SHELL 的接收证据和剩余差额。 |

## 8. 执行步骤

执行时，如当前工具支持 TODO 跟踪，先登记任务 ID。拟使用 `D:/autostack/.wt/shell-085/auto-shell` 和 `codex/shell-085-ace-av`。T-01 从 §4 的已落地版本开始，确认实际工作树基线、入口及验收命令。

- [x] T-01 冻结入口与旧执行器观察点
  - owner_stage: work。沿 §4/§5 核实启动、命令和工具线程的实际调用。对声明、表达式结果、嵌套 `source`、类型和取消所需接口做有界探针。交入口及状态矩阵、正对照设计、现有 35 例口径、缺口最小复现及 owner。AC-01～05。
  - Windows 基线以 `cargo build --offline --manifest-path ash/Cargo.toml -p ash -j 5` 构建，dev 154 s。锁文件初次 `--locked` 因上游新增 ACE 会话 crate 拒绝，离线更新后可以 `--locked` 构建。`ash.exe` SHA256 `C224EB75AF5FE7795561F5B53805DCA506C8C43A1F7C1C86B42E81D57732E491`。`plan-artifacts/plan-085/auto-shell/t01-baseline.jsonl` 的 Windows 子进程探针在约 1.2 s 内完成。`-c 'source nested.ash'` 在显式 AV 下仍派发 AutoVM，旧 VM 的直接表达式还绕过原 `ASH_ENGINE_TRACE` 的脚本块记录。
  - 冻结观察点：实际 `AutovmReplSession::new`、旧 `vm.set_host` 和 `session.run` 分别记生命周期事件。CLI stdin、文件和 `-c` 以同版显式 AutoVM 作为正对照。REPL 的启动、插件、提示符、F2 和 Ctrl+O 从同一 Shell 验证。`def`、hook、`use`、函数自动加载和按路径派发均经 Shell 相关调用点验归属。`ash ask` 和交互 AI 的工具线程分别继承调用方选路。SmartCommand 当前实际公开入口是 Rust `smart_command::executor::execute`，CLI 未注册 `smart` 子命令。
  - 宿主复用：原 AV 能完成类型化函数、UTF-8 文本、结构化管道和拒绝；裸表达式脚本不打印结果，通过现成状态携带端口可交回值。仅声明没有隐式 `d_main`，Shell 增加无副作用的入口语句并验证原声明。`system("source nested.ash")` 的 `denied/host.reentry`、`while` 的 `source.unsupported`、`try/catch` 接不住 `DivByZero` 属于已复现的上游兼容差额。直接 `source` 进入同一 Shell 的 AV 会话。
  - 语料校正：实际 `examples_smoke` 的 `examples/*/*.ash` 在当前提交和 084 原基线均发现 34 项。两份更深层的插件脚本（`functions.ash`、`smart/deploy/deploy.ash`）另列。084 文档中曾记为 35 项，T-05 纳入全部 34 项和两份插件样例，并保留差异归属。
- [x] T-02 在构造前应用引擎选择
  - owner_stage: work。消费 T-01，接通 CLI、Shell 及启动顺序，将旧会话初始化局限在旧路径。增加独立构造与派发观测，跑 V-01。AC-01。
  - `9f41ac672195`。三条旧生命周期记录独立于 `ASH_ENGINE_TRACE`。同一 Windows 二进制显式选 AutoVM、执行 `print(system("echo result"))`，得到一次初始化、一次注册、一次派发；显式 AV 的 stdin、文件、`source`、按路径的 `-c`、纯 Rust `-c` 和脚本失败均为 `0 / 0 / 0`。`t05-control-final.log` 中 V-01 397 ms。V-02 的真实终端从启动脚本到正常退出旧轨迹为空。
- [x] T-03 统一交互与脚本会话
  - owner_stage: work。依赖 T-02。复用 AV 会话和 Shell 桥，接启动、导入、提示符、F2/Ctrl+O 及函数可见性。跑 V-02 和 V-04 的终端腿。AC-02、AC-04。
  - `9f41ac672195`。Shell 持有 AV 会话。隔离的真实 Windows 控制台从 `.ashrc`、插件、`source` 和函数自动加载，再依次执行提示符、F2 与 Ctrl+O，8 条派发全部为 `engine=av`。原交互用例保持失败不提交状态、路径策略拒绝、Ctrl-C（在途进程回收）和继续执行。`t05-product-tests.log` 初轮最终覆盖 `ace_repl` 6/6，22.81 s，新跨入口用例 1.483 s。先前失败与修复分别是键入早于新提示符、F2 后 `#` 提示符、窄屏折行以及表达式单独读绑定的分类。修复保持真实用例的原行为判据。
- [x] T-04 接通命令和派生 Shell
  - owner_stage: work。消费 T-02 的创建边界和 T-03 的会话接口。接 `-c` 间接脚本、SmartCommand、Rust 嵌入和 AI 线程，验证辅助 Shell 的零计数。跑 V-03 和 V-04 的工具腿。AC-03、AC-04。
  - `9f41ac672195`。V-03 Rust 嵌入和 SmartCommand 按函数与实际 `$1` 输出核对，另一个 Shell 读不到前会话的绑定。该用例 132 ms。实际 `EvalAutoTool` 经 `AshCommandShellThread` 稳定得到 42、阻止写文件并保留先前绑定，66 ms。两份运行轨迹 `t04-embed-autovm.log`、`t04-worker-autovm.log` 均为 0 字节。CLI 的 `ask` 与交互 AI 由两个构造调用点传递选路，推理侧使用本地工具测试。
- [x] T-05 冻结兼容结果和交接
  - owner_stage: work。依赖 T-02～04。跑 V-01～05 的适用组合，逐项留发行前兼容差额和 PLAN-984/SHELL 收据，起草 SD-01。AC-05。
  - 冻结代码 `134afd40ab6b`，对应 Windows `ash.exe` SHA256 `713E10080CFE754336E59AC6F6156F4A5405839986EDCE582AD69B05C9F4AE0F`。补充探针发现旧 `def` 会生成 AV 无法推断返回类型的过程，且块内不能直接丢弃 `shell_run` 的整数状态。已给生成的过程标出返回类型，用状态判断保留该命令的一次执行，不增加会话变量。V-03 扩展到真实 `def` 和调用，结果包含 `wrapped`。原多轮会话和权限/取消用例重放通过。
  - V-05 同版对拍 `examples/` 下全部 36 份源文件（冒烟发现的 34 加两份插件样例）。每条使用独立的工作目录和 `ASH_HOME`，以 `--no-exec --no-network` 隔离外部动作。对照退出码、stdout/stderr 哈希、诊断与文件状态。72 个实际进程无超时，36 个 AV 进程均为 `0 / 0 / 0`；35 对存在差异，1 对相同（两边均按环境预条件退出 1）。全部 AV 样例的退出码在这个受限环境下为 1；这些记录是选路和差额证据。逐项记录 `plan-artifacts/plan-085/auto-shell/t05-examples-final.jsonl`，SHA256 `6EDEE73FFBBA8F08F07F9D934B21B9573050D2F1D08628CDF66A0EE5C101E646`。
  - 方言差额共 34 条首次诊断：auto-lang 普通语言前门的函数返回标注 21、类型推断 8、显式 `main` 与脚本隐式入口重名 3、`while` 1、`Dyn` 迭代 1。auto-shell 与共享宿主的策略呈现差额 1（`finish-worktree` 的 `git` 被 `--no-exec` 拒，AV 退出 1，旧入口继续）。后续默认切换另核 084 已记录的闭包、可捕获陷阱、heredoc、回调重入、标准库导入与携带精度。当前 Shell 公开桥会具名拒绝 `system("source nested.ash")` 的嵌套执行，直接 `source` 已验证。各差额沿 PLAN-984/SHELL 接收。
  - `SD-01` 在实施树更新 Windows 入口、构造与会话生命周期、观察和兼容范围。已复现旧数组显示基线缺陷：同一依赖锁下，`d84635e725c0` 的 `shell::tests::test_auto_expression_execution` 同样得到 `<obj#4000000>`，预期 `[1, 2, 3]`。基线单例 0.05 s，含准备 10.79 s。此失败与 AV 选路无关。
- [x] T-06 独立复审
  - owner_stage: review。基于冻结版本复核覆盖和观察点，实测 AV 及旧引擎正对照，核对 SD-01 与证据。AC-06。
  - 冻结代码 `cf0c6b6b3c8e`。确认真实旧构造、宿主注册和派发集中在 `session_run` 的 AutoVM 分支，核对启动顺序、Rust 嵌入、AI 工具线程来源和策略继承。临时隔离目录内，同一个 Windows 产物在正对照上得到 `1 / 1 / 1`；显式 AV 的 CLI、真实终端和工作线程为 `0 / 0 / 0`。复验结果与已知基线差额见 §9。
- [x] T-07 合入和归档
  - owner_stage: merge。核冻结验证与规范，归档并更新计划、设计的相对链接，将交付证据和差额回交 PLAN-984/SHELL。AC-07。
  - `cf0c6b6b3c8e` 已在 `main`。归档提交 `fcce9d3ffd02`，PLAN-984/SHELL 交接提交 `0dc4edb69061`，三棵计划工作树、已合分支与自有证据目录已清理。

### V-05 逐项对照

从 `examples/` 递归发现 36 份脚本。每例使用独立的临时工作目录和 `ASH_HOME`，同一二进制分别显式选择两个引擎并设置 `--no-exec --no-network`。比较退出码、stdout 与 stderr、输出文件清单。AV 的 36 例均退出 1，所有 AutoVM 初始化、注册、派发事件为零。诊断按首个差异归类。

| 脚本（相对 `examples/`） | AutoVM / AV 退出码 | AV 首个差额 |
|---|---:|---|
| `batch-rename/batch-rename.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `batch-replace/batch-replace.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `bigfiles/bigfiles.ash` | 1 / 1 | `bind/source.inference`，类型推断 |
| `biglog/biglog.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `buildtest/buildtest.ash` | 1 / 1 | `bind/source.inference`，类型推断 |
| `bump-version/bump-version.ash` | 1 / 1 | `bind/source.inference`，类型推断 |
| `cleanup/cleanup.ash` | 0 / 1 | `text/source.unsupported`，返回类型标注 |
| `cron-list/cron-list.ash` | 0 / 1 | `text/source.unsupported`，返回类型标注 |
| `csv2json/csv2json.ash` | 1 / 1 | `bind/source.duplicate`，显式 main 与隐式入口重名 |
| `csvsum/csvsum.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `dedupe/dedupe.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `deploy/deploy.ash` | 0 / 1 | `text/source.unsupported`，while |
| `deploy-ai/deploy-ai.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `deps-check/deps-check.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `diagnose/diagnose.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `dirdu-alert/dirdu-alert.ash` | 1 / 1 | `bind/source.inference`，类型推断 |
| `disk-clean/disk-clean.ash` | 0 / 1 | `text/source.unsupported`，返回类型标注 |
| `du-top/du-top.ash` | 0 / 1 | `bind/source.iterate-scrutinee`，Dyn 迭代 |
| `filestats/filestats.ash` | 0 / 1 | `text/source.unsupported`，返回类型标注 |
| `finish-worktree/finish-worktree.ash` | 0 / 1 | `--no-exec` 拒绝 git |
| `fmt-check/fmt-check.ash` | 0 / 1 | `text/source.unsupported`，返回类型标注 |
| `git-batch/git-batch.ash` | 1 / 1 | `bind/source.inference`，类型推断 |
| `jq-like/jq-like.ash` | 1 / 1 | `bind/source.duplicate`，显式 main 与隐式入口重名 |
| `loccount/loccount.ash` | 0 / 1 | `text/source.unsupported`，返回类型标注 |
| `loggrep/loggrep.ash` | 1 / 1 | `bind/source.inference`，类型推断 |
| `plugins/deploy-pack/functions.ash` | 0 / 1 | `bind/source.inference`，类型推断 |
| `plugins/deploy-pack/smart/deploy/deploy.ash` | 1 / 1 | 相同（退出、输出和文件状态一致，均未满足示例前置条件） |
| `query-block/query-block.ash` | 0 / 1 | `bind/source.inference`，类型推断 |
| `smart-commit/smart-commit.ash` | 0 / 1 | `text/source.unsupported`，返回类型标注 |
| `svc-status/svc-status.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `switch-env/switch-env.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `synctree/synctree.ash` | 1 / 1 | `bind/source.duplicate`，显式 main 与隐式入口重名 |
| `topn/topn.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `user-activity/user-activity.ash` | 0 / 1 | `text/source.unsupported`，返回类型标注 |
| `validate/validate.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |
| `watch-proc/watch-proc.ash` | 1 / 1 | `text/source.unsupported`，返回类型标注 |

## 9. 复审记录

- 2026-12-02，`stage: new | plan_id: PLAN-085 | plan_revision: 1 | outcome: pass | next: work/T-01`。已核对 084 收据、当前启动顺序、旧执行器和派生 Shell 的调用点。T-01～07 和 AC-01～07 待执行。
- 2026-12-02，`stage: work | plan_id: PLAN-085 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/.wt/shell-085/auto-shell | branch: codex/shell-085-ace-av | base_commit: d84635e725c0 | code_commit: 134afd40ab6b | dependency_revisions: auto-lang 718fd3ec58fc, auto-ai 2f60fb88bb6e | task_ids: T-01..T-05 | blockers: none within the Windows opt-in scope | next_responsible_role: review/T-06`。AC-01～05 见各 work 用例，独立复审与合入仍待执行。工作树干净，冻结日志在 `plan-artifacts/plan-085/auto-shell/`，CLI 日志 `t05-final-windows.log` SHA256 `72280D0CCB5E08AC30617D7260C7EE95AB25E0E0050FF7ABF75FBAC927D81338`。全仓复审门归 T-06/T-07。
- 2026-12-02，`stage: review | review_scope: final | outcome: needs_fix | reviewed_commit: 134afd40ab6b | plan_revision: 1 | task_ids: T-03, T-04, T-06 | next: work/repair`。R-01（AC-02～03）：同版 `-c "1 + 2; 3 + 4"`，AutoVM 输出 `7`，AV 退出 0 但输出为空，原因为适配器只按行截取尾表达式。R-02（AC-02、AC-04）：隔离目录存在同名函数脚本与 PATH 程序，AV 脚本编译失败后进程仍执行 PATH 程序，复现输出 `external-fallback`。同一工作会话按冻结提交重新取证。
- 2026-12-02，`stage: work | outcome: pass | code_commit: 8bcfc64c21b5 | task_ids: T-03, T-04`。通过词法边界截取同一行内的尾表达式，保留带分号的字符串字面量及尾随注释。AV 导入失败向调用方返回错误，保留嵌套调用的诊断与宿主状态。同次复验修复了命令算术展开对 UTF-8 中间字节切片造成的 panic。最后一轮控制台复验另发现诊断会在词中自动折行。`cf0c6b6b3c8e` 只调整观察文本中的折行匹配，原诊断、失败状态与后续会话行为继续断言。
- 2026-12-02，`stage: review | review_scope: final | reviewer_identity: Codex 同一工作会话，按冻结提交重建检查和实际运行取证 | plan_id: PLAN-085 | plan_revision: 1 | outcome: pass | worktree_path: D:/autostack/.wt/shell-085/auto-shell | branch: codex/shell-085-ace-av | reviewed_commit: cf0c6b6b3c8ede29f4ebf77403648b76c095973c | base_commit: d84635e725c0 | dependency_revisions: auto-lang 718fd3ec58fc, auto-ai 2f60fb88bb6e | task_ids: T-06 | acceptance_ids: AC-01..AC-06 | spec_delta: SD-01 | next_responsible_role: merge/T-07`。核准规范 `docs/specs/script-runtime.md`，Git blob `0bbda8e62196e90e571b1ca5c27701d627368f07`，SHA256 `C9370FE06D3BAAA8A575EC5008D3565649C788E0361EC11C00B5B2196859CC20`。Windows x64 `ash.exe` SHA256 `17473D98C8E35FED7D5022A4D234D4AC68527464C61352D77EF2B6B0B9A4CE2E`。R-01、R-02 均由实际产品入口复验。

| 最终复审 | 测试结果 | 准备 / 测试 / 总墙钟 | 原始证据 SHA256 |
|---|---|---|---|
| Windows `ace_repl`、`ace_script` | 真控制台 6/6、CLI 27/27，无跳过。正对照 `1 / 1 / 1`，AV `0 / 0 / 0` | 0.58 s / 21.36 s + 12.65 s / 34.96 s | `716EEB5975A1611ADC68FD7E04E9B9C82E41E00B24C6C6EE297A44831EB620E9` |
| `auto-shell --lib` | 760 通过，1 项原基线失败。基线 `d84635e725c0` 和交付版本均输出 `<obj#4000000>`，预期为 `[1, 2, 3]` | 10.53 s / 26.15 s / 37.06 s | `53DD17B11C86B75F9339F467EFE1DD4F80A13F12579524D7A1EEC9E971CF4885` |
| AI 工具线程单独验证 | 1/1，携带值、策略拒绝与恢复通过，旧轨迹 0 字节 | 0.64 s / 0.08 s / 未单独计时 | `20C6720A18F68D7525EE87003F0A2468D6516D63E5569BDE6D743527923147AF` |
| V-05 同版语料 | 36 对、72 进程，35 对差异、1 对因前置条件同样退出，所有 AV 进程旧轨迹为空 | 复用产物 / 未单独计时 / 10.34 s | `FAA50B8BA6002E66BF8A1172C7FD5117296D9263A231541D27B0202574268EF3` |

最终门使用离线锁定 debug/test 构建并串行执行用例。检查机器上其他 Cargo/nextest 工作期间，等待 ACE 固定组、AV worker 和 AutoUI 等任务，最后一次等候 0.2 s，前一轮等候 37.1 s，前序多次 42～55 s 检查窗口均单独于执行计时。最终各新增用例耗时：正对照 0.406 s，真实终端跨入口 1.466 s，SmartCommand/嵌入 0.381 s，AI 工具 0.075 s，同一行尾表达式及 UTF-8 0.197 s，失败的函数自动加载 0.246 s，嵌套 `source` 0.068 s。发现与清理耗时未分开采样。

- 2026-12-02，`stage: merge | plan_id: PLAN-085 | plan_revision: 1 | checkpoint: landed, archived | landed_commit: cf0c6b6b3c8ede29f4ebf77403648b76c095973c | canonical_spec: docs/specs/script-runtime.md | source_blob: 0bbda8e62196e90e571b1ca5c27701d627368f07 | archive_path: docs/plans/archive/085-ace-av-windows-entrypoints.md | cleanup_state: pending`。主分支从 `d84635e725c0` 快进，规范 SHA256 与复审一致。主检出目录从已复审二进制执行 `-c "1 + 2; 3 + 4"`，两引擎均打印 `7` 并退出 0，生命周期分别为 AV `0 / 0 / 0`、AutoVM `1 / 1 / 1`。归档位置、6/7 任务状态、36 条结果、相对链接、设计入口和编号登记已在主检出核对。交接和清理完成后记录终态。
- 2026-12-02，`stage: merge | plan_id: PLAN-085 | plan_revision: 1 | outcome: pass | checkpoint: cleaned | task_ids: T-07 | acceptance_ids: AC-07 | archive_commit: fcce9d3ffd0294e36acde3c1c55f7865069b3dd2 | handoff_commit: 0dc4edb69061d758a73267ee506188411b4c42a4 | cleanup_state: complete`。PLAN-984/SHELL 已收 Windows 验证和差额，默认切换按设计 041 与 PLAN-1182 的适用语言合同继续验收。三个干净工作树经 reparse point 检查后分别移除，已合分支与空组目录亦移除。折叠原始证据后删除 `D:/autostack/plan-artifacts/plan-085/auto-shell`，共 47 个文件、3,079,283 字节，公共父目录下的 `auto-os` 独立持有项保留。归档正文的历史日志名与哈希用于识别本次运行。主检出原有的无关未提交改动仍在原工作区。

| 最终 Windows 工作验证 | 结果 | 准备 | 测试 | 总墙钟 |
|---|---|---:|---:|---:|
| `cargo test -p ash --test ace_script --test ace_repl` | 24/24 CLI、6/6 真实控制台，跳过 0 | 17.86 s | 12.50 s + 43.49 s | 74.68 s |
| `cargo test -p auto-shell --lib av_tool_thread_carries` | 1/1，过滤 760，旧执行器轨迹 0 字节 | 11.78 s | 0.07 s | 11.99 s |
| `cargo test -p auto-shell --lib -- --test-threads=1` | 760 通过、1 项基线数组显示失败，跳过 0 | 0.65 s | 15.45 s | 16.21 s |
| `t05_examples.py` | 36 对、72 个进程、零超时，35 对有差额，AV 旧执行器事件为零 | 复用同一 `ash.exe` | 未与准备/清理单独计时 | 9.037 s |

用于工作阶段的 Cargo 验证使用 `--offline --locked --manifest-path ash/Cargo.toml`、Windows dev/test profile。发现和清理未单独计时，子测试计时包含其自身的夹具与清理。针对性验证没有统一门排队等待。

| 新增用例 | 断言 | 实测 |
|---|---|---:|
| `explicit_av_has_no_old_lifecycle_events_with_same_binary_positive_control` | 同版实际构造、注册及派发正对照，AV 全生命周期零计数 | 0.375 s |
| `explicit_av_uses_one_session_for_startup_imports_prompt_and_editors` | 启动、插件、导入、自动加载和编辑器共享会话，正常退出后旧轨迹为空 | 2.850 s |
| `embedded_av_shares_state_with_smart_command_and_preserves_shell_boundaries` | 函数导入、SmartCommand 参数、`def` 执行和独立嵌入隔离 | 0.157 s |
| `av_tool_thread_carries_values_and_applies_the_selected_policy` | 真实 EvalAuto 工具、继承权限、拒绝零副作用及继续求值 | 0.067 s |

## 10. 待澄清事项

- T-01 确认可用的 ACE 接口能否覆盖现有脚本入口所需的声明可见性、表达式结果、回调重入和会话类型。上游缺口附可复现的真实入口和归属。影响 085 的代表用法时暂停对应任务直至闭合，其他入口可先推进。
- 发布阶段的 Linux/macOS 宿主、GUI 和外部嵌入消费者，以实际发布物与受支持入口清单为基础另行确认。本计划保存所需的 Windows 证据和兼容分母。
