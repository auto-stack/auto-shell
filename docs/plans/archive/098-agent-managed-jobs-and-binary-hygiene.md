# PLAN-098: Phase 1B / 方向二 —— 一等后台作业句柄（`job_start/tail/wait/send/kill`）、二进制输出摘要（SHA-256）与脱敏/CLI 加固

- **状态**: 已完成并归档 (2026-12-05)
- **分支**: `plan-098`
- **工作区**: `.worktrees/plan-098`
- **最终测试结果**:
  - `ash-core --lib`: 411 passed; 0 failed
  - `auto-shell` (`phase1b_agent_jobs_and_hygiene` 5/5, `phase1a_agent_runtime` 6/6, `phase0a_hardening` 3/3, `phase0b_streaming_and_sandbox` 3/3, `phase3a_engine` 6/6, `phase3b_shell` 4/4, `phase3c_closures_and_types` 6/6, `phase3d_job_control` 2/2): 35 passed; 0 failed
  - `ash` (`phase1a_agent_cli_mcp` 3/3, `phase3d_explore_and_prompt` 3/3, `ace_script` 27/27, `command_result` 4/4): 37 passed; 0 failed
  - 独立复审 (`Independent Plan Reviewer`): **PASS**（零 Critical/High/Medium 阻塞项）
- **目标**: 落地设计 042 方向二（翼 B：AI Agent 确定性执行引擎）Phase 1B 能力，并完成 Phase 1A 复审提出的非阻塞加固项：
  1. **一等后台作业句柄 (`ash/auto-shell/src/agent/jobs.rs`)**：
     - `AgentJobManager`：`start`、`list`、`status`、`tail`（游标增量读取）、`wait`（`until_pattern` 正则就绪等待 + 超时 + 进程退出感知）、`send`（向后台作业 stdin 投递文本）、`kill`（通过 `ProcessTreeGuard` 整树强杀），以及 `Drop` 自动回收所有未退出作业。
     - 后台作业启动前强制经过 `check_command`（`SecurityPolicy` 拒绝拦截）、直起进程零 Shell 回退、敏感环境变量隔离、ANSI 清洗与凭据脱敏、20,000 行环形缓冲上限保护。
     - 在 `AgentSession` 与 `mcp.rs` 中暴露 7 个 MCP 工具（`ash_job_start`、`ash_job_list`、`ash_job_status`、`ash_job_tail`、`ash_job_wait`、`ash_job_send`、`ash_job_kill`）及对应 `ash/job_*` JSON-RPC 方法别名。
  2. **二进制输出检测与纯 Rust SHA-256 摘要 (`envelope.rs`, `spill.rs`, `exec.rs`)**：
     - 新增 `BinarySummary { binary, bytes, sha256 }` 与 `AgentRunResult.binary_output`。
     - 在 `spill.rs` 实现 `is_binary_bytes`（NUL / 控制字符比例判定，保留合法 UTF-8 与 CP936/GBK 中文文本）及纯 Rust FIPS 180-4 `sha256_hex`（零新增 Cargo 依赖）。
     - 外部命令输出为二进制流时不破坏 JSON/模型上下文，而是自动生成 `[binary output: N bytes, sha256=...]` 摘要并填充 `binary_output`。
  3. **Phase 1A 复审加固项 (`spill.rs`, `describe.rs`, `mod.rs`)**：
     - `redact_secrets` 支持多行 PEM 私钥整块脱敏（`-----BEGIN ... PRIVATE KEY-----...-----END ... PRIVATE KEY-----`），并保留单行截断兜底。
     - `describe_tools` 区分 `format == "mcp"`（完整 `inputSchema`）与 `compact`（精简 `args` 摘要）。
     - `run_cli` 对 `--offset`/`--limit`/`--max-output-bytes`/`--max-lines`/`--timeout-ms`/`--idle-timeout-ms` 非法整数或缺失参数返回退出码 `2` 与明确错误提示，不再静默回退默认值。
  4. **测试与 CI 闭环**：
     - 新增 `ash/auto-shell/tests/phase1b_agent_jobs_and_hygiene.rs` 与 `ash/ash/tests/phase1a_agent_cli_mcp.rs` 中的后台作业端到端 MCP 测试，并将 `phase1b_agent_jobs_and_hygiene` 纳入 `.github/workflows/ci.yml`。

## 验收标准
1. `ash-core`、`auto-shell`、`ash` 零新增 Cargo 依赖。
2. 后台作业完整生命周期（`job_start` → `job_wait` → `job_send` → `job_tail` → `job_list` → `job_kill`）、`SecurityPolicy` 拦截、输出脱敏及 `Drop` 自动清理全链路可用。
3. 二进制输出准确触发 `binary_output` 摘要且不误判 UTF-8/CP936 文本；多行 PEM 私钥块完整脱敏。
4. `describe_tools` 的 `compact` 与 `mcp` 格式明确区分；`ash agent` 数值 CLI 参数校验严格返回退出码 `2`。
5. `phase1b_agent_jobs_and_hygiene`、`phase1a_agent_runtime`、`phase1a_agent_cli_mcp` 及既有全量测试全绿，且新增代码零编译警告。
