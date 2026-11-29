# 041 — AutoShell 的 ACE 脚本运行时

> 决策日期 2026-11-28。当前 `ash` 仍嵌入 AutoVM。首轮 AV 接入见 [PLAN-084](../docs/plans/archive/084-ace-av-script-pilot.md)。

## 1. 应用与脚本的职责

`ash` 是以文本交互为主的 Shell。`ash` crate 管终端、行编辑和前台程序的终端交接。`auto-shell` 负责命令执行、会话、工作目录、权限和作业控制。`ash-core` 提供解析、结构化管道和策略。用户在终端看到文本或表格，脚本通过 `>` 捕获的管道结果仍然是可访问字段的值。主 CLI 当前由 Cargo 构建，旧 A2R 发布经验主要来自 `ash-gui-auto` 等 Auto 源项目。

`ash` 嵌入 ACE 来执行运行时收到的 Auto 代码。脚本文件、`ash -s` 和交互式 AutoScript 都属于这个执行面。迁移的起点是 `Shell::session_run` 以及现有 Auto 值和 Shell 宿主的桥。命令解析、已有 Rust 内置命令和终端前端继续由各自的 Rust 层负责。 [CLI 入口](../ash/ash/src/main.rs) · [Shell 实现](../ash/auto-shell/src/shell.rs) · [发布工作流](../.github/workflows/release.yml) · [GUI A2R 路径](../ash-gui/ash-gui-auto/README.md)

## 2. AV、AJ、AC 与 A2R

| 路径 | 在 AutoShell 中的职责 |
|---|---|
| AV | 新输入的 Auto 代码默认由 AV 执行。AV 是长期默认脚本执行层，也提供后续分层执行的行为基准。 |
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

1. 在真实 CLI 提供显式选择的 AV 候选路径。先用 `ash -s` 验证同一脚本中的文本回调与结构化结果，再验直接文件、交互持久状态及中断。首轮 Windows，证据回交 auto-lang 的 PLAN-984/SHELL。
2. 按实际调用补齐脚本、REPL、嵌入消费者及各平台的差额。默认切换和旧引擎退役依据完整产品验收。
3. 对有具体发布需求的 Auto 应用代码验证 A2R 或 AC 产物。AJ 和 AC 热点接管沿 ACE 演进，仍使用 `ash` 的脚本行为基准。
