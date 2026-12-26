# PLAN-115: Phase 5 — Per-Command Env Scoping, `argv rest`, and Final 2 Paired Script Ports

- **Status:** Completed (archived)
- **Date:** 2026-12-26
- **Design:** [Design 044](../../designs/044-ash-script-migration-and-runtime-ergonomics.md) (Phase 5)
- **Depends on:** [PLAN-114](114-phase4-complete-ok-stat-epoch-lock-env-get-and-policy-port.md) (`63e8e05`)
- **Zero new dependencies:** `Cargo.lock` unchanged.

## Goal

Finish the last **2 of 9** non-bootstrap paired `.ps1`/`.sh` script migrations listed in Design 044 §2 by adding ordered per-invocation environment scoping (`--env KEY=VAL` / `--unset KEY`) to `complete` and `proc spawn` plus `argv rest`:

1. `scripts/desktop.ash` — cross-platform port of `auto-os/scripts/desktop.{ps1,sh}`.
2. `scripts/build-notes-service.ash` — cross-platform port of `auto-os/scripts/build_notes_service.{ps1,sh}`.

## Scope & Deliverables

### 1. Ordered `EnvOp` and `ProcessEnv` helpers (`ash-core`)
- `ash-core/src/cmd/external.rs`:
  - Add `pub enum EnvOp { Set(String, String), Unset(String) }`.
  - Add `ProcessEnv::set_var`, `ProcessEnv::unset_var`, and `ProcessEnv::apply_ops` (with case-insensitive matching on Windows and exact matching elsewhere) so `unset` clears prior `set` entries and `set` clears prior `remove` entries (last-write-wins regardless of `apply_to`'s remove-then-set ordering).
  - Unit tests covering ordering and platform key matching.

### 2. Per-invocation `--env` / `--unset` on `complete`
- `ash/auto-shell/src/cmd/commands/complete.rs`:
  - Parse leading repeatable `--cwd <dir>` / `--cwd=<dir>`, `--env <KEY=VAL>` / `--env=<KEY=VAL>`, `--unset <KEY>` / `--unset=<KEY>`, and `--`.
  - Validate `--env` contains `=` with non-empty key; validate `--unset` key is non-empty.
  - Apply `env_ops` to a cloned `ProcessEnv` for external execution (parent env untouched).
  - Builtin fallback calls `ShellContext::execute_with_overrides(&cmd_line, cwd_path, &env_ops)`, which snapshots and unconditionally restores `current_dir` and session env overrides/removals on `Shell`.
  - Unit tests covering `--env`, `--unset` (including parent-exported vars), ordered conflicts, external and builtin fallback, and parent env immutability.

### 3. Per-invocation `--env` / `--unset` on `proc spawn`
- `ash/auto-shell/src/cmd.rs` & `ash/auto-shell/src/shell/mod.rs`:
  - Extend `ShellContext::script_proc_spawn` to accept `env_ops: &[ash_core::cmd::external::EnvOp]`.
  - Clone `self.process_env()` and apply `env_ops` before spawning child process.
- `ash/auto-shell/src/cmd/commands/proc.rs`:
  - Parse repeatable `--env <KEY=VAL>` / `--env=<KEY=VAL>` and `--unset <KEY>` / `--unset=<KEY>` on `proc spawn` alongside `--log`, `--cwd`, and `--`.
  - Unit test verifying scoped env delivery and parent env immutability.

### 4. `argv rest` subcommand
- `ash/auto-shell/src/cmd/commands/argv.rs`:
  - Add `argv rest` returning arguments strictly after the first `"--"` separator (empty array if absent).
  - Unit tests covering missing `--`, trailing `--`, and pass-through flags.

### 5. Final 2 Paired Script Ports
- `scripts/desktop.ash`:
  - Parity with `auto-os/scripts/desktop.{ps1,sh}`: `vue`/`iced` (positional or `--track`), `--fullscreen`, `--dry-run`, `--ace-min`, `--os-root`, `--lang-root`, `--ui-root`, `--man-root`, `--build-root`, `--candidate-dir`, `--self-test`, `--ash`, `--help`/`-h`, and `--` pass-through args via `argv rest`.
  - Enforces mutual exclusion (`--candidate-dir` vs `--build-root`), `--ace-min` requires `iced`, sibling directory names and shared parent (case-insensitive on Windows), `examples/desktop-host` for `vue`, artifact presence checks, ACE candidate stamping on source `iced`, and scoped child env via `complete --cwd ... --env ... --unset ...`.
  - `--self-test` covers all 6 validation and dry-run paths.
- `scripts/build-notes-service.ash`:
  - Parity with `auto-os/scripts/build_notes_service.{ps1,sh}`: `--notes-root`, `--port`, `--wait-secs`, `--target-root`, `--os-root`, `--auto-bin`, `--lang-root`, `--artifacts-home`, `--dry-run`, `--self-test`, `--ash`, `--help`/`-h`.
  - Enforces strict A-01 binding (wait for `AUTO_SERVICE_READY` with `proc spawn --cwd ... --log ... --env AUTO_ALLOW_PARTIAL_DB=1` + optional `AUTO_GENERATED_TARGET_ROOT`, `proc wait`, `proc kill`; member name extracted from last `Generated Rust server: <member>/` line; unique `<member><exe_ext>` under `<target_root>/release/` or `<target_root>/*/release/`; `stat` `modified_epoch` correlation check requiring `Finished` when older than build start) and A-03 SHA-256 receipt output.
  - `--self-test` exercises both the full happy path and the A-01 failure gate (exit 3 without touching published binary).

### 6. AV Integration Tests (`ash/ash/tests/ace_script.rs`)
- `plan115_complete_proc_env_scoping_and_argv_rest`
- `plan115_desktop_ash_self_test`
- `plan115_build_notes_service_ash_self_test`

## Acceptance Criteria
1. `cargo test --manifest-path ash-core/Cargo.toml --lib` passes (0 failures).
2. `cargo test --manifest-path ash/Cargo.toml -p auto-shell --lib` passes (0 failures).
3. `cargo test --manifest-path ash/Cargo.toml -p ash --test ace_script` passes (0 failures, including 3 new `plan115_*` tests).
4. Live CLI smoke checks pass:
   - `ash.exe scripts/desktop.ash --self-test --ash <debug-ash>`
   - `ash.exe scripts/desktop.ash --os-root D:/autostack/auto-os --track iced --dry-run`
   - `ash.exe scripts/build-notes-service.ash --self-test --ash <debug-ash>`
5. `Cargo.lock` unchanged; zero compiler warnings introduced; independent review verdict **`PASS`**.

## Verification Log
- `cargo test --manifest-path ash-core/Cargo.toml --lib`: **424 passed; 0 failed** (includes `process_env_apply_ops_is_last_write_wins`).
- `cargo test --manifest-path Cargo.toml -p auto-shell --lib`: **817 passed; 0 failed** (includes `complete_scopes_env_and_unset_without_mutating_parent`, `proc_spawn_scopes_env_without_mutating_parent`, `extract_rest_returns_args_after_first_double_dash`).
- `cargo test --manifest-path Cargo.toml -p ash --test ace_script`: **42/42 verified** (40/42 on full run before `.ash` fixes + 3/3 `plan115_*` after fixes: `plan115_complete_proc_env_scoping_and_argv_rest`, `plan115_desktop_ash_self_test`, `plan115_build_notes_service_ash_self_test`).
- Live CLI checks (`target/debug/ash.exe --script-engine av`):
  - `scripts/desktop.ash --self-test --ash <debug-ash>` → exit `0` (`[self-test] desktop launcher OK`).
  - `scripts/desktop.ash --os-root D:/autostack/auto-os --track iced --dry-run` → exit `0` (resolves sibling `auto-{lang,ui,man,os}`).
  - `scripts/build-notes-service.ash --self-test --ash <debug-ash>` → exit `0` (`[self-test] build-notes-service OK`, covering happy path, A-01 failure gate exit `3`, and `--dry-run`).
  - `scripts/build-notes-service.ash --os-root D:/autostack/auto-os --dry-run` → exit `0`.
- `Cargo.lock`: untouched (`git status -sb` clean).
- Independent Review (`Plan 115 Reviewer`): **`NEEDS_FIX`** → fixed all 3 blocking items (`build-notes-service.ash --dry-run` global pre-scan ordering, `Cargo.lock` restore, `desktop.ash` quoted `--apps-dir` & `$extras_display` + exit-code propagation + minor parity items + Unix exec-bit check in `complete.rs`) → re-review **`PASS`**.
