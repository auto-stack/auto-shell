// desktop.ash — Cross-platform Desktop launcher (Design 044 Phase 5 / PLAN-115)
// Port of auto-os/scripts/desktop.{ps1,sh} to a single .ash script.
//
// Usage:
//   ash scripts/desktop.ash [vue|iced] [--track vue|iced] [--fullscreen] [--dry-run]
//       [--ace-min] [--os-root <path>] [--lang-root <path>] [--ui-root <path>]
//       [--man-root <path>] [--build-root <path>] [--candidate-dir <path>]
//       [--self-test] [--ash <path>] [-- <extra args for ui-desktop>]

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

fn path_basename(p str) Str {
    return system("path basename \"" + p + "\"").trim()
}

fn resolve_source_root(explicit str, env_name str, repo str, parent str, probe str) Str {
    var ov = norm_path(explicit)
    if ov.len() == 0 {
        ov = norm_path(system("env-get " + env_name))
    }
    if ov.len() > 0 {
        if path_exists_file(ov + "/" + probe) {
            return resolve_abs(ov)
        }
        eprint("desktop: " + repo + " root invalid (parameter/" + env_name + "): " + ov)
        exit(1)
        return ""
    }
    var c1 = parent + "/" + repo
    if path_exists_file(c1 + "/" + probe) {
        return resolve_abs(c1)
    }
    var c2 = "D:/autostack/" + repo
    if path_exists_file(c2 + "/" + probe) {
        return resolve_abs(c2)
    }
    eprint("desktop: " + repo + " root not found (parameter/" + env_name + " -> OS sibling -> main checkout): " + c1 + ", " + c2)
    exit(1)
    return ""
}

fn resolve_os_root(explicit str) Str {
    var raw = norm_path(explicit)
    if raw.len() == 0 {
        raw = norm_path(system("env-get DESKTOP_OS_ROOT"))
    }
    if raw.len() == 0 {
        var script_dir = norm_path(system("argv script | get dir"))
        if script_dir.len() > 0 {
            var guess = path_dirname(script_dir)
            if path_exists_file(guess + "/crates/os-desktop/Cargo.toml") || path_exists_dir(guess + "/apps") {
                raw = guess
            }
        }
    }
    if raw.len() == 0 {
        raw = "D:/autostack/auto-os"
    }
    if !path_exists_dir(raw) {
        eprint("desktop: invalid DESKTOP_OS_ROOT: " + raw)
        exit(1)
        return ""
    }
    return resolve_abs(raw)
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

fn run_cargo_job(root str, target str, pkg str, bin_name str, features str) {
    if features.len() > 0 {
        print("[desktop] cwd=" + root + " target=" + target + " cargo build --locked -p " + pkg + " --bin " + bin_name + " --features " + features)
    } else {
        print("[desktop] cwd=" + root + " target=" + target + " cargo build --locked -p " + pkg + " --bin " + bin_name)
    }
    var dry = system("argv has --dry-run").trim() == "true"
    if dry {
        return
    }
    var env_target = "CARGO_TARGET_DIR=" + target
    if features.len() > 0 {
        var res = > complete --cwd "$root" --env "$env_target" cargo build --locked -p "$pkg" --bin "$bin_name" --features "$features"
        var out = "" + res.stdout
        var err = "" + res.stderr
        if out.trim().len() > 0 {
            print(out.trim())
        }
        if !res.ok {
            if err.trim().len() > 0 {
                eprint(err.trim())
            }
            var rc = 0 + res.exit_code
            eprint("desktop: cargo failed in " + root + " (exit " + rc + "); desktop will not launch")
            exit(rc)
        }
    } else {
        var res = > complete --cwd "$root" --env "$env_target" cargo build --locked -p "$pkg" --bin "$bin_name"
        var out = "" + res.stdout
        var err = "" + res.stderr
        if out.trim().len() > 0 {
            print(out.trim())
        }
        if !res.ok {
            if err.trim().len() > 0 {
                eprint(err.trim())
            }
            var rc = 0 + res.exit_code
            eprint("desktop: cargo failed in " + root + " (exit " + rc + "); desktop will not launch")
            exit(rc)
        }
    }
}

fn run_self_test() {
    var script_path = norm_path(system("argv script | get path"))
    var ash_exe = locate_ash_exe()
    if ash_exe.len() == 0 {
        eprint("desktop: cannot locate ash binary for --self-test")
        exit(2)
    }
    var tmp = norm_path(system("mktemp -d --prefix ash-desktop-test-"))
    if tmp.len() == 0 {
        eprint("desktop: mktemp failed")
        exit(2)
    }
    > trap-exit rm -rf "$tmp"

    var grp = tmp + "/group"
    var os_dir = grp + "/auto-os"
    var lang_dir = grp + "/auto-lang"
    var ui_dir = grp + "/auto-ui"
    var man_dir = grp + "/auto-man"
    var other_ui = tmp + "/other/auto-ui"
    var cand_dir = tmp + "/cand"
    var build_dir = tmp + "/build"

    > mkdir -p "$os_dir/apps" "$lang_dir/crates/auto-lang" "$lang_dir/examples/desktop-host" "$ui_dir/crates/auto-ui-tools" "$man_dir/crates/auto" "$other_ui/crates/auto-ui-tools" "$cand_dir" "$build_dir"
    > write-file "$lang_dir/crates/auto-lang/Cargo.toml" --text "[package]" --atomic
    > write-file "$ui_dir/crates/auto-ui-tools/Cargo.toml" --text "[package]" --atomic
    > write-file "$man_dir/crates/auto/Cargo.toml" --text "[package]" --atomic
    > write-file "$other_ui/crates/auto-ui-tools/Cargo.toml" --text "[package]" --atomic

    // 1. Mutually exclusive --candidate-dir and --build-root
    var r1 = > complete "$ash_exe" "$script_path" --os-root "$os_dir" --candidate-dir "$cand_dir" --build-root "$build_dir" --dry-run
    if r1.ok {
        eprint("self-test FAIL: expected mutual exclusion error")
        exit(1)
    }

    // 2. --ace-min requires iced track
    var r2 = > complete "$ash_exe" "$script_path" --os-root "$os_dir" --track vue --ace-min --dry-run
    if r2.ok {
        eprint("self-test FAIL: expected --ace-min track error")
        exit(1)
    }

    // 3. Non-sibling --ui-root rejected
    var r3 = > complete "$ash_exe" "$script_path" --os-root "$os_dir" --ui-root "$other_ui" --dry-run
    if r3.ok {
        eprint("self-test FAIL: expected non-sibling group error")
        exit(1)
    }

    // 4. Source vue --dry-run
    var r4 = > complete "$ash_exe" "$script_path" --os-root "$os_dir" vue --dry-run
    var o4 = "" + r4.stdout
    if !r4.ok || !o4.contains("mode=source track=vue") || !o4.contains("examples/desktop-host") || !o4.contains("run --desktop") {
        eprint("self-test FAIL: vue dry-run mismatch: " + o4 + " / " + r4.stderr)
        exit(1)
    }

    // 5. Source iced --fullscreen --ace-min --dry-run -- --hold-ms 250
    var r5 = > complete "$ash_exe" "$script_path" --os-root "$os_dir" iced --fullscreen --ace-min --dry-run -- --hold-ms 250
    var o5 = "" + r5.stdout
    if !r5.ok || !o5.contains("mode=source track=iced") || !o5.contains("--features ace-min") || !o5.contains("--fullscreen") || !o5.contains("--hold-ms 250") {
        eprint("self-test FAIL: iced dry-run mismatch: " + o5 + " / " + r5.stderr)
        exit(1)
    }

    // 6. Candidate iced --dry-run
    var r6 = > complete "$ash_exe" "$script_path" --os-root "$os_dir" --track iced --candidate-dir "$cand_dir" --dry-run
    var o6 = "" + r6.stdout
    if !r6.ok || !o6.contains("mode=candidate track=iced") {
        eprint("self-test FAIL: candidate dry-run mismatch: " + o6 + " / " + r6.stderr)
        exit(1)
    }

    print("[self-test] desktop launcher OK")
}

fn validate_args() {
    var all_args = > argv all
    var skip_next = false
    for a in all_args {
        var tok = "" + a
        if tok == "--" {
            break
        }
        if skip_next {
            skip_next = false
            continue
        }
        if tok == "--track" || tok == "--os-root" || tok == "--lang-root" || tok == "--ui-root" || tok == "--man-root" || tok == "--build-root" || tok == "--candidate-dir" || tok == "--ash" {
            skip_next = true
            continue
        }
        if tok.starts_with("--track=") || tok.starts_with("--os-root=") || tok.starts_with("--lang-root=") || tok.starts_with("--ui-root=") || tok.starts_with("--man-root=") || tok.starts_with("--build-root=") || tok.starts_with("--candidate-dir=") || tok.starts_with("--ash=") {
            continue
        }
        if tok == "--fullscreen" || tok == "--dry-run" || tok == "--ace-min" || tok == "--self-test" || tok == "--help" || tok == "-h" || tok == "vue" || tok == "iced" {
            continue
        }
        eprint("desktop: unknown argument: " + tok)
        exit(2)
    }
    if skip_next {
        eprint("desktop: missing value for trailing option")
        exit(2)
    }
}

fn resolve_track() Str {
    var t = system("argv opt --track").trim()
    if t.len() == 0 {
        var pos = > argv positionals
        for p in pos {
            var pv = "" + p
            if pv == "vue" || pv == "iced" {
                t = pv
            }
        }
    }
    if t.len() == 0 {
        t = "vue"
    }
    if t != "vue" && t != "iced" {
        eprint("desktop: invalid track '" + t + "' (expected vue or iced)")
        exit(2)
        return ""
    }
    return t
}

fn launch_desktop(cwd str, executable str, apps_dir str, fullscreen bool, extras_display str, env_os str, env_bin str, env_tool str, env_rq str, env_mpv str, env_storage str, track str, mode str, env_lang str, env_ui str, env_man str) {
    var display_args = "run --desktop"
    if track == "iced" {
        display_args = "--apps-dir " + apps_dir
        if fullscreen {
            display_args = display_args + " --fullscreen"
        }
        if extras_display.len() > 0 {
            display_args = display_args + " " + extras_display
        }
    }
    print("[desktop] cwd=" + cwd + " run=" + executable + " " + display_args)
    var dry = system("argv has --dry-run").trim() == "true"
    if dry {
        return
    }
    var e_bin = "AUTO_BIN=" + env_bin
    var e_tool = "AUTO_UI_TOOL_BIN=" + env_tool
    var e_os = "AUTO_OS_ROOT=" + env_os
    var e_rq = "AUTO_DESKTOP_RQHOST=" + env_rq
    var e_st = "AUTO_VM_STORAGE_FILE=" + env_storage
    var e_lang = "AUTO_LANG_ROOT=" + env_lang
    var e_ui = "AUTO_UI_ROOT=" + env_ui
    var e_man = "AUTO_MAN_ROOT=" + env_man
    var e_apps = "AUTO_DESKTOP_APPS=" + apps_dir
    var e_mpv = "AUTO_MPV_LIB=" + env_mpv

    if track == "vue" {
        var res_ok = false
        var res_code = 0
        var res_out = ""
        var res_err = ""
        if mode == "source" {
            if env_mpv.len() > 0 {
                var r = > complete --cwd "$cwd" --env "$e_lang" --env "$e_ui" --env "$e_man" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" --env "$e_mpv" --env "$e_apps" --unset AUTO_DESKTOP_APPS_EXTRA -- "$executable" run --desktop
                res_ok = r.ok
                res_code = r.exit_code
                res_out = "" + r.stdout
                res_err = "" + r.stderr
            } else {
                var r = > complete --cwd "$cwd" --env "$e_lang" --env "$e_ui" --env "$e_man" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" --env "$e_apps" --unset AUTO_DESKTOP_APPS_EXTRA -- "$executable" run --desktop
                res_ok = r.ok
                res_code = r.exit_code
                res_out = "" + r.stdout
                res_err = "" + r.stderr
            }
        } else if env_mpv.len() > 0 {
            var r = > complete --cwd "$cwd" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" --env "$e_mpv" --env "$e_apps" --unset AUTO_DESKTOP_APPS_EXTRA -- "$executable" run --desktop
            res_ok = r.ok
            res_code = r.exit_code
            res_out = "" + r.stdout
            res_err = "" + r.stderr
        } else {
            var r = > complete --cwd "$cwd" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" --env "$e_apps" --unset AUTO_DESKTOP_APPS_EXTRA -- "$executable" run --desktop
            res_ok = r.ok
            res_code = r.exit_code
            res_out = "" + r.stdout
            res_err = "" + r.stderr
        }
        if res_out.trim().len() > 0 {
            print(res_out.trim())
        }
        if !res_ok {
            if res_err.trim().len() > 0 {
                eprint(res_err.trim())
            }
            eprint("desktop: desktop command failed (exit " + res_code + "): " + executable)
            exit(res_code)
        }
        return
    }

    var ri_ok = false
    var ri_code = 0
    var ri_out = ""
    var ri_err = ""
    if mode == "source" {
        if fullscreen {
            if env_mpv.len() > 0 {
                var r = > complete --cwd "$cwd" --env "$e_lang" --env "$e_ui" --env "$e_man" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" --env "$e_mpv" -- "$executable" --apps-dir "$apps_dir" --fullscreen $extras_display
                ri_ok = r.ok
                ri_code = r.exit_code
                ri_out = "" + r.stdout
                ri_err = "" + r.stderr
            } else {
                var r = > complete --cwd "$cwd" --env "$e_lang" --env "$e_ui" --env "$e_man" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" -- "$executable" --apps-dir "$apps_dir" --fullscreen $extras_display
                ri_ok = r.ok
                ri_code = r.exit_code
                ri_out = "" + r.stdout
                ri_err = "" + r.stderr
            }
        } else {
            if env_mpv.len() > 0 {
                var r = > complete --cwd "$cwd" --env "$e_lang" --env "$e_ui" --env "$e_man" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" --env "$e_mpv" -- "$executable" --apps-dir "$apps_dir" $extras_display
                ri_ok = r.ok
                ri_code = r.exit_code
                ri_out = "" + r.stdout
                ri_err = "" + r.stderr
            } else {
                var r = > complete --cwd "$cwd" --env "$e_lang" --env "$e_ui" --env "$e_man" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" -- "$executable" --apps-dir "$apps_dir" $extras_display
                ri_ok = r.ok
                ri_code = r.exit_code
                ri_out = "" + r.stdout
                ri_err = "" + r.stderr
            }
        }
    } else if fullscreen {
        if env_mpv.len() > 0 {
            var r = > complete --cwd "$cwd" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" --env "$e_mpv" -- "$executable" --apps-dir "$apps_dir" --fullscreen $extras_display
            ri_ok = r.ok
            ri_code = r.exit_code
            ri_out = "" + r.stdout
            ri_err = "" + r.stderr
        } else {
            var r = > complete --cwd "$cwd" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" -- "$executable" --apps-dir "$apps_dir" --fullscreen $extras_display
            ri_ok = r.ok
            ri_code = r.exit_code
            ri_out = "" + r.stdout
            ri_err = "" + r.stderr
        }
    } else {
        if env_mpv.len() > 0 {
            var r = > complete --cwd "$cwd" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" --env "$e_mpv" -- "$executable" --apps-dir "$apps_dir" $extras_display
            ri_ok = r.ok
            ri_code = r.exit_code
            ri_out = "" + r.stdout
            ri_err = "" + r.stderr
        } else {
            var r = > complete --cwd "$cwd" --env "$e_bin" --env "$e_tool" --env "$e_os" --env "$e_rq" --env "$e_st" -- "$executable" --apps-dir "$apps_dir" $extras_display
            ri_ok = r.ok
            ri_code = r.exit_code
            ri_out = "" + r.stdout
            ri_err = "" + r.stderr
        }
    }
    if ri_out.trim().len() > 0 {
        print(ri_out.trim())
    }
    if !ri_ok {
        if ri_err.trim().len() > 0 {
            eprint(ri_err.trim())
        }
        eprint("desktop: desktop command failed (exit " + ri_code + "): " + executable)
        exit(ri_code)
    }
}

// ── Main ─────────────────────────────────────────────────────────────────────

var want_help = system("argv has --help -h").trim() == "true"
if want_help {
    print("Usage: ash scripts/desktop.ash [vue|iced] [--track vue|iced] [--fullscreen] [--dry-run] [--ace-min] [--os-root PATH] [--lang-root PATH] [--ui-root PATH] [--man-root PATH] [--build-root PATH] [--candidate-dir PATH] [--self-test] [-- <extra-args>]")
    exit(0)
}

var want_self_test = system("argv has --self-test").trim() == "true"
if want_self_test {
    run_self_test()
    exit(0)
}

validate_args()

var track = resolve_track()
var fullscreen = system("argv has --fullscreen").trim() == "true"
var dry_run = system("argv has --dry-run").trim() == "true"
var ace_min = system("argv has --ace-min").trim() == "true"
var candidate_dir = norm_path(system("argv opt --candidate-dir"))
var build_root = norm_path(system("argv opt --build-root"))

if candidate_dir.len() > 0 && build_root.len() > 0 {
    eprint("desktop: CandidateDir and BuildRoot are mutually exclusive")
    exit(1)
}
if ace_min && track != "iced" {
    eprint("desktop: --ace-min requires --track iced (os-desktop ACE candidate chain)")
    exit(1)
}

var os_root = resolve_os_root(norm_path(system("argv opt --os-root")))
var parent = path_dirname(os_root)
var os_info = > sys os
var is_win = os_info.os == "windows"
var suffix = "" + os_info.exe_ext

var mode = "source"
if candidate_dir.len() > 0 {
    mode = "candidate"
}

var lang_root = ""
var ui_root = ""
var man_root = ""
var target = ""
var bin_dir = ""

if mode == "source" {
    lang_root = resolve_source_root(norm_path(system("argv opt --lang-root")), "AUTO_LANG_ROOT", "auto-lang", parent, "crates/auto-lang/Cargo.toml")
    ui_root = resolve_source_root(norm_path(system("argv opt --ui-root")), "AUTO_UI_ROOT", "auto-ui", parent, "crates/auto-ui-tools/Cargo.toml")
    man_root = resolve_source_root(norm_path(system("argv opt --man-root")), "AUTO_MAN_ROOT", "auto-man", parent, "crates/auto/Cargo.toml")

    var ln = path_basename(lang_root)
    var un = path_basename(ui_root)
    var mn = path_basename(man_root)
    if ln != "auto-lang" || un != "auto-ui" || mn != "auto-man" {
        eprint("desktop: source roots must keep auto-lang/auto-ui/auto-man sibling directory names")
        exit(1)
    }
    var lp = path_dirname(lang_root)
    var up = path_dirname(ui_root)
    var mp = path_dirname(man_root)
    if is_win {
        if lp.to_lower() != up.to_lower() || lp.to_lower() != mp.to_lower() {
            eprint("desktop: source roots must be a sibling lang/ui/man group (Cargo path dependencies)")
            exit(1)
        }
    } else {
        if lp != up || lp != mp {
            eprint("desktop: source roots must be a sibling lang/ui/man group (Cargo path dependencies)")
            exit(1)
        }
    }

    if build_root.len() == 0 {
        build_root = norm_path(system("env-get AUTO_DESKTOP_BUILD_ROOT"))
    }
    if build_root.len() == 0 {
        build_root = os_root + "/.auto/desktop-runtime"
    }
    target = resolve_abs(build_root) + "/target"
    bin_dir = target + "/debug"
} else {
    bin_dir = resolve_abs(candidate_dir)
    if track == "vue" {
        lang_root = resolve_source_root(norm_path(system("argv opt --lang-root")), "AUTO_LANG_ROOT", "auto-lang", parent, "crates/auto-lang/Cargo.toml")
    }
}

if track == "vue" && !path_exists_dir(lang_root + "/examples/desktop-host") {
    eprint("desktop: Vue desktop requires the language examples/desktop-host project")
    exit(1)
}

var cli = bin_dir + "/auto" + suffix
var tool = bin_dir + "/auto-ui-tool" + suffix
var desktop_exe = bin_dir + "/ui-desktop" + suffix

var env_rq = norm_path(system("env-get AUTO_DESKTOP_RQHOST"))
if env_rq.len() == 0 {
    if track == "iced" && is_win {
        env_rq = "0"
    } else {
        env_rq = "1"
    }
}
var env_mpv = norm_path(system("env-get AUTO_MPV_LIB"))
if env_mpv.len() == 0 {
    var mpv_guess = parent + "/tools/mpv/libmpv-2.dll"
    if path_exists_file(mpv_guess) {
        env_mpv = mpv_guess
    }
}
var env_storage = norm_path(system("env-get AUTO_VM_STORAGE_FILE"))
if env_storage.len() == 0 {
    var home_dir = norm_path(system("env-get HOME"))
    if home_dir.len() == 0 {
        home_dir = norm_path(system("env-get USERPROFILE"))
    }
    if home_dir.len() > 0 {
        env_storage = home_dir + "/.config/autoos/desktop-storage.json"
    }
}

print("[desktop] mode=" + mode + " track=" + track + " os=" + os_root)
print("[desktop] lang=" + lang_root + " ui=" + ui_root + " man=" + man_root)
print("[desktop] auto=" + cli + " tool=" + tool + " desktop=" + desktop_exe)

if mode == "source" {
    var cli_features = ""
    var tool_features = ""
    if track == "iced" {
        cli_features = "mpv-widget"
        tool_features = "auto-ui-runtime/mpv-widget,ace-vue"
    }
    run_cargo_job(man_root, target, "auto", "auto", cli_features)
    run_cargo_job(ui_root, target, "auto-ui-tools", "auto-ui-tool", tool_features)
    if track == "iced" {
        var d_features = ""
        if ace_min {
            d_features = "ace-min"
        }
        run_cargo_job(os_root, target, "os-desktop", "ui-desktop", d_features)
    }
}

if !dry_run {
    if !path_exists_file(cli) {
        eprint("desktop: required desktop artifact missing: " + cli)
        exit(1)
    }
    if !path_exists_file(tool) {
        eprint("desktop: required desktop artifact missing: " + tool)
        exit(1)
    }
    if track == "iced" {
        if !path_exists_file(desktop_exe) {
            eprint("desktop: required desktop artifact missing: " + desktop_exe)
            exit(1)
        }
        if mode == "source" {
            print("[desktop] stamping ACE candidate identity in " + bin_dir)
            var st_res = > complete "$desktop_exe" --ace-stamp-candidate "$bin_dir"
            if !st_res.ok {
                var st_rc = 0 + st_res.exit_code
                eprint("desktop: ACE candidate stamp failed (exit " + st_rc + "); desktop will not launch")
                exit(st_rc)
            }
        }
    }
}

var run_cwd = lang_root + "/examples/desktop-host"
var run_exe = cli
var extras_quoted = ""
if track == "iced" {
    run_cwd = os_root
    run_exe = desktop_exe
    var extras = > argv rest
    for x in extras {
        var xs = "" + x
        var quoted = xs
        if xs.contains(" ") || xs.contains("\t") || xs.contains("\"") {
            quoted = "\"" + xs.replace("\"", "\\\"") + "\""
        }
        if extras_quoted.len() == 0 {
            extras_quoted = quoted
        } else {
            extras_quoted = extras_quoted + " " + quoted
        }
    }
}

launch_desktop(run_cwd, run_exe, os_root + "/apps", fullscreen, extras_quoted, os_root, cli, tool, env_rq, env_mpv, env_storage, track, mode, lang_root, ui_root, man_root)
exit(0)
