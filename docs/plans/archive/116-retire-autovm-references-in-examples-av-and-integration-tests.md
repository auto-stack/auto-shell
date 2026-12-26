# PLAN-116: Retire `autovm` References in `examples_av` and Integration Tests

- **Status:** Completed (archived)
- **Date:** 2026-12-26
- **Depends on:** [PLAN-115](115-phase5-env-scoping-argv-rest-and-final-paired-ports.md) (`70ae1d4`)
- **Zero new dependencies:** `Cargo.lock` unchanged.

## Goal

Update `ash/ash/tests/examples_av.rs`, `ash/ash/tests/ace_repl_linux.rs`, and `ash/ash/tests/ace_script.rs` to match the retired `--script-engine autovm` contract (`ash.engine/autovm-retired`, `PLAN-1274 CLI-05`, where `ScriptEngine::default() == ScriptEngine::Av` on all platforms), then run all `ash` integration test targets (`cargo test -p ash --tests`) to confirm zero failures.

## Scope & Deliverables

1. **`ash/ash/tests/examples_av.rs`**
   - Update `run()` to accept `engine: Option<&str>` (`None` omits `--script-engine` to exercise the default engine; `Some(e)` passes `--script-engine <e>`).
   - Add `assert_no_engine_crash(rel, r)` verifying zero `ash.engine/autovm-retired`, `verify diagnostic`, `av.trap/`, `panicked at`, and `unexpected token` errors in stderr.
   - Update `assert_same` and `assert_same_modulo_blank_lines` to compare default (`None`) vs explicit `Some("av")`, asserting identical results and zero engine crashes.
   - Add `retired_autovm_engine_is_refused_on_example_script` verifying `--script-engine autovm` exits non-zero with `ash.engine/autovm-retired` and creates no files.
   - Update all 15 populated-fixture `contract__*` tests to run on `Some("av")`, preserving 100% of every `av` functional assertion while removing obsolete `autovm` branches and `D-984-01` `autovm` expectations.

2. **`ash/ash/tests/ace_repl_linux.rs`**
   - Update `v03_linux_autovm_positive_control_observes_all_hooks` (and header doc comment) to assert `--script-engine autovm -s` fails non-zero, stderr contains `ash.engine/autovm-retired`, and `ASH_AUTOVM_TRACE` remains empty.

3. **`ash/ash/tests/ace_script.rs`**
   - In `v05_default_engine_still_runs_the_pilot_script` (~line 437), assert `engine = "av"` and `sb.autovm_events().is_empty()` unconditionally across all platforms.

## Acceptance Criteria
1. `cargo test -p ash --test examples_av` passes **51/51** (0 failed).
2. `cargo test -p ash --tests` passes across all integration test targets with 0 failures (or any newly discovered unrelated failures are triaged cleanly).
3. `Cargo.lock` untouched; independent review verdict **`PASS`**.

## Verification Log
All 14 runnable Windows integration test targets in `ash` passed (**138 passed; 0 failed; 0 ignored**, run sequentially with `CARGO_INCREMENTAL=0` and `-j 2`):

| Target | Result |
|---|---|
| `examples_av` | **51 passed; 0 failed** |
| `ace_script` | **42 passed; 0 failed** |
| `ace_repl` | **7 passed; 0 failed** |
| `ls_render` | **7 passed; 0 failed** |
| `renderer_golden` | **6 passed; 0 failed** |
| `examples_parity` | **4 passed; 0 failed** |
| `command_result` | **4 passed; 0 failed** |
| `phase1a_agent_cli_mcp` | **4 passed; 0 failed** |
| `docs_smoke` | **3 passed; 0 failed** |
| `phase3d_explore_and_prompt` | **3 passed; 0 failed** |
| `ace_reuse` | **2 passed; 0 failed** |
| `completion_runtime` | **2 passed; 0 failed** |
| `parity` | **2 passed; 0 failed** |
| `examples_smoke` | **1 passed; 0 failed** |
| **Total** | **138 passed; 0 failed** |

- `ace_repl_linux.rs` (`#![cfg(target_os = "linux")]`): reviewed syntactically and semantically consistent with `ash.engine/autovm-retired`.
- `Cargo.lock`: untouched.
- Independent Review (`Plan 116 Reviewer`): **`PASS`**.
