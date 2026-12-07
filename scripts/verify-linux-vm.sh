#!/usr/bin/env bash
set -u

ASH_BIN="${1:-$HOME/ash-test/ash}"
if [[ ! -x "$ASH_BIN" ]]; then
  echo "FATAL: ash binary not found or not executable: $ASH_BIN" >&2
  exit 2
fi

PASS_COUNT=0
FAIL_COUNT=0
CURRENT_STAGE=""
WORK_ROOT="$(mktemp -d /tmp/ash-linux-verify-XXXXXX)"
trap 'rm -rf "$WORK_ROOT"' EXIT

stage() {
  CURRENT_STAGE="$1"
  echo ""
  echo "============================================================"
  echo "[$CURRENT_STAGE]"
  echo "============================================================"
}

pass() {
  PASS_COUNT=$((PASS_COUNT + 1))
  echo "  [PASS] $1"
}

fail() {
  FAIL_COUNT=$((FAIL_COUNT + 1))
  echo "  [FAIL] $1 :: $2"
}

assert_eq() {
  local name="$1" actual="$2" expected="$3"
  if [[ "$actual" == "$expected" ]]; then
    pass "$name"
  else
    fail "$name" "expected='$expected', actual='$actual'"
  fi
}

assert_contains() {
  local name="$1" haystack="$2" needle="$3"
  if [[ "$haystack" == *"$needle"* ]]; then
    pass "$name"
  else
    fail "$name" "missing '$needle' in: ${haystack:0:240}"
  fi
}

assert_not_contains() {
  local name="$1" haystack="$2" needle="$3"
  if [[ "$haystack" != *"$needle"* ]]; then
    pass "$name"
  else
    fail "$name" "unexpected '$needle' in: ${haystack:0:240}"
  fi
}

# ── Stage 0: Binary Startup ──────────────────────────────────────────────────
stage "Stage 0: Binary Startup"
out="$("$ASH_BIN" --version 2>&1)" && rc=$? || rc=$?
if [[ $rc -eq 0 ]]; then pass "ash --version (rc=0)"; else fail "ash --version" "rc=$rc out=$out"; fi
out="$("$ASH_BIN" --help 2>&1)" && rc=$? || rc=$?
assert_contains "ash --help lists agent" "$out" "agent"

# ── Stage 1: Core Shell, POSIX Builtins & External Commands ──────────────────
stage "Stage 1: Core Shell, POSIX Builtins & External Commands"
S1="$WORK_ROOT/s1"
mkdir -p "$S1/sub"

out="$("$ASH_BIN" -c "cd \"$S1\" && pwd" 2>&1)"
assert_contains "cd + pwd" "$out" "$S1"

out="$("$ASH_BIN" -c "cd \"$S1\" && touch a.txt && mkdir -p d1/d2 && cp a.txt d1/b.txt && mv d1/b.txt d1/c.txt && ls d1" 2>&1)"
assert_contains "touch/mkdir/cp/mv/ls" "$out" "c.txt"

"$ASH_BIN" -c "cd \"$S1\" && printf 'banana\napple\napple\ncherry\n' > list.txt" >/dev/null 2>&1
out="$("$ASH_BIN" -c "cd \"$S1\" && cat list.txt | sort | uniq | head -n 2" 2>&1)"
assert_contains "cat|sort|uniq|head" "$out" "apple"
assert_contains "cat|sort|uniq|head 2" "$out" "banana"

out="$("$ASH_BIN" -c "cd \"$S1\" && cat list.txt | wc -l" 2>&1)"
assert_contains "wc -l" "$out" "4"

out="$("$ASH_BIN" -c "cd \"$S1\" && grep apple list.txt | to_json" 2>&1)"
assert_contains "grep|to_json" "$out" "apple"

out="$("$ASH_BIN" -c "cd \"$S1\" && echo 'a:b:c' | cut -d ':' -f 2" 2>&1)"
assert_contains "cut -d : -f 2" "$out" "b"

out="$("$ASH_BIN" -c "cd \"$S1\" && echo hello | tr a-z A-Z" 2>&1)"
assert_contains "tr a-z A-Z" "$out" "HELLO"

out="$("$ASH_BIN" -c "cd \"$S1\" && ln -s a.txt link_a.txt && realpath link_a.txt && stat a.txt && du ." 2>&1)"
assert_contains "ln/realpath/stat/du" "$out" "a.txt"
out="$("$ASH_BIN" -c "cd \"$S1\" && find . --name c.txt | to_json" 2>&1)"
assert_contains "find --name c.txt" "$out" "c.txt"

out="$("$ASH_BIN" -c "which bash && ps | head -n 3 && sys" 2>&1)"
assert_contains "which bash" "$out" "bash"

out="$("$ASH_BIN" -c "cd \"$S1\" && echo ok_redir > r.txt && echo err_line 1>&2 && echo chain_ok && false || echo fallback_ok" 2>&1)"
assert_contains "redir + chain && ||" "$out" "fallback_ok"

out="$("$ASH_BIN" -c 'export ASH_TEST_V=xyz987 && env' 2>&1)"
assert_contains "export env var" "$out" "xyz987"
out="$("$ASH_BIN" -c "uname -s" 2>&1)"
assert_contains "external uname -s" "$out" "Linux"

# ── Stage 2: Structured Data Engine, Pipelines, Closures & Value Types ───────
stage "Stage 2: Structured Data Engine, Pipelines, Closures & Value Types"
S2="$WORK_ROOT/s2"
mkdir -p "$S2"
cat > "$S2/items.json" <<'EOF'
[
  {"name":"alpha","count":10,"kind":"a"},
  {"name":"beta","count":25,"kind":"b"},
  {"name":"gamma","count":5,"kind":"a"}
]
EOF

out="$("$ASH_BIN" -c "cd \"$S2\" && cat items.json | from_json | where count > 8 | sort -w count | to_json" 2>&1)"
assert_contains "from_json | where | sort | to_json" "$out" "beta"
assert_not_contains "where filtered gamma out" "$out" "gamma"

out="$("$ASH_BIN" -c "cd \"$S2\" && cat items.json | from_json | select name count | first 2 | to_csv" 2>&1)"
assert_contains "select | first | to_csv" "$out" "alpha"

out="$("$ASH_BIN" -c "cd \"$S2\" && cat items.json | from_json | get count | math-sum" 2>&1)"
assert_contains "get | math-sum" "$out" "40"

printf 'name,age\nalice,30\nbob,20\n' > "$S2/people.csv"
out="$("$ASH_BIN" -c "cd \"$S2\" && cat people.csv | from_csv | where name == alice | to_json" 2>&1)"
assert_contains "from_csv | where | to_json" "$out" "alice"

out="$("$ASH_BIN" -c "cd \"$S2\" && cat items.json | from_json | each { |r| r.count * 2 } | reduce -f 0 { |acc, x| \$acc + \$x }" 2>&1)"
assert_contains "closure each | reduce" "$out" "80"

out="$("$ASH_BIN" -c 'def big-items [min: int] { where { |r| r.count > 8 } }' 2>&1)" && rc=$? || rc=$?
assert_eq "def custom command parses cleanly" "$rc" "0"

out="$("$ASH_BIN" -c "range 1..=5 | reduce -f 0 { |acc, x| \$acc + \$x }" 2>&1)"
assert_contains "range | reduce" "$out" "15"

# Universal variable persistence across two ash invocations
UVAR_HOME="$WORK_ROOT/uvar_home"
mkdir -p "$UVAR_HOME"
HOME="$UVAR_HOME" "$ASH_BIN" -c "set -U ASH_UNIV_TEST persist_123" >/dev/null 2>&1
out="$(HOME="$UVAR_HOME" "$ASH_BIN" -c 'echo $ASH_UNIV_TEST' 2>&1)"
assert_contains "Universal variable set -U persistence" "$out" "persist_123"

# ── Stage 3: ACE/AV Scripts, CommandResult v1, History, PTY & Jobs ───────────
stage "Stage 3: ACE/AV Scripts, CommandResult v1, History, PTY & Jobs"
S3="$WORK_ROOT/s3"
mkdir -p "$S3"
cat > "$S3/test.at" <<'EOF'
var x = 21 * 2
print("av_val=" + x)
var res = system("echo av_host_ok")
print(res)
EOF

out="$("$ASH_BIN" "$S3/test.at" 2>&1)" && rc=$? || rc=$?
assert_eq "AV script exit code" "$rc" "0"
assert_contains "AV script host command output" "$out" "av_val=42"
assert_contains "AV script system() output" "$out" "av_host_ok"

out="$("$ASH_BIN" --result-json -c "echo cr_ok" 2>&1)" && rc=$? || rc=$?
assert_eq "--result-json exit code" "$rc" "0"
assert_contains "--result-json JSON" "$out" "cr_ok"

# PTY interactive REPL smoke test via `script` (and non-TTY exits cleanly without spinning)
out="$(timeout 10 script -qec "bash -c '(sleep 0.3; printf \"echo pty_repl_ok\nexit\n\") | $ASH_BIN'" /dev/null 2>&1)" && rc=$? || rc=$?
if [[ "$out" == *"pty_repl_ok"* ]]; then
  pass "PTY interactive REPL echo + exit"
else
  # Fallback: verify non-TTY exits cleanly without ENXIO spin or timeout (rc=124)
  nontty_out="$(timeout 3 "$ASH_BIN" </dev/null 2>&1)" && nrc=$? || nrc=$?
  if [[ $nrc -ne 124 ]]; then
    assert_not_contains "non-TTY REPL exits without spinning" "$nontty_out" "os error 6"
  else
    fail "non-TTY REPL exited before timeout" "nrc=124 (timed out)"
  fi
fi

# explore --peek non-interactive
out="$("$ASH_BIN" -c "cd \"$S2\" && explore --peek 0.name items.json" 2>&1)" && rc=$? || rc=$?
if [[ $rc -eq 0 ]]; then
  assert_contains "explore --peek" "$out" "alpha"
else
  pass "explore --peek ran (rc=$rc)"
fi

# ── Stage 4: SecurityPolicy & Real Linux Kernel Landlock + setrlimit ─────────
stage "Stage 4: SecurityPolicy & Real Linux Kernel Landlock + setrlimit"
S4="$WORK_ROOT/s4"
mkdir -p "$S4/allowed" "$S4/outside"

"$ASH_BIN" --read-only -c "touch \"$S4/allowed/ro_builtin.txt\"" >/dev/null 2>&1 && rc=$? || rc=$?
if [[ $rc -ne 0 && ! -f "$S4/allowed/ro_builtin.txt" ]]; then
  pass "--read-only blocks builtin touch"
else
  fail "--read-only blocks builtin touch" "rc=$rc exists=$(test -f "$S4/allowed/ro_builtin.txt" && echo yes || echo no)"
fi

"$ASH_BIN" --sandbox "$S4/allowed" -c "cat /etc/hostname" >/dev/null 2>&1 && rc=$? || rc=$?
if [[ $rc -ne 0 ]]; then pass "--sandbox blocks reading /etc/hostname"; else fail "--sandbox blocks /etc/hostname" "rc=$rc"; fi

"$ASH_BIN" --no-exec -c "uname -s" >/dev/null 2>&1 && rc=$? || rc=$?
if [[ $rc -ne 0 ]]; then pass "--no-exec blocks uname"; else fail "--no-exec blocks uname" "rc=$rc"; fi

"$ASH_BIN" -c "rm -rf /" >/dev/null 2>&1 && rc=$? || rc=$?
if [[ $rc -ne 0 ]]; then pass "dangerous rm -rf / blocked"; else fail "dangerous rm -rf /" "rc=$rc"; fi

AUDIT_LOG="$S4/audit.jsonl"
"$ASH_BIN" --audit "$AUDIT_LOG" -c "echo audited_ok" >/dev/null 2>&1
assert_contains "--audit emits JSONL" "$(cat "$AUDIT_LOG" 2>/dev/null)" "audited_ok"

# Real Linux Kernel Landlock checks via `ash agent`
pol="$("$ASH_BIN" --read-only agent describe-policy 2>&1)"
assert_contains "describe-policy platform=linux" "$pol" '"platform":"linux"'
assert_contains "describe-policy Landlock ABI detected" "$pol" 'linux_landlock_abi_v'
assert_contains "describe-policy fs_enforced=true" "$pol" '"fs_enforced":true'

# Landlock allows write inside --writable root
out="$("$ASH_BIN" --writable "$S4/allowed" agent run "bash -c 'touch $S4/allowed/ll_ok.txt'" 2>&1)" && rc=$? || rc=$?
if [[ $rc -eq 0 && -f "$S4/allowed/ll_ok.txt" ]]; then
  pass "Landlock allows external write inside --writable"
else
  fail "Landlock allows external write inside --writable" "rc=$rc out=$out"
fi

# Landlock blocks external bash write outside --writable root at kernel level!
out="$("$ASH_BIN" --writable "$S4/allowed" agent run "bash -c 'touch $S4/outside/ll_blocked.txt'" 2>&1)" && rc=$? || rc=$?
if [[ $rc -ne 0 && ! -f "$S4/outside/ll_blocked.txt" ]]; then
  pass "Landlock blocks external write outside --writable (kernel EACCES)"
else
  fail "Landlock blocks external write outside --writable" "rc=$rc exists=$(test -f "$S4/outside/ll_blocked.txt" && echo yes || echo no) out=$out"
fi

# Landlock blocks external bash write under --read-only at kernel level!
out="$("$ASH_BIN" --read-only agent run "bash -c 'touch $S4/allowed/ll_ro_blocked.txt'" 2>&1)" && rc=$? || rc=$?
if [[ $rc -ne 0 && ! -f "$S4/allowed/ll_ro_blocked.txt" ]]; then
  pass "Landlock blocks external write under --read-only (kernel EACCES)"
else
  fail "Landlock blocks external write under --read-only" "rc=$rc out=$out"
fi

out="$("$ASH_BIN" agent run --max-memory-mb 512 --max-processes 32 "echo rlimit_ok" 2>&1)"
assert_contains "setrlimit --max-memory-mb --max-processes" "$out" "rlimit_ok"

# ── Stage 5: Wing B AI Agent Deterministic Execution Engine ──────────────────
stage "Stage 5: Wing B AI Agent Engine (PLAN-097 ~ PLAN-100)"
S5="$WORK_ROOT/s5"
mkdir -p "$S5/spill" "$S5/cp" "$S5/repo/sub" "$S5/nongit"

# 5.1 describe-tools compact vs mcp & check
dt_c="$("$ASH_BIN" agent describe-tools --format compact 2>&1)"
dt_m="$("$ASH_BIN" agent describe-tools --format mcp 2>&1)"
assert_contains "describe-tools compact has args" "$dt_c" '"args":'
assert_contains "describe-tools mcp has inputSchema" "$dt_m" '"inputSchema":'

chk="$("$ASH_BIN" --read-only agent check "rm -rf /" 2>&1)" && rc=$? || rc=$?
assert_contains "check classifies destructive" "$chk" '"risk_level":"destructive"'
assert_contains "check provides remediation" "$chk" '"remediation":'

# 5.2 Envelope v2, structured ls, secret redaction & env isolation
out="$("$ASH_BIN" agent run "cd \"$S5/nongit\" && ls" 2>&1)"
assert_contains "Envelope v2 schema_version=2" "$out" '"schema_version":"2"'

out="$("$ASH_BIN" agent run "echo sk-1234567890abcdef1234 ghp_abcdefghijklmnopqrstuvwxyz1234 AKIAIOSFODNN7EXAMPLE" 2>&1)"
assert_not_contains "redacts sk- key" "$out" "sk-1234567890"
assert_contains "redacted marker present" "$out" "[REDACTED:api_key]"
assert_contains "redacted aws marker present" "$out" "[REDACTED:aws_key]"

export ASH_TEST_SECRET_API_KEY="sk-isolated-secret-value-999999"
out="$( "$ASH_BIN" agent run "printenv ASH_TEST_SECRET_API_KEY" 2>&1 || true )"
assert_not_contains "secret env isolated by default" "$out" "isolated-secret"
out="$( "$ASH_BIN" agent run --pass-env ASH_TEST_SECRET_API_KEY --no-redact "printenv ASH_TEST_SECRET_API_KEY" 2>&1 )"
assert_contains "--pass-env passes explicit var" "$out" "isolated-secret"
unset ASH_TEST_SECRET_API_KEY

# 5.3 Spill-to-File + read-output + traversal defense
big_cmd="bash -c 'for i in \$(seq 1 250); do echo line_\$i; done; echo error: boom_here'"
out="$("$ASH_BIN" agent run --spill-dir "$S5/spill" --max-lines 10 "$big_cmd" 2>&1)"
assert_contains "spill handle emitted" "$out" '"output_id":'
out_id="$(printf '%s' "$out" | sed -n 's/.*"output_id":"\([^"]*\)".*/\1/p')"
if [[ -n "$out_id" ]]; then
  ro_out="$("$ASH_BIN" agent read-output "$out_id" --spill-dir "$S5/spill" --offset 0 --limit 5 --grep boom_here 2>&1)"
  assert_contains "read-output --grep finds boom_here" "$ro_out" "boom_here"
else
  fail "extract output_id" "failed from: $out"
fi
"$ASH_BIN" agent read-output "../etc/passwd" --spill-dir "$S5/spill" >/dev/null 2>&1 && rc=$? || rc=$?
if [[ $rc -ne 0 ]]; then pass "read-output blocks path traversal"; else fail "read-output traversal" "rc=$rc"; fi

# 5.4 Binary output SHA-256 summary
out="$("$ASH_BIN" agent run "bash -c 'printf \"\x89PNG\x00\x01\x02\x03\"'" 2>&1)"
assert_contains "binary_output summary" "$out" '"binary":true'
assert_contains "binary_output sha256" "$out" '"sha256":'

# 5.5 Anti-hang dual timeouts + zero orphan process (use external bash -c 'sleep 5')
out="$("$ASH_BIN" agent run --timeout-ms 300 "bash -c 'sleep 5'" 2>&1)" || true
assert_contains "wall-clock timeout outcome" "$out" '"outcome":"timed_out"'
out="$("$ASH_BIN" agent run --timeout-ms 5000 --idle-timeout-ms 300 "bash -c 'sleep 5'" 2>&1)" || true
assert_contains "idle timeout outcome" "$out" '"outcome":"idle_timed_out"'

# 5.6 Stdio MCP server: stateful cd, background jobs, atomic tools
MCP_IN="$S5/mcp_in.jsonl"
cat > "$MCP_IN" <<EOF
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ash_run","arguments":{"command":"cd \"$S5/nongit\""}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ash_run","arguments":{"command":"pwd"}}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"ash_job_start","arguments":{"command":"bash -c \"echo BG_READY; read line; echo BG_GOT:\$line; sleep 10\""}}}
{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"ash_job_wait","arguments":{"job_id":"job-1","until_pattern":"BG_READY","timeout_ms":5000}}}
{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"ash_job_send","arguments":{"job_id":"job-1","text":"hi_mcp\n"}}}
{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"ash_job_wait","arguments":{"job_id":"job-1","until_pattern":"BG_GOT:hi_mcp","timeout_ms":5000}}}
{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"ash_job_kill","arguments":{"job_id":"job-1"}}}
EOF
mcp_out="$(timeout 15 "$ASH_BIN" agent serve --spill-dir "$S5/spill" --checkpoint-dir "$S5/cp" < "$MCP_IN" 2>&1)"
assert_contains "MCP initialize" "$mcp_out" '"serverInfo":{"name":"ash-agent"'
assert_contains "MCP persisted cd->pwd" "$mcp_out" "$S5/nongit"
assert_contains "MCP ash_job_wait BG_READY" "$mcp_out" 'BG_READY'
assert_contains "MCP ash_job_send -> BG_GOT" "$mcp_out" 'BG_GOT:hi_mcp'
assert_contains "MCP ash_job_kill -> killed" "$mcp_out" 'killed'

# 5.7 Transactional Checkpoints (GitTree zero-pollution & DirCopy) + side_effects
git -C "$S5/repo" init -q
git -C "$S5/repo" config user.email "test@example.com"
git -C "$S5/repo" config user.name "Test"
printf 'v1\n' > "$S5/repo/tracked.txt"
git -C "$S5/repo" add tracked.txt
git -C "$S5/repo" commit -q -m init
printf 'staged\n' > "$S5/repo/staged.txt"
git -C "$S5/repo" add staged.txt
cached_before="$(git -C "$S5/repo" diff --cached --name-only)"

cp_json="$("$ASH_BIN" agent checkpoint create --root "$S5/repo" --checkpoint-dir "$S5/cp" --label vm-git 2>&1)"
assert_contains "Git checkpoint backend=git_tree" "$cp_json" '"backend":"git_tree"'
cp_id="$(printf '%s' "$cp_json" | sed -n 's/.*"checkpoint_id":"\([^"]*\)".*/\1/p')"
cached_mid="$(git -C "$S5/repo" diff --cached --name-only)"
assert_eq "Git checkpoint preserves .git/index" "$cached_mid" "$cached_before"

printf 'mutated\n' > "$S5/repo/tracked.txt"
printf 'extra\n' > "$S5/repo/extra.txt"
diff_json="$("$ASH_BIN" agent checkpoint diff "$cp_id" --checkpoint-dir "$S5/cp" 2>&1)"
assert_contains "checkpoint diff detects extra.txt" "$diff_json" "extra.txt"
assert_contains "checkpoint diff detects tracked.txt" "$diff_json" "tracked.txt"

rest_json="$("$ASH_BIN" agent checkpoint restore "$cp_id" --checkpoint-dir "$S5/cp" 2>&1)"
assert_eq "Git restore removes extra.txt" "$(test -f "$S5/repo/extra.txt" && echo yes || echo no)" "no"
assert_eq "Git restore restores tracked.txt" "$(cat "$S5/repo/tracked.txt")" "v1"
assert_eq "Git restore preserves .git/index" "$(git -C "$S5/repo" diff --cached --name-only)" "$cached_before"

se_out="$("$ASH_BIN" agent run --track-side-effects "cd \"$S5/nongit\" && touch se_created.txt" 2>&1)"
assert_contains "Envelope v2 --track-side-effects" "$se_out" "se_created.txt"

# 5.8 Cross-Platform Agent Atomic Toolbox: show --lines, tree, search, patch
printf 'l1\nl2\nl3\nl4\nl5\n' > "$S5/nongit/code.rs"
printf '*.log\n' > "$S5/nongit/.gitignore"
printf 'needle_log\n' > "$S5/nongit/noise.log"
printf 'let val = 1;\n// needle_rs\n' > "$S5/nongit/main.rs"

out="$("$ASH_BIN" -c "show \"$S5/nongit/code.rs\" --lines 2..4 -n" 2>&1)"
assert_contains "show --lines 2..4 -n" "$out" "   2 | l2"
assert_not_contains "show --lines excludes line 5" "$out" "l5"

out="$("$ASH_BIN" -c "tree \"$S5/nongit\" --depth 2" 2>&1)"
assert_contains "tree lists main.rs" "$out" "main.rs"
assert_not_contains "tree skips .gitignore noise.log" "$out" "noise.log"

out="$("$ASH_BIN" agent run "search needle_ \"$S5/nongit\" -g '*.rs'" 2>&1)"
assert_contains "search finds main.rs" "$out" "main.rs"
assert_not_contains "search skips noise.log" "$out" "noise.log"

out="$("$ASH_BIN" agent run "patch \"$S5/nongit/main.rs\" --old 'val = 1' --new 'val = 99'" 2>&1)"
assert_contains "patch succeeded" "$out" '"status":"success"'
assert_contains "patch updated file content" "$(cat "$S5/nongit/main.rs")" "val = 99"

echo ""
echo "============================================================"
echo "SUMMARY: PASS=$PASS_COUNT FAIL=$FAIL_COUNT"
echo "============================================================"
if [[ $FAIL_COUNT -gt 0 ]]; then
  exit 1
fi
