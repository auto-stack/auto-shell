use crate::cmd::{Command, Signature};
use crate::cmd::ShellContext;
use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Value, Obj, Array};
use miette::Result;

pub struct WcCommand;

impl Command for WcCommand {
    fn name(&self) -> &str {
        "wc"
    }

    fn signature(&self) -> Signature {
        Signature::new("wc", "Count lines, words, bytes, and characters")
            .optional("file", "File(s) to count (default: count from pipeline)")
            .flag_with_short("lines", 'l', "Count lines")
            .flag_with_short("words", 'w', "Count words")
            .flag_with_short("bytes", 'c', "Count bytes")
            .flag_with_short("chars", 'm', "Count characters (Unicode-aware)")
    }

    fn run_atom(
        &self,
        args: &crate::cmd::parser::ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let count_lines = args.has_flag("lines");
        let count_words = args.has_flag("words");
        let count_bytes = args.has_flag("bytes");
        let count_chars = args.has_flag("chars");
        let count_all = !count_lines && !count_words && !count_bytes && !count_chars;

        if let AtomPipeline::ExternalStream(es) = input {
            if args.positionals.is_empty() {
                let mut lines = 0i32;
                let mut words = 0i32;
                let mut bytes = 0i32;
                let mut chars = 0i32;
                for line in es.lines().filter_map(|r| r.ok()) {
                    lines += 1;
                    words += line.split_whitespace().count() as i32;
                    bytes += line.len() as i32 + 1;
                    chars += line.chars().count() as i32 + 1;
                }
                let mut obj = Obj::new();
                if count_lines || count_all {
                    obj.set("lines", Value::Int(lines));
                }
                if count_words || count_all {
                    obj.set("words", Value::Int(words));
                }
                if count_bytes || count_all {
                    obj.set("bytes", Value::Int(bytes));
                }
                if count_chars || count_all {
                    obj.set("chars", Value::Int(chars));
                }
                return Ok(AtomPipeline::from_atom(Atom::new(
                    Value::Obj(Box::new(obj)),
                    AtomType::CountResult,
                )));
            }
            return wc_files(args, shell, count_lines, count_words, count_bytes, count_chars, count_all);
        }

        // If file arguments are provided, read and count them (POSIX wc behavior).
        // This takes precedence over pipeline input.
        if !args.positionals.is_empty() {
            return wc_files(args, shell, count_lines, count_words, count_bytes, count_chars, count_all);
        }

        let value = match input {
            AtomPipeline::Atom(_) | AtomPipeline::Stream(_) => match input.into_structured_value() {
                Some(Value::Array(arr)) => {
                    if count_lines && !count_words && !count_bytes && !count_chars {
                        let mut obj = Obj::new();
                        obj.set("lines", Value::Int(arr.len() as i32));
                        Value::Obj(Box::new(obj))
                    } else if count_all {
                        let mut obj = Obj::new();
                        obj.set("lines", Value::Int(arr.len() as i32));
                        Value::Obj(Box::new(obj))
                    } else {
                        let mut results = Vec::new();
                        for (index, item) in arr.iter().enumerate() {
                            if let Some(text) = extract_text(item) {
                                let mut obj = Obj::new();
                                if count_lines || count_all {
                                    obj.set("lines", Value::Int(count_lines_in_text(&text) as i32));
                                }
                                if count_words || count_all {
                                    obj.set("words", Value::Int(count_words_in_text(&text) as i32));
                                }
                                if count_bytes || count_all {
                                    obj.set("bytes", Value::Int(text.len() as i32));
                                }
                                if count_chars || count_all {
                                    obj.set("chars", Value::Int(text.chars().count() as i32));
                                }
                                if let Value::Str(filename) = item {
                                    obj.set("file", Value::str(filename.as_ref()));
                                } else {
                                    obj.set("index", Value::Int(index as i32));
                                }
                                results.push(Value::Obj(Box::new(obj)));
                            }
                        }
                        if results.len() > 1 {
                            let mut total = Obj::new();
                            let mut total_lines = 0;
                            let mut total_words = 0;
                            let mut total_bytes = 0;
                            let mut total_chars = 0;
                            for result in &results {
                                if let Value::Obj(obj) = result {
                                    if let Some(Value::Int(n)) = obj.get("lines") {
                                        total_lines += n;
                                    }
                                    if let Some(Value::Int(n)) = obj.get("words") {
                                        total_words += n;
                                    }
                                    if let Some(Value::Int(n)) = obj.get("bytes") {
                                        total_bytes += n;
                                    }
                                    if let Some(Value::Int(n)) = obj.get("chars") {
                                        total_chars += n;
                                    }
                                }
                            }
                            if count_lines || count_all {
                                total.set("lines", Value::Int(total_lines));
                            }
                            if count_words || count_all {
                                total.set("words", Value::Int(total_words));
                            }
                            if count_bytes || count_all {
                                total.set("bytes", Value::Int(total_bytes));
                            }
                            if count_chars || count_all {
                                total.set("chars", Value::Int(total_chars));
                            }
                            total.set("file", Value::str("total"));
                            results.push(Value::Obj(Box::new(total)));
                        }
                        if results.is_empty() {
                            let mut obj = Obj::new();
                            obj.set("lines", Value::Int(arr.len() as i32));
                            Value::Obj(Box::new(obj))
                        } else {
                            Value::Array(Array::from(results))
                        }
                    }
                }
                Some(Value::Str(text)) => {
                    let mut obj = Obj::new();
                    if count_lines || count_all {
                        obj.set("lines", Value::Int(count_lines_in_text(text.as_ref()) as i32));
                    }
                    if count_words || count_all {
                        obj.set("words", Value::Int(count_words_in_text(text.as_ref()) as i32));
                    }
                    if count_bytes || count_all {
                        obj.set("bytes", Value::Int(text.len() as i32));
                    }
                    if count_chars || count_all {
                        obj.set("chars", Value::Int(text.as_ref().chars().count() as i32));
                    }
                    Value::Obj(Box::new(obj))
                }
                Some(Value::Obj(obj)) => {
                    if let Some(Value::Str(content)) = obj.get("content") {
                        let mut result = Obj::new();
                        if count_lines || count_all {
                            result.set("lines", Value::Int(count_lines_in_text(content.as_ref()) as i32));
                        }
                        if count_words || count_all {
                            result.set("words", Value::Int(count_words_in_text(content.as_ref()) as i32));
                        }
                        if count_bytes || count_all {
                            result.set("bytes", Value::Int(content.len() as i32));
                        }
                        if count_chars || count_all {
                            result.set("chars", Value::Int(content.as_ref().chars().count() as i32));
                        }
                        if let Some(filename) = obj.get("name") {
                            result.set("file", filename.clone());
                        }
                        Value::Obj(Box::new(result))
                    } else {
                        miette::bail!("wc: cannot count non-text object");
                    }
                }
                _ => miette::bail!("wc: input must be text, string, or array of texts"),
            },
            other => {
                let text = other.into_text();
                let mut obj = Obj::new();
                if count_lines || count_all {
                    obj.set("lines", Value::Int(count_lines_in_text(&text) as i32));
                }
                if count_words || count_all {
                    obj.set("words", Value::Int(count_words_in_text(&text) as i32));
                }
                if count_bytes || count_all {
                    obj.set("bytes", Value::Int(text.len() as i32));
                }
                if count_chars || count_all {
                    obj.set("chars", Value::Int(text.chars().count() as i32));
                }
                Value::Obj(Box::new(obj))
            }
        };
        Ok(AtomPipeline::from_atom(Atom::new(value, AtomType::CountResult)))
    }
}

/// Count lines, words, bytes, chars for one or more files (POSIX wc behavior).
/// Called when file arguments are given (e.g., `wc -l shell.rs` or `wc file1 file2`).
fn wc_files(
    args: &crate::cmd::parser::ParsedArgs,
    shell: &mut dyn ShellContext,
    count_lines: bool,
    count_words: bool,
    count_bytes: bool,
    count_chars: bool,
    count_all: bool,
) -> Result<AtomPipeline> {
    let mut results: Vec<Value> = Vec::new();
    let mut total_lines = 0i32;
    let mut total_words = 0i32;
    let mut total_bytes = 0i32;
    let mut total_chars = 0i32;

    for file_arg in &args.positionals {
        let path = match shell.resolve_path(file_arg, false) {
            Ok(p) => p,
            Err(e) => {
                miette::bail!("wc: {}: {}", file_arg, e);
            }
        };
        let file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                miette::bail!("wc: {}: {}", file_arg, e);
            }
        };
        let mut reader = std::io::BufReader::new(file);
        let mut line = String::new();
        let mut lines = 0i32;
        let mut words = 0i32;
        let mut bytes = 0i32;
        let mut chars = 0i32;
        loop {
            line.clear();
            let n = match std::io::BufRead::read_line(&mut reader, &mut line) {
                Ok(n) => n,
                Err(e) => miette::bail!("wc: {}: {}", file_arg, e),
            };
            if n == 0 {
                break;
            }
            lines += 1;
            words += line.split_whitespace().count() as i32;
            bytes += n as i32;
            chars += line.chars().count() as i32;
        }

        total_lines += lines;
        total_words += words;
        total_bytes += bytes;
        total_chars += chars;

        let mut obj = Obj::new();
        if count_lines || count_all {
            obj.set("lines", Value::Int(lines));
        }
        if count_words || count_all {
            obj.set("words", Value::Int(words));
        }
        if count_bytes || count_all {
            obj.set("bytes", Value::Int(bytes));
        }
        if count_chars || count_all {
            obj.set("chars", Value::Int(chars));
        }
        obj.set("file", Value::str(file_arg));
        results.push(Value::Obj(Box::new(obj)));
    }

    // If multiple files, add a "total" row (POSIX behavior).
    if args.positionals.len() > 1 {
        let mut total = Obj::new();
        if count_lines || count_all {
            total.set("lines", Value::Int(total_lines));
        }
        if count_words || count_all {
            total.set("words", Value::Int(total_words));
        }
        if count_bytes || count_all {
            total.set("bytes", Value::Int(total_bytes));
        }
        if count_chars || count_all {
            total.set("chars", Value::Int(total_chars));
        }
        total.set("file", Value::str("total"));
        results.push(Value::Obj(Box::new(total)));
    }

    // Single file → return a single object; multiple → array.
    let value = if results.len() == 1 {
        results.into_iter().next().unwrap()
    } else {
        Value::Array(Array::from(results))
    };
    Ok(AtomPipeline::from_atom(Atom::new(value, AtomType::CountResult)))
}

/// Extract text content from a Value
fn extract_text(value: &Value) -> Option<String> {
    match value {
        Value::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

/// Count lines in text (number of newlines + 1 if non-empty)
fn count_lines_in_text(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

/// Count words in text (whitespace-separated sequences)
fn count_words_in_text(text: &str) -> usize {
    text.split_whitespace().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    #[test]
    fn test_count_lines() {
        let text = "line1\nline2\nline3";
        assert_eq!(count_lines_in_text(text), 3);

        let text = "";
        assert_eq!(count_lines_in_text(text), 0);

        let text = "single line";
        assert_eq!(count_lines_in_text(text), 1);
    }

    #[test]
    fn test_count_words() {
        let text = "hello world test";
        assert_eq!(count_words_in_text(text), 3);

        let text = "  extra  spaces  ";
        assert_eq!(count_words_in_text(text), 2);

        let text = "";
        assert_eq!(count_words_in_text(text), 0);
    }

    #[test]
    fn test_extract_text() {
        let value = Value::str("hello world");
        assert_eq!(extract_text(&value), Some("hello world".to_string()));

        let value = Value::Int(42);
        assert_eq!(extract_text(&value), None);
    }

    #[test]
    fn test_wc_counts_array_elements() {
        // Test that wc -l counts array elements (like ls output)
        let wc = WcCommand;
        let mut flags = std::collections::HashMap::new();
        flags.insert("lines".to_string(), true);

        let args = crate::cmd::parser::ParsedArgs {
            positionals: vec![],
            flags,
            named: std::collections::HashMap::new(),
            ..Default::default()
        };

        // Create an array like ls would return
        let mut arr = Array::new();
        let mut obj1 = Obj::new();
        obj1.set("name", Value::str("file1.txt"));
        let mut obj2 = Obj::new();
        obj2.set("name", Value::str("file2.txt"));
        let mut obj3 = Obj::new();
        obj3.set("name", Value::str("file3.txt"));

        arr.push(Value::Obj(Box::new(obj1)));
        arr.push(Value::Obj(Box::new(obj2)));
        arr.push(Value::Obj(Box::new(obj3)));

        let input = AtomPipeline::from_value(Value::Array(arr));
        let result = wc.run_atom(&args, input, &mut Shell::new()).unwrap();

        if let Some(Value::Obj(obj)) = result.into_structured_value() {
            assert_eq!(obj.get("lines"), Some(Value::Int(3)));
        } else {
            panic!("Expected Value::Obj with lines count");
        }
    }

    #[test]
    fn test_wc_counts_file() {
        // wc -l <file> should read the file and count its lines.
        let dir = std::env::temp_dir().join(format!("ash-wc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let test_file = dir.join("test.txt");
        std::fs::write(&test_file, "line1\nline2\nline3\n").unwrap();

        let wc = WcCommand;
        let mut flags = std::collections::HashMap::new();
        flags.insert("lines".to_string(), true);
        let args = crate::cmd::parser::ParsedArgs {
            positionals: vec![test_file.to_string_lossy().into_owned()],
            flags,
            ..Default::default()
        };

        let mut shell = Shell::new();
        // Use absolute path so resolve_path works regardless of cwd.
        let result = wc.run_atom(&args, AtomPipeline::Empty, &mut shell).unwrap();

        if let Some(Value::Obj(obj)) = result.into_structured_value() {
            let lines = obj.get("lines");
            assert_eq!(lines, Some(Value::Int(3)), "should count 3 lines in the file");
        } else {
            panic!("Expected Value::Obj from wc -l file");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
