---
plan_id: PLAN-092
status: in_progress
feature_name: 环境覆盖层、通用变量、线程安全环境表与完整作业控制（设计 042 Phase 3B）
author: [agent]
created_at: 2026-12-04T14:22:00+08:00
updated_at: 2026-12-04T14:22:00+08:00
design_doc: designs/042-next-stage-shell-and-agent-runtime.md
---

# PLAN-092 — 环境覆盖层、通用变量、线程安全环境表与完整作业控制（设计 042 Phase 3B）

## 1. 目标

落实 [设计 042](../../designs/042-next-stage-shell-and-agent-runtime.md) 方向一（翼 A）收官阶段 Phase 3B：
1. 重构 `ShellVars` 为线程安全会话私有环境表，彻底消除 `std::env::set_var` / `std::env::remove_var` 全局竞争，并在子进程启动时通过 `ProcessEnv` 显式注入；新增 `ENV_CONVERSIONS`（`env-conv`）结构化分隔符转换。
2. 实现可逆的 `overlay use / hide / list`（环境、PATH 与别名精确快照回滚）。
3. 实现 Fish 风格跨会话通用变量 `UniversalVars`（`set -U` / `set -Ux` / `unset -U`，基于原子写盘 + mtime 同步）。
4. 补齐完整作业控制：Windows Job Object（`KILL_ON_JOB_CLOSE` + `disown` 解除）、Unix 进程组（`setpgid` + `-pgid` 信号）、`disown`、`wait` 与 `$PIPESTATUS` / `${PIPESTATUS[i]}`。

## 2. 任务清单

- [ ] **T-01**：线程安全 `ShellVars`（零 `std::env::set_var`）、`ENV_CONVERSIONS` 与 `ProcessEnv` 子进程注入
- [ ] **T-02**：可逆 `overlay use / hide / list` 与 `env-conv` 命令
- [ ] **T-03**：Fish 风格跨会话 Universal 变量（`set -U` / `unset -U`）
- [ ] **T-04**：Windows Job Object / Unix 进程组、`disown`、`wait` 与 `$PIPESTATUS`
- [ ] **T-05**：全量测试验证、独立复审、路线图收口与归档合并

## 3. 验收标准

- **AC-01**：`ShellVars` 不再调用 `std::env::set_var` / `remove_var`，会话隔离且子进程通过 `ProcessEnv` 准确继承；`ENV_CONVERSIONS` 支持列表/字符串双向转换。
- **AC-02**：`overlay use` 与 `overlay hide` 精确恢复之前的环境变量、PATH 与别名状态，`overlay list` 展示当前覆盖层。
- **AC-03**：`set -U` / `set -Ux` / `unset -U` 在两个独立 `Shell` 实例间实时同步（基于持久化 JSON 与 mtime 检查）。
- **AC-04**：`disown`、`wait` 与 `$PIPESTATUS` / `${PIPESTATUS[i]}` 正常生效；Windows 绑定 Job Object（`disown` 可安全 detach），Unix 后台进程独立进程组。
- **AC-05**：`phase3b_shell`、`phase3a_engine`、`auto-shell --lib`、`ash --lib` 及 `ace_script`/`command_result`/`ace_reuse`/`ace_repl` 全部通过，独立复审无 workaround/泄漏/新警告，更新 `docs/roadmap.md`。

## 4. 验证命令

```bash
cargo test --manifest-path ash/Cargo.toml -p auto-shell --test phase3b_shell
cargo test --manifest-path ash/Cargo.toml -p auto-shell --test phase3a_engine
cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib
cargo test --manifest-path ash/Cargo.toml -p ash --lib
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script --test command_result --test ace_reuse --test ace_repl
```
