---
plan_id: PLAN-094
status: completed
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

## 4. 验证与独立复审结果

- **独立复审与修复**：`research` 独立复审提出的 8 项阻断与 5 项建议已全部修复并复测通过：
  1. 移除 `value_types.rs`、`bridge_ops.rs` 未使用 `Atom` 导入（零新增警告）。
  2. 修复 `closure.rs`、`value_types.rs` (`decode_hex`)、`date.rs` (`to-timezone` / `format`) 的 UTF-8 字符边界 panic 及非法参数校验。
  3. 修复 `par_each.rs` 闭包错误静默吞错（改为传播 `Result`）。
  4. `closure.rs` 实现真正短路求值（`Parser.eval` 门控 `&&`/`||` 与 `if/else` 未命中分支）、整数溢出保护（`checked_div`/`checked_rem`/`saturating_neg`/`saturating_abs`）、未闭合字符串报错与 `Double`/`USize`/`Byte` 变体支持，并补齐 `${var}` 语法。
  5. 移除 `split.rs` 的 `.passthrough_flags()` 并修复 `split -l 2` 管道参数解析回归。
  6. `pipeline.rs` 与 `redirect.rs` 改为 `usize` 深度计数并处理双引号内转义 `\"`。
  7. 将 `Shell::custom_def_signatures()` / `custom_def_names()` 实时同步到交互式 `ShellCompleter` 与实时高亮上下文。
  8. `custom_def.rs` 改为单遍边界感知 `expand_body` 并修复空格分隔带类型参数解析；`expand_variables` 修复无空格 `{ |x| $x}`、引号内 `}` 与 `${x}` 保护；`expand_braces` 跳过完整闭包块；`cmd_def` 清理过期条目并更新 `classify_is_external`；`range`/`window`/`from-ssv` 严格校验数值选项。
- **测试结果**：
  - `ash-core --lib`：**411/411 passed**（零失败）。
  - `phase3c_closures_and_types`：**6/6 passed**；`phase0a_hardening`：**3/3 passed**；`phase3a_engine`：**6/6 passed**；`phase3b_shell`：**4/4 passed**。
  - `ace_script`：**27/27 passed**；`command_result`：**4/4 passed**。
  - `auto-shell --lib`：772 passed（仅 1 个 `main` 基线原有上游 `test_auto_expression_execution`）；`ash --lib`：145 passed（1 个 `main` 基线原有同毫秒时间戳竞态 `spill_writes_readable_unique_files`，单独运行通过）。
