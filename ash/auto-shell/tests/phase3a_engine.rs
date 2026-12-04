//! Comprehensive tests for PLAN-091 (Phase 3A: Nushell structured data engine,
//! units, operators, full 16-op lazy pipeline, stream separation e|/o+e|, and
//! streaming file commands).

use ash_core::parser::pipe_stages::parse_pipe_stage;
use ash_core::parser::pipeline::{group_pipe_stages, parse_chain, ChainOp, PipeKind};
use ash_core::pipeline::lazy::{build_lazy, build_lazy_from_iter, predicate_pushdown, LazyNode};
use ash_core::pipeline::operators::{self, CmpOp, PipelineOp};
use ash_core::pipeline::units::{format_duration_ms, format_filesize, parse_duration_ms, parse_filesize};
use auto_shell::shell::Shell;
use auto_val::{Array, Obj, Value};

fn make_row(name: &str, size: i64, kind: &str, group: &str) -> Value {
    let mut meta = Obj::new();
    meta.set("score", Value::I64(size / 10));
    let mut o = Obj::new();
    o.set("name", Value::str(name));
    o.set("size", Value::I64(size));
    o.set("type", Value::str(kind));
    o.set("group", Value::str(group));
    o.set("meta", Value::Obj(Box::new(meta)));
    Value::Obj(Box::new(o))
}

fn sample_table() -> Value {
    Value::Array(Array::from_vec(vec![
        make_row("alpha.rs", 100, "file", "src"),
        make_row("beta.txt", 20_000_000, "file", "docs"),
        make_row("gamma.rs", 500, "file", "src"),
        make_row("delta", 0, "dir", "root"),
        make_row("epsilon.log", 2048, "file", "docs"),
    ]))
}

#[test]
fn t01_units_filesize_and_duration_parsing() {
    assert_eq!(parse_filesize("10kb"), Some(10 * 1024));
    assert_eq!(parse_filesize("10.mb"), Some(10 * 1024 * 1024));
    assert_eq!(parse_filesize("10MB"), Some(10 * 1024 * 1024));
    assert_eq!(parse_filesize("1.5gb"), Some((1.5 * 1024.0 * 1024.0 * 1024.0) as i64));
    assert_eq!(parse_filesize("512b"), Some(512));
    assert_eq!(parse_filesize("abc"), None);
    assert_eq!(parse_filesize("-5kb"), None);
    assert!(format_filesize(1024 * 1024).contains("MiB"));

    assert_eq!(parse_duration_ms("500ms"), Some(500));
    assert_eq!(parse_duration_ms("5sec"), Some(5_000));
    assert_eq!(parse_duration_ms("1.5s"), Some(1_500));
    assert_eq!(parse_duration_ms("2hr"), Some(7_200_000));
    assert_eq!(parse_duration_ms("1day"), Some(86_400_000));
    assert_eq!(parse_duration_ms("hello"), None);
    assert!(format_duration_ms(5_000).contains("sec"));
}

#[test]
fn t01_dsl_operators_regex_in_and_units() {
    let data = sample_table();

    let op_regex = parse_pipe_stage(".name =~ \"\\.rs$\"").unwrap();
    if let Value::Array(arr) = operators::apply(&op_regex, &data) {
        assert_eq!(arr.len(), 2);
    } else {
        panic!("expected array");
    }

    let op_not_regex = parse_pipe_stage(".name !~ \"\\.rs$\"").unwrap();
    if let Value::Array(arr) = operators::apply(&op_not_regex, &data) {
        assert_eq!(arr.len(), 3);
    } else {
        panic!("expected array");
    }

    let op_in = parse_pipe_stage(".group in [src, root]").unwrap();
    if let Value::Array(arr) = operators::apply(&op_in, &data) {
        assert_eq!(arr.len(), 3);
    } else {
        panic!("expected array");
    }

    let op_not_in = parse_pipe_stage(".group not-in [src, root]").unwrap();
    if let Value::Array(arr) = operators::apply(&op_not_in, &data) {
        assert_eq!(arr.len(), 2);
    } else {
        panic!("expected array");
    }

    let op_unit = parse_pipe_stage(".size > 10mb").unwrap();
    if let Value::Array(arr) = operators::apply(&op_unit, &data) {
        assert_eq!(arr.len(), 1);
    } else {
        panic!("expected array");
    }
}

#[test]
fn t01_lazy_16_ops_full_parity_and_pushdown() {
    let data = sample_table();
    let rows: Vec<Value> = match &data {
        Value::Array(a) => a.iter().cloned().collect(),
        _ => unreachable!(),
    };

    let all_ops: Vec<Vec<PipelineOp>> = vec![
        vec![PipelineOp::Filter {
            field: "size".into(),
            op: CmpOp::Gt,
            value: Value::I64(200),
        }],
        vec![PipelineOp::FilterAll {
            conditions: vec![
                ("type".into(), CmpOp::Eq, Value::str("file")),
                ("group".into(), CmpOp::Eq, Value::str("src")),
            ],
        }],
        vec![PipelineOp::FilterAny {
            conditions: vec![
                ("group".into(), CmpOp::Eq, Value::str("root")),
                ("size".into(), CmpOp::Gt, Value::I64(1_000_000)),
            ],
        }],
        vec![PipelineOp::Map { field: "name".into() }],
        vec![PipelineOp::Take(2)],
        vec![PipelineOp::SkipBack(2)],
        vec![PipelineOp::Select {
            fields: vec!["name".into(), "size".into()],
        }],
        vec![PipelineOp::SortBy {
            field: "size".into(),
            descending: true,
        }],
        vec![PipelineOp::Count],
        vec![PipelineOp::Map { field: "group".into() }, PipelineOp::Uniq],
        vec![PipelineOp::Reverse],
        vec![PipelineOp::GroupBy { field: "group".into() }],
        vec![PipelineOp::Sum { field: "size".into() }],
        vec![PipelineOp::Avg { field: "size".into() }],
        vec![PipelineOp::Min { field: "size".into() }],
        vec![PipelineOp::Max { field: "size".into() }],
    ];

    for ops in &all_ops {
        let mut eager = data.clone();
        for op in ops {
            eager = operators::apply(op, &eager);
        }
        let lazy_vec = build_lazy(ops, data.clone()).collect();
        let lazy_iter = build_lazy_from_iter(ops, rows.clone().into_iter()).collect();
        assert_eq!(eager.to_string(), lazy_vec.to_string(), "ops={ops:?}");
        assert_eq!(eager.to_string(), lazy_iter.to_string(), "iter ops={ops:?}");
    }

    // Verify predicate_pushdown pushes FilterAll below Select when fields survive
    let node = LazyNode::FilterAll {
        input: Box::new(LazyNode::Select {
            input: Box::new(LazyNode::from_vec(rows)),
            fields: vec!["name".into(), "size".into()],
        }),
        conditions: vec![("size".into(), CmpOp::Gt, Value::I64(100))],
    };
    let pushed = predicate_pushdown(node);
    assert!(matches!(pushed, LazyNode::Select { .. }));
}

#[test]
fn t02_where_each_par_each_parse_detect_and_table_ops() {
    let mut shell = Shell::new();
    shell.set_bash_compat(true);

    let tmp = std::env::temp_dir().join(format!("ash_phase3a_t02_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let json_path = tmp.join("items.json");
    std::fs::write(
        &json_path,
        r#"[
            {"name":"alpha.rs","size":100,"group":"src","tags":["a","b"],"meta":{"tier":1}},
            {"name":"beta.txt","size":20971520,"group":"docs","tags":["c"],"meta":{"tier":2}},
            {"name":"gamma.rs","size":500,"group":"src","tags":[],"meta":{"tier":3}}
        ]"#,
    )
    .unwrap();

    let join_right = tmp.join("groups.json");
    std::fs::write(
        &join_right,
        r#"[{"group":"src","owner":"alice"},{"group":"ops","owner":"bob"}]"#,
    )
    .unwrap();

    shell.cd(tmp.to_str().unwrap()).unwrap();

    // where with unit + nested path + regex + in
    let out = shell
        .execute("cat items.json | from_json | where .size > 1mb | each \"{name}:{size}\"")
        .unwrap()
        .unwrap();
    assert!(out.contains("beta.txt:20971520"), "out={out}");

    let out = shell
        .execute("cat items.json | from_json | where .meta.tier >= 2 and .name =~ \"\\.rs$\" | each .name")
        .unwrap()
        .unwrap();
    assert!(out.contains("gamma.rs"), "out={out}");
    assert!(!out.contains("alpha.rs"), "out={out}");

    // par-each preserves order & template
    let out = shell
        .execute("cat items.json | from_json | par-each \"{name}={group}\"")
        .unwrap()
        .unwrap();
    assert!(out.contains("alpha.rs=src"), "out={out}");
    assert!(out.contains("beta.txt=docs"), "out={out}");

    // flatten, rename, reject, upsert, default, compact, transpose
    let out = shell
        .execute("cat items.json | from_json | flatten tags | rename group team | reject meta | upsert env prod | compact tags | count")
        .unwrap()
        .unwrap();
    assert_eq!(out.trim(), "3");

    // join (inner + left)
    let out = shell
        .execute("cat items.json | from_json | join groups.json group | count")
        .unwrap()
        .unwrap();
    assert_eq!(out.trim(), "2");

    let out = shell
        .execute("cat items.json | from_json | join -l groups.json group | count")
        .unwrap()
        .unwrap();
    assert_eq!(out.trim(), "3");

    // transpose on record
    let out = shell
        .execute("cat items.json | from_json | first 1 | flatten tags | transpose | count")
        .unwrap()
        .unwrap();
    assert!(!out.trim().is_empty());

    // parse template + detect columns
    let txt_path = tmp.join("kv.txt");
    std::fs::write(&txt_path, "host=localhost port=8080\nhost=example.com port=443\n").unwrap();
    let out = shell
        .execute("cat kv.txt | parse \"host={host} port={port}\" | where .port == 443 | each .host")
        .unwrap()
        .unwrap();
    assert!(out.contains("example.com"), "out={out}");

    let col_path = tmp.join("cols.txt");
    std::fs::write(&col_path, "NAME    AGE  ROLE\nalice   30   eng\nbob     25   pm\n").unwrap();
    let out = shell
        .execute("cat cols.txt | detect columns | where .NAME == bob | each .ROLE")
        .unwrap()
        .unwrap();
    assert!(out.contains("pm"), "out={out}");

    // complete command (piped to to_json so bash_compat doesn't suppress AtomType::Record)
    let cmd = if cfg!(windows) {
        "complete cmd /c echo hi_complete | to_json"
    } else {
        "complete sh -c \"echo hi_complete\" | to_json"
    };
    let out = shell.execute(cmd).unwrap().unwrap();
    assert!(out.contains("hi_complete"), "out={out}");
    assert!(out.contains("exit_code"), "out={out}");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn t03_stream_separation_parser_and_execution() {
    // Parser positive + negative cases
    let segs = parse_chain("cmd1 e| grep err");
    assert_eq!(segs.len(), 2);
    assert_eq!(segs[0].command, "cmd1");
    assert_eq!(segs[0].op, Some(ChainOp::ErrPipe));
    assert_eq!(segs[1].command, "grep err");

    let segs2 = parse_chain("cmd1 o+e| grep both");
    assert_eq!(segs2.len(), 2);
    assert_eq!(segs2[0].command, "cmd1");
    assert_eq!(segs2[0].op, Some(ChainOp::OutErrPipe));

    let segs_neg = parse_chain("echo file| grep x");
    assert_eq!(segs_neg[0].command, "echo file");
    assert_eq!(segs_neg[0].op, Some(ChainOp::Pipe));

    let groups = group_pipe_stages(parse_chain("a e| b o+e| c"));
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].0[0].out_stream, PipeKind::Stderr);
    assert_eq!(groups[0].0[1].out_stream, PipeKind::StdoutAndStderr);
    assert_eq!(groups[0].0[2].out_stream, PipeKind::Stdout);

    // End-to-end execution capturing stderr via e| and combined via o+e|
    let mut shell = Shell::new();
    shell.set_bash_compat(true);

    let err_pipe_cmd = if cfg!(windows) {
        "powershell -NoProfile -Command \"[Console]::Out.WriteLine('OUT_LINE'); [Console]::Error.WriteLine('ERR_LINE')\" e| grep ERR_LINE"
    } else {
        "sh -c \"echo OUT_LINE; echo ERR_LINE >&2\" e| grep ERR_LINE"
    };
    let out = shell.execute(err_pipe_cmd).unwrap().unwrap();
    assert!(out.contains("ERR_LINE"), "expected ERR_LINE in e| output: {out}");
    assert!(!out.contains("OUT_LINE"), "did not expect OUT_LINE in e| output: {out}");

    let both_pipe_cmd = if cfg!(windows) {
        "powershell -NoProfile -Command \"[Console]::Out.WriteLine('OUT_LINE'); [Console]::Error.WriteLine('ERR_LINE')\" o+e| wc -l"
    } else {
        "sh -c \"echo OUT_LINE; echo ERR_LINE >&2\" o+e| wc -l"
    };
    let out = shell.execute(both_pipe_cmd).unwrap().unwrap();
    assert!(out.contains('2'), "expected 2 lines in o+e| wc -l output: {out}");
}

#[test]
fn t04_streaming_file_commands() {
    let mut shell = Shell::new();
    shell.set_bash_compat(true);

    let tmp = std::env::temp_dir().join(format!("ash_phase3a_t04_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let big = tmp.join("lines.txt");
    let content: String = (1..=100).map(|i| format!("line-{i:03}\n")).collect();
    std::fs::write(&big, &content).unwrap();

    shell.cd(tmp.to_str().unwrap()).unwrap();

    let h = shell.execute("head -n 3 lines.txt").unwrap().unwrap();
    assert_eq!(h.lines().collect::<Vec<_>>(), vec!["line-001", "line-002", "line-003"]);

    let t = shell.execute("tail -n 2 lines.txt").unwrap().unwrap();
    assert_eq!(t.lines().collect::<Vec<_>>(), vec!["line-099", "line-100"]);

    let w = shell.execute("wc -l lines.txt").unwrap().unwrap();
    assert!(w.contains("100"), "wc output={w}");

    let g = shell.execute("grep line-050 lines.txt").unwrap().unwrap();
    assert!(g.contains("line-050"), "grep output={g}");

    let c = shell.execute("cat -n lines.txt | head -n 2").unwrap().unwrap();
    assert!(c.contains("line-001"), "cat|head output={c}");
    assert!(!c.contains("line-003"), "cat|head output={c}");

    let _ = std::fs::remove_dir_all(&tmp);
}
