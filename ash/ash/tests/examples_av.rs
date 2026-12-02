//! PLAN-984 B-SHELL: every example script against both engines.
//!
//! Each case names the two engines explicitly — `--script-engine autovm` (the
//! current default) and `--script-engine av` (the candidate) — so the table
//! keeps its meaning after the default switches (PLAN-986). Nothing here
//! reads the default engine.
//!
//! Three kinds of contract, one #[test] per script:
//!
//! * `same__*` — strict: exit code, stdout, stderr (scratch paths masked)
//!   and the files the script left behind, contents included.
//! * `blank_lines__*` — the execution-model difference the plan registered:
//!   `av` runs the whole script as one program, so a `print("")` can land
//!   before or after what a child process wrote. Exit, the non-blank lines in
//!   order, stderr and the files on disk must still agree; only the position
//!   of blank lines may differ.
//! * `contract__*` — scripts whose fixture makes the engines differ in a
//!   named way (a missing program that only `av` treats as fatal, a method
//!   only one engine implements, the order in which a map yields its keys).
//!   Each engine's behaviour is asserted on its own terms.
//!
//! Fixtures live in a fresh scratch directory per run (same content for both
//! engines), never in the repository.

// Test names carry the contract kind (`same__`, `blank_lines__`, `contract__`).
#![allow(non_snake_case)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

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

const ENGINES: [&str; 2] = ["autovm", "av"];

/// What one run left: the process's result and the scratch directory's
/// contents (relative path → bytes).
#[derive(Debug)]
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
    files: BTreeMap<String, Vec<u8>>,
}

/// A scratch directory that removes itself when dropped. Two engines never
/// share one: a script may write, and the comparison needs the same starting
/// state on both sides.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("p984-av-{}-{tag}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        Scratch { dir }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.path(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixture parent");
        }
        std::fs::write(&path, contents).expect("fixture file");
    }

    fn write_bytes(&self, rel: &str, contents: Vec<u8>) {
        let path = self.path(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixture parent");
        }
        std::fs::write(&path, contents).expect("fixture file");
    }

    fn snapshot(&self) -> BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                // `.git` internals: timestamps and pack files differ run to
                // run; the tests that care query git instead.
                if path.file_name().map_or(false, |n| n == ".git") {
                    continue;
                }
                if path.is_dir() {
                    walk(root, &path, out);
                } else if let Ok(bytes) = std::fs::read(&path) {
                    out.insert(
                        path.strip_prefix(root)
                            .expect("under scratch")
                            .to_string_lossy()
                            .replace('\\', "/"),
                        bytes,
                    );
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.dir, &self.dir, &mut out);
        out
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn run(engine: &str, cwd: &Path, script: &Path, args: &[&str], stdin: &[u8]) -> Run {
    let out = Command::new(ash_binary_path())
        .arg("--script-engine")
        .arg(engine)
        .arg(script)
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "ash-test")
        .env("GIT_AUTHOR_EMAIL", "ash-test@example.invalid")
        .env("GIT_COMMITTER_NAME", "ash-test")
        .env("GIT_COMMITTER_EMAIL", "ash-test@example.invalid")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            // The child's stdin is closed after `stdin` so a script that
            // reads a confirmation sees end of input, never a blocked pipe.
            if let Some(mut pipe) = child.stdin.take() {
                let _ = pipe.write_all(stdin);
            }
            child.wait_with_output()
        })
        .expect("ash runs");
    // The scratch path is part of some diagnostics (cargo's "could not find
    // `Cargo.toml`"); it differs per run by construction, so it is masked.
    let shown = cwd.display().to_string();
    let doubled = shown.replace('\\', "\\\\");
    let mask = |s: String| s.replace(&doubled, "<DIR>").replace(&shown, "<DIR>");
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: mask(String::from_utf8_lossy(&out.stderr).into_owned()),
        files: BTreeMap::new(),
    }
}

/// Run `rel` under `examples/` on one engine in a scratch directory built by
/// `fixture`, and record what it left behind.
fn run_example(engine: &str, rel: &str, fixture: &dyn Fn(&Scratch)) -> Run {
    run_example_with(engine, rel, &[], &fixture)
}

fn run_example_with(engine: &str, rel: &str, args: &[&str], fixture: &dyn Fn(&Scratch)) -> Run {
    let scratch = Scratch::new("run");
    fixture(&scratch);
    let mut run = run(engine, &scratch.dir, &examples_dir().join(rel), args, &[]);
    run.files = scratch.snapshot();
    run
}

fn assert_same_run(rel: &str, what: &str, a: &Run, b: &Run) {
    assert_eq!(
        a.code, b.code,
        "`{rel}` ({what}): exit code differs\nautovm: {a:?}\nav: {b:?}"
    );
    assert_eq!(
        a.stdout, b.stdout,
        "`{rel}` ({what}): stdout differs\nautovm: {a:?}\nav: {b:?}"
    );
    assert_eq!(
        a.stderr, b.stderr,
        "`{rel}` ({what}): stderr differs\nautovm: {a:?}\nav: {b:?}"
    );
    assert_eq!(
        a.files, b.files,
        "`{rel}` ({what}): files left behind differ\nautovm: {a:?}\nav: {b:?}"
    );
}

/// Exit, stderr and the files on disk; stdout is compared by the caller.
fn assert_same_except_stdout(rel: &str, a: &Run, b: &Run) {
    assert_eq!(a.code, b.code, "`{rel}`: exit code differs\n{a:?}\n{b:?}");
    assert_eq!(a.stderr, b.stderr, "`{rel}`: stderr differs\n{a:?}\n{b:?}");
    assert_eq!(
        a.files, b.files,
        "`{rel}`: files left behind differ\n{a:?}\n{b:?}"
    );
}

fn non_blank(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

/// Strict: both engines, empty scratch directory.
fn assert_same(rel: &str) {
    let a = run_example("autovm", rel, &|_| {});
    let b = run_example("av", rel, &|_| {});
    assert_same_run(rel, "empty dir", &a, &b);
}

/// Strict on everything but the position of blank lines.
fn assert_same_modulo_blank_lines(rel: &str, what: &str) {
    let a = run_example("autovm", rel, &|_| {});
    let b = run_example("av", rel, &|_| {});
    assert_eq!(
        a.code, b.code,
        "`{rel}` ({what}): exit code differs\nautovm: {a:?}\nav: {b:?}"
    );
    assert_eq!(
        non_blank(&a.stdout),
        non_blank(&b.stdout),
        "`{rel}` ({what}): non-blank stdout lines differ\nautovm: {a:?}\nav: {b:?}"
    );
    assert_eq!(
        a.stderr, b.stderr,
        "`{rel}` ({what}): stderr differs\nautovm: {a:?}\nav: {b:?}"
    );
    assert_eq!(
        a.files, b.files,
        "`{rel}` ({what}): files left behind differ\nautovm: {a:?}\nav: {b:?}"
    );
}

/// `ESC [ … letter` sequences removed; the styled text itself is kept.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for ch in chars.by_ref() {
                if ch.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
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

const SAME: [&str; 25] = [
    "batch-rename/batch-rename.ash",
    "csv2json/csv2json.ash",
    "batch-replace/batch-replace.ash",
    "bigfiles/bigfiles.ash",
    "biglog/biglog.ash",
    "buildtest/buildtest.ash",
    "bump-version/bump-version.ash",
    "cron-list/cron-list.ash",
    "dedupe/dedupe.ash",
    "deploy-ai/deploy-ai.ash",
    "deploy/deploy.ash",
    "deps-check/deps-check.ash",
    "dirdu-alert/dirdu-alert.ash",
    "disk-clean/disk-clean.ash",
    "du-top/du-top.ash",
    "jq-like/jq-like.ash",
    "loggrep/loggrep.ash",
    "plugins/deploy-pack/functions.ash",
    "plugins/deploy-pack/smart/deploy/deploy.ash",
    "smart-commit/smart-commit.ash",
    "switch-env/switch-env.ash",
    "synctree/synctree.ash",
    "user-activity/user-activity.ash",
    "validate/validate.ash",
    "watch-proc/watch-proc.ash",
];

/// Compared strictly in an empty directory, and again with data under
/// `contract__*` (the aggregation scripts parse numbers differently).
const SAME_EMPTY_DIR: [&str; 4] = [
    "csvsum/csvsum.ash",
    "diagnose/diagnose.ash",
    "loccount/loccount.ash",
    "topn/topn.ash",
];

/// Only the position of blank lines may differ.
const BLANK_LINES: [&str; 5] = [
    "cleanup/cleanup.ash",
    "filestats/filestats.ash",
    "fmt-check/fmt-check.ash",
    "git-batch/git-batch.ash",
    "query-block/query-block.ash",
];

/// Every script under `examples/` (except the `legacy/` controls) is
/// classified: a new script must be added to one of the tables.
#[test]
fn every_example_script_is_classified() {
    let classified: std::collections::BTreeSet<String> = SAME
        .iter()
        .chain(SAME_EMPTY_DIR.iter())
        .chain(BLANK_LINES.iter())
        .chain(
            [
                "finish-worktree/finish-worktree.ash",
                "svc-status/svc-status.ash",
            ]
            .iter(),
        )
        .map(|s| s.to_string())
        .collect();
    let mut on_disk = Vec::new();
    collect_scripts(&examples_dir(), &mut on_disk);
    on_disk.sort();
    for p in &on_disk {
        assert!(classified.contains(p), "unclassified example script `{p}`");
    }
    for p in &classified {
        assert!(
            on_disk.contains(p),
            "classified script `{p}` is not on disk"
        );
    }
}

#[test]
fn same__batch_rename() {
    assert_same("batch-rename/batch-rename.ash");
}

#[test]
fn same__batch_replace() {
    assert_same("batch-replace/batch-replace.ash");
}

#[test]
fn same__bigfiles() {
    assert_same("bigfiles/bigfiles.ash");
}

#[test]
fn same__biglog() {
    assert_same("biglog/biglog.ash");
}

#[test]
fn same__buildtest() {
    assert_same("buildtest/buildtest.ash");
}

#[test]
fn same__bump_version() {
    assert_same("bump-version/bump-version.ash");
}

#[test]
fn same__cron_list() {
    assert_same("cron-list/cron-list.ash");
}

#[test]
fn same__csv2json() {
    assert_same("csv2json/csv2json.ash");
}

#[test]
fn same__dedupe() {
    assert_same("dedupe/dedupe.ash");
}

#[test]
fn same__deploy_ai() {
    assert_same("deploy-ai/deploy-ai.ash");
}

#[test]
fn same__deploy() {
    assert_same("deploy/deploy.ash");
}

#[test]
fn same__deps_check() {
    assert_same("deps-check/deps-check.ash");
}

#[test]
fn same__dirdu_alert() {
    assert_same("dirdu-alert/dirdu-alert.ash");
}

#[test]
fn same__disk_clean() {
    assert_same("disk-clean/disk-clean.ash");
}

#[test]
fn same__du_top() {
    assert_same("du-top/du-top.ash");
}

#[test]
fn same__jq_like() {
    assert_same("jq-like/jq-like.ash");
}

#[test]
fn same__loggrep() {
    assert_same("loggrep/loggrep.ash");
}

#[test]
fn same__plugins_deploy_pack_functions() {
    assert_same("plugins/deploy-pack/functions.ash");
}

#[test]
fn same__plugins_deploy_pack_smart_deploy() {
    assert_same("plugins/deploy-pack/smart/deploy/deploy.ash");
}

#[test]
fn same__smart_commit() {
    assert_same("smart-commit/smart-commit.ash");
}

#[test]
fn same__switch_env() {
    assert_same("switch-env/switch-env.ash");
}

#[test]
fn same__synctree() {
    assert_same("synctree/synctree.ash");
}

#[test]
fn same__user_activity() {
    assert_same("user-activity/user-activity.ash");
}

#[test]
fn same__validate() {
    assert_same("validate/validate.ash");
}

#[test]
fn same__watch_proc() {
    assert_same("watch-proc/watch-proc.ash");
}

#[test]
fn same__csvsum_empty_dir() {
    assert_same("csvsum/csvsum.ash");
}

#[test]
fn same__diagnose_empty_dir() {
    assert_same("diagnose/diagnose.ash");
}

#[test]
fn same__loccount_empty_dir() {
    assert_same("loccount/loccount.ash");
}

#[test]
fn same__topn_empty_dir() {
    assert_same("topn/topn.ash");
}

#[test]
fn blank_lines__cleanup() {
    assert_same_modulo_blank_lines("cleanup/cleanup.ash", "nothing to clean");
}

#[test]
fn blank_lines__filestats() {
    assert_same_modulo_blank_lines("filestats/filestats.ash", "empty dir");
}

#[test]
fn blank_lines__fmt_check() {
    assert_same_modulo_blank_lines("fmt-check/fmt-check.ash", "no .rs files");
}

#[test]
fn blank_lines__git_batch() {
    assert_same_modulo_blank_lines("git-batch/git-batch.ash", "no repositories");
}

#[test]
fn blank_lines__query_block() {
    assert_same_modulo_blank_lines("query-block/query-block.ash", "empty dir");
}

// ---------------------------------------------------------------------------
// Populated fixtures
// ---------------------------------------------------------------------------

/// `read` is not a program on this platform. Both engines hand the line to
/// PowerShell, which does not know `read` either; the default engine then
/// goes on with a status (the script reaches "已取消" and exits 0), while
/// `av` treats the failed command as the end of the script (exit 1). Nothing
/// is deleted either way, and the files are byte-identical afterwards.
#[test]
fn contract__cleanup_declines_without_a_confirmation_on_both_engines() {
    fn fixture(s: &Scratch) {
        s.write("junk.tmp", "junk");
        s.write("old.bak", "old");
        s.write("keep.txt", "keep");
    }
    let expected_files: BTreeMap<String, Vec<u8>> = [
        ("junk.tmp".to_string(), b"junk".to_vec()),
        ("keep.txt".to_string(), b"keep".to_vec()),
        ("old.bak".to_string(), b"old".to_vec()),
    ]
    .into_iter()
    .collect();
    for engine in ENGINES {
        let run = run_example(engine, "cleanup/cleanup.ash", &fixture);
        let lines = non_blank(&run.stdout);
        // The script's own lines, in script order. What the `find` child
        // wrote (the two `./…` paths) moves relative to them.
        let own: Vec<&str> = lines
            .iter()
            .map(String::as_str)
            .filter(|l| {
                l.starts_with("扫描 ")
                    || l.starts_with("找到 ")
                    || l.contains("确认删除")
                    || *l == "已取消"
            })
            .collect();
        let mut expected_own = vec![
            "扫描 . 下的临时文件...",
            "找到 2 个临时文件:",
            "确认删除以上文件? (y/n)",
        ];
        if engine == "autovm" {
            expected_own.push("已取消");
        }
        assert_eq!(
            own, expected_own,
            "`cleanup` ({engine}): the script's own lines, in order"
        );
        for path in ["./junk.tmp", "./old.bak"] {
            // The script's own listing is indented; what the `find` child
            // let through is not.
            assert_eq!(
                lines
                    .iter()
                    .filter(|l| l.as_str() == format!("  {path}"))
                    .count(),
                1,
                "`cleanup` ({engine}): {path} listed by the script exactly once, got {lines:?}"
            );
        }
        assert!(
            !run.stdout.contains("已删除"),
            "`cleanup` ({engine}): nothing was confirmed, nothing may be deleted"
        );
        // PowerShell's complaint about `read` reaches stderr on both engines.
        assert!(
            run.stderr.contains("read"),
            "`cleanup` ({engine}): the shell's reason for `read` is passed through: {:?}",
            run.stderr
        );
        assert_eq!(
            run.files, expected_files,
            "`cleanup` ({engine}): files on disk"
        );
        let expected_code = if engine == "av" { 1 } else { 0 };
        assert_eq!(run.code, expected_code, "`cleanup` ({engine}): {run:?}");
    }
}

/// The frame (title, two rules, total) is printed in script order on both
/// engines; only the listing the `ls` child wrote moves.
#[test]
fn contract__filestats_counts_each_extension_once_per_file() {
    fn fixture(s: &Scratch) {
        for name in ["a.rs", "b.rs", "c.txt", "d.md", "noext"] {
            s.write(name, "x\n");
        }
    }
    let av = run_example("av", "filestats/filestats.ash", &fixture);
    assert_eq!(av.code, 0, "{av:?}");
    assert!(av.stderr.is_empty(), "`filestats` (av): {av:?}");
    let expected: BTreeMap<String, Vec<u8>> = ["a.rs", "b.rs", "c.txt", "d.md", "noext"]
        .iter()
        .map(|name| (name.to_string(), b"x\n".to_vec()))
        .collect();
    assert_eq!(
        av.files, expected,
        "`filestats` (av): the listing is not changed"
    );
    for line in [
        "  .rs: 2 个",
        "  .txt: 1 个",
        "  .md: 1 个",
        "  .无扩展名: 1 个",
    ] {
        assert_eq!(
            non_blank(&av.stdout)
                .iter()
                .filter(|l| l.as_str() == line)
                .count(),
            1,
            "`filestats` (av): {line:?} exactly once, got {:?}",
            av.stdout
        );
    }
    // The default engine has no `parse_u64`: its `parse_int` helper reads 0
    // for every count, so each extension shows 1 and the total 0.
    // Registered as D-984-01 (PLAN-984), not a property of the script.
    let autovm = run_example("autovm", "filestats/filestats.ash", &fixture);
    assert_eq!(autovm.code, 0, "{autovm:?}");
    assert!(autovm.stderr.is_empty(), "`filestats` (autovm): {autovm:?}");
    assert_eq!(autovm.files, av.files, "`filestats`: files on disk");
    for line in [
        "  .rs: 1 个",
        "  .txt: 1 个",
        "  .md: 1 个",
        "  .无扩展名: 1 个",
        "总计: 0 个文件",
    ] {
        assert!(
            non_blank(&autovm.stdout).contains(&line.to_string()),
            "`filestats` (autovm) changed — update the note on D-984-01: {:?}",
            autovm.stdout
        );
    }
    for (run, total) in [(&av, "总计: 5 个文件"), (&autovm, "总计: 0 个文件")] {
        let frame: Vec<String> = non_blank(&run.stdout)
            .into_iter()
            .filter(|l| l.starts_with("统计 ") || l.starts_with("---") || l.starts_with("总计"))
            .collect();
        assert_eq!(
            frame,
            [
                "统计 . 的文件类型分布:",
                "-----------------------------------",
                "-----------------------------------",
                total
            ],
            "filestats: the frame is printed in script order"
        );
    }
}

/// `fmt-check` pipes `find … 2>/dev/null | sort || true`; on ash that chain
/// yields nothing, so the script reports "没有找到 .rs 文件" although the
/// fixture has two — on BOTH engines. Registered as D-984-02 (PLAN-984).
#[test]
fn contract__fmt_check_finds_no_file_on_either_engine() {
    fn fixture(s: &Scratch) {
        s.write("src/good.rs", "fn main() {}\n");
        s.write("src/bad.rs", "fn main() {}\n    println!(  1 );\n");
    }
    let a = run_example("autovm", "fmt-check/fmt-check.ash", &fixture);
    let b = run_example("av", "fmt-check/fmt-check.ash", &fixture);
    assert_same_except_stdout("fmt-check/fmt-check.ash", &a, &b);
    assert_eq!(a.code, 0, "{a:?}");
    assert_eq!(
        non_blank(&a.stdout),
        non_blank(&b.stdout),
        "`fmt-check`: non-blank stdout lines"
    );
    assert_eq!(
        non_blank(&a.stdout),
        ["=== 格式化检查: src 下的 .rs 文件 ===", "没有找到 .rs 文件"],
        "`fmt-check`: the message changed — update the note on D-984-02"
    );
}

/// The script discovers repositories with `find <parent> -maxdepth 2 -name
/// .git -type d`. ash's `find` returns nothing for `-name ".git"` (the same
/// query with an ordinary directory name lists it), so the script reports no
/// repositories and exits 1 on BOTH engines — the behaviour is the script's
/// on ash today, not a difference between the engines. Registered as
/// D-984-02 (PLAN-984).
#[test]
fn contract__git_batch_finds_no_repository_on_either_engine() {
    fn fixture(s: &Scratch) {
        for (name, dirty) in [("alpha", false), ("beta", true)] {
            let repo = s.path(name);
            std::fs::create_dir_all(&repo).expect("repo dir");
            git(&repo, &["init", "-q", "-b", "main"]);
            git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
            if dirty {
                std::fs::write(repo.join("w.txt"), "wip\n").expect("dirty file");
            }
        }
    }
    let a = run_example("autovm", "git-batch/git-batch.ash", &fixture);
    let b = run_example("av", "git-batch/git-batch.ash", &fixture);
    assert_same_except_stdout("git-batch/git-batch.ash", &a, &b);
    assert_eq!(
        non_blank(&a.stdout),
        non_blank(&b.stdout),
        "git-batch: non-blank lines"
    );
    assert_eq!(b.code, 1, "`git-batch` (av): {b:?}");
    assert!(
        non_blank(&b.stdout).contains(&"没有找到 git 仓库(在 . 下)".to_string()),
        "`git-batch` (av): the message changed — update the note on D-984-02: {:?}",
        b.stdout
    );
}

/// A statement-position block prints its table on the default engine and
/// plain lines on `av`; the captured block yields the same `total` row. The
/// directory names share no letters with the total line, so a missing
/// directory cannot hide behind another line.
#[test]
fn contract__query_block_lists_directories_and_captures_total() {
    fn fixture(s: &Scratch) {
        s.write_bytes("alpha/f.bin", vec![0; 4096]);
        s.write_bytes("bravo/f.bin", vec![0; 4096]);
    }
    let mut files = BTreeMap::new();
    files.insert("alpha/f.bin".to_string(), vec![0u8; 4096]);
    files.insert("bravo/f.bin".to_string(), vec![0u8; 4096]);
    for engine in ENGINES {
        let run = run_example(engine, "query-block/query-block.ash", &fixture);
        assert_eq!(run.code, 0, "`query-block` ({engine}): {run:?}");
        assert!(run.stderr.is_empty(), "`query-block` ({engine}): {run:?}");
        assert_eq!(run.files, files, "`query-block` ({engine}): files on disk");
        // The last line is the script's own; what precedes it is the listing.
        let lines: Vec<&str> = run.stdout.lines().collect();
        let (last, listing) = lines.split_last().expect("some output");
        assert_eq!(
            *last, "total bytes under .: 8192",
            "`query-block` ({engine}): {run:?}"
        );
        // The default engine draws the listing as an ANSI box table with a
        // style run around every letter; `av` prints plain lines.
        let shown = strip_ansi(&listing.concat()).to_ascii_lowercase();
        for name in ["alpha", "bravo"] {
            assert_eq!(
                shown.matches(name).count(),
                1,
                "`query-block` ({engine}): directory {name:?} listed exactly once, got {shown:?}"
            );
        }
        // The table's column title is printed once, by whichever renderer.
        assert_eq!(
            shown.matches("name").count(),
            1,
            "`query-block` ({engine}): {:?}",
            run.stdout
        );
    }
}

/// Two errors of one category: the second one takes the branch that reads the
/// stored count back and adds to it (the `get_str` an unguarded read of which
/// raised KeyError on `av`). `av` counts 2; the default engine's count stays
/// 1 because it reads every stored number as 0 (D-984-01).
#[test]
fn contract__diagnose_counts_a_category_with_data() {
    fn fixture(s: &Scratch) {
        s.write(
            "app.log",
            "2026-01-01 ERROR disk full\n2026-01-01 INFO ok\n2026-01-02 ERROR disk full\n",
        );
    }
    let a = run_example_with("autovm", "diagnose/diagnose.ash", &["app.log"], &fixture);
    let b = run_example_with("av", "diagnose/diagnose.ash", &["app.log"], &fixture);
    assert_eq!(a.code, 0, "{a:?}");
    assert_eq!(b.code, 0, "{b:?}");
    assert!(a.stderr.is_empty() && b.stderr.is_empty(), "{a:?}\n{b:?}");
    // Everything but the count is the same on both engines.
    let strip_count = |run: &Run| -> Vec<String> {
        non_blank(&run.stdout)
            .into_iter()
            .map(|l| {
                if l.starts_with("UNKNOWN | ") {
                    "UNKNOWN | <n>".to_string()
                } else {
                    l
                }
            })
            .collect::<Vec<_>>()
    };
    let (mut la, mut lb) = (strip_count(&a), strip_count(&b));
    la.sort();
    lb.sort();
    assert_eq!(la, lb, "diagnose: stdout lines differ\n{a:?}\n{b:?}");
    let tip = "    | 需人工排查(后续 AI 自动分析)";
    assert!(
        non_blank(&b.stdout).contains(&format!("UNKNOWN | 2{tip}")),
        "`diagnose` (av): {b:?}"
    );
    assert!(
        non_blank(&a.stdout).contains(&format!("UNKNOWN | 1{tip}")),
        "`diagnose` (autovm) changed — update the note on D-984-01: {a:?}"
    );
}

#[test]
fn contract__csvsum_sums_each_group_on_av() {
    fn fixture(s: &Scratch) {
        s.write("sales.csv", "region,amount\nwest,10\neast,5\nwest,7\n");
    }
    let run = run_example_with(
        "av",
        "csvsum/csvsum.ash",
        &["sales.csv", "region", "amount"],
        &fixture,
    );
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.stderr.is_empty(), "`csvsum` (av): {run:?}");
    assert_eq!(
        run.files.get("sales.csv"),
        Some(&b"region,amount\nwest,10\neast,5\nwest,7\n".to_vec()),
        "`csvsum` (av): the input is not changed"
    );
    assert_eq!(run.files.len(), 1, "`csvsum` (av): nothing else is written");
    for line in ["west | 17 | 2", "east | 5 | 1", "✓ 汇总完成"] {
        assert!(
            non_blank(&run.stdout).contains(&line.to_string()),
            "`csvsum` (av): missing {line:?} in {:?}",
            run.stdout
        );
    }
}

// ---------------------------------------------------------------------------
// finish-worktree: every step checks its own result
// ---------------------------------------------------------------------------

const FINISH: &str = "> staging all changes...\n> committing...\n";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "ash-test")
        .env("GIT_AUTHOR_EMAIL", "ash-test@example.invalid")
        .env("GIT_COMMITTER_NAME", "ash-test")
        .env("GIT_COMMITTER_EMAIL", "ash-test@example.invalid")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} in {} failed: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit_count(dir: &Path) -> usize {
    let out = Command::new("git")
        .args(["log", "--oneline"])
        .current_dir(dir)
        .output()
        .expect("git log");
    String::from_utf8_lossy(&out.stdout).lines().count()
}

/// The lines the script itself prints. `system()` does not capture a single
/// external command's stdout on either engine, so git's own report ("[main
/// 4e30be4] second", "nothing to commit, ...") reaches the console between
/// the script's lines; it is not the script's contract and is left out.
fn script_lines(stdout: &str) -> String {
    let mut owned = stdout
        .lines()
        .filter(|l| l.starts_with("> ") || l.starts_with("git ") || l.starts_with("done."))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    owned.push(String::new());
    owned.join(
        "
",
    )
}

fn run_finish(engine: &str, cwd: &Path) -> Run {
    run(
        engine,
        cwd,
        &examples_dir().join("finish-worktree/finish-worktree.ash"),
        &["second"],
        &[],
    )
}

/// Not a repository: the first step fails, the script stops there.
#[test]
fn contract__finish_worktree_stops_when_add_fails() {
    for engine in ENGINES {
        let scratch = Scratch::new("fw-add");
        let work = scratch.path("work");
        std::fs::create_dir_all(&work).expect("work dir");
        let run = run_finish(engine, &work);
        assert_eq!(run.code, 1, "`finish-worktree` ({engine}): {run:?}");
        assert_eq!(
            script_lines(&run.stdout),
            "> staging all changes...\ngit add failed\n",
            "`finish-worktree` ({engine}): later steps must not run"
        );
        assert!(
            run.stderr.contains("not a git repository"),
            "`finish-worktree` ({engine}): git's own reason is passed through: {:?}",
            run.stderr
        );
    }
}

/// A clean repository: `git add` succeeds, `git commit` has nothing to
/// commit, the script stops before pushing.
#[test]
fn contract__finish_worktree_stops_when_commit_fails() {
    for engine in ENGINES {
        let scratch = Scratch::new("fw-commit");
        let repo = scratch.path("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "first\n").expect("file");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);

        let run = run_finish(engine, &repo);
        assert_eq!(run.code, 1, "`finish-worktree` ({engine}): {run:?}");
        assert_eq!(
            script_lines(&run.stdout),
            format!("{FINISH}git commit failed\n"),
            "`finish-worktree` ({engine}): the push step must not run"
        );
        // git's "nothing to commit" is on stdout on the default engine
        // (it runs the command a second time through PowerShell).
        assert!(
            run.stdout.contains("nothing to commit") || run.stderr.contains("nothing to commit"),
            "`finish-worktree` ({engine}): git's own reason must be visible: {run:?}"
        );
        assert_eq!(
            commit_count(&repo),
            1,
            "`finish-worktree` ({engine}): no commit may land"
        );
    }
}

/// An uncommitted change and no remote: the commit lands, the push fails,
/// the script reports the push and exits non-zero.
#[test]
fn contract__finish_worktree_stops_when_push_fails() {
    for engine in ENGINES {
        let scratch = Scratch::new("fw-push");
        let repo = scratch.path("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "first\n").expect("file");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        std::fs::write(repo.join("b.txt"), "second\n").expect("change");

        let run = run_finish(engine, &repo);
        assert_eq!(run.code, 1, "`finish-worktree` ({engine}): {run:?}");
        assert_eq!(
            script_lines(&run.stdout),
            format!("{FINISH}> pushing...\ngit push failed\n"),
            "`finish-worktree` ({engine})"
        );
        assert!(
            run.stderr.contains("No configured push destination"),
            "`finish-worktree` ({engine}): git's own reason is passed through: {:?}",
            run.stderr
        );
        assert_eq!(
            commit_count(&repo),
            2,
            "`finish-worktree` ({engine}): the commit landed before the push"
        );
        let head = Command::new("git")
            .args(["log", "-1", "--format=%s"])
            .current_dir(&repo)
            .output()
            .expect("git log");
        assert_eq!(
            String::from_utf8_lossy(&head.stdout).trim(),
            "second",
            "`finish-worktree` ({engine}): the message argument reaches git"
        );
    }
}

/// A repository with a remote: every step succeeds and only then is `done.`
/// printed; the remote holds the commit, under the message given — spaces
/// included, as in the README's example.
#[test]
fn contract__finish_worktree_prints_done_only_when_every_step_succeeds() {
    let message = "fix: handle empty input";
    for engine in ENGINES {
        let scratch = Scratch::new("fw-ok");
        let remote = scratch.path("remote.git");
        git(
            &scratch.dir,
            &["init", "-q", "--bare", "-b", "main", "remote.git"],
        );
        let repo = scratch.path("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "first\n").expect("file");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                remote.to_str().expect("utf-8 path"),
            ],
        );
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        // A bare `git push` needs to know where to go without an upstream
        // re-check; `current` pushes the branch to its own name.
        git(&repo, &["config", "push.default", "current"]);
        std::fs::write(repo.join("b.txt"), "second\n").expect("change");

        let run = run(
            engine,
            &repo,
            &examples_dir().join("finish-worktree/finish-worktree.ash"),
            &[message],
            &[],
        );
        assert_eq!(run.code, 0, "`finish-worktree` ({engine}): {run:?}");
        assert_eq!(
            script_lines(&run.stdout),
            format!("{FINISH}> pushing...\ndone.\n"),
            "`finish-worktree` ({engine})"
        );
        assert_eq!(
            commit_count(&remote),
            2,
            "`finish-worktree` ({engine}): the remote holds the pushed commit"
        );
        let head = Command::new("git")
            .args(["log", "-1", "--format=%s"])
            .current_dir(&remote)
            .output()
            .expect("git log");
        assert_eq!(
            String::from_utf8_lossy(&head.stdout).trim(),
            message,
            "`finish-worktree` ({engine}): the message reaches git whole"
        );
    }
}

// ---------------------------------------------------------------------------
// svc-status: controlled responses, report order free
// ---------------------------------------------------------------------------

struct Server {
    _listener: TcpListener,
    port: u16,
}

impl Server {
    /// Answers every request with `status`.
    fn up(status: &'static str) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        // The guard keeps the port reserved for the test's lifetime; the
        // thread owns its own handle and answers until the process ends.
        let kept = listener.try_clone().expect("clone listener");
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut scratch = [0u8; 1024];
                let _ = stream.read(&mut scratch);
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    )
                    .as_bytes(),
                );
                let _ = stream.flush();
            }
        });
        Server {
            _listener: kept,
            port,
        }
    }

    /// Accepts the connection and hangs up without a word: curl reports 000.
    fn down() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        // The guard keeps the port reserved for the test's lifetime; the
        // thread owns its own handle and answers until the process ends.
        let kept = listener.try_clone().expect("clone listener");
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                drop(stream);
            }
        });
        Server {
            _listener: kept,
            port,
        }
    }
}

/// One probe run. `args` is the script's whole command line (`[]` = the
/// built-in table). Returns the exit code and the non-blank stdout lines,
/// split where they stand: the service reports must form one unbroken block
/// between the title and the summary, in whatever order.
fn svc_status(engine: &str, args: &[&str]) -> (i32, Vec<String>, Vec<String>) {
    let scratch = Scratch::new("svc");
    let script = examples_dir().join("svc-status/svc-status.ash");
    let run = run(engine, &scratch.dir, &script, args, &[]);
    assert!(run.stderr.is_empty(), "`svc-status` ({engine}): {run:?}");
    let lines: Vec<String> = run
        .stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect();
    let is_service = |l: &str| l.starts_with("  ✓ ") || l.starts_with("  ✗ ");
    let first = lines.iter().position(|l| is_service(l));
    let last = lines.iter().rposition(|l| is_service(l));
    let (service, rest): (Vec<String>, Vec<String>) = match (first, last) {
        (Some(f), Some(l)) if lines[f..=l].iter().all(|x| is_service(x)) => {
            let mut service = lines[f..=l].to_vec();
            service.sort();
            assert_eq!(
                lines[..f],
                ["=== 服务状态检查 ==="],
                "`svc-status` ({engine}): the reports come after the title: {lines:?}"
            );
            assert!(
                lines[l + 1..].iter().any(|x| x.starts_with("=== 汇总")),
                "`svc-status` ({engine}): the summary comes after the reports: {lines:?}"
            );
            let mut rest = lines[..f].to_vec();
            rest.extend(lines[l + 1..].iter().cloned());
            (service, rest)
        }
        _ => panic!("`svc-status` ({engine}): the reports are not one block between title and summary: {lines:?}"),
    };
    (run.code, service, rest)
}

fn ports(spec: &[(&str, &Server)]) -> String {
    spec.iter()
        .map(|(name, server)| format!("{name}={}", server.port))
        .collect::<Vec<_>>()
        .join(",")
}

fn assert_service_lines(engine: &str, got: Vec<String>, mut expected: Vec<String>) {
    expected.sort();
    assert_eq!(
        got, expected,
        "`svc-status` ({engine}): each service exactly once, with its status"
    );
}

#[test]
fn contract__svc_status_reports_two_up_two_down_regardless_of_report_order() {
    let web = Server::up("200 OK");
    let api = Server::up("204 No Content");
    let db = Server::down();
    let cache = Server::down();
    let spec = ports(&[("Web", &web), ("API", &api), ("DB", &db), ("Cache", &cache)]);
    for engine in ENGINES {
        let (code, service, rest) = svc_status(engine, &[spec.as_str()]);
        assert_eq!(code, 1, "`svc-status` ({engine})");
        assert_service_lines(
            engine,
            service,
            vec![
                format!("  ✓ Web (:{})  HTTP 200", web.port),
                format!("  ✓ API (:{})  HTTP 204", api.port),
                format!("  ✗ DB (:{})  未响应", db.port),
                format!("  ✗ Cache (:{})  未响应", cache.port),
            ],
        );
        assert_eq!(
            rest,
            [
                "=== 服务状态检查 ===",
                "=== 汇总: 2 在线, 2 离线 ===",
                "⚠ 有服务离线,请检查"
            ],
            "`svc-status` ({engine})"
        );
    }
}

#[test]
fn contract__svc_status_reports_all_up_regardless_of_report_order() {
    let web = Server::up("200 OK");
    let api = Server::up("201 Created");
    let db = Server::up("200 OK");
    let cache = Server::up("204 No Content");
    let spec = ports(&[("Web", &web), ("API", &api), ("DB", &db), ("Cache", &cache)]);
    for engine in ENGINES {
        let (code, service, rest) = svc_status(engine, &[spec.as_str()]);
        assert_eq!(code, 0, "`svc-status` ({engine})");
        assert_service_lines(
            engine,
            service,
            vec![
                format!("  ✓ Web (:{})  HTTP 200", web.port),
                format!("  ✓ API (:{})  HTTP 201", api.port),
                format!("  ✓ DB (:{})  HTTP 200", db.port),
                format!("  ✓ Cache (:{})  HTTP 204", cache.port),
            ],
        );
        assert_eq!(
            rest,
            [
                "=== 服务状态检查 ===",
                "=== 汇总: 4 在线, 0 离线 ===",
                "✓ 全部在线"
            ],
            "`svc-status` ({engine})"
        );
    }
}

/// No argument at all: the built-in table is used.
#[test]
fn contract__svc_status_default_table_names_four_services() {
    for engine in ENGINES {
        let (code, service, rest) = svc_status(engine, &[]);
        // 8080/3000/5432/6379 may be in use on the machine running the tests,
        // so the statuses are not predicted — only that each built-in service
        // is reported exactly once and the summary matches the reports.
        let names = ["Web", "API", "DB", "Cache"];
        assert_eq!(service.len(), 4, "`svc-status` ({engine}): {service:?}");
        for name in names {
            assert_eq!(
                service
                    .iter()
                    .filter(|l| l.contains(&format!(" {name} (")))
                    .count(),
                1,
                "`svc-status` ({engine}): {name} exactly once, got {service:?}"
            );
        }
        let up = service.iter().filter(|l| l.starts_with("  ✓")).count();
        let down = service.iter().filter(|l| l.starts_with("  ✗")).count();
        assert!(
            rest.contains(&format!("=== 汇总: {up} 在线, {down} 离线 ===")),
            "`svc-status` ({engine}): summary must match the reports: {rest:?}"
        );
        assert_eq!(
            code,
            if down == 0 { 0 } else { 1 },
            "`svc-status` ({engine}): {rest:?}"
        );
    }
}

/// A spec without a single `Name=Port` is refused. Before this check the
/// script kept an empty table and answered "0 在线, 0 离线 / ✓ 全部在线" with
/// exit 0 — a clean bill of health for a typo.
#[test]
fn contract__svc_status_refuses_a_malformed_spec() {
    let up = Server::up("200 OK");
    for spec in ["BadEntry", "Web=", "=8080", " , "] {
        for engine in ENGINES {
            let scratch = Scratch::new("svc-bad");
            let script = examples_dir().join("svc-status/svc-status.ash");
            let run = run(engine, &scratch.dir, &script, &[spec], &[]);
            // The script's own refusal — not a crash or a diagnostic that
            // happens to exit non-zero.
            assert_eq!(run.code, 1, "`svc-status` ({engine}): {spec:?}: {run:?}");
            assert!(
                run.stderr.is_empty(),
                "`svc-status` ({engine}): {spec:?}: {run:?}"
            );
            assert!(
                run.stdout.contains("无效的服务参数"),
                "`svc-status` ({engine}): {spec:?} must be refused by name: {run:?}"
            );
            assert!(
                !run.stdout.contains("全部在线"),
                "`svc-status` ({engine}): {spec:?} must not be reported healthy: {run:?}"
            );
        }
    }
    // A good entry next to a bad one is still probed.
    let spec = format!("BadEntry,Web={}", up.port);
    for engine in ENGINES {
        let (code, service, _) = svc_status(engine, &[spec.as_str()]);
        assert_eq!(code, 0, "`svc-status` ({engine})");
        assert_service_lines(
            engine,
            service,
            vec![format!("  ✓ Web (:{})  HTTP 200", up.port)],
        );
    }
}
