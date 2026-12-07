# PLAN-101: Linux 交叉编译与 Aunix 虚拟机全功能分阶段验证及缺陷修复

- **状态**: 已完成并归档 (2026-12-07)
- **分支**: `plan-101`
- **工作区**: `.worktrees/plan-101`
- **目标**: 在 Windows 宿主机通过 `zig cc`（`x86_64-unknown-linux-gnu`，glibc 2.35 + 静态 OpenSSL 3.0.2）交叉编译生成 Linux `ash` 可执行文件，通过 `scp` 传输至 Aunix NixOS 虚拟机（`visus@192.168.29.131`，Linux 6.18.57，glibc 2.42，内核启用 Landlock）进行分阶段全功能验证，并对发现的 Linux 兼容性/沙箱/执行缺陷在本计划内闭环修复、重新交叉编译并复测通过。

## 交叉编译与部署流程
1. [`scripts/build-linux.ps1`](../../scripts/build-linux.ps1)：
   - 从本地 WSL `Ubuntu-22.04` 提取 OpenSSL 3.0.2 头文件（含 `x86_64-linux-gnu/openssl/configuration.h`）及静态库 `libssl.a`、`libcrypto.a` 至 `$env:TEMP\ash-linux-openssl`（零网络依赖，缓存复用）。
   - 编译轻量 Rust 包装程序 `zig-cc.exe` / `zig-cxx.exe`（位于 `$env:TEMP\ash-zig-wrappers`）与 `zig-ar.cmd`，剥离 `cc-rs` 传入的 `--target=x86_64-unknown-linux-gnu` 并统一转发至 `D:\soft\zig\zig.exe cc -target x86_64-linux-gnu.2.35`，关闭 `RUSTC_WRAPPER`（绕过 `sccache` 找不到交叉编译器路径的问题）并配置 `OPENSSL_STATIC=1`。
   - 支持 `-Profile debug|release` 编译 `ash`（`--target x86_64-unknown-linux-gnu`），并通过 `-Deploy` 参数先终止运行中的 `ash` 进程并清理目标文件再经 `scp` 部署至 `visus@192.168.29.131:~/ash-test/ash`，同时同步 `auto-lang/stdlib/auto` 至 `~/.auto/libs/stdlib/auto`。

## 实测发现并修复的缺陷清单（6 项）

| # | 缺陷现象 | 根因定位 | 修复文件 |
|---|---------|---------|---------|
| 1 | 非 TTY 下无参启动 `ash` 无限死循环输出 `os error 6`（产生 23MB+ 日志） | `read_line` 返回 `Err`（如 `ENXIO`/`BrokenPipe`/`UnexpectedEof`）后未跳出 REPL 循环 | [`ash/ash/src/frontend/repl.rs`](../../ash/ash/src/frontend/repl.rs) |
| 2 | `cut -d ':' -f 2` 报错 `os error 2`（把 `:` 当作文件路径） | `CutCommand::signature` 将 `-d`/`-f` 误声明为 `.flag_with_short` 而非 `.option_with_short` | [`ash/auto-shell/src/cmd/commands/cut.rs`](../../ash/auto-shell/src/cmd/commands/cut.rs) |
| 3 | `tr a-z A-Z` 未执行大小写转换 | `tr_translate` 未展开 POSIX 字符区间（如 `a-z`、`A-Z`、`0-9`） | [`ash/auto-shell/src/cmd/commands/tr.rs`](../../ash/auto-shell/src/cmd/commands/tr.rs) |
| 4 | `echo chain_ok && false \|\| echo fallback_ok` 在 `false` 后直接中止，`\|\|` 回退未执行 | `execute_chain_stages` 对阶段结果使用 `?` 提前返回，且未在非跳过阶段前重置 `last_exit_code` | [`ash/auto-shell/src/shell/pipeline.rs`](../../ash/auto-shell/src/shell/pipeline.rs) |
| 5 | `ash agent run` 脱敏开启时 `command_echo` 仍可能回显原始秘钥 | `finalize_result` 及 AST 预检拒绝早退分支（`agent/mod.rs:272`）未对 `command_echo` 应用 `redact_secrets` | [`ash/auto-shell/src/agent/mod.rs`](../../ash/auto-shell/src/agent/mod.rs) |
| 6 | `export VAR=val && env` 在链式调用中失效且 `env` 走了外部 `/usr/bin/env` | `execute_inner` 仅在单命令分支识别 `set`/`export`/`unset`，`execute_chain_stages` 直接调用 `execute_single_command` | [`ash/auto-shell/src/shell/mod.rs`](../../ash/auto-shell/src/shell/mod.rs) & [`pipeline.rs`](../../ash/auto-shell/src/shell/pipeline.rs) |

## 分阶段验证结果（Aunix NixOS VM: `visus@192.168.29.131`）
验证脚本：[`scripts/verify-linux-vm.sh`](../../scripts/verify-linux-vm.sh)
- **Debug ELF（112.25 MB）**：`SUMMARY: PASS=82 FAIL=0`（退出码 `0`）
- **Release ELF（53.55 MB / `~/ash-test/ash`）**：`SUMMARY: PASS=82 FAIL=0`（退出码 `0`）
  - **Stage 0（交叉编译与二进制启动）**：2/2 PASS（`--version`、`--help`）
  - **Stage 1（核心 Shell、POSIX 内建命令与外部进程）**：14/14 PASS（`cd`/`pwd`、`touch`/`mkdir`/`cp`/`mv`/`ls`、`cat|sort|uniq|head`、`wc`、`grep|to_json`、`cut -d ':' -f 2`、`tr a-z A-Z`、`ln`/`realpath`/`stat`/`du`、`find`、`which`/`ps`/`sys`、重定向与 `&&`/`||` 链、`export ... && env`、外部 `uname -s`）
  - **Stage 2（结构化数据引擎、管道、闭包与值类型）**：9/9 PASS（`from_json`/`where`/`sort -w`/`to_json`、`select`/`first`/`to_csv`、`get`/`math-sum`、`from_csv`、`each`/`reduce` 闭包、`def`、`range`、Universal 变量 `set -U` 跨进程持久化）
  - **Stage 3（ACE/AV 脚本、`CommandResult v1`、REPL、Explore）**：7/7 PASS（AV 脚本执行与 `system()`、`--result-json -c`、非 TTY REPL 干净退出、`explore --peek`）
  - **Stage 4（SecurityPolicy 与真实 Linux 内核 Landlock + `setrlimit` 沙箱）**：12/12 PASS（`--read-only`/`--sandbox`/`--no-exec`/`--audit`/危险模式拦截、`describe-policy` 探测 `linux_landlock_abi_v*`、`fs_enforced=true`、真实内核 EACCES 拦截外部 `bash -c 'touch ...'` 越界写盘与只读写盘、`--max-memory-mb` / `--max-processes`）
  - **Stage 5（翼 B：AI Agent 确定性执行引擎 PLAN-097 ~ PLAN-100）**：38/38 PASS（`describe-tools` `compact`/`mcp`、`check`、`Envelope v2`、脱敏+`command_echo` 脱敏、`--pass-env` 隔离、Spill-to-File + `read-output --grep` + 防路径穿越、二进制 SHA-256 摘要、wall-clock/idle 双超时、`Stdio MCP` 持久 `cwd` + `ash_job_*`、`GitTree` 零污染快照/diff/restore、`--track-side-effects`、原子工具 `show --lines`/`tree`/`search`/`patch`）

## Windows 本地回归验证
- `ash-core --lib`：411 passed, 0 failed
- `auto-shell --lib -- cut:: tr::`：23 passed, 0 failed（含新增 `cut -d/-f` 与 `tr` POSIX 区间测试）
- `auto-shell` 集成测试：`env_command`（新增 `env_export_chain_and_or_fallback` 通过；注：`env_command` 中既有的 `env_set_then_query` 与 `env_rm_removes_variable` 因历史进程环境变量隔离语义变更与本计划无关未改动）、`phase0a_hardening`、`phase0b_streaming_and_sandbox`、`phase1a_agent_runtime`、`phase1b_agent_jobs_and_hygiene`、`phase3a_engine`、`phase3b_shell`、`phase3c_closures_and_types`、`phase3d_job_control`、`phase4a_checkpoints_and_side_effects`、`phase4b_sandbox_and_atomic_tools` 全部通过
- `ash` 集成测试：`ace_script`（27 passed）、`command_result`（4 passed）、`phase1a_agent_cli_mcp`（4 passed）、`phase3d_explore_and_prompt`（3 passed）全部通过

## 验收标准
1. `scripts/build-linux.ps1` 成功交叉编译出可在 Aunix VM 运行的 Linux `ash` ELF 可执行文件（已达成，debug 与 release 均验证通过）。
2. `scripts/verify-linux-vm.sh` 在 Aunix VM 上全部 5 个阶段（Stage 0 ~ Stage 5）**100% 通过（82/82 PASS）**。
3. 修复全部 6 项 Linux 实测缺陷后，Windows 本地回归测试全绿。
4. 通过独立 `research` 复审（修复 AST 预检拒绝分支 `command_echo` 脱敏、`shell/mod.rs` 重定向守卫一致性与 `verify-linux-vm.sh` 非 TTY 超时断言，并复测 Windows 与 Aunix VM Release 82/82 PASS），完成归档、合入 `main` 与工作区清理。