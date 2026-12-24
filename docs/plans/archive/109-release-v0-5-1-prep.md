---
plan_id: PLAN-109
status: archived
feature_name: v0.5.1 里程碑发版准备（版本统一与 Release Notes）
author: [agent]
created_at: 2026-12-24T22:35:00+08:00
updated_at: 2026-12-24T22:45:00+08:00
design_doc: designs/043-daily-driver-shell-hardening.md
---

# PLAN-109 — `v0.5.1` 里程碑发版准备（版本统一与 Release Notes）

## 1. 目标

按用户确认将三个 workspace crate（`ash-core`、`auto-shell`、`ash`）统一升至 `0.5.1`，消除代码/横幅/测试中硬编码的 `0.1.0`（改读 `env!("CARGO_PKG_VERSION")`），同步更新 `packaging/scoop/ash.json` 与 `Cargo.lock`，并起草 `docs/release_notes/v0.5.1.md`（不执行 `git tag` / `git push`）。

## 2. 任务清单

- [x] **T-01**：统一 `ash-core`/`auto-shell`/`ash` `Cargo.toml` 版本为 `0.5.1`；将 `main.rs`、`builtin.rs`、`version.rs`、`ace_repl.rs`、`ace_repl_linux.rs` 中的 `v0.1.0` 替换为 `env!("CARGO_PKG_VERSION")`；增强 `docs_smoke.rs` `--version` 断言；更新 `packaging/scoop/ash.json` 至 `0.5.1`。
- [x] **T-02**：起草 `docs/release_notes/v0.5.1.md`（覆盖 PLAN-103~108 核心亮点、性能实测、三平台发布产物、姊妹仓同步基线与已知注意事项）。
- [x] **T-03**：根 workspace 编译检查（更新 `Cargo.lock`、0 warnings）、相关单测/集成测试验证、Scoop JSON 解析校验及 `v0\.1\.0` 零残留检查。
- [x] **T-04**：独立复审、归档合并与 worktree 清理。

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

- **提交**：`dcf638b8496ce884015f0e5073a2e93b3573c5d4`（版本统一 + Release Notes）+ `faf7f21c68700599b0b00316770c53a771cc37e9`（复审措辞修正）
- **验证结果（`$env:RUSTC_WRAPPER=""`）**：
  - `git grep -n "v0\.1\.0" -- "ash/" "ash-core/" "packaging/"`：**0 匹配**
  - `git grep -n "0\.1\.0" -- "ash-core/Cargo.toml" "ash/auto-shell/Cargo.toml" "ash/ash/Cargo.toml" "packaging/"`：**0 匹配**
  - `packaging/scoop/ash.json`：PowerShell `ConvertFrom-Json` 校验通过（`version: 0.5.1`, URL 指向 `v0.5.1`）
  - `cargo check --workspace --tests`：**0 warnings, exit 0**（`Cargo.lock` 仅更新 `ash-core`/`auto-shell`/`ash` 至 `0.5.1`）
  - `ash-core --lib`：**423 passed, 0 failed**
  - `auto-shell --lib -- version:: builtin::`：**13 passed, 0 failed**
  - `ash --lib`：**159 passed, 0 failed**
  - `ace_repl`：**7/7**（横幅确认 `AutoShell v0.5.1`）
  - `command_result`：**4/4**
  - `docs_smoke`：**3/3**（`--version` 确认包含 `0.5.1`）
- **独立复审结论（`Plan 109 Reviewer`）**：首轮 `NEEDS_FIX`（检出 `v0.5.1.md` 3 处措辞：`1,474`→`1,494`、移除 `cd -` 归属、`macos-x86_64` 交叉构建说明）→ 修复（`faf7f21`）→ 复核 **`PASS`**（AC-01~AC-04 全部通过；非阻断 follow-up：`ash/auto-shell/src/plugin/loader.rs:394` 过时注释）。
- **未执行动作（按约定留待用户确认）**：未创建 `git tag`、未执行 `git push`。
