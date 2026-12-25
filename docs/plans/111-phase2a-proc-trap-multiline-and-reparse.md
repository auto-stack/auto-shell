---
plan_id: PLAN-111
status: executing
feature_name: phase2a-proc-trap-multiline-and-reparse
created_at: 2026-12-25
updated_at: 2026-12-25
design: ../../designs/044-ash-script-migration-and-runtime-ergonomics.md
---

# [PLAN-111] Design 044 Phase 2A: `proc`, `trap-exit`, Multi-line `"""`, `write-file`, `reparse` & `wt-guard.ash`

## 0. Summary

Deliver Phase 2A of [Design 044](../../designs/044-ash-script-migration-and-runtime-ergonomics.md) purely inside `auto-shell` (leaving `auto-lang` untouched):

1. `ScriptProcManager` + `proc` built-in (`spawn`, `status`, `alive`, `wait`, `tail`, `kill`, `list`) reusing `agent::exec::ProcessTreeGuard`.
2. `trap-exit` built-in (`<cmd...>`, `--list`, `--clear`) with LIFO teardown, automatic reaping of scoped `proc` children, and exit-code/error-latch preservation across `execute_script_file`, `source_file`, and `ScriptEntry::Stdin`.
3. Multi-line `"""` raw block string preprocessing (1:1 diagnostic line-number preservation; bare `<<EOF` heredoc refusal kept intact) + `write-file` (`--from-env`, `--text`, `--append`, `--mkdir`) guarded by `WRITE_COMMANDS` and `resolve_path(..., true)`.
4. Non-following `reparse` built-in (`check`, `scan --limit <N>`) + `stat --no-follow` (`-L`).
5. Cross-platform pilot `scripts/wt-guard.ash` replacing `wt-guard.{ps1,sh}`.

## 1. Acceptance Criteria

- **AC-1 (Docs):** `designs/044-ash-script-migration-and-runtime-ergonomics.md` distinguishes Phase 1 (done), Phase 2A (PLAN-111), and Phase 2B (future `auto-lang` streaming console); `docs/plans/NEXT.md` bumped to `112`.
- **AC-2 (`proc` & `trap-exit`):** `proc spawn` enforces `SecurityPolicy::check`, spawns direct (no platform shell wrapper), supports `--cwd`/`--log`, `status`, `alive`, `wait [--timeout] [--match]`, `tail [--lines]`, `kill`, and `list`. `trap-exit` runs hooks in LIFO order on exit (ok, error, `exit(code)`, cancelled), auto-reaps scoped children, and preserves the script's exit code/error latch.
- **AC-3 (`"""` & `write-file`):** Multi-line `"""` raw blocks preserve quotes, `$literal`, and blank lines, keep diagnostic line numbers 1:1 with the source file, report unterminated blocks cleanly, and keep bare `cat <<EOF` refusal untouched. `write-file` supports `--from-env`, `--text`, pipeline input, `--append`, `--mkdir`, enforces `resolve_path(..., true)`, and is blocked by `--read-only`.
- **AC-4 (`reparse` & `stat --no-follow`):** `reparse check` and `reparse scan [--limit <N>]` inspect via `symlink_metadata` without following junctions or symlinks; `stat --no-follow` (`-L`) inspects the link itself and sets `is_reparse`.
- **AC-5 (Pilot `scripts/wt-guard.ash`):** Exits `0` on clean dir, `1` on dir containing a junction/symlink (reporting the link without descending into its target), and `2` on missing path/arg.
- **AC-6 (Docs & Verification):** `docs/specs/script-runtime.md` and `skills/ash-scripting/SKILL.md` updated; zero warnings in `ash-core`/`auto-shell`/`ash`; all target test suites pass; independent review approved.

## 2. Tasks

- [x] Rebase & push `main` (`ec7bb44..d7d1b7a`).
- [x] Create sibling worktree `D:\autostack\auto-shell-plan-111` on branch `plan-111`.
- [x] Update Design 044, write PLAN-111, bump `NEXT.md` to `112`.
- [ ] Add `"write-file"` to `WRITE_COMMANDS` in `ash-core/src/security.rs`.
- [ ] Implement `script_proc.rs`, wire `ShellContext` & `Shell` teardown scope (`with_script_scope`), implement & register `proc` and `trap-exit`.
- [ ] Add `"""` multi-line raw block preprocessing in `shell/mod.rs` and implement & register `write-file`.
- [ ] Implement & register `reparse`, enhance `stat --no-follow` (`-L`).
- [ ] Create `scripts/wt-guard.ash`, update `script-runtime.md` and `SKILL.md`.
- [ ] Add unit & integration tests (incl. `plan111_proc_spawn_wait_tail_kill_and_auto_reap`, `plan111_multiline_triple_quote_and_write_file`, `plan111_reparse_and_wt_guard_pilot`).
- [ ] Run verification suite, independent review (`Plan 111 Reviewer`), fix any findings, archive, merge to `main`, and clean worktree.

## 3. Verification Commands

```powershell
git diff --check
cargo check --workspace --all-targets
cargo test -p ash-core --lib
cargo test -p auto-shell --lib -- --test-threads=1
cargo test -p ash --lib
cargo test -p ash --test ace_script --test ace_repl --test ace_reuse --test command_result --test completion_runtime --test docs_smoke
```

## 4. Review Record

*(Pending execution and independent review.)*
