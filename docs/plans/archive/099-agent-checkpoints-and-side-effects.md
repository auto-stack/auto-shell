# PLAN-099: Phase 4A / 方向二 —— 事务检查点（`checkpoint create/list/diff/restore/drop`）与 Envelope v2 `side_effects` 追踪

- **状态**: 已完成并归档 (2026-12-05)
- **分支**: `plan-099`
- **工作区**: `.worktrees/plan-099`
- **最终测试结果**:
  - `ash-core --lib`: 411 passed; 0 failed
  - `auto-shell` (`phase4a_checkpoints_and_side_effects` 5/5, `phase1b_agent_jobs_and_hygiene` 5/5, `phase1a_agent_runtime` 6/6, `phase0a_hardening` 3/3, `phase0b_streaming_and_sandbox` 3/3, `phase3a_engine` 6/6, `phase3b_shell` 4/4, `phase3c_closures_and_types` 6/6, `phase3d_job_control` 2/2): 40 passed; 0 failed
  - `ash` (`phase1a_agent_cli_mcp` 4/4, `phase3d_explore_and_prompt` 3/3, `ace_script` 27/27, `command_result` 4/4): 38 passed; 0 failed
  - 独立复审 (`Independent Plan Reviewer`): **PASS**（零 Critical/High/Medium 阻塞项）
- **目标**: 落地设计 042 方向二（翼 B：AI Agent 确定性执行引擎）能力 9（事务性 Shell）：
  1. **Envelope v2 `SideEffects` (`ash/auto-shell/src/agent/envelope.rs`)**：
     - 新增 `SideEffects { created, modified, deleted }` 及 `#[serde(skip_serializing_if = "Option::is_none")] pub side_effects: Option<SideEffects>`。
  2. **双后端事务检查点引擎 (`ash/auto-shell/src/agent/checkpoint.rs`)**：
     - **Git 零污染快照 (`GitTree`)**：当目标根目录为 Git 仓库顶层时，使用临时 `GIT_INDEX_FILE` 执行 `git add -A` + `git write-tree`，不污染用户真实的 `.git/index` 与 `git status`；通过 `git diff --name-status` 计算变更，并通过临时索引 `git read-tree` + `git checkout-index -a -f` 以及精确删除新增文件完成零污染回滚。
     - **非 Git 目录快照 (`DirCopy`)**：对非 Git 目录或子目录将文件安全复制至检查点存储区并记录 SHA-256 清单，支持 `diff` 与 `restore`（含文件数量与字节上限保护）。
     - **安全与策略强制**：严格校验 `checkpoint_id`（`[A-Za-z0-9_-]`，防路径穿越）；`restore` 前强制检查 `SecurityPolicy`（`read_only`、`dry_run`、`sandbox_dir`、`writable_roots`），拒绝越界恢复。
     - **轻量目录指纹快照 (`DirectorySnapshot`)**：为 `ash agent run --track-side-effects` / MCP `ash_run(track_side_effects: true)` 在执行前后轻量对比 `cwd`，自动填充 Envelope v2 `side_effects`。
  3. **CLI 与 MCP 接入 (`mod.rs`, `mcp.rs`)**：
     - `ash agent checkpoint <create|list|diff|restore|drop>` 与 `ash agent run --track-side-effects`。
     - MCP 工具 `ash_checkpoint_create`、`ash_checkpoint_list`、`ash_checkpoint_diff`、`ash_checkpoint_restore`、`ash_checkpoint_drop` 及 `ash/checkpoint_*` JSON-RPC 别名。
     - 补齐非数值 CLI flags（`--format`/`--grep`/`--spill-dir`/`--pass-env`）缺失值时严格返回退出码 `2`。
  4. **测试与 CI 闭环**：
     - 新增 `ash/auto-shell/tests/phase4a_checkpoints_and_side_effects.rs` 与 `ash/ash/tests/phase1a_agent_cli_mcp.rs` 的 CLI checkpoint 端到端测试，并将 `phase4a_checkpoints_and_side_effects` 纳入 `.github/workflows/ci.yml`。

## 验收标准
1. `ash-core`、`auto-shell`、`ash` 零新增 Cargo 依赖。
2. Git 仓库下 `checkpoint create / diff / restore` 不污染真实 `.git/index`（`git diff --cached` 保持不变），且能完整还原新增/修改/删除的文件。
3. 非 Git 目录下 `checkpoint create / list / diff / restore / drop` 完整可用，且 `restore` 受 `SecurityPolicy` 强制约束并防御 `checkpoint_id` 路径穿越。
4. `ash agent run --track-side-effects` 与 MCP `ash_run(track_side_effects: true)` 准确返回 `side_effects: { created, modified, deleted }`。
5. `phase4a_checkpoints_and_side_effects` 及既有全量测试全绿，新增代码零编译警告。
