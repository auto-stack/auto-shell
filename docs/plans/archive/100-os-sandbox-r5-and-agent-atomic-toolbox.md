# PLAN-100: Phase 4B / 方向二 —— OS 级内核沙箱加固（R5）与跨平台 Agent 原子工具箱（`show --lines` / `tree` / `search` / `patch`）

- **状态**: 已完成并归档 (2026-12-05)
- **分支**: `plan-100`
- **工作区**: `.worktrees/plan-100`
- **最终测试结果**:
  - `ash-core --lib`: 411 passed; 0 failed
  - `auto-shell`（含 `phase4b_sandbox_and_atomic_tools` 5/5、`phase4a_checkpoints_and_side_effects` 5/5、`phase1b_agent_jobs_and_hygiene` 5/5、`phase1a_agent_runtime` 6/6、`phase0a`–`3d`）：45 passed; 0 failed
  - `ash` (`phase1a_agent_cli_mcp` 4/4, `phase3d_explore_and_prompt` 3/3, `ace_script` 27/27, `command_result` 4/4): 38 passed; 0 failed
  - 独立复审 (`Independent Plan Reviewer`): 首次 `NEEDS_FIX`（1 Medium + 1 Low 警告）已全部修复并复测通过（21/21 passed，零新增警告）
- **目标**: 落地设计 042 方向二（翼 B：AI Agent 确定性执行引擎）能力 5（OS 级内核沙箱 R5）与能力 10（跨平台 Agent 原子工具箱），并完成 PLAN-099 复审低优先级改进项：
  1. **OS 级内核沙箱加固 R5 (`agent/sandbox.rs`, `agent/exec.rs`, `agent/describe.rs`, `ash-core/src/security.rs`)**：
     - Windows：升级 `ProcessTreeGuard::attach_with_limits` 支持 Job Object 内存限额（`JOB_OBJECT_LIMIT_JOB_MEMORY`）与活动进程数限额（`JOB_OBJECT_LIMIT_ACTIVE_PROCESS`），保留 `KILL_ON_JOB_CLOSE` 与失败回退保障。
     - Linux：实现 `setrlimit`（`RLIMIT_AS` / `RLIMIT_FSIZE` / `RLIMIT_NPROC`）与 Landlock ABI v1 原生系统调用规则注入（只读/可写根白名单，旧内核 `ENOSYS`/`EOPNOTSUPP` 平滑降级）。
     - macOS：实现纯函数 SBPL Profile 生成器 `build_seatbelt_profile`（`read_only` / `writable_roots` / `sandbox_dir` / `no_network`）及 `/usr/bin/sandbox-exec` 包装执行。
     - 新增 `probe_os_sandbox` 并在 `describe_policy` 输出中附带 `os_sandbox` 能力摘要。
     - 将 `"patch"` 加入 `ash_core::security::WRITE_COMMANDS`。
  2. **跨平台 Agent 原子工具箱 (`show --lines`, `tree`, `search`, `patch`)**：
     - `show`：新增 `--lines <range>`（`-L`，支持 `10..20`/`10..=20`/`10..`/`..20`/`15`）与 `--number`（`-n`），精确切片并保持既有无参路径不变。
     - `tree`：支持 `--depth`（`-d`）、`--max-entries`（`-m`）、`--all`（`-a`）、`--no-ignore`、`--table`，内置共享 `.gitignore` 感知器（`IgnoreRules`）并强制 `SecurityPolicy` 路径校验。
     - `search`：支持 `.gitignore` 感知、`-i`/`--ignore-case`、`-F`/`--fixed-strings`、`-g`/`--glob`、`--max-results`、`--no-ignore`，自动跳过二进制文件并返回 `MatchList` 结构化结果。
     - `patch`：支持 `--old`、`--new`、`--all`、`--dry-run`，唯一匹配校验与 `SecurityPolicy` 写路径强制检查。
     - 在 `mcp.rs` 暴露 `ash_search`、`ash_tree`、`ash_patch` 及其 `ash/*` JSON-RPC 别名，并在 `ash agent run` 增加 `--max-memory-mb` / `--max-processes` 参数。
  3. **PLAN-099 复审改进项 (`agent/checkpoint.rs`)**：
     - `capture_dir_snapshot` 超限返回 `None` 避免误报空差异；`git_write_temp_tree` 自动排除仓库内部的 `--checkpoint-dir`。
  4. **测试与 CI 闭环**：
     - 新增 `ash/auto-shell/tests/phase4b_sandbox_and_atomic_tools.rs` 并纳入 `.github/workflows/ci.yml`。

## 验收标准
1. `ash-core`、`auto-shell`、`ash` 零新增 Cargo 依赖。
2. `probe_os_sandbox`、`build_seatbelt_profile` 与 Windows Job Object 限额外部进程执行可用。
3. `show --lines/-n`、`tree`、`.gitignore` 感知 `search`、唯一匹配 `patch` 全部通过 `Shell` 与 MCP 可用并受 `SecurityPolicy` 强制约束。
4. `phase4b_sandbox_and_atomic_tools` 及既有全量测试全绿，新增代码零编译警告。
