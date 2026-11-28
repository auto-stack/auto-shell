# Spec：ash 脚本运行时——引擎选路与 ACE/AV 候选路径

- 规范 ID：`docs/specs/script-runtime.md`（SD-01，PLAN-084 建立；本仓首个 module Spec）
- 实现：`ash/auto-shell/src/script_engine.rs`、`ash/auto-shell/src/script_engine_av.rs`、`ash/auto-shell/src/shell.rs`（`execute_script_content_as`、`execute_capture_for_av`、`execute_query_for_av`）、`ash/auto-shell/src/host.rs`（退出锁存）、`ash/ash/src/main.rs`
- 设计依据：[设计 041](../../designs/041-ace-script-runtime.md)、[设计 039](../../designs/039-shell-structured-interop.md)
- 状态：部分交付。引擎选路、预处理复用、错误映射、观察面、平台契约、Shell 宿主回调与结构化值已实测；交互会话与执行中取消尚未接入，逐项见 §7。来源计划：[PLAN-084](../plans/084-ace-av-script-pilot.md) §8。宿主回调车道由 auto-lang 的 PLAN-1150 交付。

## 1. 范围

约束 `ash -s` 与 `ash <script>` 用哪个引擎求值 Auto 脚本，以及显式选择 ACE/AV 候选路径时的输入、输出、结局和支持范围。不约束 `ash -c`（Rust 命令路径）、命令管道与 Atom 数据面，也不承诺旧脚本在 AV 上的完整兼容。

## 2. 引擎选路

| 项 | 契约 |
|---|---|
| 标志 | `--script-engine <autovm\|av>`，全局，可出现在命令行任意位置 |
| 默认 | `autovm`：持久 AutoVM 会话，行为与本规范建立前一致 |
| 候选 | `av`：经 `auto_lang_ace_host::shell_bridge::run_shell_script`（auto-lang PLAN-1150）显式执行。脚本按普通 Auto 源码车道编译，顶层语句就是脚本体 |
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

一次 `run_shell_script` 调用：ash 把宿主借给桥，在调用方线程同步执行一次。console 的授权来自请求的 `console` 标志；ash 不传 grants、argv、stdin 文本与额外能力位（传了会被桥具名拒绝）。脚本的前端（编译、实例化、降级、校验）在标准 VM 栈的线程上进行。

| AV 结局 | stdout 与 stderr | 退出码 |
|---|---|---|
| `Success` | console 字节按捕获原样写入，含 `shell_run` 的输出，按程序顺序 | 0 |
| `exit(code)`（`av.exit`） | 已捕获的 console 字节先写出，stderr 没有附加行 | 脚本自己的 `code`，经 Shell 既有的退出锁存 |
| `Diagnostic`、`Denied`、`ResourceDenied`、其余 `HostFailure` | console 字节照常写出；stderr 追加一行 `Error: script engine 'av': <stage> diagnostic `<code>` (line N of the rewritten program): <message>` | 1 |
| `Cancelled` | 同上一行。当前不可达：ash 尚未传入取消标志（§7） | 1 |

- 两个流分别缓冲，先写全部 stdout 再写全部 stderr，`print` 与 `eprint` 的交错顺序不保留。
- 空脚本或仅含注释的脚本：无输出，退出码 0。
- 诊断里的行号指改写后的程序。收集模式把空行与注释行保留为空行，所以多数情况下它与原脚本的行号一致。
- 零回退：`av` 上的任何失败都不会重试 AutoVM 或系统 Shell。

## 5. 观察面

设置 `ASH_ENGINE_TRACE=<file>` 后，每次脚本引擎派发向该文件追加一行：

```
engine=<autovm|av> entry=<stdin|file|repl|command> outcome=<…>
```

`outcome` 为 `ok`、`error`、`empty`、`unsupported/heredoc`、`exit/<code>`，或失败的 `<stage>/<code>`（如 `bind/source.undefined`、`run/av.trap/DivByZero`、`resource/InstrSteps`）。未设置时不记录任何内容。它是引擎归属与零回退的判据。

## 6. 宿主回调与值

回调经同一个 Shell、沿默认引擎原生所走的路径执行，所以策略、参数插值与渲染不随引擎变。

| 回调 | 在 `av` 上的行为 |
|---|---|
| `system(cmd)` | 经 Shell 执行（纯文本渲染，`$1`/`$@`/`$VAR` 先插值），返回捕获的 stdout，去掉末尾的全部换行 |
| `shell_query(cmd)` | 经 Shell 的查询路径取管道末段的结构化值，按 `to_json` 的渲染交回记录列表；脚本可 `rows[0].name` |
| `shell_run(cmd)` | 经 Shell 执行并捕获；输出由执行器写进本次运行的 console，按程序顺序；返回退出码 |
| `system_status()` | Shell 上一次执行的退出码，`system` 与 `shell_query` 执行的命令都算 |
| `export(k, v)` | 写入 Shell 的环境 |
| `exit(code)` | 终止脚本，CLI 以 `code` 退出 |

权限与失败：

- 策略拒绝（如 `--read-only` 下的写命令）：Shell 的策略检查在派发前拦下命令，不产生副作用。在 `av` 上拒绝作为宿主的拒绝交回，脚本以 `run/av.error` 的诊断结束（`shell.denied: ` 加 Shell 自己的原因），CLI 退出 1，其后的语句不执行。默认引擎下同一命令打印同一行拒绝后按空输出继续、退出 0；这是既有行为，本规范不改，用例里留有对照。
- 宿主失败（如找不到命令）：同样结束脚本，诊断带 `shell.failed: ` 加 Shell 的原因，退出 1。
- 命令非零退出不是错误：`system()` 照常返回输出，退出码经 `system_status()` 可读。
- 这些路径都不重试别的引擎。

结构化值的边界：

- 记录列表是动态值：可按下标与字段名读。成员要先进文本拼接才能 `print`（`rows[0].name + ""`）；它没有 `.len()`，不能 `for … in`，不能直接作为 `print` 的实参——这些是绑定期诊断。
- 空查询是成功的空列表，脚本继续。
- 每次调用交回的文本至多 1 MiB（auto-lang 的上限），超限是资源拒绝，不截断成成功。

## 7. 支持范围

| 契约面 | 状态 | 说明 |
|---|---|---|
| 引擎选路 | 已实测（Windows x64） | §2。「标志不进入 `$@`」只经代码路径，未单独实测 |
| 预处理复用 | 已实测 | §3。默认引擎下 35 个示例脚本冒烟通过 |
| 错误与退出 | 已实测 | §4 |
| 观察面 | 已实测 | §5 |
| 方言 | 子集 | 见下方「`av` 当前的方言」 |
| Shell 宿主回调 | 已实测 | §6。六个回调都经 Shell 执行；策略拒绝与宿主失败结束脚本 |
| 结构化值 | 已实测，有边界 | §6。记录可按下标与字段名读；动态值上的限制如上 |
| 会话 | 未支持 | 交互式多轮状态。公开会话车道只携带 int/bool（ACE-SES-1、ACE-SES-2） |
| 取消 | 未接入 | AV 的取消标志在执行中可被观察，但 ash 尚未把 Ctrl-C 接到这条路径 |
| 预算 | 固定 | 指令步数上限 100 万（超限得 `resource/InstrSteps`），每次调用的文本 1 MiB，公开请求面只能调整墙钟（ACE-LIM-1） |
| 平台 | Windows x64 | `auto-lang-ace-host` 只在 Windows 编译。其他目标上 `av` 路径具名拒绝，该分支未实测 |

`av` 当前的方言（普通 Auto 源码车道的顶层语句）：

- 可用：顶层 `var`（int、float、str、bool 推断）与重新赋值，`let` 声明的不可重新赋值；`print`/`eprint`；字符串拼接与 `==`；`&&`、`||`、`!`；`if/else`；`for <条件> {}` 与 `for x in 0..2 {}`；带类型标注的 `fn`、无类型参数且隐式或显式返回的 `fn`；带类型的闭包 `fn(x int) int {…}`；f-string（插值写 `${name}`，`{name}` 是字面量）；列表字面量与下标、`.len()`；`.split()`、`.to_upper()`；`try/finally`；`//` 与 `#` 注释；UTF-8 文本。函数声明可以出现在顶层语句之后。
- 不可用，都是具名诊断：`while`（`text/source.unsupported`）；无类型闭包 `fn(x) {…}`（`text/source.syntax`）；对列表字面量 `for … in`（`bind/source.iterate-scrutinee`）；`.to_uint()`（`bind/source.legacy-to-uint`，改用 `.parse_u64()`）；文本与整数相加（`verify/source.type-mismatch`）；字符串下标（`bind/source.index-base`）；给 `let` 重新赋值（`verify/verify.immutable-write`）；把动态值直接传给 `print` 或在它上面取 `.len()`。
- `try/catch` 能编译并运行，但语言陷阱（如除零）不会被接住（`run/av.trap/DivByZero`）。
- 整数除法截断。

缺口编号的定义、最小复现与归属见 PLAN-084 §8.4。

## 8. 验证入口

- `cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script`：经真实 `ash` 进程覆盖 §2～§7，每条断言对应一行契约。V-01 是 `v01_pilot_script_runs_on_av_from_stdin_and_file`，V-02 是 `v02_permission_empty_query_and_errors_are_told_apart_without_fallback`。
- `cargo test --manifest-path ash/Cargo.toml -p auto-shell`：选路类型的单元用例，以及默认引擎下的脚本回归。
