---
plan_id: PLAN-107
status: archived
feature_name: 根 Workspace 合并与文档命令 Smoke Check
author: [agent]
created_at: 2026-12-24T21:40:00+08:00
updated_at: 2026-12-24T21:50:00+08:00
design_doc: designs/042-next-stage-shell-and-agent-runtime.md
---

# PLAN-107 — 根 Workspace 合并与文档命令 Smoke Check

## 1. 目标

将分散的 `ash-core` 与 `ash/{auto-shell,ash}` 合并为单一根 Cargo workspace（统一 `Cargo.lock` 与 `target/`，保留 `ash-gui/ash-server` 独立 workspace），同步更新 CI/Release/基准脚本与过时安装/Agent 文档，并新增 `ash/ash/tests/docs_smoke.rs` 自动校验文档中所有 `ash` CLI 调用与技能命令清单的真实性。

## 2. 任务清单

- [x] **T-01**：新增根 `Cargo.toml`（members: `ash-core`、`ash/auto-shell`、`ash/ash`；exclude: `ash-gui/ash-server`），迁移 `ash/Cargo.lock` → 根 `Cargo.lock`，移除 `ash/Cargo.toml` 与 `ash/Cargo.lock`；同步更新 `.github/workflows/{ci,release}.yml`、`scripts/bench-startup.{ps1,sh}` 与 `scripts/build-linux.ps1`。
- [x] **T-02**：修复非脏文档中的过时内容（`docs/installation.md`、`docs/for-agents.md`、`docs/plugin-development.md`、`docs/specs/{command-result,script-runtime}.md`、`skills/ash-scripting/SKILL.md` 与 `history_store.rs` 注释），更新 `TODO.md` 中对应 P1 条目（不触碰用户本地未提交的 `README.md` / `docs/for-internal.md`）。
- [x] **T-03**：新增集成测试 `ash/ash/tests/docs_smoke.rs`（`docs_cli_invocations_match_real_cli`、`docs_documented_cli_commands_execute_cleanly`、`docs_skill_command_reference_exists_in_ash`），零编译警告。
- [x] **T-04**：根 workspace 全量检查与测试验证（`cargo check --workspace --tests` 零警告、`--no-default-features`、`ash-core`、`auto-shell --lib`、`ash --lib`、`docs_smoke` 及既有集成测试套件）。
- [x] **T-05**：独立复审、归档合并与 worktree 清理。

## 3. 验收标准

- **AC-01**：根 `Cargo.toml` 正确纳管 `ash-core`、`ash/auto-shell`、`ash/ash` 并排除 `ash-gui/ash-server`；`ash/Cargo.toml` 与 `ash/Cargo.lock` 已删除；`cargo check --workspace --tests` 与 `cargo check -p auto-shell --no-default-features` 均通过且三 crate **0 warnings**（不含上游 `auto-lang`/`auto-ai`）。
- **AC-02**：`.github/workflows/ci.yml`、`.github/workflows/release.yml`、`scripts/bench-startup.{ps1,sh}` 全部改为根 workspace / `target/` 路径；`ci.yml` 包含 `docs_smoke`。
- **AC-03**：`docs/installation.md` 与 `docs/for-agents.md` 修复过时路径/命令（`ash/ash`、`target/release`、`ash agent serve`、`read-output`、`checkpoint` 等），且不触碰用户本地脏文件。
- **AC-04**：`ash/ash/tests/docs_smoke.rs` 三项测试全部通过，能够拦截虚构子命令、非法 flag 及技能清单中的不存在命令。
- **AC-05**：独立复审 `PASS`。

## 4. 验证命令

```pwsh
$env:RUSTC_WRAPPER=""
cargo check --workspace --tests --message-format=short
cargo check -p auto-shell --no-default-features
cargo test -p ash-core
cargo test -p auto-shell --lib -- --test-threads=1
cargo test -p ash --lib
cargo test -p ash --test docs_smoke --test ace_script --test command_result --test ace_reuse --test completion_runtime --test phase3d_explore_and_prompt --test ace_repl
```

## 5. 实测验证与复审记录

- **提交**：`d36606c4099567debd15a448e8fd077d65312e80`（实现）+ `04961dcd61609d44d4cdaef5ba31c80c994940d9`（复审修复）
- **根 workspace 检查（`$env:RUSTC_WRAPPER=""`）**：
  - `cargo check --workspace --tests`：**0 warnings**（不含上游 `auto-lang`/`auto-ai`）
  - `cargo check -p auto-shell --no-default-features`：**0 warnings, exit 0**
  - `git grep` 确认非归档/非历史/非脏文件中已无 `ash/Cargo.toml`、`ash/Cargo.lock`、`ash/target` 残留
- **全量测试结果**：
  - `ash-core`：**419 passed, 0 failed**（+1 integration test +1 doctest）
  - `auto-shell --lib -- --test-threads=1`：**809 passed, 0 failed**
  - `ash --lib`：**159 passed, 0 failed**
  - `docs_smoke`：**3 passed, 0 failed**（复审修复后复跑 **3/3**, 0.23s, 0 warnings）
  - `ace_repl`：**7/7**、`ace_reuse`：**2/2**、`ace_script`：**27/27**、`command_result`：**4/4**、`completion_runtime`：**2/2**、`phase3d_explore_and_prompt`：**3/3**
- **独立复审结论（`Plan 107 Reviewer`）**：首轮 `NEEDS_FIX`（检出 `scripts/build-linux.ps1`、`docs/specs/{command-result,script-runtime}.md` 残留 `ash/Cargo.toml`，以及 `docs_smoke.rs` `--json` 与 `strip_global_agent_flags` 差异）→ 修复（`04961dc`）→ 复核 **`PASS`**（AC-01~AC-04 全部通过；非阻断 follow-up：`docs/for-agents.md` Envelope v1 示例更新、`tests/auto-parity/{README.md,run.py}`、`docs_smoke.rs` 按子命令收窄 flag 与 fence 语言过滤、`plugin list` 隔离配置目录、`main.rs --help` 补 `checkpoint`）。
