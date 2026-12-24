//! Live semantic syntax highlighting for ASH shell input (PLAN-089 T-02).
//!
//! Implements reedline's `Highlighter` trait with Fish-style semantic validation:
//! - Built-ins, aliases, and abbreviations: Cyan + Bold
//! - AutoLang keywords: Purple + Bold
//! - Valid external commands (cached PATH lookup or existing relative path): Green
//! - Unknown / misspelled commands: Red
//! - Existing file/directory paths in argument position: Underlined
//! - Unclosed quotes: Red + Underlined
//! - Also mirrors the live `(line, cursor)` into `LiveBuffer` for inline `abbr`
//!   expansion, even when syntax highlighting is disabled.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use auto_shell::abbr::AbbrTable;
use nu_ansi_term::Style;
use reedline::{Highlighter, StyledText};

use super::color::resolve_fg;

/// One Dark-inspired 24-bit theme for syntax highlighting (Plan 317 / PLAN-089).
const THEME_CMD_BUILTIN: (u8, u8, u8) = (86, 182, 194); // cyan
const THEME_CMD_EXTERNAL: (u8, u8, u8) = (152, 195, 121); // green
const THEME_CMD_INVALID: (u8, u8, u8) = (224, 108, 117); // red
const THEME_STRING: (u8, u8, u8) = (229, 192, 123); // warm yellow
const THEME_FLAG: (u8, u8, u8) = (97, 175, 239); // blue
const THEME_OP: (u8, u8, u8) = (198, 120, 221); // purple
const THEME_VAR: (u8, u8, u8) = (224, 108, 117); // red
const THEME_REDIRECT: (u8, u8, u8) = (92, 99, 112); // gray

const PATH_CACHE_TTL: Duration = Duration::from_secs(10);

const AUTO_KEYWORDS: &[&str] = &[
    "fn", "let", "var", "mut", "const", "if", "else", "for", "while", "type", "enum", "use",
    "try", "return",
];

/// Live buffer snapshot updated on every `Highlighter::highlight` call so
/// `AbbrEditMode` can inspect the current line and cursor without reedline
/// exposing `LineBuffer` to `EditMode::parse_event`.
#[derive(Debug, Clone, Default)]
pub struct LiveBuffer {
    pub text: String,
    pub cursor: usize,
}

/// Cached set of executable command names discovered on `PATH`.
#[derive(Debug, Default)]
pub struct PathCommandCache {
    cached_path: Option<String>,
    refreshed_at: Option<Instant>,
    commands: HashSet<String>,
}

impl PathCommandCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return true if `cmd` exists as an executable on `PATH` (refreshing if
    /// `PATH` changed or the 10-second TTL expired).
    pub fn contains(&mut self, cmd: &str, path_env: Option<&str>) -> bool {
        let should_refresh = match (self.refreshed_at, &self.cached_path, path_env) {
            (None, _, _) => true,
            (Some(ts), _, _) if ts.elapsed() >= PATH_CACHE_TTL => true,
            (_, prev, curr) if prev.as_deref() != curr => true,
            _ => false,
        };
        if should_refresh {
            self.refresh(path_env);
        }
        #[cfg(windows)]
        {
            self.commands.contains(&cmd.to_ascii_lowercase())
        }
        #[cfg(not(windows))]
        {
            self.commands.contains(cmd)
        }
    }

    fn refresh(&mut self, path_env: Option<&str>) {
        self.commands.clear();
        self.cached_path = path_env.map(str::to_string);
        self.refreshed_at = Some(Instant::now());

        let Some(path_str) = path_env else {
            return;
        };

        #[cfg(windows)]
        let pathext: Vec<String> = std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD;.PS1".to_string())
            .split(';')
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .collect();

        for dir in std::env::split_paths(path_str) {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_dir() {
                    continue;
                }
                let name = entry.file_name();
                let name_str = name.to_string_lossy();

                #[cfg(windows)]
                {
                    let lower = name_str.to_ascii_lowercase();
                    self.commands.insert(lower.clone());
                    for ext in &pathext {
                        if let Some(stem) = lower.strip_suffix(ext) {
                            if !stem.is_empty() {
                                self.commands.insert(stem.to_string());
                            }
                        }
                    }
                }

                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Ok(meta) = entry.metadata() {
                        if meta.permissions().mode() & 0o111 != 0 {
                            self.commands.insert(name_str.into_owned());
                        }
                    }
                }

                #[cfg(not(any(windows, unix)))]
                {
                    self.commands.insert(name_str.into_owned());
                }
            }
        }
    }
}

/// Shared semantic context used by `AshHighlighter`.
pub struct HighlightContext {
    pub builtins: HashSet<String>,
    pub aliases: HashSet<String>,
    pub abbreviations: Arc<RwLock<AbbrTable>>,
    pub cwd: PathBuf,
    pub path_env: Option<String>,
    pub path_cache: PathCommandCache,
}

impl HighlightContext {
    pub fn new(
        builtins: HashSet<String>,
        aliases: HashSet<String>,
        abbreviations: Arc<RwLock<AbbrTable>>,
        cwd: PathBuf,
        path_env: Option<String>,
    ) -> Self {
        Self {
            builtins,
            aliases,
            abbreviations,
            cwd,
            path_env,
            path_cache: PathCommandCache::new(),
        }
    }

    fn is_builtin_like(&self, word: &str) -> bool {
        if self.builtins.contains(word) || self.aliases.contains(word) {
            return true;
        }
        self.abbreviations
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .contains_name(word)
    }

    fn is_valid_external(&mut self, word: &str) -> bool {
        if word.contains('/') || word.contains('\\') {
            return resolve_candidate_path(word, &self.cwd)
                .map(|p| p.exists())
                .unwrap_or(false);
        }
        let path_env = self.path_env.clone();
        self.path_cache.contains(word, path_env.as_deref())
    }
}

/// Shell syntax highlighter for reedline.
pub struct AshHighlighter {
    ctx: Option<Arc<RwLock<HighlightContext>>>,
    fallback_builtins: HashSet<&'static str>,
    live_buffer: Option<Arc<Mutex<LiveBuffer>>>,
    enabled: bool,
}

impl AshHighlighter {
    /// Legacy constructor (static builtin set, no semantic path/PATH validation).
    pub fn new() -> Self {
        let fallback_builtins: HashSet<&'static str> = [
            "cd", "pwd", "echo", "help", "clear", "exit", "quit", "q",
            "alias", "unalias", "abbr", "source", ".",
            "set", "export", "unset", "use",
            "jobs", "fg", "bg", "suspend", "history",
            "ls", "l", "mkdir", "rm", "cp", "mv", "touch", "find", "glob",
            "stat", "du", "file", "tee", "ln",
            "cat", "head", "tail", "sort", "uniq", "wc", "grep",
            "cut", "paste", "tr", "split", "rev", "column", "fmt", "diff",
            "from_json", "to_json", "from_csv", "to_csv",
            "from_toml", "to_toml", "from_yaml", "to_yaml",
            "from_xml", "to_xml",
            "str_replace", "str_contains", "str_split", "str_join",
            "str_trim", "str_case", "str_length",
            "math_sum", "math_avg", "math_min", "math_max", "math_round",
            "select", "get", "where", "update", "insert", "each",
            "build", "run",
            "http_get", "http_post", "http_put", "http_delete", "http_head",
            "url_encode",
            "date", "sleep", "which", "version", "ps", "sys",
            "up", "u", "b",
        ]
        .into_iter()
        .collect();

        Self {
            ctx: None,
            fallback_builtins,
            live_buffer: None,
            enabled: true,
        }
    }

    /// Context-aware constructor wired to `Repl` state and `LiveBuffer`.
    pub fn with_context(
        ctx: Arc<RwLock<HighlightContext>>,
        live_buffer: Arc<Mutex<LiveBuffer>>,
        enabled: bool,
    ) -> Self {
        Self {
            ctx: Some(ctx),
            fallback_builtins: HashSet::new(),
            live_buffer: Some(live_buffer),
            enabled,
        }
    }

    fn record_live_buffer(&self, line: &str, cursor: usize) {
        if let Some(ref buf) = self.live_buffer {
            if let Ok(mut guard) = buf.lock() {
                guard.text.clear();
                guard.text.push_str(line);
                guard.cursor = cursor;
            }
        }
    }
}

impl Default for AshHighlighter {
    fn default() -> Self {
        Self::new()
    }
}

impl Highlighter for AshHighlighter {
    fn highlight(&self, line: &str, cursor: usize) -> StyledText {
        self.record_live_buffer(line, cursor);

        let mut styled = StyledText::new();
        if !self.enabled {
            if !line.is_empty() {
                styled.push((Style::new(), line.to_string()));
            }
            return styled;
        }

        let mut chars = line.char_indices().peekable();
        let len = line.len();

        let mut first_word = true;
        let mut after_pipe_or_op = true;
        let mut i = 0;

        let cmd_builtin_style = Style::new()
            .fg(resolve_fg(
                THEME_CMD_BUILTIN.0,
                THEME_CMD_BUILTIN.1,
                THEME_CMD_BUILTIN.2,
            ))
            .bold();
        let cmd_external_style = Style::new().fg(resolve_fg(
            THEME_CMD_EXTERNAL.0,
            THEME_CMD_EXTERNAL.1,
            THEME_CMD_EXTERNAL.2,
        ));
        let cmd_invalid_style = Style::new().fg(resolve_fg(
            THEME_CMD_INVALID.0,
            THEME_CMD_INVALID.1,
            THEME_CMD_INVALID.2,
        ));
        let string_style = Style::new().fg(resolve_fg(
            THEME_STRING.0,
            THEME_STRING.1,
            THEME_STRING.2,
        ));
        let error_style = Style::new()
            .fg(resolve_fg(
                THEME_CMD_INVALID.0,
                THEME_CMD_INVALID.1,
                THEME_CMD_INVALID.2,
            ))
            .underline();
        let flag_style = Style::new().fg(resolve_fg(THEME_FLAG.0, THEME_FLAG.1, THEME_FLAG.2));
        let op_style = Style::new()
            .fg(resolve_fg(THEME_OP.0, THEME_OP.1, THEME_OP.2))
            .bold();
        let var_style = Style::new().fg(resolve_fg(THEME_VAR.0, THEME_VAR.1, THEME_VAR.2));
        let redirect_style = Style::new().fg(resolve_fg(
            THEME_REDIRECT.0,
            THEME_REDIRECT.1,
            THEME_REDIRECT.2,
        ));
        let default_style = Style::new();
        let path_style = Style::new().underline();

        while i < len {
            let c = match chars.peek() {
                Some(&(_, ch)) => ch,
                None => break,
            };

            // Whitespace
            if c == ' ' || c == '\t' {
                let start = i;
                while let Some(&(_, ch)) = chars.peek() {
                    if ch != ' ' && ch != '\t' {
                        break;
                    }
                    chars.next();
                    i += ch.len_utf8();
                }
                styled.push((default_style, line[start..i].to_string()));
                continue;
            }

            // String literals: "..." or '...'
            if c == '"' || c == '\'' {
                let quote = c;
                let start = i;
                chars.next();
                i += quote.len_utf8();
                let mut closed = false;
                while let Some(&(_, ch)) = chars.peek() {
                    if ch == '\\' && quote == '"' {
                        chars.next();
                        i += 1;
                        if let Some(&(_, esc)) = chars.peek() {
                            chars.next();
                            i += esc.len_utf8();
                        }
                    } else if ch == quote {
                        chars.next();
                        i += quote.len_utf8();
                        closed = true;
                        break;
                    } else {
                        chars.next();
                        i += ch.len_utf8();
                    }
                }
                let style = if closed { string_style } else { error_style };
                styled.push((style, line[start..i].to_string()));
                first_word = false;
                after_pipe_or_op = false;
                continue;
            }

            // Variable: $VAR or ${VAR} or $(cmd)
            if c == '$' {
                let start = i;
                chars.next();
                i += 1;
                if let Some(&(_, '{')) = chars.peek() {
                    chars.next();
                    i += 1;
                    while let Some(&(_, ch)) = chars.peek() {
                        chars.next();
                        i += ch.len_utf8();
                        if ch == '}' {
                            break;
                        }
                    }
                } else if let Some(&(_, '(')) = chars.peek() {
                    chars.next();
                    i += 1;
                    let mut depth = 1usize;
                    while let Some(&(_, ch)) = chars.peek() {
                        chars.next();
                        i += ch.len_utf8();
                        if ch == '(' {
                            depth += 1;
                        } else if ch == ')' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                } else {
                    while let Some(&(_, ch)) = chars.peek() {
                        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '?' {
                            chars.next();
                            i += ch.len_utf8();
                        } else {
                            break;
                        }
                    }
                }
                styled.push((var_style, line[start..i].to_string()));
                first_word = false;
                after_pipe_or_op = false;
                continue;
            }

            // Operators and pipes: |, &&, ||, ;
            if c == '|' || c == ';' {
                let start = i;
                chars.next();
                i += 1;
                if c == '|' {
                    if let Some(&(_, '|')) = chars.peek() {
                        chars.next();
                        i += 1;
                    }
                }
                styled.push((op_style, line[start..i].to_string()));
                after_pipe_or_op = true;
                continue;
            }
            if c == '&' {
                let start = i;
                chars.next();
                i += 1;
                if let Some(&(_, '&')) = chars.peek() {
                    chars.next();
                    i += 1;
                }
                styled.push((op_style, line[start..i].to_string()));
                after_pipe_or_op = true;
                continue;
            }

            // Redirects: >, >>, <, 2>, 2>>, 2>&1
            if c == '>'
                || c == '<'
                || (c == '2' && line.as_bytes().get(i + 1) == Some(&b'>'))
            {
                let start = i;
                if c == '2' {
                    chars.next();
                    i += 1;
                }
                chars.next();
                i += 1;
                if let Some(&(_, '>')) = chars.peek() {
                    chars.next();
                    i += 1;
                }
                if let Some(&(_, '&')) = chars.peek() {
                    chars.next();
                    i += 1;
                    if let Some(&(_, '1')) = chars.peek() {
                        chars.next();
                        i += 1;
                    }
                }
                styled.push((redirect_style, line[start..i].to_string()));
                continue;
            }

            // Word (command name, flag, or argument)
            let start = i;
            while let Some(&(_, ch)) = chars.peek() {
                if matches!(
                    ch,
                    ' ' | '\t' | '|' | ';' | '&' | '>' | '<' | '"' | '\'' | '$'
                ) {
                    break;
                }
                if ch == '2' && line.as_bytes().get(i + 1) == Some(&b'>') {
                    break;
                }
                chars.next();
                i += ch.len_utf8();
            }
            let word = &line[start..i];

            if first_word || after_pipe_or_op {
                let is_command_prefix = word == "command";
                let style = if let Some(ref ctx_lock) = self.ctx {
                    if let Some(escaped) = word.strip_prefix('^').filter(|s| !s.is_empty()) {
                        let mut ctx = ctx_lock.write().unwrap_or_else(|p| p.into_inner());
                        if ctx.is_valid_external(escaped) {
                            cmd_external_style
                        } else {
                            cmd_invalid_style
                        }
                    } else if AUTO_KEYWORDS.contains(&word) {
                        op_style
                    } else if cfg!(windows)
                        && word.len() == 2
                        && word.as_bytes()[0].is_ascii_alphabetic()
                        && word.as_bytes()[1] == b':'
                    {
                        cmd_builtin_style
                    } else {
                        let mut ctx = ctx_lock.write().unwrap_or_else(|p| p.into_inner());
                        if ctx.is_builtin_like(word) {
                            cmd_builtin_style
                        } else if ctx.is_valid_external(word) {
                            cmd_external_style
                        } else if looks_like_auto_expr_token(word, &line[i..]) {
                            cmd_external_style
                        } else {
                            cmd_invalid_style
                        }
                    }
                } else if self.fallback_builtins.contains(word) {
                    cmd_builtin_style
                } else {
                    cmd_external_style
                };
                styled.push((style, word.to_string()));
                first_word = false;
                // Keep command-position highlighting for the argument after `command`.
                after_pipe_or_op = is_command_prefix;
            } else if word.starts_with('-') {
                styled.push((flag_style, word.to_string()));
            } else if let Some(ref ctx_lock) = self.ctx {
                let is_existing_path = {
                    let ctx = ctx_lock.read().unwrap_or_else(|p| p.into_inner());
                    is_candidate_path(word)
                        && resolve_candidate_path(word, &ctx.cwd)
                            .map(|p| p.exists())
                            .unwrap_or(false)
                };
                let style = if is_existing_path {
                    path_style
                } else {
                    default_style
                };
                styled.push((style, word.to_string()));
            } else {
                styled.push((default_style, word.to_string()));
            }
        }

        styled
    }
}

fn looks_like_auto_expr_token(word: &str, rest: &str) -> bool {
    if word.contains('(') || word.starts_with('{') || word.starts_with('[') {
        return true;
    }
    if word.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return true;
    }
    let trimmed = rest.trim_start();
    trimmed.starts_with('=')
        || trimmed.starts_with('+')
        || trimmed.starts_with('-')
        || trimmed.starts_with('*')
        || trimmed.starts_with('/')
}

fn is_candidate_path(word: &str) -> bool {
    !word.is_empty()
        && word.len() < 260
        && !word.starts_with("\\\\")
        && !word.starts_with("http://")
        && !word.starts_with("https://")
}

fn resolve_candidate_path(word: &str, cwd: &Path) -> Option<PathBuf> {
    if word == "~" {
        return auto_shell::auto_config::home_dir();
    }
    if let Some(rest) = word.strip_prefix("~/").or_else(|| word.strip_prefix("~\\")) {
        return auto_shell::auto_config::home_dir().map(|h| h.join(rest));
    }
    let p = Path::new(word);
    if p.is_absolute() {
        Some(p.to_path_buf())
    } else {
        Some(cwd.join(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn highlight_line(line: &str) -> String {
        let h = AshHighlighter::new();
        h.highlight(line, 0).render_simple()
    }

    fn make_ctx_highlighter(dir: &Path, enabled: bool) -> (AshHighlighter, Arc<Mutex<LiveBuffer>>) {
        let mut builtins = HashSet::new();
        builtins.insert("ls".to_string());
        builtins.insert("echo".to_string());

        let mut aliases = HashSet::new();
        aliases.insert("ll".to_string());

        let mut abbrs = AbbrTable::new();
        abbrs
            .add(auto_shell::abbr::AbbrEntry::simple("gs", "git status"))
            .unwrap();
        let abbrs = Arc::new(RwLock::new(abbrs));

        let ctx = Arc::new(RwLock::new(HighlightContext::new(
            builtins,
            aliases,
            abbrs,
            dir.to_path_buf(),
            None,
        )));
        let live = Arc::new(Mutex::new(LiveBuffer::default()));
        let h = AshHighlighter::with_context(ctx, Arc::clone(&live), enabled);
        (h, live)
    }

    #[test]
    fn test_highlight_builtin() {
        let result = highlight_line("ls -la");
        assert!(result.contains("\x1b["));
    }

    #[test]
    fn test_highlight_empty() {
        let result = highlight_line("");
        assert!(result.is_empty());
    }

    #[test]
    fn test_highlight_variable() {
        let result = highlight_line("echo $HOME");
        assert!(result.contains("\x1b["));
    }

    #[test]
    fn test_highlight_pipe() {
        let result = highlight_line("ls | grep foo");
        assert!(result.contains("\x1b["));
    }

    #[test]
    fn test_highlight_string() {
        let result = highlight_line("echo \"hello world\"");
        assert!(result.contains("\x1b["));
    }

    #[test]
    fn test_highlight_and_chain() {
        let result = highlight_line("cd /tmp && ls");
        assert!(result.contains("\x1b["));
    }

    #[test]
    fn semantic_validates_unknown_cmd_alias_abbr_and_existing_path() {
        let temp = std::env::temp_dir().join(format!("ash-hl-{}", std::process::id()));
        std::fs::create_dir_all(&temp).unwrap();
        let file = temp.join("exists.txt");
        std::fs::write(&file, "hi").unwrap();

        let (h, live) = make_ctx_highlighter(&temp, true);

        // Unknown command gets red invalid style (224, 108, 117)
        let bad = h.highlight("definitely_unknown_cmd exists.txt missing.txt", 10);
        let red_seq = Style::new()
            .fg(resolve_fg(THEME_CMD_INVALID.0, THEME_CMD_INVALID.1, THEME_CMD_INVALID.2))
            .prefix()
            .to_string();
        let bad_rendered = bad.render_simple();
        assert!(bad_rendered.contains(&red_seq), "rendered={bad_rendered:?}");

        // Existing path is underlined; non-existing path is not.
        let underline_prefix = Style::new().underline().prefix().to_string();
        assert!(bad_rendered.contains(&underline_prefix));
        assert_eq!(live.lock().unwrap().cursor, 10);

        // Alias and abbreviation are recognized as valid builtin-like commands (cyan bold, not red).
        let ok_alias = h.highlight("ll", 2).render_simple();
        assert!(!ok_alias.contains(&red_seq));
        let ok_abbr = h.highlight("gs", 2).render_simple();
        assert!(!ok_abbr.contains(&red_seq));

        // Unclosed quote gets error underline+red style.
        let error_seq = Style::new()
            .fg(resolve_fg(
                THEME_CMD_INVALID.0,
                THEME_CMD_INVALID.1,
                THEME_CMD_INVALID.2,
            ))
            .underline()
            .prefix()
            .to_string();
        let unclosed = h.highlight("echo \"unclosed", 14).render_simple();
        assert!(unclosed.contains(&error_seq), "unclosed={unclosed:?}");

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn disabled_highlighter_still_updates_live_buffer() {
        let temp = std::env::temp_dir();
        let (h, live) = make_ctx_highlighter(&temp, false);
        let styled = h.highlight("gs", 2);
        assert_eq!(styled.raw_string(), "gs");
        let guard = live.lock().unwrap();
        assert_eq!(guard.text, "gs");
        assert_eq!(guard.cursor, 2);
    }
}
