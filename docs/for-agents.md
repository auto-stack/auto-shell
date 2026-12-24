# ASH for AI Agents

> 给 AI Agent（Claude Code / Cursor / Codex / 自建 Agent）集成 ash 的指南。

## 为什么用 ash 当 Agent 的命令执行层？

| 痛点 | bash/pwsh | ash |
|------|-----------|-----|
| 输出不可靠解析 | 文本流，需正则猜结构 | **结构化 JSON 信封** |
| 安全无保障 | `rm -rf /` 直接执行 | **内置沙箱**（路径/网络/读写拦截） |
| 命令能力不可发现 | Agent 靠猜 | **90+ 命令的 JSON Schema catalog** |
| 跨平台不一致 | bash≠pwsh | **三平台同一行为** |

## Agent CLI 接口（Plan 028）

ash 提供专用的 `ash agent` 子命令族，给 Agent 用：

### 1. 发现工具：`describe-tools`

```bash
ash agent describe-tools --format compact
```

返回所有命令的 JSON Schema catalog（MCP `tools/list` 兼容格式）：

```json
{
  "schema_version": "1",
  "tool_count": 79,
  "tools": [
    { "name": "ls", "description": "List directory contents", "inputSchema": {...} },
    { "name": "grep", "description": "Search text", "inputSchema": {...} },
    ...
  ]
}
```

Agent 启动时调一次，拉取完整工具列表。

### 2. 查看策略：`describe-policy`

```bash
ash agent describe-policy
```

返回当前安全策略的能力位摘要（**不含具体路径/密钥**，安全进 system prompt）：

```json
{
  "schema_version": "1",
  "policy": {
    "sandboxed": true,
    "read_only": false,
    "no_network": true,
    "deny_count": 2
  }
}
```

### 3. 先问后做：`check`

```bash
ash agent check "rm -rf /tmp/old_data"
```

Dry-run 探测，**不执行**，返回是否会被允许：

```json
{
  "command": "rm -rf /tmp/old_data",
  "allowed": false,
  "decision": "deny",
  "denied_reasons": [{ "rule_id": "security-policy", "message": "..." }]
}
```

### 4. 执行：`run`

```bash
ash agent run "ls -la /sandbox"
```

执行命令，返回**结构化 JSON 信封**：

```json
{
  "schema_version": "1",
  "status": "success",
  "data": {
    "kind": "file_list",
    "atom_type": "FileList",
    "value": [{"name": "README.md", "size": 2048, "type": "file"}, ...],
    "pipeline_hint": "pipeable to filter/sort/select"
  },
  "error": null,
  "timing": { "wall_ms": 12 },
  "command_echo": "ls -la /sandbox"
}
```

**关键**：`status` 是顶层判别（`success`/`failed`/`denied`/`partial`），Agent 不用挖 exit code。`data.kind` 告诉 Agent 输出的语义类型，便于后续 pipeline 决策。

## 典型 Agent 集成流程

```python
# 伪代码：一个外部 Agent 调 ash 的完整流程

# 1. 启动期：拉 catalog + policy
tools = ash("agent describe-tools --format compact")
policy = ash("agent describe-policy")
system_prompt += f"\nAvailable tools: {tools}\nSandbox: {policy}"

# 2. 规划期：对可疑命令先 check
result = ash('agent check "rm -rf /old/data"')
if result["allowed"] == false:
    # 看 denied_reasons 的 remediation，改路径重试
    new_cmd = extract_remediation(result)
else:
    result = ash(f'agent run "{new_cmd}"')

# 3. 执行期：拿结构化输出
output = ash('agent run "ls -la /project"')
for file in output["data"]["value"]:
    if file["size"] > 10_000_000:
        print(f"Large file: {file['name']}")
```

## 安全沙箱（给 Agent 用）

启动 ash 时加安全 flag，Agent 的所有命令自动受限：

```bash
# 路径限制 + 禁网络 + 审计
ash --sandbox /project --no-network --audit /var/log/ash.jsonl

# 多路径可写白名单（Plan 081）：本项目目录可写、其余只读、读不受限
ash --writable /project/src --writable /project/docs --no-network

# 策略文件（Plan 081）：由 agent 侧按"内置默认(cwd) < 项目配置 < 会话审批"
# 合并后生成；ash 只加载执行。路径必须是 OS 原生形（不做 MSYS/URL 转换）
ash --policy-file /tmp/agent-policy.json

# 白名单（只允许 ls/cat/grep）
ash --allow ls --allow cat --allow grep

# 完全只读
ash --read-only
```

### 语义矩阵（Plan 081，R1）

| 输入 | 读 | 写 | cd |
|---|---|---|---|
| 无安全 flag | 放开 | 放开 | 放开 |
| 仅 `--sandbox D` | 限 D | 限 D | 限 D |
| 仅 `--writable W…`（可重复） | 放开 | **默认拒绝**，仅 W 内放行 | 放开 |
| 两者同时 | 限 D | 限 (D ∩ W) | 限 D |

策略三层优先级：config `[security]` < `--policy-file`（JSON v1，
`schema_version` 必须为 `"1"`）< CLI flags；布尔取 OR、名单取并集、
sandbox/audit 单值被更具体层覆盖。writable 根不存在启动即报错（exit 2）。

### 退出码与 stderr 契约（Plan 081 修复后）

- 策略拒绝：exit ≠ 0，stderr 以 `Error: security:` 或 `Error: sandbox:`
  开头（子串契约，auto-ai FailureClassifier 依赖）；
- 每个拒绝行尾附机器段 **`[rule=<id> path=<p>]`**（正则
  `\[rule=(\S+?)(?: path=(.+?))?\]` 可提取）。rule_id 全集：
  `deny-list` / `allow-list` / `no-exec` / `no-network` / `read-only` /
  `dangerous-pattern` / `sandbox-invalid` / `sandbox-outside` /
  `writable-outside`；
- 脚本（`ash script.at` / `-s`）失败 exit 1（未定义函数保持
  `Error: Undefined function: ...` 文案）；显式 `exit(N)` 优先；
- 拒绝输出恒为**一行**（不再出现双行/`security: security:` 双前缀）。

### 覆盖边界（如实声明）

路径级判定约束**内建文件命令**（cat/cp/grep/head/ln/mv/rm/touch）与
**输出重定向**（`> f`）；外部命令（git/cargo 等自行写盘）只有命令名级
拦截，不受路径白名单约束——OS 级强制为后续计划（designs/038 §5.5）。
在 R5 落地前，对不可信命令建议叠加 `--no-exec` 或 allow-list 兜底。

这些 flag 对 Agent 透明——Agent 正常调 `ash agent run`，ash 内部按 policy 拦截。

## 输出信封 schema

所有 `ash agent run` 的输出遵循统一信封：

| 字段 | 说明 |
|------|------|
| `schema_version` | 信封版本（当前 "1"） |
| `status` | `"success"` / `"failed"` / `"denied"` / `"partial"` |
| `data.kind` | 语义类型（`file_list` / `process_list` / `table` / `text` / `empty` / ...） |
| `data.atom_type` | Atom 类型名（`FileList` / `Table` / ...） |
| `data.value` | 实际数据 |
| `data.pipeline_hint` | 该输出可接的 pipeline 操作提示 |
| `error.kind` | 错误类别枚举（`nonzero_exit` / `not_found` / `permission_denied` / `timeout` / `sandbox_violation` / ...） |
| `error.remediation` | 机器可读的恢复建议 |
| `timing.wall_ms` | 执行耗时 |
| `command_echo` | 回显执行的命令 |

## 旧的 `--json` 接口（Plan 007，向后兼容）

```bash
ash -c "ls" --json
```

这是 Plan 007 的原始 Agent 接口，**仍然可用**。新的 `ash agent run` 是它的增强版（结构化信封 + 错误枚举）。两者并行，旧的不废弃。

## MCP 集成（已实现，PLAN-097）

`ash agent` 现已内置完整的 Agent 运行时子命令族（`run`、`check`、`read-output`、`checkpoint`、`describe-tools`、`describe-policy`、`serve`）：

- `ash agent read-output <output_id> [--offset N] [--limit N] [--grep PAT]`：分页或检索溢写到文件的超长输出。
- `ash agent checkpoint <create|list|diff|restore|drop>`：事务检查点快照管理。
- `ash agent serve`：持久化的 stdio JSON-RPC 2.0 / MCP 服务端（暴露 `ash_job_*` 与 `ash_checkpoint_*` 等工具），可直接接入 Claude Desktop / Cursor。

## AI 模式的工具参数与思考档位（Plan 083）

ash 内置 AI 模式（REPL F3 对话 / `ash ask`）把 shell 命令注册为 agent 工具。
给 Agent 侧（或自建客户端对接 aaid daemon）的两条关键契约：

**工具参数形态**：每个命令工具带由命令 `Signature` 生成的 JSON-Schema
（位置参数/flag/option 全部可见，含短标志与默认值）。推荐调用形态是
**`{"args": ["-s", "--long-flag", "positional", ...]}`**——按命令行顺序的
字符串数组；对象形态会被按值展开（键不回传），flag 会丢名。示例：

```json
{"tool": "du", "input": {"args": ["-h", "-d", "1"], "path": "."}}
```

**思考档位**：ash 默认对每个回合下发 `thinking_level: "off"`（zhipu 端点
默认开深度思考，工具回合实测 42.6s → 4-6s）。环境变量
`ASH_AI_THINKING=off|low|high|max|inherit` 可调；`inherit` 回到 provider
默认。daemon wire 字段是 **`thinking_level`**（传 `thinking` 会被静默忽略）。
模型思考流在 REPL/ask 中灰显可见，回合结束折叠为计数行，不影响转录。
循环防护：同一 `(tool, args)` 连续第 3 次时注入纠偏提示（该次不执行），
第 4 次才终止；错误提示仅连接/初始化类附 API-key footer。
详见 [designs/040](../designs/040-ai-turn-latency-tool-schema.md)。

## 相关文档

- [SKILL.md](../skills/ash-shell/SKILL.md) —— 给 Agent 读的完整技能说明
- [Plan 028 设计](../designs/028-agent-execution-engine.md)（已删除，委托 auto-ai）—— Agent 引擎的原始设计
- [快速上手](quickstart.md) —— ash 基础

## Git Worktree 约定

为计划开 worktree 分支时，worktree 目录放在**本仓库内**的 `.worktrees/` 子目录
（已在 .gitignore 预留），不要放到仓库外面：

```
git worktree add .worktrees/plan-NNN -b plan-NNN
```

注意：`ash/` 内的 path 依赖（auto-lang / auto-ai）按相对路径 `../../..` 解析，
worktree 在 `.worktrees/plan-NNN` 时会落到 `.worktrees/` 下。用**组级**
目录联接（junction）补齐——建一次,跨计划复用（plan-081 起保留）：

```
# Windows（Git Bash；Linux/macOS 用 ln -s）
cmd //c "mklink /J .worktrees/auto-lang D:/autostack/auto-lang"
cmd //c "mklink /J .worktrees/auto-ai  D:/autostack/auto-ai"
```

跨仓改动（如 auto-ai 的 `.at` 源）需其仓自己的 worktree；依赖 worktree 同样
放本仓 `.worktrees/` 组下，落地其仓主分支后组级 junction 自动跟进。
