# PLAN-117: Pretty-Printed Syntax-Highlighted JSON at Pipeline End for `show`

- **Status:** Completed (archived)
- **Date:** 2026-12-26
- **Depends on:** [PLAN-116](116-retire-autovm-references-in-examples-av-and-integration-tests.md) (`e04678e`)
- **Zero new dependencies:** `Cargo.lock` unchanged.

## Goal

When `show <file.json>` (or `... | show --as json`) is the final human-display stage of a pipeline, pretty-print and syntax-highlight the JSON via `syntect` (`AtomPipeline::Code { language: "json", .. }`). Preserve structured `Value` output for downstream pipes (`show s3.json | get id`), AV script queries (`var x = > show s3.json`), `--json`, `--bash-compat`, and agent structured capture (`capture_structured_atom`).

## Scope & Deliverables

1. **`ash/auto-shell/src/cmd.rs` & `ash/auto-shell/src/shell/mod.rs`**
   - Add `ShellContext::wants_code_display(&self) -> bool` (default: `self.is_pipeline_last()`).
   - Add `structured_capture: bool` on `Shell` (set/restored around `Shell::execute_query`).
   - Implement `Shell::wants_code_display`: `self.is_pipeline_last && !self.structured_capture && !self.capture_structured_atom && !self.json_output && !self.bash_compat`.

2. **`ash/auto-shell/src/cmd/commands/show.rs`**
   - Add `pretty_json_text(text: &str) -> Result<String>` (strips leading UTF-8 BOM, parses via `serde_json::from_str`, formats via `serde_json::to_string_pretty`).
   - Add `--as code` support in `resolve_format` and update `--as` / `extra_help` docs.
   - Route `Format::Json` with `want_pager` through `pager.run_code_pager` using pretty-printed lines (`"json"`).
   - Route `Format::Json` with `shell.wants_code_display()` to `AtomPipeline::Code { spans, language: "json" }`.
   - Keep `parse_text(&text, Format::Json)` for pipes, queries, `--json`, `--bash-compat`, and agent capture.

3. **Tests (`code_highlight.rs`, `show.rs`)**
   - `test_highlight_json`: verifies ANSI escape codes and multiple distinct RGB colors for keys/strings/numbers/booleans.
   - `show.rs` tests: terminal `Code` spans (indented pretty JSON + multiple colors), `show | get id`, `Shell::execute_query`, `execute_for_agent(..., true, false)`, UTF-8 BOM JSON, invalid JSON error, and `echo ... | show --as json`.

## Acceptance Criteria
1. `cargo test -j 2 -p auto-shell --lib` passes (0 failures).
2. `cargo test -j 2 -p ash --test ace_script` passes (42/42).
3. Live CLI checks verify pretty-printed ANSI-highlighted JSON for `show s3.json`, `36` for `show s3.json | get id`, and unescaped JSON object for `--json -c "show s3.json"`.
4. `Cargo.lock` untouched; independent review verdict **`PASS`**.
5. Merged into `main`, worktree cleaned, and `D:\auto\bin\ash.exe` refreshed via `auto install --local`.

## Verification Log
- `cargo test -p auto-shell --lib`: **821 passed; 0 failed** (zero warnings in `auto-shell`; covers `test_highlight_json`, `show_json_terminal_returns_pretty_highlighted_code`, `show_json_preserves_structured_output_for_pipes_queries_and_json_mode`, `show_json_bom_invalid_and_piped_as_json` incl. `--as code | head -n 1` and `capture_structured_atom`).
- `cargo test -p ash --test ace_script`: **42 passed; 0 failed**.
- Live CLI checks (`target/debug/ash.exe`):
  - `ash.exe -c "show <tmp>/s3.json"` → 13-line pretty-printed JSON with 24-bit ANSI escapes (`\x1b[38;2;`).
  - `ash.exe -c "show <tmp>/s3.json | get id"` → `36`.
  - `ash.exe --json -c "show <tmp>/s3.json"` → unescaped JSON object without ANSI codes.
- `Cargo.lock`: restored/untouched (`git diff Cargo.lock` empty).
- Independent Review (`Plan 117 Reviewer`): Round 1 `NEEDS_FIX` (`--as code` dropped in non-final streaming path) → fixed with `args.get_option("as").is_none()` + `--as code | head -n 1` test + updated `--pager` help → Round 2 **code `PASS`** (`Cargo.lock` reverted cleanly).
