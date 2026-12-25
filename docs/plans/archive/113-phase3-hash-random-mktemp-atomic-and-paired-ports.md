# PLAN-113：设计 044 Phase 3 — 运维脚本原语（`hash` / `random` / `mktemp` / `write-file --atomic`）与双端脚本迁移

- **状态**：已完成（completed）
- **关联设计**：[Design 044](../../designs/044-ash-script-migration-and-runtime-ergonomics.md)
- **分支 / Worktree**：`plan-113` / `D:\autostack\auto-shell-plan-113`

## 1. 目标

补齐 `ash` 运维与构建脚本迁移所需的核心跨平台原语（`hash`、`random`、`mktemp`、`write-file --atomic`），并把两套真实 `.ps1`/`.sh` 成对脚本迁移为单份跨平台 `.ash` 脚本（`scripts/check-app-submodules.ash` 与 `auto-vscode/build-lsp.ash`）。

## 2. 执行清单

- [x] **Step 2**：创建兄弟 worktree `D:\autostack\auto-shell-plan-113`，更新 Design 044 与 `NEXT.md`
- [x] **Step 3**：新增 `sha2`/`getrandom`/`tempfile` 依赖；实现 `hash`、`random`、`mktemp`（加入 `WRITE_COMMANDS`）、`write-file --atomic` 与单元测试
- [x] **Step 4**：迁移 `scripts/check-app-submodules.ash` 与 `D:\autostack\auto-vscode\build-lsp.ash`，补充 AV 脚本集成测试
- [x] **Step 5**：运行测试矩阵与实时 CLI 验证；独立复审首轮 `NEEDS_FIX`（3 个实际缺陷 + 5 个小项）全部修复后复审 **`PASS`**；归档、合并回 `main`、清理 worktree 并提交 `auto-vscode/build-lsp.ash`

## 3. 验收标准

1. `hash sha256` 支持文件、`--text` 与管道输入，输出 64 位小写十六进制；未知算法、空无参数调用与 `--text <path>` 冲突均具名报错。
2. `random` 支持 `hex [bytes]`、`uuid`（RFC 4122 v4）与无偏差 `int <min> <max>`，基于 OS CSPRNG（`getrandom`）。
3. `mktemp` 支持 `-d`/`--dir`、`--prefix`、`--parent`，拦截前缀路径穿越，加入 `WRITE_COMMANDS` 受 `--read-only`/`--dry-run` 管控，返回无 `\\?\` 且 `/` 分隔路径。
4. `write-file --atomic` 使用同目录临时文件 + `sync_all()` + `persist()`（UTF-8 无 BOM），在 `--mkdir` 之前拒绝与 `--append` 同用，受 `SecurityPolicy` 管控。
5. `scripts/check-app-submodules.ash --self-test` 端到端通过（`clean=0 wiped=10`、`detector OK`）且 `trap-exit` 清理临时目录；`scripts/check-app-submodules.ash --os-root D:/autostack/auto-os`（`manifest_repo_entries=29 missing_pac_at=0`）与 `auto-vscode/build-lsp.ash --dry-run` 均 EXIT 0。
6. `ash-core`、`auto-shell`、`ash` 相关测试全绿，独立复审 `PASS`，新增/修改文件零编译警告。

## 4. 验证记录

- `cargo test -p ash-core --lib`: **423 passed, 0 failed**
- `cargo test -p auto-shell --lib`: **808 passed, 0 failed**（含 `hash`、`random`、`mktemp`、`write_file` 新增单元测试）
- `cargo test -p ash --test ace_script`: **37 passed, 0 failed**（含 `plan113_hash_random_mktemp_and_atomic_write_in_av_scripts` 与 `plan113_check_app_submodules_self_test`）
- `cargo test -p ash`（除 `examples_av` 外全部目标）: **160 + 7 + 2 + 4 + 2 + 3 = 178 passed, 0 failed**
  - 注：`examples_av` 失败 48/50 均因上游已退役 `--script-engine autovm`（`ash.engine/autovm-retired`），与 PLAN-113 无关
- 实时 CLI 验证：`check-app-submodules.ash --self-test`（EXIT 0，`clean=0 wiped=10`）、`check-app-submodules.ash --os-root D:/autostack/auto-os`（EXIT 0，`manifest_repo_entries=29 missing_pac_at=0`）、`auto-vscode/build-lsp.ash --dry-run`（EXIT 0）
- 独立复审（`Plan 113 Reviewer`）：首轮 `NEEDS_FIX`（8 项：`.cargo/config.toml` cwd、`complete` `exit_code` 检查、`--mkdir` 顺序、死分支 `span == 0`、`to_hex` 复用、`--text`+`<path>` 冲突、`trap-exit cd`、Unix `chmod +x`）全部修复后复审 **`PASS`**
