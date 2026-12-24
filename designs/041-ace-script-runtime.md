# 041 — AutoShell 的 ACE 脚本运行时

> 决策日期 2026-11-28，替换路线更新于 2026-12-02。Windows 可显式启用 AV 执行所有脚本入口。 [PLAN-085](../docs/plans/archive/085-ace-av-windows-entrypoints.md) · [当前运行时规范](../docs/specs/script-runtime.md)

## 1. 应用与脚本的职责

`ash` 是以文本交互为主的 Shell。`ash` crate 管终端、行编辑和前台程序的终端交接。`auto-shell` 负责命令执行、会话、工作目录、权限和作业控制。`ash-core` 提供解析、结构化管道和策略。用户在终端看到文本或表格，脚本通过 `>` 捕获的管道结果仍然是可访问字段的值。主 CLI 当前由 Cargo 构建，旧 A2R 发布经验主要来自 `ash-gui-auto` 等 Auto 源项目。

`ash` 嵌入 ACE 来执行运行时收到的 Auto 代码。脚本文件、`ash -s` 和交互式 AutoScript 都属于这个执行面。迁移的起点是 `Shell::session_run` 以及现有 Auto 值和 Shell 宿主的桥。命令解析、已有 Rust 内置命令和终端前端继续由各自的 Rust 层负责。 [CLI 入口](../ash/ash/src/main.rs) · [Shell 实现](../ash/auto-shell/src/shell.rs) · [发布工作流](../.github/workflows/release.yml) · [GUI A2R 路径](../ash-gui/ash-gui-auto/README.md)

`ash` 的交互式求值与脚本入口共用所选引擎。显式启用 AV 时，提示符、F2 和 Ctrl+O 把提交交给同一个 Shell 的 `AvSession`。会话保存可携带的值和声明，再通过嵌入桥调用 ACE/AV。终端提示符、行编辑和历史由 `ash` 提供，因此独立 `av-repl` 和 `auto.exe` 的终端接线各自验收。 [交互会话规范](../docs/specs/script-runtime.md#会话携带av) · [Windows 真实控制台用例](../ash/ash/tests/ace_repl.rs)

## 2. AV、AJ、AC 与 A2R

| 路径 | 在 AutoShell 中的职责 |
|---|---|
| AV | ACE 的长期默认脚本执行层。迁移完成后，新输入的 Auto 代码从 AV 开始执行，后续分层执行沿用 AV 的行为基准。 |
| AJ | ACE 将来可用 JIT 编译已识别的热点。AJ 尚未交付。 |
| AC | 最热的部分可由 AC 直接编译为可分发的原生包。ACE 在同一应用中组合 AV、AJ 和 AC 执行，具体热点选择、装载及代际规则由 ACE 定义。未来应用的主要发行物也可以由 AC 构建。 |
| A2R | 可将选定的 Auto 应用代码生成 Rust，进入 Rust 构建和发布流程。A2R 生成的应用可以嵌入 AV 执行运行时收到的脚本。 |

应用如何构建和脚本如何执行是两个独立决策。首轮直接从 Rust 的 `ash` 调用公开的 ACE 嵌入接口。未来 Auto 应用代码需要调用现有 Rust 实现时，可在业务边界提供版本化接口。跨构建分发采用 C 兼容 shim。同一 Rust 构建闭包内的直接 crate 适配按实际工具链验证。AV 与 A2R 现有 Rust FFI 覆盖范围不同，每个使用到的参数、返回值和资源生命周期按目标实测。

## 3. 宿主边界

- `system()` 和 `system_status()` 保留文本捕获及退出状态。`shell_query` 将 `>` 末段的结构化值交给脚本。`shell_run` 经 Shell 自身的输出路径执行。现有语法和可观察行为见 [039 — 结构化互操作](039-shell-structured-interop.md)。
- 每次求值关联发起它的 Shell 会话与权限。命令回调复用 Shell 的执行、权限和审计路径。拒绝或运行错误显式返回，AV 路径没有自动重试到 AutoVM 或系统 Shell 的分支。
- 工作目录、环境、子进程和终端的所有权留在 Rust Shell。桥按 ACE 的调用线程与生命周期交接受控资源。关闭、失败或取消后，旧回调不能再触碰会话。现有 AutoVM 单线程裸指针的存活约束须在新接线中独立验证。
- 保持 stdout、stderr、退出状态和结构化值的原有语义。终端回归通过真实 `ash` 验证，包括 Ctrl‑C、子进程回收和提示符恢复。后续 AJ/AC 接管同一段代码时复用这些用例。

## 4. 接入与发布顺序

| 阶段 | 范围与通过条件 |
|---|---|
| Windows AV 试点，已交付 | `ash -s`、直接脚本文件和 F2 编辑器用 AV 真跑。验证文本回调、结构化值、有限的跨提交状态、执行中取消和前台子进程回收。 [PLAN-084](../docs/plans/archive/084-ace-av-script-pilot.md) |
| Windows 全入口接管，已交付 | `ash` 和显式选 AV 的 Rust 嵌入宿主在构造 Shell 前确定引擎。启动文件、插件、`source`、直接输入、编辑器、脚本及命令触发的 Auto 求值、AI 和 SmartCommand 都使用所选 AV 会话。各 Shell 会话各自持有状态，专用工作线程继承引擎和权限。全生命周期的 AutoVM 初始化、宿主注册和派发均为零，同一二进制的 AutoVM 正对照确认三项观测有效。归档记录了 36 个脚本的逐项对照。 [PLAN-085](../docs/plans/archive/085-ace-av-windows-entrypoints.md) |
| 跨平台默认切换 | PLAN-986 在 Windows、Linux、macOS 各自的目标环境运行真实发行物。补齐适用的语言、宿主和会话兼容要求，复验脚本与配置、权限拒绝、退出码、取消和升级后的状态。CLI、`ash-gui` 的受支持入口和 Rust 嵌入消费者分别验证。默认启动 `ash`（无 `--script-engine`）后，核对脚本和 REPL 的提示符、F2、Ctrl+O 都经 AV 求值，并断言从启动到退出的 AutoVM 初始化、宿主注册和派发各为零。记录受控升级和上一版发行物恢复结果。 [PLAN-986](../../auto-lang/docs/plans/986-ace-m2-release.md) · [发布矩阵](../.github/workflows/release.yml) |
| AutoVM 退役 | PLAN-987 删除受支持产品中的 `autovm` 选项、旧会话构造和宿主桥，移除旧执行器的构建与运行依赖。在旧执行器不可用的环境中重建发行物，核对生产依赖闭包，再走各平台的安装、启动、脚本、REPL 和嵌入回归。将旧版本发行物作为可验证的回滚点。 [PLAN-987](../../auto-lang/docs/plans/987-ace-m2-retirement.md) |

PLAN-085 的运行计数证明选 AV 的会话不触达旧执行器。退役阶段还需要证明没有旧执行器的产品能够构建和运行。各阶段把实测证据回交 auto-lang 的 PLAN-984/SHELL。A2R 发布及后续 AJ/AC 热点执行独立推进，共用 Shell 的行为用例。
