use super::*;

impl Shell {
    /// Expand variables in input string
    /// Supports $name and ${name} syntax, preserving closure parameters inside `{ |...| ... }`.
    pub(super) fn expand_variables(&self, input: &str) -> String {
        let mut result = String::new();
        let mut chars = input.chars().peekable();
        let mut in_var = false;
        let mut in_braced_var = false;
        let mut var_name = String::new();
        let mut closure_stack: Vec<Vec<String>> = Vec::new();
        let mut brace_depth_non_closure: usize = 0;
        let mut in_sq = false;
        let mut in_dq = false;
        let mut esc = false;

        let flush_var = |name: &str, braced: bool, stack: &[Vec<String>], out: &mut String| {
            let is_closure_param = !stack.is_empty()
                && (matches!(name, "it" | "acc")
                    || stack.iter().any(|ps| ps.iter().any(|p| p == name)));
            if is_closure_param {
                out.push('$');
                if braced {
                    out.push('{');
                    out.push_str(name);
                    out.push('}');
                } else {
                    out.push_str(name);
                }
            } else if let Some(value) = self.get_variable(name) {
                out.push_str(&value);
            }
        };

        while let Some(c) = chars.next() {
            if in_braced_var {
                if c == '}' {
                    in_braced_var = false;
                    flush_var(&var_name, true, &closure_stack, &mut result);
                    var_name.clear();
                } else {
                    var_name.push(c);
                }
                continue;
            }
            if in_var {
                if c.is_alphanumeric() || c == '_' {
                    var_name.push(c);
                    continue;
                }
                in_var = false;
                flush_var(&var_name, false, &closure_stack, &mut result);
                var_name.clear();
                // Fall through so `c` (including `}` closing a closure) is processed normally!
            }
            if esc {
                esc = false;
                result.push(c);
                continue;
            }
            if c == '\\' && in_dq {
                esc = true;
                result.push(c);
                continue;
            }
            if c == '\'' && !in_dq {
                in_sq = !in_sq;
                result.push(c);
                continue;
            }
            if c == '"' && !in_sq {
                in_dq = !in_dq;
                result.push(c);
                continue;
            }
            if !in_sq && !in_dq && c == '{' {
                let rest: String = chars.clone().collect();
                let trimmed = rest.trim_start();
                if let Some(after_pipe) = trimmed.strip_prefix('|') {
                    if let Some(end_pipe) = after_pipe.find('|') {
                        let params: Vec<String> = after_pipe[..end_pipe]
                            .split(|ch: char| ch == ',' || ch.is_whitespace())
                            .map(|p| p.trim().trim_start_matches('$').to_string())
                            .filter(|p| !p.is_empty())
                            .collect();
                        closure_stack.push(params);
                    } else {
                        brace_depth_non_closure += 1;
                    }
                } else if !closure_stack.is_empty() {
                    brace_depth_non_closure += 1;
                }
                result.push(c);
                continue;
            }
            if !in_sq && !in_dq && c == '}' {
                if brace_depth_non_closure > 0 {
                    brace_depth_non_closure -= 1;
                } else if !closure_stack.is_empty() {
                    closure_stack.pop();
                }
                result.push(c);
                continue;
            }
            if c == '$' && !in_sq {
                if let Some(&'{') = chars.peek() {
                    chars.next(); // consume '{'
                    in_braced_var = true;
                    in_var = false;
                    var_name.clear();
                } else if matches!(chars.peek(), Some('?' | '@' | '#' | '!')) {
                    let sc = chars.next().unwrap();
                    if let Some(value) = self.get_variable(&sc.to_string()) {
                        result.push_str(&value);
                    }
                } else {
                    in_var = true;
                    in_braced_var = false;
                    var_name.clear();
                }
            } else {
                result.push(c);
            }
        }

        // Handle variable at end of string
        if in_var {
            flush_var(&var_name, false, &closure_stack, &mut result);
        }

        result
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 2.4: Command substitution ($() and backticks)
    // -----------------------------------------------------------------------

    /// Expand command substitution: `$(cmd)` and `` `cmd` ``.
    ///
    /// - `echo "dir: $(pwd)"` → `echo "dir: /home/user"`
    /// - `` echo `whoami` `` → `echo user`
    /// - Supports nesting: `echo $(basename $(pwd))`
    /// - Trailing newlines stripped (bash behavior)
    /// - `$()` inside single quotes is NOT expanded
    pub(super) fn expand_command_substitution(&mut self, input: &str) -> Result<String> {
        // First pass: convert backticks to $() syntax
        let input = Self::convert_backticks(input);

        let mut result = String::new();
        let mut chars = input.chars().peekable();
        let mut in_single_quote = false;

        while let Some(c) = chars.next() {
            if c == '\'' {
                in_single_quote = !in_single_quote;
                result.push(c);
                continue;
            }

            // Inside single quotes: no expansion
            if in_single_quote {
                result.push(c);
                continue;
            }

            // Outside single quotes: check for $(
            if c == '$' {
                if chars.peek() == Some(&'(') {
                    chars.next(); // consume (
                    let mut depth = 1;
                    let mut cmd = String::new();

                    loop {
                        match chars.next() {
                            None => {
                                // Unmatched $( — keep as-is
                                result.push_str("$(");
                                result.push_str(&cmd);
                                break;
                            }
                            Some('$') if chars.peek() == Some(&'(') => {
                                chars.next(); // consume (
                                depth += 1;
                                cmd.push_str("$(");
                            }
                            Some(')') => {
                                depth -= 1;
                                if depth > 0 {
                                    cmd.push(')');
                                } else {
                                    // Matching ) found — execute the command.
                                    // self.execute() → execute_inner() will recursively
                                    // expand any nested $() within `cmd`.
                                    let output = self.execute(&cmd)?;
                                    let trimmed: String = output
                                        .unwrap_or_default()
                                        .trim_end_matches('\n')
                                        .trim_end_matches('\r')
                                        .to_string();
                                    result.push_str(&trimmed);
                                    break;
                                }
                            }
                            Some(other) => {
                                cmd.push(other);
                            }
                        }
                    }
                } else {
                    result.push('$');
                }
            } else {
                result.push(c);
            }
        }

        Ok(result)
    }

    /// Convert backtick command substitution to `$()` syntax.
    ///
    /// `` `whoami` `` → `$(whoami)`, respects single quotes (no conversion inside).
    pub(super) fn convert_backticks(input: &str) -> String {
        let mut result = String::with_capacity(input.len());
        let mut in_single_quote = false;
        let mut in_backtick = false;

        for c in input.chars() {
            if c == '\'' && !in_backtick {
                in_single_quote = !in_single_quote;
                result.push(c);
            } else if c == '`' && !in_single_quote {
                if in_backtick {
                    result.push(')');
                } else {
                    result.push_str("$(");
                }
                in_backtick = !in_backtick;
            } else {
                result.push(c);
            }
        }

        result
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 1.4: Alias system
    // -----------------------------------------------------------------------

    /// Expand aliases in the input. Only the first word of each pipe-segment
    /// is checked against the alias table. Supports multi-segment chains
    /// (e.g. `ll && ga` where both `ll` and `ga` are aliases).
    /// Expand process substitution `<(...)` into temp file paths.
    ///
    /// `diff <(sort file1) <(sort file2)` → `diff /tmp/ash_ps_0 /tmp/ash_ps_1`
    ///
    /// Each `<(...)` spawns the command, captures its stdout to a temp file,
    /// and replaces the expression with the file path.
    pub(super) fn expand_process_substitution(&mut self, input: &str) -> String {
        let mut result = String::new();
        let mut chars = input.char_indices().peekable();
        let mut temp_files: Vec<std::path::PathBuf> = Vec::new();
        let mut in_sq = false;
        let mut in_dq = false;
        let mut esc = false;

        while let Some((i, c)) = chars.next() {
            if esc {
                esc = false;
                result.push(c);
                continue;
            }
            if c == '\\' && in_dq {
                esc = true;
                result.push(c);
                continue;
            }
            if c == '\'' && !in_dq {
                in_sq = !in_sq;
                result.push(c);
                continue;
            }
            if c == '"' && !in_sq {
                in_dq = !in_dq;
                result.push(c);
                continue;
            }
            // Detect <( pattern outside quotes
            if !in_sq && !in_dq && c == '<' && chars.peek().map(|(_, c)| *c) == Some('(') {
                // Skip the '('
                chars.next();
                // Find matching closing )
                let mut depth = 1;
                let start = i + 2; // after <(
                let mut end = start;
                while let Some((j, ch)) = chars.next() {
                    if ch == '(' {
                        depth += 1;
                    } else if ch == ')' {
                        depth -= 1;
                        if depth == 0 {
                            end = j;
                            break;
                        }
                    }
                }
                if depth != 0 {
                    // Unmatched — leave as-is
                    result.push_str(&input[i..]);
                    break;
                }
                let cmd = &input[start..end];
                // Execute the command and capture output to temp file
                if let Ok(tmp_path) = self.capture_to_temp(cmd) {
                    result.push_str(&tmp_path.to_string_lossy());
                    temp_files.push(tmp_path);
                } else {
                    // On failure, leave the <(...) as-is
                    result.push_str("<(");
                    result.push_str(cmd);
                    result.push(')');
                }
            } else {
                result.push(c);
            }
        }

        // Store temp files for cleanup (they'll be cleaned on shell drop or next command)
        self.temp_files_for_cleanup = temp_files;

        result
    }

    /// Execute a command and capture its stdout to a temporary file.
    pub(super) fn capture_to_temp(&mut self, cmd: &str) -> Result<std::path::PathBuf> {
        let tmp_dir = std::env::temp_dir();
        let tmp_name = format!("ash_ps_{}", std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos());
        let tmp_path = tmp_dir.join(tmp_name);

        // Execute the command and capture output
        let output = self.execute(cmd)?;
        let content = output.unwrap_or_default();
        std::fs::write(&tmp_path, &content)
            .map_err(|e| miette::miette!("process substitution: {}", e))?;

        Ok(tmp_path)
    }

    ///
    /// Prevents infinite recursion with a max expansion depth of 10.
    pub(super) fn expand_aliases(&self, input: &str) -> String {
        if self.aliases.is_empty() {
            return input.to_string();
        }

        // Split by pipe/chain operators, expand first word of each segment,
        // then reassemble. We reuse parse_chain for splitting.
        let segments = parse_chain(input);
        let mut result = String::new();

        for seg in &segments {
            // Expand the first word of this segment
            let expanded_cmd = self.expand_alias_first_word(&seg.command, 0);
            result.push_str(&expanded_cmd);
            if let Some(ref op) = seg.op {
                match op {
                    ChainOp::Pipe => result.push_str(" | "),
                    ChainOp::ErrPipe => result.push_str(" e| "),
                    ChainOp::OutErrPipe => result.push_str(" o+e| "),
                    ChainOp::And => result.push_str(" && "),
                    ChainOp::Or => result.push_str(" || "),
                    ChainOp::Seq => result.push_str("; "),
                }
            }
        }

        result
    }

    /// Expand the first word of a single command via aliases, up to `max_depth`.
    pub(super) fn expand_alias_first_word(&self, command: &str, depth: usize) -> String {
        if depth > 10 {
            return command.to_string(); // prevent infinite recursion
        }

        let trimmed = command.trim_start();
        if trimmed.is_empty() {
            return command.to_string();
        }

        // Find the first word
        let first_word_end = trimmed.find(|c: char| c.is_whitespace()).unwrap_or(trimmed.len());
        let first_word = &trimmed[..first_word_end];

        if let Some(expansion) = self.aliases.get(first_word) {
            let rest = &trimmed[first_word_end..];
            let expanded = format!("{}{}", expansion, rest);
            // Recursively expand in case the alias itself starts with an alias
            return self.expand_alias_first_word(&expanded, depth + 1);
        }

        command.to_string()
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 2.2: Tilde expansion
    // -----------------------------------------------------------------------

    /// Expand `~` and `~/path` to the user's home directory.
    ///
    /// Only expands `~` at word boundaries (after whitespace or at start of string).
    /// `~` inside quotes is NOT expanded.
    pub(super) fn expand_tilde(&self, input: &str) -> String {
        let home = match dirs::home_dir() {
            Some(h) => h.to_string_lossy().to_string(),
            None => return input.to_string(),
        };
        // On Windows the home path uses backslashes (C:\Users\foo). We expand
        // `~` BEFORE word-splitting/quote-parsing runs, and the quote parser
        // treats a bare `\` as an escape char — which would strip the
        // separators out of the expanded path (C:\Users\foo → C:Usersfoo).
        // Normalizing to forward slashes avoids that, and forward-slash paths
        // are accepted by std::path on Windows.
        #[cfg(windows)]
        let home = home.replace('\\', "/");

        let mut result = String::with_capacity(input.len() + 64);
        let mut chars = input.chars().peekable();
        let mut in_single_quote = false;
        let mut in_double_quote = false;
        let mut word_start = true;

        while let Some(c) = chars.next() {
            match c {
                '\'' if !in_double_quote => {
                    in_single_quote = !in_single_quote;
                    result.push(c);
                    word_start = false;
                }
                '"' if !in_single_quote => {
                    in_double_quote = !in_double_quote;
                    result.push(c);
                    word_start = false;
                }
                ' ' | '\t' | '|' | '&' | ';' if !in_single_quote && !in_double_quote => {
                    result.push(c);
                    word_start = true;
                }
                '~' if word_start && !in_single_quote && !in_double_quote => {
                    // Check what follows ~
                    match chars.peek() {
                        Some('/') => {
                            // ~/path → home + /path
                            chars.next(); // consume /
                            result.push_str(&home);
                            result.push('/');
                        }
                        Some(&' ') | Some(&'\t') | Some(&'|') | Some(&'&') | Some(&';') | None => {
                            // Lone ~ → home
                            result.push_str(&home);
                        }
                        _ => {
                            // ~user or ~user/path — look up user's home dir.
                            let mut username = String::new();
                            while let Some(&c2) = chars.peek() {
                                if c2 == '/' || c2 == ' ' || c2 == '\t' || c2 == '|' || c2 == '&' || c2 == ';' {
                                    break;
                                }
                                username.push(c2);
                                chars.next();
                            }
                            if let Some(user_home) = lookup_user_home(&username) {
                                #[cfg(windows)]
                                let user_home = user_home.replace('\\', "/");
                                result.push_str(&user_home);
                            } else {
                                // User not found — keep ~username literal.
                                result.push('~');
                                result.push_str(&username);
                            }
                        }
                    }
                    word_start = false;
                }
                _ => {
                    result.push(c);
                    word_start = false;
                }
            }
        }

        result
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 2.1: Glob expansion
    // -----------------------------------------------------------------------

    /// Expand glob patterns (`*`, `?`, `**/`) in command arguments.
    ///
    /// The first element (command name) is never expanded.
    /// If a pattern has no matches, the original pattern is kept (like bash).
    /// Results are sorted alphabetically (like bash).
    /// Expand glob patterns (`*`, `?`, `**/`) in parsed tokens, skipping command
    /// name (index 0) and any quoted tokens (`"*.rs"`, `'*.txt'`).
    pub(super) fn expand_globs_tokens(
        &self,
        tokens: &[ash_core::parser::quote::ParsedToken],
    ) -> Vec<String> {
        let mut expanded = Vec::with_capacity(tokens.len());

        for (i, token) in tokens.iter().enumerate() {
            if i == 0 || token.quoted {
                expanded.push(token.value.clone());
                continue;
            }
            self.push_glob_expanded(&token.value, &mut expanded);
        }

        expanded
    }

    pub(super) fn expand_globs(&self, parts: &[String]) -> Vec<String> {
        let mut expanded = Vec::with_capacity(parts.len());

        for (i, part) in parts.iter().enumerate() {
            if i == 0 {
                // Command name — never expand
                expanded.push(part.clone());
                continue;
            }
            self.push_glob_expanded(part, &mut expanded);
        }

        expanded
    }

    fn push_glob_expanded(&self, part: &str, expanded: &mut Vec<String>) {
        // Only expand if the argument contains glob metacharacters
        if !part.contains('*') && !part.contains('?') {
            expanded.push(part.to_string());
            return;
        }

        // Build absolute pattern for glob crate
        let pattern = if part.starts_with('/') || part.starts_with('\\') {
            part.to_string()
        } else {
            format!("{}/{}", self.current_dir.display(), part)
        };

        // On Windows, normalize path separators for glob
        #[cfg(windows)]
        let pattern = pattern.replace('\\', "/");

        match glob::glob(&pattern) {
            Ok(paths) => {
                let mut matches: Vec<String> = paths
                    .filter_map(|p| p.ok())
                    .map(|p| {
                        // Convert back to relative path if it was originally relative
                        let abs = p.to_string_lossy().to_string();
                        #[cfg(windows)]
                        let abs = abs.replace('\\', "/");
                        if !part.starts_with('/') && !part.starts_with('\\') {
                            let prefix = format!("{}/", self.current_dir.display());
                            #[cfg(windows)]
                            let prefix = prefix.replace('\\', "/");
                            if let Some(rel) = abs.strip_prefix(&prefix) {
                                return rel.to_string();
                            }
                        }
                        abs
                    })
                    .collect();
                if matches.is_empty() {
                    // No matches — keep original pattern (bash behaviour)
                    expanded.push(part.to_string());
                } else {
                    matches.sort();
                    expanded.extend(matches);
                }
            }
            Err(_) => {
                // Invalid pattern — keep original
                expanded.push(part.to_string());
            }
        }
    }

}

// ── Plan 309 Task 2.4: Brace expansion ──────────────────────────────────

/// Expand `{a,b,c}` brace expressions. Simple single-level (no nesting).
/// Escape a string as a JSON string literal (Plan 007 --json output).
pub(super) fn json_string_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `file.{txt,md}` → `file.txt file.md`
/// `a{b,c}d` → `abd acd`
pub(super) fn expand_braces(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut result = String::new();
    let mut i = 0;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut esc = false;

    while i < n {
        let ch = chars[i];
        if esc {
            esc = false;
            result.push(ch);
            i += 1;
            continue;
        }
        if ch == '\\' && in_dq {
            esc = true;
            result.push(ch);
            i += 1;
            continue;
        }
        if ch == '\'' && !in_dq {
            in_sq = !in_sq;
            result.push(ch);
            i += 1;
            continue;
        }
        if ch == '"' && !in_sq {
            in_dq = !in_dq;
            result.push(ch);
            i += 1;
            continue;
        }
        if ch == '{' && !in_sq && !in_dq {
            // Find the matching close brace on the same level.
            if let Some(close) = find_matching_brace(&chars, i) {
                let inner: String = chars[i + 1..close].iter().collect();
                if inner.trim_start().starts_with('|') {
                    // Closure `{ |...| ... }`: copy verbatim without expanding inner `{a:1,b:2}`.
                    result.extend(&chars[i..=close]);
                    i = close + 1;
                    continue;
                }
                // Check it looks like a brace list (has comma, no spaces in items).
                let options: Vec<&str> = inner.split(',').collect();
                if options.len() >= 2
                    && options
                        .iter()
                        .all(|o| !o.is_empty() && !o.chars().any(char::is_whitespace))
                {
                    // Extract prefix and suffix.
                    let prefix: String = result.drain(..).collect(); // everything before { is prefix
                    let suffix_start = close + 1;

                    // Generate each option.
                    let mut expansions = Vec::new();
                    for opt in &options {
                        let mut exp = prefix.clone();
                        exp.push_str(opt);
                        // Recursively expand braces in the suffix.
                        let suffix: String = chars[suffix_start..].iter().collect();
                        let suffix_expanded = expand_braces_suffix(&suffix);
                        exp.push_str(&suffix_expanded);
                        expansions.push(exp);
                    }
                    return expansions.join(" ");
                }
            }
        }
        result.push(ch);
        i += 1;
    }
    input.to_string()
}

/// Find the matching close brace for an opening brace at position `start`.
pub(super) fn find_matching_brace(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 0;
    for i in start..chars.len() {
        match chars[i] {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Recursively expand braces in a suffix string (for chained braces like {a,b}{1,2}).
pub(super) fn expand_braces_suffix(suffix: &str) -> String {
    // For MVP, just return as-is (no chained brace expansion).
    // Full cartesian product would go here.
    suffix.to_string()
}

// ── Plan 309 Task 2.4: Arithmetic expansion $(( )) ──────────────────────

/// Expand `$((expression))` arithmetic expressions in the input.
/// Called from expand_variables.
pub(super) fn expand_arithmetic(input: &str) -> String {
    let mut result = String::new();
    let mut i = 0;

    while i < input.len() {
        // Look for $((
        if input[i..].starts_with("$((") {
            // Find the closing ))
            if let Some(close) = find_arithmetic_close(&input[i + 3..]) {
                let expr = &input[i + 3..i + 3 + close];
                if let Ok(val) = eval_arithmetic(expr.trim()) {
                    result.push_str(&val.to_string());
                } else {
                    result.push_str(&input[i..i + 3 + close + 2]); // keep original on error
                }
                i += 3 + close + 2; // skip $(( expr ))
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("nonempty input");
        result.push(ch);
        i += ch.len_utf8();
    }
    result
}

/// Find the closing `))` for an arithmetic expression.
pub(super) fn find_arithmetic_close(s: &str) -> Option<usize> {
    let mut depth = 0;
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b')' && bytes[i + 1] == b')' && depth == 0 {
            return Some(i);
        }
        if bytes[i] == b'(' {
            depth += 1;
        } else if bytes[i] == b')' && depth > 0 {
            depth -= 1;
        }
    }
    None
}

/// Simple recursive-descent arithmetic evaluator.
/// Supports: + - * / % and integer literals.
pub(super) fn eval_arithmetic(expr: &str) -> Result<i64, String> {
    let tokens: Vec<char> = expr.chars().filter(|c| !c.is_whitespace()).collect();
    let mut pos = 0;
    let result = parse_expr(&tokens, &mut pos)?;
    if pos != tokens.len() {
        return Err(format!("unexpected token at {}", pos));
    }
    Ok(result)
}

pub(super) fn parse_expr(tokens: &[char], pos: &mut usize) -> Result<i64, String> {
    let mut left = parse_term(tokens, pos)?;
    while *pos < tokens.len() {
        match tokens[*pos] {
            '+' => { *pos += 1; left += parse_term(tokens, pos)?; }
            '-' => { *pos += 1; left -= parse_term(tokens, pos)?; }
            _ => break,
        }
    }
    Ok(left)
}

pub(super) fn parse_term(tokens: &[char], pos: &mut usize) -> Result<i64, String> {
    let mut left = parse_factor(tokens, pos)?;
    while *pos < tokens.len() {
        match tokens[*pos] {
            '*' => { *pos += 1; left *= parse_factor(tokens, pos)?; }
            '/' => { *pos += 1; let r = parse_factor(tokens, pos)?; if r == 0 { return Err("div by zero".into()); } left /= r; }
            '%' => { *pos += 1; let r = parse_factor(tokens, pos)?; if r == 0 { return Err("mod by zero".into()); } left %= r; }
            _ => break,
        }
    }
    Ok(left)
}

pub(super) fn parse_factor(tokens: &[char], pos: &mut usize) -> Result<i64, String> {
    if *pos >= tokens.len() {
        return Err("unexpected end".into());
    }
    if tokens[*pos] == '(' {
        *pos += 1; // consume (
        let val = parse_expr(tokens, pos)?;
        if *pos < tokens.len() && tokens[*pos] == ')' {
            *pos += 1; // consume )
        }
        return Ok(val);
    }
    // Negative number.
    if tokens[*pos] == '-' {
        *pos += 1;
        return Ok(-parse_factor(tokens, pos)?);
    }
    // Number literal.
    let start = *pos;
    while *pos < tokens.len() && tokens[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if start == *pos {
        return Err(format!("expected number at {}", *pos));
    }
    let num_str: String = tokens[start..*pos].iter().collect();
    num_str.parse().map_err(|e: std::num::ParseIntError| e.to_string())
}

