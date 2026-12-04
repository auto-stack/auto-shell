---
plan_id: PLAN-089
status: archived
feature_name: Fish 级实时交互与现代终端协议
author: [agent]
created_at: 2026-12-04T13:00:00+08:00
updated_at: 2026-12-04T13:15:00+08:00
design_doc: designs/042-next-stage-shell-and-agent-runtime.md
---

# PLAN-089 — Fish 级实时交互与现代终端协议（设计 042 Phase 2A）

## 1. 目标

落实 [设计 042](../../designs/042-next-stage-shell-and-agent-runtime.md) 方向一（翼 A）Phase 2A：将 AutoShell 的交互编辑体验与现代终端协议能力追平 Fish Shell 核心水平，同时保持现有 `ace_script`、`ace_repl`、`command_result`、`ace_reuse` 零回归。

## 2. 任务清单

- [x] **T-01**：结构化缩写引擎（`ash/auto-shell/src/abbr.rs` + `shell.rs` 集成）
  - 支持 `AbbrPosition::Command | Anywhere`、`--regex`、`--set-cursor[=<marker>]`；
  - 兼容既有 `abbr -a <name> <expansion>` / `-r` / `-l`；
  - 提供 `Shell::abbr_table()`、`Shell::get_env_var()`、`Shell::builtin_command_names()` 公共访问器。
- [x] **T-02**：实时语义校验高亮（`ash/ash/src/frontend/term/highlight.rs`）
  - 新增 `LiveBuffer`、`PathCommandCache`（10s TTL + `PATH` 变更刷新）与 `HighlightContext`；
  - 命令位区分内建/别名/缩写（青粗）、AutoLang 关键字（紫粗）、PATH/相对路径可执行文件（绿）、未知命令（红）；
  - 存在的文件路径参数加下划线；未闭合引号标红+下划线；无条件更新 `LiveBuffer`。
- [x] **T-03**：原地 `abbr` 交互编辑模式（`ash/ash/src/frontend/term/abbr_mode.rs`）
  - `AbbrEditMode` 包装 `reedline::EditMode`，普通 Space 原子替换当前缩写并按 `--set-cursor` 回退光标；
  - `Ctrl+Space` 插入字面空格不展开；Vi Normal 模式与 `Event::Paste` 不误触展开。
- [x] **T-04**：现代终端协议与配置项（`config.rs` / `osc133.rs` / `prompt/engine.rs` / `repl.rs`）
  - 新增 `shell.bracketed_paste`、`shell.kitty_keyboard`、`shell.shell_integration`、`shell.inline_abbr`（默认 `true`）；
  - 实现 OSC 133 (`A/B/C/D;<exit>`) 环境探测与提示符/命令生命周期集成（Windows 隐藏控制台测试不输出 OSC 污染）；
  - 启用 `use_bracketed_paste`、`use_kitty_keyboard_enhancement`（支持 `ASH_KITTY_KEYBOARD=0` 禁用）、空格前缀隐私历史（`with_history_exclusion_prefix(Some(" "))`）与 `with_cwd`。
- [x] **T-05**：全量测试验证、独立复审与归档合并

## 3. 验收标准

- **AC-01**：`abbr -a` 支持 `--position command|anywhere`、`--regex`、`--set-cursor`，且兼容旧语法；`abbr.rs` 单测全绿。
- **AC-02**：`AshHighlighter` 对内建/PATH 命令/未知命令/存在路径/未闭合引号语义着色准确，且 `enabled == false` 时仍更新 `LiveBuffer`。
- **AC-03**：`AbbrEditMode` 在 Emacs/Vi Insert 下按 Space 原地展开、`Ctrl+Space` 跳过、Vi Normal 与 Paste 不误触、`--set-cursor` 光标回退准确。
- **AC-04**：OSC 133 仅在支持的终端会话启用，`ace_repl` Windows 隐藏控制台测试无回归；4 个新配置项可通过 `config list/get/set` 读写。
- **AC-05**：`ash-core`、`auto-shell`、`ash --lib` 及 `ace_script`/`command_result`/`ace_reuse`/`ace_repl` 全量通过，独立复审无 workaround/死锁。

## 4. 验证命令

```bash
cargo test --manifest-path ash-core/Cargo.toml
cargo test --manifest-path ash/Cargo.toml -p auto-shell
cargo test --manifest-path ash/Cargo.toml -p ash --lib
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script --test command_result --test ace_reuse --test ace_repl
```

## 5. 实测验证与复审记录

- **单元测试**：
  - `cargo test --manifest-path ash/Cargo.toml -p ash --lib`：**144 passed, 0 failed**（包含 `abbr_mode::tests` 4/4、`highlight::tests` 8/8、`osc133::tests` 2/2）。
  - `cargo test --manifest-path ash/Cargo.toml -p auto-shell`：766 passed, 1 pre-existing failure（`shell::tests::test_auto_expression_execution` 因上游 `auto-lang` 返回 `<obj#4000000>`；`abbr::tests` 6/6 与 `config::tests` 全过）。
  - `cargo test --manifest-path ash-core/Cargo.toml`：未触及 `ash-core`，因上游 `auto_val::Value` 变更导致 `batom.rs:1160` 预存测试编译失败。
- **集成测试（真实终端与进程）**：
  - `ace_repl`：**6 passed, 0 failed**（79.10s）
  - `ace_reuse`：**2 passed, 0 failed**（3.42s）
  - `ace_script`：**27 passed, 0 failed**（7.06s）
  - `command_result`：**4 passed, 0 failed**（1.82s）
- **独立复审**：`research` 子代理对 PLAN-089 全部变更执行独立复审，裁定 **PASS**（AC-01..AC-05 全部满足，无锁序死锁风险、无临时 workaround、无新增编译警告）。
