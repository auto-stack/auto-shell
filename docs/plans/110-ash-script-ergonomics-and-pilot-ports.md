---
plan_id: PLAN-110
status: executing
feature_name: ash-script-ergonomics-and-pilot-ports
created_at: 2026-12-25
updated_at: 2026-12-25
design: ../../designs/044-ash-script-migration-and-runtime-ergonomics.md
---

# [PLAN-110] `ash` Script Runtime Ergonomics & Pilot `.ash` Ports

## 0. Summary

Implement Phase 1 of [Design 044](../../designs/044-ash-script-migration-and-runtime-ergonomics.md) purely inside `auto-shell` (no `auto-lang` changes):

1. Script identity: `$0`, `$ASH_SCRIPT_PATH`, `$ASH_SCRIPT_DIR` (saved/restored across `execute_script_file`, normalized without Windows `\\?\` verbatim prefix).
2. Structured `argv` built-in command (`all`, `count`, `get`, `has`, `opt`, `positionals`, `script`).
3. Platform metadata (`sys os` / `sys platform`) and monotonic timing (`date epoch-ms`, `monotonic-ms`, `monotonic-us`, `elapsed-ms`, `elapsed-us`).
4. Two real paired pilot ports: `ash-gui/ash-gui-auto/run_vm.ash` and `scripts/bench-startup.ash`.
5. Spec, skill, and integration/unit test coverage.

## 1. Acceptance Criteria

- **AC-1 (Design doc & plan hygiene):** `designs/044-ash-script-migration-and-runtime-ergonomics.md`, `docs/plans/110-ash-script-ergonomics-and-pilot-ports.md`, and `docs/plans/NEXT.md` accurately capture the `D:/autostack` survey, ranked gaps, and roadmap.
- **AC-2 (Script identity):** In file scripts, `$0`, `$ASH_SCRIPT_PATH`, and `$ASH_SCRIPT_DIR` resolve to the normalized script path/dir (no `\\?\` prefix on Windows). Calling `Shell::execute_script_file` restores the previous script path and local vars on exit (including error paths).
- **AC-3 (`argv` command):** `argv` exposes `all`, `count`, `get <idx> [default]`, `has <flag> [alias...]`, `opt <flag> [default]`, `positionals` (honoring `--`), and `script` (`{path, dir, name}`). Secondary `--help` (e.g. `argv has --help`) checks the script's args rather than printing `argv` help.
- **AC-4 (`sys os` & `date` timers):** `sys os` returns `{os, arch, family, exe_ext, dylib_prefix, dylib_ext, path_sep}`. `date epoch-ms`, `monotonic-ms`, `monotonic-us`, `elapsed-ms`, and `elapsed-us` return valid `I64` / `AtomType::CountResult` values and elapsed helpers saturate at 0.
- **AC-5 (Pilot `.ash` scripts):**
  - `ash ash-gui/ash-gui-auto/run_vm.ash --dry-run` exits 0 and prints resolved script dir, backend cdylib path, and `auto` binary info.
  - `ash scripts/bench-startup.ash --bin <ash_exe> --iterations 2 --warmup 1` exits 0 and prints latency summary lines for `ash --version` and `ash -c true`.
- **AC-6 (Docs & verification):** `docs/specs/script-runtime.md` and `skills/ash-scripting/SKILL.md` document the new helpers; `cargo check --workspace --all-targets` passes with zero warnings; `cargo test --workspace` passes; independent review gate approves with zero unresolved findings.

## 2. Tasks

- [x] Create worktree `.worktree/plan-110` on branch `plan-110`.
- [x] Write `designs/044-ash-script-migration-and-runtime-ergonomics.md`, this plan, and update `docs/plans/NEXT.md`.
- [ ] Add `script_path()` / `script_args()` to `ShellContext`, add `script_path` tracking + `normalize_script_path` + `$0` interpolation in `Shell`.
- [ ] Implement and register `ash/auto-shell/src/cmd/commands/argv.rs`.
- [ ] Extend `sys.rs` (`sys os`) and `date.rs` (`epoch-ms`, `monotonic-ms`, `monotonic-us`, `elapsed-ms`, `elapsed-us`).
- [ ] Author `ash-gui/ash-gui-auto/run_vm.ash` and `scripts/bench-startup.ash` (leaving existing `.sh`/`.ps1` intact).
- [ ] Update `docs/specs/script-runtime.md` and `skills/ash-scripting/SKILL.md`.
- [ ] Add unit & integration tests (`argv`, `sys`, `date`, `Shell::execute_script_file` restore, `ace_script.rs` end-to-end + pilot runs).
- [ ] Run `cargo check --workspace --all-targets`, `cargo test --workspace`, and both pilot scripts.
- [ ] Independent review (`Plan 110 Reviewer`), fix findings if any, archive, merge to `main`, and clean worktree.

## 3. Verification Commands

```powershell
cargo check --workspace --all-targets
cargo test --workspace
cargo run -p ash -- scripts/bench-startup.ash --bin target/debug/ash.exe --iterations 3 --warmup 1
cargo run -p ash -- ash-gui/ash-gui-auto/run_vm.ash --dry-run
```

## 4. Review Record

*(Pending execution and independent review.)*
