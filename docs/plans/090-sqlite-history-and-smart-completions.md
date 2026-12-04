---
plan_id: PLAN-090
status: in_progress
feature_name: SQLite 结构化历史、外部补全协议与管道字段补全
author: [agent]
created_at: 2026-12-04T13:20:00+08:00
updated_at: 2026-12-04T13:20:00+08:00
design_doc: designs/042-next-stage-shell-and-agent-runtime.md
---

# PLAN-090 — SQLite 结构化历史、外部补全协议与管道字段补全（设计 042 Phase 2B）

## 1. 目标

落实 [设计 042](../../designs/042-next-stage-shell-and-agent-runtime.md) 方向一（翼 A）Phase 2B：
1. 将交互历史升级为 SQLite 结构化存储（记录 `cwd`、`exit_status`、`duration_ms`、`session_id`、`timestamp`），支持旧文本历史一次性平滑迁移、`--private` 内存隐私模式、`Alt+Up`/`Alt+.` 参数拾取，以及结构化 `history` 命令（可直接 `history | filter .exit_code != 0`）。
2. 接入 Carapace / Fish 外部补全协议（带 500ms 硬超时与 `OnceLock` 探测缓存）。
3. 利用 `AtomType` schema 实现管道下游字段名感知补全（`ls | filter .<Tab>`、`ps | sort .c<Tab>`、`ls | select name | where <Tab>`）。

## 2. 任务清单

- [ ] **T-01**：SQLite 结构化历史引擎、`history` 命令、`AshSqliteHistory`、`--private` 与 `Alt+Up`/`Alt+.`
- [ ] **T-02**：Carapace / Fish 外部补全协议桥接（`external_completer.rs` + `engine.rs` + `config.rs`）
- [ ] **T-03**：管道 `AtomType` 字段名感知补全（`ash-core/src/completions/pipeline_fields.rs` + `mod.rs`）
- [ ] **T-04**：全量测试验证、独立复审与归档合并

## 3. 验收标准

- **AC-01**：`HistoryStore` 支持 WAL 模式、旧文本迁移、`in_memory`、上下文回写、结构化检索与参数 token 提取；`history` 命令返回 `AtomType::Table`。
- **AC-02**：`AshSqliteHistory` 实现 `reedline::History`，`Repl` 支持 `--private` 并自动回写 `cwd`/`exit_status`/`duration`；`Alt+Up`/`Alt+.` 可循环插入历史末尾参数。
- **AC-03**：`external_completer` 正确解析 Carapace JSON 与 Fish `complete -C` 输出，500ms 超时必杀子进程，`"off"` 零子进程开销。
- **AC-04**：`pipeline_fields` 覆盖 `FileList`/`ProcessList`/`DiskEntry`/`CpuInfo`/`MemoryInfo`/`MatchList`/`CountResult`/`history`/`env`/`path` 等上游字段推断与 `select` 列收窄，接入 `get_completions_with_context`。
- **AC-05**：`auto-shell`、`ash --lib` 及 `ace_script`/`command_result`/`ace_reuse`/`ace_repl` 通过，独立复审无 workaround/死锁/新警告。

## 4. 验证命令

```bash
cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib history_store
cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib external_completer
cargo test --manifest-path ash/Cargo.toml -p auto-shell
cargo test --manifest-path ash/Cargo.toml -p ash --lib
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script --test command_result --test ace_reuse --test ace_repl
```
