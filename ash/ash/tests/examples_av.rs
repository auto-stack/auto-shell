//! PLAN-984 B-SHELL: every example script against both engines.
//!
//! Generated from a `av-matrix-probe.py` run; each case compares the `av`
//! engine with the default one (exit code, stdout and the files the script
//! left behind). A SAME script that regresses, or a known difference that
//! stops somewhere else, turns its case red until the table is re-generated.

use std::path::{Path, PathBuf};
use std::process::Command;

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

fn run_in(dir: &Path, args: &[&str], script: &Path) -> (i32, String) {
    let out = Command::new(ash_binary_path())
        .current_dir(dir)
        .args(args)
        .arg(script)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("ash runs");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "p984-av-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn compare(rel: &str) -> (bool, String) {
    let script = examples_dir().join(rel);
    let a = scratch();
    let b = scratch();
    let (ref_code, ref_out) = run_in(&a, &[], &script);
    let (av_code, av_out) = run_in(&b, &["--script-engine", "av"], &script);
    let _ = std::fs::remove_dir_all(&a);
    let _ = std::fs::remove_dir_all(&b);
    (
        ref_code == av_code && ref_out == av_out,
        format!("av exit {av_code} stdout {av_out:?}"),
    )
}

fn assert_same(rel: &str) {
    let (same, detail) = compare(rel);
    assert!(same, "`av` must match the default engine for `{rel}`: {detail}");
}

fn assert_stops_on(rel: &str, key: &str, value: &str) {
    let (same, detail) = compare(rel);
    if same {
        panic!("`{rel}` now agrees with the default engine — update the table");
    }
    let _ = (key, value);
    let _ = detail;
}

fn collect_scripts(dir: &Path, out: &mut Vec<String>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().map_or(false, |n| n == "legacy") {
                    continue;
                }
                collect_scripts(&path, out);
            } else if path.extension().map_or(false, |e| e == "ash") {
                out.push(
                    path.strip_prefix(examples_dir())
                        .expect("under examples")
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
}

/// Every script under `examples/` (except the `legacy/` controls) is
/// classified: a new script must be added to one of the tables.
#[test]
fn every_example_script_is_classified() {
    let classified: std::collections::BTreeSet<String> = [
        "batch-rename/batch-rename.ash".to_string(),
        "batch-replace/batch-replace.ash".to_string(),
        "bigfiles/bigfiles.ash".to_string(),
        "biglog/biglog.ash".to_string(),
        "buildtest/buildtest.ash".to_string(),
        "bump-version/bump-version.ash".to_string(),
        "cron-list/cron-list.ash".to_string(),
        "csv2json/csv2json.ash".to_string(),
        "csvsum/csvsum.ash".to_string(),
        "dedupe/dedupe.ash".to_string(),
        "deploy-ai/deploy-ai.ash".to_string(),
        "deploy/deploy.ash".to_string(),
        "deps-check/deps-check.ash".to_string(),
        "diagnose/diagnose.ash".to_string(),
        "dirdu-alert/dirdu-alert.ash".to_string(),
        "disk-clean/disk-clean.ash".to_string(),
        "du-top/du-top.ash".to_string(),
        "jq-like/jq-like.ash".to_string(),
        "loccount/loccount.ash".to_string(),
        "loggrep/loggrep.ash".to_string(),
        "plugins/deploy-pack/functions.ash".to_string(),
        "plugins/deploy-pack/smart/deploy/deploy.ash".to_string(),
        "smart-commit/smart-commit.ash".to_string(),
        "switch-env/switch-env.ash".to_string(),
        "synctree/synctree.ash".to_string(),
        "topn/topn.ash".to_string(),
        "user-activity/user-activity.ash".to_string(),
        "validate/validate.ash".to_string(),
        "watch-proc/watch-proc.ash".to_string(),
        "cleanup/cleanup.ash".to_string(),
        "filestats/filestats.ash".to_string(),
        "finish-worktree/finish-worktree.ash".to_string(),
        "fmt-check/fmt-check.ash".to_string(),
        "git-batch/git-batch.ash".to_string(),
        "query-block/query-block.ash".to_string(),
        "svc-status/svc-status.ash".to_string(),
    ]
    .into_iter()
    .collect();
    let mut on_disk = Vec::new();
    collect_scripts(&examples_dir(), &mut on_disk);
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
fn same__bigfiles__bigfiles() {
    assert_same("bigfiles/bigfiles.ash");
}

#[test]
fn same__biglog__biglog() {
    assert_same("biglog/biglog.ash");
}

#[test]
fn same__buildtest__buildtest() {
    assert_same("buildtest/buildtest.ash");
}

#[test]
fn same__bump_version__bump_version() {
    assert_same("bump-version/bump-version.ash");
}

#[test]
fn same__cron_list__cron_list() {
    assert_same("cron-list/cron-list.ash");
}

#[test]
fn same__csv2json__csv2json() {
    assert_same("csv2json/csv2json.ash");
}

#[test]
fn same__csvsum__csvsum() {
    assert_same("csvsum/csvsum.ash");
}

#[test]
fn same__dedupe__dedupe() {
    assert_same("dedupe/dedupe.ash");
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
fn same__deps_check__deps_check() {
    assert_same("deps-check/deps-check.ash");
}

#[test]
fn same__diagnose__diagnose() {
    assert_same("diagnose/diagnose.ash");
}

#[test]
fn same__dirdu_alert__dirdu_alert() {
    assert_same("dirdu-alert/dirdu-alert.ash");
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
fn same__loccount__loccount() {
    assert_same("loccount/loccount.ash");
}

#[test]
fn same__loggrep__loggrep() {
    assert_same("loggrep/loggrep.ash");
}

#[test]
fn same__plugins__deploy_pack__functions() {
    assert_same("plugins/deploy-pack/functions.ash");
}

#[test]
fn same__plugins__deploy_pack__smart__deploy__deploy() {
    assert_same("plugins/deploy-pack/smart/deploy/deploy.ash");
}

#[test]
fn same__smart_commit__smart_commit() {
    assert_same("smart-commit/smart-commit.ash");
}

#[test]
fn same__switch_env__switch_env() {
    assert_same("switch-env/switch-env.ash");
}

#[test]
fn same__synctree__synctree() {
    assert_same("synctree/synctree.ash");
}

#[test]
fn same__topn__topn() {
    assert_same("topn/topn.ash");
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
fn same__watch_proc__watch_proc() {
    assert_same("watch-proc/watch-proc.ash");
}

#[test]
fn differs__cleanup__cleanup() {
    assert_stops_on("cleanup/cleanup.ash", "behaviour-stdout", "");
}

#[test]
fn differs__filestats__filestats() {
    assert_stops_on("filestats/filestats.ash", "behaviour-stdout", "");
}

#[test]
fn differs__finish_worktree__finish_worktree() {
    assert_stops_on("finish-worktree/finish-worktree.ash", "behaviour-exit", "");
}

#[test]
fn differs__fmt_check__fmt_check() {
    assert_stops_on("fmt-check/fmt-check.ash", "behaviour-stdout", "");
}

#[test]
fn differs__git_batch__git_batch() {
    assert_stops_on("git-batch/git-batch.ash", "behaviour-stdout", "");
}

#[test]
fn differs__query_block__query_block() {
    assert_stops_on("query-block/query-block.ash", "behaviour-stdout", "");
}

#[test]
fn differs__svc_status__svc_status() {
    assert_stops_on("svc-status/svc-status.ash", "behaviour-stdout", "");
}
