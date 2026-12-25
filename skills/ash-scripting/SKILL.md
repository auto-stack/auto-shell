---
name: ash-scripting
description: Write and run AutoLang scripts (.ash) with ash — AutoShell's script mode. Use when a task needs multi-step logic (branching, loops, aggregation, meaningful exit codes) that a single run_command one-liner can't express, when asked to write an .ash script, or before passing content to the run_ash_script tool.
---

# ash scripting (AutoLang script mode)

`.ash` files are **AutoLang in script mode**, executed by ash. They add what one-liners
can't do: variables, branching, loops, functions, and exit codes. Everything below is
probe-verified against **ash v0.1.0** (2026-09-11 build); where the `examples/` folder or
older docs disagree, this skill wins.

## Skeleton (two valid shapes)

```auto
// bash-like top-level script — the file body IS the script (no fn needed)
var dir = system("echo $1").trim()
if dir.len() == 0 { dir = "." }
... statements ...
exit(0)              // ALWAYS end with an explicit exit(code)
```

```auto
// wrapped form — use when you want reusable functions / structured exits
// comments with //
fn main() {
    ... statements ...
    exit(0)          // ALWAYS end with an explicit exit(code)
}
main()               // main() is NOT auto-called — invoke it at the end
```

**Always `exit(code)`.** Success is `exit(0)`; every failure path gets its own non-zero
code. ash's implicit exit codes are unreliable: undefined functions/variables exit 1,
but some VM runtime errors (e.g. an `IndexError` from out-of-range indexing) print an
error and still exit 0. An explicit `exit(code)` is the only dependable failure signal.
When run via the `run_ash_script` tool, the exit code is the success/failure signal
surfaced back to the agent (`[exit: N]`).

## Language quick reference (verified)

```auto
var x = "text"             // variables; assignment without `var` rebinds
var i = 0
i = i + 1                  // integer arithmetic
var s = "a" + "b"          // string concatenation with + (keep both sides strings)

if cond { ... }                        // no parentheses around the condition
} else if other { ... }
} else { ... }

for col in header { ... }              // iterate an array
for (key, value) in counts { ... }     // iterate map pairs

"a b".trim()               // string methods: .trim() .len() .split(" ") .lines()
parts[0]                   // indexing
print("text" + x)          // stdout
exit(3)                    // stop with exit code 3
```

Numbers in text: keep counts as strings (`var n = "5"`) and concatenate — the official
examples do this; avoid mixing int operands into string `+`.

## Reading script arguments, identity, platform, and timing (PLAN-110)

Prefer the structured `argv` command, `$0`/`$ASH_SCRIPT_DIR`, `sys os`, and `date monotonic-us` over raw `$@` string hacks:

```auto
// Script identity (normalized absolute path, no Windows \\?\ prefix)
var me = > argv script
var script_dir = me.dir + ""        // empty when running from stdin/REPL
var script_path = system("echo $0").trim()

// Structured flag & option parsing
var dry_run = system("argv has --dry-run").trim() == "true"
var show_help = system("argv has --help -h").trim() == "true"
var out_dir = system("argv opt --out ./dist").trim()
var first = system("argv get 0 default").trim()
var count = system("argv count").trim()
for a in > argv {
    print("arg: " + a)
}

// Cross-platform metadata
var p = > sys os
var bin = "ash" + p.exe_ext
var lib = p.dylib_prefix + "ash_server" + p.dylib_ext

// Monotonic microsecond timing
var t0 = system("date monotonic-us").trim()
var _r = shell_exec(bin + " --version")
var elapsed_us = system("date elapsed-us " + t0).trim()
print("took " + elapsed_us + "us")
```

Legacy positional interpolation (`$1`, `$2`, ...) still works inside `system("...")` and `> cmd`. Note: `system("echo $@")` returns the literal `"$@"` when no args were passed (Plan 034 Bug 2) — prefer `> argv` / `argv count`.

## Background processes, exit cleanup, multi-line templates, and reparse points (PLAN-111)

```auto
// LIFO cleanup hooks (run on exit, error, or exit(code); original exit code preserved)
> trap-exit rm -f tmp.marker
> trap-exit echo cleaning up

// Managed background child process (auto-reaped on script exit if still running)
var srv = > proc spawn --log server.log ash -c "echo ready; sleep 5"
var w = > proc wait $srv.id --match ready --timeout 5000
if w.matched { print("server ready") }
var pid = system("proc status " + srv.id + " | get pid").trim()
var lines = > proc tail $srv.id --lines 10
> proc kill $srv.id

// Multi-line """ raw block + safe write-file (no shell-quoting loss, 1:1 line numbers)
var tpl = """
# Generated Config
key = "value"
literal = $NOT_EXPANDED
"""
export("CFG_BODY", tpl)
> write-file out/config.toml --from-env CFG_BODY --mkdir

// Non-following symlink / Windows junction scan
var hits = > reparse scan . --limit 50
for h in hits {
    print(h.kind + ": " + h.path)
}
```

## Running commands from a script

Two bridges, pick by whether you want the **text** or the **records**:

```auto
var out = system("ls | where type == file | to_json")   // stdout as a STRING (bash-compat text)
var rows = > ls | where type == file | select name      // RECORDS: Array of objects (PLAN-082+)
> echo hello                                            // bare `> cmd`: run + print (any block depth)
```

- Bare `> cmd` **does** support pipes (v0.1.0 docs said otherwise — wrong even
  then); it prints through ash's own renderer (tables for structured commands).
- Unknown/delegated command names go to the OS shell. On Windows that's PowerShell: a
  `Missing name after filter keyword`-style parse error or a `sort: ... (os error 2)`
  means ash passed the name through (e.g. `filter` is **not** an ash builtin in v0.1.0 —
  use `where`; bare `sort size` reaches the system `sort.exe` — see the dot-form rule).
- `ash agent` subcommands (`run`, `check`, `read-output`, `checkpoint`, `describe-tools`, `describe-policy`, `serve`) are implemented (PLAN-097+) — see `docs/for-agents.md` for Envelope v2 and MCP server usage.

## Structured interop: the `>` forms (PLAN-082+, probe-verified)

`>` command results are **structured records** in scripts — `ls` rows are
`{name type size modified}`, `du` rows `{path size bytes}`. Five shapes:

```auto
// 1) iterate records
for d in > ls | where type == dir | select name {
    print(d.name)
}

// 2) capture the record array — fields/methods work (NOT a JSON string)
var rows = > du | where path != total | where path != .
if rows.len() == 0 { exit(1) }
if rows[0].bytes.to_uint() > 1048576 { print("big: " + rows[0].path) }

// 3) feed record fields into the next `>` command (mixed interpolation)
for d in > ls | where type == dir | select name {
    > du -h $dir/$d.name | where path != total | select path size   // prints
}

// 4) `> { A; B; C }` block — statement position runs every segment
> { cd ../examples; ls | where type == dir | select name }
//    capture position: earlier segments RUN (cd sticks), LAST segment's
//    records are captured:
var t = > { cd $dir; du | where path == total }    // t[0].bytes
```

Working notes (probe-verified):

- Record fields arrive as **strings** — numeric logic needs `.to_uint()`
  (`r.bytes.to_uint() > 1048576`), same as `from_csv` values.
- `$rec.field.path` interpolation is rewritten to string concat; paths with
  spaces are safe (no word splitting).
- External (non-registry) commands in a capture yield one string per stdout
  line, not objects.
- `&&`/`||` are not allowed inside a `>` query pipeline; blocks don't nest
  (first unmatched `}` closes).
- Worked examples: `examples/du-top/`, `examples/dirdu-alert/`,
  `examples/query-block/`.

## Structured pipeline cheat sheet (v0.1.0 verified)

`ls` emits records with fields `name` `type` `size` `modified`. Pipelines carry those
records; transform by field name instead of text-slicing.

```bash
ls | where type == file | sort .size descending | select name size
cat data.json | from_json | get users | to_csv
echo "[1,2,3]" | from_json | math-sum
ash -c "ls | where type == file | select name" --json   # debug any pipeline first
```

| Op | Syntax | Notes |
|----|--------|-------|
| `where` | `where FIELD OP VALUE` | **Bare field name — NO dot.** `where size > 10` works; `where .size > 10` silently returns NOTHING. Ops: `==` `!=` `<` `>` `<=` `>=` |
| `sort` | `sort .FIELD [descending]` | **Dot form required.** Bare `sort size` is NOT the builtin — it delegates to the system sort and fails with an os-error |
| `select` / `get` | `select a b` / `get field` | keep fields per record / extract a field from an object |
| `insert` / `update` | `update count 0` | add/set a field on each record |
| formats | `from_json` `to_json` `from_csv` `to_csv` `from_toml` `to_toml` `from_yaml` `to_yaml` `from_xml` `to_xml` | round-trip conversions |
| math | `math-sum` `math-avg` `math-min` `math-max` `math-round` | numeric arrays only: `... \| each amount \| math-sum` |
| strings | `str-replace` `str-trim` `str-case` `str-split` `str-join` `str-contains` `str-length` `url-encode` | |
| `show` | `show file.json` (standalone) | viewer that parses by extension; **when piped it degrades to text** — for structured access use `cat f.json \| from_json` instead |

Run `ash -c "help"` for the full 80-command list.

**Value types matter (silent-failure trap):** `from_csv` values arrive as **strings**
(`"150"`), so numeric comparisons and math on them silently miss (`where amount > 100`
returns `[]`, `math-sum` returns 0). `from_json` keeps real numbers — prefer JSON as the
interchange format, or do numeric logic in AutoLang code.

**`head` takes text lines, not records:** `cat f.txt | head -n 2` is fine, but
`... | select name | head -n 2` errors with "no file argument and no pipeline input".
Cap record sets before rendering, or slice in AutoLang.

## Script-mode pitfalls

1. **`&&`/`||` do not short-circuit.** `parts.len() > 1 && parts[1] == x` still
   evaluates `parts[1]` when there is only one part — that raises an IndexError which
   exits 0 (silent failure). Guard with nested `if`s instead of `&&` chains.
2. **Empty result ≠ error.** A bad `where` field or a type-mismatched comparison yields
   `[]` with exit 0. Check `out.trim().len() == 0` and `exit` non-zero yourself.
3. **where/sort dot asymmetry:** `where size` (bare) vs `sort .size` (dot). Getting
   either wrong is silent (`[]`) or delegates to the OS (`os error 2`).
4. **ash's builtins differ from GNU.** e.g. `find -n "pat"`, not `-name`. See
   `docs/bash-to-ash.md` in the auto-shell repo before translating bash muscle memory.
5. **No heredocs.** Build files with AutoLang code or `echo`/`>`.
6. **`open` is a GUI launcher**, and `less`/`more` are interactive TUIs — never in
   scripts; use `show`/`head`/`tail`/`cat`.
7. **Write outside the sandbox is refused.** When run via agent tooling the script gets
   `--sandbox <cwd>`; writes outside the working directory come back as
   `[exec: ash script (denied)]` PAUSED notices, not partial writes.

## Tool integration (auto-ai-cli)

- Prefer the `run_ash_script` tool: pass `content` (staged to a temp file, cleaned up) or
  an existing `path`, plus `args` (positional) and `timeout_ms`. It exists only when ash
  was probed successfully and **never falls back** to the system shell.
- One-liners go through `run_command` instead (ash track, `[exec: ash]` annotation);
  keep scripts for anything with branching, loops, or exit-code semantics.
- After writing a script, smoke-test it: `ash script.ash` — check both the output and
  `echo $?` before declaring it done.

## Worked example

```auto
// biggest.ash — list files in a directory, biggest first
// usage: ash biggest.ash [dir]     exit: 0 ok, 1 nothing found
fn main() {
    var dir = system("echo $1").trim()
    if dir.len() == 0 { dir = "." }

    // PLAN-082+: capture structured records instead of system() text
    var rows = > ls $dir | where type == file | sort .size descending | select name size
    if rows.len() == 0 {
        print("no files under " + dir)
        exit(1)
    }
    for r in rows {
        print(r.name + "  " + r.size)
    }
    exit(0)
}
main()
```
