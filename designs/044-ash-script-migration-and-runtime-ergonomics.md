# Design 044: `ash` Script Migration Survey (`D:/autostack`) & Runtime Ergonomics

- **Status:** Completed (Phases 1–5 completed; 9/9 non-bootstrap paired `.ps1`/`.sh` script sets migrated — [PLAN-110](../docs/plans/archive/110-ash-script-ergonomics-and-pilot-ports.md), [PLAN-111](../docs/plans/archive/111-phase2a-proc-trap-multiline-and-reparse.md), [PLAN-112](../docs/plans/archive/112-phase2b-streaming-av-console.md), [PLAN-113](../docs/plans/archive/113-phase3-hash-random-mktemp-atomic-and-paired-ports.md), [PLAN-114](../docs/plans/archive/114-phase4-complete-ok-stat-epoch-lock-env-get-and-policy-port.md), [PLAN-115](../docs/plans/archive/115-phase5-env-scoping-argv-rest-and-final-paired-ports.md))
- **Baseline:** `ash (AutoShell) v0.5.1` (`ec7bb44`)
- **Date:** 2026-12-25
- **Related:** [Design 039](039-shell-structured-interop.md), [Design 041](041-ace-script-runtime.md), [script-runtime spec](../docs/specs/script-runtime.md)

## 1. Context & Goal

With `ash` v0.5.1 released as a daily-driver CLI shell, we audited all `*.ps1` and `*.sh` scripts across `D:/autostack` to answer two concrete questions:

1. Which real scripts can be rewritten in cross-platform `.ash` scripts today?
2. Which minimal script-runtime additions unlock the highest percentage of the remaining scripts?

## 2. Script Survey (`D:/autostack`)

Scanning `D:/autostack` while pruning `.git`, `target`, `node_modules`, `.worktree*`, `.wt`, `vendor`, `dist`, `gen`, `.venv`, `__pycache__`, `.am`, `.playwright-cli`, `build`, `out`, `scratch`, `tmp`, `.cargo-targets`, `.sccache`, `builds`, `daizhigev20`, `.tools`, `.locks`, `.retention`, `reader-017-samples`, `plan-arti*`, and `assets` yielded **796** `*.ps1` / `*.sh` files:

| Bucket | Count | Description |
|---|---:|---|
| Active operational / test scripts | **267** | ~245 unique after ~20 `auto-os/apps/*` submodule mirrors |
| Parity / fixture baselines | 157 | Mostly `auto-shell/ash/ash/tests/parity/cases/*/{bash.sh,pwsh.ps1}` |
| Historical attachments / evidence | 341 | `attachments/`, `evidence/`, `archive/`, `.cache/`, `.runtime/`, `spikes/`, `auto-ui/artifacts/` |
| Third-party | 31 | `readest/` |
| **Total** | **796** | |

### Active Scripts by Repo (267 total)

| Repo | Total | `.ps1` | `.sh` | Primary role |
|---|---:|---:|---:|---|
| `auto-lang` | 79 | 56 | 23 | Verification batteries (`verify-ac-*`, `verify-av-*`), plan/worktree helpers, benchmarks |
| `auto-os` | 62 | 36 | 26 | Desktop launcher, submodule checks, service builders, smoke tests, policy provisioning |
| `auto-input` | 33 | 33 | 0 | Windows IME / manager / installer / host acceptance tests (heavy Win32/UIA) |
| `auto-ui` | 12 | 11 | 1 | Verification runners, window capture helpers, clean/perf scripts |
| `auto-shell` | 9 | 5 | 4 | Installers, startup benchmark, Linux cross-build/VM verify, `ash-gui` launcher |
| `<root>` | 7 | 5 | 2 | `wt-guard`, `clean-targets`, `clean-autolang-targets`, `run-gallery-658` |
| `auto-ai` | 7 | 0 | 7 | `retranspile.sh` pipelines, daemon e2e harnesses, junction check |
| Others (`auto-pacs`, `auto-man`, `auto-blog`, `auto-term`, `skills`, `auto-vscode`, ...) | 58 | 28 | 30 | Packaging, API probes, skill verifiers, LSP build, repro scripts |

### Paired `.ps1` + `.sh` Scripts (10 sets)

Highest-leverage consolidation targets (2 platform scripts → 1 cross-platform `.ash`):

1. `auto-vscode/build-lsp.{ps1,sh}`
2. `auto-os/scripts/check-app-submodules.{ps1,sh}`
3. `auto-os/scripts/desktop.{ps1,sh}`
4. `auto-os/scripts/build_notes_service.{ps1,sh}`
5. `auto-os/scripts/fp_provision_policy.{ps1,sh}`
6. `auto-os/scripts/fp_provision_work_items_policy.{ps1,sh}`
7. `auto-shell/ash-gui/ash-gui-auto/run_vm.{ps1,sh}` *(Phase 1 pilot)*
8. `auto-shell/scripts/bench-startup.{ps1,sh}` *(Phase 1 pilot)*
9. `wt-guard.{ps1,sh}` *(blocked on ReparsePoint non-following traversal)*
10. `auto-shell/install.{ps1,sh}` *(bootstrap — cannot depend on `ash`)*

## 3. Feasibility Tiers (267 active scripts)

| Tier | Count | Share | Characteristics & Examples |
|---|---:|---:|---|
| **Tier 1 — Ready today** | **93** | **35%** | Linear build/clean/deploy/API-probe wrappers (`clean-example-targets.sh`, `deploy-website.ps1`, `build-lsp.{ps1,sh}`, `check-app-submodules.{ps1,sh}`, `auto-blog/tests/probe/*.ps1`, `auto-man/release.ps1`, `run-gallery-658.ps1`). |
| **Tier 2 — Needs small runtime ergonomics** | **76** | **28%** | Flag-heavy launchers (`desktop.{ps1,sh}`, `run_vm.{ps1,sh}`), benchmarks (`bench-startup.{ps1,sh}`, `measure-*-873.sh`), daemon/e2e harnesses (`e2e-daemon-a2r.sh`, `smoke-020..037`), template generators (`new-plan.sh`, `retranspile.sh`). |
| **Tier 3 — Keep in PowerShell / Bash** | **98** | **37%** | Bootstrap installers (`auto-shell/install.{ps1,sh}`, 2), Windows `.NET`/Win32/UIA/COM/ReparsePoint (~78: `auto-input/windows/*`, `wt-guard.ps1`, `clean-targets.ps1`, `capture_*.ps1`, `uia_act.ps1`), Linux `systemd`/`nginx`/QEMU/guest VM (~18: `install-nginx.sh`, `auto-os-distro/*`, `verify-linux-vm.sh`). |

## 4. Ranked Gaps in `ash v0.5.1` Script Mode

Measured across the 267 active scripts and verified against `ash/auto-shell/src/script_engine_av.rs` and `ash/auto-shell/src/shell/mod.rs`:

| # | Gap | Scripts affected | Share | Notes |
|---|---|---:|---:|---|
| 1 | **No script identity (`$0`, `$ASH_SCRIPT_PATH`, `$ASH_SCRIPT_DIR`)** | 160 / 267 | 60% | Nearly every script resolves `REPO_ROOT` relative to `$PSScriptRoot` / `BASH_SOURCE[0]`. |
| 2 | **No structured CLI arg & flag inspection (`argv`)** | 151 / 267 | 57% | `AceRequest.args` is `&[]`; positional args are only available via string interpolation in `system("echo $1")` (and empty `$@` quirks). |
| 3 | **Buffered AV console & no interactive stdin passthrough** | All long build/launcher scripts | — | External commands run via `shell_run` already stream to terminal, but `print()` output in `report.console` flushes only on script exit and `AceRequest.input` is `None`. |
| 4 | **No `on_exit` / `defer` cleanup hook + background child handles (`spawn`/`kill_pid`)** | 69 / 267 | 26% | E2E/smoke harnesses start a daemon, poll HTTP, and kill it in `trap cleanup EXIT`. |
| 5 | **No multi-line raw string / heredoc syntax** | 67 / 267 | 25% | Generators (`new-plan.sh`, `retranspile.sh`, inline Python/Rust snippets) rely on `<<'EOF'` / `@"..."@`. |
| 6 | **No high-res monotonic timer / OS metadata** | 46 / 267 | 17% | Benchmarks and cross-platform launchers currently shell out to `date`/`uname` or `[Stopwatch]`/`[System.Runtime]`. |

## 5. Phased Roadmap

### Phase 1 — Pure `auto-shell` Ergonomics & Paired Pilots (PLAN-110 — **Completed**, merged `d7d1b7a`)

Zero cross-repo changes to `auto-lang` or `auto-lang-ace-host`:

1. **Script identity (`$0`, `$ASH_SCRIPT_PATH`, `$ASH_SCRIPT_DIR`)**
   - Saved/restored via shared `Shell::with_script_identity` around both `Shell::execute_script_file` and `Shell::source_file` (so `source`, `.`, and `./script.ash` all bind and restore the caller's identity cleanly).
   - Normalized absolute path with Windows `\\?\` / `\\?\UNC\` prefix stripped and `\` normalized to `/`.
2. **Structured `argv` built-in command**
   - Subcommands: `all` (default), `count`, `get <idx> [default]`, `has <flag> [alias...]`, `opt <flag> [default]`, `positionals`, `script` (`{path, dir, name}`).
   - Uses `passthrough_flags` so `argv has --foo` and `argv opt --foo` never fail flag validation (and `argv has --help` does not trigger `argv`'s own help text).
3. **Platform & monotonic timing helpers on existing built-ins**
   - `sys os` (alias `sys platform`): `{os, arch, family, exe_ext, dylib_prefix, dylib_ext, path_sep}`.
   - `date epoch-ms`, `date monotonic-ms`, `date monotonic-us`, `date elapsed-ms <start>`, `date elapsed-us <start>`.
4. **Two real paired pilot `.ash` ports in `auto-shell`**
   - `ash-gui/ash-gui-auto/run_vm.ash`
   - `scripts/bench-startup.ash`
   - Existing `.sh` and `.ps1` files stay intact during pilot validation.

### Phase 2A — Pure `auto-shell` Process, Teardown, Multi-line Templates & Reparse (PLAN-111 — **Completed**)

Pure `auto-shell` additions (keeps `auto-lang` untouched while its `master` has uncommitted work):

1. **Background process handles (`proc`)** reusing `agent::exec::ProcessTreeGuard` (Windows Job Object / Unix `setpgid` + `killpg`):
   - `proc spawn [--log <file>] [--cwd <dir>] [--] <prog> [args...]`
   - `proc status <id>`, `proc alive <id>`, `proc wait <id> [--timeout <ms>] [--match <regex>]`, `proc tail <id> [--lines <N>]`, `proc kill <id>`, `proc list`.
   - Checked against `SecurityPolicy::check(program, args, true)` so `--read-only`/`--no-exec`/`--dry-run` apply to spawned children.
2. **Exit cleanup hooks (`trap-exit`) & automatic child reaping**:
   - `trap-exit <cmd...>`, `trap-exit --list`, `trap-exit --clear`.
   - Scoped around `execute_script_file`, `source_file`, and `ScriptEntry::Stdin`; runs hooks in LIFO order on exit (ok, error, `exit(code)`, cancelled), auto-kills any still-running `proc` children from the scope, and preserves the script's original exit code/error latch.
3. **Multi-line `"""` raw block strings & `write-file`**:
   - Preprocessor folds standalone `"""` block literals into escaped single-line strings plus matching blank lines (1:1 diagnostic line numbers preserved; existing `cat <<EOF` refusal untouched).
   - `write-file <path> [--from-env <VAR>] [--text <STR>] [--append] [--mkdir]` enforces `resolve_path(..., true)` and is registered in `WRITE_COMMANDS`.
4. **Non-following `reparse` built-in & `stat --no-follow` + `scripts/wt-guard.ash`**:
   - `reparse check <path>` and `reparse scan <path> [--limit <N>]` via `std::fs::symlink_metadata` (never follows Windows junctions or symlinks).
   - `stat --no-follow` (`-L`) inspects the link itself and reports `is_reparse`.
   - Cross-platform pilot `scripts/wt-guard.ash` replacing `wt-guard.{ps1,sh}`.

### Phase 2B — Cross-Repo AV Streaming Console (PLAN-112 — **Completed**)

Additive `ConsoleSink` API in `auto-lang-ace-host::shell_bridge` (`run_shell_script_streaming`, `execute_prepared_shell_script_streaming`):

1. CLI/terminal AV script runs (when no `OutputHook` is attached) stream `print`/`eprint`/`shell_run` live to stdout/stderr in true program order — so `print("before")` appears before a subsequent external command (`> cmd ...`).
2. `OutputHook` embedders keep existing buffered delivery; per-call/per-run byte budgets, cancel polls, and zero double-emission are preserved.
3. Native multi-line raw strings / heredocs in the AutoLang parser remain a future `auto-lang` language-spec item (`ash`'s preprocessor already provides 1:1 line-numbered `"""` raw blocks).

### Phase 3 — Operational Script Primitives & Cross-Repo Paired Ports (PLAN-113 — **Completed**)

Pure `auto-shell` additions using existing locked dependencies (`sha2 0.10`, `getrandom 0.2`, `tempfile 3`):

1. **`hash`** (`sha256` / `sha-256`): stream file, `--text <str>`, or pipeline input to lowercase 64-char hex.
2. **`random`** (OS CSPRNG via `getrandom`): `hex [bytes]`, `uuid` (RFC 4122 v4), and rejection-sampled `int <min> <max>`.
3. **`mktemp`** (registered in `WRITE_COMMANDS`): `-d`/`--dir`, `--prefix`, `--parent`, enforcing `SecurityPolicy` and prefix traversal checks; returns normalized `/` path without Windows `\\?\` prefix.
4. **`write-file --atomic`**: same-directory `NamedTempFile` + `sync_all()` + `persist()` (UTF-8, no BOM); rejects `--atomic --append`.
5. **Real paired `.ps1`/`.sh` script ports**:
   - `scripts/check-app-submodules.ash` (cross-platform port of `auto-os/scripts/check-app-submodules.{ps1,sh}`, with `--self-test` using `mktemp -d` + `trap-exit`).
   - `auto-vscode/build-lsp.ash` (cross-platform port unifying `auto-vscode/build-lsp.{ps1,sh}`).

### Phase 4 — Structured Complete, Stat Epochs, Scoped Locks, Dynamic Env & Policy Port (PLAN-114 — **Completed**)

Zero new crate dependencies (uses std `File::try_lock`):

1. **`complete` upgrades**: optional leading `--cwd <dir>` / `--`, `ok: bool` field (`exit_code == 0`), and `SecurityPolicy` check before spawning externals.
2. **`stat` epoch timestamps**: `modified_epoch` / `created_epoch` (`i64` unix seconds or `Nil`) plus sandbox-aware `resolve_path` / `resolve_path_no_follow`.
3. **Scoped advisory file lock (`lock`)**: `acquire <path> [--timeout <ms>]`, `release <id_or_path>`, `list` backed by `ScriptLockManager` (`WRITE_COMMANDS`), auto-released in `with_script_scope` after `trap-exit` hooks.
4. **`env-get <name> [default] [--has]`**: dynamic environment/shell variable lookup.
5. **Script ports & refactor**: single-call `complete` in `scripts/check-app-submodules.ash`, plus cross-platform `scripts/fp-provision-policy.ash` (advisory locking, CSPRNG credential, SHA-256 fingerprint redaction, UTF-8 no-BOM atomic write, `--self-test`).

### Phase 5 — Per-Command Env Scoping, `argv rest`, and Final Paired Script Consolidation (PLAN-115 — **Completed**)

Zero new crate dependencies (`Cargo.lock` unchanged):

1. **Ordered `EnvOp` & `ProcessEnv` helpers (`ash-core`)**: `set_var`, `unset_var`, `apply_ops` (last-write-wins, case-insensitive on Windows).
2. **Per-invocation `--env KEY=VAL` / `--unset KEY` on `complete` and `proc spawn`**: child-scoped environment overrides without mutating parent shell env (including snapshot/restore on `complete`'s builtin fallback via `ShellContext::execute_with_overrides`).
3. **`argv rest`**: returns pass-through arguments strictly after the first `"--"`.
4. **Final 2 non-bootstrap paired `.ps1`/`.sh` script ports** (completing 9/9 non-bootstrap paired sets):
   - `scripts/desktop.ash` (port of `auto-os/scripts/desktop.{ps1,sh}`).
   - `scripts/build-notes-service.ash` (port of `auto-os/scripts/build_notes_service.{ps1,sh}`).

## 6. Non-Goals

- Do not replace bootstrap scripts (`install.sh`, `install.ps1`).
- Do not reimplement Windows-only `.NET`/Win32/COM/UIA automation (`auto-input/windows/*`, screen capture).
- Do not modify sibling repositories during Phase 1 (`PLAN-110`).
