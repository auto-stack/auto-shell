---
plan_id: PLAN-106
status: in_progress
feature_name: CLI 工程收口：零编译告警、消除全部测试 Flake、Hook/Starship/Policy 加固与包管理器清单
author: [agent]
created_at: 2026-12-24T19:45:00+08:00
updated_at: 2026-12-24T19:45:00+08:00
design_doc: designs/042-next-stage-shell-and-agent-runtime.md
---

# PLAN-106 — CLI 工程收口：零编译告警、消除测试 Flake、安全加固与包管理器清单

## 1. 目标

在设计 043 三阶段收官后，彻底清理 `ash-core` / `auto-shell` / `ash` 三个 crate 的存量编译告警至 **0 warning**，消除全部 3 个已知测试不稳定点，闭环 PLAN-105 复审留下的非阻断加固项，并补齐 Homebrew / Scoop 发布清单模板。

## 2. 任务清单

- [ ] **T-01**：清理 `ash-core`（3 条）、`auto-shell`（~87 条）、`ash`（3 条）全部编译告警，达到三 crate `--tests` 零警告
- [ ] **T-02**：消除 3 个已知测试 flake：`repl_script_runs_reset_state_between_runs` cwd 污染、`spill_writes_readable_unique_files` 毫秒碰撞、`ace_repl::v03` ConPTY 折行边界
- [ ] **T-03**：PLAN-105 复审加固 — `fire_hook` panic 安全 RAII / `catch_unwind` + `AutoFn` 标识符校验与控制字符转义、Starship 外部 Prompt 透传会话 `ProcessEnv`、`Repl::with_options` 启动期无条件提前 `set_policy`
- [ ] **T-04**：补齐包管理器清单模板 `packaging/homebrew/ash.rb` 与 `packaging/scoop/ash.json`（对齐 `release.yml` 五目标资产名与 `SHA256SUMS.txt`）
- [ ] **T-05**：全量测试验证（全绿 + 零告警）、独立复审、归档合并与 worktree 清理

## 3. 验收标准

- **AC-01**：`cargo check --tests` 对 `ash-core`、`auto-shell`、`ash` 均输出 **0 warnings**（不含上游 `auto-lang`/`auto-ai`）。
- **AC-02**：`ash-core`、`auto-shell --lib -- --test-threads=1`、`ash --lib`、`ace_repl`（7/7）及全部 5 个集成测试套件 **100% 通过、0 failed、0 flake**。
- **AC-03**：`fire_hook` 在 listener panic 时正确恢复 `hook_depth`/`last_exit_code`/`last_pipestatus`/`vars` 作用域并继续 unwind；`AutoFn` 校验函数名并转义 `\`, `"`, `\n`, `\r`, `\t`；`AshPrompt` 透传会话 `ProcessEnv` 至 `starship`；`Repl::with_options` 在 `.ashrc` 与插件加载前统一调用 `set_policy`。
- **AC-04**：`packaging/homebrew/ash.rb` 与 `packaging/scoop/ash.json` 与 `.github/workflows/release.yml` 产物名、目录结构与校验和完全一致，Scoop JSON 可正常解析。
- **AC-05**：独立复审 PASS。

## 4. 验证命令

```pwsh
$env:RUSTC_WRAPPER=""
cargo check --manifest-path ash-core/Cargo.toml --tests
cargo check --manifest-path ash/Cargo.toml -p auto-shell -p ash --tests
cargo test --manifest-path ash-core/Cargo.toml
cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib -- --test-threads=1
cargo test --manifest-path ash/Cargo.toml -p ash --lib
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script --test command_result --test ace_reuse --test completion_runtime --test phase3d_explore_and_prompt --test ace_repl
```

## 5. 实测验证与复审记录

（待执行）
