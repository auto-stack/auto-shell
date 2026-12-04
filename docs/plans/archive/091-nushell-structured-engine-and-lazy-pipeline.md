---
plan_id: PLAN-091
status: completed
feature_name: Nushell 级结构化数据引擎、全懒流式管道与流分离（设计 042 Phase 3A）
author: [agent]
created_at: 2026-12-04T13:54:00+08:00
updated_at: 2026-12-04T14:18:00+08:00
design_doc: designs/042-next-stage-shell-and-agent-runtime.md
---

# PLAN-091 — Nushell 级结构化数据引擎、全懒流式管道与流分离（设计 042 Phase 3A）

## 1. 目标

落实 [设计 042](../../designs/042-next-stage-shell-and-agent-runtime.md) 方向一（翼 A）Phase 3A：
1. 引入一等 `Filesize` / `Duration` 单位解析与格式化，升级 `CmpOp` 与管道 DSL（`=~`/`!~`/`in`/`not-in`、`[a, b]` 列表字面量），并补齐 `LazyNode` 剩余 5 个算子（`FilterAll`/`FilterAny`/`Map`/`SkipBack`/`Reverse`），实现全 16 算子纯懒执行。
2. 升级 `where`、`each` 与参数解析器，新增 Nushell 核心结构化命令：`par-each`、`parse`、`detect columns`、`flatten`、`transpose`、`rename`、`reject`、`compact`、`default`、`upsert`、`join`、`merge`、`complete`。
3. 在解析器与执行器中实现流分离操作符 `e|`（stderr 管道）与 `o+e|`（合并 stdout+stderr 管道）。
4. 将 `head`、`tail`、`cat`、`wc`、`grep` 升级为大文件流式读取与原生 `run_atom`，减少 `PipelineData` 桥接往返。

## 2. 任务清单

- [x] **T-01**：一等单位（`units.rs`）、升级 `operators.rs`/`pipe_stages.rs` 与全 16 算子纯懒 `LazyNode`
- [x] **T-02**：参数解析增强、升级 `where`/`each` 与新增结构化命令（`par-each`/`parse`/`detect`/`table_ops`/`complete`）
- [x] **T-03**：`e|` 与 `o+e|` 流分离操作符（`pipeline.rs`/`external_stream.rs`/`external.rs`/`shell.rs`）
- [x] **T-04**：`head`/`tail`/`cat`/`wc`/`grep` 大文件流式读取与原生 `run_atom`
- [x] **T-05**：全量测试验证、独立复审与归档合并

## 3. 验收标准

- **AC-01**：`units.rs` 正确解析 `10kb`/`10.mb`/`1.5gb`/`500ms`/`5sec`/`2hr` 等单位；`CmpOp` 支持 `=~`/`!~`/`in`/`not-in`；`LazyNode` 16 个算子无任何 eager `operators::apply` 回退。
- **AC-02**：`where` 支持多类型比较、正则、`in`/`not-in`、嵌套路径与复合 `and`/`or`；`each` 支持模板插值；`par-each`/`parse`/`detect columns`/`flatten`/`transpose`/`rename`/`reject`/`compact`/`default`/`upsert`/`join`/`merge`/`complete` 全部注册并原生支持 `run_atom`。
- **AC-03**：`e|` 与 `o+e|` 在 `parse_chain` 中无误匹配，`Shell` 可实际将外部命令的 `stderr` 或 `stdout+stderr` 管道给下游结构化命令/文本命令。
- **AC-04**：`head`/`tail`/`cat`/`wc`/`grep` 通过 `BufReader` / `Seek` 流式处理大文件与 `ExternalStream`，不一次性 `read_to_string` 整文件。
- **AC-05**：`phase3a_engine`、`auto-shell --lib`、`ash --lib` 及 `ace_script`/`command_result`/`ace_reuse`/`ace_repl` 通过，独立复审无 workaround/死锁/新警告。

## 4. 验证命令

```bash
cargo test --manifest-path ash/Cargo.toml -p auto-shell --test phase3a_engine
cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib
cargo test --manifest-path ash/Cargo.toml -p ash --lib
cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script --test command_result --test ace_reuse --test ace_repl
```

## 5. 验证与独立复审结果

- **测试结果**：
  - `phase3a_engine`：6/6 passed（单位解析、`=~`/`!~`/`in`/`not-in`、全 16 算子纯懒等价性 + `predicate_pushdown`、`where`/`each`/`par-each`/`parse`/`detect columns`/`flatten`/`transpose`/`rename`/`reject`/`compact`/`default`/`upsert`/`join`/`merge`/`complete`、`e|`/`o+e|`、流式 `head`/`tail`/`wc`/`grep`/`cat`）。
  - `ash --lib`：146/146 passed。
  - `auto-shell --lib`：771 passed, 1 pre-existing failed（`shell::tests::test_auto_expression_execution`，`main` 基线同现）。
  - `ace_repl` 6/6、`ace_reuse` 2/2、`ace_script` 27/27、`command_result` 4/4 全部通过。
- **独立复审**：`research` 独立复审提出的 3 处卫生问题（`lazy.rs` 测试导入、移除 `par_each.rs` 未使用导入与 `shell.rs` 死代码）已全部修复并复跑 `phase3a_engine`（6/6）通过，零新增警告。
