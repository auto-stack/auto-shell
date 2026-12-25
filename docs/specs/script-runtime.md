# Spec：ash 脚本运行时——引擎选路与 ACE/AV

- 规范 ID：`docs/specs/script-runtime.md`（SD-01，PLAN-084 建立；本仓首个 module Spec；PLAN-086 扩展至 Linux x64）
- 实现：`ash/auto-shell/src/script_engine.rs`、`script_engine_av.rs`、`script_session.rs`、`shell.rs`、`host.rs`、`signal.rs`，以及 CLI 的 `ash/ash/src/main.rs`、`frontend/repl.rs`。AI 工作线程的选路见 `ash/auto-shell/src/ash_command_tool.rs`。
- 设计依据：[设计 041](../../designs/041-ace-script-runtime.md)、[设计 039](../../designs/039-shell-structured-interop.md)
- 依据：[PLAN-084](../plans/archive/084-ace-av-script-pilot.md)、[PLAN-085](../plans/archive/085-ace-av-windows-entrypoints.md)、PLAN-086 与 PLAN-986 的 Windows CLI 默认切换。auto-lang 的 PLAN-1150 提供宿主回调，PLAN-1157 提供状态携带。

## 1. 范围

覆盖 Windows x64 与 Linux x64 `ash` CLI 及 Rust `auto_shell::Shell` 的 Auto 脚本和表达式入口。保留现行发布默认与平台范围（macOS 待实机验证）。旧脚本语义和语言能力差额见 §7。纯 Rust 命令及 Atom 管道仍使用 Shell 自身执行路径。

## 2. 引擎选路

| 项 | 契约 |
|---|---|
| 标志 | `--script-engine <autovm\|av>`，全局，可出现在命令行任意位置 |
| 默认 | Windows `ash` CLI 选 `av`，包括无参数启动。其他平台的 CLI 与 Rust `Shell::new()` 选 `autovm`。显式标志优先于 CLI 默认 |
| `av` | 经 `auto_lang_ace_host::shell_bridge::run_shell_script`（auto-lang PLAN-1150）执行。顶层语句就是脚本体 |
| 未知名或缺值 | stderr 输出 `ash: --script-engine: …`，退出码 2，脚本不执行 |
| 脚本参数 | 标志及其值不是脚本参数，不出现在 `$@` |
| `ash -c` | 普通命令继续走 Rust。表达式或命令间接执行脚本时使用所选引擎。 |
| 交互式会话 | Windows 上使用 AV 时，启动文件、插件函数、`source`、`def`、函数自动加载、提示符、F2 和 Ctrl+O 共享所属 Shell 的 AV 会话。启动文件和持久环境在所选引擎下处理。 |
| 嵌入与工具 | `Shell::with_script_engine` 在构造前选路。SmartCommand 使用调用方 Shell，AI 工具线程持有独立 Shell 并继承引擎和权限。 |

AV 的 Shell 从构造到退出没有旧会话初始化、旧宿主注册和旧执行器派发。旧会话在明确使用 AutoVM 的首次求值时初始化。选路由命令行或 Rust 调用决定，执行失败保留所选引擎。

`ASH_HOME` 可指定当前进程使用的 ASH 用户目录，供启动文件、配置、插件、函数和交互历史隔离。未设置时沿平台默认位置。

## 3. 入口与预处理

- stdin、文件和编辑器完整提交共用脚本预处理。直接表达式在同一会话中返回结果，包含同一行以分号分隔语句后的末尾表达式。宿主回调和脚本控制流仍由 AV 执行。
- 显式选 AV 时，`source`、插件导入和函数自动加载将脚本失败返回给调用方。函数脚本加载失败时报告诊断并停止本次命令，同名 PATH 程序不运行。
- 两个引擎共用同一个预处理遍。`>` 五形态按设计 039 展开为 `shell_run(..)` 与 `shell_query(..)`，空行与注释行的处理不变。
- `autovm`：Auto 块按遍历顺序逐块送入会话，这是历史行为。
- `av`：整份脚本汇成一个程序（收集模式），遍历结束后执行一次。因此必须在预处理期执行的 heredoc 命令行无法保持输出顺序，在 `av` 上被具名拒绝。交互式的一次提交同理：它与会话的前导和保存尾巴拼成一个程序（§6）。仅含声明的提交补入一条无副作用的语句，使 AV 校验并携带声明。

## 4. `av` 路径的执行与结局

一次 `run_shell_script` 调用：ash 把宿主借给桥，在调用方线程同步执行一次。console 的授权来自请求的 `console` 标志；ash 不传 grants、argv、stdin 文本与额外能力位（传了会被桥具名拒绝）。脚本的前端（编译、实例化、降级、校验）在标准 VM 栈的线程上进行。

| AV 结局 | stdout 与 stderr | 退出码 |
|---|---|---|
| `Success` | 未挂 `OutputHook` 的 CLI/终端路径经 `ConsoleSink`（PLAN-112）实时流式写出 stdout/stderr，`print`/`eprint` 与外部命令严格按程序顺序交错；挂载 `OutputHook` 的嵌入宿主保持原有缓冲交回 | 0 |
| `exit(code)`（`av.exit`） | 未挂 `OutputHook` 时已实时写出（挂 `OutputHook` 时先写出缓冲字节），stderr 没有附加行 | 脚本自己的 `code`，经 Shell 既有的退出锁存 |
| `Diagnostic`、`Denied`、`ResourceDenied`、其余 `HostFailure` | console 字节照常写出；stderr 追加一行 `Error: script engine 'av': <stage> diagnostic `<code>` (line N of the rewritten program): <message>` | 1 |
| `Cancelled` | CLI 入口（`-s`、文件）不可达：ash 不传取消标志（按代码路径，这一臂不锁存失败、退出码会是 0）。交互会话里可达：没有失败诊断，提示符处打印一行 `  已取消`，后面是 REPL 既有的红色耗时 ✗ 状态标记，不锁存失败 | CLI 不可达；交互 130（这次提交的状态码） |

- 上表是一次派发自己的结局。回调里再进一次脚本引擎的派发（`system("source lib.ash")`，或 `.\` 前缀的现有文件被当脚本读）不属于本次运行：车道以 `denied host.reentry` 拒绝（reentrant shell host call），那一行诊断写到 stderr，外层脚本继续，`system_status()` 读到 1，CLI 因脚本级错误锁存退出 1，追踪多一条 `entry=repl` 记录（§5、§6）。

- 流式控制台（PLAN-112）：无 `OutputHook` 时，`script_engine_av.rs` 经 `auto_lang_ace_host::shell_bridge::{run_shell_script_streaming, execute_prepared_shell_script_streaming}` 将每个 console 块实时写至 stdout/stderr 并 flush（`AceConsoleReport` 缓冲保持为空，避免重复输出）；字节预算（`MAX_CALL_BYTES` / `MAX_RUN_BYTES`）与取消轮询保持不变。挂载 `OutputHook` 的嵌入宿主仍走缓冲路径并经 `emit_av_console` 投递。
- 诊断里的行号从用户的文本起算：脚本是改写后的程序，交互提交是改写后的提交本身（会话加在前面的块声明与读回、加在后面的保存不计）。落在文本末尾的诊断——括号、字符串或块没闭合——记在文本的最后一行，交互会话里也一样：没闭合的构造会把保存尾巴吞进去，所以 `text` 阶段落到保存尾巴上的诊断也算文本的（尾巴是生成的，自己不会坏）。
- 空脚本或仅含注释的脚本：无输出，退出码 0。
- 收集模式把空行与注释行保留为空行，所以多数情况下行号与原脚本的行号一致。落在会话加的块声明、读回或保存尾巴里的诊断不说行号，说「in the session's declarations or saves around it」；CLI 入口没有会话，不会出现这句。
- 零回退（脚本级）：`av` 上失败的脚本不会换 AutoVM 或系统 Shell 重跑。单条命令内部沿 Shell 既有的命令解析链——直接执行，命令根本没能执行时（如 `dir` 这样的 Shell 内建）再经 PowerShell 试一次——这与引擎无关；判据只有 AutoVM 这一半（追踪记录的是引擎派发）。

## 5. 观察面

设置 `ASH_ENGINE_TRACE=<file>` 后，每次脚本引擎派发向该文件追加一行：

```
engine=<autovm|av> entry=<stdin|file|repl|command> outcome=<…>
```

`outcome` 为 `ok`、`error`、`empty`、`unsupported/heredoc`、`exit/<code>`、`cancelled`（交互式 `av` 的运行被 Ctrl+C 取消：没有失败诊断，也不锁存），或失败的 `<stage>/<code>`（如 `bind/source.undefined`、`run/av.trap/DivByZero`、`resource/InstrSteps`）。未设置时不记录任何内容。它是引擎归属与零回退的判据。交互式 `av` 的每条记录都是 `engine=av entry=repl`；只有空白或注释的提交记 `empty`、不运行（经代码路径，未单独实测）。回调里嵌套的一次派发也记一行（`entry=repl`、`outcome=denied/host.reentry`），按它的入口算，不是外层入口的记录（§4、§6）。

设置独立的 `ASH_AUTOVM_TRACE=<file>` 可观察实际旧运行时边界。初始化、宿主注册和派发分别记录 `autovm=initialize`、`autovm=register`、`autovm=dispatch`，每条附进程和线程。AV 的旧运行时观测应为空。Windows 安装验收从安装目录启动同一二进制，默认脚本和交互入口分别验证零计数，并用显式 AutoVM 运行带宿主回调的脚本确认观察点有效。

## 6. 宿主回调与值

回调经同一个 Shell 执行，策略与参数插值由 Shell 处理。渲染与命令解析见下表。AV 捕获路径中已执行的命令只运行一次。

| 回调 | 在 `av` 上的行为 |
|---|---|
| `system(cmd)` | 经 Shell 执行（纯文本渲染，`$1`/`$@`/`$VAR` 先插值）。只有 ash 注册的与内建的命令（如 `echo`）的 stdout 被捕获并交回，去掉末尾的全部换行；外部命令的输出直接写到终端，调用交回空串——AutoVM 亦然。命令跑了但以非零退出是结果不是失败：脚本继续，退出码经 `system_status()` 可读；只有执行链上一个进程都没能起来的命令是宿主失败（下文） |
| `shell_query(cmd)` | 经 Shell 的查询路径取管道末段的结构化值，按 `to_json` 的渲染交回记录列表；脚本可 `rows[0].name` |
| `shell_run(cmd)` | 经 Shell 执行：内建命令的 stdout 被捕获、由执行器写进本次运行的 console，按程序顺序；外部命令的输出直接写到终端（不缓冲，所以先于本次运行缓冲的 `print` 出现）；返回退出码（非零也是） |
| `shell_exec(cmd)` | 显式单条前台命令结构化结果（PLAN-087，见 [command-result.md](command-result.md)）：不回退平台 Shell，并发收集双流（上限 `1_044_480` 字节），返回 `Dyn` 对象 `{version, outcome, exit_code, stdout, stderr, diagnostic}` |
| `system_status()` | Shell 的上一次退出码，跨提交保留；`system` 与 `shell_query` 执行的命令都算 |
| `export(k, v)` | 写入 Shell 的环境 |
| `exit(code)` | 终止脚本，CLI 以 `code` 退出 |

权限与失败：

- 策略拒绝（如 `--read-only` 下的写命令）：Shell 的策略检查在派发前拦下命令，不产生副作用。在 `av` 上拒绝作为宿主的拒绝交回，脚本以 `run/av.error` 的诊断结束（`shell.denied: ` 加 Shell 自己的原因），CLI 退出 1，其后的语句不执行。拒绝有两个来源，结局相同：命令名一级的（`touch`、`cp` 这类）与路径一级的（`--read-only` 下的重定向目标、`--sandbox` 外的重定向读写、`--writable` 根之外）。路径一级的检查覆盖 Shell 自己打开的重定向文件——内建、注册命令与外部命令都一样（`echo x > f` 与 `cmd /c echo x > f` 的目标逐个检查）；pipeline 段、`shell_query` 的行与后台任务的重定向不由 Shell 打开，它们按下文的结构规则整行拒绝（`a | b > f`、`shell_query("cmd /c echo x > f")`、`system("cmd /c echo x > f &")` 在限制下都被拒）。Windows 的设备名（`NUL`、`CON`、`PRN`、`AUX`、`CONIN$`、`CONOUT$`、`COM1`～`9`、`LPT1`～`9`，原名，任意目录；末尾的点与空格按 Windows 的规则忽略，`NUL.` 也是设备）不是路径：不受策略检查、也不规范化。`> NUL` 是丢弃、不建文件；`> CON` 写到控制台（退出 0）；`> PRN`/`> AUX`/`> COM1`/`> LPT9` 起不了进程，按结果交回（退出 1、`os error 2`）。带扩展名的 `NUL.txt`/`NUL.log` 与 `CLOCK$` 在本平台是普通文件（实测），照常检查。由平台 Shell 打开的行（pipeline 段、`shell_query` 的行、后台任务，以及外部命令的单条命令行里、本 Shell 打开的定向之外剩下的那部分）按另一条规则处理：平台会先去掉引号、`^`、替掉 `%VAR%` 再解析这段文本，ash 读到的名字与平台将要打开的名字可以不同（十二轮复审各找到一处这种差异，见计划 §8.13～§8.25）。因此不逐词法追踪，而是**结构性判断**：路径限制生效时，这段文本里不允许出现重定向或展开/转义记号——`>`、`<`（`--read-only` 只管写，所以此时 `<` 不算）、`%`、`$`、反引号、`!`、`^`；`>&`/`<&` 的文件描述符复制没有路径，不算（`2>&1` 在平台打开的行上照常）。单条命令上 `>&2`/`<&0` 先经 ash 自己的解析器，它把 `>`/`<` 后的 `&2`/`&0` 当成文件名——既有行为，与本规则无关。命中即整行拒绝（`shell.denied`，`rule=platform-line`），其后的语句不执行。没有路径限制时照旧交给平台。要在限制下写文件，用单条命令（`system("cmd /c echo x > f")`）：这条重定向由 Shell 自己打开，目标按上面的路径策略检查。代价（fail closed）：限制生效时，平台打开的路径里连字面量 `>`、`%`、`^` 也会被拒；单条命令在限制下也拒绝含这些字符的剩余文本（如 `echo 100%`）——不是「它一定是重定向」，是「ash 无法证明它不是」。策略只作用于 Shell 自己解析并打开的文件（重定向目标、`cd`、逐路径检查的文件命令如 `cat`/`mkdir`/`touch`）；`ls`/`find`/`du` 的目录遍历、`tee`、`..\` 前缀脚本的读取，以及进程替换 `<(...)` 写到系统临时目录的临时文件，都不逐条路径检查——既有缺口，见 §10 的路由。
旧引擎（`autovm`）的呈现不在本规范的契约内（§1），实测按回调：`system()` 的路径一级拒绝在单条、pipeline 与后台三种形态下都是静默的（没有诊断行，`system_status()` 读到 1，脚本继续，退出 0）；`shell_query()` 打印一行、`system_status()` 0、退出 0；`shell_run()` 打印一行、状态 1、退出 1；命令名一级的拒绝打印一行、状态 1、退出 0（V-02 的对照）。
- 宿主失败的第一种：命令在 Shell 的执行链上一个进程都没能起来——程序不存在。判据是 runner 的类型化报告（`io::ErrorKind::NotFound`；平台回退也没能让命令跑起来时交回的就是这个报告），不是错误文本，所以裸名与带路径的写法、以及重定向后面的同一程序一致：结束脚本，CLI 退出 1，诊断带 Shell 的原文——裸名是 `program not found`（Rust 自己的固定文本），带路径的写法（`.\nosuch.exe`、`sub\x.exe`）是操作系统的文本（`os error 2`/`3`，随系统语言）。经 `&&`/`||` 链的同一程序一并如此。程序只在当前目录、用裸名调用时也报这个：Rust 的搜索与 PowerShell 都不在 cwd 里找程序，命令确实没跑。重定向的目标文件在命令启动之前就由 Shell 创建或截断（与 bash 相同）：程序不存在时宿主失败，目标已被截成空文件（`av_command_that_cannot_run…` 断言）。
- 同一命令的另两种执行形态不是宿主失败：`pipeline` 的段与后台任务在直接启动找不到程序时沿平台回退交给 PowerShell/CMD。回退起来的是解释器，不是命令本身，ash 不等它的退出码，所以按结果交回——脚本继续，`system_status()` 读到 0（回退器的报错写在 stderr）。`dir` 这类只有平台 Shell 认识的命令正靠这条回退可用（单条命令如此，pipeline 里也如此）。
- 宿主失败的第二种（会话）：`state_load`/`state_load_*` 读一个没有保存过的键，是 auto-lang 桥的宿主失败（`shell.failed: nothing saved under …`），与程序是否存在无关。
- 回调里再进一次脚本引擎不是宿主失败，也不结束外层脚本：`system("source lib.ash")`、`system(".\lib.ash")`（以及 `.\` 前缀的现有非程序文件——它被当脚本读）让嵌套的一次派发被车道以 `denied host.reentry` 拒绝，诊断一行写到 stderr，外层脚本继续，`system_status()` 读到 1，CLI 因脚本级错误锁存退出 1（§4、§5）。AutoVM 在同一形状上会挂住（§10 路由，既有）。
- `system`/`shell_run` 收到一行 Shell 解析不了的命令（未闭合的引号、`cat <`）：是结果，脚本继续（实测 `system_status()` 读到 0）。它既不是宿主失败，也不是程序不存在。
- 命令跑了但失败了不是宿主失败，内建与外部命令一样（`findstr` 无匹配退出 1、`cat` 找不到文件、`ls` 的未知选项）：`system()` 交回（外部命令为空串），脚本继续，`system_status()` 读到那个码（内建失败是 1），CLI 退出码不受影响。候选的捕获下，跑了的外部命令不会再经 PowerShell 或 CMD 重跑——命令的效果只发生一次；程序不存在时仍沿 Shell 的解析链经 PowerShell 试一次。AutoVM 上同样继续，只是外部命令失败后还会经 PowerShell 再跑一遍（既有行为，本计划不改）。

- 这些路径都不重试别的引擎。

结构化值的边界：

- 记录列表是动态值：可按下标与字段名读。成员要先进文本拼接才能 `print`（`rows[0].name + ""`）；它没有 `.len()`，不能 `for … in`，不能直接作为 `print` 的实参——这些是绑定期诊断。
- 空查询是成功的空列表，脚本继续。
- 每次调用交回的文本至多 1 MiB（auto-lang 的上限），超限是资源拒绝，不截断成成功。

### 脚本身份、参数与计时内建（PLAN-110）

- **脚本身份**：`Shell::execute_script_file` 与 `Shell::source_file`（含 `source`、`.`、`./script.ash`）共用 `Shell::with_script_identity`：将当前脚本路径规范化（相对路径按 cwd 解析，可 `canonicalize` 时去掉 Windows `\\?\` / `\\?\UNC\` 前缀，并将 Windows `\` 规范为 `/` 以避免双引号命令插值转义丢失）后写入 `script_path` 及本地变量 `ASH_SCRIPT_PATH`、`ASH_SCRIPT_DIR`，并在退出时（含错误路径）恢复上一层的值；`$0` 插值展开为 `script_path`。
- **`argv` 命令**（`passthrough_flags`，仅单独 `--help`/`-?` 显示自身帮助）：
  - `argv [all]`：全部脚本参数（列表）；
  - `argv count`：参数个数；
  - `argv get <idx> [default]`：按 0 基下标读取；
  - `argv has <flag> [alias ...]`：匹配标志或其 `--flag=...` 形式（`--` 之后停止匹配）；
  - `argv opt <flag> [default]`：读取 `--flag <value>` 或 `--flag=<value>`（`--` 之后停止）；
  - `argv positionals`：跳过 `-*` 标志的位置参数列表（`--` 之后全视为位置参数）；
  - `argv script`：当前脚本记录 `{path, dir, name}`（stdin/REPL 为空串）。
- **跨平台信息**：`sys os`（别名 `sys platform`）返回 `{os, arch, family, exe_ext, dylib_prefix, dylib_ext, path_sep}`。
- **单调计时**：`date epoch-ms`、`date monotonic-ms`、`date monotonic-us`、`date elapsed-ms <start>`、`date elapsed-us <start>` 均返回 `I64` / `AtomType::CountResult`；`elapsed-*` 拒绝负数 `start`，并在 `start` 大于当前读数时饱和为 `0`。

### 脚本后台进程、退出清理、多行文本与重解析点（PLAN-111）

- **`proc` 命令**（`passthrough_flags`，复用 `agent::exec::ProcessTreeGuard`）：
  - `proc spawn [--log <file>] [--cwd <dir>] [--] <prog> [args...]`：经 `SecurityPolicy::check(program, args, true)` 校验后直接启动子进程（不经平台 Shell），可选 `--cwd`/`--log` 均走 `resolve_path`；返回 `{id, pid, command, state, exit_code, total_lines, elapsed_ms}`。
  - `proc status <id>`、`proc alive <id>`、`proc wait <id> [--timeout <ms>] [--match <regex>]`、`proc tail <id> [--lines <N>]`、`proc kill <id>`、`proc list`。
- **`trap-exit` 与作用域清理**：`Shell::with_script_scope` 包裹 `execute_script_file`、`source_file` 与 `ScriptEntry::Stdin`。脚本退出时（无论成功、错误、`exit(code)` 或取消），先按 LIFO 逆序执行已注册的 `trap-exit` 清理命令（单个失败仅向 stderr 输出告警，不中断其余钩子），再自动终止并回收该作用域内仍运行的 `proc` 子进程，最后恢复原 `exit(code)` / `script_had_error` / `last_exit_code` 锁存状态。
- **多行 `"""` 原始文本块**：预处理阶段将独立的 `"""` … `"""` 多行块折叠为转义后的单行双引号字面量，并补齐相同数量的空行，使后续 AV 诊断行号与源码 1:1 对齐；未闭合的 `"""` 返回预处理错误；既有的 `cat <<EOF` heredoc 拒绝行为保持不变。
- **`write-file` 命令**：`write-file <path> [--from-env <VAR>] [--text <STR>] [--append] [--mkdir]`，已列入 `WRITE_COMMANDS` 并经 `resolve_path(..., true)` 校验（`--read-only`/`--sandbox`/`--writable` 均生效）。
- **`reparse` 与 `stat --no-follow`**：`reparse check <path>` 与 `reparse scan <path> [--limit <N>]` 仅使用 `std::fs::symlink_metadata` 不跟随符号链接或 Windows junction（返回 `{path, kind}`，Windows 下统一 `/` 分隔）；`stat --no-follow`（`-L`）检查链接自身并返回 `is_reparse` 字段。

### 会话携带（AV）

六个状态携带内建来自 auto-lang 的 PLAN-1157（`shell.host/1`）：`state_save(key, value)`、`state_load(key)`、`state_load_int(key)`、`state_load_text(key)`、`state_load_bool(key)`、`state_load_float(key)`。ash 的交互会话把它们当作携带表，每次提交由 `AvSession::program` 拼成一个程序：

1. 会话里已声明的块（顶层 `fn`、`type`、`enum`）按首次声明的顺序以**源码**重新声明；提交里重新声明的块不回放；
2. 每个携带的绑定按类型读回：`var k = state_load_text("k")`（`int`、`bool`、`float` 同理；记录与动态值用 `state_load`）；
3. 用户的提交原文；
4. 保存尾巴：对作用域内的每个顶层绑定一句 `state_save("k", k)`（闭包字面量初始化的绑定除外，它擦除不了）。

提交自己的前导声明（第一条语句之前的 `fn`、`type`、`enum`）排在读回的绑定之前：语言只允许 `type` 出现在所有语句之前，而读回是语句。`pub` 修饰的声明从 `pub` 起算；`fn` 的参数表不是语句，所以 `fn` 之后、第一条语句之前的 `type`/`enum` 也算前导声明。没有体的 `type` 别名（`type Id = int`）到行尾（或 `;`）为止，也作为块声明携带。有体的声明以闭合大括号结束：大括号可以在声明的下一行（中间隔注释也行），声明头可以跨行（括号未闭合时不按行结束）；行尾既没有大括号、下一行也不以 `{` 开头的才算没有体。其余文本的行号不变（`ProgramLines` 记着三段各占几行）。

- 只有成功的运行改变会话：失败、取消、`exit` 的提交不带走任何东西，先前的绑定照常可读。
- 独立 Shell 是新会话。第二个 `ash` 或独立嵌入实例读不到第一个的绑定——`state_load_text("greeting")` 得宿主失败 `run/av.error`，消息 `shell.failed: nothing saved under \`greeting\``。
- 可携带的值域、拒绝与上限都是 PLAN-1157 的（见 auto-lang `docs/specs/ace-migration/m2-host.md` 的 PLAN-1157 节）。ash 侧的三条后果：
  - 类型里有不可携带叶子的绑定（如 `var narrow = [1u8]`）在保存尾巴处得绑定期诊断 `source.shell-host-argument`（``(`u8`): only `int` has a typed read``），它不落在提交的任何一行上，诊断说「in the session's declarations or saves around it」；整次提交失败——提交里自己的语句也不运行——不提交任何绑定，先前的绑定照常可读；
  - 块声明（`fn`、`type`、`enum`）不走携带表，由前导源码还原；提交里重新声明 `fn X` 或 `type X` 时，携带的同名块不再回放（以提交的为准），绑定 `X` 让出这个名字；提交里声明 `var X` 时，块 `X` 让出；重新声明被携带函数使用的 `type` 时，提交的声明排在其他携带的块之后、读回的绑定之前，携带的函数靠前向引用看到新类型，之后的提交里也保持新定义（实测）；
  - 类型化列表、元组与记录取回后是动态值（可 `rows[0].name`，没有 `.len()`），`double` 取回经 `state_load_float` 窄成 `float`；UTF-8 文本（含非 ASCII）逐字往返。元组按键位取回（`{"0":1,"1":"a"}`）：`pair[1]` 是陷阱 `run/av.trap/ObjectMissing`，要用 `pair["1"]`。`let` 绑定读回后是 `var`，后续提交里可以重新赋值；闭包初始化的绑定不保存，下一次提交里不存在（`no function named …`）。
- 交互会话里脚本经 `system()`/`shell_run()`/`shell_query()`/`shell_exec()` 交给 Shell 的命令，沿 CLI 上同一回调的路径执行（参数插值、策略、渲染），不受 F2 会话所持 AutoScript 锁的影响——锁只说明键入的行怎么读。
- **同会话编译复用（PLAN-088）**：`AvSession` 持有单调 `session_id` 与 `schema_epoch`（仅在新增/修改/删除顶层块声明或增删/改型携带绑定时递增；仅更新已有绑定值时不变）。`Shell` 持有有界 `PreparedSessionCache`（FIFO 上限 64 条），以 `(session_id, schema_epoch, program_text)` 缓存经 `prepare_shell_script` 验证的 `PreparedShellScript`。命中时跳过前端编译与 MIR/ABC 降级验证，通过 `execute_prepared_shell_script` 绑定当次 `ShellCallbacks`、`Staged` 与策略执行；任何编译失败不入缓存；`Shell::close_av_session()` 或 `Drop` 释放全部缓存条目并拒绝后续提交（`ace.shell/session-closed`）。设置 `ASH_AV_REUSE=0` 可关闭复用作为对照，`ASH_AV_REUSE_TRACE=<file>` 记录 `compile`/`hit`/`close` 事件与微秒耗时。

### 取消（交互式 `av`）

- 运行在途时 ash 忽略 Ctrl+C（`signal::AvRunGuard` 期间处理函数只抬起这次运行的取消标志）。标志由 AV 的调度器轮询：回调返回之后、下一条语句之前当拍可见（auto-lang PLAN-1157 §5.3）。
- 回调里启动的子进程由控制台事件自己结束：`system("ping -n 60 127.0.0.1")` 的 `ping` 在 Ctrl+C 时退出并被回收；被 Ctrl+C 打断的命令不会再经 PowerShell 或 CMD 重跑（`execute_external_if` 在运行已取消时不再回退），它以普通结果交回，运行在标志上以 `Cancelled` 结束，不是宿主失败。
- 墙钟：ash 给每次运行一天（`AceRequest.wall`）。车道的缺省是 2 秒，那会让任何超过 2 秒的 `system()` 在跑完之后以 `resource/ExecutionWall` 结束，也会让 2 秒之后的 Ctrl+C 变成资源失败而不是取消；现在 Ctrl+C 在 2.5 秒时仍是 `cancelled`，`ping -n 4`（约 3 秒）照常跑完。
- 观察面：一行 `outcome=cancelled`；提示符处 `  已取消`，后面是 REPL 既有的红色耗时 ✗ 状态标记（这次提交的状态码 130）；其后的宿主调用不再发生（取消点之后的 `system()` 不产生文件），取消的提交里声明的绑定与函数不存在，下一次提交照常成功，Shell 存活。Shell 被结束之后也没有迟到的副作用——用例在结束后看了 300 ms，保证来自运行已在取消处结束（代码路径）。
- AutoVM 的 Ctrl+C 按其既有路径处理。
- 「Shell 存活」只对在途的运行成立：提示符处收到控制台的 Ctrl+C 事件会结束 Shell（两个引擎都是，既有行为）。

## 7. 支持范围

| 契约面 | 状态 | 说明 |
|---|---|---|
| 引擎选路 | 已实测（Windows x64 / Linux x64） | §2。「标志不进入 `$@`」只经代码路径，未单独实测 |
| 预处理复用 | 已实测 | §3。PLAN-085 的兼容结果覆盖现有示例与插件样例，各项差额按复现与属主记账。 |
| 错误与退出 | 已实测 | §4 |
| 观察面 | 已实测 | §5 |
| 方言 | 子集 | 见下方「`av` 当前的方言」。旧的 `use auto:<module>:*` 在公开 Shell 车道具名拒绝。 |
| Shell 宿主回调 | 已实测 | §6。七个回调（含 `shell_exec`）都经 Shell 执行（`export`、`system_status()`、`shell_exec` 各有用例）；策略拒绝（命令名与路径两级；路径一级逐个检查 Shell 打开的重定向目标，设备名只对 Shell 自己打开的目标不检查；平台打开的路径（pipeline 段、`shell_query`、后台）与单条外部命令里本 Shell 未接管的剩余文本按结构规则整行拒绝，平台打开的行里字面量 `>` 照样拒）与宿主失败结束脚本（`av_path_level_refusal…`、`av_command_that_cannot_run…`、会话 `a_path_level_refusal_ends_a_session_submission`）；命令非零退出是结果；pipeline 的段与后台任务经平台回退、按结果交回（探针，无用例）；回调里 `source` 的嵌套派发被拒、外层继续（探针，无用例） |
| 结构化值 | 已实测，有边界 | §6。记录可按下标与字段名读；动态值上的限制如上 |
| 会话 | 已实测（Windows x64 / Linux x64），有边界 | §6「会话携带」。跨提交携带文本、`int`、`bool`、`float`、记录、顶层函数与 `type` 声明，后到的 `type`（`fn` 之后、`pub` 修饰的也在内）可用（`v03_…`，十五次提交）；大括号在下一行（含中间隔一行注释）与跨行的声明头也按整段声明携带（`a_declaration_body_on_the_next_line…`）；失败的、`exit` 的、不可携带的、取消的提交不改变会话（`v03_…`、`v04_…`）；没闭合的构造在文本最后一行诊断（`v03_…`）；新进程不继承。Linux PTY 上 `source`、提示符、F2、Ctrl+O 共享同一会话（`ace_repl_linux::v01_…`）。同会话重复求值按 `(session_id, schema_epoch, program_text)` 复用已验 `PreparedShellScript`（上限 64 条，PLAN-088，`ace_reuse` 2/2）。边界如 §6 所列 |
| 取消 | 已实测（Windows x64 / Linux x64） | §6「取消」。Ctrl+C（也在 2 秒之后）结束在途的运行：子进程被回收（Windows 控制台事件；Linux PTY `SIGINT` + `ESRCH` 回收证实，`ace_repl_linux::v02_…`）、取消点之后的宿主调用不发生、提示符回来、会话继续可用（`v04_…`）。回调在途时不被打断是 auto-lang PLAN-1157 的实测，本仓按代码路径 |
| 预算 | 固定，墙钟除外 | 指令步数上限 100 万（超限得 `resource/InstrSteps`，`av_instruction_budget…`）；每次调用的文本 1 MiB（auto-lang PLAN-1157 的用例；本仓按代码路径）；墙钟是公开请求面唯一可调的预算，ash 给一天（`av_long_host_calls_are_not_capped_at_two_seconds`） |
| 平台 | Windows x64 / Linux x64（macOS 待实机验证） | `auto-lang-ace-host` 的 `shell_bridge`（`auto_lang_ace_host::shell_bridge::run_shell_script`）与 pure/console 车道在 Windows 与 Linux 编译并实测通过；`ace-abi` F0 provider 车道仍为 `#[cfg(windows)]`。其他未支持目标上 `av` 路径返回 `ace.host/lane-unavailable` |

`av` 当前的方言（普通 Auto 源码车道的顶层语句）：

- 可用：顶层 `var`（int、float、str、bool 推断）与重新赋值，`let` 声明的不可重新赋值；`print`/`eprint`；字符串拼接与 `==`；`&&`、`||`、`!`；`if/else`；`for <条件> {}`、`for x in 0..2 {}`（字面量范围）与 `for x in <列表>`（字面量、局部变量或计算得到的列表，列表表达式只求值一次）；`while <条件> {}`（与 `for <条件>` 同一循环：逐轮重判条件，`break`/`continue`/`return` 照常离环）；带类型标注的 `fn`、无类型参数且隐式或显式返回的 `fn`；带类型的闭包 `fn(x int) int {…}`；f-string（插值写 `${name}`，`{name}` 是字面量）；列表字面量与下标、`.len()`；`.split()`、`.to_upper()`、`.trim()`、`.lines()`、`.contains()`、`.replace()`；`try/finally`；`//` 与 `#` 注释；UTF-8 文本。函数声明可以出现在顶层语句之前（首条顶层语句之后的声明是嵌套项，须带标注）。函数内的无值 `return` 直接返回（返回类型全部是无值 `return` 的函数就是无结果函数，不必标注）；无值 `return` 与带值 `return` 混在同一函数里是具名拒绝 `source.inference`（返回类型冲突），因为这条车道是静态类型的。
- **脚本方言**（车道以能力 `shell.script-dialect/1` 显式启用；不带该能力的普通 Auto 源保持各自的严格规则）：文本与数字相加为文本拼接（`"n=" + 3`，任一侧）；声明的 `fn main` 与顶层语句可并存（语句序列是入口，`main` 是普通函数，保留名称、签名与跨度）；`exit()` 所在的分支不参与函数结果类型的推导；`system()` 的结果及其上的 `trim/lines/split` 带类型，能约束无类型形参；`for x in <动态值>`（`shell_query` 的结构化结果）经运行期类型检查按列表迭代，元素保持动态，字段读取可作为文本参与拼接——不是列表的值在循环头处陷阱 `av.trap/DynTypeMismatch`，元素缺字段在该次读取处陷阱 `av.trap/ObjectMissing`（此前各轮的输出保留）；不带类型参数的 `List.new()` 由同一函数内 `push` 的实参类型推出元素类型；列表元素的文本视图绑定到局部变量或作为实参时复制为值。
- 不可用，都是具名诊断：无类型闭包 `fn(x) {…}`（`text/source.syntax`）；`.to_uint()`（`bind/source.legacy-to-uint`，改用 `.parse_u64()` 并处理它的 `?u64`；`examples/**/*.migrated.ash` 是逐例迁移版）；字符串下标（`bind/source.index-base`）；给 `let` 重新赋值（`verify/verify.immutable-write`）；把整个 owned 元素当值用（`verify.view-escape`，须投影字段或 `remove` 取出）；从未 `push` 或 `push` 了多种类型的空 `List.new()`（`bind/source.list-new-empty`）；值面未知的映射迭代或 `get`（`bind/source.map-face-unknown`）；无注解形参没有调用点约束（`bind/source.inference`，含从未被调用的函数）；保留字（如 `copy`）作名字。脚本顶层（函数之外）的 `return` 是具名拒绝 `source.entry-top-return`。
- **键值迭代**：`for (k, v) in <map>` 按容器自己的键存储顺序（插入序）走，值从同一位置的槽读取，值面由容器静态类型决定（int map 得 int，文本 map 得文本）；覆盖已有键保持位置，删除后重插入移到末尾，空表零轮。
- **文本比较**：`<` `<=` `>` `>=` 按码点字典序（空串/前缀/相等/Unicode 均有对照）。
- **上界可为变量**：`for i in 0..n` 的界可以是变量或形参（需空格）。
- `try/catch` 能编译并运行，但语言陷阱（如除零）不会被接住（`run/av.trap/DivByZero`）。
- 整数除法截断。

缺口编号的定义、最小复现与归属见 PLAN-084 §8.4。

## 8. 验证入口

- `cargo test -p ash --test ace_script`：经真实 `ash` 进程覆盖 §2～§7，每条断言对应一行契约。V-01 是 `v01_pilot_script_runs_on_av_from_stdin_and_file`，V-02 是 `v02_permission_empty_query_and_errors_are_told_apart_without_fallback`。 第一轮复审补的五例：`av_nonzero_exit_is_a_result_and_the_command_runs_once`、`av_command_that_cannot_run_is_still_a_host_failure`、`av_long_host_calls_are_not_capped_at_two_seconds`、`av_diagnostic_at_the_end_of_the_text_names_its_last_line`、`av_export_reaches_the_shell_environment`。 第二轮复审补的一例：`av_failing_builtin_is_a_result`。
- `cargo test -p ash --test ace_repl`：`ash` 在自己的隐藏控制台上运行，测试加入该控制台、向 F2/Ctrl+O 编辑器打字、逐行读回屏幕（`ash/ash/tests/support/console_driver.rs`；用例排队跑）。默认 AV 用 `windows_default_av_uses_one_session_for_startup_imports_prompt_and_editors` 验证，AutoVM 用 `explicit_autovm_runs_an_editor_submission` 对照；V-03 `v03_the_candidate_session_carries_bindings_across_submissions`；V-04 `v04_ctrl_c_cancels_the_run_and_reaps_the_child`。安装验收给 `ace_script` 和 `ace_repl` 设置 `ASH_TEST_BIN`，指向已安装的 `ash.exe`。
- `cargo test -p ash --test ace_repl_linux`（Linux x64，需真实 PTY，支持 `ASH_TEST_BIN` 从源码树外安装目录启动）：`v01_linux_installed_cli_and_pty_share_one_av_session`（文件与 stdin 输出 `42`、`source`/提示符/F2/Ctrl+O 共享会话、AutoVM 零计数）、`v02_linux_pty_cancel_reaps_child_and_readonly_denies`（Ctrl+C 回收子进程 PID 与 `--read-only` 零副作用拒绝）、`v03_linux_autovm_positive_control_observes_all_hooks`（同版二进制显式 `--script-engine autovm` 正对照）。
- `cargo test -p ash --test command_result`：结构化单条前台命令结果（`--result-json -c` 与 AV `shell_exec`，覆盖 V-01～V-04）。
- `cargo test -p ash --test ace_reuse`：同会话 AV 编译复用、A/B 冷暖对照、声明失效、会话隔离、暖路径策略撤权与关闭释放（覆盖 V-01～V-03）。
- `cargo test -p auto-shell`：选路类型的单元用例，以及默认引擎下的脚本回归。
