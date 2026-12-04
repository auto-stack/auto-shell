---
plan_id: PLAN-094
status: in_progress
feature_name: 一等闭包表达式引擎、完整值类型（DateTime/Binary/Range）、文本桥接命令与结构化 def（设计 042 Phase 3C）
author: [agent]
created_at: 2026-12-04T15:18:00+08:00
updated_at: 2026-12-04T15:18:00+08:00
design_doc: designs/042-next-stage-shell-and-agent-runtime.md
---

# PLAN-094 — 一等闭包表达式引擎、完整值类型、文本桥接命令与结构化 `def`（设计 042 Phase 3C）

## 1. 目标

落实 [设计 042](../../designs/042-next-stage-shell-and-agent-runtime.md) 方向一（翼 A）高阶深水区 Phase 3C：
1. 在 `parse_chain`、`parse_redirect`、`parse_args` 中补齐 `{ ... }` 花括号深度跟踪，并构建 `ash-core/src/pipeline/closure.rs` 闭包表达式引擎，支持 `{ |row| ... }` 闭包在 `each`、`par-each`、`where`、`insert`、`update` 及新增高阶算子 `reduce`、`window`、`chunks`、`skip-while`、`take-while`、`append`、`prepend`、`headers` 中运行。
2. 补齐 `DateTime`（`date now`/`to-record`/`format`/`humanize`/`add`/`sub`/`to-timezone`）、`Binary`（`bytes length`/`slice`/`hex`/`from-hex`/`starts-with`/`ends-with`/`contains`）与 `Range`（`range 1..5`/`1..=5`/`--step` 生成与管道切片）一等值类型命令。
3. 补齐文本→结构化桥接命令：`split column` / `split row`、`url parse` / `join` / `encode` / `decode`、`path parse` / `join` / `basename` / `dirname` / `exists` / `type` / `expand` / `relative-to`、`from-ssv`、`from-ini` 与 `from` 分发器。
4. 升级 `def` 为支持类型化参数、默认值、管道输入、`--help` 生成与 Tab 补全的结构化自定义命令（保留纯 AutoLang `fn` 编译路径兼容）。

## 2. 任务清单

- [x] **T-01**：花括号感知解析 + 闭包表达式引擎 + 升级 `each`/`par-each`/`where`/`insert`/`update` + 高阶算子（`reduce`/`window`/`chunks`/`skip-while`/`take-while`/`append`/`prepend`/`headers`）
- [x] **T-02**：一等值类型工具（`date` 子命令、`bytes`、`range`）
- [x] **T-03**：文本桥接命令（`split column`/`row`、`url`、`path`、`from-ssv`、`from-ini`、`from`）
- [x] **T-04**：结构化自定义 `def`（管道输入、`--help`、Tab 补全）
- [x] **T-05**：全量集成测试（`phase3c_closures_and_types`）与回归验证

## 3. 验收标准

- **AC-01**：`{ |r| r.size > 10kb && r.name =~ "rs$" }` 在管道与重定向解析中不误拆、`each`/`par-each`/`where`/`insert`/`update`/`reduce` 均可直接求值闭包。
- **AC-02**：`date`、`bytes`、`range` 全部支持原生 `run_atom` 并通过单元测试与集成测试。
- **AC-03**：`split column`/`row`、`url`、`path`（不破坏原有 `path add`/`path list`）、`from ssv`/`ini`/`json` 全部可用。
- **AC-04**：结构化 `def` 支持管道上游输入、参数默认值、`--help` 与补全候选项，且现有 AutoLang `def` 测试零回归。
- **AC-05**：`ash-core --lib`、`phase3c_closures_and_types`、`phase0a_hardening`、`phase3a_engine`、`phase3b_shell`、`ash --lib`、`ace_*`、`command_result` 通过，零新增编译警告。
