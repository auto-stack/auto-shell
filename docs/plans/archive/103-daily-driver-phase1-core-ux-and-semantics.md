---
plan_id: PLAN-103
status: archived
feature_name: 主力 CLI Shell 核心语义、TTY 透传与交互断线修复（Stage 1）
author: [agent]
created_at: 2026-12-24T16:48:00+08:00
updated_at: 2026-12-24T17:10:00+08:00
design_doc: designs/043-daily-driver-shell-hardening.md
---

# PLAN-103 — 主力 CLI Shell 核心语义、TTY 透传与交互断线修复（设计 043 Stage 1）

## 1. 目标

落实 [设计 043](../../designs/043-daily-driver-shell-hardening.md) Stage 1：消除 `ash` CLI 作为日常主力 Shell 的基础语义坑、TTY 劫持与已实现但断线的交互/补全/Prompt 功能。

## 2. 任务清单

- [x] **T-01**：解析、引号、展开与 `;` 顺序分隔符（`quote.rs`、`pipeline.rs`、`expand.rs`、`shell/mod.rs`、`shell/pipeline.rs`）
- [x] **T-02**：重定向修复（`2>&1` 真实合并 + 管道内单段重定向）与内置命令逃逸（`command` / `^cmd`）
- [x] **T-03**：外部命令默认 TTY 透传（`shell.live_tail` 默认 `false`，支持 `ASH_LIVE_TAIL=1` / `ASH_NO_TAIL=1`）
- [x] **T-04**：补全（`PATH`/alias/abbr/Auto 函数命令补全、`ShellVars` 变量补全、安全超时 `--help` 探测）与 Prompt/Hinter 接线（`last_status`、`cmd_duration_ms`、Vi `[I]`/`[N]`、`live_cwd`）
- [x] **T-05**：键位（Vi `Esc`、Emacs `Ctrl+E`、`Alt+E`、`Alt+0`）、退出（移除裸 `q`、支持 `exit [N]`）与 `~/.config/ash/bindings.toml` 加载
- [x] **T-06**：全量测试验证、独立复审、归档合并

## 3. 验收标准

- **AC-01**：`parse_args_with_meta` 正确解析附着引号并标记 `quoted`；`echo '$HOME'` 不展开；引号内 `"*.rs"` 不 glob 展开；`a; b` 与 `false; echo ok` 顺序执行且后段正常完成；`export FOO="a b"` 保留完整值。
- **AC-02**：`cmd > out 2>&1` 将 stderr 合并写入 `out`；管道中 `< in`、`2> err`、`2>&1`、`> out` 生效且不弱化路径策略；`command <cmd>` 与 `^<cmd>` 强制走外部进程且仍受安全策略约束。
- **AC-03**：`AshShellConfig::default().live_tail == false`，单条外部命令默认继承 TTY；`ASH_LIVE_TAIL=1` 或配置 `shell.live_tail = true` 时恢复动态 tail。
- **AC-04**：命令名补全包含 `PATH`/alias/abbr/Auto 函数；变量补全包含会话 `ShellVars` 与 universal vars；`--help` 探测直spawn、过滤黑名单并受 300ms 超时保护；`AshPrompt` 渲染 `last_status`/`cmd_duration_ms`/Vi 指示符；`AshHinter` 使用 `live_cwd`。
- **AC-05**：Vi Insert 按 `Esc` 留给 Normal 模式；Emacs `Ctrl+E` 为行尾跳转、`Alt+E` 打开 `$EDITOR`；裸 `q` 不退出、`exit 2` 以退出码 2 退出；`bindings.toml` 启动时生效。
- **AC-06**：`ash-core`、`auto-shell`、`ash --lib` 及集成测试 `ace_script`/`command_result`/`ace_reuse`/`completion_runtime`/`phase3d_explore_and_prompt`/`ace_repl` 全部通过（如遇上游预存问题需注明实测基线），独立复审 PASS。

## 4. 验证命令

```pwsh
cargo test --manifest-path ash-core/Cargo.toml
cargo test --manifest-path ash/Cargo.toml -p auto-shell
cargo test --manifest-path ash/Cargo.toml -p ash --lib
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script --test command_result --test ace_reuse --test completion_runtime --test phase3d_explore_and_prompt --test ace_repl
```

## 5. 实测验证与复审记录

- **提交**：`d18ae01`（实现）+ `6823b4b`（独立复审整改）
- **单元测试**：
  - `cargo test --manifest-path ash-core/Cargo.toml`：**416 passed, 0 failed**（+ 1 doctest + 1 integration test, 0 failed）
  - `cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib -- --test-threads=1`：**785 passed, 1 pre-existing cwd-pollution failure**（`shell::tests::repl_script_runs_reset_state_between_runs` 在单独运行时 **1 passed, 0 failed**，1.11s；原因：前置既有测试将进程 cwd 切入 `%TEMP%` 导致 `ls` 超出 `DynTypeNodes` 预算）。新增 `plan103_*` 回归测试 10/10 全部通过。
  - `cargo test --manifest-path ash/Cargo.toml -p ash --lib`：**155 passed, 0 failed**（注：首轮 `tail_cmd::tests::spill_writes_readable_unique_files` 曾出现一次毫秒级命名碰撞 flake，复跑通过）。
- **集成测试**：
  - `ace_repl`：**7 passed, 0 failed**（29.55s）
  - `ace_script`：**27 passed, 0 failed**（6.59s）
  - `ace_reuse`：**2 passed, 0 failed**（2.95s）
  - `command_result`：**4 passed, 0 failed**（1.62s）
  - `completion_runtime`：**2 passed, 0 failed**（0.02s）
  - `phase3d_explore_and_prompt`：**3 passed, 0 failed**（0.01s）
- **独立复审**：`Plan 103 Reviewer`（`research` 子代理）
  - 初审（`d18ae01`）：`NEEDS_FIX`，提出 4 项阻断（引号逃逸前缀、拒绝前管道重定向 I/O、末段 `2>&1`、REPL 内 `process::exit` 跳过 Drop）与 5 项加固/清理建议。
  - 整改（`6823b4b`）后复审：**`PASS`**（所有阻断与建议项全部闭环，无新增问题）。
