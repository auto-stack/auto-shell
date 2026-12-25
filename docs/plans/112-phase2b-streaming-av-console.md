---
plan_id: PLAN-112
status: executing
feature_name: phase2b-streaming-av-console
created_at: 2026-12-25
updated_at: 2026-12-25
design: ../../designs/044-ash-script-migration-and-runtime-ergonomics.md
---

# [PLAN-112] Design 044 Phase 2B: Live Streaming AV Console

## 0. Summary

Add additive streaming `ConsoleSink` entrypoints to `auto-lang-ace-host::shell_bridge` (`run_shell_script_streaming` and `execute_prepared_shell_script_streaming`) and wire CLI/terminal AV runs in `auto-shell` to stream `print`/`eprint`/`shell_run` live to stdout/stderr in program order (while preserving buffered delivery for `OutputHook` embedders).

## 1. Acceptance Criteria

- **AC-1 (`auto-lang-ace-host` API):** `ConsoleSink`, `StreamingConsole` (enforcing `MAX_CALL_BYTES`, `MAX_RUN_BYTES`, cancel polls), `run_shell_script_streaming`, and `execute_prepared_shell_script_streaming` added in `shell_bridge.rs` with unit test verifying live interleaving, empty residual buffers, `ace.console/required`, and stale-scope refusal. Existing buffered entrypoints unchanged.
- **AC-2 (`auto-shell` wiring):** `script_engine_av.rs` uses `StdioConsoleSink` when `!shell.has_output_hook()` across all three execution sites (cache hit, fresh prepared, uncached), and retains buffered execution when an `OutputHook` is attached.
- **AC-3 (Live interleaving tests):** End-to-end `ace_script.rs` tests prove `print("before")` appears before an external command (`> cmd /c echo ...` / `> sh -c ...`) and `exit(5)` + `eprint` are preserved without double-printing.
- **AC-4 (Docs & verification):** `script-runtime.md`, Design 044, and `NEXT.md` updated; all target test suites pass with zero warnings in `ash-core`/`auto-shell`/`ash`; independent review approves both repos' diffs.

## 2. Tasks

- [x] Rebase & push `auto-shell` `main` (`d7d1b7a..edc41d8`).
- [ ] Add `ConsoleSink` streaming API + unit test in `auto-lang/crates/auto-lang-ace-host/src/shell_bridge.rs` and commit ONLY that file.
- [x] Create sibling worktree `D:\autostack\auto-shell-plan-112` on branch `plan-112`, update Design 044, PLAN-112, and `NEXT.md` (`113`).
- [ ] Wire `has_output_hook()` + `StdioConsoleSink` in `auto-shell` and update `docs/specs/script-runtime.md`.
- [ ] Add `plan112_*` end-to-end streaming tests in `ash/ash/tests/ace_script.rs`.
- [ ] Run full verification suite, independent review (`Plan 112 Reviewer`), archive, merge to `main`, and clean worktree.

## 3. Review Record

*(Pending execution and independent review.)*
