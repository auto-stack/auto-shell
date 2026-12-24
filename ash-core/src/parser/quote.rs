//! Quote-aware argument parsing
//!
//! Properly handles quoted strings with escape sequences.

/// A parsed command argument token with quote metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedToken {
    pub value: String,
    /// True if any part of this token was quoted (`'...'` or `"..."`).
    pub quoted: bool,
}

/// Parse input into arguments, respecting quotes.
///
/// Supports:
/// - Double quotes: `"hello world"`
/// - Single quotes: `'it\'s'`
/// - Attached quotes: `--msg="hello world"`, `FOO='a b'`, `a"b c"d`
/// - Escape sequences inside double quotes: `\"`, `\\`, `\n`, `\t`, `\r`
/// - Mixed quotes and unquoted text
///
/// # Examples
/// ```
/// use ash_core::parser::quote::parse_args;
/// assert_eq!(parse_args("echo hello world"), vec!["echo", "hello", "world"]);
/// assert_eq!(parse_args("echo \"hello world\""), vec!["echo", "hello world"]);
/// assert_eq!(parse_args("echo 'it\\'s'"), vec!["echo", "it's"]);
/// assert_eq!(parse_args("git commit -m\"fix bug\""), vec!["git", "commit", "-mfix bug"]);
/// ```
pub fn parse_args(input: &str) -> Vec<String> {
    parse_args_with_meta(input)
        .into_iter()
        .map(|t| t.value)
        .collect()
}

/// Parse input into tokens while recording whether each token contained quotes.
pub fn parse_args_with_meta(input: &str) -> Vec<ParsedToken> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escape_next = false;
    let mut quoted = false; // Track if any part of current arg was quoted

    while let Some(c) = chars.next() {
        if escape_next {
            // Handle escaped character
            current.push(match c {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '\\' => '\\',
                '"' => '"',
                '\'' => '\'',
                _ => c, // Unknown escape, just keep the character
            });
            escape_next = false;
        } else if c == '\\' {
            // Backslash handling depends on quote context (Plan 002):
            //  - single quotes: literal (except \')
            //  - double quotes: escape sequence (keeps \n, \\, \" etc.)
            //  - bare text:     literal — preserved verbatim so Windows-style
            //                    paths (C:\Users\foo) reach commands intact.
            if in_single_quote {
                if let Some(&'\'') = chars.peek() {
                    escape_next = true;
                } else {
                    current.push(c);
                }
            } else if in_double_quote {
                escape_next = true;
            } else {
                current.push(c);
            }
        } else if in_single_quote {
            match c {
                '\'' => in_single_quote = false,
                _ => current.push(c),
            }
        } else if in_double_quote {
            match c {
                '"' => in_double_quote = false,
                _ => current.push(c),
            }
        } else {
            match c {
                '\'' => {
                    in_single_quote = true;
                    quoted = true;
                }
                '"' => {
                    in_double_quote = true;
                    quoted = true;
                }
                '{' if current.is_empty() => {
                    // Brace block / closure literal `{ ... }`: keep as a single token.
                    current.push('{');
                    let mut depth = 1i32;
                    let mut b_sq = false;
                    let mut b_dq = false;
                    let mut b_esc = false;
                    while let Some(bc) = chars.next() {
                        current.push(bc);
                        if b_esc {
                            b_esc = false;
                            continue;
                        }
                        if bc == '\\' && (b_sq || b_dq) {
                            b_esc = true;
                            continue;
                        }
                        if bc == '\'' && !b_dq {
                            b_sq = !b_sq;
                        } else if bc == '"' && !b_sq {
                            b_dq = !b_dq;
                        } else if !b_sq && !b_dq {
                            if bc == '{' {
                                depth += 1;
                            } else if bc == '}' {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                        }
                    }
                }
                ' ' | '\t' | '\n' => {
                    // Whitespace ends the current argument
                    if !current.is_empty() || quoted {
                        args.push(ParsedToken {
                            value: current.clone(),
                            quoted,
                        });
                        current.clear();
                        quoted = false;
                    }
                }
                _ => current.push(c),
            }
        }
    }

    // Handle final argument
    if !current.is_empty() || quoted {
        args.push(ParsedToken {
            value: current,
            quoted,
        });
    }

    // Handle empty input
    if args.is_empty() && input.trim().is_empty() {
        Vec::new()
    } else {
        args
    }
}

/// Parse input into arguments, preserving quotes in the result
///
/// Unlike parse_args, this keeps the quote marks in the output strings.
/// Useful when you need to know which arguments were quoted.
pub fn parse_args_preserve_quotes(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escape_next = false;

    while let Some(c) = chars.next() {
        if escape_next {
            current.push(c);
            escape_next = false;
        } else if c == '\\' {
            escape_next = true;
            current.push(c);
        } else if in_single_quote {
            current.push(c);
            if c == '\'' {
                in_single_quote = false;
            }
        } else if in_double_quote {
            current.push(c);
            if c == '"' {
                in_double_quote = false;
            }
        } else {
            match c {
                '\'' => {
                    in_single_quote = true;
                    current.push(c);
                }
                '"' => {
                    in_double_quote = true;
                    current.push(c);
                }
                ' ' | '\t' | '\n' => {
                    if !current.is_empty() {
                        args.push(current.clone());
                        current.clear();
                    }
                }
                _ => current.push(c),
            }
        }
    }

    if !current.is_empty() {
        args.push(current);
    }

    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_words() {
        assert_eq!(parse_args("echo hello world"), vec!["echo", "hello", "world"]);
    }

    #[test]
    fn test_double_quotes() {
        assert_eq!(parse_args("echo \"hello world\""), vec!["echo", "hello world"]);
    }

    #[test]
    fn test_single_quotes() {
        assert_eq!(parse_args("echo 'hello world'"), vec!["echo", "hello world"]);
    }

    #[test]
    fn test_mixed_quotes() {
        assert_eq!(
            parse_args("echo \"hello\" 'world' test"),
            vec!["echo", "hello", "world", "test"]
        );
    }

    #[test]
    fn test_empty_quotes() {
        assert_eq!(parse_args("echo \"\""), vec!["echo", ""]);
    }

    #[test]
    fn test_quotes_with_spaces() {
        assert_eq!(
            parse_args("cmd \"arg with spaces\" another"),
            vec!["cmd", "arg with spaces", "another"]
        );
    }

    #[test]
    fn test_escaped_double_quote() {
        assert_eq!(parse_args("echo \"test\\\"quote\""), vec!["echo", "test\"quote"]);
    }

    #[test]
    fn test_escaped_single_quote() {
        assert_eq!(parse_args("echo 'test\\'quote'"), vec!["echo", "test'quote"]);
    }

    #[test]
    fn test_escaped_backslash() {
        assert_eq!(parse_args("echo \"test\\\\path\""), vec!["echo", "test\\path"]);
    }

    #[test]
    fn test_escaped_newline() {
        assert_eq!(parse_args("echo \"line1\\nline2\""), vec!["echo", "line1\nline2"]);
    }

    #[test]
    fn test_escaped_tab() {
        assert_eq!(parse_args("echo \"col1\\tcol2\""), vec!["echo", "col1\tcol2"]);
    }

    #[test]
    fn test_multiple_spaces() {
        assert_eq!(parse_args("echo    hello    world"), vec!["echo", "hello", "world"]);
    }

    #[test]
    fn test_leading_trailing_spaces() {
        assert_eq!(parse_args("  echo hello  "), vec!["echo", "hello"]);
    }

    #[test]
    fn test_nested_quotes() {
        // Single quotes inside double quotes
        assert_eq!(parse_args("echo \"it's a test\""), vec!["echo", "it's a test"]);

        // Double quotes inside single quotes
        assert_eq!(parse_args("echo 'say \"hello\"'"), vec!["echo", "say \"hello\""]);
    }

    #[test]
    fn test_preserve_quotes_simple() {
        assert_eq!(
            parse_args_preserve_quotes("echo \"hello\" 'world'"),
            vec!["echo", "\"hello\"", "'world'"]
        );
    }

    #[test]
    fn test_preserve_quotes_complex() {
        assert_eq!(
            parse_args_preserve_quotes("cmd \"arg with spaces\" another"),
            vec!["cmd", "\"arg with spaces\"", "another"]
        );
    }

    #[test]
    fn test_empty_string() {
        assert_eq!(parse_args(""), Vec::<String>::new());
        assert_eq!(parse_args("   "), Vec::<String>::new());
    }

    #[test]
    fn test_only_quotes() {
        assert_eq!(parse_args("\"\""), vec![""]);
        assert_eq!(parse_args("''"), vec![""]);
    }

    #[test]
    fn test_special_chars() {
        assert_eq!(parse_args("echo $HOME | grep test"), vec!["echo", "$HOME", "|", "grep", "test"]);
    }

    #[test]
    fn test_pipe_in_quotes() {
        assert_eq!(parse_args("echo \"hello | world\""), vec!["echo", "hello | world"]);
    }

    #[test]
    fn test_variable_expansion_not_affected() {
        // Parser should preserve $ for later expansion
        assert_eq!(parse_args("echo $name ${test}"), vec!["echo", "$name", "${test}"]);
    }

    #[test]
    fn test_consecutive_quotes() {
        assert_eq!(parse_args("\"\"\"\""), vec![""]);
        assert_eq!(parse_args("''''"), vec![""]);
    }

    #[test]
    fn test_quote_after_text() {
        assert_eq!(parse_args("echo\"test\""), vec!["echotest"]);
        assert_eq!(parse_args("echo'test'"), vec!["echotest"]);
    }

    #[test]
    fn test_attached_quotes_and_meta() {
        assert_eq!(
            parse_args(r#"git commit -m"fix bug""#),
            vec!["git", "commit", "-mfix bug"]
        );
        assert_eq!(
            parse_args(r#"git log --format="%h %s""#),
            vec!["git", "log", "--format=%h %s"]
        );
        assert_eq!(
            parse_args("export FOO='a b'"),
            vec!["export", "FOO=a b"]
        );
        assert_eq!(parse_args("a'b c'd"), vec!["ab cd"]);

        let tokens = parse_args_with_meta(r#"grep "*.rs" *.toml --flag="a b""#);
        assert_eq!(tokens.len(), 4);
        assert!(!tokens[0].quoted);
        assert_eq!(tokens[1], ParsedToken { value: "*.rs".into(), quoted: true });
        assert_eq!(tokens[2], ParsedToken { value: "*.toml".into(), quoted: false });
        assert_eq!(tokens[3], ParsedToken { value: "--flag=a b".into(), quoted: true });
    }

    // ---- bare-text backslash is literal (Plan 002) ----
    // Outside quotes, `\` must be preserved verbatim so Windows-style
    // paths (C:\Users\foo) reach commands intact.

    #[test]
    fn bare_backslash_is_literal() {
        assert_eq!(
            parse_args(r"open C:\Users\zhaop\data.csv"),
            vec!["open", r"C:\Users\zhaop\data.csv"]
        );
    }

    #[test]
    fn bare_backslash_in_drive_path() {
        assert_eq!(
            parse_args(r"cd D:\a\b\c"),
            vec!["cd", r"D:\a\b\c"]
        );
    }

    #[test]
    fn bare_single_backslash_preserved() {
        assert_eq!(parse_args(r"echo a\b"), vec!["echo", r"a\b"]);
    }

    // Regression guards: escape semantics must remain inside double quotes.

    #[test]
    fn double_quote_escape_newline_still_works() {
        assert_eq!(parse_args(r#"echo "a\nb""#), vec!["echo", "a\nb"]);
    }

    #[test]
    fn double_quote_escape_backslash_still_works() {
        // \\ inside double quotes → single \
        assert_eq!(parse_args(r#"echo "x\\y""#), vec!["echo", r"x\y"]);
    }

    #[test]
    fn double_quote_escape_quote_still_works() {
        assert_eq!(parse_args(r#"echo "x\"y""#), vec!["echo", r#"x"y"#]);
    }

    #[test]
    fn single_quote_backslash_literal_unchanged() {
        assert_eq!(parse_args(r"echo 'a\b'"), vec!["echo", r"a\b"]);
    }
}
