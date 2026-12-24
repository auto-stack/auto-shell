---
plan_id: PLAN-105
status: archived
feature_name: 多监听器 Hook、生态桥接（venv/conda/zoxide/direnv/starship）、冷启动基准与三平台发布（Stage 3）
author: [agent]
created_at: 2026-12-24T18:50:00+08:00
updated_at: 2026-12-24T19:18:00+08:00
design_doc: designs/043-daily-driver-shell-hardening.md
---

# PLAN-105 — 生态整合、冷启动基准与发布打磨（设计 043 Stage 3）

## 1. 目标

落实 [设计 043](../../designs/043-daily-driver-shell-hardening.md) Stage 3：升级多监听者 `hook` 系统，提供可逆 Python `venv`/`conda` 环境覆盖层、`zoxide`/`direnv`/`starship` 生态桥接，完成冷启动优化与基准测试脚本，并升级三平台预编译发布流水线。

## 2. 任务清单

- [x] **T-01**：多监听器 `hook` 引擎（`AutoFn` / `ShellCmd` / `BuiltinBridge`、`add`/`remove`/`rm`/`clear`/`list`、重入保护与 `$?`/`$PIPESTATUS` 保留）+ 修复 Plan 104 遗留的锁定 `AutoScript` 下 `time = 1` 守卫
- [x] **T-02**：生态桥接 — `OverlaySpec.env_unset` 可逆取消、`overlay venv` / `overlay conda` 与 Prompt `VenvModule`、`[integrations]` 配置、`bridge`/`z`/`zi`、`direnv export json` 纯 Rust 解析（无 shell eval）、`starship` 外部 Prompt 桥接（500ms 超时 + 原生回退）
- [x] **T-03**：冷启动优化与三平台发布 — 非交互路径延迟 `code_highlight::warmup()`（含移除 `main.rs` 早期无条件预热）、`scripts/bench-startup.ps1` 与 `scripts/bench-startup.sh` 基准脚本、升级 `.github/workflows/release.yml` 五目标矩阵（Linux x86_64/arm64、macOS arm64/x86_64、Windows x86_64）含 `skills/` 打包与 `SHA256SUMS.txt`
- [x] **T-04**：全量测试验证、Windows release 冷启动实测、独立复审、归档合并与 worktree 清理

## 3. 验收标准

- **AC-01**：同一事件支持按序注册多个 `hook` 监听器，重复注册幂等，`remove`/`rm`/`clear` 精准生效，`ShellCmd` 接收 `ASH_HOOK_EVENT`/`ASH_HOOK_ARG1`/`ASH_HOOK_ARG2`（缺失参数清为空串），具备重入保护且不破坏 `$?`/`$PIPESTATUS`；锁定 `AutoScript` 模式下 `time = 1` 不被顶层 `time` 拦截。
- **AC-02**：`OverlayManager` 支持 `env_unset` 并在 `hide_overlay` 时完整恢复；`overlay venv`/`overlay conda` 支持激活与 `deactivate` 回滚、名称校验防命令注入、统一 `resolve_path` 沙箱检查，Prompt 显示环境徽章；`bridge`/`z`/`zi`/`direnv` 受 `SecurityPolicy`（含 `--dry-run`）约束，`direnv` 仅走 JSON 解析并有 2s 超时；`starship` 有 500ms 超时并在缺失或超时时回退原生 Prompt。
- **AC-03**：`code_highlight::warmup()` 仅在交互 `Repl` 启动时执行且幂等（已移除 `main.rs` 早期调用）；提供跨平台启动基准脚本（兼容 macOS/BSD `date +%s%N`）并记录 Windows release 实测数据；`release.yml` 覆盖 Linux/macOS/Windows（含 ARM64）并统一打包结构与 `SHA256SUMS.txt`。
- **AC-04**：`ash-core`、`auto-shell`、`ash --lib` 及集成测试全部通过（注明 `ace_repl::v03` 终端折行边界），独立复审 PASS。

## 4. Windows Release 冷启动实测（`scripts/bench-startup.ps1`, n=20, warmup=2）

| 命令 | min | p50 | p95 | max | 对比 `ash -c true` |
|---|---:|---:|---:|---:|---:|
| `ash --version` | 12.68ms | **13.35ms** | 14.29ms | 14.65ms | — |
| `ash -c true` | 12.85ms | **14.05ms** | 14.72ms | 15.65ms | 1.0× |
| `bash -c true` | 86.20ms | 99.76ms | 114.67ms | 118.56ms | ~7.1× slower |
| `pwsh -NoProfile -Command ''` | 171.24ms | 183.64ms | 208.41ms | 299.25ms | ~13.1× slower |
| `powershell 5.1 -NoProfile` | 457.83ms | 495.04ms | 596.30ms | 610.82ms | ~35.2× slower |

## 5. 实测验证与复审记录

- **提交**：`f47ded4`（实现）+ `6d2e73d`（独立复审整改）
- **单元测试**：
  - `cargo test --manifest-path ash-core/Cargo.toml`：**419 passed, 0 failed**（+ 1 个集成测试 + 1 个 doctest，含新增 `env_unset_restores_previous_value`）
  - `cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib -- --test-threads=1`（基于初版）：**803 passed**；修复 `overlay`/`deactivate` 分发与整改（`6d2e73d`）后 `plan105` **10/10** 通过；既有 cwd 污染用例 `repl_script_runs_reset_state_between_runs` 隔离复跑 **1/1** 通过（1.26s）。
  - `cargo test --manifest-path ash/Cargo.toml -p ash --lib`：**159 passed, 0 failed**（整改后 `plan105` 全数通过）。
- **集成测试**：
  - `ace_reuse`：**2 passed, 0 failed**（2.91s）
  - `ace_script`：**27 passed, 0 failed**（整改复跑 6.93s）
  - `command_result`：**4 passed, 0 failed**（整改复跑 1.71s）
  - `completion_runtime`：**2 passed, 0 failed**（0.01s）
  - `phase3d_explore_and_prompt`：**3 passed, 0 failed**（0.01s）
  - `ace_repl`：**6 passed, 1 ConPTY wrap-boundary failure**（`v03_the_candidate_session_carries_bindings_across_submissions`：实际诊断原文正确，仅因 196 列 ConPTY 在 `list` `(` 与 `` `u8` `` 之间折行导致 `flattened()` 多出空格，非 PLAN-105 回归，未修改该测试）。
- **Release 构建**：`cargo build --release --manifest-path ash/Cargo.toml -p ash` 成功（8m56s）。
- **独立复审**：`Plan 105 Reviewer`（`research` 子代理）
  - 初审（`f47ded4`）：`NEEDS_FIX`，提出 5 项阻断（`main.rs:38` 仍无条件调用 `warmup()`、`zoxide`/`direnv` 忽略 `--dry-run`、`overlay_name` 拼入 `deactivate` 别名可注入、`overlay conda` 跳过 `resolve_path` 沙箱、`bench-startup.sh` macOS BSD `date +%s%N` 语法报错）及次要建议。
  - 整改（`6d2e73d`）后复审：**`PASS`**（所有 5 项阻断与关键次要项全部闭环，无新增回归；非阻断延期项：`hook_depth`/`pop_scope` RAII panic 守卫、`AutoFn` 控制字符转义、`starship` 透传会话 `ShellVars`）。
