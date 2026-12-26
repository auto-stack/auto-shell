// build-notes-service.ash — Cross-platform Notes FeaturePack service publisher (Design 044 Phase 5 / PLAN-115)
// Port of auto-os/scripts/build_notes_service.{ps1,sh} preserving strict A-01 binding & A-03 receipt.
//
// Usage:
//   ash scripts/build-notes-service.ash [--notes-root <path>] [--port <port>] [--wait-secs <N>]
//       [--target-root <path>] [--os-root <path>] [--auto-bin <path>] [--lang-root <path>]
//       [--artifacts-home <path>] [--dry-run] [--self-test] [--ash <path>]

fn norm_path(p str) Str {
    var s = p.trim().replace("\\", "/")
    if s.starts_with("//?/UNC/") {
        return "//" + s.replace("//?/UNC/", "")
    }
    if s.starts_with("//?/") {
        return s.replace("//?/", "")
    }
    return s
}

fn path_exists_file(p str) bool {
    var k = system("stat \"" + p + "\" | get type").trim()
    return k == "file"
}

fn path_exists_dir(p str) bool {
    var k = system("stat \"" + p + "\" | get type").trim()
    return k == "directory"
}

fn resolve_abs(p str) Str {
    var r = norm_path(system("realpath \"" + p + "\""))
    if r.len() > 0 {
        return r
    }
    return norm_path(p)
}

fn path_dirname(p str) Str {
    return system("path dirname \"" + p + "\"").trim().replace("\\", "/")
}

fn is_digits_only(s str) bool {
    if s.len() == 0 {
        return false
    }
    var rem = s.replace("0", "").replace("1", "").replace("2", "").replace("3", "").replace("4", "").replace("5", "").replace("6", "").replace("7", "").replace("8", "").replace("9", "")
    return rem.len() == 0
}

fn is_positive_int_str(s str) bool {
    if !is_digits_only(s) {
        return false
    }
    var nz = s.replace("0", "")
    return nz.len() > 0
}

fn is_valid_member(s str) bool {
    if s.len() == 0 {
        return false
    }
    var rem = s.replace("a", "").replace("b", "").replace("c", "").replace("d", "").replace("e", "").replace("f", "").replace("g", "").replace("h", "").replace("i", "").replace("j", "").replace("k", "").replace("l", "").replace("m", "").replace("n", "").replace("o", "").replace("p", "").replace("q", "").replace("r", "").replace("s", "").replace("t", "").replace("u", "").replace("v", "").replace("w", "").replace("x", "").replace("y", "").replace("z", "")
    rem = rem.replace("A", "").replace("B", "").replace("C", "").replace("D", "").replace("E", "").replace("F", "").replace("G", "").replace("H", "").replace("I", "").replace("J", "").replace("K", "").replace("L", "").replace("M", "").replace("N", "").replace("O", "").replace("P", "").replace("Q", "").replace("R", "").replace("S", "").replace("T", "").replace("U", "").replace("V", "").replace("W", "").replace("X", "").replace("Y", "").replace("Z", "")
    rem = rem.replace("0", "").replace("1", "").replace("2", "").replace("3", "").replace("4", "").replace("5", "").replace("6", "").replace("7", "").replace("8", "").replace("9", "")
    rem = rem.replace(".", "").replace("_", "").replace("-", "")
    return rem.len() == 0
}

fn uint_str_lt(a str, b str) bool {
    if a.len() < b.len() {
        return true
    }
    if a.len() > b.len() {
        return false
    }
    return a < b
}

fn resolve_root(explicit str, env_name str, repo str, parent str, probe str, what str, bad_code int) Str {
    var exp = norm_path(explicit)
    if exp.len() > 0 {
        if path_exists_file(exp + "/" + probe) {
            return resolve_abs(exp)
        }
        eprint("build_notes_service: " + what + " root invalid: " + exp)
        exit(bad_code)
        return ""
    }
    var env_val = norm_path(system("env-get " + env_name))
    if env_val.len() > 0 && path_exists_file(env_val + "/" + probe) {
        return resolve_abs(env_val)
    }
    var sib = parent + "/" + repo
    if path_exists_file(sib + "/" + probe) {
        return resolve_abs(sib)
    }
    var main_c = "D:/autostack/" + repo
    if path_exists_file(main_c + "/" + probe) {
        return resolve_abs(main_c)
    }
    eprint("build_notes_service: " + what + " root not found (" + env_name + " -> sibling -> main checkout)")
    exit(2)
    return ""
}

fn locate_ash_exe() Str {
    var ash_exe = norm_path(system("argv opt --ash"))
    if ash_exe.len() == 0 {
        ash_exe = norm_path(system("env-get ASH_BIN"))
    }
    if ash_exe.len() == 0 {
        ash_exe = norm_path(system("which ash"))
    }
    return ash_exe
}

fn validate_args() {
    var all_args = > argv all
    var skip_next = false
    for a in all_args {
        var tok = "" + a
        if skip_next {
            skip_next = false
            continue
        }
        if tok == "--notes-root" || tok == "--port" || tok == "--wait-secs" || tok == "--target-root" || tok == "--os-root" || tok == "--auto-bin" || tok == "--lang-root" || tok == "--artifacts-home" || tok == "--ash" {
            skip_next = true
            continue
        }
        if tok.starts_with("--notes-root=") || tok.starts_with("--port=") || tok.starts_with("--wait-secs=") || tok.starts_with("--target-root=") || tok.starts_with("--os-root=") || tok.starts_with("--auto-bin=") || tok.starts_with("--lang-root=") || tok.starts_with("--artifacts-home=") || tok.starts_with("--ash=") {
            continue
        }
        if tok == "--dry-run" || tok == "--self-test" || tok == "--help" || tok == "-h" {
            continue
        }
        eprint("build_notes_service: unknown argument: " + tok)
        exit(2)
    }
    if skip_next {
        eprint("build_notes_service: missing value for trailing option")
        exit(2)
    }
}

fn find_unique_exe(target_root str, member str, suffix str) Str {
    var target_name = member + suffix
    var found_path = ""
    var found_count = 0

    var direct = target_root + "/release/" + target_name
    if path_exists_file(direct) {
        found_path = direct
        found_count = found_count + 1
    }

    var children = > ls "$target_root"
    for entry in children {
        var cname = "" + entry.name
        if cname == "release" || cname.len() == 0 {
            continue
        }
        var sub = target_root + "/" + cname + "/release/" + target_name
        if path_exists_file(sub) {
            found_path = sub
            found_count = found_count + 1
        }
    }

    if found_count != 1 {
        eprint("build_notes_service: member artifact missing or non-unique (member=" + member + ", root=" + target_root + ", n=" + found_count + ")")
        exit(4)
        return ""
    }
    return found_path
}

fn run_self_test() {
    var script_path = norm_path(system("argv script | get path"))
    var ash_exe = locate_ash_exe()
    if ash_exe.len() == 0 {
        eprint("build_notes_service: cannot locate ash binary for --self-test")
        exit(2)
    }
    var os_info = > sys os
    var is_win = os_info.os == "windows"
    var suffix = "" + os_info.exe_ext

    var tmp = norm_path(system("mktemp -d --prefix ash-notes-build-test-"))
    if tmp.len() == 0 {
        eprint("build_notes_service: mktemp failed")
        exit(2)
    }
    > trap-exit rm -rf "$tmp"

    var notes = tmp + "/auto-notes"
    var lang = tmp + "/auto-lang"
    var target = tmp + "/target-root"
    var art = tmp + "/artifacts"
    > mkdir -p "$notes" "$lang/crates/auto-lang" "$target" "$art"
    > write-file "$notes/pac.at" --text "name: \"notes\"" --atomic
    > write-file "$lang/crates/auto-lang/Cargo.toml" --text "[package]" --atomic

    > git -C "$notes" init -q
    > git -C "$notes" config user.email "selftest@example.com"
    > git -C "$notes" config user.name "selftest"
    > git -C "$notes" add -A
    > git -C "$notes" commit -qm "init"

    var mock_auto = tmp + "/mock-auto.sh"
    var fail_auto = tmp + "/fail-auto.sh"
    if is_win {
        mock_auto = tmp + "/mock-auto.cmd"
        fail_auto = tmp + "/fail-auto.cmd"
        var mock_win = """
@echo off
if not "%AUTO_ALLOW_PARTIAL_DB%"=="1" exit /b 9
if "%AUTO_GENERATED_TARGET_ROOT%"=="" exit /b 8
set "T=%AUTO_GENERATED_TARGET_ROOT:/=\%"
if not exist "%T%\release" mkdir "%T%\release"
echo mock-notes-binary > "%T%\release\auto-notes-mock-back.exe"
echo Generated Rust server: auto-notes-mock-back/
echo Finished release target(s)
echo AUTO_SERVICE_READY
ping -n 10 127.0.0.1 >nul
"""
        export("ASH_MOCK_AUTO", mock_win)
        > write-file "$mock_auto" --from-env ASH_MOCK_AUTO --atomic
        > unset ASH_MOCK_AUTO

        var fail_win = """
@echo off
echo simulated build failure
exit /b 1
"""
        export("ASH_FAIL_AUTO", fail_win)
        > write-file "$fail_auto" --from-env ASH_FAIL_AUTO --atomic
        > unset ASH_FAIL_AUTO
    } else {
        var mock_sh = """
#!/bin/sh
[ "${AUTO_ALLOW_PARTIAL_DB:-}" = "1" ] || exit 9
[ -n "${AUTO_GENERATED_TARGET_ROOT:-}" ] || exit 8
mkdir -p "$AUTO_GENERATED_TARGET_ROOT/release"
echo "mock-notes-binary" > "$AUTO_GENERATED_TARGET_ROOT/release/auto-notes-mock-back"
echo "Generated Rust server: auto-notes-mock-back/"
echo "Finished release target(s)"
echo "AUTO_SERVICE_READY"
sleep 10
"""
        export("ASH_MOCK_AUTO", mock_sh)
        > write-file "$mock_auto" --from-env ASH_MOCK_AUTO --atomic
        > unset ASH_MOCK_AUTO
        > chmod +x "$mock_auto"

        var fail_sh = """
#!/bin/sh
echo "simulated build failure"
exit 1
"""
        export("ASH_FAIL_AUTO", fail_sh)
        > write-file "$fail_auto" --from-env ASH_FAIL_AUTO --atomic
        > unset ASH_FAIL_AUTO
        > chmod +x "$fail_auto"
    }

    // Case 1: Happy path verifies env, A-01 binding, copy, SHA-256, and A-03 receipt.
    var r_ok = > complete "$ash_exe" "$script_path" --notes-root "$notes" --lang-root "$lang" --auto-bin "$mock_auto" --target-root "$target" --artifacts-home "$art" --wait-secs 15
    var ok_out = "" + r_ok.stdout
    var pub_exe = notes + "/target/release/notes-service" + suffix
    if !r_ok.ok || !ok_out.contains("member=auto-notes-mock-back") || !ok_out.contains("fresh-build") || !ok_out.contains("[publish] receipt:") || !path_exists_file(pub_exe) {
        var r_ok_code = 0 + r_ok.exit_code
        var r_ok_err = "" + r_ok.stderr
        eprint("self-test FAIL happy path: code=" + r_ok_code + " out=" + ok_out + " err=" + r_ok_err)
        exit(1)
    }
    var src_sha = system("hash sha256 \"" + target + "/release/auto-notes-mock-back" + suffix + "\"").trim()
    var pub_sha = system("hash sha256 \"" + pub_exe + "\"").trim()
    if src_sha.len() != 64 || src_sha != pub_sha {
        eprint("self-test FAIL sha mismatch: src=" + src_sha + " pub=" + pub_sha)
        exit(1)
    }

    // Case 2: A-01 failure gate must exit 3 and must not create/touch published binary.
    > rm -f "$pub_exe"
    var r_fail = > complete "$ash_exe" "$script_path" --notes-root "$notes" --lang-root "$lang" --auto-bin "$fail_auto" --target-root "$target" --artifacts-home "$art" --wait-secs 10
    var pub_exists = path_exists_file(pub_exe)
    var pub_s = "false"
    if pub_exists {
        pub_s = "true"
    }
    var r_fail_code = 0 + r_fail.exit_code
    if r_fail.ok || r_fail_code != 3 || pub_exists {
        var r_fail_err = "" + r_fail.stderr
        eprint("self-test FAIL A-01 gate: code=" + r_fail_code + " pub_exists=" + pub_s + " err=" + r_fail_err)
        exit(1)
    }

    // Case 3: --dry-run must succeed cleanly (exit 0) without running mkdir/git/spawn.
    var r_dry = > complete "$ash_exe" "$script_path" --notes-root "$notes" --lang-root "$lang" --auto-bin "$mock_auto" --target-root "$target" --artifacts-home "$art" --dry-run
    var dry_out = "" + r_dry.stdout
    if !r_dry.ok || !dry_out.contains("[publish] dry-run") || !dry_out.contains("AUTO_ALLOW_PARTIAL_DB=1") {
        var r_dry_code = 0 + r_dry.exit_code
        var r_dry_err = "" + r_dry.stderr
        eprint("self-test FAIL dry-run: code=" + r_dry_code + " out=" + dry_out + " err=" + r_dry_err)
        exit(1)
    }

    print("[self-test] build-notes-service OK")
}

// ── Main ─────────────────────────────────────────────────────────────────────

var want_help = system("argv has --help -h").trim() == "true"
if want_help {
    print("Usage: ash scripts/build-notes-service.ash [--notes-root PATH] [--port PORT] [--wait-secs N] [--target-root PATH] [--os-root PATH] [--auto-bin PATH] [--lang-root PATH] [--artifacts-home PATH] [--dry-run] [--self-test]")
    exit(0)
}

var want_self_test = system("argv has --self-test").trim() == "true"
if want_self_test {
    run_self_test()
    exit(0)
}

validate_args()

var port = system("argv opt --port 17919").trim()
if !is_positive_int_str(port) {
    eprint("build_notes_service: invalid --port: " + port)
    exit(2)
}
var wait_secs = system("argv opt --wait-secs 600").trim()
if !is_positive_int_str(wait_secs) {
    eprint("build_notes_service: invalid --wait-secs: " + wait_secs)
    exit(2)
}
var dry_run = system("argv has --dry-run").trim() == "true"

var os_info = > sys os
var suffix = "" + os_info.exe_ext

var os_root_arg = norm_path(system("argv opt --os-root"))
var os_root = os_root_arg
if os_root.len() == 0 {
    var script_dir = norm_path(system("argv script | get dir"))
    if script_dir.len() > 0 {
        os_root = path_dirname(script_dir)
    } else {
        os_root = "."
    }
}
var parent = path_dirname(os_root)

var notes = resolve_root(norm_path(system("argv opt --notes-root")), "AUTO_NOTES_ROOT", "auto-notes", parent, "pac.at", "notes", 1)
var lang_root = resolve_root(norm_path(system("argv opt --lang-root")), "AUTO_LANG_ROOT", "auto-lang", parent, "crates/auto-lang/Cargo.toml", "auto-lang", 2)

var auto_bin = norm_path(system("argv opt --auto-bin"))
if auto_bin.len() > 0 {
    if !path_exists_file(auto_bin) {
        eprint("build_notes_service: auto CLI not found: " + auto_bin)
        exit(2)
    }
    auto_bin = resolve_abs(auto_bin)
} else {
    var man_root = resolve_root("", "AUTO_MAN_ROOT", "auto-man", parent, "target/debug/auto" + suffix, "auto-man", 2)
    auto_bin = man_root + "/target/debug/auto" + suffix
}

var art_home = norm_path(system("argv opt --artifacts-home"))
if art_home.len() == 0 {
    art_home = norm_path(system("env-get PLAN_ARTIFACTS_HOME"))
}
if art_home.len() == 0 {
    art_home = "D:/autostack/plan-artifacts/plan-067"
}

var start_ms = system("date epoch-ms").trim()
var build_start_raw = system("date epoch-ms | parse -r '^(?P<sec>[0-9]+)[0-9]{3}$' | get sec").trim()
var build_start_sec = build_start_raw.replace("[", "").replace("]", "").replace("\"", "").trim()
if !is_digits_only(build_start_sec) {
    build_start_sec = "0"
}
var log_file = art_home + "/build-notes-service-" + start_ms + ".log"

var target_arg = norm_path(system("argv opt --target-root"))
var explicit_target_root = target_arg.len() > 0
var target_root = target_arg
if !explicit_target_root {
    target_root = lang_root + "/target/generated-consumers"
}

if dry_run {
    var env_desc = "AUTO_ALLOW_PARTIAL_DB=1"
    if explicit_target_root {
        env_desc = env_desc + " AUTO_GENERATED_TARGET_ROOT=" + target_root
    }
    print("[publish] notes=" + notes)
    print("[publish] notes HEAD=dry-run")
    print("[publish] auto=" + auto_bin)
    print("[publish] tool HEAD=dry-run")
    print("[publish] target-root=" + target_root)
    print("[publish] build port=" + port)
    print("[publish] dry-run cwd=" + notes + " log=" + log_file + " env=" + env_desc + " cmd=" + auto_bin + " service --server rust -B " + port)
    exit(0)
}

> mkdir -p "$art_home"
> mkdir -p "$target_root"
target_root = resolve_abs(target_root)

var notes_sha_res = > complete --cwd "$notes" git rev-parse HEAD
if !notes_sha_res.ok {
    eprint("build_notes_service: notes HEAD unavailable in " + notes)
    exit(1)
}
var notes_sha_raw = "" + notes_sha_res.stdout
var notes_sha = notes_sha_raw.trim()

var tool_repo = path_dirname(path_dirname(auto_bin))
var tool_sha = "unknown"
var tool_sha_res = > complete --cwd "$tool_repo" git rev-parse HEAD
if tool_sha_res.ok {
    var t_raw = "" + tool_sha_res.stdout
    if t_raw.trim().len() > 0 {
        tool_sha = t_raw.trim()
    }
}

print("[publish] notes=" + notes)
print("[publish] notes HEAD=" + notes_sha)
print("[publish] auto=" + auto_bin)
print("[publish] tool HEAD=" + tool_sha)
print("[publish] target-root=" + target_root)
print("[publish] build port=" + port)

var wait_ms = wait_secs + "000"
var proc_id = ""
if explicit_target_root {
    var e_tr = "AUTO_GENERATED_TARGET_ROOT=" + target_root
    var sp = > proc spawn --cwd "$notes" --log "$log_file" --env AUTO_ALLOW_PARTIAL_DB=1 --env "$e_tr" -- "$auto_bin" service --server rust -B "$port"
    proc_id = "" + sp.id
} else {
    var sp = > proc spawn --cwd "$notes" --log "$log_file" --env AUTO_ALLOW_PARTIAL_DB=1 --unset AUTO_GENERATED_TARGET_ROOT -- "$auto_bin" service --server rust -B "$port"
    proc_id = "" + sp.id
}
var w = > proc wait "$proc_id" --timeout "$wait_ms" --match AUTO_SERVICE_READY
var _k = > proc kill "$proc_id"

if !w.matched {
    eprint("build_notes_service: auto service not ready within " + wait_secs + "s (log: " + log_file + ")")
    exit(3)
}

var member = ""
var log_lines = > cat "$log_file"
var log_text = "" + log_lines
var saw_finished = false
for line in log_text.split("\n") {
    if line.contains("Finished") {
        saw_finished = true
    }
    if line.contains("Generated Rust server: ") {
        var after = line.split("Generated Rust server: ")[1]
        if after.contains("/") {
            var m = after.split("/")[0].trim()
            if m.len() > 0 {
                member = m
            }
        }
    }
}
if member.len() == 0 || !is_valid_member(member) {
    eprint("build_notes_service: log missing valid 'Generated Rust server: <member>/' line (log: " + log_file + ")")
    exit(4)
}

var exe_path = find_unique_exe(target_root, member, suffix)
var exe_mtime = system("stat \"" + exe_path + "\" | get modified_epoch").trim()
if !is_digits_only(exe_mtime) {
    eprint("build_notes_service: unable to read artifact modified_epoch for " + exe_path)
    exit(5)
}
var build_correlation = "fresh-build (mtime " + exe_mtime + " >= start " + build_start_sec + ")"
if uint_str_lt(exe_mtime, build_start_sec) {
    if !saw_finished {
        eprint("build_notes_service: artifact mtime (" + exe_mtime + ") < build start (" + build_start_sec + ") and log lacks cargo Finished (A-01; log: " + log_file + ")")
        exit(5)
    }
    build_correlation = "no-change-incremental-rebuild (mtime " + exe_mtime + " < start " + build_start_sec + "; cargo Finished in log)"
}

var pub_dir = notes + "/target/release"
> mkdir -p "$pub_dir"
var pub_exe = pub_dir + "/notes-service" + suffix
> cp -f "$exe_path" "$pub_exe"

var exe_sha = system("hash sha256 \"" + exe_path + "\"").trim()
var pub_sha = system("hash sha256 \"" + pub_exe + "\"").trim()

print("[publish] member=" + member)
print("[publish] build correlation=" + build_correlation)
print("[publish] source exe=" + exe_path)
print("[publish] source sha256=" + exe_sha)
print("[publish] published=" + pub_exe)
print("[publish] published sha256=" + pub_sha)
print("[publish] build switches: AUTO_ALLOW_PARTIAL_DB=1 (asset_upload=NOTES-002/PLAN-730 mixed-state accepted per notes battery; fp v1 endpoints all db.rs-matched)")
print("[publish] supported fp surface: GET /api/health (notes.fpack/1); POST /api/fp/v1/{capture,get,list,update,receipt}; POST /api/fp/draft/{put,get} (main-app scratch, no policy gate)")
print("[publish] service profile: media_scan/photo_scan off (auto service default); NOT covered by this receipt: asset_upload mixed-state writes")
print("[publish] receipt: notes HEAD=" + notes_sha + " member=" + member + " tool HEAD=" + tool_sha + " exe=" + pub_exe + " sha256=" + pub_sha)
exit(0)
