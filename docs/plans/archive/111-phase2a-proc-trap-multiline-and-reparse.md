---
plan_id: PLAN-111
status: archived
feature_name: phase2a-proc-trap-multiline-and-reparse
created_at: 2026-12-25
updated_at: 2026-12-25
design: ../../designs/044-ash-script-migration-and-runtime-ergonomics.md
---

# [PLAN-111] Design 044 Phase 2A: `proc`, `trap-exit`, Multi-line `"""`, `write-file`, `reparse` & `wt-guard.ash`

## 0. Summary

Delivered Phase 2A of [Design 044](../../designs/044-ash-script-migration-and-runtime-ergonomics.md) purely inside `auto-shell` (leaving `auto-lang` untouched):

1. `ScriptProcManager` + `proc` built-in (`spawn`, `status`, `alive`, `wait`, `tail`, `kill`, `list`) reusing `agent::exec::ProcessTreeGuard`.
2. `trap-exit` built-in (`<cmd...>`, `--list`, `--clear`) with LIFO teardown, automatic reaping of scoped `proc` children, quoting preservation, and exit-code/error-latch preservation across `execute_script_file`, `source_file`, and `ScriptEntry::Stdin`.
3. Multi-line `"""` raw block string preprocessing (1:1 diagnostic line-number preservation; bare `<<EOF` heredoc refusal kept intact) + `write-file` (`--from-env`, `--text`, `--append`, `--mkdir`) guarded by `WRITE_COMMANDS` and `resolve_path(..., true)`.
4. Non-following `reparse` built-in (`check`, `scan --limit <N>`) using `ShellContext::resolve_path_no_follow` + `stat --no-follow` (`-L`).
5. Cross-platform pilot `scripts/wt-guard.ash` replacing `wt-guard.{ps1,sh}`.

## 1. Acceptance Criteria

- **AC-1 (Docs):** Done (`designs/044-ash-script-migration-and-runtime-ergonomics.md` updated with Phase 1 done, Phase 2A done, Phase 2B future `auto-lang` streaming console; `docs/plans/NEXT.md` bumped to `112`).
- **AC-2 (`proc` & `trap-exit`):** Done (`proc spawn` enforces `SecurityPolicy::check`, spawns direct, supports `--cwd`/`--log`, `status`, `alive`, `wait [--timeout] [--match]` with EOF drain, `tail [--lines]`, `kill`, `list`; `trap-exit` preserves quotes, runs LIFO inside an isolated teardown frame, auto-reaps scoped + hook-spawned children, and preserves exit code/error latch).
- **AC-3 (`"""` & `write-file`):** Done (1:1 line numbers, unterminated error, bare `<<EOF` refusal untouched; `write-file` in `WRITE_COMMANDS`, enforces `resolve_path(..., true)` and `--read-only`).
- **AC-4 (`reparse` & `stat --no-follow`):** Done (`resolve_path_no_follow` prevents canonicalizing through leaf junctions/symlinks; `--sandbox` validated on parent; `stat --no-follow` / `-L` reports `is_reparse`).
- **AC-5 (Pilot `scripts/wt-guard.ash`):** Done (exits `0` on clean dir, `1` on dir containing a junction OR directly on a junction without descending into target, `2` on missing path/arg).
- **AC-6 (Docs & Verification):** Done (`script-runtime.md` & `SKILL.md` updated; zero warnings in `ash-core`/`auto-shell`/`ash`; all target suites passed; independent review findings fixed and re-verified).

## 2. Tasks

- [x] Rebase & push `main` (`ec7bb44..d7d1b7a`).
- [x] Create sibling worktree `D:\autostack\auto-shell-plan-111` on branch `plan-111`.
- [x] Update Design 044, write PLAN-111, bump `NEXT.md` to `112`.
- [x] Add `"write-file"` to `WRITE_COMMANDS` in `ash-core/src/security.rs`.
- [x] Implement `script_proc.rs`, wire `ShellContext` & `Shell` teardown scope (`with_script_scope`), implement & register `proc` and `trap-exit`.
- [x] Add `"""` multi-line raw block preprocessing in `shell/mod.rs` and implement & register `write-file`.
- [x] Implement & register `reparse` (with `resolve_path_no_follow`), enhance `stat --no-follow` (`-L`).
- [x] Create `scripts/wt-guard.ash`, update `script-runtime.md` and `SKILL.md`.
- [x] Add unit & integration tests (incl. `plan111_proc_spawn_wait_tail_kill_and_auto_reap`, `plan111_multiline_triple_quote_and_write_file`, `plan111_reparse_and_wt_guard_pilot` incl. direct-on-link check).
- [x] Run verification suite, independent review (`Plan 111 Reviewer`), fix all findings, re-verify, archive, merge to `main`, and clean worktree.

## 3. Verification Results

- `cargo check --workspace --all-targets`: passed (zero warnings in `ash-core`, `auto-shell`, `ash`).
- `ash-core` lib: **423 passed, 0 failed**.
- `auto-shell` lib (`--test-threads=1`): **804 passed, 0 failed**.
- `ash` lib: **160 passed, 0 failed**.
- `ace_repl`: **7 passed, 0 failed**.
- `ace_reuse`: **2 passed, 0 failed**.
- `ace_script`: **33 passed, 0 failed** (incl. all 3 PLAN-111 end-to-end tests + direct-on-link `reparse check` / `wt-guard.ash` checks).
- `command_result`: **4 passed, 0 failed**.
- `completion_runtime`: **2 passed, 0 failed**.
- `docs_smoke`: **3 passed, 0 failed**.
- `git diff --check`: clean.

## 4. Review Record

- Independent reviewer `Plan 111 Reviewer` audited `6ee9d21` (`main..HEAD`) and returned `NEEDS_FIX` (1 blocker, 3 minor):
  1. **[blocker fixed]** `reparse` called `shell.resolve_path(path_arg, false)`, which canonicalized through leaf symlinks/junctions → added `ShellContext::resolve_path_no_follow` (canonicalizes parent for `--sandbox`, never follows leaf; also handles `file_name() == None` such as `.`/`..`), switched `reparse.rs` to it, and added direct-on-link `reparse check <link>` + `wt-guard.ash <link>` tests in `ace_script.rs`.
  2. **[minor fixed]** `ScriptProcManager::wait` could miss late output lines from fast-exiting processes when `regex.is_some()` → added bounded EOF drain loop waiting until `open_streams == 0` or match found.
  3. **[minor fixed]** `trap-exit` `join(" ")` dropped quotes on whitespace args → added `quote_if_needed()`.
  4. **[minor fixed]** `with_script_scope` restored `prev_hooks`/`prev_proc_ids` before running hooks → kept teardown hooks/procs isolated during hook execution and reaped any hook-spawned children before restoring outer scope.
