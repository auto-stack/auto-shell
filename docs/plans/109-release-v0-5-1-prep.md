---
plan_id: PLAN-109
status: in_progress
feature_name: v0.5.1 里程碑发版准备（版本统一与 Release Notes）
author: [agent]
created_at: 2026-12-24T22:35:00+08:00
updated_at: 2026-12-24T22:35:00+08:00
design_doc: designs/043-daily-driver-shell-hardening.md
---

# PLAN-109 — `v0.5.1` 里程碑发版准备（版本统一与 Release Notes）

## 1. 目标

按用户确认将三个 workspace crate（`ash-core`、`auto-shell`、`ash`）统一升至 `0.5.1`，消除代码/横幅/测试中硬编码的 `0.1.0`（改读 `env!("CARGO_PKG_VERSION")`），同步更新 `packaging/scoop/ash.json` 与 `Cargo.lock`，并起草 `docs/release_notes/v0.5.1.md`（不执行 `git tag` / `git push`）。

## 2. 任务清单

- [ ] **T-01**：统一 `ash-core`/`auto-shell`/`ash` `Cargo.toml` 版本为 `0.5.1`；将 `main.rs`、`builtin.rs`、`version.rs`、`ace_repl.rs`、`ace_repl_linux.rs` 中的 `v0.1.0` 替换为 `env!("CARGO_PKG_VERSION")`；增强 `docs_smoke.rs` `--version` 断言；更新 `packaging/scoop/ash.json` 至 `0.5.1`。
- [ ] **T-02**：起草 `docs/release_notes/v0.5.1.md`（覆盖 PLAN-103~108 核心亮点、性能实测、三平台发布产物、姊妹仓同步基线与已知注意事项）。
- [ ] **T-03**：根 workspace 编译检查（更新 `Cargo.lock`、0 warnings）、相关单测/集成测试验证、Scoop JSON 解析校验及 `v0\.1\.0` 零残留检查。
- [ ] **T-04**：独立复审、归档合并与 worktree 清理。

## 3. 验收标准

- **AC-01**：`ash-core`、`auto-shell`、`ash` 三个 `Cargo.toml` 均为 `version = "0.5.1"` 且根 `Cargo.lock` 已同步；`git grep -n "v0\.1\.0" -- "ash/" "ash-core/" "packaging/"` 返回 **0 匹配**。
- **AC-02**：`ash --version`、`ash --help`、欢迎横幅、`help`、`version` 命令均动态输出 `env!("CARGO_PKG_VERSION")`（`0.5.1`）；`packaging/scoop/ash.json` 可被 `ConvertFrom-Json` 正常解析且版本/URL 指向 `0.5.1`。
- **AC-03**：`docs/release_notes/v0.5.1.md` 内容与已合并的 PLAN-103~108 实测事实一致，且未触碰 `main` 上的本地未提交文件。
- **AC-04**：`cargo check --workspace --tests`（0 warnings）、`ash-core --lib`、`auto-shell --lib version:: builtin::`、`ash --lib`、`docs_smoke`、`ace_repl`、`command_result` 全部通过；独立复审 `PASS`。

## 4. 验证命令

```pwsh
$env:RUSTC_WRAPPER=""
cargo check --workspace --tests --message-format=short
cargo test -p ash-core --lib
cargo test -p auto-shell --lib version:: builtin::
cargo test -p ash --lib
cargo test -p ash --test docs_smoke --test ace_repl --test command_result
```

## 5. 实测验证与复审记录

（待执行）
