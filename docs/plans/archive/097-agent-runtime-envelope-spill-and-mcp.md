# PLAN-097: Phase 1A / 方向二起步 —— `ash agent` CLI、结构化信封 v2、Spill-to-File 分页、AST 预检、防卡死脱敏与 Stdio MCP 持久会话

- **状态**: 已完成并归档 (2026-12-04)
- **分支**: `plan-097`
- **工作区**: `.worktrees/plan-097`
- **最终测试结果**:
  - `ash-core --lib`: 411 passed; 0 failed
  - `auto-shell` (`phase1a_agent_runtime` 6/6, `phase0a_hardening` 3/3, `phase0b_streaming_and_sandbox` 3/3, `phase3a_engine` 6/6, `phase3b_shell` 4/4, `phase3c_closures_and_types` 6/6, `phase3d_job_control` 2/2): 30 passed; 0 failed
  - `ash` (`phase1a_agent_cli_mcp` 2/2, `phase3d_explore_and_prompt` 3/3, `ace_script` 27/27, `command_result` 4/4): 36 passed; 0 failed
  - 独立复审 (`Independent Plan Reviewer`): **PASS**（零 Critical/High/Medium 阻塞项）
- **目标**: 落地设计 042 方向二（翼 B：AI Agent 确定性执行引擎）Phase 1A MVP：
  1. **Shell 结构化 Atom 捕获钩子**：在 `ash/auto-shell/src/shell/mod.rs` 新增 `capture_structured_atom` 与 `last_structured_atom`，使 Agent 执行层在不破坏现有文本路径的前提下同时捕获 `Atom` 结构化输出。
  2. **`ash/auto-shell/src/agent/` 核心运行时**：
     - `envelope.rs`: 结构化信封 v2（`AgentRunResult`, `StructuredPayload`, `OutputHandle`, `DenialInfo`, `ReadOutputResult`, `CheckResult`, `RiskLevel`）。
     - `spill.rs`: ANSI/回车进度条清洗、常见凭据正则脱敏（`sk-`/`ghp_`/`AKIA`/`Bearer`/PrivateKey）、错误高亮提取、以及防路径穿越的 `OutputSpillStore`（支持按行分页与 `--grep` 检索）。
     - `exec.rs`: 非交互防卡死外部执行器（`stdin=null`、非交互环境变量注入、敏感环境变量隔离 + `--pass-env`、墙钟 + 空闲双超时、Windows Job Object / Unix `setpgid` 整树强杀、CP936/UTF-8 编码解码、零平台 Shell 回退）。
     - `check.rs`: AST 级静态预检（风险分级 `read/write/exec/network/destructive`、读写目标路径推演、规则拒绝与可操作修复建议）。
     - `describe.rs`: 从 `CommandRegistry` 实时导出工具 JSON Schema（`compact` / `mcp`）与脱敏 `PolicySummary`。
     - `mcp.rs`: Stdio JSON-RPC 2.0 / MCP Server（`initialize`、`ping`、`tools/list`、`tools/call`、通知静默与会话持久 `cwd`/env/`overlay`/AV 缓存）。
     - `mod.rs`: `AgentSession` 与 `run_cli`（`run` / `check` / `read-output` / `describe-tools` / `describe-policy` / `serve`）。
  3. **`ash` CLI 子命令接入**：在 `ash/ash/src/main.rs` 正式接入 `ash agent <subcommand>`（支持安全 flags 出现在 `agent` 前后），更新 `--help` 说明。
  4. **测试与 CI 闭环**：新增 `phase1a_agent_runtime.rs` 与 `phase1a_agent_cli_mcp.rs`（真实子进程 Stdio MCP 管道端到端测试），并纳入 `.github/workflows/ci.yml`。

## 验收标准
1. `ash-core` 与 `auto-shell` 零新增 Cargo 依赖。
2. `ash agent describe-tools / describe-policy / check / run / read-output / serve` 全部可用，且 `--sandbox` / `--writable` / `--read-only` / `--no-network` / `--no-exec` 在 `agent` 前后均生效。
3. 超出输出预算时自动落盘返回 `output_handle` + `error_highlights`，`read-output` 支持分页与 grep 且严格拒绝非法 `output_id`。
4. Stdio MCP Server 跨多次 `tools/call` 持久保持 `cwd` 与环境变量，通知不产生多余 stdout 帧。
5. `phase1a_agent_runtime`、`phase1a_agent_cli_mcp` 及既有 Phase 0A-3D / `ace_script` / `command_result` 测试全绿。
