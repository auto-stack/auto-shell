//! PLAN-084 T-03: one interactive session on the `av` candidate.
//!
//! The AV entry is stateless (auto-lang PLAN-1157): a run starts from an
//! empty program, and a script's bindings are gone when it ends. A session
//! carries them from one submission to the next by text — each submission
//! becomes
//!
//! ```text
//! <the session's block declarations, as source>
//! <the session's bindings, read back by their builtin>
//! <the submission>
//! <every binding in scope, saved>
//! ```
//!
//! so the script itself hands each carried value to the host (`state_save`)
//! and reads it back (`state_load*`); nothing is carried that the script did
//! not save, and a run that fails carries nothing (what a run saves is
//! staged and merged only on success).
//!
//! What the scanner reads off a submission is lexical and top-level only:
//! block declarations (`fn`, `type`, `enum`; replayed as source, by name)
//! and `var`/`let` bindings (saved by name) — unless the binding is
//! initialized with a closure literal, which the dynamic cast cannot pack.
//! Measured on the lane (auto-lang PLAN-1157 §4): redeclaring a variable in
//! the same scope is allowed and sees the earlier binding, so every carried
//! binding can be read back as is; a carried variable clashes with a `fn`
//! of the same name declared later (`text/source.syntax`), so that binding
//! is dropped — and a binding declared now takes a carried block's name
//! over the same way.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_AV_SESSION_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) const EVAL_RESULT_KEY: &str = "$ash.result";

/// Locate a final expression for the value-returning prompt and tool APIs.
/// The syntax parser only locates the statement; ACE binds and runs its source.
pub(crate) fn capture_tail_expression(source: &str) -> Option<String> {
    use auto_lang_core::ast::{Expr, Stmt};

    // A bare name from an earlier submission need not resolve in the
    // syntax-only parser, which is unaware of the live AV bindings.
    let trimmed = source.trim_end();
    let bare_offset = trimmed.rfind('\n').map_or(0, |offset| offset + 1);
    let (leading, name) = trimmed.split_at(bare_offset);
    let name = name.trim().trim_end_matches(';');
    if name.as_bytes().first().is_some_and(|&byte| is_ident_start(byte))
        && name.bytes().all(is_ident)
    {
        return Some(format!("{leading}state_save(\"{EVAL_RESULT_KEY}\", {name})"));
    }

    let code = auto_lang_core::parse(source).ok()?;
    let mut statements = code.stmts.iter().zip(code.source_lines).rev().filter(|(stmt, _)| {
        !matches!(stmt, Stmt::EmptyLine(_) | Stmt::Comment(_))
    });
    let (statement, line) = statements.next()?;
    match statement {
        Stmt::Expr(Expr::Bina(_, auto_val::Op::Asn, _)) => return None,
        Stmt::Expr(_) => {}
        _ => return None,
    }
    let line_start = source.split_inclusive('\n').take(line.saturating_sub(1)).map(str::len).sum();
    let (start, end) = if statements.next().is_some_and(|(_, previous)| previous == line) {
        let (start, end) = Scanner::new(source).tail_after_semicolon()?;
        if start < line_start {
            return None;
        }
        (start, end)
    } else {
        (line_start, trimmed.trim_end_matches(';').len())
    };
    let leading = &source[..start];
    let expression = &source[start..end];
    let trailing = &source[end..];
    Some(format!("{leading}state_save(\"{EVAL_RESULT_KEY}\", ({expression}\n)){trailing}"))
}

/// A carried binding: what the script saved under a key, by the builtin that
/// reads it back.
#[derive(Clone, Debug, PartialEq)]
pub enum Carried {
    Int(i32),
    Text(String),
    Bool(bool),
    Float(f64),
    /// The JSON text of a dynamic value, a list, an object or a record.
    Records(String),
}

impl Carried {
    /// The expression that reads this binding back with its static type.
    fn read_back(&self, name: &str) -> String {
        match self {
            Carried::Int(_) => format!("state_load_int(\"{name}\")"),
            Carried::Text(_) => format!("state_load_text(\"{name}\")"),
            Carried::Bool(_) => format!("state_load_bool(\"{name}\")"),
            Carried::Float(_) => format!("state_load_float(\"{name}\")"),
            Carried::Records(_) => format!("state_load(\"{name}\")"),
        }
    }

    /// The JSON text `load` hands back (what the `state_load*` builtins
    /// parse).
    pub fn json(&self) -> Result<String, String> {
        Ok(match self {
            Carried::Int(value) => value.to_string(),
            Carried::Text(text) => serde_json::to_string(text).map_err(|e| e.to_string())?,
            Carried::Bool(value) => value.to_string(),
            Carried::Float(value) if value.is_finite() => value.to_string(),
            Carried::Float(value) => return Err(format!("`{value}` is not a JSON number")),
            Carried::Records(json) => json.clone(),
        })
    }

    pub(crate) fn shell_text(&self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text.clone()),
            value => value.json().ok(),
        }
    }
}

/// The table behind `state_save` and the `state_load*` builtins for one run.
pub trait StateCarry {
    fn save(&mut self, key: &str, value: Carried);
    fn load(&mut self, key: &str) -> Result<String, String>;
}

/// How a run on the `av` candidate ended, for the caller that shows it.
#[derive(Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Success,
    /// The run's cancel flag was raised: not a failure, nothing latched.
    Cancelled,
    /// `exit(code)` asked for the code.
    Exit(i32),
    /// A diagnostic to surface at the entry point. The failure is latched.
    Failed(String),
}

/// What a submission declares at its top level.
#[derive(Debug, Default, PartialEq)]
struct Declarations {
    /// Block declarations by name, with their source.
    blocks: BTreeMap<String, String>,
    /// `var`/`let` bindings that are values (not closure literals).
    values: Vec<String>,
    /// Where the submission's leading declarations end (a byte offset):
    /// the block declarations that come before its first statement. The
    /// language lets a `type` stand only there, so the session keeps that
    /// part ahead of the bindings it reads back.
    lead_end: usize,
    has_statements: bool,
}

/// Where the parts of an assembled program sit, in lines, so a diagnostic's
/// line can be named in the submission's own terms.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ProgramLines {
    /// The carried block declarations ahead of everything (`P`).
    pub blocks: usize,
    /// The submission's leading declarations (`k`).
    pub lead: usize,
    /// The carried bindings read back between them and the rest (`B`).
    pub bindings: usize,
}

impl ProgramLines {
    /// The assembled program's line on which the text's last line sits;
    /// the session's saves start on the next one.
    pub fn last_line(&self, user_lines: usize) -> usize {
        self.blocks + self.bindings + user_lines
    }

    /// The submission's line for a line of the assembled program, or `None`
    /// when the line is one of the session's own (its blocks or its saves).
    pub fn submission_line(&self, line: usize) -> Option<usize> {
        let after_blocks = line.checked_sub(self.blocks)?;
        if after_blocks <= self.lead {
            return Some(after_blocks);
        }
        let after_lead = after_blocks - self.lead;
        if after_lead <= self.bindings {
            return None;
        }
        Some(self.lead + after_lead - self.bindings)
    }
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// A lexical pass that only needs to know where comments, strings and
/// braces are.
struct Scanner<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
    /// The last significant byte before `pos` (not space, not comment). A
    /// line break counts: a statement may end with a newline instead of `;`.
    prev: Option<u8>,
    /// Whether a statement (anything but a block declaration) has been seen
    /// at the top level so far.
    saw_statement: bool,
    /// True while the tokens of a block declaration's header and body are
    /// being consumed: they are not statements.
    in_declaration: bool,
}

impl<'a> Scanner<'a> {
    fn new(src: &'a str) -> Self {
        Scanner {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            depth: 0,
            prev: None,
            saw_statement: false,
            in_declaration: false,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    /// The final nonempty statement after a top-level semicolon. Keep
    /// comments and trailing separators outside the captured expression.
    fn tail_after_semicolon(&mut self) -> Option<(usize, usize)> {
        let mut groups = 0usize;
        let mut after_separator = None;
        let mut start = None;
        let mut end = 0;
        loop {
            self.skip_space();
            let Some(byte) = self.peek() else { break };
            let top_level = self.depth == 0 && groups == 0;
            self.next_token();
            if top_level && byte == b';' {
                after_separator = Some(self.pos);
                continue;
            }
            if let Some(offset) = after_separator.take() {
                start = Some(offset);
            }
            end = self.pos;
            match byte {
                b'(' | b'[' => groups += 1,
                b')' | b']' => groups = groups.saturating_sub(1),
                _ => {}
            }
        }
        Some((start?, end))
    }

    /// Whether a statement can start here.
    fn at_statement_start(&self) -> bool {
        matches!(
            self.prev,
            None | Some(b';') | Some(b'{') | Some(b'}') | Some(b'\n')
        )
    }

    fn identifier(&mut self) -> Option<&'a str> {
        let start = self.pos;
        if !self.peek().is_some_and(is_ident_start) {
            return None;
        }
        while self.peek().is_some_and(is_ident) {
            self.pos += 1;
        }
        Some(&self.src[start..self.pos])
    }

    /// Whether only whitespace precedes `pos` on its line.
    fn line_is_blank_so_far(&self) -> bool {
        self.line_is_blank_at(self.pos)
    }

    /// Whether only whitespace precedes `at` on its line.
    fn line_is_blank_at(&self, at: usize) -> bool {
        let line_start = self.bytes[..at]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |at| at + 1);
        self.bytes[line_start..at]
            .iter()
            .all(|b| b.is_ascii_whitespace())
    }

    /// Skip whitespace and comments.
    fn skip_space(&mut self) {
        loop {
            while let Some(byte) = self.peek().filter(|b| b.is_ascii_whitespace()) {
                if byte == b'\n' {
                    self.prev = Some(b'\n');
                }
                self.pos += 1;
            }
            match (self.peek(), self.at(1)) {
                (Some(b'/'), Some(b'/')) => {
                    while self.peek().is_some_and(|b| b != b'\n') {
                        self.pos += 1;
                    }
                }
                (Some(b'/'), Some(b'*')) => {
                    self.pos += 2;
                    while let (Some(a), Some(b)) = (self.peek(), self.at(1)) {
                        self.pos += 1;
                        if a == b'*' && b == b'/' {
                            self.pos += 1;
                            break;
                        }
                    }
                }
                // `#` starts a line comment only when nothing but space
                // precedes it on its line: elsewhere it is a raw-string
                // marker (`r"…"#`).
                (Some(b'#'), _) if self.line_is_blank_so_far() => {
                    while self.peek().is_some_and(|b| b != b'\n') {
                        self.pos += 1;
                    }
                }
                _ => return,
            }
        }
    }

    /// Skip whitespace and comments without crossing a line break.
    fn skip_space_inline(&mut self) {
        while let Some(byte) = self.peek() {
            if byte == b'\n' {
                return;
            }
            if byte.is_ascii_whitespace() {
                self.pos += 1;
                continue;
            }
            match (self.peek(), self.at(1)) {
                (Some(b'/'), Some(b'/')) => {
                    while self.peek().is_some_and(|b| b != b'\n') {
                        self.pos += 1;
                    }
                }
                (Some(b'/'), Some(b'*')) => {
                    self.pos += 2;
                    while let (Some(a), Some(b)) = (self.peek(), self.at(1)) {
                        self.pos += 1;
                        if a == b'*' && b == b'/' {
                            self.pos += 1;
                            break;
                        }
                    }
                }
                (Some(b'#'), _) if self.line_is_blank_so_far() => {
                    while self.peek().is_some_and(|b| b != b'\n') {
                        self.pos += 1;
                    }
                }
                _ => return,
            }
        }
    }

    /// A string literal from the quote at `pos`. An escape does not end a
    /// plain string; a raw string (`r"…"`, `r#"…"#`) has none and closes
    /// with as many `#` as it opened with.
    fn skip_string(&mut self) {
        let (raw, hashes) = match self.bytes.get(self.pos.wrapping_sub(1)) {
            Some(b'r') => {
                let hashes = self.bytes[..self.pos - 1]
                    .iter()
                    .rev()
                    .take_while(|b| **b == b'#')
                    .count();
                (true, hashes)
            }
            _ => (false, 0),
        };
        self.pos += 1;
        while let Some(byte) = self.peek() {
            match byte {
                b'\\' if !raw => self.pos += 2,
                b'"' => {
                    self.pos += 1;
                    if raw {
                        let closing = self.bytes[self.pos..]
                            .iter()
                            .take(hashes)
                            .filter(|b| **b == b'#')
                            .count();
                        if closing == hashes {
                            self.pos += hashes;
                            return;
                        }
                    } else {
                        return;
                    }
                }
                _ => self.pos += 1,
            }
        }
    }

    /// Whether the apostrophe at `pos` opens a character literal (`'x'`,
    /// `'\n'`, `'\u{1F600}'`).
    fn at_char_literal(&self) -> bool {
        self.at(1) == Some(b'\\') || self.at(2) == Some(b'\'')
    }

    /// A character literal from the apostrophe at `pos`.
    fn skip_char(&mut self) {
        self.pos += 1;
        if self.peek() == Some(b'\\') {
            self.pos += 1;
            if self.peek() == Some(b'u') && self.at(1) == Some(b'{') {
                while self.peek().is_some_and(|b| b != b'}') {
                    self.pos += 1;
                }
            }
        }
        while let Some(byte) = self.peek() {
            self.pos += 1;
            if byte == b'\'' {
                return;
            }
        }
    }

    /// One step of the scan: comments, strings, character literals, braces
    /// and identifiers. Returns the identifier read when it is at the top
    /// level and at a statement start, else `None`.
    fn next_token(&mut self) -> Option<&'a str> {
        self.skip_space();
        let byte = self.peek()?;
        match byte {
            b'"' => {
                self.skip_string();
                self.prev = Some(b'"');
                self.note_statement();
                None
            }
            b'\'' if self.at_char_literal() => {
                self.skip_char();
                self.prev = Some(b'\'');
                self.note_statement();
                None
            }
            b'{' => {
                self.pos += 1;
                self.depth += 1;
                self.prev = Some(b'{');
                None
            }
            b'}' => {
                self.pos += 1;
                self.depth = self.depth.saturating_sub(1);
                self.prev = Some(b'}');
                None
            }
            b if is_ident_start(b) => {
                let word = self.identifier();
                let starts_statement = self.depth == 0 && self.at_statement_start();
                self.prev = Some(b);
                if starts_statement {
                    word
                } else {
                    None
                }
            }
            _ => {
                self.pos += 1;
                self.prev = Some(byte);
                self.note_statement();
                None
            }
        }
    }

    /// A token that is not whitespace, a comment or a brace: at the top
    /// level it is (part of) a statement.
    fn note_statement(&mut self) {
        if self.depth == 0 && !self.in_declaration {
            self.saw_statement = true;
        }
    }

    /// The name after a declaration keyword, or `None` when the keyword is
    /// not followed by an identifier.
    fn declared_name(&mut self) -> Option<&'a str> {
        self.skip_space();
        self.identifier()
    }

    /// The extent of the block declaration that starts at `start`: up to
    /// and including the closing brace of its body. A declaration without
    /// a body (`type Id = int`) ends with its line or its `;` — it is a
    /// declaration on its own, not the rest of the submission. A body may
    /// open on a later line (`fn f() int` then `{ … }`, a comment in
    /// between), and a header may span lines while its brackets are open.
    fn block_from(&mut self, start: usize) -> &'a str {
        let base = self.depth;
        let mut braced = false;
        // Open `(`/`[` of the header: a line break inside them does not end
        // the declaration.
        let mut open = 0usize;
        loop {
            self.skip_space_inline();
            if self.peek().is_none() {
                break;
            }
            if self.peek() == Some(b'\n') && !braced && open == 0 && !self.brace_after_line_break()
            {
                break;
            }
            self.next_token();
            match self.bytes[self.pos - 1] {
                b'(' | b'[' => open += 1,
                b')' | b']' => open = open.saturating_sub(1),
                _ => {}
            }
            if self.depth > base {
                braced = true;
            }
            if braced && self.depth <= base {
                break;
            }
            if !braced && self.bytes[self.pos - 1] == b';' {
                break;
            }
        }
        &self.src[start..self.pos]
    }

    /// Whether the next significant character, from `pos` across line breaks
    /// and comments, is `{`: the body of a declaration may start on the line
    /// after its header, while a braceless alias ends with its own line.
    fn brace_after_line_break(&self) -> bool {
        let mut i = self.pos;
        loop {
            match self.bytes.get(i) {
                Some(b) if b.is_ascii_whitespace() => i += 1,
                Some(b'/') if self.bytes.get(i + 1) == Some(&b'/') => {
                    while self.bytes.get(i).is_some_and(|b| *b != b'\n') {
                        i += 1;
                    }
                }
                Some(b'/') if self.bytes.get(i + 1) == Some(&b'*') => {
                    i += 2;
                    while i < self.bytes.len() {
                        if self.bytes[i] == b'*' && self.bytes.get(i + 1) == Some(&b'/') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                // `#` starts a line comment only when nothing but space
                // precedes it on its line: elsewhere it is a raw-string
                // marker (`r"…"#`).
                Some(b'#') if self.line_is_blank_at(i) => {
                    while self.bytes.get(i).is_some_and(|b| *b != b'\n') {
                        i += 1;
                    }
                }
                Some(b'{') => return true,
                _ => return false,
            }
        }
    }

    /// Whether the initializer about to be read is a closure literal.
    fn initializer_is_closure(&mut self) -> bool {
        self.skip_space();
        let saved = self.pos;
        let closure = self.identifier() == Some("fn");
        self.pos = saved;
        closure
    }

    fn scan(mut self) -> Declarations {
        let mut found = Declarations::default();
        // Where a `pub` modifier stands: the declaration it qualifies starts
        // there, so the modifier is replayed with it.
        let mut pub_start: Option<usize> = None;
        while self.peek().is_some() {
            let start = self.pos;
            let Some(word) = self.next_token() else {
                continue;
            };
            match word {
                "pub" => {
                    pub_start = Some(start);
                    // The declaration it qualifies starts a statement too.
                    self.prev = Some(b'\n');
                }
                // Auto's declarations: a function, a nominal record
                // (`type Name { … }`, or an alias `type Name = …`) or an enum.
                "fn" | "type" | "enum" => {
                    let start = pub_start.take().unwrap_or(start);
                    self.in_declaration = true;
                    if let Some(name) = self.declared_name() {
                        let source = self.block_from(start);
                        found.blocks.insert(name.to_owned(), source.to_owned());
                        if !self.saw_statement {
                            found.lead_end = self.pos;
                        }
                    }
                    self.in_declaration = false;
                }
                word => {
                    pub_start = None;
                    self.saw_statement = true;
                    if word != "var" && word != "let" {
                        continue;
                    }
                    // Every top-level binding is saved, initializer or not —
                    // except one initialized with a closure literal.
                    if let Some(name) = self.declared_name() {
                        self.skip_space();
                        // A type annotation (`let n: int = 5`) comes first.
                        if self.peek() == Some(b':') {
                            self.pos += 1;
                            while self
                                .peek()
                                .is_some_and(|b| !matches!(b, b'=' | b';' | b'\n'))
                            {
                                self.pos += 1;
                            }
                        }
                        if self.peek() == Some(b'=') {
                            self.pos += 1;
                            if self.initializer_is_closure() {
                                continue;
                            }
                        }
                        found.values.push(name.to_owned());
                    }
                }
            }
        }
        found.has_statements = self.saw_statement;
        found
    }
}

/// The top-level declarations of one submission.
fn declarations(source: &str) -> Declarations {
    Scanner::new(source).scan()
}

pub(crate) fn declarations_only(source: &str) -> bool {
    let declared = declarations(source);
    !declared.has_statements && !declared.blocks.is_empty()
}

/// Whether a submission holds nothing but whitespace and comments.
pub fn is_blank_or_comments(source: &str) -> bool {
    let mut scanner = Scanner::new(source);
    scanner.skip_space();
    scanner.peek().is_none()
}

/// The interactive session: its carry table and its block declarations.
#[derive(Clone, Debug)]
pub struct AvSession {
    session_id: u64,
    schema_epoch: u64,
    closed: bool,
    bindings: BTreeMap<String, Carried>,
    /// Block declarations by name with their first-declared order.
    blocks: BTreeMap<String, (usize, String)>,
    declared: usize,
}

impl Default for AvSession {
    fn default() -> Self {
        Self::new()
    }
}

/// The table of one run. What the run saves is staged here and reaches the
/// session only through [`AvSession::commit`].
pub struct Staged<'a> {
    session: &'a AvSession,
    staged: BTreeMap<String, Carried>,
}

impl StateCarry for Staged<'_> {
    fn save(&mut self, key: &str, value: Carried) {
        self.staged.insert(key.to_owned(), value);
    }

    fn load(&mut self, key: &str) -> Result<String, String> {
        self.staged
            .get(key)
            .or_else(|| self.session.bindings.get(key))
            .map(Carried::json)
            .unwrap_or_else(|| Err(format!("nothing saved under `{key}`")))
    }
}

impl AvSession {
    pub fn new() -> Self {
        Self {
            session_id: NEXT_AV_SESSION_ID.fetch_add(1, Ordering::Relaxed),
            schema_epoch: 0,
            closed: false,
            bindings: BTreeMap::new(),
            blocks: BTreeMap::new(),
            declared: 0,
        }
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    pub fn schema_epoch(&self) -> u64 {
        self.schema_epoch
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn close(&mut self) {
        self.closed = true;
        self.bindings.clear();
        self.blocks.clear();
    }

    pub(crate) fn binding(&self, name: &str) -> Option<&Carried> {
        self.bindings.get(name)
    }

    pub(crate) fn has_function(&self, name: &str) -> bool {
        self.blocks.get(name).is_some_and(|(_, source)| {
            // Replayed declarations may start with comments from the source.
            let mut scanner = Scanner::new(source);
            match scanner.declared_name() {
                Some("fn") => true,
                Some("pub") => scanner.declared_name() == Some("fn"),
                _ => false,
            }
        })
    }

    /// The names carried: block declarations first, then bindings.
    pub fn carried(&self) -> Vec<String> {
        let mut names: Vec<String> = self.blocks.keys().cloned().collect();
        names.extend(self.bindings.keys().cloned());
        names
    }

    /// The program for one submission:
    ///
    /// ```text
    /// <the session's block declarations, as source>
    /// <the submission's leading declarations>
    /// <the session's bindings, read back by their builtin>
    /// <the rest of the submission>
    /// <every binding in scope, saved>
    /// ```
    ///
    /// The submission's leading declarations (the ones before its first
    /// statement) stand ahead of the read-back bindings: the language lets a
    /// `type` stand only before every statement, and the read-backs are
    /// statements. Nothing else moves, so the submission keeps its own lines
    /// ([`Self::lines`] says where the three parts sit).
    pub fn program(&self, submission: &str) -> String {
        let declared = declarations(submission);
        let (blocks, read_backs, mut in_scope) = self.parts(&declared);
        let (lead, rest) = submission.split_at(declared.lead_end.min(submission.len()));
        let mut program = blocks;
        if read_backs.is_empty() || lead.is_empty() {
            program.push_str(&read_backs);
            program.push_str(submission);
        } else {
            // The lead keeps its lines; the rest starts on the line after
            // the read-backs, on its own line.
            program.push_str(lead);
            program.push('\n');
            program.push_str(&read_backs);
            program.push_str(rest.strip_prefix('\n').unwrap_or(rest));
        }
        if !program.is_empty() && !program.ends_with('\n') {
            program.push('\n');
        }
        // A redeclared binding is both carried and declared: it is saved once.
        for name in declared.values {
            if !in_scope.contains(&name) {
                in_scope.push(name);
            }
        }
        for name in &in_scope {
            let _ = writeln!(program, "state_save(\"{name}\", {name})");
        }
        program
    }

    /// Where the parts of [`Self::program`]'s output sit, in lines.
    pub fn lines(&self, submission: &str) -> ProgramLines {
        let declared = declarations(submission);
        let (blocks, read_backs, _) = self.parts(&declared);
        let lead_end = declared.lead_end.min(submission.len());
        ProgramLines {
            blocks: blocks.matches('\n').count(),
            lead: if lead_end == 0 {
                0
            } else {
                submission[..lead_end].matches('\n').count() + 1
            },
            bindings: read_backs.matches('\n').count(),
        }
    }

    /// The session's block declarations ahead of a submission, and the
    /// carried bindings it reads back (one `var` line each), plus the names
    /// read back.
    fn parts(&self, declared: &Declarations) -> (String, String, Vec<String>) {
        let mut blocks = String::new();
        let mut order: Vec<(&String, &String)> = self
            .blocks
            .iter()
            .map(|(name, (_, source))| (name, source))
            .collect();
        order.sort_by_key(|(name, _)| self.blocks[*name].0);
        for (name, source) in order {
            // A block or a binding declared now takes the name over: the
            // carried block is not replayed ahead of it.
            if declared.blocks.contains_key(name) || declared.values.contains(name) {
                continue;
            }
            blocks.push_str(source);
            blocks.push('\n');
        }
        let mut read_backs = String::new();
        let mut in_scope: Vec<String> = Vec::new();
        for (name, binding) in &self.bindings {
            // A block declared now takes the name over: the binding is
            // neither read back nor saved again.
            if declared.blocks.contains_key(name) {
                continue;
            }
            let _ = writeln!(read_backs, "var {name} = {}", binding.read_back(name));
            in_scope.push(name.clone());
        }
        (blocks, read_backs, in_scope)
    }

    /// The table of one run.
    pub fn stage(&self) -> Staged<'_> {
        Staged {
            session: self,
            staged: BTreeMap::new(),
        }
    }

    /// Take what a run staged out of its table (to hand it to `commit`).
    pub fn into_staged(staged: Staged<'_>) -> BTreeMap<String, Carried> {
        staged.staged
    }

    /// A successful run: its staged saves and its block declarations join
    /// the session. A name declared now belongs to what was declared now:
    /// a block replaces a binding of the same name, a binding replaces a
    /// block.
    pub fn commit(&mut self, staged: BTreeMap<String, Carried>, submission: &str) {
        let declared = declarations(submission);
        let mut schema_changed = false;
        for name in &declared.values {
            if self.blocks.remove(name).is_some() {
                schema_changed = true;
            }
        }
        for name in declared.blocks.keys() {
            if self.bindings.remove(name).is_some() {
                schema_changed = true;
            }
        }
        for (name, value) in staged {
            let changed = match self.bindings.get(&name) {
                Some(prev) => std::mem::discriminant(prev) != std::mem::discriminant(&value),
                None => true,
            };
            if changed {
                schema_changed = true;
            }
            self.bindings.insert(name, value);
        }
        for (name, source) in declared.blocks {
            let order = match self.blocks.get(&name) {
                Some((order, prev_src)) => {
                    if prev_src != &source {
                        schema_changed = true;
                    }
                    *order
                }
                None => {
                    schema_changed = true;
                    self.declared += 1;
                    self.declared
                }
            };
            self.blocks.insert(name, (order, source));
        }
        if schema_changed {
            self.schema_epoch += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(session: &AvSession, submission: &str) -> String {
        session.program(submission)
    }

    /// A successful run in the session: its saves (in order) and its
    /// declarations join it.
    fn carry(session: &mut AvSession, submission: &str, saved: &[(&str, Carried)]) {
        let staged = {
            let mut run = session.stage();
            for (key, value) in saved {
                run.save(key, value.clone());
            }
            AvSession::into_staged(run)
        };
        session.commit(staged, submission);
    }

    #[test]
    fn a_first_submission_saves_its_top_level_bindings() {
        let session = AvSession::new();
        assert_eq!(
            program(&session, "var n = 5\nprint(n)"),
            "var n = 5\nprint(n)\nstate_save(\"n\", n)\n"
        );
        assert_eq!(program(&session, "print(1)"), "print(1)\n");
    }

    #[test]
    fn a_later_submission_reads_the_carried_bindings_first_and_saves_them_again() {
        let mut session = AvSession::new();
        carry(
            &mut session,
            "var n = 5\nvar s = \"hi\"\nvar rows = shell_query(\"ls\")",
            &[
                ("n", Carried::Int(5)),
                ("rows", Carried::Records("[]".into())),
                ("s", Carried::Text("hi".into())),
            ],
        );
        assert_eq!(
            program(&session, "n = n + 1"),
            "var n = state_load_int(\"n\")\n\
             var rows = state_load(\"rows\")\n\
             var s = state_load_text(\"s\")\n\
             n = n + 1\n\
             state_save(\"n\", n)\n\
             state_save(\"rows\", rows)\n\
             state_save(\"s\", s)\n"
        );
    }

    #[test]
    fn every_scalar_reads_back_with_its_static_type() {
        let mut session = AvSession::new();
        carry(
            &mut session,
            "",
            &[
                ("b", Carried::Bool(true)),
                ("f", Carried::Float(1.5)),
                ("whole", Carried::Float(2.0)),
            ],
        );
        assert_eq!(
            program(&session, ""),
            "var b = state_load_bool(\"b\")\n\
             var f = state_load_float(\"f\")\n\
             var whole = state_load_float(\"whole\")\n\
             state_save(\"b\", b)\n\
             state_save(\"f\", f)\n\
             state_save(\"whole\", whole)\n"
        );
        let mut run = session.stage();
        assert_eq!(run.load("f").as_deref(), Ok("1.5"));
        assert_eq!(run.load("whole").as_deref(), Ok("2"));
        assert_eq!(run.load("b").as_deref(), Ok("true"));
        assert_eq!(
            run.load("nope"),
            Err("nothing saved under `nope`".to_string())
        );
    }

    #[test]
    fn text_is_handed_back_as_json() {
        assert_eq!(
            Carried::Text("a\"b\n你好".into()).json().as_deref(),
            Ok("\"a\\\"b\\n你好\"")
        );
        assert_eq!(Carried::Int(-2).json().as_deref(), Ok("-2"));
        assert!(Carried::Float(f64::NAN).json().is_err());
    }

    #[test]
    fn block_declarations_are_replayed_as_source_in_first_declared_order() {
        let mut session = AvSession::new();
        carry(
            &mut session,
            "fn double(x int) int {\n    return x * 2\n}\nprint(double(4).to_str())",
            &[],
        );
        assert_eq!(
            program(&session, "print(double(5).to_str())"),
            "fn double(x int) int {\n    return x * 2\n}\nprint(double(5).to_str())\n"
        );
        // A later declaration of the same name replaces the earlier one in
        // place; a new one goes last.
        carry(
            &mut session,
            "fn triple(x int) int {\n    return x * 3\n}",
            &[],
        );
        carry(
            &mut session,
            "fn double(x int) int {\n    return x + x\n}",
            &[],
        );
        let text = program(&session, "");
        let double = text.find("fn double").unwrap();
        let triple = text.find("fn triple").unwrap();
        assert!(double < triple, "{text}");
        assert!(text.contains("return x + x"), "{text}");
        assert!(text.contains("return x * 3"), "{text}");
        assert_eq!(session.carried(), vec!["double", "triple"]);
    }

    #[test]
    fn a_block_declared_now_takes_its_name_over_from_a_binding() {
        let mut session = AvSession::new();
        carry(
            &mut session,
            "var double = 3",
            &[("double", Carried::Int(3))],
        );
        assert_eq!(
            program(
                &session,
                "fn double(x int) int {\n    return x * 2\n}\nprint(double(4).to_str())"
            ),
            "fn double(x int) int {\n    return x * 2\n}\nprint(double(4).to_str())\n"
        );
        // And after that submission the name is the block's alone: the
        // binding is neither read back nor saved again.
        carry(
            &mut session,
            "fn double(x int) int {\n    return x * 2\n}\nprint(double(4).to_str())",
            &[],
        );
        assert_eq!(session.carried(), vec!["double"]);
        assert_eq!(
            program(&session, "print(double(5).to_str())"),
            "fn double(x int) int {\n    return x * 2\n}\nprint(double(5).to_str())\n"
        );
    }

    #[test]
    fn a_binding_declared_now_takes_its_name_over_from_a_block() {
        let mut session = AvSession::new();
        carry(
            &mut session,
            "fn double(x int) int {\n    return x * 2\n}",
            &[],
        );
        // The block is not replayed ahead of the binding that takes its name.
        assert_eq!(
            program(&session, "var double = 3\nprint(double.to_str())"),
            "var double = 3\nprint(double.to_str())\nstate_save(\"double\", double)\n"
        );
        carry(
            &mut session,
            "var double = 3",
            &[("double", Carried::Int(3))],
        );
        assert_eq!(session.carried(), vec!["double"]);
        assert_eq!(
            program(&session, "print(double.to_str())"),
            "var double = state_load_int(\"double\")\nprint(double.to_str())\n\
             state_save(\"double\", double)\n"
        );
    }

    #[test]
    fn a_submission_of_comments_only_is_blank() {
        for source in [
            "",
            "  \n\t",
            "// nothing\n",
            "/* nor\n this */",
            "# nor this",
            "// a\n/* b */\n# c\n",
        ] {
            assert!(is_blank_or_comments(source), "{source:?}");
        }
        // `#` opens a line comment for the scanner only when nothing but
        // space precedes it on its line; anywhere else it may close a raw
        // string (`r"…"#`), so such a submission is not taken for blank.
        for source in [
            "// a\nprint(1) // b\n",
            "var raw = r\"x\"#",
            " }",
            "// a\n/* b */ # c\n",
        ] {
            assert!(!is_blank_or_comments(source), "{source:?}");
        }
    }

    #[test]
    fn the_lines_say_where_the_submission_sits() {
        let mut session = AvSession::new();
        carry(
            &mut session,
            "fn double(x int) int {\n    return x * 2\n}\nvar n = 5\nvar s = \"hi\"",
            &[("n", Carried::Int(5)), ("s", Carried::Text("hi".into()))],
        );
        let blocks = "fn double(x int) int {\n    return x * 2\n}\n";
        let read_backs = "var n = state_load_int(\"n\")\nvar s = state_load_text(\"s\")\n";
        let saves = "state_save(\"n\", n)\nstate_save(\"s\", s)\n";

        // A submission without declarations: the read-backs sit between the
        // carried block and the submission.
        let submission = "n = n + 1\nprint(double(n).to_str())";
        assert_eq!(
            session.lines(submission),
            ProgramLines {
                blocks: 3,
                lead: 0,
                bindings: 2,
            }
        );
        assert_eq!(
            program(&session, submission),
            format!("{blocks}{read_backs}{submission}\n{saves}")
        );
        let lines = session.lines(submission);
        assert_eq!(lines.submission_line(6), Some(1));
        assert_eq!(lines.submission_line(7), Some(2));
        assert_eq!(
            lines.submission_line(5),
            None,
            "a read-back is the session's"
        );

        // A submission that leads with a declaration: that declaration
        // stands ahead of the read-backs, on its own line.
        let submission =
            "type Point { x int }\nvar q = Point { x: 1 }\nprint(\"q-\" + q.x.to_str())";
        assert_eq!(
            session.lines(submission),
            ProgramLines {
                blocks: 3,
                lead: 1,
                bindings: 2,
            }
        );
        assert_eq!(
            program(&session, submission),
            format!(
                "{blocks}type Point {{ x int }}\n{read_backs}var q = Point {{ x: 1 }}\n\
                 print(\"q-\" + q.x.to_str())\n{saves}state_save(\"q\", q)\n"
            )
        );
        let lines = session.lines(submission);
        assert_eq!(lines.submission_line(4), Some(1), "the leading declaration");
        assert_eq!(lines.submission_line(7), Some(2));
        assert_eq!(lines.submission_line(8), Some(3));

        // A script file's program is the text itself.
        assert_eq!(ProgramLines::default().submission_line(3), Some(3));
    }

    #[test]
    fn a_declaration_header_is_not_a_statement_and_pub_starts_the_declaration() {
        let mut session = AvSession::new();
        carry(&mut session, "var keep = 7", &[("keep", Carried::Int(7))]);
        // `fn`, then `type`, then statements: both leading declarations
        // stand ahead of the read-back.
        let lead = "fn mk() int {\n    return 3\n}\ntype Tag { id int }";
        let submission = format!("{lead}\nvar t = Tag {{ id: mk() }}\nprint(t.id.to_str())");
        let declared = declarations(&submission);
        assert_eq!(declared.lead_end, lead.len());
        assert_eq!(
            session.lines(&submission),
            ProgramLines {
                blocks: 0,
                lead: 4,
                bindings: 1
            }
        );
        assert!(
            program(&session, &submission).starts_with(&format!(
                "{lead}\nvar keep = state_load_int(\"keep\")\nvar t = Tag {{ id: mk() }}\n"
            )),
            "{}",
            program(&session, &submission)
        );

        // `pub` is part of the declaration it qualifies.
        let submission = "pub type Note { id int }\nvar n = Note { id: 1 }\nprint(n.id.to_str())";
        let declared = declarations(submission);
        assert_eq!(declared.blocks["Note"], "pub type Note { id int }");
        assert_eq!(declared.lead_end, "pub type Note { id int }".len());
    }

    #[test]
    fn a_braceless_type_alias_ends_with_its_line() {
        let mut session = AvSession::new();
        let submission = "type Id = int\nvar n = 1\nprint(\"alias-\" + \"done\")";
        let declared = declarations(submission);
        assert_eq!(declared.blocks["Id"], "type Id = int");
        assert_eq!(declared.lead_end, "type Id = int".len());
        assert_eq!(declared.values, vec!["n".to_string()]);
        carry(&mut session, submission, &[("n", Carried::Int(1))]);
        // The rest of that submission is not replayed ahead of a later one.
        assert_eq!(
            program(&session, "print(\"next-\" + \"one\")"),
            "type Id = int\nvar n = state_load_int(\"n\")\nprint(\"next-\" + \"one\")\nstate_save(\"n\", n)\n"
        );
        // A `;` ends it too.
        let declared = declarations("type Id = int; var m = 2\nprint(m.to_str())");
        assert_eq!(declared.blocks["Id"], "type Id = int;");
        assert_eq!(declared.values, vec!["m".to_string()]);
    }

    /// PLAN-084 R-32: the lane accepts a declaration whose body opens on a
    /// later line, and a header that spans lines; both are carried as their
    /// source, while a braceless alias still ends with its own line.
    #[test]
    fn a_declaration_body_may_open_on_a_later_line() {
        let mut session = AvSession::new();
        // A brace on the next line is part of the body, not a new block.
        let submission = "fn nl() int\n{\n    return 1\n}\nprint(\"nl-\" + nl().to_str())";
        let declared = declarations(submission);
        assert_eq!(declared.blocks["nl"], "fn nl() int\n{\n    return 1\n}");
        assert_eq!(declared.lead_end, "fn nl() int\n{\n    return 1\n}".len());
        assert!(declared.values.is_empty(), "{:?}", declared.values);

        // With a carried binding the declaration still stands ahead of the
        // read-back, and the whole body is replayed.
        carry(&mut session, "var keep = 7", &[("keep", Carried::Int(7))]);
        let text = program(&session, submission);
        assert!(
            text.starts_with(
                "fn nl() int\n{\n    return 1\n}\nvar keep = state_load_int(\"keep\")\n"
            ),
            "{text}"
        );

        // A record type without a body on its header line.
        let declared = declarations("type Note\n{ id int }");
        assert_eq!(declared.blocks["Note"], "type Note\n{ id int }");

        // A comment between header and brace belongs to the declaration.
        let declared = declarations("fn cm() int\n// body\n{\n    return 2\n}\nprint(\"x\")");
        assert_eq!(
            declared.blocks["cm"],
            "fn cm() int\n// body\n{\n    return 2\n}"
        );

        // A header that spans lines while a bracket is open.
        let declared =
            declarations("fn wide(\n    a int,\n) int\n{\n    return a\n}\nprint(\"w\")");
        assert_eq!(
            declared.blocks["wide"],
            "fn wide(\n    a int,\n) int\n{\n    return a\n}"
        );

        // A braceless alias still ends with its own line.
        let declared = declarations("type Id = int\nvar n = 1");
        assert_eq!(declared.blocks["Id"], "type Id = int");
        assert_eq!(declared.values, vec!["n".to_string()]);
    }

    #[test]
    fn a_type_declaration_is_a_carried_block_ahead_of_its_users() {
        let mut session = AvSession::new();
        carry(
            &mut session,
            "type Note { id int; title Str }
fn title_of(x Note) Str {
    return x.title
}
var note = Note { id: 1, title: \"hello\" }",
            &[(
                "note",
                Carried::Records("{\"id\":1,\"title\":\"hello\"}".into()),
            )],
        );
        let text = program(&session, "print(title_of(note))");
        let type_at = text.find("type Note").unwrap();
        let fn_at = text.find("fn title_of").unwrap();
        let binding_at = text.find("var note = state_load").unwrap();
        assert!(type_at < fn_at && fn_at < binding_at, "{text}");
        assert_eq!(session.carried(), vec!["Note", "title_of", "note"]);
    }

    #[test]
    fn a_block_declared_now_is_not_replayed_ahead_of_itself() {
        let mut session = AvSession::new();
        carry(
            &mut session,
            "fn twice(x int) int {
    return x * 2
}",
            &[],
        );
        assert_eq!(
            program(
                &session,
                "fn twice(x int) int {
    return x + x
}
print(twice(2).to_str())"
            ),
            "fn twice(x int) int {
    return x + x
}
print(twice(2).to_str())
"
        );
    }

    #[test]
    fn a_closure_binding_is_not_saved_and_a_typed_one_is() {
        let session = AvSession::new();
        assert_eq!(
            program(
                &session,
                "var add = fn(x int) int {\n    return x + 1\n}\nvar n = 5\nlet k: int = 7\nvar later: int\nlater = 1"
            ),
            "var add = fn(x int) int {\n    return x + 1\n}\nvar n = 5\nlet k: int = 7\nvar later: int\nlater = 1\n\
             state_save(\"n\", n)\nstate_save(\"k\", k)\nstate_save(\"later\", later)\n"
        );
    }

    #[test]
    fn declarations_inside_blocks_strings_and_comments_are_ignored() {
        let session = AvSession::new();
        let submission = "// var a = 1\n\
                          /* var b = 2 */ var s = \"var c = 3\"\n\
                          # var d = 4\n\
                          if true {\n    var inner = 1\n}\n\
                          var real = 'x'\n\
                          var t = \"fn fake() {}\"\n\
                          var raw = r#\"var e = 5\"#\n\
                          var esc = \"quoted \\\" var f = 6\"\n\
                          var u = '\\u{1F600}'\n\
                          fn outer() {\n    fn inner() {}\n}";
        assert_eq!(
            program(&session, submission),
            format!(
                "{submission}\nstate_save(\"s\", s)\nstate_save(\"real\", real)\nstate_save(\"t\", t)\n\
                 state_save(\"raw\", raw)\nstate_save(\"esc\", esc)\nstate_save(\"u\", u)\n"
            )
        );
    }

    #[test]
    fn a_block_with_nested_braces_is_carried_whole() {
        let mut session = AvSession::new();
        carry(
            &mut session,
            "fn pick(flag bool) int {\n    if flag {\n        return 1\n    }\n    return 0\n}",
            &[],
        );
        assert_eq!(
            program(&session, ""),
            "fn pick(flag bool) int {\n    if flag {\n        return 1\n    }\n    return 0\n}\n"
        );
    }

    #[test]
    fn saves_reach_the_session_only_through_commit() {
        let session = AvSession::new();
        {
            let mut run = session.stage();
            run.save("n", Carried::Int(5));
            // What a run saves is visible to that run...
            assert_eq!(run.load("n").as_deref(), Ok("5"));
        }
        // ...but a run that is not committed leaves the session as it was.
        assert!(session.carried().is_empty());
        assert_eq!(program(&session, "print(1)"), "print(1)\n");
    }

    #[test]
    fn a_redeclared_binding_is_read_back_and_saved_once() {
        let mut session = AvSession::new();
        carry(&mut session, "var n = 1", &[("n", Carried::Int(1))]);
        // The submission redeclares `n`: the lane allows it (the new
        // initializer sees the old binding), and the trailer saves it once.
        assert_eq!(
            program(&session, "var n = n + 1"),
            "var n = state_load_int(\"n\")\nvar n = n + 1\nstate_save(\"n\", n)\n"
        );
        carry(&mut session, "var n = n + 1", &[("n", Carried::Int(2))]);
        assert_eq!(session.stage().load("n").as_deref(), Ok("2"));
    }
}
