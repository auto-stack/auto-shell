# Spec：ash 结构化单条前台命令结果（Command Result v1）

- 规范 ID：`docs/specs/command-result.md`（SD-01，PLAN-087 建立）
- 实现：`ash/auto-shell/src/command_result.rs`、`ash/auto-shell/src/shell.rs`（`Shell::execute_command_result`、`Shell::execute_command_result_for_av`）、`ash/auto-shell/src/script_engine_av.rs`（`ShellCallbacks::exec`）、`ash/ash/src/main.rs`（`--result-json`）。
- 上游宿主契约：auto-lang `shell.host/1` 内建 `shell_exec(cmd str) -> Dyn`（`auto.shell.exec.v1`），定义于 `experimental/ace/crates/core/src/source/shell_ops.rs`、`experimental/ace/crates/av-core/src/shell_host.rs`、`crates/auto-lang-ace-host/src/shell_bridge.rs`。
- 设计依据：[设计 039](../../designs/039-shell-structured-interop.md)、[PLAN-087](../plans/archive/087-structured-command-result.md)。

## 1. 范围

提供一条显式的单条前台命令结构化执行路径：

- CLI：`ash --result-json -c <命令>`
- AV 脚本：`shell_exec(<命令>)`（需要 `shell.host/1` 能力）

管道分段状态、重定向、后台任务与终端直连不在此接口范围；既有 `ash --json -c`（Atom 数组输出）与 `system()` / `>` 的原有行为保持不变。

## 2. 输入校验（启动前拒绝）

输入必须被 `parse_single_foreground` 识别为单条普通前台命令：

- 引号内（`'...'` 或 `"..."`）的元字符（`|`、`>`、`<`、`&`、`;` 等）作为普通字面量参数传递，不触发拒绝。
- 未加引号的管道（`|`）、重定向（`>`、`>>`、`<`、`2>`、`2>&1`）、后台任务（`&`）、命令串接（`&&`、`||`、`;`）、命令替换（`$(...)`、反引号）或多行文本在启动任何子进程前以 `unsupported_syntax` 拒绝。
- 空命令或未闭合引号在启动前以 `invalid_input` 拒绝。
- 参数经 Shell 既有 `expand_globs` 展开，并在启动前经过 `SecurityPolicy::check` 与审计记录。被策略拒绝时返回 `denied`（`exit_code: null`），不产生任何文件或进程副作用。
- 外部命令直接通过 `std::process::Command` 启动（`stdin = null`、`stdout = piped`、`stderr = piped`），**禁止**在失败或找不到程序时回退到 PowerShell、CMD 或 `/bin/sh`。

## 3. JSON v1 契约与资源边界

CLI 输出单行 JSON 到 `stdout`（命令自身的 `stderr` 收录在结果对象的 `stderr` 字段中，不混入 `ash` 的 `stderr`）；AV 脚本通过 `shell_exec` 读取同构 `Dyn` 对象：

```json
{
  "version": 1,
  "outcome": "exited | denied | not_found | cancelled | resource_exceeded | invalid_utf8 | invalid_input | unsupported_syntax | failed",
  "exit_code": 7,
  "stdout": "out",
  "stderr": "err",
  "diagnostic": null
}
```

- `exit_code`：仅当 `outcome == "exited"` 时为整数（包括非零退出码如 `7`），否则为 `null`。
- `diagnostic`：仅当 `outcome != "exited"` 时为 `{"code": "<named-code>", "message": "<detail>"}`，否则为 `null`。
- **字节预算**：`MAX_RESULT_BYTES = (1 << 20) - 4096`（`1_044_480` 字节，即 1 MiB ACE `auto.json.parse.v1` 文本上限扣除 4 KiB JSON 信封余量），覆盖 `stdout.len() + stderr.len()` 原始字节总和。双流并发读取；恰满上限成功，超出一字节或触发取消时立即终止并回收（`kill` + `wait`）在途子进程，分别返回 `resource_exceeded` 或 `cancelled`。
- **UTF-8 校验**：任意流包含非法 UTF-8 时具名失败返回 `invalid_utf8`，不截断也不做 lossy 替换。

## 4. CLI 退出码映射与 AV 读取惯用法

| `outcome` | `ash --result-json -c` 退出码 | 说明 |
|---|---|---|
| `exited` | 子进程自身 `exit_code` | 如子进程退出 7，CLI 退出 7 |
| `invalid_input` / `unsupported_syntax` | 2 | 用法/语法拒绝；与 `--json` 联用或缺少 `-c` 同样退出 2 |
| `not_found` | 127 | 程序不存在，未做平台解释器回退 |
| `cancelled` | 130 | 运行取消并已回收子进程 |
| `denied` / `resource_exceeded` / `invalid_utf8` / `failed` | 1 | 策略拒绝、预算超限、编码错误或启动失败 |

AV 脚本中 `shell_exec` 返回 `VT::Dyn`：
- 分支比较：`res.outcome == "exited"`、`res.exit_code == 7`（单侧 `Dyn` 自动强转）。
- 文本读取与拼接：`res.stdout + ""`、`res.stderr + ""`、`res.diagnostic.code + ""`。
- 转整数：`var code_i = res.exit_code + 0; code_i.to_str()`。

## 5. 验证入口

- `cargo test --manifest-path ash/Cargo.toml -p ash --test command_result`（4/4，使用独立编译的确定性辅助程序覆盖 V-01～V-04）。
- `cargo test --manifest-path experimental/ace/Cargo.toml -p ace-core --lib shell_ops`（5/5）。
- `cargo test -p ace-av-core --lib shell_host`（18/18）与 `cargo test -p auto-lang-ace-host --lib`（1/1）。
