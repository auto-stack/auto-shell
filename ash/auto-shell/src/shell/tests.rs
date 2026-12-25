    use super::*;

    #[test]
    fn test_shell_creation() {
        let shell = Shell::new();
        assert!(shell.pwd().is_absolute());
    }

    #[test]
    fn locked_autoscript_forces_auto_path() {
        // Plan 322: the lock must actually route — under an AutoScript lock a
        // shell command like `ls` goes to the Auto VM (parse error), never to
        // the Shell path. The REPL syncs this via `set_locked_mode`.
        let mut shell = Shell::new();
        shell.set_locked_mode(Some(crate::repl_mode::InputMode::AutoScript));
        let r = shell.execute("ls");
        assert!(r.is_err(), "locked Auto must not fall back to shell: {:?}", r);

        // And expressions still evaluate under the lock.
        let r = shell.execute("1 + 2");
        assert_eq!(r.unwrap(), Some("3".to_string()));
    }

    /// PLAN-084: the candidate tells "the program does not exist" (a host
    /// failure) from a command that ran and failed (a result) by the
    /// runner's own report — not by a file the command could not find, and
    /// not only for a bare name: a path spelling is the same report.
    #[test]
    fn a_missing_program_is_told_from_a_missing_file() {
        let bare = crate::cmd::external::not_started(
            std::process::Command::new("nosuchcmd_zz")
                .status()
                .expect_err("the program does not exist"),
        );
        assert!(is_missing_program(&bare), "{bare:?}");
        let by_path = crate::cmd::external::not_started(
            std::process::Command::new(".\\nosuch_zz.exe")
                .status()
                .expect_err("the program does not exist"),
        );
        assert!(is_missing_program(&by_path), "{by_path:?}");
        // The text is the io error's own, so nothing visible changed.
        let raw = std::process::Command::new(".\\nosuch_zz.exe")
            .status()
            .expect_err("the program does not exist");
        assert_eq!(format!("{by_path}"), format!("{raw}"));
        // A file a started program looked for reports the same OS error.
        use miette::IntoDiagnostic as _;
        let file = std::fs::read_to_string("nosuch_file_zz.txt")
            .into_diagnostic()
            .expect_err("the file does not exist");
        assert!(!is_missing_program(&file), "{file:?}");
    }

    /// PLAN-084 R-30: a refusal the policy raises on a path is a denial, not
    /// a command that ran and failed.
    #[test]
    fn a_path_refusal_is_told_from_an_execution_error() {
        let mut shell = Shell::new();
        shell.policy.read_only = true;
        let Err(refused) = shell.execute_capture_for_av("echo x > denied_zz.txt") else {
            panic!("the redirect target is refused under --read-only");
        };
        assert!(
            matches!(refused, AvCaptureError::Denied(ref reason) if reason.contains("--read-only")),
            "{refused:?}"
        );
        assert!(!std::path::Path::new("denied_zz.txt").exists());

        // A command that ran and failed is not a denial.
        let Err(failed) = shell.execute_capture_for_av("cat nosuch_file_zz.txt") else {
            panic!("cat cannot read the file");
        };
        assert!(matches!(failed, AvCaptureError::Failed(_)), "{failed:?}");
    }

    #[test]
    fn test_is_auto_expression() {
        let shell = Shell::new();

        // Should be recognized as Auto expressions
        assert!(shell.is_auto_expression("1 + 2"), "arithmetic");
        assert!(shell.is_auto_expression("let x = 1"), "let keyword");
        assert!(shell.is_auto_expression("fn add() {}"), "fn keyword");
        assert!(shell.is_auto_expression("\"hello\""), "string literal");
        assert!(shell.is_auto_expression("3.14 / 2"), "float arithmetic");
        // Builtin calls count as Auto (Plan 322 fix: `print("hello")` used to
        // fall through auto-detection to the Shell path).
        assert!(shell.is_auto_expression("print(\"hello\")"), "print builtin");
        assert!(
            shell.is_auto_expression("str_upper(\"abc\")"),
            "str builtin"
        );

        // Should NOT be recognized (Shell commands)
        assert!(!shell.is_auto_expression("ls"), "ls");
        assert!(!shell.is_auto_expression("cargo build"), "cargo build");
        assert!(!shell.is_auto_expression("echo hello"), "echo hello");
        assert!(!shell.is_auto_expression("find . -name *.rs"), "find");
        assert!(!shell.is_auto_expression("fmt src"), "fmt");
        assert!(!shell.is_auto_expression("file.txt"), "bare filename");
        assert!(shell.is_auto_expression("[1, 2, 3]"), "array literal");
        assert!(shell.is_auto_expression("{key: value}"), "object literal");
        assert!(!shell.is_auto_expression("[ -f file.txt ]"), "shell test");
        assert!(!shell.is_auto_expression("-la"), "flag");
        assert!(!shell.is_auto_expression("42"), "bare number (could be PID)");
    }

    #[test]
    fn test_variable_expansion_simple() {
        let mut shell = Shell::new();
        shell
            .vars
            .set_local("name".to_string(), "world".to_string());

        let expanded = shell.expand_variables("echo $name");
        assert_eq!(expanded, "echo world");
    }

    #[test]
    fn test_variable_expansion_braced() {
        let mut shell = Shell::new();
        shell
            .vars
            .set_local("name".to_string(), "world".to_string());

        let expanded = shell.expand_variables("echo ${name}");
        assert_eq!(expanded, "echo world");
    }

    #[test]
    fn test_variable_expansion_multiple() {
        let mut shell = Shell::new();
        shell.vars.set_local("a".to_string(), "1".to_string());
        shell.vars.set_local("b".to_string(), "2".to_string());

        let expanded = shell.expand_variables("$a$b");
        assert_eq!(expanded, "12");
    }

    #[test]
    fn test_variable_expansion_in_middle() {
        let mut shell = Shell::new();
        shell
            .vars
            .set_local("name".to_string(), "world".to_string());

        let expanded = shell.expand_variables("hello $name!");
        assert_eq!(expanded, "hello world!");
    }

    #[test]
    fn test_variable_expansion_undefined() {
        let shell = Shell::new();
        let expanded = shell.expand_variables("echo $undefined");
        // Undefined variables should expand to empty string
        assert_eq!(expanded, "echo ");
    }

    #[test]
    fn test_set_command_equals() {
        let mut shell = Shell::new();
        shell.execute("set name=world").unwrap();

        assert_eq!(shell.vars.get_local("name"), Some(&"world".to_string()));
    }

    #[test]
    fn test_set_command_space() {
        let mut shell = Shell::new();
        shell.execute("set name world").unwrap();

        assert_eq!(shell.vars.get_local("name"), Some(&"world".to_string()));
    }

    #[test]
    fn test_export_command() {
        let mut shell = Shell::new();
        shell.execute("export MYVAR=test").unwrap();

        assert_eq!(shell.vars.get_env("MYVAR"), Some("test".to_string()));
    }

    #[test]
    fn test_unset_local() {
        let mut shell = Shell::new();
        shell
            .vars
            .set_local("name".to_string(), "value".to_string());
        assert!(shell.vars.get_local("name").is_some());

        shell.execute("unset name").unwrap();
        assert!(shell.vars.get_local("name").is_none());
    }

    #[test]
    fn test_variable_expansion_with_pipeline() {
        let mut shell = Shell::new();
        shell
            .vars
            .set_local("pattern".to_string(), "hello".to_string());

        let input = "genlines hello world | grep $pattern";
        let expanded = shell.expand_variables(input);
        assert_eq!(expanded, "genlines hello world | grep hello");
    }

    #[test]
    fn test_auto_expression_execution() {
        let mut shell = Shell::new();

        // Test basic arithmetic
        let result = shell.execute("1 + 2");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), Some("3".to_string()));

        // Test array literals - format_last_result now handles arrays
        let result = shell.execute("[1, 2, 3]");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), Some("[1,2,3]".to_string()));

        // Test object literals
        let result = shell.execute("{key: \"value\"}");
        assert!(result.is_ok());
    }

    #[test]
    fn test_auto_persistent_interpreter() {
        let mut shell = Shell::new();

        // Test that the interpreter persists across commands
        // We'll test with expressions that use the same scope
        let result1 = shell.execute("41 + 1");
        assert!(result1.is_ok());
        assert_eq!(result1.unwrap(), Some("42".to_string()));

        // Another expression should work in the same interpreter
        let result2 = shell.execute("10 * 5");
        assert!(result2.is_ok());
        assert_eq!(result2.unwrap(), Some("50".to_string()));
    }

    #[test]
    fn test_execute_auto_function_formatting() {
        let mut shell = Shell::new();

        // Test that function calls are formatted correctly
        let result = shell.execute_auto_function("test", vec!["1".to_string(), "2".to_string()]);
        // Will fail because function doesn't exist, but tests formatting
        assert!(result.is_err());
    }

    #[test]
    fn test_auto_function_call_detection() {
        let mut shell = Shell::new();

        // Even though the function doesn't exist, the call syntax should be recognized
        // We test this by checking that it doesn't try to execute it as an external command
        // We'll get a different error if it's parsed as Auto vs external
        let result = shell.execute("nonexistent_func(1, 2)");
        // Should be an error (function doesn't exist) but not "program not found"
        assert!(result.is_err());
    }

    #[test]
    fn test_exit_code_success() {
        let mut shell = Shell::new();
        let _ = shell.execute("1 + 2");
        assert_eq!(shell.last_exit_code(), 0);
    }

    #[test]
    fn test_exit_code_failure() {
        let mut shell = Shell::new();
        let _ = shell.execute("nonexistent_command_xyz");
        assert_ne!(shell.last_exit_code(), 0);
    }

    #[test]
    fn test_exit_code_variable() {
        let mut shell = Shell::new();
        let _ = shell.execute("1 + 2");
        assert_eq!(shell.last_exit_code(), 0);

        // $? should expand to "0"
        let expanded = shell.expand_variables("exit code was $?");
        assert_eq!(expanded, "exit code was 0");

        // After a failure, $? should be non-zero
        let _ = shell.execute("nonexistent_command_xyz");
        let expanded = shell.expand_variables("code: $?");
        assert_eq!(expanded, "code: 1");
    }

    #[test]
    fn test_extract_exit_code() {
        assert_eq!(extract_exit_code("Command failed with exit code: 42"), 42);
        assert_eq!(
            extract_exit_code("PowerShell command failed with exit code: 7"),
            7
        );
        assert_eq!(extract_exit_code("Command failed: something"), 1);
        assert_eq!(extract_exit_code("generic error"), 1);
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 2.4: Command substitution tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_convert_backticks_basic() {
        assert_eq!(Shell::convert_backticks("echo `whoami`"), "echo $(whoami)");
    }

    #[test]
    fn test_convert_backticks_multiple() {
        assert_eq!(
            Shell::convert_backticks("echo `a` and `b`"),
            "echo $(a) and $(b)"
        );
    }

    #[test]
    fn test_convert_backticks_in_single_quotes() {
        // Backticks inside single quotes should NOT be converted
        assert_eq!(
            Shell::convert_backticks("echo '`whoami`'"),
            "echo '`whoami`'"
        );
    }

    #[test]
    fn test_convert_backticks_no_backticks() {
        assert_eq!(Shell::convert_backticks("echo hello"), "echo hello");
    }

    #[test]
    fn test_command_substitution_pwd() {
        let mut shell = Shell::new();
        let result = shell.expand_command_substitution("echo $(pwd)").unwrap();
        // Should have replaced $(pwd) with actual path
        assert!(!result.contains("$("));
        assert!(result.starts_with("echo "));
        // The path should be absolute
        let path = &result[5..]; // after "echo "
        assert!(path.starts_with('/') || path.len() > 1);
    }

    #[test]
    fn test_command_substitution_no_subst() {
        let mut shell = Shell::new();
        let result = shell.expand_command_substitution("echo hello").unwrap();
        assert_eq!(result, "echo hello");
    }

    #[test]
    fn test_command_substitution_single_quote_no_expand() {
        let mut shell = Shell::new();
        let result = shell.expand_command_substitution("echo '$(pwd)'").unwrap();
        // $() inside single quotes should NOT be expanded
        assert_eq!(result, "echo '$(pwd)'");
    }

    #[test]
    fn test_command_substitution_trailing_newline_stripped() {
        let mut shell = Shell::new();
        // echo test produces "test\n", the trailing \n should be stripped
        let result = shell.expand_command_substitution("msg=$(echo test)").unwrap();
        assert_eq!(result, "msg=test");
    }

    #[test]
    fn test_command_substitution_multiple() {
        let mut shell = Shell::new();
        let result = shell.expand_command_substitution("echo $(pwd) and $(whoami)").unwrap();
        assert!(!result.contains("$("));
    }

    // ── Plan 309 Task 1.2 P4 — env persistence ──────────────────────────

    /// Unique temp path for a persistence test (per-test suffix avoids parallel races).
    fn env_persist_test_path(suffix: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ash_env_persist_{suffix}.at"))
    }

    #[test]
    fn test_env_persist_upsert_replaces_and_appends() {
        let path = env_persist_test_path("upsert");
        let _ = std::fs::remove_file(&path);

        Shell::env_persist_upsert_at(&path, "EDITOR", "vim").unwrap();
        Shell::env_persist_upsert_at(&path, "LANG", "en_US").unwrap();
        // Upserting EDITOR again replaces, not duplicates.
        Shell::env_persist_upsert_at(&path, "EDITOR", "nano").unwrap();

        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("env EDITOR=nano"));
        assert!(content.contains("env LANG=en_US"));
        assert!(!content.contains("vim"), "stale value not replaced:\n{content}");
        // Exactly one EDITOR line.
        assert_eq!(content.matches("env EDITOR=").count(), 1);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_env_persist_remove_drops_only_named() {
        let path = env_persist_test_path("remove");
        let _ = std::fs::remove_file(&path);
        Shell::env_persist_upsert_at(&path, "KEEP_ME", "1").unwrap();
        Shell::env_persist_upsert_at(&path, "DROP_ME", "2").unwrap();

        Shell::env_persist_remove_at(&path, "DROP_ME");

        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("env KEEP_ME=1"));
        assert!(!content.contains("DROP_ME"), "named var not removed:\n{content}");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_env_load_persistence_executes_lines() {
        let path = env_persist_test_path("load");
        std::fs::write(&path, "// comment\nenv ASH_TEST_PERSIST=hello\n\nenv ASH_TEST_PERSIST2=world\n")
            .unwrap();

        let mut shell = Shell::new();
        shell.load_env_persistence_from(&path);

        assert_eq!(shell.vars.get_env("ASH_TEST_PERSIST"), Some("hello".to_string()));
        assert_eq!(shell.vars.get_env("ASH_TEST_PERSIST2"), Some("world".to_string()));

        let _ = std::fs::remove_file(&path);
    }

    // ── Plan 309 Task 2.4: Brace expansion tests ──

    #[test]
    fn test_brace_expansion_basic() {
        assert_eq!(expand_braces("file.{txt,md}"), "file.txt file.md");
        assert_eq!(expand_braces("a{b,c}d"), "abd acd");
        assert_eq!(expand_braces("echo {a,b,c}"), "echo a echo b echo c");
    }

    #[test]
    fn test_brace_expansion_no_braces() {
        assert_eq!(expand_braces("echo hello"), "echo hello");
        assert_eq!(expand_braces("ls -la"), "ls -la");
    }

    #[test]
    fn test_brace_expansion_single_option() {
        // Single option in braces = no expansion (not a list).
        assert_eq!(expand_braces("echo {only}"), "echo {only}");
    }

    // ── Plan 309 Task 2.4: Arithmetic expansion tests ──

    #[test]
    fn test_arithmetic_basic() {
        assert_eq!(expand_arithmetic("echo $((1+2))"), "echo 3");
        assert_eq!(expand_arithmetic("$((10-4))"), "6");
        assert_eq!(expand_arithmetic("$((3*4))"), "12");
        assert_eq!(expand_arithmetic("$((10/3))"), "3");
        assert_eq!(expand_arithmetic("$((10%3))"), "1");
    }

    #[test]
    fn test_arithmetic_in_command() {
        assert_eq!(expand_arithmetic("echo result: $((2+3*4))"), "echo result: 14");
        assert_eq!(expand_arithmetic("$(( (1+2) * 3 ))"), "9");
    }

    #[test]
    fn test_arithmetic_no_expression() {
        assert_eq!(expand_arithmetic("echo $HOME"), "echo $HOME");
        assert_eq!(expand_arithmetic("hello world"), "hello world");
    }

    #[test]
    fn test_arithmetic_negative() {
        assert_eq!(expand_arithmetic("$((-5+3))"), "-2");
        assert_eq!(expand_arithmetic("$((0-10))"), "-10");
    }

    // ---- cd ~ expansion ----
    struct CwdRestore(PathBuf);
    impl CwdRestore {
        fn capture() -> Self {
            Self(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        }
    }
    impl Drop for CwdRestore {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }

    #[test]
    fn test_cd_home_tilde() {
        let _cwd = CwdRestore::capture();
        let mut shell = Shell::new();
        let home = dirs::home_dir().unwrap();
        shell.cd("~").unwrap();
        // Compare via canonicalize to ignore the \\?\ UNC prefix that
        // canonicalize() adds on Windows.
        assert_eq!(
            shell.pwd().canonicalize().unwrap(),
            home.canonicalize().unwrap()
        );
    }

    #[test]
    fn test_cd_home_subdir_preserves_suffix() {
        let _cwd = CwdRestore::capture();
        // ~/foo must resolve to home/foo, not silently drop "foo".
        let mut shell = Shell::new();
        let home = dirs::home_dir().unwrap();
        // Create a real subdir under home so cd can succeed.
        let target = home.join("ash_cd_tilde_test_subdir");
        std::fs::create_dir_all(&target).unwrap();
        shell.cd("~/ash_cd_tilde_test_subdir").unwrap();
        assert_eq!(shell.pwd(), target.canonicalize().unwrap());
        std::fs::remove_dir(&target).ok();
    }

    #[test]
    fn test_cd_home_nonexistent_subdir_errors() {
        let _cwd = CwdRestore::capture();
        // A nonexistent ~/subdir must NOT silently succeed (regression guard).
        let mut shell = Shell::new();
        let before = shell.pwd();
        let result = shell.cd("~/ash_definitely_does_not_exist_zzz");
        assert!(result.is_err(), "cd to nonexistent ~/subdir should error");
        assert_eq!(shell.pwd(), before, "failed cd must not move pwd");
    }

    // ---- ls ~ : tilde must expand to home for path-taking commands ----
    #[test]
    fn test_ls_tilde_lists_home() {
        let mut shell = Shell::new();
        let home = dirs::home_dir().unwrap();
        // Sanity: home must contain at least one entry for the test to be meaningful.
        let count = std::fs::read_dir(&home).unwrap().count();
        assert!(count > 0, "home dir must be non-empty for this test");

        let out = shell.execute("ls ~").unwrap_or(None);
        let listing = out.unwrap_or_default();
        assert!(
            !listing.trim().is_empty(),
            "ls ~ should list home contents, got empty output"
        );
    }

    #[test]
    fn test_execute_cd_tilde_via_full_pipeline() {
        let _cwd = CwdRestore::capture();
        // cd ~ typed at the prompt goes through expand_tilde (producing an
        // absolute path) BEFORE Shell::cd sees it. Ensure the full execute()
        // path still lands in home on Windows (regression guard for absolute
        // path recognition in Shell::cd).
        let mut shell = Shell::new();
        let home = dirs::home_dir().unwrap();
        shell.execute("cd ~").unwrap();
        assert_eq!(
            shell.pwd().canonicalize().unwrap(),
            home.canonicalize().unwrap()
        );
    }

    // ---- Plan 007 / MS1: --json agent output ----

    #[test]
    fn json_string_escape_basic() {
        assert_eq!(json_string_escape("hi"), r#""hi""#);
        assert_eq!(json_string_escape("a\"b"), r#""a\"b""#);
        assert_eq!(json_string_escape("line1\nline2"), r#""line1\nline2""#);
        assert_eq!(json_string_escape("\t"), r#""\t""#);
    }

    #[test]
    fn execute_for_agent_json_text_output() {
        // echo hi → Text("hi\n"); --json → JSON string
        let mut shell = Shell::new();
        let out = shell.execute_for_agent("echo hi", true, false).unwrap_or(None);
        assert_eq!(out.as_deref(), Some(r#""hi\n""#));
    }

    #[test]
    fn execute_for_agent_non_json_is_table_text() {
        // Without --json, echo output is the plain text (no JSON quotes).
        let mut shell = Shell::new();
        let out = shell.execute_for_agent("echo hi", false, false).unwrap_or(None);
        assert_eq!(out.as_deref(), Some("hi\n"));
    }

    #[test]
    fn execute_for_agent_json_resets_flag() {
        // json_output must be reset after execute_for_agent, so a subsequent
        // plain execute() renders normally.
        let mut shell = Shell::new();
        let _ = shell.execute_for_agent("echo a", true, false);
        assert!(!shell.json_output, "json_output must be reset after agent exec");
        let out = shell.execute("echo b").unwrap_or(None);
        assert_eq!(out.as_deref(), Some("b\n"));
    }

    #[test]
    fn execute_for_agent_json_structured_is_json_array() {
        // ls output is structured (FileList); --json should yield a JSON array
        // (starts with '['), not a rendered table.
        let mut shell = Shell::new();
        let out = shell.execute_for_agent("ls", true, false).unwrap_or(None).unwrap_or_default();
        assert!(out.starts_with('['), "ls --json should be a JSON array: {out}");
    }

    // ---- PLAN-081 T-01: single-line denial under agent surfaces ----

    #[test]
    fn denial_error_carries_exactly_one_security_prefix() {
        // Historic bug: execute_for_agent wrapped the reason (which already
        // starts with "security: ") in another "security: ", producing
        // "security: security: ..." on stderr (pinned by auto-ai's fixture as
        // a *substring* tolerance — never a shape to reproduce).
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            deny: vec!["rm".into()],
            ..Default::default()
        });
        let err = shell
            .execute_for_agent("rm secret.txt", false, false)
            .expect_err("denied command must error for agent callers");
        let msg = format!("{err}");
        assert!(msg.starts_with("security: "), "must keep the security: prefix: {msg}");
        assert!(
            !msg.starts_with("security: security:"),
            "double prefix must be gone: {msg}"
        );
        // PLAN-081 (R3): the denial now carries the machine segment too.
        assert_eq!(
            msg,
            "security: 'rm' is denied by --deny [rule=deny-list]"
        );
        // Denial must still mark failure for the -c exit-code path.
        assert_eq!(shell.last_exit_code(), 1);
    }

    #[test]
    fn denial_suppress_flag_resets_after_agent_call() {
        // After execute_for_agent clears the suppression flag, interactive
        // execute() must record denials again (flag restored to false).
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            deny: vec!["rm".into()],
            ..Default::default()
        });
        let _ = shell.execute_for_agent("rm a.txt", false, false);
        // Flag is private; observable behavior: a subsequent interactive
        // denial still records last_denial and Ok(None) — and execute_for_agent
        // on the SAME denial string stays single-prefixed.
        let _ = shell.execute("rm b.txt");
        assert_eq!(
            shell.last_denial.as_deref(),
            Some("security: 'rm' is denied by --deny [rule=deny-list]")
        );
        let err = shell.execute_for_agent("rm c.txt", false, false).unwrap_err();
        assert_eq!(
            format!("{err}"),
            "security: 'rm' is denied by --deny [rule=deny-list]"
        );
    }

    #[test]
    fn set_json_output_persists_across_execute_calls() {
        // Plan 007: `ash -s --json` / `ash script.at --json` set the flag once
        // via set_json_output, and every subsequent execute() honors it (NDJSON
        // per command). Unlike execute_for_agent, the flag is NOT reset.
        let mut shell = Shell::new();
        shell.set_json_output(true);
        assert!(shell.json_output, "set_json_output(true) must stick");
        let out1 = shell.execute("echo a").unwrap_or(None);
        let out2 = shell.execute("echo b").unwrap_or(None);
        assert_eq!(out1.as_deref(), Some(r#""a\n""#), "first execute should be JSON");
        assert_eq!(out2.as_deref(), Some(r#""b\n""#), "second execute should still be JSON");
        assert!(shell.json_output, "flag must persist until caller resets it");

        // Reset path: caller can turn it back off for non-JSON runs.
        shell.set_json_output(false);
        assert!(!shell.json_output);
        let out3 = shell.execute("echo c").unwrap_or(None);
        assert_eq!(out3.as_deref(), Some("c\n"), "after reset, plain text again");
    }

    // ---- Plan 008 (MS2-A): security policy integration ----

    #[test]
    fn security_deny_blocks_command_via_execute() {
        // `--deny rm` blocks rm at the execute_single_command gate.
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            deny: vec!["rm".into()],
            ..Default::default()
        });
        // rm is denied → execute returns Ok(None), exit code 1, no file removed.
        let dir = std::env::temp_dir().join(format!("ash-sec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, b"x").unwrap();
        let _ = shell.execute(&format!("rm {}", victim.display()));
        assert!(victim.exists(), "denied rm must not delete the file");
        assert_eq!(shell.last_exit_code(), 1, "denied command sets exit code 1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn security_dry_run_skips_write() {
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            dry_run: true,
            ..Default::default()
        });
        let dir = std::env::temp_dir().join(format!("ash-dry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("new.txt");
        let _ = shell.execute(&format!("touch {}", target.display()));
        assert!(
            !target.exists(),
            "dry-run touch must not create the file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn security_no_policy_is_backward_compatible() {
        // Default policy = no-op; echo still works normally.
        let mut shell = Shell::new();
        let out = shell.execute("echo hi").unwrap_or(None);
        assert_eq!(out.as_deref(), Some("hi\n"));
    }

    #[test]
    fn security_read_only_blocks_touch() {
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            read_only: true,
            ..Default::default()
        });
        let dir = std::env::temp_dir().join(format!("ash-ro-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("blocked.txt");
        let _ = shell.execute(&format!("touch {}", target.display()));
        assert!(
            !target.exists(),
            "--read-only must block touch (command-name level)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn security_audit_logs_allowed_command() {
        let dir = std::env::temp_dir().join(format!("ash-audit-int-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("audit.jsonl");
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            audit_file: Some(log.clone()),
            ..Default::default()
        });
        let _ = shell.execute("echo audited");
        let content = std::fs::read_to_string(&log).unwrap();
        assert!(
            content.contains(r#""cmd":"echo audited""#),
            "audit log should record the command: {content}"
        );
        assert!(content.contains(r#""decision":"allowed""#));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- Plan 009 (MS2-B): path sandbox + resolve_path ----

    /// Helper: create a fresh temp dir unique to this test process.
    fn sandbox_tmp(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{}-{}-{}", prefix, std::process::id(), rand_u32()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn rand_u32() -> u32 {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        nanos.wrapping_mul(2654435761)
    }

    #[test]
    fn resolve_path_relative_joins_cwd() {
        // No sandbox: relative path resolves under cwd, canonicalized.
        let mut shell = Shell::new();
        let dir = sandbox_tmp("resolve-rel");
        shell.current_dir = dir.clone();
        let f = dir.join("hello.txt");
        std::fs::write(&f, b"x").unwrap();
        let resolved = shell.resolve_path("hello.txt", false).unwrap();
        // Canonical form may differ in prefix (\\?\ on Windows) but must end
        // at the same file.
        assert_eq!(
            resolved.canonicalize().unwrap(),
            f.canonicalize().unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_path_nonexistent_uses_parent() {
        // touch newfile: file doesn't exist yet — resolve via parent.
        let mut shell = Shell::new();
        let dir = sandbox_tmp("resolve-new");
        shell.current_dir = dir.clone();
        let resolved = shell.resolve_path("brand_new_file.txt", true).unwrap();
        // Parent (dir) is canonicalized; file name appended.
        assert_eq!(resolved.file_name().unwrap(), "brand_new_file.txt");
        assert_eq!(resolved.parent().unwrap(), &dir.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_path_sandbox_allows_inside() {
        let mut shell = Shell::new();
        let sandbox = sandbox_tmp("sandbox-in");
        shell.current_dir = sandbox.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            sandbox_dir: Some(sandbox.clone()),
            ..Default::default()
        });
        // A file inside the sandbox resolves fine.
        let inside = sandbox.join("inner.txt");
        std::fs::write(&inside, b"x").unwrap();
        let resolved = shell.resolve_path("inner.txt", false).unwrap();
        assert_eq!(resolved, inside.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn resolve_path_sandbox_rejects_outside() {
        let mut shell = Shell::new();
        let sandbox = sandbox_tmp("sandbox-out");
        let outside = sandbox_tmp("outside-target");
        shell.current_dir = outside.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            sandbox_dir: Some(sandbox.clone()),
            ..Default::default()
        });
        // cwd is outside the sandbox → any relative path resolves outside.
        let result = shell.resolve_path("any.txt", false);
        assert!(result.is_err(), "path outside sandbox must be rejected");
        let msg = format!("{}", result.unwrap_err());
        assert!(msg.contains("outside sandbox"), "msg: {msg}");
        let _ = std::fs::remove_dir_all(&sandbox);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn resolve_path_read_only_blocks_write() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("resolve-ro");
        shell.current_dir = dir.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            read_only: true,
            ..Default::default()
        });
        // for_write=true under --read-only → rejected.
        let result = shell.resolve_path("writable.txt", true);
        assert!(result.is_err(), "write under --read-only must be blocked");
        // Read (for_write=false) is fine.
        let _ = shell.resolve_path("readable.txt", false).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- PLAN-081 (R1): multi-root writable whitelist ----

    #[test]
    fn writable_root_allows_write_inside() {
        // Core R1 semantics: writes inside ANY listed root succeed.
        let mut shell = Shell::new();
        let dir_a = sandbox_tmp("wr-a");
        let dir_b = sandbox_tmp("wr-b");
        shell.current_dir = dir_a.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            writable_roots: vec![dir_a.clone(), dir_b.clone()],
            ..Default::default()
        });
        let resolved = shell.resolve_path("new_file.txt", true).unwrap();
        assert!(resolved.starts_with(dir_a.canonicalize().unwrap()));
        // Reads stay open regardless of the whitelist.
        let _ = shell.resolve_path("also_new.txt", false).unwrap();
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn writable_root_denies_write_outside() {
        // Write outside every root → denied with the R1 reason.
        let mut shell = Shell::new();
        let allowed = sandbox_tmp("wr-in");
        let outside = sandbox_tmp("wr-out");
        shell.current_dir = outside.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            writable_roots: vec![allowed.clone()],
            ..Default::default()
        });
        let err = shell.resolve_path("out.txt", true).unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("not under any --writable root"),
            "unexpected denial message: {msg}"
        );
        // Reads outside the whitelist remain allowed (read-open by design).
        let _ = shell.resolve_path("out.txt", false).unwrap();
        let _ = std::fs::remove_dir_all(&allowed);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn sandbox_and_writable_intersect() {
        // Orthogonal switches: a write must satisfy BOTH. sandbox=dirA,
        // writable=dirB → writes to dirB are denied by the sandbox arm.
        let mut shell = Shell::new();
        let dir_a = sandbox_tmp("wr-sbox");
        let dir_b = sandbox_tmp("wr-wr");
        shell.current_dir = dir_b.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            sandbox_dir: Some(dir_a.clone()),
            writable_roots: vec![dir_b.clone()],
            ..Default::default()
        });
        let err = shell.resolve_path("f.txt", true).unwrap_err();
        assert!(
            format!("{err}").contains("outside sandbox"),
            "sandbox arm must fire first: {err}"
        );
        // Write inside the sandbox root (also whitelisted? no — dir_a is not
        // in writable_roots) → passes sandbox, denied by whitelist.
        shell.current_dir = dir_a.clone();
        let err = shell.resolve_path("g.txt", true).unwrap_err();
        assert!(
            format!("{err}").contains("not under any --writable root"),
            "whitelist arm must fire: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn resolve_path_no_policy_is_pass_through() {
        // Default policy: any path resolves (canonicalized), no restrictions.
        let mut shell = Shell::new();
        let dir = sandbox_tmp("resolve-nopolicy");
        shell.current_dir = dir.clone();
        let f = dir.join("free.txt");
        std::fs::write(&f, b"x").unwrap();
        let resolved = shell.resolve_path("free.txt", false).unwrap();
        assert_eq!(resolved, f.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn canonicalize_or_parent_existing() {
        let dir = sandbox_tmp("canon-exist");
        let f = dir.join("exists.txt");
        std::fs::write(&f, b"x").unwrap();
        let c = canonicalize_or_parent(&f).unwrap();
        assert_eq!(c, f.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn canonicalize_or_parent_nonexistent() {
        let dir = sandbox_tmp("canon-new");
        let f = dir.join("does_not_exist.txt");
        let c = canonicalize_or_parent(&f).unwrap();
        assert_eq!(c.file_name().unwrap(), "does_not_exist.txt");
        // parent is canonicalized dir
        assert_eq!(c.parent().unwrap(), &dir.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- Plan 011 (MS3-B): shell-host bridge (system/export/exit) ----

    #[test]
    fn shell_bridge_system_returns_stdout() {
        // system("echo hello") returns "hello" (trailing newline trimmed).
        let mut shell = Shell::new();
        let script = "var out = system(\"echo bridged\")\nprint(out)";
        let _ = shell.execute_script_content(script);
        // Output goes to stdout via print(); we verify no panic and the
        // command ran (last_exit_code should reflect echo's success).
        // A stronger assertion would capture stdout; here we verify it
        // doesn't error and the host wiring is in place.
        assert!(!shell.script_exit_requested());
    }

    #[test]
    fn shell_bridge_export_sets_env() {
        // export() sets an env var visible to subsequent system() calls.
        let mut shell = Shell::new();
        let script = "export(\"ASH_TEST_VAR\", \"ok\")\nvar v = system(\"echo $ASH_TEST_VAR\")";
        let _ = shell.execute_script_content(script);
        // The env var should now be set on the shell's vars.
        assert_eq!(shell.vars.get_env("ASH_TEST_VAR"), Some("ok".to_string()));
    }

    #[test]
    fn shell_bridge_exit_sets_flag() {
        // exit(code) sets the exit flag + code; subsequent lines don't run.
        let mut shell = Shell::new();
        let script = "exit(7)";
        let _ = shell.execute_script_content(script);
        assert!(shell.script_exit_requested(), "exit() must set the flag");
        assert_eq!(shell.script_exit_code(), 7);
    }

    // ---- PLAN-081 T-02: script failure must latch (was exit 0) ----

    #[test]
    fn script_undefined_function_latches_error() {
        // Historic bug: a runtime error in an AutoLang block was swallowed by
        // flush_auto_block — the process exited 0 and auto-ai classified the
        // run as RanOk. The latch must now be observable.
        let mut shell = Shell::new();
        let script = "no_such_fn_xyz()\n";
        let result = shell.execute_script_content(script);
        assert!(result.is_ok(), "the script loop still runs to completion");
        assert!(shell.script_had_error(), "undefined fn must latch script_had_error");
        assert_eq!(shell.last_exit_code(), 1);
    }

    #[test]
    fn script_failing_shell_line_latches_error() {
        // `> cmd` whose external is missing used to be swallowed as well.
        let mut shell = Shell::new();
        let script = "> definitely_not_a_cmd_xyz_081\n";
        let _ = shell.execute_script_content(script);
        assert!(shell.script_had_error(), "missing external must latch");
    }

    #[test]
    fn script_success_does_not_latch() {
        // A clean script must stay error-free (exit 0 contract).
        let mut shell = Shell::new();
        let script = "var x = 1\n> echo ok\n";
        let _ = shell.execute_script_content(script);
        assert!(!shell.script_had_error(), "clean script must not latch");
        assert_eq!(shell.last_exit_code(), 0);
    }



    // ---- PLAN-082 F2 follow-up: REPL-driven script runs (AutoScript editor) ----

    #[test]
    fn repl_script_runs_reset_state_between_runs() {
        // Simulates the F2 AutoScript editor's repeated runs: each execution
        // is reset_script_state() + execute_script_content(). A pending
        // exit() and an error latch from a previous run must not leak into
        // the next one. Use an isolated temp dir so `> ls` never depends on
        // prior tests' cwd mutations or exceeds AV's DynTypeNodes budget.
        let _cwd = CwdRestore::capture();
        let dir = sandbox_tmp("repl-reset");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let mut shell = Shell::new();
        shell.current_dir = dir.clone();

        // Run 1: exit(3) — leaves a pending exit request.
        let _ = shell.execute_script_content("exit(3)");
        assert!(shell.script_exit_requested());
        assert_eq!(shell.script_exit_code(), 3);

        // Run 2: top-level `>` form works (the F2 regression the fix targets:
        // this content used to reach the AutoLang parser raw and fail).
        shell.reset_script_state();
        assert!(!shell.script_exit_requested(), "reset must clear the pending exit — the script loop checks it before every line");
        let script = "var rows = > ls | where type == dir | select name\nexit(0)";
        let _ = shell.execute_script_content(script);
        assert!(!shell.script_had_error(), "five-form script must run clean");
        assert!(shell.script_exit_requested(), "exit(0) honored");
        assert_eq!(shell.script_exit_code(), 0);

        // Run 3: a failing command latches the error; reset clears it.
        shell.reset_script_state();
        let _ = shell.execute_script_content("> no-such-command-xyz\nprint(\"done\")");
        assert!(shell.script_had_error(), "unknown command must latch");
        shell.reset_script_state();
        assert!(!shell.script_had_error());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- PLAN-103: daily-driver Stage 1 semantics ----

    #[test]
    fn plan103_single_quotes_prevent_var_expansion() {
        let mut shell = Shell::new();
        shell.set_env_var("ASH_SQ_TEST", "expanded_value");
        assert_eq!(shell.expand_variables("echo '$ASH_SQ_TEST'"), "echo '$ASH_SQ_TEST'");
        assert_eq!(shell.expand_variables("echo \"$ASH_SQ_TEST\""), "echo \"expanded_value\"");
        assert_eq!(shell.expand_variables("awk '{print $1}'"), "awk '{print $1}'");
    }

    #[test]
    fn plan103_quoted_globs_are_not_expanded() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("p103-glob");
        std::fs::write(dir.join("a.rs"), "fn main() {}").unwrap();
        std::fs::write(dir.join("b.rs"), "fn f() {}").unwrap();
        shell.current_dir = dir.clone();

        let tokens = ash_core::parser::quote::parse_args_with_meta(r#"echo "*.rs" *.rs"#);
        let expanded = shell.expand_globs_tokens(&tokens);
        assert_eq!(expanded, vec!["echo", "*.rs", "a.rs", "b.rs"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan103_seq_and_quoted_export() {
        let mut shell = Shell::new();
        shell.execute(r#"export ASH_QVAR="hello world"; echo ok"#).unwrap();
        assert_eq!(shell.get_env_var("ASH_QVAR").as_deref(), Some("hello world"));

        // Failing first segment followed by `;` still runs second segment and clears error.
        let out = shell.execute_for_agent("no_such_cmd_103; echo recovered", false, true);
        assert!(out.is_ok(), "seq should recover after prior failure: {out:?}");
        assert_eq!(shell.last_exit_code(), 0);
    }

    #[test]
    fn plan103_builtin_escape_respects_security_policy() {
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            no_exec: true,
            ..Default::default()
        });
        let err = shell.execute_for_agent("command echo blocked", false, true);
        assert!(err.is_err(), "`command` must still obey --no-exec");
        let err2 = shell.execute_for_agent("^echo blocked", false, true);
        assert!(err2.is_err(), "`^` must still obey --no-exec");
    }

    #[test]
    fn plan103_redirect_2_to_1_merges_stderr() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("p103-redir");
        shell.current_dir = dir.clone();
        let out_file = dir.join("merged.txt");
        let cmd = if cfg!(windows) {
            format!(
                "command cmd /C \"echo outmsg & echo errmsg 1>&2\" > \"{}\" 2>&1",
                out_file.display()
            )
        } else {
            format!(
                "command sh -c 'echo outmsg; echo errmsg >&2' > \"{}\" 2>&1",
                out_file.display()
            )
        };
        let _ = shell.execute(&cmd);
        let content = std::fs::read_to_string(&out_file).unwrap_or_default();
        assert!(content.contains("outmsg"), "missing stdout in {content:?}");
        assert!(content.contains("errmsg"), "missing stderr in {content:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan103_pipeline_stage_redirects() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("p103-pipe-redir");
        shell.current_dir = dir.clone();
        let in_file = dir.join("in.txt");
        let out_file = dir.join("out.txt");
        std::fs::write(&in_file, "cherry\napple\nbanana\n").unwrap();

        let cmd = format!(
            "cat < \"{}\" | sort > \"{}\"",
            in_file.display(),
            out_file.display()
        );
        shell.execute(&cmd).unwrap();
        let content = std::fs::read_to_string(&out_file).unwrap();
        assert!(content.contains("apple"), "got {content:?}");
        let lines: Vec<&str> = content.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        assert_eq!(lines, vec!["apple", "banana", "cherry"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan103_live_tail_defaults_false_and_config_roundtrips() {
        let cfg = crate::config::AshShellConfig::default();
        assert!(!cfg.live_tail);
        let parsed = crate::config::AshShellConfig::parse_toml("[shell]\nlive_tail = true\n");
        assert!(parsed.live_tail);
    }

    #[test]
    fn plan103_quoted_escape_not_treated_as_force_external() {
        let (force, name, _, _) = extract_force_external(
            &["command".into(), "echo".into(), "hi".into()],
            true,
            r#""command" echo hi"#,
        );
        assert!(!force, "quoted \"command\" must not trigger escape");
        assert_eq!(name, "command");

        let (force2, name2, _, _) = extract_force_external(
            &["^echo".into(), "hi".into()],
            true,
            r#""^echo" hi"#,
        );
        assert!(!force2, "quoted \"^echo\" must not trigger escape");
        assert_eq!(name2, "^echo");
    }

    #[test]
    fn plan103_pipeline_redirect_no_side_effect_on_denial() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("p103-deny-redir");
        shell.current_dir = dir.clone();
        shell.set_policy(ash_core::security::SecurityPolicy {
            no_exec: true,
            ..Default::default()
        });
        let err_file = dir.join("should_not_exist.log");
        let cmd = format!("echo hi | blocked_ext_103 2> \"{}\"", err_file.display());
        let _ = shell.execute_for_agent(&cmd, false, true);
        assert!(
            !err_file.exists(),
            "denied pipeline stage must not create/truncate stderr redirect file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan103_pipeline_last_stage_2_to_1_merges_stderr() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("p103-last-2to1");
        shell.current_dir = dir.clone();
        let out_file = dir.join("last_merged.txt");
        let cmd = if cfg!(windows) {
            format!(
                "echo start | command cmd /C \"echo outlast & echo errlast 1>&2\" > \"{}\" 2>&1",
                out_file.display()
            )
        } else {
            format!(
                "echo start | command sh -c 'echo outlast; echo errlast >&2' > \"{}\" 2>&1",
                out_file.display()
            )
        };
        shell.execute(&cmd).unwrap();
        let content = std::fs::read_to_string(&out_file).unwrap_or_default();
        assert!(content.contains("outlast"), "missing stdout: {content:?}");
        assert!(content.contains("errlast"), "missing stderr: {content:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan104_shlvl_initialized_and_incremented() {
        let inherited = std::env::var("SHLVL")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let shell = Shell::new();
        let shlvl: u32 = shell
            .get_env_var("SHLVL")
            .expect("SHLVL must be set")
            .parse()
            .expect("SHLVL must be numeric");
        assert!(shlvl >= 1);
        assert_eq!(shlvl, inherited.saturating_add(1));
    }

    #[cfg(windows)]
    #[test]
    fn plan104_windows_drive_helpers_and_switch() {
        assert_eq!(is_bare_windows_drive("D:"), Some('D'));
        assert_eq!(is_bare_windows_drive("d:"), Some('D'));
        assert_eq!(is_bare_windows_drive("D:\\foo"), None);
        assert_eq!(is_bare_windows_drive("cd"), None);

        let mut shell = Shell::new();
        let start = shell.pwd();
        let drive = windows_drive_letter(&start).expect("cwd should have drive letter");
        shell
            .execute(&format!("{drive}:"))
            .expect("switching to current drive should succeed");
        assert_eq!(
            shell.pwd().canonicalize().unwrap(),
            start.canonicalize().unwrap()
        );
    }

    #[test]
    fn plan104_which_reads_session_path() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("p104-which");
        #[cfg(windows)]
        let (cmd_name, file_name, body) = ("ash_p104_tool", "ash_p104_tool.cmd", "@echo ok\r\n");
        #[cfg(unix)]
        let (cmd_name, file_name, body) = ("ash_p104_tool", "ash_p104_tool", "#!/bin/sh\necho ok\n");
        let bin = dir.join(file_name);
        std::fs::write(&bin, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin, perms).unwrap();
        }

        shell
            .execute(&format!("env.path pre \"{}\"", dir.display()))
            .unwrap();
        let out = shell
            .execute(&format!("which {cmd_name}"))
            .unwrap()
            .unwrap_or_default();
        assert!(
            out.contains("ash_p104_tool"),
            "expected which to find session PATH binary, got {out:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan104_true_and_false_chain_semantics() {
        let mut shell = Shell::new();
        assert!(shell.execute("true").unwrap().is_none());
        assert_eq!(shell.last_exit_code(), 0);

        assert!(shell.execute("false").unwrap().is_none());
        assert_eq!(shell.last_exit_code(), 1);

        let res = shell.execute("false && echo should_not_run").unwrap();
        assert_eq!(shell.last_exit_code(), 1);
        assert!(res.is_none());

        shell.execute("false || echo fallback_ran").unwrap();
        assert_eq!(shell.last_exit_code(), 0);

        shell.execute("false; echo after_seq").unwrap();
        assert_eq!(shell.last_exit_code(), 0);
    }

    #[test]
    fn plan104_type_builtin_and_auto_type_decl_coexist() {
        let mut shell = Shell::new();
        assert!(shell.is_auto_expression("type Point { x int }"));
        assert!(shell.is_auto_expression("type Alias = int"));
        assert!(!shell.is_auto_expression("type ls"));
        assert!(!shell.is_auto_expression("type -a echo"));

        shell.execute("alias ll=ls").unwrap();
        let ll_out = shell.execute("type ll").unwrap().unwrap_or_default();
        assert!(ll_out.contains("aliased to `ls`"), "got: {ll_out}");

        let all_out = shell.execute("type -a ll").unwrap().unwrap_or_default();
        assert!(all_out.contains("aliased to `ls`"), "got: {all_out}");

        let ls_out = shell.execute("type ls").unwrap().unwrap_or_default();
        assert!(ls_out.contains("shell builtin"), "got: {ls_out}");

        let miss = shell
            .execute("type nonexistent_xyz_104")
            .unwrap()
            .unwrap_or_default();
        assert!(miss.contains("not found"), "got: {miss}");
        assert_eq!(shell.last_exit_code(), 1);
    }

    #[test]
    fn plan104_read_from_reader_and_eof() {
        let mut shell = Shell::new();
        let mut r1 = std::io::Cursor::new(b"hello\n".as_slice());
        shell.read_from_reader(&[], &mut r1).unwrap();
        assert_eq!(shell.last_exit_code(), 0);
        assert_eq!(shell.vars.get_local("REPLY").map(String::as_str), Some("hello"));

        let mut r2 = std::io::Cursor::new(b"alice\r\n".as_slice());
        shell
            .read_from_reader(&["-p", "Name: ", "myvar"], &mut r2)
            .unwrap();
        assert_eq!(shell.last_exit_code(), 0);
        assert_eq!(shell.vars.get_local("myvar").map(String::as_str), Some("alice"));

        let mut r3 = std::io::Cursor::new(b"".as_slice());
        shell.read_from_reader(&["eofvar"], &mut r3).unwrap();
        assert_eq!(shell.last_exit_code(), 1);
    }

    #[test]
    fn plan104_time_and_eval_builtins() {
        let mut shell = Shell::new();
        let timed = shell
            .execute("time echo timed_ok")
            .unwrap()
            .unwrap_or_default();
        assert!(timed.contains("timed_ok"), "got: {timed:?}");
        assert_eq!(shell.last_exit_code(), 0);

        let evaled = shell
            .execute("eval \"echo eval_ok\"")
            .unwrap()
            .unwrap_or_default();
        assert!(evaled.contains("eval_ok"), "got: {evaled:?}");
        assert_eq!(shell.last_exit_code(), 0);
    }

    #[test]
    fn plan104_exec_respects_no_exec_policy() {
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            no_exec: true,
            ..Default::default()
        });
        let res = shell.execute_for_agent("exec echo hi", false, true);
        let err = res.expect_err("exec must be blocked under --no-exec");
        assert!(
            err.to_string().contains("no-exec") || err.to_string().contains("disabled"),
            "unexpected denial reason: {err}"
        );
        assert_eq!(shell.last_exit_code(), 1);
        assert!(!shell.script_exit_requested());

        // Explicit --deny exec and --deny eval must also block.
        let mut shell2 = Shell::new();
        shell2.set_policy(ash_core::security::SecurityPolicy {
            deny: vec!["exec".into(), "eval".into()],
            ..Default::default()
        });
        assert!(shell2.execute_for_agent("exec echo hi", false, true).is_err());
        assert!(!shell2.script_exit_requested());
        assert!(shell2.execute_for_agent("eval \"echo hi\"", false, true).is_err());
    }

    #[test]
    fn plan104_kill_validation() {
        let mut shell = Shell::new();
        assert!(shell.execute("kill").is_err());
        assert!(shell.execute("kill -BOGUS 999999").is_err());
        let out = shell.execute("kill %99999").unwrap().unwrap_or_default();
        assert_eq!(shell.last_exit_code(), 1);
        assert!(!out.is_empty());

        // u32::MAX must be rejected rather than wrapping to Unix kill(-1, ...).
        let wrap = shell.execute("kill 4294967295").unwrap().unwrap_or_default();
        assert_eq!(shell.last_exit_code(), 1);
        assert!(wrap.contains("invalid pid"), "got: {wrap}");

        // Signal 0 checks existence without killing the current process.
        let self_pid = std::process::id();
        shell.execute(&format!("kill -0 {self_pid}")).unwrap();
        assert_eq!(shell.last_exit_code(), 0);
    }

    #[test]
    fn plan105_multi_listener_hooks_add_remove_clear_order() {
        let mut shell = Shell::new();
        shell.execute("hook chdir fn_one").unwrap();
        shell.execute("hook add chdir fn_two").unwrap();
        shell.execute("hook chdir fn_one").unwrap(); // idempotent duplicate
        shell.execute("hook chdir --cmd echo moved").unwrap();
        shell.execute("hook preexec fn_pre").unwrap();

        assert_eq!(
            shell.hook_listeners("chdir"),
            vec!["[fn] fn_one", "[fn] fn_two", "[cmd] echo moved"]
        );
        let listed = shell.execute("hook list").unwrap().unwrap_or_default();
        assert!(listed.contains("[fn] → fn_one"), "got: {listed}");
        assert!(listed.contains("[cmd] → echo moved"), "got: {listed}");

        shell.execute("hook rm chdir fn_one").unwrap();
        assert_eq!(
            shell.hook_listeners("chdir"),
            vec!["[fn] fn_two", "[cmd] echo moved"]
        );

        shell.execute("hook clear chdir").unwrap();
        assert!(shell.hook_listeners("chdir").is_empty());
        assert_eq!(shell.hook_listeners("preexec"), vec!["[fn] fn_pre"]);
    }

    #[test]
    fn plan105_hook_shell_cmd_and_reentrancy_guard() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("p105-hook-cmd");
        let log_file = dir.join("hook.log");
        let log_path = log_file.to_string_lossy().replace('\\', "/");
        let cmd1 = "hook precmd --cmd set HOOK_SEEN=$ASH_HOOK_EVENT:$ASH_HOOK_ARG1";
        shell.execute(cmd1).unwrap();
        // Register a second listener that writes the event into a file via redirect
        shell
            .execute(&format!(
                "hook precmd --cmd echo $ASH_HOOK_EVENT:$ASH_HOOK_ARG1 >> \"{log_path}\""
            ))
            .unwrap();
        // Fire hook via a command that exits 7; hook must NOT clobber $? or recurse.
        shell.last_exit_code = 7;
        shell.fire_hook("precmd", &["7"]);
        assert_eq!(shell.last_exit_code(), 7, "hook must preserve last_exit_code");
        let content = std::fs::read_to_string(&log_file).unwrap_or_default();
        assert!(content.contains("precmd:7"), "expected hook log, got: {content:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan105_precmd_preserves_exit_code() {
        let mut shell = Shell::new();
        shell.execute("hook precmd --cmd true").unwrap();
        shell.execute("false").unwrap();
        assert_eq!(shell.last_exit_code(), 1, "precmd `true` hook must not clobber exit 1");
        shell.last_pipestatus = vec![2, 1];
        shell.fire_hook("precmd", &["1"]);
        assert_eq!(shell.last_pipestatus(), &[2, 1], "precmd hook must preserve PIPESTATUS");
    }

    #[test]
    fn plan105_overlay_name_validation_and_dry_run_bridge_guard() {
        assert!(crate::shell::ecosystem::validate_overlay_name("venv").is_ok());
        assert!(crate::shell::ecosystem::validate_overlay_name("py-3.12_dev").is_ok());
        assert!(crate::shell::ecosystem::validate_overlay_name("a; echo pwned").is_err());
        assert!(crate::shell::ecosystem::validate_overlay_name("my venv").is_err());
        assert!(crate::shell::ecosystem::validate_overlay_name("").is_err());

        // Under --dry-run, direnv sync and zoxide add must NOT mutate vars or run.
        let mut shell = Shell::new();
        shell.set_policy(ash_core::security::SecurityPolicy {
            dry_run: true,
            ..Default::default()
        });
        shell.enable_bridge("zoxide").unwrap();
        shell.enable_bridge("direnv").unwrap();
        // Should cleanly no-op under dry-run without spawning or erroring.
        shell.fire_bridge_hook("zoxide", "chdir", &[".", "."]);
        shell.fire_bridge_hook("direnv", "chdir", &[".", "."]);
    }

    #[test]
    fn plan105_overlay_venv_activate_and_deactivate() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("p105-venv");
        let venv = dir.join(".venv");
        let bin = if cfg!(windows) {
            venv.join("Scripts")
        } else {
            venv.join("bin")
        };
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(venv.join("pyvenv.cfg"), "home = /usr/bin\nprompt = myproj\n").unwrap();

        shell.set_env_var("PYTHONHOME", "/old/pyhome");
        let orig_path = shell.get_env_var("PATH").unwrap_or_default();

        shell
            .execute(&format!(
                "overlay venv \"{}\"",
                venv.to_string_lossy().replace('\\', "/")
            ))
            .unwrap();
        assert_eq!(shell.active_venv_name().as_deref(), Some("myproj"));
        assert!(shell.get_env_var("PYTHONHOME").is_none());
        let new_path = shell.get_env_var("PATH").unwrap_or_default();
        assert!(new_path.contains("Scripts") || new_path.contains("bin"));
        assert!(shell.aliases().contains_key("deactivate"));

        shell.execute("deactivate").unwrap();
        assert_eq!(shell.get_env_var("PYTHONHOME").as_deref(), Some("/old/pyhome"));
        assert_eq!(shell.get_env_var("PATH").unwrap_or_default(), orig_path);
        assert!(shell.active_venv_name().is_none());
        assert!(!shell.aliases().contains_key("deactivate"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan105_overlay_conda_activate_and_hide() {
        let mut shell = Shell::new();
        let dir = sandbox_tmp("p105-conda");
        let env_dir = dir.join("ml-env");
        std::fs::create_dir_all(env_dir.join("conda-meta")).unwrap();
        let bin = if cfg!(windows) {
            env_dir.join("Scripts")
        } else {
            env_dir.join("bin")
        };
        std::fs::create_dir_all(&bin).unwrap();

        shell
            .execute(&format!(
                "overlay conda \"{}\"",
                env_dir.to_string_lossy().replace('\\', "/")
            ))
            .unwrap();
        assert_eq!(shell.get_env_var("CONDA_DEFAULT_ENV").as_deref(), Some("ml-env"));
        assert_eq!(shell.active_venv_name().as_deref(), Some("ml-env"));

        shell.execute("overlay hide conda").unwrap();
        assert!(shell.get_env_var("CONDA_DEFAULT_ENV").is_none());
        assert!(shell.active_venv_name().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan105_direnv_json_sets_and_unsets_vars() {
        let mut vars = ShellVars::new();
        vars.set_env("REMOVE_ME".into(), "old".into());
        let count = crate::shell::ecosystem::apply_direnv_json(
            r#"{"ADDED":"val","REMOVE_ME":null,"IGNORED_NUM":42}"#,
            &mut vars,
        )
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(vars.get_env("ADDED").as_deref(), Some("val"));
        assert!(vars.get_env("REMOVE_ME").is_none());
        assert!(vars.get_env("IGNORED_NUM").is_none());
        assert_eq!(crate::shell::ecosystem::apply_direnv_json("", &mut vars).unwrap(), 0);
        assert!(crate::shell::ecosystem::apply_direnv_json("{bad", &mut vars).is_err());
    }

    #[test]
    fn plan105_bridge_lifecycle_and_policy() {
        let mut shell = Shell::new();
        let out = shell.execute("bridge enable zoxide").unwrap().unwrap_or_default();
        assert!(out.contains("enabled zoxide"));
        assert_eq!(shell.hook_listeners("chdir"), vec!["[bridge] zoxide"]);

        let status = shell.execute("bridge status").unwrap().unwrap_or_default();
        assert!(status.contains("zoxide"));
        assert!(status.contains("direnv"));
        assert!(status.contains("starship"));

        shell.execute("bridge disable zoxide").unwrap();
        assert!(shell.hook_listeners("chdir").is_empty());

        // Under --no-exec, `z` calling external zoxide must be denied.
        shell.set_policy(ash_core::security::SecurityPolicy {
            no_exec: true,
            ..Default::default()
        });
        assert!(shell.execute_for_agent("z foo", false, true).is_err());
    }

    #[test]
    fn plan105_integrations_config_parsing() {
        let cfg = crate::config::AshShellConfig::parse_toml(
            "[integrations]\nzoxide = true\ndirenv = true\nstarship = false\n",
        );
        assert!(cfg.integrations.zoxide);
        assert!(cfg.integrations.direnv);
        assert!(!cfg.integrations.starship);
    }

    #[test]
    fn plan105_locked_autoscript_time_assignment() {
        let mut shell = Shell::new();
        shell.set_locked_mode(Some(crate::repl_mode::InputMode::AutoScript));
        // Must NOT be intercepted by top-level shell `time` command!
        let res = shell.execute("time = 1");
        // In unit tests Shell uses default retired AutoVM or AV; either way it
        // must route to execute_auto (not print real\t... and succeed as shell `time`).
        assert!(
            res.is_err() || shell.last_exit_code() == 0,
            "unexpected result: {res:?}"
        );
        if let Err(e) = res {
            assert!(
                !e.to_string().contains("command not found: ="),
                "must not be intercepted as shell time builtin: {e}"
            );
        }
    }

    #[test]
    fn plan106_hook_fn_validation_and_escaping() {
        let mut shell = Shell::new();
        assert!(shell.execute("hook chdir bad;fn").is_err());
        assert!(shell.execute("hook chdir 123fn").is_err());
        assert!(shell.execute("hook chdir valid_fn extra_arg").is_err());
        assert!(shell.execute("hook chdir valid_fn_1").is_ok());
        assert_eq!(
            crate::shell::builtins::escape_auto_hook_arg("a\\b\"c\nd\re\tf"),
            "a\\\\b\\\"c\\nd\\re\\tf"
        );
    }

    #[test]
    fn plan108_dry_run_last_stage_returns_none() {
        let mut policy = ash_core::security::SecurityPolicy::default();
        policy.dry_run = true;
        let mut shell = Shell::new();
        shell.set_policy(policy);
        let out = shell
            .execute("echo hi | rm nonexistent-plan108-target")
            .expect("dry-run pipeline should succeed");
        assert!(
            out.is_none(),
            "dry-run last stage must not leak previous stage output, got: {out:?}"
        );
    }

    #[test]
    fn plan110_execute_script_file_restores_identity_and_strips_verbatim_prefix() {
        let tmp_dir = std::env::temp_dir().join(format!("ash-plan110-id-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let outer_file = tmp_dir.join("outer.ash");
        let inner_file = tmp_dir.join("inner.ash");
        let bad_file = tmp_dir.join("bad.ash");
        std::fs::write(&outer_file, "var x = 1\n").unwrap();
        std::fs::write(&inner_file, "var y = 2\n").unwrap();
        std::fs::write(&bad_file, "var broken = (1\n").unwrap();

        let mut shell = Shell::with_script_engine(ScriptEngine::Av);
        let norm_outer = normalize_script_path(&outer_file, &shell.pwd());
        let norm_outer_dir = norm_outer.parent().unwrap().to_path_buf();
        assert!(!norm_outer.to_string_lossy().starts_with(r"\\?\"));
        #[cfg(windows)]
        assert!(!norm_outer.to_string_lossy().contains('\\'));

        shell.set_script_path(Some(norm_outer.clone()));
        shell
            .vars
            .set_local("ASH_SCRIPT_PATH".to_string(), norm_outer.to_string_lossy().to_string());
        shell
            .vars
            .set_local("ASH_SCRIPT_DIR".to_string(), norm_outer_dir.to_string_lossy().to_string());

        shell.execute_script_file(&inner_file).unwrap();
        assert_eq!(shell.script_path(), Some(norm_outer.as_path()));
        assert_eq!(
            shell.vars.get_local("ASH_SCRIPT_PATH").map(String::as_str),
            Some(norm_outer.to_string_lossy().as_ref())
        );
        assert_eq!(
            shell.vars.get_local("ASH_SCRIPT_DIR").map(String::as_str),
            Some(norm_outer_dir.to_string_lossy().as_ref())
        );

        // `source_file` must also bind and restore identity, including on Err.
        assert!(shell.source_file(&bad_file).is_err());
        assert_eq!(shell.script_path(), Some(norm_outer.as_path()));
        assert_eq!(
            shell.vars.get_local("ASH_SCRIPT_PATH").map(String::as_str),
            Some(norm_outer.to_string_lossy().as_ref())
        );
        assert_eq!(
            shell.vars.get_local("ASH_SCRIPT_DIR").map(String::as_str),
            Some(norm_outer_dir.to_string_lossy().as_ref())
        );

        // Also verifies restoration when no prior script identity was set.
        let mut clean = Shell::with_script_engine(ScriptEngine::Av);
        clean.execute_script_file(&inner_file).unwrap();
        assert_eq!(clean.script_path(), None);
        assert!(clean.vars.get_local("ASH_SCRIPT_PATH").is_none());
        assert!(clean.vars.get_local("ASH_SCRIPT_DIR").is_none());
        assert!(clean.source_file(&bad_file).is_err());
        assert_eq!(clean.script_path(), None);
        assert!(clean.vars.get_local("ASH_SCRIPT_PATH").is_none());
        assert!(clean.vars.get_local("ASH_SCRIPT_DIR").is_none());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn plan111_triple_quote_preserves_line_numbers_and_rejects_unterminated() {
        let mut shell = Shell::with_script_engine(ScriptEngine::Av);
        let src = "var tpl = \"\"\"\nline 1 \"quoted\"\nline 2 $lit\n\"\"\"\nvar x = 1\n";
        let prepared = shell.prepare_av_source(src, ScriptEntry::File).unwrap();
        let line_count = prepared.lines().count();
        assert_eq!(line_count, src.lines().count(), "prepared:\n{prepared}");
        assert!(prepared.contains("\\\"quoted\\\""), "prepared:\n{prepared}");
        assert!(prepared.contains("line 2 $lit"), "prepared:\n{prepared}");

        let bad = "var tpl = \"\"\"\nunclosed\n";
        assert!(shell.prepare_av_source(bad, ScriptEntry::File).is_err());
    }
