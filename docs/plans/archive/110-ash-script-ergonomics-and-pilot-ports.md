---
plan_id: PLAN-110
status: archived
feature_name: ash-script-ergonomics-and-pilot-ports
created_at: 2026-12-25
updated_at: 2026-12-25
design: ../../designs/044-ash-script-migration-and-runtime-ergonomics.md
---

# [PLAN-110] `ash` Script Runtime Ergonomics & Pilot `.ash` Ports

## 0. Summary

Implemented Phase 1 of [Design 044](../../designs/044-ash-script-migration-and-runtime-ergonomics.md) purely inside `auto-shell` (zero `auto-lang` changes):

1. Script identity: `$0`, `$ASH_SCRIPT_PATH`, `$ASH_SCRIPT_DIR` via shared `Shell::with_script_identity` used by both `execute_script_file` and `source_file` (normalized without Windows `\\?\` / `\\?\UNC\` prefix, backslashes normalized to `/` on Windows, restored on ok and error paths).
2. Structured `argv` built-in command (`all`, `count`, `get`, `has`, `opt`, `positionals`, `script`) with `passthrough_flags` so secondary `--help` inspects script args.
3. Platform metadata (`sys os` / `sys platform`) and monotonic timing (`date epoch-ms`, `monotonic-ms`, `monotonic-us`, `elapsed-ms`, `elapsed-us` returning `I64` / `AtomType::CountResult`, rejecting negative `start`, saturating at `0`).
4. Two real paired pilot ports: `ash-gui/ash-gui-auto/run_vm.ash` and `scripts/bench-startup.ash` (existing `.sh` / `.ps1` kept intact).
5. Spec (`docs/specs/script-runtime.md`), skill (`skills/ash-scripting/SKILL.md`), unit tests, and end-to-end integration tests.

## 1. Acceptance Criteria

- **AC-1 (Design doc & plan hygiene):** Done (`designs/044-ash-script-migration-and-runtime-ergonomics.md`, this plan, `docs/plans/NEXT.md`).
- **AC-2 (Script identity):** Done (`execute_script_file` + `source_file` share `with_script_identity`; ok & error restore verified in unit tests; forward-slash normalization verified on Windows).
- **AC-3 (`argv` command):** Done (`all`, `count`, `get`, `has`, `opt`, `positionals`, `script`, `--`, `--flag=val`, secondary `--help`, `flag.starts_with('-')` guard in `read_option`).
- **AC-4 (`sys os` & `date` timers):** Done (`sys os`/`platform` verified including `dylib_prefix` and `path_sep`; `date` timers verified including saturation and negative-start rejection).
- **AC-5 (Pilot `.ash` scripts):** Done (`run_vm.ash --dry-run` incl. relative `--auto-bin`/`--script` cwd resolution; `bench-startup.ash` incl. omitted-`--bin` flag regression).
- **AC-6 (Docs & verification):** Done (`script-runtime.md` & `SKILL.md` updated; zero warnings in `ash-core`/`auto-shell`/`ash`; independent review findings resolved and re-verified).

## 2. Tasks

- [x] Create worktree `D:\autostack\auto-shell-plan-110` on branch `plan-110` (sibling path so relative Cargo deps resolve without junctions).
- [x] Write `designs/044-ash-script-migration-and-runtime-ergonomics.md`, this plan, and update `docs/plans/NEXT.md`.
- [x] Add `script_path()` / `script_args()` to `ShellContext`, add `script_path` tracking + `normalize_script_path` + `with_script_identity` + `$0` interpolation in `Shell`.
- [x] Implement and register `ash/auto-shell/src/cmd/commands/argv.rs`.
- [x] Extend `sys.rs` (`sys os` / `sys platform`) and `date.rs` (`epoch-ms`, `monotonic-ms`, `monotonic-us`, `elapsed-ms`, `elapsed-us`).
- [x] Author `ash-gui/ash-gui-auto/run_vm.ash` and `scripts/bench-startup.ash` (leaving existing `.sh`/`.ps1` intact).
- [x] Update `docs/specs/script-runtime.md` and `skills/ash-scripting/SKILL.md`.
- [x] Add unit & integration tests (`argv`, `sys`, `date`, `with_script_identity` ok+err restore, `ace_script.rs` end-to-end + pilot regressions).
- [x] Run `cargo check --workspace --all-targets`, workspace tests, and both pilot scripts.
- [x] Independent review (`Plan 110 Reviewer`), fix all blockers & minor findings, re-verify, archive, merge to `main`, and clean worktree.

## 3. Verification Results

- `cargo check --workspace --all-targets`: passed (zero warnings in `ash-core`, `auto-shell`, `ash`; upstream warnings in `auto-lang`/`auto-ai` unchanged).
- `ash-core` lib: **423 passed, 0 failed**.
- `auto-shell` lib (`--test-threads=1`): **800 passed, 0 failed** (note: `ai::suggest::tests::take_pending_drains_so_not_shown_twice` has a pre-existing parallel global-state race).
- `ash` lib: **160 passed, 0 failed**.
- `ace_script`: **30 passed, 0 failed** (incl. `plan110_script_identity_and_argv_command`, `plan110_sys_os_and_date_monotonic`, `plan110_pilot_scripts_run_end_to_end`).
- `ace_repl`: **7 passed, 0 failed**.
- `ace_reuse`: **2 passed, 0 failed**.
- `command_result`: **4 passed, 0 failed**.
- `completion_runtime`: **2 passed, 0 failed**.
- `docs_smoke`: **3 passed, 0 failed**.
- `git diff --check`: clean.
- Pilot runs:
  - `run_vm.ash --dry-run`: `os=windows (x86_64)`, `script_dir=D:/autostack/auto-shell-plan-110/ash-gui/ash-gui-auto`, `backend_lib=D:/autostack/auto-shell-plan-110/ash-gui/ash-server/target/debug/ash_server.dll`, exit 0.
  - `bench-startup.ash --bin target/debug/ash.exe --iterations 3 --warmup 1`: `ash --version min=18103us avg=18833.33us max=19476us (n=3)`, `ash -c true min=18345us avg=20883us max=25135us (n=3)`, exit 0.
- Pre-existing unrelated failure noted: `examples_av` (48 failed / 2 passed) invokes retired `--script-engine autovm` (retired in upstream commit `590171b`).

## 4. Review Record

- Independent reviewer `Plan 110 Reviewer` audited `9f7af9b` (`main..HEAD`) and returned `NEEDS_FIX` with 2 blockers and 3 minor items:
  1. **[blocker fixed]** `source_file` bypassed `execute_script_file` identity binding → extracted shared `Shell::with_script_identity` used by both `execute_script_file` and `source_file`, plus ok+error restore tests and doc alignment.
  2. **[blocker fixed]** `bench-startup.ash` fell back to `argv get 0` when `--bin` was omitted and flags were passed → guarded with `!pos0.starts_with("-")` + regression assertion in `ace_script.rs`.
  3. **[minor fixed]** `run_vm.ash` launch-path edge cases → added `resolve_from_cwd` before `cd`, quoted `"$auto_bin"` and forwarded args, stopped filtering after `--`, and switched to strict `.starts_with(...)` prefix matching + regression assertion in `ace_script.rs`.
  4. **[minor fixed]** `shell/tests.rs:1712` trailing whitespace & missing error-path test → cleaned and added `Err` restore assertions for `source_file`.
  5. **[minor fixed]** Plan doc checkboxes/record updated on archive.
  - Additional non-blocking notes also fixed: `argv.rs` `read_option` `flag.starts_with('-')` guard; `date.rs` negative-start rejection + `elapsed-ms` saturation test + flake-proof `e_us >= 0`; `sys.rs` `platform` alias help/error text + `dylib_prefix`/`path_sep` assertions.
