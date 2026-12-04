//! Phase 3D integration tests: `explore` command registration, non-interactive
//! fallback, `--peek` value extraction, file loading, and Prompt job badge.

use ash::frontend::commands::terminal_commands;
use ash::frontend::prompt::AshPrompt;
use auto_shell::shell::Shell;

fn make_shell() -> Shell {
    let mut shell = Shell::new();
    shell.register_commands(terminal_commands());
    shell
}

#[test]
fn explore_non_interactive_on_pipeline_table_and_record() {
    let mut shell = make_shell();

    // Table pipeline
    let out = shell
        .execute("ls | explore --non-interactive")
        .unwrap()
        .unwrap_or_default();
    assert!(out.contains("pipeline"), "expected breadcrumb: {out}");
    assert!(out.contains("name"), "expected table header: {out}");

    // Single Record pipeline
    let rec_out = shell
        .execute("date now | date to-record | explore --non-interactive")
        .unwrap()
        .unwrap_or_default();
    assert!(rec_out.contains("field"), "expected record field column: {rec_out}");
    assert!(rec_out.contains("year"), "expected year field: {rec_out}");
}

#[test]
fn explore_peek_extracts_cell_from_json_file() {
    let mut shell = make_shell();
    let dir = std::env::temp_dir().join(format!("ash-095-explore-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let json_path = dir.join("data.json");
    std::fs::write(
        &json_path,
        r#"[{"name":"alice","score":95},{"name":"bob","score":88}]"#,
    )
    .unwrap();

    let cmd = format!(
        "explore \"{}\" --non-interactive --peek --row 1 --col score",
        json_path.to_string_lossy().replace('\\', "/")
    );
    let out = shell.execute(&cmd).unwrap().unwrap_or_default();
    assert_eq!(out.trim(), "88");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompt_job_badge_formats_running_and_stopped() {
    assert_eq!(AshPrompt::format_job_badge(0, 0), None);
    assert_eq!(AshPrompt::format_job_badge(2, 0).as_deref(), Some("[2 bg]"));
    assert_eq!(
        AshPrompt::format_job_badge(0, 1).as_deref(),
        Some("[1 stopped]")
    );
    assert_eq!(
        AshPrompt::format_job_badge(2, 3).as_deref(),
        Some("[2 bg, 3 stopped]")
    );
}
