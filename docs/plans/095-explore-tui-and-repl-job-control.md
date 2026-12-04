# PLAN-095: 交互式 `explore` 数据浏览器与 REPL 前台 `Ctrl+Z` 挂起 / 后台作业通知（设计 042 Phase 3D）

- **状态**: 进行中 (2026-12-04)
- **分支**: `plan-095`
- **工作区**: `.worktrees/plan-095`
- **目标**: 完成设计 042 Phase 3D 核心交互能力：
  1. `ash-core/src/cmd/external.rs`、`ash/auto-shell/src/signal.rs`、`ash/auto-shell/src/job.rs` 与 `ash/auto-shell/src/shell.rs`：实现跨平台真实前台进程组 `Ctrl+Z` 挂起（Unix `setpgid`/`tcsetpgrp`/`waitpid(WUNTRACED)` + 正确的 Linux/macOS/BSD 信号号；Windows `PeekConsoleInputW` + Job Object 进程树挂起/恢复）、可挂起的 live tail 执行路径、`fg`/`bg`/`suspend [N|%N]` 作业 ID 保留与往返。
  2. `ash/ash/src/frontend/commands_explore.rs`：实现 `explore` 交互式 TUI 结构化数据浏览器（支持 Table / Record / Array / 纯文本 / `.json` / `.csv` 文件、面包屑下钻 `Enter`/`Backspace`/`Esc`、行列导航、列排序 `s`、搜索 `/` + `n`/`N`、实时过滤 `f`、转置 `t`、详情检查器、帮助浮层 `?`、`--peek`/`p`/`P` 取值返回管道、CJK 宽度安全截断与非 TTY 降级）。
  3. `ash/ash/src/frontend/prompt/engine.rs` 与 `ash/ash/src/frontend/repl.rs`：实现 Prompt 右侧后台/挂起作业徽章 `[N bg]`/`[M stopped]`、REPL 每轮循环自动回收并打印后台完成通知、退出前活跃作业二次确认，以及交互式外部命令和 live tail 下的 `Ctrl+Z`/`Ctrl+C` 转发。

## 验收标准
1. `ash-core` 与 `auto-shell` 保持零终端依赖（不新增 Cargo 依赖，纯标准库 + 原始 FFI）。
2. `explore` 在 `terminal_commands()` 中注册，支持 `run` 与原生 `run_atom`，非 TTY / `--non-interactive` 模式下可稳定输出对齐文本或 `--peek --row --col` 精确 `Value`。
3. `phase3d_job_control` 集成测试覆盖：前台外部命令模拟 `Ctrl+Z` 挂起 -> `jobs` 显示 `Stopped` -> `bg` 恢复 -> `fg` 再次挂起保留原作业 ID -> `kill` 清理；`suspend <id>`、`reap_job_notifications()`、`job_counts()` 全部通过。
4. `phase3d_explore_and_prompt` 集成测试与 `commands_explore` 单元测试全部通过，既有测试无回归。
