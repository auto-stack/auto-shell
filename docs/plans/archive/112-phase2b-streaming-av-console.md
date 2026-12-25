---
plan_id: PLAN-112
status: archived
feature_name: phase2b-streaming-av-console
created_at: 2026-12-25
updated_at: 2026-12-25
design: ../../designs/044-ash-script-migration-and-runtime-ergonomics.md
---

# [PLAN-112] Design 044 Phase 2B: Live Streaming AV Console

## 0. Summary

Added additive streaming `ConsoleSink` entrypoints to `auto-lang-ace-host::shell_bridge` (`run_shell_script_streaming` and `execute_prepared_shell_script_streaming`, commit `3fec2054a9` in `D:\autostack\auto-lang`) and wired CLI/terminal AV runs in `auto-shell` to stream `print`/`eprint`/`shell_run` live to stdout/stderr in program order (while preserving buffered delivery for `OutputHook` embedders).

## 1. Acceptance Criteria

- **AC-1 (`auto-lang-ace-host` API):** Done (`ConsoleSink`, `StreamingConsole`, `run_shell_script_streaming`, `execute_prepared_shell_script_streaming` added in `shell_bridge.rs`; existing buffered entrypoints untouched).
- **AC-2 (`auto-shell` wiring):** Done (`script_engine_av.rs` uses `StdioConsoleSink` when `!shell.has_output_hook()` across cache hit, fresh prepared, and uncached paths; retains buffered delivery when `OutputHook` is attached).
- **AC-3 (Live interleaving tests):** Done (`plan112_av_print_interleaves_live_with_external_commands` and `plan112_av_streaming_preserves_exit_code_and_stderr` passing).
- **AC-4 (Docs & verification):** Done (`script-runtime.md`, Design 044, and `NEXT.md` updated; all target suites green with zero warnings in `ash-core`/`auto-shell`/`ash`; independent review `APPROVED`).

## 2. Tasks

- [x] Rebase & push `auto-shell` `main` (`d7d1b7a..edc41d8`).
- [x] Add `ConsoleSink` streaming API + unit test in `auto-lang/crates/auto-lang-ace-host/src/shell_bridge.rs` (`3fec2054a9`).
- [x] Create sibling worktree `D:\autostack\auto-shell-plan-112` on branch `plan-112`, update Design 044, PLAN-112, and `NEXT.md` (`113`).
- [x] Wire `has_output_hook()` + `StdioConsoleSink` in `auto-shell` and update `docs/specs/script-runtime.md`.
- [x] Add `plan112_*` end-to-end streaming tests in `ash/ash/tests/ace_script.rs`.
- [x] Run full verification suite, independent review (`Plan 112 Reviewer`), archive, merge to `main`, and clean worktree.

## 3. Verification Results

- `auto-lang`: `cargo test -p auto-lang-ace-host --lib shell_bridge` — **2 passed, 0 failed** (zero new warnings).
- `auto-shell`: `cargo check --workspace --all-targets` — passed (zero warnings in `ash-core`, `auto-shell`, `ash`).
- `ash-core` lib: **423 passed, 0 failed**.
- `auto-shell` lib (`--test-threads=1`): **804 passed, 0 failed**.
- `ash` lib: **160 passed, 0 failed**.
- `ace_repl`: **7 passed, 0 failed**.
- `ace_reuse`: **2 passed, 0 failed**.
- `ace_script`: **35 passed, 0 failed** (incl. `plan112_av_print_interleaves_live_with_external_commands` and `plan112_av_streaming_preserves_exit_code_and_stderr`).
- `command_result`: **4 passed, 0 failed**.
- `completion_runtime`: **2 passed, 0 failed**.
- `docs_smoke`: **3 passed, 0 failed**.
- `git diff --check`: clean across both repos.

## 4. Review Record

- Independent reviewer `Plan 112 Reviewer` reviewed `auto-lang` commit `3fec2054a9` and `auto-shell-plan-112` commit `608da58` and returned **`APPROVED`** (zero blockers).
- Minor doc/comment polish applied on archive:
  - Restored `emit_av_console`'s doc comment directly above `fn emit_av_console` in `ash/auto-shell/src/shell/mod.rs`.
  - Updated comment above `emit_av_console` call in `ash/auto-shell/src/script_engine_av.rs` to note the streaming no-op.
  - Updated `exit(code)` table row in `docs/specs/script-runtime.md` to reflect streaming vs `OutputHook` buffered semantics.
  - Non-blocking note recorded: `streaming_shell_script_delivers_chunks_in_order_and_enforces_budget` in `shell_bridge.rs` tests ordering, empty residual buffers, `dispatches >= 4`, `ace.console/required`, and stale-scope refusal (budget checks match `ConsoleCapture` line-for-line by inspection; direct over-budget/cancel test left as optional follow-up).
