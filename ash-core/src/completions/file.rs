//! File path completion
//!
//! Provides completion for file and directory paths.

use std::path::Path;

use crate::completions::{Completion, CompletionKind};

/// Complete file paths (all entries: files and directories).
pub fn complete_file(input: &str) -> Vec<Completion> {
    complete_file_with_options(input, false)
}

/// Complete file paths with optional directory-only filtering and quote handling.
///
/// - Strips an unmatched leading `"` or `'` so `"My Doc<Tab>` matches `My Doc*`.
/// - Wraps `replacement` in double quotes when it contains whitespace or when
///   the user started typing an opening quote.
pub fn complete_file_with_options(input: &str, dirs_only: bool) -> Vec<Completion> {
    let mut completions = Vec::new();

    // Find the last unquoted token boundary.
    let (path_start, had_quote) = find_file_token_start(input);
    let raw_partial = &input[path_start..];
    let partial_path = if had_quote {
        raw_partial
            .strip_prefix('"')
            .or_else(|| raw_partial.strip_prefix('\''))
            .unwrap_or(raw_partial)
    } else {
        raw_partial
    };

    // Expand `~` to the user's home directory so that Tab completion works for
    // paths like `~/.ashrc` or `~/src/`. Both bare `~` and `~/...` are handled.
    let expanded_path = expand_tilde(partial_path);

    if expanded_path.is_empty() {
        complete_from_dir(Path::new("."), "", dirs_only, had_quote, &mut completions);
    } else if expanded_path.ends_with('/') || expanded_path.ends_with('\\') {
        complete_from_dir(
            Path::new(&expanded_path),
            "",
            dirs_only,
            had_quote,
            &mut completions,
        );
    } else {
        let path = Path::new(&expanded_path);
        let parent = if let Some(p) = path.parent() {
            if p.as_os_str().is_empty() {
                Path::new(".")
            } else {
                p
            }
        } else {
            Path::new(".")
        };
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        complete_from_dir(parent, file_name, dirs_only, had_quote, &mut completions);
    }

    completions
}

/// Find the byte start of the current file token, respecting open quotes and
/// shell delimiters (`|`, `;`, `>`, `<`, `=`). Returns `(start, had_open_quote)`.
fn find_file_token_start(input: &str) -> (usize, bool) {
    let mut in_single = false;
    let mut in_double = false;
    let mut token_start = 0usize;
    let mut quote_open = false;

    for (idx, ch) in input.char_indices() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            }
            continue;
        }
        match ch {
            '\'' => {
                if token_start == idx {
                    quote_open = true;
                }
                in_single = true;
            }
            '"' => {
                if token_start == idx {
                    quote_open = true;
                }
                in_double = true;
            }
            ' ' | '\t' | '|' | ';' | '>' | '<' | '=' => {
                token_start = idx + ch.len_utf8();
                quote_open = false;
            }
            _ => {}
        }
    }

    (token_start, (in_single || in_double) && quote_open)
}

/// Expand a leading `~` (or `~/...`) to the home directory.
/// Returns the original string unchanged if it doesn't start with `~` or if
/// the home directory can't be determined.
fn expand_tilde(path: &str) -> String {
    if path == "~" {
        if let Some(home) = dirs::home_dir() {
            return home.to_string_lossy().into_owned();
        }
    } else if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest).to_string_lossy().into_owned();
        }
    }
    path.to_string()
}

/// Complete files from a directory with a partial name filter.
///
/// Matching rules (case-insensitive):
/// - Pure prefix match has highest priority (e.g. `au` → `autostack/`)
/// - Prefix-substring match: split input at the longest common prefix with the
///   candidate, then check if the remaining input chars appear in order in the
///   rest of the candidate name.
///   Example: input `al` vs candidate `auto-lang` → prefix `a`, remaining `l`
///   appears in `uto-lang` → match.
///   Example: input `au` vs candidate `a2r-check.txt` → prefix `a`, remaining
///   `u` does NOT appear in `2r-check.txt` → no match.
fn complete_from_dir(
    dir_path: &Path,
    partial: &str,
    dirs_only: bool,
    had_quote: bool,
    completions: &mut Vec<Completion>,
) {
    // Try to read the directory
    let Ok(entries) = std::fs::read_dir(dir_path) else {
        return;
    };

    let partial_lower = partial.to_lowercase();
    let dir_str = dir_path.to_string_lossy();
    let needs_separator = !dir_str.is_empty() && !dir_str.ends_with('/') && !dir_str.ends_with('\\');

    let entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    let mut prefix_matches = Vec::new();
    let mut fuzzy_matches = Vec::new();

    for entry in &entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let name_lower = name.to_lowercase();

        let is_dir = entry.path().is_dir();
        if dirs_only && !is_dir {
            continue;
        }
        let suffix = if is_dir { "/" } else { "" };
        let kind = if is_dir {
            CompletionKind::Directory
        } else {
            CompletionKind::File
        };

        // Build the replacement
        let mut raw_replacement = if dir_str == "." || dir_str.is_empty() {
            name.clone()
        } else {
            format!("{}{}{}", dir_str, if needs_separator { "/" } else { "" }, name)
        };
        raw_replacement.push_str(suffix);
        let replacement = if had_quote || raw_replacement.chars().any(|c| c == ' ' || c == '\t') {
            format!("\"{}\"", raw_replacement)
        } else {
            raw_replacement
        };

        let completion = Completion::with_kind(
            format!("{}{}", name, suffix),
            replacement,
            kind,
        );

        if name_lower.starts_with(&partial_lower) {
            // Exact prefix match — highest priority
            prefix_matches.push(completion);
        } else if is_prefix_subseq_match(&partial_lower, &name_lower) {
            // Prefix-subsequence match — lower priority
            fuzzy_matches.push(completion.as_fuzzy());
        }
    }

    // Prefix matches take priority. Fuzzy (prefix-subsequence) matches are
    // ONLY included when there are zero prefix matches — so typing `cr` with
    // `crates/` present won't also show `Cargo.lock` (which only fuzzy-matches
    // c→C, r→r). This keeps the candidate list clean and predictable.
    if !prefix_matches.is_empty() {
        completions.extend(prefix_matches);
    } else {
        completions.extend(fuzzy_matches);
    }
}

/// Check if `input` matches `candidate` as a "prefix-subsequence" pattern.
///
/// The algorithm finds the longest common prefix between input and candidate,
/// then checks if the remaining input characters appear in order (but not
/// necessarily contiguously) in the rest of the candidate.
///
/// Examples:
/// - input `al`, candidate `auto-lang` → prefix `a`, remaining `l` found in `uto-lang` ✓
/// - input `au`, candidate `a2r-check` → prefix `a`, remaining `u` NOT in `2r-check` ✗
/// - input `al`, candidate `auto-man` → prefix `a`, remaining `l` NOT in `uto-man` ✗
fn is_prefix_subseq_match(input: &str, candidate: &str) -> bool {
    if input.is_empty() || candidate.is_empty() {
        return false;
    }

    // Find longest common prefix length
    let prefix_len = input
        .chars()
        .zip(candidate.chars())
        .take_while(|(a, b)| a == b)
        .count();

    // If no common prefix at all, no match
    if prefix_len == 0 {
        return false;
    }

    // Remaining input chars after the common prefix
    let remaining_input: Vec<char> = input.chars().skip(prefix_len).collect();
    if remaining_input.is_empty() {
        // Input is exactly a prefix of candidate — this would be caught by starts_with
        return false;
    }

    // Remaining candidate after the common prefix
    let remaining_candidate: Vec<char> = candidate.chars().skip(prefix_len).collect();

    // Check if remaining_input chars appear in order in remaining_candidate (subsequence)
    let mut input_idx = 0;
    for &c in &remaining_candidate {
        if input_idx < remaining_input.len() && c == remaining_input[input_idx] {
            input_idx += 1;
        }
    }

    input_idx == remaining_input.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_complete_file_current_dir() {
        let completions = complete_file("src");
        let _ = completions;
    }

    #[test]
    fn test_complete_file_with_slash() {
        let completions = complete_file("./src/");
        let src_exists = std::path::Path::new("./src").exists();
        if src_exists {
            let _ = completions;
        }
    }

    #[test]
    fn test_complete_file_directory_with_slash() {
        let completions = complete_file("src/");
        let src_exists = std::path::Path::new("src").exists();
        if src_exists {
            assert!(!completions.is_empty());
        }
    }

    #[test]
    fn test_complete_file_empty() {
        let completions = complete_file("");
        assert!(!completions.is_empty());
    }

    #[test]
    fn test_complete_no_match() {
        let completions = complete_file("nonexistent_xyz_123");
        assert!(completions.is_empty());
    }

    #[test]
    fn test_file_kind_classification() {
        let completions = complete_file("src/");
        let src_exists = std::path::Path::new("src").exists();
        if src_exists && !completions.is_empty() {
            let dirs: Vec<_> = completions.iter().filter(|c| c.display.ends_with('/')).collect();
            if !dirs.is_empty() {
                assert_eq!(dirs[0].kind, CompletionKind::Directory);
            }
            let files: Vec<_> = completions.iter().filter(|c| !c.display.ends_with('/')).collect();
            if !files.is_empty() {
                assert_eq!(files[0].kind, CompletionKind::File);
            }
        }
    }

    // --- Prefix-subsequence matching tests ---

    #[test]
    fn test_prefix_subseq_basic() {
        // 'al' matches 'auto-lang': prefix 'a', remaining 'l' found in 'uto-lang'
        assert!(is_prefix_subseq_match("al", "auto-lang"));
    }

    #[test]
    fn test_prefix_subseq_no_match_wrong_remaining() {
        // 'al' does NOT match 'auto-man': prefix 'a', remaining 'l' NOT in 'uto-man'
        assert!(!is_prefix_subseq_match("al", "auto-man"));
    }

    #[test]
    fn test_prefix_subseq_no_match_no_common_prefix() {
        // 'au' vs 'a2r-check': prefix 'a', remaining 'u' NOT in '2r-check'
        assert!(!is_prefix_subseq_match("au", "a2r-check"));
    }

    #[test]
    fn test_prefix_subseq_multi_char_remaining() {
        // 'alg' matches 'auto-lang': prefix 'a', remaining 'lg' found as subseq in 'uto-lang'
        assert!(is_prefix_subseq_match("alg", "auto-lang"));
    }

    #[test]
    fn test_prefix_subseq_exact_prefix_is_not_fuzzy() {
        // Input equals a prefix of candidate — this is handled by starts_with, not fuzzy
        assert!(!is_prefix_subseq_match("au", "autostack"));
    }

    #[test]
    fn test_prefix_subseq_empty_input() {
        assert!(!is_prefix_subseq_match("", "anything"));
    }

    #[test]
    fn test_prefix_subseq_empty_candidate() {
        assert!(!is_prefix_subseq_match("abc", ""));
    }

    #[test]
    fn test_prefix_subseq_full_match_but_no_extra() {
        // Input exactly equals candidate — not a fuzzy match
        assert!(!is_prefix_subseq_match("auto", "auto"));
    }

    #[test]
    fn test_prefix_subseq_case_insensitive() {
        // Caller lowercases both args before calling, so this function
        // itself is case-sensitive. Test the contract correctly:
        assert!(is_prefix_subseq_match("al", "auto-lang"));
        // Mixed case would NOT match because function is case-sensitive;
        // the caller is responsible for lowercasing.
        assert!(!is_prefix_subseq_match("al", "Auto-Lang"));
    }

    #[test]
    fn test_complete_file_prefix_priority() {
        // Prefix matches should appear before fuzzy matches
        let completions = complete_file("Cargo");
        if completions.len() >= 2 {
            let first = &completions[0];
            assert!(
                first.display.to_lowercase().starts_with("cargo"),
                "Prefix matches should come first, got: {}",
                first.display
            );
        }
    }

    #[test]
    fn test_expand_tilde() {
        // Bare ~ → home dir
        let expanded = expand_tilde("~");
        assert_ne!(expanded, "~", "bare ~ should be expanded");
        assert!(!expanded.starts_with('~'));

        // ~/sub → home/sub
        let expanded = expand_tilde("~/Documents");
        assert!(!expanded.starts_with('~'));
        assert!(expanded.ends_with("Documents"));

        // Non-tilde paths unchanged
        assert_eq!(expand_tilde("src/main.rs"), "src/main.rs");
        assert_eq!(expand_tilde("./test"), "./test");
        assert_eq!(expand_tilde("/absolute/path"), "/absolute/path");
    }

    #[test]
    fn test_complete_file_tilde_home() {
        // `cat ~/.ashr` should complete to find `.ashrc` in the home dir.
        // We can't assert the exact file exists, but the completion should
        // at least scan the home directory (not fail silently on `~`).
        let completions = complete_file("cat ~/.ashr");
        // If ~/.ashrc exists, it should appear; either way, no panic.
        let _ = completions;
    }

    #[test]
    fn plan104_dirs_only_and_space_quoting() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "ash-p104-comp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let folder = tmp_dir.join("My Folder");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(tmp_dir.join("notes.txt"), "hi").unwrap();

        let dir_prefix = format!("{}/", tmp_dir.display());
        let dirs_only = complete_file_with_options(&format!("cd {dir_prefix}"), true);
        assert_eq!(dirs_only.len(), 1);
        assert_eq!(dirs_only[0].display, "My Folder/");
        assert!(
            dirs_only[0].replacement.starts_with('"') && dirs_only[0].replacement.ends_with('"'),
            "expected quoted replacement, got {}",
            dirs_only[0].replacement
        );

        let quoted = complete_file_with_options(&format!("cat \"{dir_prefix}My F"), false);
        assert_eq!(quoted.len(), 1);
        assert_eq!(quoted[0].display, "My Folder/");
        assert!(quoted[0].replacement.starts_with('"'));
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
