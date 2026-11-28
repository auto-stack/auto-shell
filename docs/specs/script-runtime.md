# Spec：ash 脚本运行时——引擎选路与 ACE/AV 候选路径

- 规范 ID：`docs/specs/script-runtime.md`（SD-01，PLAN-084 建立；本仓首个 module Spec）
- 实现：`ash/auto-shell/src/script_engine.rs`、`ash/auto-shell/src/script_engine_av.rs`、`ash/auto-shell/src/shell.rs`（`execute_script_content_as`）、`ash/ash/src/main.rs`
- 设计依据：[设计 041](../../designs/041-ace-script-runtime.md)、[设计 039](../../designs/039-shell-structured-interop.md)
- 状态：部分交付。引擎选路、预处理复用、错误映射、观察面与平台契约已实测；Shell 宿主回调、结构化值、会话与取消尚未接入，逐项见 §6。来源计划：[PLAN-084](../plans/084-ace-av-script-pilot.md) §8

## 1. 范围

约束 `ash -s` 与 `ash <script>` 用哪个引擎求值 Auto 脚本，以及显式选择 ACE/AV 候选路径时的输入、输出、结局和支持范围。不约束 `ash -c`（Rust 命令路径）、命令管道与 Atom 数据面，也不承诺旧脚本在 AV 上的完整兼容。

## 2. 引擎选路

| 项 | 契约 |
|---|---|
| 标志 | `--script-engine <autovm\|av>`，全局，可出现在命令行任意位置 |
| 默认 | `autovm`：持久 AutoVM 会话，行为与本规范建立前一致 |
| 候选 | `av`：经 `auto-lang-ace-host` 的公开 console 车道显式执行 |
| 未知名或缺值 | stderr 输出 `ash: --script-engine: …`，退出码 2，脚本不执行 |
| 脚本参数 | 标志及其值不是脚本参数，不出现在 `$@` |
| `ash -c` | Rust 命令路径，不受标志影响 |
| 交互式会话 | 尚不支持 `av`。`ash --script-engine av` 没有脚本入口时具名拒绝，退出码 2 |

选路永不隐式发生：引擎只由这个标志决定，失败不会改选另一个引擎。

## 3. 入口与预处理

- 入口有 `ash -s`（stdin）与 `ash <script>`（文件；`source` 内建命令走同一入口）。
- 两个引擎共用同一个预处理遍。`>` 五形态按设计 039 展开为 `shell_run(..)` 与 `shell_query(..)`，空行与注释行的处理不变。
- `autovm`：Auto 块按遍历顺序逐块送入会话，这是历史行为。
- `av`：整份脚本汇成一个程序（收集模式），遍历结束后执行一次。因此必须在预处理期执行的 heredoc 命令行无法保持输出顺序，在 `av` 上被具名拒绝。

## 4. `av` 路径的执行与结局

一次 `run_ace` 请求：console 车道，授权 `console.stdout` 与 `console.stderr`，在调用方线程同步执行。

| AV 结局 | stdout 与 stderr | 退出码 |
|---|---|---|
| `Success` | console 字节按捕获原样写入 | 0 |
| `Diagnostic`、`Denied`、`ResourceDenied`、`HostFailure` | console 字节照常写出；stderr 追加一行 `Error: script engine 'av': …` | 1 |
| `Cancelled` | 同上一行。当前不可达：ash 尚未传入取消标志（§6） | 1 |

- 两个流分别缓冲，先写全部 stdout 再写全部 stderr，`print` 与 `eprint` 的交错顺序不保留。
- 空脚本或仅含注释的脚本：无输出，退出码 0。
- 诊断里的行号指改写后的程序。收集模式把空行与注释行保留为空行，所以多数情况下它与原脚本的行号一致。
- 零回退：`av` 上的任何失败都不会重试 AutoVM 或系统 Shell。宿主回调名出现在诊断里时，诊断附一句说明，指向 PLAN-084 的缺口编号。

## 5. 观察面

设置 `ASH_ENGINE_TRACE=<file>` 后，每次脚本引擎派发向该文件追加一行：

```
engine=<autovm|av> entry=<stdin|file|repl|command> outcome=<…>
```

`outcome` 为 `ok`、`error`、`empty`、`unsupported/heredoc`，或失败的 `<stage>/<code>`（如 `bind/source.undefined`）。未设置时不记录任何内容。它是引擎归属与零回退的判据。

## 6. 支持范围

| 契约面 | 状态 | 说明 |
|---|---|---|
| 引擎选路 | 已实测（Windows x64） | §2。「标志不进入 `$@`」只经代码路径，未单独实测 |
| 预处理复用 | 已实测 | §3。默认引擎下 35 个示例脚本冒烟通过 |
| 错误与退出 | 已实测 | §4 |
| 观察面 | 已实测 | §5 |
| 方言 | 子集 | 见下方「`av` 当前的方言」 |
| Shell 宿主回调 | 未支持 | `system`、`system_status`、`shell_query`、`shell_run`、`export`、`exit` 在 `av` 上没有车道：含它们的脚本在绑定期整体拒绝（ACE-CB-1、ACE-CB-2）。仓内示例脚本全部依赖它们 |
| 结构化值 | 未支持 | 记录字段不能作为文本读取，`rows[0].name` 不可用（ACE-REC-1） |
| 会话 | 未支持 | 交互式多轮状态。公开会话车道只携带 int/bool（ACE-SES-1、ACE-SES-2） |
| 取消 | 未接入 | AV 的取消标志在执行中可被观察，但 ash 尚未把 Ctrl-C 接到这条路径 |
| 预算 | 固定 | 指令步数上限 100 万，公开请求面只能调整墙钟（ACE-LIM-1） |
| 平台 | Windows x64 | `auto-lang-ace-host` 只在 Windows 编译。其他目标上 `av` 路径具名拒绝，该分支未实测 |

`av` 当前的方言（console 车道的顶层语句）：

- 可用：顶层 `var`（int、str、bool 推断）与重新赋值；`print`/`eprint`；字符串拼接与 `==`；`&&`、`||`、`!`；`if/else`；带类型标注的 `fn` 与调用；`for <条件> {}`；`.len()`；`//` 注释；UTF-8 文本。
- 不可用：无类型参数或隐式返回的 `fn`；闭包值（`fn` 表达式）；`try`、`catch`、`finally`；`while`；`for … in`；列表字面量；浮点字面量；`.split()`、`.lines()`、`.to_uint()`；动态字段访问。
- 约束：函数声明必须排在顶层语句之前（`source.entry-order`）。所有权检查生效：把借用的字符串参数当作自有值返回会被拒绝（`verify.ownership-required`）。整数除法截断。

缺口编号的定义、最小复现与归属见 PLAN-084 §8.4。

## 7. 验证入口

- `cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script`：经真实 `ash` 进程覆盖 §2～§6，每条断言对应一行契约。
- `cargo test --manifest-path ash/Cargo.toml -p auto-shell`：选路类型的单元用例，以及默认引擎下的脚本回归。
