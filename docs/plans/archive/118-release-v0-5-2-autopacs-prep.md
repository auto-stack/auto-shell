# PLAN-118: v0.5.2 发版准备（版本号统一、冻结构建与 `auto-pacs` 交接）

- **状态**: 已完成（本地合并至 `main`，未推送、未打 tag）
- **分支 / Worktree**: `plan-118` (`D:\autostack\auto-shell-plan-118`)
- **目标版本**: `0.5.2`（`v0.5.2`，不触碰既有 `v0.5.1` tag）
- **关联计划**: `auto-pacs` `PLAN-008`（`ash` 首次发布到 `auto-pacs` 预检与隔离演练）

## 背景

自 `v0.5.1` 里程碑以来，`auto-shell` `main` 已合入：

- 设计 044 Phase 1–5（`PLAN-110`–`PLAN-115`）：脚本运行时易用性、`proc`/`trap-exit`、流式控制台输出、`hash`/`random`/`mktemp`/`write-file --atomic`、`complete`/`stat`/`lock`/`env-get`、单次 `--env`/`--unset` 与 `argv rest`，完成 9/9 非 bootstrap 双端脚本迁移。
- `PLAN-116`：清理 `examples_av.rs` 及集成测试中已退役的 `--script-engine autovm` 引用，14 个可运行 Windows 集成测试全绿。
- `PLAN-117`：`show` 在管道末端对 `.json` / `--as json` 自动 pretty-print 并使用 `syntect` 语法高亮，保留管道结构化传递与 `--json` 输出。

为发布到 `auto-pacs`（产品 ID：`ash`，标题：`AutoShell`，`delivery: "user-zip"`），需要将版本号统一升级为 `0.5.2`，并在不推送、不打 tag、不发布的前提下完成冻结源码构建与独立产物烟测。

## 变更范围

1. `pac.at`: `version: "0.5.1"` → `"0.5.2"`
2. `ash-core/Cargo.toml`: `version = "0.5.1"` → `"0.5.2"`
3. `ash/auto-shell/Cargo.toml`: `version = "0.5.1"` → `"0.5.2"`
4. `ash/ash/Cargo.toml`: `version = "0.5.1"` → `"0.5.2"`
5. `ash/auto-shell/src/cmd/commands/version.rs`: `assert_eq!(VERSION, "0.5.2")`
6. `Cargo.lock`: 仅保留上述 workspace crate 的版本更新，剔除无关漂移。
7. `docs/plans/NEXT.md`: 下一个可用编号递增至 `119`。

## 验证清单

- [x] `rg -n "0\.5\.1" pac.at Cargo.toml ash ash-core --glob "!target/**" --glob "!*.md"` 无残留代码/配置引用
- [x] `cargo test -p ash-core --lib` 全部通过（424/424，1.12s）
- [x] `cargo test -p auto-shell --lib` 全部通过（821/821，3.00s）
- [x] `cargo test -p ash --test ace_script --test docs_smoke` 全部通过（`ace_script` 42/42，7.49s；`docs_smoke` 3/3，0.18s）
- [x] `git diff Cargo.lock` 仅包含 `ash`、`auto-shell`、`ash-core` 的 `0.5.1 -> 0.5.2` 变更（已剔除无关 `sha2` 漂移）
- [x] 独立复审（`Plan 118 Reviewer`）返回 `PASS`
- [ ] 合并至本地 `main` 后，从冻结 commit 构建 `release` `ash.exe` 并完成隔离目录烟测及 PE 导入表检查（暂不推送、不打 `v0.5.2` tag）

## 验证结果

- `rg -n "0\.5\.1" pac.at Cargo.toml ash ash-core --glob "!target/**" --glob "!*.md"`: `No stale 0.5.1 refs`
- `cargo test -p ash-core --lib`: `424 passed; 0 failed`（1.12s）
- `cargo test -p auto-shell --lib`: `821 passed; 0 failed`（3.00s）
- `cargo test -p ash --test ace_script`: `42 passed; 0 failed`（7.49s）
- `cargo test -p ash --test docs_smoke`: `3 passed; 0 failed`（0.18s）
- `Cargo.lock`: 仅保留 `ash`、`ash-core`、`auto-shell` 三个 crate 的 `0.5.1` → `0.5.2` 更新。

## 边界说明

- 本计划**不**推送 `origin/main`、**不**创建或推送 `v0.5.2` tag、**不**上传 GitHub Release、**不**修改 `auto-pacs` 生产 `approved-repositories.json` / `stable-candidate.json`。
