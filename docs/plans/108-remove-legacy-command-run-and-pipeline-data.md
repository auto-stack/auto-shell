---
plan_id: PLAN-108
status: in_progress
feature_name: 彻底清理遗留 Command::run / PipelineData / pipeline_convert 分支
author: [agent]
created_at: 2026-12-24T21:55:00+08:00
updated_at: 2026-12-24T21:55:00+08:00
design_doc: designs/042-next-stage-shell-and-agent-runtime.md
---

# PLAN-108 — 彻底清理遗留 `Command::run` / `PipelineData` / `pipeline_convert` 分支

## 1. 目标

在 PLAN-107 合并根 workspace 与 `docs_smoke` 之后，彻底拆除历史遗留的 `Command::run`、`PipelineData` 与 `pipeline_convert.rs`，将全部内置命令与前端（`less`/`more`/`explore`）迁移到原生 `AtomPipeline` / `run_atom`，并修复 PLAN-106 Minor #1（`shell/pipeline.rs:574` 管道末段为空或 `--dry-run` 时透传前段输出）。

## 2. 任务清单

- [ ] **T-01**：在 `ash-core/src/pipeline/atom_pipeline.rs` 补充 4 个无损辅助方法（`from_value`、`text_or_empty`、`into_structured_value`、`try_into_text`）及单元测试。
- [ ] **T-02**：从 36 个已原生实现 `run_atom` 的命令中移除冗余 `fn run(...)` 及未用导入。
- [ ] **T-03**：将其余 49 个命令及 `ash` 前端（`commands_explore.rs`、`commands_less.rs`）迁移为原生 `AtomPipeline`（保留原有 `AtomType`、错误消息与 `ExternalStream` 流式快路径）。
- [ ] **T-04**：移除 `Command::run`、`pipeline_data.rs`、`pipeline_convert.rs`；更新 `atom_pipeline.rs` / `phase0b_streaming_and_sandbox.rs` 测试与 `TODO.md`；修复 `shell/pipeline.rs:574` 并补充 `--dry-run` 回归单测。
- [ ] **T-05**：根 workspace 全量编译（零告警）与单元/集成测试验证。
- [ ] **T-06**：独立复审、归档合并与 worktree 清理。

## 3. 验收标准

- **AC-01**：`git grep -E "pipeline_convert|PipelineData" -- "ash/" "ash-core/"` 返回 **0 匹配**；`Command` trait 仅保留 `run_atom` 主契约。
- **AC-02**：所有迁移命令保持原有 `AtomType`、错误文本与流式行为（`cat`/`grep`/`wc`/`show`/`sort`/`split`/`paste`/`cut`/`fmt`/`less`/`explore`）。
- **AC-03**：`shell/pipeline.rs` 末段跳过（如 `echo hi | rm foo` 在 `--dry-run` 下）返回 `Ok(None)`，不泄漏前段输出，且有回归单测。
- **AC-04**：根 workspace `cargo check --workspace --tests` 与 `cargo check -p auto-shell --no-default-features` 均 **0 warnings**，全部单测与集成测试 100% 通过。
- **AC-05**：独立复审 `PASS`。

## 4. 验证命令

```pwsh
$env:RUSTC_WRAPPER=""
cargo check --workspace --tests --message-format=short
cargo check -p auto-shell --no-default-features
cargo test -p ash-core
cargo test -p auto-shell --lib -- --test-threads=1
cargo test -p auto-shell --test atom_pipeline --test format_commands --test phase0a_hardening --test phase0b_streaming_and_sandbox --test phase1a_agent_runtime --test phase1b_agent_jobs_and_hygiene --test phase3a_engine --test phase3b_shell --test phase3c_closures_and_types --test phase3d_job_control --test phase4a_checkpoints_and_side_effects --test phase4b_sandbox_and_atomic_tools
cargo test -p ash --lib
cargo test -p ash --test docs_smoke --test ace_script --test command_result --test ace_reuse --test completion_runtime --test phase3d_explore_and_prompt --test ace_repl
```

## 5. 实测验证与复审记录

（待执行）
