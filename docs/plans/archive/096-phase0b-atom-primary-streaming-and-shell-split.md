# PLAN-096: Phase 0B / 方向一收官 —— `Command` 倒置为 `AtomPipeline` 主契约、剩余文件命令流式沙箱加固与 `shell.rs` 模块化拆分

- **状态**: 已完成 (2026-12-04)
- **分支**: `plan-096`
- **工作区**: `.worktrees/plan-096`
- **目标**: 完成设计 042 Phase 0B 与方向一（人类交互终端翼 + 共享内核工程债务）收官：
  1. **`Command` Trait 倒置**：在 `ash/auto-shell/src/cmd.rs` 中将 `run_atom` 提升为 `Command` trait 的必选主方法，`run` 退化为默认兼容桥接实现；清理 `bridge_ops.rs`、`higher_order.rs`、`table_ops.rs`、`value_types.rs`、`commands_explore.rs`、`commands.rs` 中的冗余 `run` 样板。
  2. **剩余 6 个文件命令流式化 + 沙箱加固**：升级 `cut.rs`、`diff.rs`、`fmt.rs`、`paste.rs`、`sort.rs`、`split.rs`，全部改用 `shell.resolve_path(path, false)?`（修复原先绕过 `Shell::pwd()` 与沙箱白名单的 `Path::new` 问题）与 `BufReader<File>` 流式逐行读取（其中 `paste.rs` 采用多文件锁步流式读取），并直接实现 `run_atom`。
  3. **`shell.rs` 模块化拆分**：将 ~7,750 行的 `ash/auto-shell/src/shell.rs` 拆分为内聚子模块 `shell/{mod,pipeline,expand,builtins,jobs,tests}.rs`，保持所有公开 API 与测试零破坏。
  4. **CI / TODO / 测试闭环**：补充 `phase0b_streaming_and_sandbox.rs` 集成测试，将 Phase 0B/3C/3D 测试纳入 `.github/workflows/ci.yml`，更新 `TODO.md` 与 `docs/roadmap.md`。

## 验收标准
1. `Command::run_atom` 为唯一必选执行方法，只实现 `run_atom` 的命令可通过默认 `run` 兼容所有旧调用方。
2. `cut`/`diff`/`fmt`/`paste`/`sort`/`split` 均尊重 `shell.cd()` 相对路径与 `SecurityPolicy` 沙箱拦截，无裸 `Path::new` 绕过。
3. `shell/` 目录模块编译无新增警告，全部单元测试与 Phase 0A-3D 集成测试通过。
