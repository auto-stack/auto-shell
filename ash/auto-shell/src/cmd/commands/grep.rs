use crate::cmd::{Command, Signature};
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Value, Obj, Array};
use miette::{IntoDiagnostic, Result};
use regex::Regex;
use std::path::Path;

pub struct GrepCommand;

impl Command for GrepCommand {
    fn name(&self) -> &str {
        "grep"
    }

    fn signature(&self) -> Signature {
        Signature::new("grep", "Search for patterns in text")
            .required("pattern", "Regular expression pattern to search for")
            .optional("path", "File or directory to search (default: stdin)")
            .flag_with_short("ignore-case", 'i', "Case insensitive search")
            .flag_with_short("invert-match", 'v', "Invert match (show non-matching lines)")
            .flag_with_short("count", 'c', "Only show count of matching lines")
            .flag_with_short("line-number", 'n', "Show line numbers")
            .flag_with_short("files-with-matches", 'l', "Only show filenames with matches")
            .flag_with_short("recursive", 'r', "Search recursively in directories")
            .flag("hidden", "Search hidden files (requires -r)")
            // Plan 006 P0-4: POSIX flags
            .flag_with_short("extended-regexp", 'E', "Interpret pattern as extended regex (default)")
            .flag_with_short("fixed-strings", 'F', "Interpret pattern as a fixed string (literal)")
            .flag_with_short("quiet", 'q', "Quiet: suppress output, only set exit status")
            .flag_with_short("line-regexp", 'x', "Match whole lines only")
            .flag_with_short("word-regexp", 'w', "Match whole words only")
    }

    fn run_atom(
        &self,
        args: &crate::cmd::parser::ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        // Handle ExternalStream with line-by-line streaming — avoids
        // buffering the entire output before processing.
        if matches!(input, AtomPipeline::ExternalStream(_)) && args.positionals.get(1).is_none() {
            return self.run_atom_streaming(args, input);
        }

        // Extract pattern
        let pattern = args.positionals.get(0)
            .map(|s| s.as_str())
            .ok_or_else(|| miette::miette!("grep: pattern argument required"))?;

        // Extract path if provided
        let path_arg = args.positionals.get(1).map(|s| s.as_str());

        // Extract flags
        let ignore_case = args.has_flag("ignore-case");
        let invert_match = args.has_flag("invert-match");
        let count_only = args.has_flag("count");
        let show_line_number = args.has_flag("line-number");
        let files_with_matches = args.has_flag("files-with-matches");
        let recursive = args.has_flag("recursive");
        let hidden = args.has_flag("hidden");
        let quiet = args.has_flag("quiet");

        // Create regex (Plan 006: honors -F/-x/-w)
        let re = build_regex(
            pattern,
            ignore_case,
            args.has_flag("fixed-strings"),
            args.has_flag("line-regexp"),
            args.has_flag("word-regexp"),
        )?;

        // -q: only set exit status; return empty on match, error on no match.
        if quiet {
            let matched = quiet_has_match(path_arg, input, &re, recursive, hidden)?;
            return if matched {
                Ok(AtomPipeline::from_atom(Atom::new(
                    Value::Array(Array { values: vec![] }),
                    AtomType::MatchList,
                )))
            } else {
                miette::bail!("grep: no matches")
            };
        }

        // Handle input based on whether path is provided
        let value = if let Some(path_str) = path_arg {
            // Plan 009: resolve via shell (honors --sandbox). grep reads, so
            // for_write=false. The path may be a file or directory.
            let path = shell.resolve_path(path_str, false)?;
            let path = path.as_path();
            if path.is_dir() {
                // Search directory
                let results = if recursive {
                    search_directory_recursive(path, &re, invert_match, count_only, show_line_number, files_with_matches, hidden)?
                } else {
                    search_directory(path, &re, invert_match, count_only, show_line_number, files_with_matches)?
                };
                Value::Array(Array::from(results))
            } else {
                // Search single file (streaming)
                let results = search_file_streaming(path, &re, invert_match, count_only, show_line_number)?;
                Value::Array(Array::from(results))
            }
        } else {
            // Search from pipeline input
            match input {
                AtomPipeline::Text(text) => {
                    let results = search_text(&text, &re, invert_match, count_only, show_line_number, "<stdin>")?;
                    Value::Array(Array::from(results))
                }
                AtomPipeline::Empty => {
                    let results = search_text("", &re, invert_match, count_only, show_line_number, "<stdin>")?;
                    Value::Array(Array::from(results))
                }
                AtomPipeline::Code { .. } => {
                    let text = input.into_text();
                    let results = search_text(&text, &re, invert_match, count_only, show_line_number, "<stdin>")?;
                    Value::Array(Array::from(results))
                }
                AtomPipeline::Atom(_) | AtomPipeline::Stream(_) => match input.into_structured_value() {
                    Some(Value::Str(text)) => {
                        let results = search_text(text.as_ref(), &re, invert_match, count_only, show_line_number, "<stdin>")?;
                        Value::Array(Array::from(results))
                    }
                    Some(Value::Array(arr)) => {
                        // Check if this is an array of objects (structured data like ls output)
                        if let Some(first_item) = arr.values.first() {
                            if matches!(first_item, Value::Obj(_)) {
                                // Handle array of objects - search in all string fields
                                let results = search_object_array(&arr, &re, invert_match)?;
                                Value::Array(Array::from(results))
                            } else {
                                // Handle array of strings
                                let mut results = Vec::new();
                                for (index, item) in arr.iter().enumerate() {
                                    if let Value::Str(text) = item {
                                        let item_results = search_text(
                                            text.as_str(),
                                            &re,
                                            invert_match,
                                            count_only,
                                            show_line_number,
                                            &format!("<stream[{}]>", index)
                                        )?;
                                        results.extend(item_results);
                                    }
                                }
                                Value::Array(Array::from(results))
                            }
                        } else {
                            // Empty array
                            Value::Array(Array { values: vec![] })
                        }
                    }
                    _ => {
                        miette::bail!("grep: input must be text or array of texts/objects");
                    }
                },
                AtomPipeline::ExternalStream(_) => unreachable!("handled above"),
            }
        };
        Ok(AtomPipeline::from_atom(Atom::new(value, AtomType::MatchList)))
    }
}

impl GrepCommand {
    /// Streaming grep: process ExternalStream line-by-line without
    /// buffering the entire input first.
    fn run_atom_streaming(
        &self,
        args: &crate::cmd::parser::ParsedArgs,
        input: AtomPipeline,
    ) -> Result<AtomPipeline> {
        let pattern = args.positionals.get(0)
            .map(|s| s.as_str())
            .ok_or_else(|| miette::miette!("grep: pattern argument required"))?;

        let ignore_case = args.has_flag("ignore-case");
        let invert_match = args.has_flag("invert-match");
        let count_only = args.has_flag("count");
        let show_line_number = args.has_flag("line-number");

        let re = build_regex(
            pattern,
            ignore_case,
            args.has_flag("fixed-strings"),
            args.has_flag("line-regexp"),
            args.has_flag("word-regexp"),
        )?;

        let mut results = Vec::new();
        let mut match_count = 0;

        for (line_num, line) in input.into_lines().enumerate() {
            let is_match = re.is_match(&line);
            let should_include = if invert_match { !is_match } else { is_match };
            if should_include {
                if count_only {
                    match_count += 1;
                } else {
                    let mut obj = Obj::new();
                    obj.set("file", Value::str("<stdin>"));
                    if show_line_number {
                        obj.set("line_number", Value::Int((line_num + 1) as i32));
                    }
                    obj.set("text", Value::str(line.trim()));
                    results.push(Value::Obj(Box::new(obj)));
                }
            }
        }

        if count_only && match_count > 0 {
            let mut obj = Obj::new();
            obj.set("file", Value::str("<stdin>"));
            obj.set("count", Value::Int(match_count as i32));
            results.push(Value::Obj(Box::new(obj)));
        }

        Ok(AtomPipeline::from_atom(Atom::new(
            Value::Array(Array::from(results)),
            AtomType::MatchList,
        )))
    }
}

/// Build a regex honoring -F (fixed string), -x (whole line), -w (word),
/// and -i (ignore case). -E is a no-op (the regex crate is ERE-flavored).
fn build_regex(
    pattern: &str,
    ignore_case: bool,
    fixed_strings: bool,
    line_regexp: bool,
    word_regexp: bool,
) -> Result<Regex> {
    let mut p = if fixed_strings {
        regex::escape(pattern)
    } else {
        pattern.to_string()
    };
    if word_regexp {
        p = format!(r"\b{}\b", p);
    }
    if line_regexp {
        p = format!("^{}$", p);
    }
    if ignore_case {
        p = format!("(?i){}", p);
    }
    Regex::new(&p).into_diagnostic()
}

/// For -q (quiet) mode: determine whether any match exists without
/// producing output rows.
fn quiet_has_match(
    path_arg: Option<&str>,
    input: AtomPipeline,
    re: &Regex,
    recursive: bool,
    hidden: bool,
) -> Result<bool> {
    if let Some(path_str) = path_arg {
        let path = Path::new(path_str);
        if path.is_dir() {
            // Reuse the directory search; any result means a match.
            let results = if recursive {
                search_directory_recursive(path, re, false, false, false, false, hidden)?
            } else {
                search_directory(path, re, false, false, false, false)?
            };
            Ok(!results.is_empty())
        } else {
            let file = std::fs::File::open(path).into_diagnostic()?;
            let mut reader = std::io::BufReader::new(file);
            let mut line = String::new();
            while std::io::BufRead::read_line(&mut reader, &mut line).into_diagnostic()? > 0 {
                if re.is_match(line.trim_end_matches(['\r', '\n'])) {
                    return Ok(true);
                }
                line.clear();
            }
            Ok(false)
        }
    } else {
        match input.into_value() {
            Some(Value::Str(s)) => Ok(re.is_match(s.as_ref())),
            Some(Value::Array(a)) => Ok(a.iter().any(|v| match v {
                Value::Str(s) => re.is_match(s.as_str()),
                _ => re.is_match(&format!("{v}")),
            })),
            _ => Ok(false),
        }
    }
}

/// Search in array of objects (e.g., ls output)
///
/// Each object represents a row/item, and we search through all its string fields
fn search_object_array(
    arr: &Array,
    re: &Regex,
    invert_match: bool,
) -> Result<Vec<Value>> {
    let mut results = Vec::new();

    for item in arr.iter() {
        if let Value::Obj(obj) = item {
            // Collect all string values from the object
            let mut all_text = String::new();

            for (_key, value) in obj.iter() {
                match value {
                    Value::Str(s) => {
                        all_text.push_str(s.as_str());
                        all_text.push(' ');
                    }
                    Value::String(s) => {
                        all_text.push_str(s.as_str());
                        all_text.push(' ');
                    }
                    Value::Int(i) => {
                        all_text.push_str(&i.to_string());
                        all_text.push(' ');
                    }
                    Value::I64(i) => {
                        all_text.push_str(&i.to_string());
                        all_text.push(' ');
                    }
                    Value::Uint(u) => {
                        all_text.push_str(&u.to_string());
                        all_text.push(' ');
                    }
                    Value::Float(f) => {
                        all_text.push_str(&f.to_string());
                        all_text.push(' ');
                    }
                    Value::Bool(b) => {
                        all_text.push_str(if *b { "true" } else { "false" });
                        all_text.push(' ');
                    }
                    _ => {}
                }
            }

            // Check if any field matches the pattern
            let is_match = re.is_match(&all_text);
            let should_include = if invert_match { !is_match } else { is_match };

            if should_include {
                results.push(item.clone());
            }
        }
    }

    Ok(results)
}

/// Stream-search a file line by line without loading the entire file into memory.
fn search_file_streaming(
    path: &Path,
    re: &Regex,
    invert_match: bool,
    count_only: bool,
    show_line_number: bool,
) -> Result<Vec<Value>> {
    let file = std::fs::File::open(path).into_diagnostic()?;
    let reader = std::io::BufReader::new(file);
    let path_str = path.to_string_lossy();
    search_lines_iter(
        std::io::BufRead::lines(reader).filter_map(|r| r.ok()),
        re,
        invert_match,
        count_only,
        show_line_number,
        path_str.as_ref(),
    )
}

fn search_lines_iter(
    lines: impl Iterator<Item = String>,
    re: &Regex,
    invert_match: bool,
    count_only: bool,
    show_line_number: bool,
    path: &str,
) -> Result<Vec<Value>> {
    let mut results = Vec::new();
    let mut match_count = 0;

    for (line_num, line) in lines.enumerate() {
        let is_match = re.is_match(&line);
        let should_include = if invert_match { !is_match } else { is_match };
        if should_include {
            if count_only {
                match_count += 1;
            } else {
                let mut obj = Obj::new();
                obj.set("file", Value::str(path));
                if show_line_number {
                    obj.set("line_number", Value::Int((line_num + 1) as i32));
                }
                obj.set("text", Value::str(line.trim()));
                results.push(Value::Obj(Box::new(obj)));
            }
        }
    }

    if count_only && match_count > 0 {
        let mut obj = Obj::new();
        obj.set("file", Value::str(path));
        obj.set("count", Value::Int(match_count as i32));
        results.push(Value::Obj(Box::new(obj)));
    }

    Ok(results)
}

/// Search in text string
fn search_text(
    text: &str,
    re: &Regex,
    invert_match: bool,
    count_only: bool,
    show_line_number: bool,
    path: &str,
) -> Result<Vec<Value>> {
    search_lines_iter(
        text.lines().map(String::from),
        re,
        invert_match,
        count_only,
        show_line_number,
        path,
    )
}

/// Search directory (non-recursive)
fn search_directory(
    path: &Path,
    re: &Regex,
    invert_match: bool,
    count_only: bool,
    show_line_number: bool,
    files_with_matches: bool,
) -> Result<Vec<Value>> {
    let mut all_results = Vec::new();

    let entries = std::fs::read_dir(path).into_diagnostic()?;
    for entry in entries {
        let entry = entry.into_diagnostic()?;
        let entry_path = entry.path();

        // Skip hidden files/dirs unless requested
        if let Some(name) = entry_path.file_name() {
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
        }

        if entry_path.is_file() {
            match search_file_streaming(&entry_path, re, invert_match, count_only, show_line_number) {
                Ok(file_results) => {
                    let path_str = entry_path.to_string_lossy().to_string();
                    if files_with_matches && !file_results.is_empty() {
                        let mut obj = Obj::new();
                        obj.set("file", Value::str(&path_str));
                        all_results.push(Value::Obj(Box::new(obj)));
                    } else {
                        all_results.extend(file_results);
                    }
                }
                Err(_) => continue,
            }
        }
    }

    Ok(all_results)
}

/// Search directory recursively
fn search_directory_recursive(
    path: &Path,
    re: &Regex,
    invert_match: bool,
    count_only: bool,
    show_line_number: bool,
    files_with_matches: bool,
    hidden: bool,
) -> Result<Vec<Value>> {
    let mut all_results = Vec::new();

    let entries = std::fs::read_dir(path).into_diagnostic()?;
    for entry in entries {
        let entry = entry.into_diagnostic()?;
        let entry_path = entry.path();

        // Skip hidden files/dirs unless requested
        if !hidden {
            if let Some(name) = entry_path.file_name() {
                if name.to_string_lossy().starts_with('.') {
                    continue;
                }
            }
        }

        if entry_path.is_dir() {
            let mut subdir_results = search_directory_recursive(
                &entry_path,
                re,
                invert_match,
                count_only,
                show_line_number,
                files_with_matches,
                hidden,
            )?;
            all_results.append(&mut subdir_results);
        } else if entry_path.is_file() {
            match search_file_streaming(&entry_path, re, invert_match, count_only, show_line_number) {
                Ok(file_results) => {
                    let path_str = entry_path.to_string_lossy().to_string();
                    if files_with_matches && !file_results.is_empty() {
                        let mut obj = Obj::new();
                        obj.set("file", Value::str(&path_str));
                        all_results.push(Value::Obj(Box::new(obj)));
                    } else {
                        all_results.extend(file_results);
                    }
                }
                Err(_) => continue,
            }
        }
    }

    Ok(all_results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use auto_val::Array;

    #[test]
    fn test_search_text_basic() {
        let re = Regex::new("hello").unwrap();
        let results = search_text("hello world\nhello rust\nfoo bar", &re, false, false, false, "<test>").unwrap();
        assert_eq!(results.len(), 2);

        if let Value::Obj(obj) = &results[0] {
            assert_eq!(obj.get("text"), Some(&Value::str("hello world")).cloned());
        }
    }

    #[test]
    fn test_search_text_case_insensitive() {
        let re = Regex::new("(?i)hello").unwrap();
        let results = search_text("HELLO world\nhello rust\nfoo bar", &re, false, false, false, "<test>").unwrap();
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_search_text_invert() {
        let re = Regex::new("hello").unwrap();
        let results = search_text("hello world\nfoo bar\nhello rust", &re, true, false, false, "<test>").unwrap();
        assert_eq!(results.len(), 1);

        if let Value::Obj(obj) = &results[0] {
            assert_eq!(obj.get("text"), Some(&Value::str("foo bar")).cloned());
        }
    }

    #[test]
    fn test_search_text_count() {
        let re = Regex::new("hello").unwrap();
        let results = search_text("hello world\nhello rust\nfoo bar", &re, false, true, false, "<test>").unwrap();
        assert_eq!(results.len(), 1);

        if let Value::Obj(obj) = &results[0] {
            assert_eq!(obj.get("count"), Some(&Value::Int(2)).cloned());
        }
    }

    #[test]
    fn test_search_text_line_numbers() {
        let re = Regex::new("hello").unwrap();
        let results = search_text("foo\nhello world\nbar\nhello rust", &re, false, false, true, "<test>").unwrap();
        assert_eq!(results.len(), 2);

        if let Value::Obj(obj) = &results[0] {
            assert_eq!(obj.get("line_number"), Some(&Value::Int(2)).cloned());
        }
    }

    #[test]
    fn test_search_object_array() {
        let re = Regex::new("test").unwrap();

        // Create an array similar to ls output
        let mut obj1 = Obj::new();
        obj1.set("name", Value::str("test_file.txt"));
        obj1.set("type", Value::str("file"));
        obj1.set("size", Value::I64(1024));

        let mut obj2 = Obj::new();
        obj2.set("name", Value::str("other_file.txt"));
        obj2.set("type", Value::str("file"));
        obj2.set("size", Value::I64(2048));

        let mut obj3 = Obj::new();
        obj3.set("name", Value::str("my_test.log"));
        obj3.set("type", Value::str("file"));
        obj3.set("size", Value::I64(512));

        let arr = Array { values: vec![
            Value::Obj(Box::new(obj1)),
            Value::Obj(Box::new(obj2)),
            Value::Obj(Box::new(obj3)),
        ]};

        let results = search_object_array(&arr, &re, false).unwrap();
        // Should match obj1 and obj3 (both contain "test")
        assert_eq!(results.len(), 2);

        if let Value::Obj(obj) = &results[0] {
            assert_eq!(obj.get("name"), Some(&Value::str("test_file.txt")).cloned());
        }
        if let Value::Obj(obj) = &results[1] {
            assert_eq!(obj.get("name"), Some(&Value::str("my_test.log")).cloned());
        }
    }

    #[test]
    fn test_search_object_array_invert() {
        let re = Regex::new("test").unwrap();

        // Create an array similar to ls output
        let mut obj1 = Obj::new();
        obj1.set("name", Value::str("test_file.txt"));

        let mut obj2 = Obj::new();
        obj2.set("name", Value::str("other_file.txt"));

        let arr = Array { values: vec![
            Value::Obj(Box::new(obj1)),
            Value::Obj(Box::new(obj2)),
        ]};

        let results = search_object_array(&arr, &re, true).unwrap();
        // Should only match obj2 (does NOT contain "test")
        assert_eq!(results.len(), 1);

        if let Value::Obj(obj) = &results[0] {
            assert_eq!(obj.get("name"), Some(&Value::str("other_file.txt")).cloned());
        }
    }

    // ---- Plan 006 P0-4: POSIX flags -E/-F/-q/-x/-w ----

    #[test]
    fn test_fixed_strings_literal() {
        let re = build_regex("a.b", false, true, false, false).unwrap();
        assert!(re.is_match("xa.by"), "literal 'a.b' present");
        assert!(!re.is_match("axby"), "'.' is NOT a wildcard under -F");
    }

    #[test]
    fn test_line_regexp_whole_line() {
        let re = build_regex("abc", false, false, true, false).unwrap();
        assert!(re.is_match("abc"));
        assert!(!re.is_match("abcd"), "must match whole line under -x");
    }

    #[test]
    fn test_word_regexp() {
        let re = build_regex("cat", false, false, false, true).unwrap();
        assert!(re.is_match("the cat sat"));
        assert!(!re.is_match("catalog"), "must be a whole word under -w");
    }

    #[test]
    fn test_fixed_and_word_combo() {
        // -F -w: escape first, then wrap in \b
        let re = build_regex("a.b", false, true, false, true).unwrap();
        assert!(re.is_match("a.b is here"));
        assert!(!re.is_match("xa.bx"), "not bounded by word edges");
    }

    #[test]
    fn test_extended_regexp_noop() {
        // -E is a no-op alias (regex crate is already ERE-flavored)
        let re = build_regex("a+", false, false, false, false).unwrap();
        assert!(re.is_match("aaa"));
    }
}
