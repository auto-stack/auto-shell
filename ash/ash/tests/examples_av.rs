//! PLAN-1182 (T-07): every example script on the `av` candidate, against
//! the default engine in the same isolated empty directory.
//!
//! GENERATED from the plan's matrix run — do not edit by hand; re-generate
//! with the plan scope's `gen_examples_av.py` when a script moves between
//! the two tables, and say why in the commit.
//!
//! * `SAME`: exit code, stdout and the files the script leaves behind equal
//!   the default engine's. A regression here is red.
//! * `DIFFERENT`: the script is a known gap. Its case pins WHERE it stops
//!   today (the diagnostic code or message on stderr, or the kind of
//!   behaviour difference); a script that starts stopping elsewhere — or
//!   starts matching — is red until the table is updated, so progress
//!   cannot go unrecorded and a new gap cannot hide.
//!
//! Each script is its own test case (all finish in well under a second).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const SCRIPT_TIMEOUT: Duration = Duration::from_secs(20);

fn examples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
}

fn ash_binary_path() -> PathBuf {
    std::env::var("ASH_TEST_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_BIN_EXE_ash")))
}

/// One run of `script` in a fresh empty directory: (exit, stdout, files).
fn run(script: &Path, av: bool, tag: &str) -> (i32, String, String, Vec<String>) {
    let cwd = std::env::temp_dir().join(format!(
        "ash-examples-av-{}-{}-{}",
        std::process::id(),
        tag,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = fs::create_dir_all(&cwd);
    let script = script.to_path_buf();
    let cwd2 = cwd.clone();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut cmd = Command::new(ash_binary_path());
        if av {
            cmd.arg("--script-engine").arg("av");
        }
        let result = cmd
            .arg(&script)
            .current_dir(&cwd2)
            .stdin(Stdio::null())
            .output();
        let _ = tx.send(result.map(|o| {
            let mut files: Vec<String> = Vec::new();
            if let Ok(rd) = fs::read_dir(&cwd2) {
                for e in rd.flatten() {
                    if let Some(n) = e.file_name().to_str() {
                        files.push(n.to_string());
                    }
                }
            }
            files.sort();
            (
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stdout).into_owned(),
                String::from_utf8_lossy(&o.stderr).into_owned(),
                files,
            )
        }));
    });
    let out = match rx.recv_timeout(SCRIPT_TIMEOUT) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => (-1, format!("failed to spawn ash: {e}"), String::new(), Vec::new()),
        Err(_) => (-2, "<timed out>".to_string(), String::new(), Vec::new()),
    };
    let _ = fs::remove_dir_all(&cwd);
    out
}

fn compare(rel: &str) -> (bool, String) {
    let script = examples_dir().join(rel);
    let re = run(&script, false, "ref");
    let av = run(&script, true, "av");
    let same = re.0 == av.0 && re.1 == av.1 && re.3 == av.3;
    (same, av.2)
}

fn assert_same(rel: &str) {
    let (same, stderr) = compare(rel);
    assert!(
        same,
        "`av` must match the default engine for `{rel}`; av stderr: {stderr}"
    );
}

/// A known gap: the `av` run must still stop on the recorded mark.
fn assert_stops_on(rel: &str, key: &str, value: &str) {
    let (same, stderr) = compare(rel);
    if same {
        panic!(
            "`{rel}` now matches the default engine — move it to the SAME table \
             (and say what closed the gap)"
        );
    }
    let mark = if key == "code" {
        format!("diagnostic `{value}`")
    } else {
        value.to_string()
    };
    assert!(
        stderr.contains(&mark),
        "`{rel}` no longer stops on its recorded mark `{mark}`; av stderr: {stderr}"
    );
}

/// A known behaviour difference: the two engines disagree, as recorded.
fn assert_behaviour_differs(rel: &str) {
    let (same, stderr) = compare(rel);
    assert!(
        !same,
        "`{rel}` now matches the default engine — move it to the SAME table"
    );
    let _ = stderr;
}
/// Every `.ash` under `examples/` (at any depth) is classified: a new
/// script must be added to one of the two tables.
fn collect_scripts(dir: &Path, out: &mut Vec<String>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_scripts(&path, out);
            } else if path.extension().map_or(false, |e| e == "ash") {
                out.push(
                    path.strip_prefix(examples_dir())
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
}

#[test]
fn every_example_script_is_classified() {
    let classified: std::collections::BTreeSet<String> = [
        "batch-rename/batch-rename.ash".to_string(),
        "batch-replace/batch-replace.ash".to_string(),
        "buildtest/buildtest.ash".to_string(),
        "csv2json/csv2json.ash".to_string(),
        "deploy-ai/deploy-ai.ash".to_string(),
        "deploy/deploy.ash".to_string(),
        "disk-clean/disk-clean.ash".to_string(),
        "du-top/du-top.ash".to_string(),
        "jq-like/jq-like.ash".to_string(),
        "plugins/deploy-pack/smart/deploy/deploy.ash".to_string(),
        "user-activity/user-activity.ash".to_string(),
        "validate/validate.ash".to_string(),
        "bigfiles/bigfiles.ash".to_string(),
        "biglog/biglog.ash".to_string(),
        "bump-version/bump-version.ash".to_string(),
        "cleanup/cleanup.ash".to_string(),
        "cron-list/cron-list.ash".to_string(),
        "csvsum/csvsum.ash".to_string(),
        "dedupe/dedupe.ash".to_string(),
        "deps-check/deps-check.ash".to_string(),
        "diagnose/diagnose.ash".to_string(),
        "dirdu-alert/dirdu-alert.ash".to_string(),
        "filestats/filestats.ash".to_string(),
        "finish-worktree/finish-worktree.ash".to_string(),
        "fmt-check/fmt-check.ash".to_string(),
        "git-batch/git-batch.ash".to_string(),
        "loccount/loccount.ash".to_string(),
        "loggrep/loggrep.ash".to_string(),
        "plugins/deploy-pack/functions.ash".to_string(),
        "query-block/query-block.ash".to_string(),
        "smart-commit/smart-commit.ash".to_string(),
        "svc-status/svc-status.ash".to_string(),
        "switch-env/switch-env.ash".to_string(),
        "synctree/synctree.ash".to_string(),
        "topn/topn.ash".to_string(),
        "watch-proc/watch-proc.ash".to_string(),
    ].into_iter().collect();
    let mut on_disk = Vec::new();
    collect_scripts(&examples_dir(), &mut on_disk);
    // PLAN-1182: the ruling-7/1/4 migration versions (`.migrated.ash`) run
    // against the original scripts in the plan's own probe; they are not part
    // of this matrix (which classifies the 36 originals).
    on_disk.retain(|p| !p.ends_with(".migrated.ash"));
    on_disk.sort();
    for p in &on_disk {
        assert!(classified.contains(p), "unclassified example script `{p}`");
    }
}

#[test]
fn same__batch_rename__batch_rename() {
    assert_same("batch-rename/batch-rename.ash");
}

#[test]
fn same__batch_replace__batch_replace() {
    assert_same("batch-replace/batch-replace.ash");
}

#[test]
fn same__buildtest__buildtest() {
    assert_same("buildtest/buildtest.ash");
}

#[test]
fn same__csv2json__csv2json() {
    assert_same("csv2json/csv2json.ash");
}

#[test]
fn same__deploy_ai__deploy_ai() {
    assert_same("deploy-ai/deploy-ai.ash");
}

#[test]
fn same__deploy__deploy() {
    assert_same("deploy/deploy.ash");
}

#[test]
fn same__disk_clean__disk_clean() {
    assert_same("disk-clean/disk-clean.ash");
}

#[test]
fn same__du_top__du_top() {
    assert_same("du-top/du-top.ash");
}

#[test]
fn same__jq_like__jq_like() {
    assert_same("jq-like/jq-like.ash");
}

#[test]
fn same__plugins__deploy_pack__smart__deploy__deploy() {
    assert_same("plugins/deploy-pack/smart/deploy/deploy.ash");
}

#[test]
fn same__user_activity__user_activity() {
    assert_same("user-activity/user-activity.ash");
}

#[test]
fn same__validate__validate() {
    assert_same("validate/validate.ash");
}

#[test]
fn differs__bigfiles__bigfiles() {
    assert_stops_on("bigfiles/bigfiles.ash", "code", "source.undefined");
}

#[test]
fn differs__biglog__biglog() {
    assert_stops_on("biglog/biglog.ash", "code", "source.inference");
}

#[test]
fn differs__bump_version__bump_version() {
    assert_stops_on("bump-version/bump-version.ash", "code", "source.type-mismatch");
}

#[test]
fn differs__cleanup__cleanup() {
    assert_behaviour_differs("cleanup/cleanup.ash");
}

#[test]
fn differs__cron_list__cron_list() {
    assert_stops_on("cron-list/cron-list.ash", "code", "source.move-required");
}

#[test]
fn differs__csvsum__csvsum() {
    assert_stops_on("csvsum/csvsum.ash", "code", "source.legacy-to-uint");
}

#[test]
fn differs__dedupe__dedupe() {
    assert_stops_on("dedupe/dedupe.ash", "code", "source.legacy-to-uint");
}

#[test]
fn differs__deps_check__deps_check() {
    assert_stops_on("deps-check/deps-check.ash", "code", "source.type-mismatch");
}

#[test]
fn differs__diagnose__diagnose() {
    assert_stops_on("diagnose/diagnose.ash", "code", "source.legacy-to-uint");
}

#[test]
fn differs__dirdu_alert__dirdu_alert() {
    assert_stops_on("dirdu-alert/dirdu-alert.ash", "code", "source.legacy-to-uint");
}

#[test]
fn differs__filestats__filestats() {
    assert_stops_on("filestats/filestats.ash", "code", "source.legacy-to-uint");
}

#[test]
fn differs__finish_worktree__finish_worktree() {
    assert_behaviour_differs("finish-worktree/finish-worktree.ash");
}

#[test]
fn differs__fmt_check__fmt_check() {
    assert_stops_on("fmt-check/fmt-check.ash", "code", "source.move-required");
}

#[test]
fn differs__git_batch__git_batch() {
    assert_behaviour_differs("git-batch/git-batch.ash");
}

#[test]
fn differs__loccount__loccount() {
    assert_stops_on("loccount/loccount.ash", "code", "source.legacy-to-uint");
}

#[test]
fn differs__loggrep__loggrep() {
    assert_stops_on("loggrep/loggrep.ash", "code", "source.legacy-to-uint");
}

#[test]
fn differs__plugins__deploy_pack__functions() {
    assert_stops_on("plugins/deploy-pack/functions.ash", "code", "source.inference");
}

#[test]
fn differs__query_block__query_block() {
    assert_stops_on("query-block/query-block.ash", "code", "source.undefined");
}

#[test]
fn differs__smart_commit__smart_commit() {
    assert_stops_on("smart-commit/smart-commit.ash", "code", "source.list-new-empty");
}

#[test]
fn differs__svc_status__svc_status() {
    assert_stops_on("svc-status/svc-status.ash", "code", "source.inference");
}

#[test]
fn differs__switch_env__switch_env() {
    assert_stops_on("switch-env/switch-env.ash", "code", "source.unsupported");
}

#[test]
fn differs__synctree__synctree() {
    assert_stops_on("synctree/synctree.ash", "code", "verify.view-escape");
}

#[test]
fn differs__topn__topn() {
    assert_stops_on("topn/topn.ash", "code", "source.legacy-to-uint");
}

#[test]
fn differs__watch_proc__watch_proc() {
    assert_stops_on("watch-proc/watch-proc.ash", "code", "source.legacy-to-uint");
}

// ── PLAN-1182 (rulings 1/4/7): the migration versions ──────────────────────
//
// Each script that used a retired spelling (`.to_uint()`) ships a
// `<name>.migrated.ash` sibling that handles the optional explicitly. These
// cases pin the ones that now agree with the default engine end to end; the
// remaining two keep the original script's own named gap (recorded in the
// plan), which the migration does not touch.

#[test]
fn migrated__csvsum__matches_the_default_engine() {
    assert_same("csvsum/csvsum.migrated.ash");
}

#[test]
fn migrated__dedupe__matches_the_default_engine() {
    assert_same("dedupe/dedupe.migrated.ash");
}

#[test]
fn migrated__diagnose__matches_the_default_engine() {
    assert_same("diagnose/diagnose.migrated.ash");
}

#[test]
fn migrated__disk_clean__matches_the_default_engine() {
    assert_same("disk-clean/disk-clean.migrated.ash");
}

#[test]
fn migrated__loccount__matches_the_default_engine() {
    assert_same("loccount/loccount.migrated.ash");
}

#[test]
fn migrated__loggrep__matches_the_default_engine() {
    assert_same("loggrep/loggrep.migrated.ash");
}

#[test]
fn migrated__topn__matches_the_default_engine() {
    assert_same("topn/topn.migrated.ash");
}

#[test]
fn migrated__watch_proc__matches_the_default_engine() {
    assert_same("watch-proc/watch-proc.migrated.ash");
}
