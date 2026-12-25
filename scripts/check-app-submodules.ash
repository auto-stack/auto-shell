// check-app-submodules.ash — Cross-platform apps/ submodule health gate (Design 044 Phase 3 / PLAN-113)
// Port of auto-os/scripts/check-app-submodules.{ps1,sh} to a single .ash script.
//
// Usage:
//   ash scripts/check-app-submodules.ash [--os-root <dir>] [--threshold <N>] [--self-test]
//
// Exit codes:
//   0 = healthy (or self-test passed)
//   1 = gaps detected
//   2 = usage / environment error

var want_help = system("argv has --help -h").trim()
if want_help == "true" {
    print("Usage: ash scripts/check-app-submodules.ash [--os-root <dir>] [--threshold <N>] [--self-test]")
    exit(0)
}

fn parse_nonneg_int(s str) int {
    if s.len() == 0 {
        return -1
    }
    var acc = 0
    for ch in s.split("") {
        if ch.len() == 0 {
            continue
        }
        var d = -1
        if ch == "0" { d = 0 }
        else if ch == "1" { d = 1 }
        else if ch == "2" { d = 2 }
        else if ch == "3" { d = 3 }
        else if ch == "4" { d = 4 }
        else if ch == "5" { d = 5 }
        else if ch == "6" { d = 6 }
        else if ch == "7" { d = 7 }
        else if ch == "8" { d = 8 }
        else if ch == "9" { d = 9 }
        else { return -1 }
        acc = acc * 10 + d
    }
    return acc
}

var threshold_raw = system("argv opt --threshold 5").trim()
var threshold = parse_nonneg_int(threshold_raw)
if threshold < 0 {
    eprint("[app-submodules] invalid --threshold: " + threshold_raw)
    exit(2)
}

fn count_staged_deletions(repo_dir str) int {
    var rc = system("complete git -C \"" + repo_dir + "\" status --porcelain | get exit_code").trim()
    if rc != "0" {
        return -1
    }
    var out = system("complete git -C \"" + repo_dir + "\" status --porcelain | get stdout")
    var count = 0
    for line in out.split("\n") {
        if line.starts_with("D ") {
            count = count + 1
        }
    }
    return count
}

var self_test = system("argv has --self-test").trim()
if self_test == "true" {
    var tmp = system("mktemp -d --prefix submod-selftest-").trim()
    if tmp.len() == 0 {
        eprint("[app-submodules] FAIL: mktemp returned empty path")
        exit(2)
    }
    > trap-exit rm -rf "$tmp"

    > git -C "$tmp" init -q
    > git -C "$tmp" config user.email "selftest@example.com"
    > git -C "$tmp" config user.name "selftest"

    var i = 1
    while i <= 10 {
        var f = tmp + "/f" + i + ".txt"
        > write-file "$f" --text "x" --atomic
        i = i + 1
    }

    > git -C "$tmp" add -A
    > git -C "$tmp" commit -qm "fixture"

    var clean = count_staged_deletions(tmp)
    > git -C "$tmp" rm -rq .
    var wiped = count_staged_deletions(tmp)

    print("[self-test] clean=" + clean + " wiped=" + wiped + " threshold=" + threshold)
    if clean != 0 || wiped <= threshold {
        eprint("[app-submodules] FAIL: detector cannot separate clean vs wiped states")
        exit(1)
    }
    print("[self-test] detector OK")
    exit(0)
}

var os_root_arg = system("argv opt --os-root").trim().replace("\\", "/")
var os_root = os_root_arg
if os_root.len() == 0 {
    var script_dir = system("argv script | get dir").trim().replace("\\", "/")
    os_root = system("path dirname \"" + script_dir + "\"").trim().replace("\\", "/")
}

var os_kind = system("stat \"" + os_root + "\" | get type").trim()
if os_kind != "directory" {
    eprint("[app-submodules] FAIL: os root directory not found: " + os_root)
    exit(2)
}

var failed = false
var sub_rc = system("complete git -C \"" + os_root + "\" submodule status --recursive | get exit_code").trim()
if sub_rc != "0" {
    eprint("[app-submodules] FAIL: git submodule status failed (exit " + sub_rc + ") under " + os_root)
    exit(2)
}
var sub_out = system("complete git -C \"" + os_root + "\" submodule status --recursive | get stdout").trim()
if sub_out.len() == 0 {
    print("[app-submodules] FAIL: no submodules registered under " + os_root)
    exit(1)
}

for line in sub_out.split("\n") {
    if line.len() == 0 {
        continue
    }
    if line.starts_with("-") {
        print("[app-submodules] UNINITIALIZED: " + line)
        failed = true
        continue
    }
    if line.starts_with("+") || line.starts_with("U") {
        print("[app-submodules] MISMATCH: " + line)
        failed = true
    }

    var trimmed = line.trim()
    var parts = trimmed.split(" ")
    if parts.len() >= 2 {
        var sub_rel = parts[1].trim()
        if sub_rel.len() > 0 {
            var sub_dir = os_root + "/" + sub_rel
            var sub_kind = system("stat \"" + sub_dir + "\" | get type").trim()
            if sub_kind == "directory" {
                var n = count_staged_deletions(sub_dir)
                if n < 0 {
                    print("[app-submodules] ERROR: git status failed in " + sub_rel)
                    failed = true
                } else if n > threshold {
                    print("[app-submodules] WIPED? " + sub_rel + " staged_deletions=" + n)
                    failed = true
                }
            }
        }
    }
}

var manifest_path = os_root + "/apps.manifest"
var has_manifest = system("path exists \"" + manifest_path + "\"").trim()
if has_manifest == "true" {
    var active_rows = > cat "$manifest_path" | from_json | get apps | where status == active | where kind == repo
    var total_entries = 0
    var missing_count = 0
    var missing_ids = ""
    for row in active_rows {
        total_entries = total_entries + 1
        var pac_file = os_root + "/" + row.repo + "/pac.at"
        var has_pac = system("path exists \"" + pac_file + "\"").trim()
        if has_pac != "true" {
            missing_count = missing_count + 1
            if missing_ids.len() == 0 {
                missing_ids = row.id
            } else {
                missing_ids = missing_ids + "," + row.id
            }
        }
    }
    print("[app-submodules] manifest_repo_entries=" + total_entries + " missing_pac_at=" + missing_count)
    if missing_count > 0 {
        print("[app-submodules] COVERAGE: missing pac.at for [" + missing_ids + "]")
        failed = true
    }
}

if failed {
    print("[app-submodules] Hint: git submodule update --init --recursive")
    exit(1)
}

print("[app-submodules] healthy")
exit(0)
