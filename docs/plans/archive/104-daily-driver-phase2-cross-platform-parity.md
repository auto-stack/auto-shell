---
plan_id: PLAN-104
status: archived
feature_name: 主力 CLI Shell 跨平台对等、标准内置命令与 Prompt/补全精修（Stage 2）
author: [agent]
created_at: 2026-12-24T17:30:00+08:00
updated_at: 2026-12-24T17:50:00+08:00
design_doc: designs/043-daily-driver-shell-hardening.md
---

# PLAN-104 — 跨平台对等、标准内置命令与 Prompt/补全精修（设计 043 Stage 2）

## 1. 目标

落实 [设计 043](../../designs/043-daily-driver-shell-hardening.md) Stage 2：补齐 Windows（替代 `pwsh`）与 Unix/macOS（替代 `fish`）的日常主力能力，消除 Prompt 同步 Git 卡顿与补全精度缺陷。

## 2. 任务清单

- [x] **T-01**：Windows 跨平台对等 — `PATHEXT` + 会话 `PATH` 快路径解析（直连 `.cmd`/`.bat` 与 `pwsh -File` `.ps1`）、`D:` / `cd D:` 盘符记忆切换、`which` 读取会话 `PATH`/`PATHEXT`、修复 `install.ps1` / `install.sh` 路径
- [x] **T-02**：Unix/macOS 对等与标准内置命令 — 修复 `login_mode`（导入 `/etc/profile` 环境并 source `~/.ash_profile`）、macOS 放开 `av` 宿主（`cfg(any(windows, unix))`）、`$SHLVL` 维护、标准内置命令（`true`/`false`/`type`/`kill`/`read`/`time`/`eval`/`exec`）
- [x] **T-03**：Prompt 异步 Git 状态与防抖监听 + 补全精修 — `.git/HEAD` 同步快读 + 单飞防抖后台 `git status`、路径空格加引号与 `cd`/`pushd`/`rmdir` 仅目录补全、`AshMenu` 行中光标修复、`ShellCompleter` 分隔符与引号感知 span
- [x] **T-04**：全量测试验证、独立复审、归档合并与 worktree 清理

## 3. 验收标准

- **AC-01**：Windows 下通过会话 `PATH` 添加的 `.cmd`/`.bat` 可被 `build_direct_command` 直接解析执行，不经过 PowerShell 5.1 fallback；`.ps1` 解析为 `PowerShellScript` 并优先 `pwsh`；`D:` / `cd D:` 可切换并记忆盘符工作目录；`which` 可识别会话 `PATH` 中的命令；`install.ps1` 与 `install.sh` 均指向 `auto-shell/ash/ash`。
- **AC-02**：Unix `login_mode` 正确解析并导入 `/etc/profile` 环境变量（跳过 `PWD`/`OLDPWD`/`_`/`SHLVL`）并在 `~/.ashrc` 前 source `~/.ash_profile`；`auto-shell` 的 `av` 宿主 cfg 放开为 `cfg(any(windows, unix))`；`$SHLVL` 随嵌套递增；`true`/`false`/`type`/`kill`/`read`/`time`/`eval`/`exec` 语义正确且 `kill`/`exec`/`eval` 受安全策略约束。
- **AC-03**：`PromptContext::on_directory_changed` 仅同步读取 `.git/HEAD`（兼容普通仓库与 worktree），后台单飞防抖刷新完整 Git 状态且旧 cwd 不覆盖新 cwd；路径补全在含空格/未闭合引号时正确加引号，`cd`/`pushd`/`rmdir` 仅返回目录；`AshMenu` 使用真实光标位置；`ShellCompleter` 支持行中光标、引号与 `=`/`|`/`>`/`<`/`;` 分隔符 span。
- **AC-04**：`ash-core`、`auto-shell`、`ash --lib` 及集成测试 `ace_script`/`command_result`/`ace_reuse`/`completion_runtime`/`phase3d_explore_and_prompt`/`ace_repl` 全部通过（如遇上游预存问题需注明实测基线），独立复审 PASS。

## 4. 验证命令

```pwsh
cargo test --manifest-path ash-core/Cargo.toml
cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib -- --test-threads=1
cargo test --manifest-path ash/Cargo.toml -p ash --lib
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script --test command_result --test ace_reuse --test completion_runtime --test phase3d_explore_and_prompt --test ace_repl
```

## 5. 实测验证与复审记录

- **提交**：`9a5e764`（实现）+ `7757e1d`（独立复审整改）
- **单元测试**：
  - `cargo test --manifest-path ash-core/Cargo.toml`：**418 passed, 0 failed**（+ 1 个集成测试 + 1 个 doctest，0 failed）
  - `cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib -- --test-threads=1`（针对 `9a5e764`）：**795 passed**，整改后 `plan104*`（12/12）与 `prompt::context::tests` 全数通过；既有 cwd 污染测试 `shell::tests::repl_script_runs_reset_state_between_runs` 在单独运行时 **1 passed, 0 failed**（1.38s）。
  - `cargo test --manifest-path ash/Cargo.toml -p ash --lib`：**156 passed**（注：既有毫秒碰撞 flake `tail_cmd::tests::spill_writes_readable_unique_files` 复跑通过，总计 157/157；整改后 `plan104*` 全数通过）。
- **集成测试**：
  - `ace_repl`：**7 passed, 0 failed**（29.39s）
  - `ace_reuse`：**2 passed, 0 failed**（3.19s）
  - `ace_script`：**27 passed, 0 failed**（整改复跑 8.49s）
  - `command_result`：**4 passed, 0 failed**（整改复跑 2.41s）
  - `completion_runtime`：**2 passed, 0 failed**（0.01s）
  - `phase3d_explore_and_prompt`：**3 passed, 0 failed**（0.01s）
- **独立复审**：`Plan 104 Reviewer`（`research` 子代理）
  - 初审（`9a5e764`）：`NEEDS_FIX`，提出 4 项阻断（Unix `kill` PID > `i32::MAX` 溢出为 `-1`、`time $(...)` 双重求值、`eval`/`exec`/`read`/`time`/`true`/`false` 策略与审计绕过及 Windows `kill -0` 误杀、异步 Git 刷新 lost-wakeup `SeqCst` 与锁顺序）及若干次要优化。
  - 整改（`7757e1d`）后复审：**`PASS`**（所有阻断与关键次要项全部闭环，无新增回归；遗留一条非阻断小建议：锁定 `AutoScript` 模式下 `time = 1` 变量赋值可能命中顶层 `time` 拦截，后续可顺手加锁模式判断）。
