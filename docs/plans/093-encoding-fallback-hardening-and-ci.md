---
plan_id: PLAN-093
status: in_progress
feature_name: 工程止血：Windows CP936 编码自适应、Fallback 引号加固与 CI 全量化（设计 042 Phase 0A）
author: [agent]
created_at: 2026-12-04T14:47:00+08:00
updated_at: 2026-12-04T14:47:00+08:00
design_doc: designs/042-next-stage-shell-and-agent-runtime.md
---

# PLAN-093 — 工程止血：Windows CP936 编码自适应、Fallback 引号加固与 CI 全量化（设计 042 Phase 0A）

## 1. 目标

落实 [设计 042](../../designs/042-next-stage-shell-and-agent-runtime.md) 共享内核 Phase 0A 止血项：
1. 引入控制台代码页探测与 `encoding_rs` 自适应解码（`ash-core/src/cmd/encoding.rs`），在保留 UTF-8 快速路径的同时修复中文 Windows（CP936/GB18030）外部命令输出乱码与 `BufReader::lines()` `InvalidData` 截断问题。
2. 修复 `ash-core/src/cmd/external.rs` 全部 5 处 PowerShell 与 5 处 Unix shell fallback 拼接漏洞，统一采用安全单引号转义构建函数（`build_powershell_command` / `build_posix_command`）。
3. 修复 `ash-core/src/pipeline/batom.rs:1160` 测试编译错误，将 `ash` bin 测试与 Phase 0A/3A/3B 集成测试纳入 `.github/workflows/ci.yml`，并刷新 `docs/roadmap.md` 现状对比矩阵。

## 2. 任务清单

- [x] **T-01**：Windows 控制台代码页自适应解码（`ash-core/src/cmd/encoding.rs` + `external.rs` / `external_stream.rs` / `shell.rs` 接入）
- [x] **T-02**：平台 Fallback 引号与注入加固（`build_powershell_command` / `build_posix_command` 覆盖全部 10 处 fallback）
- [x] **T-03**：修复 `ash-core` 基线测试编译、升级 `.github/workflows/ci.yml` 与刷新 `docs/roadmap.md`
- [x] **T-04**：新增 `phase0a_hardening` 集成测试与全量验证

## 3. 验收标准

- **AC-01**：`decode_with_codepage` 优先走 UTF-8 快速路径，非 UTF-8 字节按控制台代码页（CP936/GB18030/Big5/Shift-JIS 等）无损解码；`DecodedLines` 不因 CP936 字节抛出 `InvalidData`；`command_result.rs` 严格 UTF-8 契约不受影响。
- **AC-02**：`external.rs` 全部 10 处平台 fallback 均使用 `build_powershell_command` / `build_posix_command`，对 `; echo PWNED`、`$(whoami)`、`$env:PATH`、反引号、引号与空格免疫。
- **AC-03**：`cargo test --manifest-path ash-core/Cargo.toml --lib` 编译并通过；`.github/workflows/ci.yml` 覆盖 `ash` bin 与 `phase0a_hardening`/`phase3a_engine`/`phase3b_shell`；`docs/roadmap.md` 反映 PLAN-089..093 状态。
- **AC-04**：`phase0a_hardening`、`phase3a_engine`、`phase3b_shell`、`ash --lib`、`ace_script`、`command_result`、`ace_reuse`、`ace_repl` 全部通过，零新增警告。

## 4. 验证命令

```bash
cargo test --manifest-path ash-core/Cargo.toml --lib
cargo test --manifest-path ash/Cargo.toml -p auto-shell --test phase0a_hardening --test phase3a_engine --test phase3b_shell
cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib
cargo test --manifest-path ash/Cargo.toml -p ash --lib
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script --test command_result --test ace_reuse --test ace_repl
```
