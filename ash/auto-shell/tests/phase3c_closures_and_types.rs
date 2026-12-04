//! End-to-end integration tests for PLAN-094 (Phase 3C):
//! - Brace-aware pipeline/redirect/arg parsing
//! - First-class closures in `each`, `par-each`, `where`, `insert`, `update`
//! - Higher-order commands (`reduce`, `window`, `chunks`, `skip-while`, `take-while`, `append`, `prepend`, `headers`)
//! - Value type commands (`date`, `bytes`, `range`)
//! - Text-to-structured bridges (`split column/row`, `url`, `path`, `from ssv/ini/json`)
//! - Structured `def` commands (pipeline input, typed defaults, `--help`, completion)

use ash_core::completions::get_completions_with_context;
use ash_core::parser::pipeline::parse_chain;
use ash_core::parser::quote::parse_args;
use ash_core::parser::redirect::parse_redirect;
use auto_shell::shell::Shell;

#[test]
fn t01_brace_aware_parsing_protects_closures_from_pipe_and_redirect() {
    let line = r#"ls | where { |r| r.size > 10kb && r.name =~ "rs$" } | select name"#;
    let chain = parse_chain(line);
    assert_eq!(chain.len(), 3);
    assert_eq!(chain[0].command, "ls");
    assert_eq!(
        chain[1].command,
        r#"where { |r| r.size > 10kb && r.name =~ "rs$" }"#
    );
    assert_eq!(chain[2].command, "select name");

    let (clean, redir) = parse_redirect(&chain[1].command);
    assert!(redir.is_none(), "closure `>` must not trigger redirect");
    assert_eq!(clean, chain[1].command);

    let args = parse_args(&clean);
    assert_eq!(
        args,
        vec![
            "where".to_string(),
            r#"{ |r| r.size > 10kb && r.name =~ "rs$" }"#.to_string()
        ]
    );
}

#[test]
fn t01_closures_and_higher_order_operators_end_to_end() {
    let mut shell = Shell::new();
    shell.set_json_output(true);

    // `where` with closure, units (10kb), regex, and `if/else` in `insert`/`update`/`each`/`par-each`
    let json_in = r#"[{"name":"alpha.rs","size":20480},{"name":"beta.txt","size":512},{"name":"gamma.rs","size":4096}]"#;
    let cmd = format!(
        r#"echo '{json_in}' | from json | where {{ |r| r.size > 10kb && r.name =~ "rs$" }} | insert label {{ |r| if r.size > 15kb {{ upper(r.name) }} else {{ "small" }} }} | each {{ |r| r.label }}"#
    );
    let out = shell.execute(&cmd).unwrap().unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!(["ALPHA.RS"]));

    // `par-each` with closure
    let out = shell
        .execute(r#"range 1..=4 | par-each { |x| $x * 10 }"#)
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!([10, 20, 30, 40]));

    // `reduce` with `--fold`
    let out = shell
        .execute(r#"range 1..=5 | reduce -f 0 { |acc, x| $acc + $x }"#)
        .unwrap()
        .unwrap();
    assert_eq!(out.trim(), "15");

    // `window` & `chunks` & `skip-while` & `take-while` & `append` & `prepend`
    let out = shell
        .execute("range 1..=5 | window 3 --stride 2")
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!([[1, 2, 3], [3, 4, 5]]));

    let out = shell.execute("range 1..=5 | chunks 2").unwrap().unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!([[1, 2], [3, 4], [5]]));

    let out = shell
        .execute("range 1..=6 | skip-while { |x| $x < 3 } | take-while { |x| $x < 6 } | append 99 | prepend 0")
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!([0, 3, 4, 5, 99]));

    // `headers`
    let out = shell
        .execute(r#"echo '[["id","name"],[1,"alice"],[2,"bob"]]' | from json | headers | select name"#)
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!([{"name": "alice"}, {"name": "bob"}]));
}

#[test]
fn t02_datetime_bytes_and_range_commands() {
    let mut shell = Shell::new();
    shell.set_json_output(true);

    // DateTime subcommands
    let rec_out = shell
        .execute(r#"date to-record "2026-12-04T10:30:00+00:00""#)
        .unwrap()
        .unwrap();
    let rec: serde_json::Value = serde_json::from_str(&rec_out).unwrap();
    assert_eq!(rec["year"], 2026);
    assert_eq!(rec["month"], 12);
    assert_eq!(rec["day"], 4);

    let added = shell
        .execute(r#"echo "2026-12-04T10:00:00+00:00" | date add 2hr | date to-timezone +08:00 | date format "%Y-%m-%d %H:%M""#)
        .unwrap()
        .unwrap();
    assert_eq!(added.trim().trim_matches('"'), "2026-12-04 20:00");

    // Bytes subcommands
    let len = shell.execute(r#"echo -n "hello" | bytes length"#).unwrap().unwrap();
    assert_eq!(len.trim(), "5");

    let hex = shell
        .execute(r#"echo -n "ABC" | bytes hex --compact"#)
        .unwrap()
        .unwrap();
    assert_eq!(hex.trim().trim_matches('"'), "414243");

    let decoded = shell
        .execute(r#"bytes from-hex "41 42 43" --utf8"#)
        .unwrap()
        .unwrap();
    assert_eq!(decoded.trim().trim_matches('"'), "ABC");

    let sliced = shell
        .execute(r#"echo "abcdef" | bytes slice 1 4 --utf8"#)
        .unwrap()
        .unwrap();
    assert_eq!(sliced.trim().trim_matches('"'), "bcd");

    let starts = shell
        .execute(r#"echo "abcdef" | bytes starts-with abc"#)
        .unwrap()
        .unwrap();
    assert_eq!(starts.trim(), "true");

    // Range slicing
    let sliced_range = shell
        .execute("range 10..20 --step 2 | range 1..4")
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&sliced_range).unwrap();
    assert_eq!(v, serde_json::json!([12, 14, 16]));
}

#[test]
fn t03_text_bridge_commands_and_path_compat() {
    let mut shell = Shell::new();
    shell.set_json_output(true);

    // `split column`
    let out = shell
        .execute(r#"echo "alice:30\nbob:25" | split column ":" name age"#)
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v[0]["name"], "alice");
    assert_eq!(v[1]["age"], "25");

    // `url parse` & `url join`
    let url_rec = shell
        .execute(r#"url parse "https://example.com:8443/v1/items?q=rust+shell#top""#)
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&url_rec).unwrap();
    assert_eq!(v["scheme"], "https");
    assert_eq!(v["host"], "example.com");
    assert_eq!(v["port"], "8443");
    assert_eq!(v["params"]["q"], "rust shell");
    assert_eq!(v["fragment"], "top");

    let rejoined = shell
        .execute(r#"url parse "https://example.com/a?x=1#h" | url join"#)
        .unwrap()
        .unwrap();
    assert_eq!(rejoined.trim().trim_matches('"'), "https://example.com/a?x=1#h");

    // `path parse` + legacy `path list` compatibility
    let path_rec = shell
        .execute(r#"path parse "src/cmd/main.rs""#)
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&path_rec).unwrap();
    assert_eq!(v["stem"], "main");
    assert_eq!(v["extension"], "rs");
    assert!(shell.execute("path list").is_ok());

    // `from ssv` & `from ini`
    let ssv_out = shell
        .execute("echo \"NAME   AGE\\nalice  30\\nbob    25\" | from ssv")
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&ssv_out).unwrap();
    assert_eq!(v[0]["NAME"], "alice");
    assert_eq!(v[1]["AGE"], "25");

    let ini_out = shell
        .execute("echo \"[server]\\nhost = 127.0.0.1\\nport = 8080\" | from ini")
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&ini_out).unwrap();
    assert_eq!(v["server"]["host"], "127.0.0.1");
    assert_eq!(v["server"]["port"], "8080");
}

#[test]
fn t04_structured_custom_def_pipeline_help_and_completion() {
    let mut shell = Shell::new();
    shell.set_json_output(true);

    shell
        .execute(
            r#"def --desc "Filter big items" big-items [min: filesize = 10kb] { where { |r| r.size > $min } | select name }"#,
        )
        .unwrap();

    // Default parameter (`10kb`)
    let data = r#"[{"name":"a.rs","size":20480},{"name":"b.rs","size":2048}]"#;
    let out = shell
        .execute(&format!("echo '{data}' | from json | big-items"))
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!([{"name": "a.rs"}]));

    // Explicit argument (`1kb`)
    let out2 = shell
        .execute(&format!("echo '{data}' | from json | big-items 1kb"))
        .unwrap()
        .unwrap();
    let v2: serde_json::Value = serde_json::from_str(&out2).unwrap();
    assert_eq!(
        v2,
        serde_json::json!([{"name": "a.rs"}, {"name": "b.rs"}])
    );

    // `--help`
    let help = shell.execute("big-items --help").unwrap().unwrap();
    assert!(help.contains("Filter big items"));
    assert!(help.contains("min: filesize (default: 10kb)"));

    // Tab completion includes custom def name
    let sigs = shell.completion_signatures();
    let comps = get_completions_with_context("big-", &sigs);
    assert!(
        comps.iter().any(|c| c.replacement == "big-items"),
        "expected 'big-items' in completions, got: {comps:?}"
    );
}

#[test]
fn t05_review_regressions_short_circuit_utf8_boundaries_and_legacy_split() {
    let mut shell = Shell::new();
    shell.set_json_output(true);

    // 1. Short-circuit `&&` and `if/else` never evaluate guarded division-by-zero
    let out = shell
        .execute("range 0..=2 | where { |x| $x > 0 && (10 / $x) > 4 }")
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!([1, 2]));

    let out = shell
        .execute("range 0..=2 | each { |x| if $x == 0 { 99 } else { 10 / $x } }")
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!([99, 10, 5]));

    // 2. `par-each` propagates closure errors
    assert!(shell.execute("range 1..=3 | par-each { |x| $x / 0 }").is_err());

    // 3. UTF-8 / invalid inputs return Err cleanly instead of panicking
    assert!(shell.execute("range 1..=2 | each { |r| r.名字 }").is_err());
    assert!(shell.execute(r#"bytes from-hex "中中""#).is_err());
    assert!(shell.execute(r#"date to-timezone "CEST""#).is_err());
    assert!(shell.execute(r#"date format "%Q""#).is_err());

    // 4. `{ |x| $x}` (no space before `}`), `${x}`, and inner `{a:1,b:2}` inside closure
    let out = shell.execute("range 1..=2 | each { |x| $x}").unwrap().unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!([1, 2]));

    let out = shell.execute("range 1..=2 | each { |x| ${x} + 1 }").unwrap().unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v, serde_json::json!([2, 3]));

    let out = shell
        .execute("range 1..=2 | each { |r| {a:1,b:2} }")
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v[0]["a"], 1);
    assert_eq!(v[0]["b"], 2);

    // 5. CustomDef parameter boundary & no cross-param re-expansion
    let cd = auto_shell::custom_def::parse_def("def pair-sum [a, b] { echo $a $b }").unwrap();
    assert_eq!(
        cd.expand_body(&["$b".into(), "hello".into()]).unwrap(),
        "echo $b hello"
    );
    shell
        .execute("def prefix-boundary [a, acc] { echo $a $acc }")
        .unwrap();
    let out = shell.execute("prefix-boundary 1 2").unwrap().unwrap();
    assert_eq!(out.trim().trim_matches('"'), "1 2\\n");

    // 6. Legacy `split -l 2` works alongside `split column`
    let out = shell
        .execute(r#"echo "a\nb\nc" | split -l 2"#)
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
}
