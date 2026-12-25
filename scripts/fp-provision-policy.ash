// fp-provision-policy.ash — Cross-platform FeaturePack policy provisioner (Design 044 Phase 4 / PLAN-114)
// Port of auto-os/scripts/fp_provision_policy.{ps1,sh} with advisory locking from fp_provision_work_items_policy.
//
// Usage:
//   ash scripts/fp-provision-policy.ash [ensure | add-book <BOOK_ID> | revoke-book <BOOK_ID>] [--policy <path>] [--lock-timeout <ms>] [--reveal-cred] [--self-test]

fn is_hex64(s str) bool {
    if s.len() != 64 {
        return false
    }
    var trimmed = s.replace("0", "").replace("1", "").replace("2", "").replace("3", "").replace("4", "").replace("5", "").replace("6", "").replace("7", "").replace("8", "").replace("9", "")
    trimmed = trimmed.replace("a", "").replace("b", "").replace("c", "").replace("d", "").replace("e", "").replace("f", "")
    trimmed = trimmed.replace("A", "").replace("B", "").replace("C", "").replace("D", "").replace("E", "").replace("F", "")
    return trimmed.len() == 0
}

fn resolve_policy_path() Str {
    var policy = system("argv opt --policy").trim().replace("\\", "/")
    if policy.len() > 0 {
        return policy
    }
    var env_policy = system("env-get NOTES_FP_POLICY").trim().replace("\\", "/")
    if env_policy.len() > 0 {
        return env_policy
    }
    var data_dir = system("env-get NOTES_DATA_DIR").trim().replace("\\", "/")
    if data_dir.len() > 0 {
        return data_dir + "/fp-policy.json"
    }
    var base = system("env-get APPDATA").trim().replace("\\", "/")
    if base.len() == 0 {
        base = system("env-get XDG_DATA_HOME").trim().replace("\\", "/")
    }
    if base.len() == 0 {
        base = system("env-get HOME").trim().replace("\\", "/") + "/.local/share"
    }
    return base + "/auto-notes/data/fp-policy.json"
}

fn run_self_test() {
    var script_path = system("argv script | get path").trim().replace("\\", "/")
    var ash_exe = system("argv opt --ash").trim().replace("\\", "/")
    if ash_exe.len() == 0 {
        ash_exe = system("env-get ASH_BIN").trim().replace("\\", "/")
    }
    if ash_exe.len() == 0 {
        ash_exe = system("which ash").trim().replace("\\", "/")
    }
    if ash_exe.len() == 0 {
        eprint("fp-provision-policy: cannot locate ash binary for --self-test")
        exit(2)
    }
    var tmp = system("mktemp -d --prefix fp-policy-test-").trim()
    if tmp.len() == 0 {
        eprint("fp-provision-policy: mktemp failed")
        exit(2)
    }
    > trap-exit rm -rf "$tmp"
    var pfile = tmp + "/fp-policy.json"

    // 1. ensure creates valid 64-hex credential and redacts it by default.
    var r1 = > complete "$ash_exe" "$script_path" ensure --policy "$pfile"
    var r1_out = "" + r1.stdout
    if !r1.ok || r1_out.contains("cred=") || !r1_out.contains("cred_fingerprint=sha256:") {
        eprint("self-test FAIL on ensure: " + r1_out)
        exit(1)
    }

    // 2. reveal returns 64-hex credential matching 12-hex fingerprint.
    var r_rev1 = > complete "$ash_exe" "$script_path" ensure --policy "$pfile" --reveal-cred
    var rev1_out = "" + r_rev1.stdout
    if !r_rev1.ok {
        eprint("self-test FAIL on reveal1")
        exit(1)
    }
    var cred1 = ""
    var fp1 = ""
    for line in rev1_out.split("\n") {
        if line.starts_with("cred=") {
            cred1 = line.replace("cred=", "").split(" ")[0].trim()
        }
        if line.starts_with("cred_fingerprint=sha256:") {
            fp1 = line.replace("cred_fingerprint=sha256:", "").split(" ")[0].trim()
        }
    }
    if !is_hex64(cred1) || fp1.len() != 12 {
        eprint("self-test FAIL: invalid cred or fingerprint length")
        exit(1)
    }
    var check_hash = system("hash sha256 --text \"" + cred1 + "\"").trim()
    if !check_hash.starts_with(fp1) {
        eprint("self-test FAIL: fingerprint mismatch")
        exit(1)
    }

    // 3. add-book b1 (idempotent), add-book b2, revoke-book b1.
    var r_a1 = > complete "$ash_exe" "$script_path" add-book b1 --policy "$pfile"
    var r_a2 = > complete "$ash_exe" "$script_path" add-book b1 --policy "$pfile"
    var r_a3 = > complete "$ash_exe" "$script_path" add-book b2 --policy "$pfile"
    if !r_a1.ok || !r_a2.ok || !r_a3.ok {
        eprint("self-test FAIL on add-book")
        exit(1)
    }
    var r_rev2 = > complete "$ash_exe" "$script_path" revoke-book b1 --policy "$pfile" --reveal-cred
    var rev2_out = "" + r_rev2.stdout
    if !r_rev2.ok || !rev2_out.contains("book_scopes=book:b2") || !rev2_out.contains("cred=" + cred1) {
        eprint("self-test FAIL on revoke: " + rev2_out)
        exit(1)
    }

    // 4. Lock contention: child invocation must fail while lock is held.
    var held_lock = pfile + ".lock"
    var _lk = > lock acquire "$held_lock" --timeout 500
    var r_contend = > complete "$ash_exe" "$script_path" ensure --policy "$pfile" --lock-timeout 150
    if r_contend.ok {
        eprint("self-test FAIL: expected lock contention failure")
        exit(1)
    }
    var _rel = > lock release "$held_lock"

    print("[self-test] policy provisioner OK (cred_fp=" + fp1 + ")")
    exit(0)
}

if system("argv has --help -h").trim() == "true" {
    print("Usage: ash scripts/fp-provision-policy.ash [ensure | add-book <BOOK_ID> | revoke-book <BOOK_ID>] [--policy <path>] [--lock-timeout <ms>] [--reveal-cred] [--self-test]")
    exit(0)
}

if system("argv has --self-test").trim() == "true" {
    run_self_test()
}

var pos_list = > argv positionals
var cmd = "ensure"
var book_id = ""
var pi = 0
var skip_next = false
for tok in pos_list {
    if skip_next {
        skip_next = false
        continue
    }
    if tok == "--policy" || tok == "--lock-timeout" || tok == "--ash" {
        skip_next = true
        continue
    }
    if tok.starts_with("--") {
        continue
    }
    if pi == 0 {
        cmd = tok
    } else if pi == 1 {
        book_id = tok
    }
    pi = pi + 1
}

if cmd != "ensure" && cmd != "add-book" && cmd != "revoke-book" {
    eprint("fp-provision-policy: unknown command '" + cmd + "' (use ensure | add-book | revoke-book)")
    exit(2)
}
if (cmd == "add-book" || cmd == "revoke-book") && book_id.len() == 0 {
    eprint("fp-provision-policy: missing BOOK_ID for " + cmd)
    exit(2)
}
if book_id.contains("\"") || book_id.contains("\\") || book_id.contains(",") || book_id.contains("\n") || book_id.contains("\r") {
    eprint("fp-provision-policy: BOOK_ID must not contain quotes, backslashes, commas, or newlines")
    exit(2)
}

var reveal_cred = system("argv has --reveal-cred").trim()
var lock_timeout = system("argv opt --lock-timeout 5000").trim()
var policy = resolve_policy_path()
var policy_dir = system("path dirname \"" + policy + "\"").trim().replace("\\", "/")
> mkdir -p "$policy_dir"

var lock_path = policy + ".lock"
var _lock = > lock acquire "$lock_path" --timeout "$lock_timeout"

var principal = "fp-reader"
var existing_cred = ""
var existing_scopes = ""
var other_entries_body = ""
var has_policy = system("path exists \"" + policy + "\"").trim()
if has_policy == "true" {
    var entries = > cat "$policy" | from_json | get entries
    for e in entries {
        var ep = "" + e.principal
        var ec = "" + e.cred
        if ep == principal {
            if !is_hex64(ec) {
                eprint("fp-provision-policy: stored credential for " + principal + " is not 64 hex chars")
                exit(1)
            }
            existing_cred = ec
            var sep = ""
            for s in e.book_scopes {
                existing_scopes = existing_scopes + sep + s
                sep = ","
            }
        }
    }
    var others_raw = > cat "$policy" | from_json | get entries | where principal != fp-reader | to_json
    var others_s = ("" + others_raw).trim()
    // `to_json` emits multi-line JSON array `[\n  {...}\n]`; preserve inner brackets verbatim.
    if others_s.starts_with("[") && others_s.ends_with("]") {
        var lines = others_s.split("\n")
        var nlines = lines.len()
        if nlines >= 3 {
            var li = 1
            while li < nlines - 1 {
                if other_entries_body.len() > 0 {
                    other_entries_body = other_entries_body + "\n"
                }
                other_entries_body = other_entries_body + lines[li]
                li = li + 1
            }
        } else if others_s != "[]" {
            // Single-line JSON array: drop only the outer `[` and `]` via pipeline `cut` (no shell quoting of JSON).
            var end_col = others_s.len() - 1
            other_entries_body = system("cat \"" + policy + "\" | from_json | get entries | where principal != fp-reader | to_json | cut -c 2-" + end_col).trim()
        }
    }
}

var cred = existing_cred
var created = false
if cred.len() == 0 {
    cred = system("random hex 32").trim()
    created = true
}

var target_scope = "book:" + book_id
var next_scopes_json = ""
var next_scopes_csv = ""
var sep = ""
var seen_target = false
var changed = false
if existing_scopes.len() > 0 {
    for s in existing_scopes.split(",") {
        if s.len() == 0 {
            continue
        }
        if cmd == "revoke-book" && s == target_scope {
            changed = true
            continue
        }
        if s == target_scope {
            seen_target = true
        }
        next_scopes_csv = next_scopes_csv + sep + s
        next_scopes_json = next_scopes_json + sep + "\"" + s + "\""
        sep = ","
    }
}
if cmd == "add-book" && !seen_target {
    next_scopes_csv = next_scopes_csv + sep + target_scope
    next_scopes_json = next_scopes_json + sep + "\"" + target_scope + "\""
    changed = true
}

var reader_entry = "    {\n      \"cred\": \"" + cred + "\",\n      \"principal\": \"" + principal + "\",\n      \"operations\": [\"capture\", \"read\", \"update\", \"receipt\", \"list_by_book\"],\n      \"book_scopes\": [" + next_scopes_json + "]\n    }"
var entries_body = reader_entry
if other_entries_body.trim().len() > 0 {
    entries_body = other_entries_body + ",\n" + reader_entry
}

if created || changed || has_policy == "true" {
    var json_text = "{\n  \"entries\": [\n" + entries_body + "\n  ]\n}\n"
    export("ASH_FP_POLICY_JSON", json_text)
    > write-file "$policy" --from-env ASH_FP_POLICY_JSON --atomic
    > unset ASH_FP_POLICY_JSON
}

var short_fp = system("hash sha256 --text \"" + cred + "\" | cut -c 1-12").trim()
print("policy=" + policy)
print("principal=" + principal)
print("cred_fingerprint=sha256:" + short_fp + " (first 12 hex; credential itself is NOT printed)")
print("book_scopes=" + next_scopes_csv)
if reveal_cred == "true" {
    print("cred=" + cred + "  # private delivery window only; do not archive stdout")
}
exit(0)
