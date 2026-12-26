# NEXT — 计划编号登记处

> 并行会话各自递增计划号曾两次撞号(070/071,见提交 3520b52 与 69133f4)。
> **约定**:立项时先读本文件取下一个可用编号,写计划文件的同时把本文件 +1
> 并在同一次提交里入库;归档(移入 archive/)不改号。

- 下一个可用编号:**119**
- 近期在册:
  - 118 v0.5.2 发版准备（版本号统一、冻结独立 Windows x64 构建与 `auto-pacs` `PLAN-008` 交接） — [已归档](archive/118-release-v0-5-2-autopacs-prep.md)
  - 117 `show` 在管道末端对 `.json` / `--as json` 输出格式化与 `syntect` 语法高亮 — [已归档](archive/117-show-json-terminal-syntax-highlight.md)
  - 116 清理 `examples_av.rs` 及集成测试中已退役的 `--script-engine autovm` 引用并全量回归 `ash --tests` — [已归档](archive/116-retire-autovm-references-in-examples-av-and-integration-tests.md)
  - 115 设计 044 Phase 5：`complete`/`proc spawn` 单次 `--env`/`--unset`、`argv rest` 与最后 2 组双端脚本（`desktop.ash` / `build-notes-service.ash`） — [已归档](archive/115-phase5-env-scoping-argv-rest-and-final-paired-ports.md)
  - 114 设计 044 Phase 4：`complete`（`ok`/`--cwd`/策略）、`stat` unix 时间戳、`lock`、`env-get`、`fp-provision-policy.ash` — [已归档](archive/114-phase4-complete-ok-stat-epoch-lock-env-get-and-policy-port.md)
  - 113 设计 044 Phase 3：`hash`、`random`、`mktemp`、`write-file --atomic` 与 `check-app-submodules.ash` / `build-lsp.ash` — [已归档](archive/113-phase3-hash-random-mktemp-atomic-and-paired-ports.md)
  - 112 设计 044 Phase 2B：AV 脚本流式控制台输出（`auto-lang-ace-host::shell_bridge::ConsoleSink`） — [已归档](archive/112-phase2b-streaming-av-console.md)
  - 111 设计 044 Phase 2A：脚本后台进程句柄（`proc`）、`trap-exit` 清理、多行 `"""` 块与 `write-file`、`reparse`/`stat --no-follow` 与 `wt-guard.ash` — [已归档](archive/111-phase2a-proc-trap-multiline-and-reparse.md)
  - 110 ash 脚本运行时易用性增强（$0 / argv / sys os / date 单调计时）与双端试点脚本迁移（设计 044 Phase 1） — [已归档](archive/110-ash-script-ergonomics-and-pilot-ports.md)
  - 109 v0.5.1 里程碑发版准备（版本统一与 Release Notes） — [已归档](archive/109-release-v0-5-1-prep.md)
  - 108 彻底清理遗留 Command::run / PipelineData / pipeline_convert 分支 — [已归档](archive/108-remove-legacy-command-run-and-pipeline-data.md)
  - 107 根 Workspace 合并与文档命令 Smoke Check — [已归档](archive/107-root-workspace-and-docs-smoke-check.md)
  - 106 CLI 工程收口：零编译告警、消除测试 Flake、安全加固与包管理器清单 — [已归档](archive/106-engineering-polish-zero-warnings-and-packaging.md)
  - 105 多监听器 Hook、生态桥接与三平台发布（设计 043 Stage 3）— [已归档](archive/105-daily-driver-phase3-ecosystem-and-release.md)
  - 104 跨平台对等、标准内置命令与 Prompt/补全精修（设计 043 Stage 2）— [已归档](archive/104-daily-driver-phase2-cross-platform-parity.md)
  - 103 主力 CLI Shell 核心语义、TTY 透传与交互断线修复（设计 043 Stage 1）— [已归档](archive/103-daily-driver-phase1-core-ux-and-semantics.md)
  - 102 ARM64 上的 ash Linux C 字符指针 — [已归档](archive/102-arm64-landlock-c-char.md)
  - 101 Linux 交叉编译与 Aunix 虚拟机全功能分阶段验证及缺陷修复 — [已归档](archive/101-linux-cross-compile-and-aunix-vm-verification.md)
  - 100 Phase 4B / 方向二：OS 级内核沙箱加固（R5：Windows Job 限额 / Linux Landlock+rlimit / macOS Seatbelt）与跨平台 Agent 原子工具箱（`show --lines` / `tree` / `search` / `patch`） — [已归档](archive/100-os-sandbox-r5-and-agent-atomic-toolbox.md)
  - 099 Phase 4A / 方向二：事务检查点（Git 零污染快照 + 非 Git 目录快照 `create/list/diff/restore/drop`）与 Envelope v2 `side_effects` 追踪 — [已归档](archive/099-agent-checkpoints-and-side-effects.md)
  - 098 Phase 1B / 方向二：一等后台作业句柄（`job_start/tail/wait/send/kill`）、二进制输出摘要（SHA-256）与脱敏/CLI 加固 — [已归档](archive/098-agent-managed-jobs-and-binary-hygiene.md)
  - 097 Phase 1A / 方向二：`ash agent` CLI、信封 v2、Spill-to-File 分页、AST 预检、防卡死脱敏与 Stdio MCP 持久会话 — [已归档](archive/097-agent-runtime-envelope-spill-and-mcp.md)
  - 096 Phase 0B / 方向一收官：`Command` 倒置、剩余文件命令流式沙箱加固与 `shell.rs` 模块化拆分 — [已归档](archive/096-phase0b-atom-primary-streaming-and-shell-split.md)
  - 095 交互式 `explore` 数据浏览器与 REPL 前台 `Ctrl+Z` 挂起 / 后台作业通知（设计 042 Phase 3D）— [已归档](archive/095-explore-tui-and-repl-job-control.md)
  - 094 一等闭包表达式引擎、完整值类型、文本桥接命令与结构化 `def`（设计 042 Phase 3C）— [已归档](archive/094-closures-value-types-bridge-and-custom-def.md)
  - 093 工程止血：Windows CP936 编码自适应、Fallback 引号加固与 CI 全量化（设计 042 Phase 0A）— [已归档](archive/093-encoding-fallback-hardening-and-ci.md)
  - 092 环境覆盖层、通用变量、线程安全环境表与完整作业控制（设计 042 Phase 3B）— [已归档](archive/092-overlays-universal-vars-and-job-control.md)
  - 091 Nushell 级结构化数据引擎、全懒流式管道与流分离（设计 042 Phase 3A）— [已归档](archive/091-nushell-structured-engine-and-lazy-pipeline.md)
  - 090 SQLite 结构化历史、外部补全协议与管道字段补全（设计 042 Phase 2B）— [已归档](archive/090-sqlite-history-and-smart-completions.md)
  - 089 Fish 级实时交互与现代终端协议（设计 042 Phase 2A）— [已归档](archive/089-fish-interactive-ux-and-terminal-protocols.md)
  - 088 ACE AV 交互会话的编译复用 — [已归档](archive/088-ace-av-interactive-reuse.md)
  - 087 CLI 与 AV 脚本的结构化命令结果 — [已归档](archive/087-structured-command-result.md)
  - 086 Linux 的 ACE AV Shell 宿主 — [已归档](archive/086-ace-av-unix-shell-host.md)
  - 085 Windows AV 接管 AutoShell 全部脚本入口（设计 041）— [已归档](archive/085-ace-av-windows-entrypoints.md)
  - 084 AutoShell AV 脚本接入试点（设计 041；av 候选、docs/specs/script-runtime.md；跨仓 auto-lang）— 已归档
  - 083 AI 回合提速 + 工具 schema 兜底(thinking 控制/命令工具真 schema/思考流可见/循环纠偏/错误分类;designs/040;跨仓 auto-ai) — 已归档
  - 082 ash 脚本与 `>` 命令的结构化互操作(for-in 消费命令记录 + `> {}` 命令块;designs/039;跨仓 auto-lang;rev2 并入 du total 修复) — 已归档
  - 081 ash 多路径可写白名单 + 项目/会话级策略关联(R1-R5;designs/038;跨仓契约 auto-ai PLAN-033) — 已归档
  - 080 Auto 单源化迁移——设计+路线图+地基(三方对齐框架+quote 试点) — 已归档
  - 079 AI 模式 UX——恢复对话回放 + 工具结果摘要去表头 — 已归档
  - 078 吸收 auto-ai API 漂移(ToolOutput 分离 + StreamEvent 回合臂)— 已归档
  - 077 表格渐进渲染(071 §6 E3)— 已归档(071 §6 E1-E5 全部收官)
  - 076 长输出摘要冻结(071 §6 E5)— 已归档
  - 075 AI 回合动态渲染(071 §6 E4)— 已归档
  - 074 运行中命令动态块(071 §6 E2)— 已归档
  - 073 尾部租约(071 §6 E1)— 已归档
  - 072 安全加固 P0 — 已归档
  - 071 单一线性动态 CLI(含 ash-tui 融合退役)— 已归档
  - 070 底部动态脚本编辑器 — 已归档
- 编号之外的历史计划见 `archive/`(056-070)与 `old/`(001-055)。
