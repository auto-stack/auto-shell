# PLAN-114：设计 044 Phase 4 — `complete` 增强、`stat` 时间戳、`lock`、`env-get` 与 `fp-provision-policy.ash`

- **状态**：已完成（completed）
- **关联设计**：[Design 044](../../designs/044-ash-script-migration-and-runtime-ergonomics.md)
- **分支 / Worktree**：`plan-114` / `D:\autostack\auto-shell-plan-114`

## 1. 目标

零新增依赖补齐 `ash` 运维脚本剩余高频原语（`complete` `ok`/`--cwd`/策略门、`stat` unix 秒时间戳、`lock` 作用域建议性文件锁、`env-get` 动态环境变量查询），消除 `check-app-submodules.ash` 的重复 `git` 调用，并迁移跨平台策略供给脚本 `scripts/fp-provision-policy.ash`。

## 2. 执行清单

- [x] **Step 2**：创建兄弟 worktree `D:\autostack\auto-shell-plan-114`，更新 Design 044 与 `NEXT.md`
- [x] **Step 3**：实现 `complete` 增强、`stat` 时间戳与路径解析、`ScriptLockManager` + `lock`（加入 `WRITE_COMMANDS`）、`env-get`、`from_json` UTF-8 BOM 剥离及单元测试
- [x] **Step 4**：重构 `scripts/check-app-submodules.ash` 为单次 `complete` 调用；迁移 `scripts/fp-provision-policy.ash`；补充 AV 集成测试
- [x] **Step 5**：运行测试矩阵与实时 CLI 验证；独立复审首轮 `NEEDS_FIX` 全部修复后复审 **`PASS`**；归档并合并回 `main`、清理 worktree

## 3. 验收标准

1. `complete` 返回 `{stdout, stderr, exit_code, ok}`，支持前置 `--cwd <dir>` 和 `--`，并在执行外部命令前校验 `SecurityPolicy`（`--no-exec` / `--dry-run` 具名拦截）。
2. `stat` 走 `resolve_path` / `resolve_path_no_follow` 并附加 `modified_epoch` / `created_epoch`（`i64` 秒或 `Nil`）。
3. `lock acquire <path> [--timeout <ms>]` / `release <id_or_path>` / `list` 使用 std `File::try_lock`，加入 `WRITE_COMMANDS`，在 `with_script_scope` 中于 `trap-exit` 钩子之后自动释放。
4. `env-get <name> [default] [--has]` 支持动态环境变量查询、默认值回退与存在性判断。
5. `scripts/check-app-submodules.ash` 每个 git 检查仅调用一次 `complete`，`--self-test` 与 `--os-root D:/autostack/auto-os` 均 EXIT 0。
6. `scripts/fp-provision-policy.ash --self-test` 端到端通过（验证加锁与锁争用、64-hex CSPRNG 凭据幂等保持、默认脱敏 12-hex 指纹、`--reveal-cred`、`ASH_FP_POLICY_JSON` 写后清理、UTF-8 BOM 输入兼容与无 BOM 原子写入、保留无关 `other-svc` 条目）。
7. `ash-core`、`auto-shell`、`ace_script` 测试全绿，独立复审 `PASS`，无新增编译警告与无新增 `Cargo.lock` 依赖。

## 4. 验证记录

- `cargo test -p ash-core --lib`: **423 passed, 0 failed**
- `cargo test -p auto-shell --lib`: **813 passed, 0 failed** + `from_json` UTF-8 BOM 单测通过（零 `Cargo.lock` 变更）
- `cargo test -p ash --test ace_script`: **39 passed, 0 failed**（含 `plan113` 2/2 与 `plan114` 2/2，覆盖 BOM 输入 + 无关 `other-svc` 保留 + 无 BOM 输出 + 锁争用）
- 实时 CLI 验证：`fp-provision-policy.ash --self-test`（EXIT 0，`cred_fp=cfdcef8ed278`）、`check-app-submodules.ash --self-test`（EXIT 0，`clean=0 wiped=10`）、`check-app-submodules.ash --os-root D:/autostack/auto-os`（EXIT 0，`manifest_repo_entries=29 missing_pac_at=0`）
- 独立复审（`Plan 114 Reviewer`）：首轮 `NEEDS_FIX`（BOM 剥离/覆盖、保留无关条目、`unset ASH_FP_POLICY_JSON`、64-hex/BOOK_ID 校验、`complete` fallback、`normalize_display_path` 复用、`lock_release` 裁剪）全部修复后复审 **`PASS`**
