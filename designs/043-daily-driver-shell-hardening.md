# Design 043 — 主力 CLI Shell 成熟化加固（替代 fish / pwsh 三阶段路线）

- **状态**: 已完成（PLAN-103 / PLAN-104 / PLAN-105 均已归档合并）
- **日期**: 2026-12-24
- **关联计划**: PLAN-103（Stage 1）、PLAN-104（Stage 2）、PLAN-105（Stage 3）

## 1. 背景与目标

`ash` CLI 在高端特性（结构化管道、懒求值、`e|`/`o+e|` 流分离、SQLite 结构化历史、Fish 风格 inline `abbr`、语义高亮、Carapace/Fish 外部补全桥接、`overlay` 环境覆盖层、Universal Vars、安全沙箱、Agent Runtime）上已经具备领先能力。但作为**主力交互 Shell（日常替代 `fish` + `pwsh`）**，代码扫描暴露了三类阻断性差距：

1. **基础 Shell 语义与 TTY I/O 兼容坑**：附着引号拆分、单引号内展开 `$VAR`、引号内 glob 展开、缺少 `;` 顺序执行、`export`/`set` 粗分词、`2>&1` 失效、管道内不支持重定向、默认 tail 视口劫持所有单条外部命令破坏 TTY 色彩/进度条/交互、缺少逃逸内置命令的 `command`/`^cmd`。
2. **已实现但断线/冲突的交互能力**：命令名补全缺失 `PATH` 可执行文件/alias/abbr/Auto 函数、变量补全不读 `ShellVars`、未知命令 `--help` 探测无超时且走 shell、Prompt 写死 `last_status=None`/`cmd_duration_ms=None` 且缺 Vi 指示符、`AshHinter` 的 cwd 在 `cd` 后不更新、Vi `Esc` 被覆写、Emacs `Ctrl+E` 被覆写、裸 `q` 误退出、`exit N` 无效、`bindings.toml` 只写不读。
3. **跨平台日用生态的最后一公里**：Windows `.cmd`/`.bat` 每次冷启动 PowerShell 5.1、`D:` 切盘符、`which` 读进程 env、`install.ps1`/`install.sh` 路径过时；Unix `login_mode` 空实现、macOS 缺少 `av` 宿主、常用内置命令缺失、异步 git 刷新与防抖、多监听者 `hook` 及工具链生态桥接。

目标：分三个独立 Plan 逐阶段收口，使 `ash` CLI 达到日常主力可用水平。

## 2. 三阶段路线图

### Stage 1 — PLAN-103：核心语义、TTY 透传与交互断线修复（本阶段）
- **T-01 解析与展开语义**：
  - `ash-core/src/parser/quote.rs`：引入 `ParsedToken { value, quoted }` 与 `parse_args_with_meta`，修复附着引号（`--flag="a b"`、`FOO='x y'`）。
  - `ash-core/src/parser/pipeline.rs`：新增 `ChainOp::Seq`（`;`）顺序执行语义，前段失败不阻塞后段执行。
  - `ash/auto-shell/src/shell/expand.rs`：`expand_variables` 单引号内禁止 `$` 展开；`expand_process_substitution` 跳过引号内 `<(...)`；`expand_aliases` 支持 `ChainOp::Seq`；新增 `expand_globs_tokens` 跳过引号保护的 token。
  - `ash/auto-shell/src/shell/mod.rs`、`pipeline.rs`：`set`/`export`/`unset` 改用 `parse_args`；单命令改用 `parse_args_with_meta` + `expand_globs_tokens`；`execute_chain_stages` 正确处理 `Seq`（清理前段错误）。
- **T-02 重定向与内置命令逃逸**：
  - 修复 `execute_external_with_redirect` 中 `2>&1`（克隆 stdout 文件描述符而非 `Stdio::inherit()`）。
  - 管道阶段支持单段重定向：输入 `< file`、stderr `2>&1` 晋升 `StdoutAndStderr`、`2> file`/`2>> file` 传给子进程、末段 stdout `> file`/`>> file`。
  - 新增 `command <cmd>` 与 `^<cmd>` 强制跳过自定义 def/registry/builtin/auto 函数/脚本路径，直接以安全策略检查 `is_external=true` 执行外部程序；同步补全清单与语义高亮。
- **T-03 外部命令默认 TTY 透传**：
  - 新增配置项 `shell.live_tail`（默认 `false`），支持 `ASH_LIVE_TAIL=1` 显式开启、`ASH_NO_TAIL=1` 强制关闭。
  - 普通单条外部命令默认继承终端 TTY（保留色彩、进度条、交互提示和 `Ctrl+Z`/`fg`/`bg`），AI 对话流式 tail 保持不变。
- **T-04 补全、安全探测与 Prompt 接线**：
  - `CompletionCtx`/`CompletionState` 扩展 `path_env`、`env_vars`、`abbrs`、`auto_functions`。
  - 命令名位置合并补全 `PATH` 可执行文件（带 10s TTL + `PATH` 变更缓存）、alias、abbr、Auto 函数（去重优先级：builtin > alias/abbr/fn > external）。
  - 变量补全接入 `ShellVars`（locals + effective_env + universal_vars）。
  - `--help` 探测改为直接 `Command::new(cmd).arg("--help")`（不经过 `cmd /C` 或 `sh -c`），加 `stdin(null)`、黑名单命令过滤、300ms 超时与失败/空结果缓存。
  - `AshPrompt` 接入 `last_status`、`cmd_duration_ms` 与 Vi 模式 `[I]`/`[N]` 指示符；`AshHinter` 接入共享 `live_cwd`，`cd` 后实时更新。
- **T-05 键位、退出与 `bindings.toml`**：
  - Vi Insert 模式保留原生 `Esc` 回 Normal 模式，新增 `Alt+0` 作为通用解锁键。
  - 移除 `Ctrl+E` 覆写恢复 Emacs 行尾跳转；新增 `Alt+E` 触发 `$EDITOR` 编辑当前行。
  - 交互退出移除裸 `q`，支持 `exit [N]` 与 `quit`，并传播非零退出码。
  - 启动时加载 `~/.config/ash/bindings.toml` 并覆盖默认键位。

### Stage 2 — PLAN-104：跨平台日用齐平（下一阶段）
- Windows：`PATHEXT` 直接解析 `.cmd`/`.bat` 绕过 PowerShell 5.1 冷启动、`D:` 盘符切换、`which` 读取会话 `PATH`、修复 `install.ps1`/`install.sh` 指向 `ash/ash`。
- Unix/macOS：`login_mode` 环境导入、macOS `av` 宿主支持、补齐 `type`/`kill %N`/`read`/`time`/`exec`/`true`/`false` 等常用内置命令。
- Prompt 与补全体验：`cd` 后 git 状态刷新异步化 + watcher 防抖；含空格路径补全自动加引号；`cd` 仅补目录；修复 `AshMenu` 行中光标补全位置。

### Stage 3 — PLAN-105：生态整合与发布打磨
- `hook` 多监听者改造。
- 常用工具桥接（Python venv/conda overlay、zoxide、starship、direnv）。
- 冷启动性能基准与三平台预编译发布。

## 3. 安全与兼容约束
- 保持 PLAN-084 R-82 / R-78 / R-79 路径策略检查不弱化：外部命令仅在 `redirect.is_some()` 时检查 `clean_input`，否则检查原始文本。
- `command`/`^cmd` 逃逸前缀仍严格经过 `self.policy.check(cmd_name, args, /*is_external=*/true)`，不会绕过 `--no-exec`、`--no-network`、`--deny` 或 `--allow`。
- `--help` 探测不通过平台 shell 执行，杜绝命令注入和阻塞卡死。
- `ace_repl`、`ace_script`、`command_result`、`ace_reuse`、`completion_runtime`、`phase3d_explore_and_prompt` 全量零回归。
