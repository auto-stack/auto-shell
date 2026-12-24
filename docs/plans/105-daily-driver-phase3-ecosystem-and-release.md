---
plan_id: PLAN-105
status: in_progress
feature_name: 多监听器 Hook、生态桥接（venv/conda/zoxide/direnv/starship）、冷启动基准与三平台发布（Stage 3）
author: [agent]
created_at: 2026-12-24T18:50:00+08:00
updated_at: 2026-12-24T18:50:00+08:00
design_doc: designs/043-daily-driver-shell-hardening.md
---

# PLAN-105 — 生态整合、冷启动基准与发布打磨（设计 043 Stage 3）

## 1. 目标

落实 [设计 043](../../designs/043-daily-driver-shell-hardening.md) Stage 3：升级多监听者 `hook` 系统，提供可逆 Python `venv`/`conda` 环境覆盖层、`zoxide`/`direnv`/`starship` 生态桥接，完成冷启动优化与基准测试脚本，并升级三平台预编译发布流水线。

## 2. 任务清单

- [ ] **T-01**：多监听器 `hook` 引擎（`AutoFn` / `ShellCmd` / `BuiltinBridge`、`add`/`remove`/`rm`/`clear`/`list`、重入保护与 `$?` 保留）+ 顺手修复 Plan 104 遗留的锁定 `AutoScript` 下 `time = 1` 守卫
- [ ] **T-02**：生态桥接 — `OverlaySpec.env_unset` 可逆取消、`overlay venv` / `overlay conda` 与 Prompt `VenvModule`、`[integrations]` 配置、`bridge`/`z`/`zi`、`direnv export json` 纯 Rust 解析（无 shell eval）、`starship` 外部 Prompt 桥接（500ms 超时 + 原生回退）
- [ ] **T-03**：冷启动优化与三平台发布 — 非交互路径延迟 `code_highlight::warmup()`、`scripts/bench-startup.ps1` 与 `scripts/bench-startup.sh` 基准脚本、升级 `.github/workflows/release.yml` 五目标矩阵（Linux x86_64/arm64、macOS arm64/x86_64、Windows x86_64）含 `skills/` 打包与 `SHA256SUMS.txt`
- [ ] **T-04**：全量测试验证、Windows release 冷启动实测、独立复审、归档合并与 worktree 清理

## 3. 验收标准

- **AC-01**：同一事件支持按序注册多个 `hook` 监听器，重复注册幂等，`remove`/`rm`/`clear` 精准生效，`ShellCmd` 接收 `ASH_HOOK_EVENT`/`ASH_HOOK_ARG1`/`ASH_HOOK_ARG2`，具备重入保护且不破坏 `$?`；锁定 `AutoScript` 模式下 `time = 1` 不被顶层 `time` 拦截。
- **AC-02**：`OverlayManager` 支持 `env_unset` 并在 `hide_overlay` 时完整恢复；`overlay venv`/`overlay conda` 支持激活与 `deactivate` 回滚且 Prompt 显示环境徽章；`bridge`/`z`/`zi`/`direnv` 受 `SecurityPolicy` 约束，`direnv` 仅走 JSON 解析并有 2s 超时；`starship` 有 500ms 超时并在缺失或超时时回退原生 Prompt。
- **AC-03**：`code_highlight::warmup()` 仅在交互 `Repl` 启动时执行且幂等；提供跨平台启动基准脚本并记录 Windows release 实测数据；`release.yml` 覆盖 Linux/macOS/Windows（含 ARM64）并生成校验和。
- **AC-04**：`ash-core`、`auto-shell`、`ash --lib` 及集成测试 `ace_script`/`command_result`/`ace_reuse`/`completion_runtime`/`phase3d_explore_and_prompt`/`ace_repl` 全部通过（如遇上游预存问题需注明实测基线），独立复审 PASS。

## 4. 验证命令

```pwsh
cargo test --manifest-path ash-core/Cargo.toml
cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib -- --test-threads=1
cargo test --manifest-path ash/Cargo.toml -p ash --lib
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script --test command_result --test ace_reuse --test completion_runtime --test phase3d_explore_and_prompt --test ace_repl
cargo build --release --manifest-path ash/Cargo.toml -p ash
pwsh -NoProfile -File scripts/bench-startup.ps1 -AshBin ash/target/release/ash.exe
```

## 5. 实测验证与复审记录

（待执行）
