//! First-class closure and expression evaluator for structured pipelines (PLAN-094 T-01).
//!
//! Supports Nushell-style `{ |row| ... }` and `{ |acc, row| ... }` closures
//! with arithmetic, comparisons (`==`, `!=`, `<`, `<=`, `>`, `>=`, `=~`, `!~`,
//! `in`, `not-in`), boolean logic (`and`/`&&`, `or`/`||`, `!`), `if/else`,
//! unit literals (`10kb`, `500ms`), list/record literals, field paths (`.field`,
//! `row.field`, `[0]`), and pure built-in functions (`len`, `upper`, `lower`, ...).

use crate::pipeline::operators::{compare, get_field, CmpOp};
use crate::pipeline::units::{parse_duration_ms, parse_filesize};
use auto_val::{Array, Obj, Value};
use miette::Result;
use std::collections::HashMap;

/// A parsed closure `{ |params...| body }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closure {
    pub params: Vec<String>,
    pub body: String,
}

/// Parse `{ |p1, p2| body }` or `{ || body }`.
/// Returns `None` for plain template strings like `"{name}: {size}"`.
pub fn parse_closure(s: &str) -> Option<Closure> {
    let trimmed = s.trim();
    let inner = trimmed.strip_prefix('{')?.strip_suffix('}')?.trim();
    if !inner.starts_with('|') {
        return None;
    }
    let after_open = &inner[1..];
    let close_pipe = after_open.find('|')?;
    let params_raw = after_open[..close_pipe].trim();
    let body = after_open[close_pipe + 1..].trim().to_string();
    let params: Vec<String> = params_raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(|p| p.trim().trim_start_matches('$').to_string())
        .filter(|p| !p.is_empty())
        .collect();
    Some(Closure { params, body })
}

/// Truthiness semantics for `where`, `skip-while`, `take-while`, `if`.
pub fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Nil => false,
        Value::Int(n) => *n != 0,
        Value::I64(n) => *n != 0,
        Value::Uint(n) => *n != 0,
        Value::USize(n) => *n != 0,
        Value::Byte(b) => *b != 0,
        Value::Float(f) | Value::Double(f) => *f != 0.0 && !f.is_nan(),
        Value::Str(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Obj(o) => !o.is_empty(),
        _ => true,
    }
}

impl Closure {
    /// Evaluate a single-argument closure against `item`.
    pub fn eval_one(&self, item: &Value) -> Result<Value> {
        let mut bindings = HashMap::new();
        bindings.insert("it".to_string(), item.clone());
        if let Some(p0) = self.params.first() {
            bindings.insert(p0.clone(), item.clone());
        }
        eval_expr(&self.body, &bindings, Some(item))
    }

    /// Evaluate a two-argument closure against `(acc, item)` (used by `reduce`).
    pub fn eval_two(&self, acc: &Value, item: &Value) -> Result<Value> {
        let mut bindings = HashMap::new();
        bindings.insert("acc".to_string(), acc.clone());
        bindings.insert("it".to_string(), item.clone());
        if let Some(p0) = self.params.first() {
            bindings.insert(p0.clone(), acc.clone());
        }
        if let Some(p1) = self.params.get(1) {
            bindings.insert(p1.clone(), item.clone());
        }
        eval_expr(&self.body, &bindings, Some(item))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Int(i64),
    Float(f64),
    Str(String),
    Ident(String),
    Var(String),
    DotField(String),
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Colon,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    RegexMatch,
    RegexNotMatch,
    AndAnd,
    OrOr,
}

fn tokenize(input: &str) -> Result<Vec<Tok>> {
    let mut toks = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Two-char operators (match raw bytes so multi-byte UTF-8 never panics)
        if i + 1 < bytes.len() {
            let matched = match &bytes[i..i + 2] {
                b"==" => Some(Tok::EqEq),
                b"!=" => Some(Tok::NotEq),
                b"<=" => Some(Tok::Le),
                b">=" => Some(Tok::Ge),
                b"=~" => Some(Tok::RegexMatch),
                b"!~" => Some(Tok::RegexNotMatch),
                b"&&" => Some(Tok::AndAnd),
                b"||" => Some(Tok::OrOr),
                _ => None,
            };
            if let Some(t) = matched {
                toks.push(t);
                i += 2;
                continue;
            }
        }
        match b {
            b'(' => {
                toks.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                toks.push(Tok::RParen);
                i += 1;
            }
            b'[' => {
                toks.push(Tok::LBracket);
                i += 1;
            }
            b']' => {
                toks.push(Tok::RBracket);
                i += 1;
            }
            b'{' => {
                toks.push(Tok::LBrace);
                i += 1;
            }
            b'}' => {
                toks.push(Tok::RBrace);
                i += 1;
            }
            b',' => {
                toks.push(Tok::Comma);
                i += 1;
            }
            b':' => {
                toks.push(Tok::Colon);
                i += 1;
            }
            b'+' => {
                toks.push(Tok::Plus);
                i += 1;
            }
            b'-' => {
                toks.push(Tok::Minus);
                i += 1;
            }
            b'*' => {
                toks.push(Tok::Star);
                i += 1;
            }
            b'/' => {
                toks.push(Tok::Slash);
                i += 1;
            }
            b'%' => {
                toks.push(Tok::Percent);
                i += 1;
            }
            b'!' => {
                toks.push(Tok::Bang);
                i += 1;
            }
            b'<' => {
                toks.push(Tok::Lt);
                i += 1;
            }
            b'>' => {
                toks.push(Tok::Gt);
                i += 1;
            }
            b'"' | b'\'' => {
                let quote = b;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    let ch = input[i..].chars().next().unwrap();
                    if ch as u32 == quote as u32 {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if ch == '\\' && i + 1 < bytes.len() {
                        i += 1;
                        let esc = input[i..].chars().next().unwrap();
                        i += esc.len_utf8();
                        match esc {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            '\\' => s.push('\\'),
                            '"' => s.push('"'),
                            '\'' => s.push('\''),
                            other => s.push(other),
                        }
                    } else {
                        s.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed {
                    miette::bail!("closure: unterminated string literal");
                }
                toks.push(Tok::Str(s));
            }
            b'.' => {
                i += 1;
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
                {
                    i += 1;
                }
                let field = &input[start..i];
                if field.is_empty() {
                    miette::bail!("closure: unexpected '.'");
                }
                toks.push(Tok::DotField(field.to_string()));
            }
            b'$' => {
                i += 1;
                if i < bytes.len() && bytes[i] == b'{' {
                    i += 1;
                    let start = i;
                    while i < bytes.len()
                        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                    {
                        i += 1;
                    }
                    let name = &input[start..i];
                    if name.is_empty() || i >= bytes.len() || bytes[i] != b'}' {
                        miette::bail!("closure: invalid '${{...}}' variable syntax");
                    }
                    i += 1;
                    toks.push(Tok::Var(name.to_string()));
                } else {
                    let start = i;
                    while i < bytes.len()
                        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                    {
                        i += 1;
                    }
                    let name = &input[start..i];
                    if name.is_empty() {
                        miette::bail!("closure: unexpected '$'");
                    }
                    toks.push(Tok::Var(name.to_string()));
                }
            }
            c if c.is_ascii_digit() => {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let mut is_float = false;
                if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                    is_float = true;
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                // Optional unit suffix (e.g. 10kb, 1.5mb, 500ms, 2hr)
                let unit_start = i;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let full = &input[start..i];
                if i > unit_start {
                    if let Some(sz) = parse_filesize(full) {
                        toks.push(Tok::Int(sz));
                    } else if let Some(dur) = parse_duration_ms(full) {
                        toks.push(Tok::Int(dur));
                    } else {
                        miette::bail!("closure: unknown numeric suffix in '{}'", full);
                    }
                } else if is_float {
                    let f: f64 = full
                        .parse()
                        .map_err(|e| miette::miette!("closure: invalid float '{}': {}", full, e))?;
                    toks.push(Tok::Float(f));
                } else {
                    let n: i64 = full
                        .parse()
                        .map_err(|e| miette::miette!("closure: invalid int '{}': {}", full, e))?;
                    toks.push(Tok::Int(n));
                }
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
                {
                    // Stop before `-` if it looks like subtraction unless it's `not-in`.
                    if bytes[i] == b'-' && !input[start..].starts_with("not-in") {
                        break;
                    }
                    i += 1;
                }
                toks.push(Tok::Ident(input[start..i].to_string()));
            }
            _ => {
                let ch = input[i..].chars().next().unwrap();
                miette::bail!("closure: unexpected character '{}'", ch);
            }
        }
    }

    Ok(toks)
}

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
    bindings: &'a HashMap<String, Value>,
    implicit_it: Option<&'a Value>,
    eval: bool,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_expr(&mut self) -> Result<Value> {
        if matches!(self.peek(), Some(Tok::Ident(s)) if s == "if") {
            return self.parse_if();
        }
        self.parse_or()
    }

    fn parse_if(&mut self) -> Result<Value> {
        self.next(); // consume `if`
        let cond = self.parse_or()?;
        let prev_eval = self.eval;
        let cond_true = prev_eval && is_truthy(&cond);

        let then_val = if matches!(self.peek(), Some(Tok::LBrace)) {
            self.next();
            self.eval = cond_true;
            let v = self.parse_expr();
            self.eval = prev_eval;
            let v = v?;
            if !matches!(self.next(), Some(Tok::RBrace)) {
                miette::bail!("closure: expected '}}' after if branch");
            }
            v
        } else if matches!(self.peek(), Some(Tok::Ident(s)) if s == "then") {
            self.next();
            self.eval = cond_true;
            let v = self.parse_or();
            self.eval = prev_eval;
            v?
        } else {
            miette::bail!("closure: expected '{{' or 'then' after if condition");
        };

        if matches!(self.peek(), Some(Tok::Ident(s)) if s == "else") {
            self.next();
            let take_else = prev_eval && !cond_true;
            self.eval = take_else;
            let else_res = if matches!(self.peek(), Some(Tok::LBrace)) {
                self.next();
                let v = self.parse_expr();
                if v.is_ok() && !matches!(self.next(), Some(Tok::RBrace)) {
                    self.eval = prev_eval;
                    miette::bail!("closure: expected '}}' after else branch");
                }
                v
            } else if matches!(self.peek(), Some(Tok::Ident(s)) if s == "if") {
                self.parse_if()
            } else {
                self.parse_or()
            };
            self.eval = prev_eval;
            let else_val = else_res?;
            Ok(if cond_true {
                then_val
            } else if take_else {
                else_val
            } else {
                Value::Nil
            })
        } else {
            Ok(if cond_true { then_val } else { Value::Nil })
        }
    }

    fn parse_or(&mut self) -> Result<Value> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Tok::OrOr))
            || matches!(self.peek(), Some(Tok::Ident(s)) if s == "or")
        {
            self.next();
            let prev_eval = self.eval;
            if prev_eval && is_truthy(&left) {
                self.eval = false;
                let r = self.parse_and();
                self.eval = prev_eval;
                r?;
                left = Value::Bool(true);
            } else {
                let right = self.parse_and()?;
                left = if prev_eval {
                    Value::Bool(is_truthy(&right))
                } else {
                    Value::Nil
                };
            }
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Value> {
        let mut left = self.parse_cmp()?;
        while matches!(self.peek(), Some(Tok::AndAnd))
            || matches!(self.peek(), Some(Tok::Ident(s)) if s == "and")
        {
            self.next();
            let prev_eval = self.eval;
            if prev_eval && !is_truthy(&left) {
                self.eval = false;
                let r = self.parse_cmp();
                self.eval = prev_eval;
                r?;
                left = Value::Bool(false);
            } else {
                let right = self.parse_cmp()?;
                left = if prev_eval {
                    Value::Bool(is_truthy(&right))
                } else {
                    Value::Nil
                };
            }
        }
        Ok(left)
    }

    fn parse_cmp(&mut self) -> Result<Value> {
        let left = self.parse_add()?;
        let op = match self.peek() {
            Some(Tok::EqEq) => Some(CmpOp::Eq),
            Some(Tok::NotEq) => Some(CmpOp::Neq),
            Some(Tok::Lt) => Some(CmpOp::Lt),
            Some(Tok::Le) => Some(CmpOp::Le),
            Some(Tok::Gt) => Some(CmpOp::Gt),
            Some(Tok::Ge) => Some(CmpOp::Ge),
            Some(Tok::RegexMatch) => Some(CmpOp::RegexMatch),
            Some(Tok::RegexNotMatch) => Some(CmpOp::RegexNotMatch),
            Some(Tok::Ident(s)) if s == "in" => Some(CmpOp::In),
            Some(Tok::Ident(s)) if s == "not-in" => Some(CmpOp::NotIn),
            _ => None,
        };
        if let Some(op) = op {
            self.next();
            let right = self.parse_add()?;
            if !self.eval {
                return Ok(Value::Nil);
            }
            Ok(Value::Bool(compare(&left, op, &right)))
        } else {
            Ok(left)
        }
    }

    fn parse_add(&mut self) -> Result<Value> {
        let mut left = self.parse_mul()?;
        loop {
            match self.peek() {
                Some(Tok::Plus) => {
                    self.next();
                    let right = self.parse_mul()?;
                    left = if self.eval { add_values(left, right)? } else { Value::Nil };
                }
                Some(Tok::Minus) => {
                    self.next();
                    let right = self.parse_mul()?;
                    left = if self.eval { sub_values(left, right)? } else { Value::Nil };
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_mul(&mut self) -> Result<Value> {
        let mut left = self.parse_unary()?;
        loop {
            match self.peek() {
                Some(Tok::Star) => {
                    self.next();
                    let right = self.parse_unary()?;
                    left = if self.eval { mul_values(left, right)? } else { Value::Nil };
                }
                Some(Tok::Slash) => {
                    self.next();
                    let right = self.parse_unary()?;
                    left = if self.eval { div_values(left, right)? } else { Value::Nil };
                }
                Some(Tok::Percent) => {
                    self.next();
                    let right = self.parse_unary()?;
                    left = if self.eval { rem_values(left, right)? } else { Value::Nil };
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Value> {
        match self.peek() {
            Some(Tok::Bang) => {
                self.next();
                let v = self.parse_unary()?;
                Ok(if self.eval { Value::Bool(!is_truthy(&v)) } else { Value::Nil })
            }
            Some(Tok::Ident(s)) if s == "not" => {
                self.next();
                let v = self.parse_unary()?;
                Ok(if self.eval { Value::Bool(!is_truthy(&v)) } else { Value::Nil })
            }
            Some(Tok::Minus) => {
                self.next();
                let v = self.parse_unary()?;
                if !self.eval {
                    return Ok(Value::Nil);
                }
                match v {
                    Value::Int(n) => Ok(Value::I64(-(n as i64))),
                    Value::I64(n) => Ok(Value::I64(n.saturating_neg())),
                    Value::Float(f) | Value::Double(f) => Ok(Value::Float(-f)),
                    other => miette::bail!("closure: cannot negate {:?}", other),
                }
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Value> {
        let mut val = self.parse_primary()?;
        loop {
            match self.peek() {
                Some(Tok::DotField(field)) => {
                    let field = field.clone();
                    self.next();
                    val = access_field(&val, &field);
                }
                Some(Tok::LBracket) => {
                    self.next();
                    let idx = self.parse_expr()?;
                    if !matches!(self.next(), Some(Tok::RBracket)) {
                        miette::bail!("closure: expected ']'");
                    }
                    val = index_value(&val, &idx);
                }
                _ => break,
            }
        }
        Ok(val)
    }

    fn parse_primary(&mut self) -> Result<Value> {
        match self.next() {
            Some(Tok::Int(n)) => Ok(Value::I64(n)),
            Some(Tok::Float(f)) => Ok(Value::Float(f)),
            Some(Tok::Str(s)) => Ok(Value::str(&s)),
            Some(Tok::Var(name)) => Ok(self
                .bindings
                .get(&name)
                .cloned()
                .unwrap_or(Value::Nil)),
            Some(Tok::DotField(field)) => {
                let base = self.implicit_it.unwrap_or(&Value::Nil);
                Ok(access_field(base, &field))
            }
            Some(Tok::LParen) => {
                let v = self.parse_expr()?;
                if !matches!(self.next(), Some(Tok::RParen)) {
                    miette::bail!("closure: expected ')'");
                }
                Ok(v)
            }
            Some(Tok::LBracket) => {
                let mut items = Vec::new();
                while !matches!(self.peek(), Some(Tok::RBracket) | None) {
                    items.push(self.parse_expr()?);
                    if matches!(self.peek(), Some(Tok::Comma)) {
                        self.next();
                    } else {
                        break;
                    }
                }
                if !matches!(self.next(), Some(Tok::RBracket)) {
                    miette::bail!("closure: expected ']'");
                }
                Ok(Value::Array(Array::from_vec(items)))
            }
            Some(Tok::LBrace) => {
                let mut obj = Obj::new();
                while !matches!(self.peek(), Some(Tok::RBrace) | None) {
                    let key = match self.next() {
                        Some(Tok::Ident(s)) | Some(Tok::Str(s)) => s,
                        other => miette::bail!("closure: expected record key, got {:?}", other),
                    };
                    if !matches!(self.next(), Some(Tok::Colon)) {
                        miette::bail!("closure: expected ':' after record key '{}'", key);
                    }
                    let val = self.parse_expr()?;
                    obj.set(key.as_str(), val);
                    if matches!(self.peek(), Some(Tok::Comma)) {
                        self.next();
                    } else {
                        break;
                    }
                }
                if !matches!(self.next(), Some(Tok::RBrace)) {
                    miette::bail!("closure: expected '}}'");
                }
                Ok(Value::Obj(Box::new(obj)))
            }
            Some(Tok::Ident(ident)) => {
                if matches!(self.peek(), Some(Tok::LParen)) {
                    self.next(); // consume '('
                    let mut args = Vec::new();
                    while !matches!(self.peek(), Some(Tok::RParen) | None) {
                        args.push(self.parse_expr()?);
                        if matches!(self.peek(), Some(Tok::Comma)) {
                            self.next();
                        } else {
                            break;
                        }
                    }
                    if !matches!(self.next(), Some(Tok::RParen)) {
                        miette::bail!("closure: expected ')' after function call '{}'", ident);
                    }
                    if !self.eval {
                        return Ok(Value::Nil);
                    }
                    return eval_builtin_fn(&ident, &args);
                }
                match ident.as_str() {
                    "true" => Ok(Value::Bool(true)),
                    "false" => Ok(Value::Bool(false)),
                    "null" | "nil" => Ok(Value::Nil),
                    _ => Ok(self
                        .bindings
                        .get(&ident)
                        .cloned()
                        .unwrap_or(Value::Nil)),
                }
            }
            other => miette::bail!("closure: unexpected token {:?}", other),
        }
    }
}

/// Evaluate a closure body or expression against `bindings` and optional implicit `it`.
pub fn eval_expr(
    expr: &str,
    bindings: &HashMap<String, Value>,
    implicit_it: Option<&Value>,
) -> Result<Value> {
    let toks = tokenize(expr)?;
    if toks.is_empty() {
        return Ok(Value::Nil);
    }
    let mut parser = Parser {
        toks: &toks,
        pos: 0,
        bindings,
        implicit_it,
        eval: true,
    };
    let val = parser.parse_expr()?;
    if let Some(extra) = parser.peek() {
        miette::bail!("closure: unexpected trailing token {:?}", extra);
    }
    Ok(val)
}

fn access_field(val: &Value, field: &str) -> Value {
    if let Ok(idx) = field.parse::<usize>() {
        if let Value::Array(arr) = val {
            return arr.get(idx).cloned().unwrap_or(Value::Nil);
        }
    }
    get_field(val, field)
}

fn index_value(val: &Value, idx: &Value) -> Value {
    match (val, idx) {
        (Value::Array(arr), Value::Int(i)) if *i >= 0 => {
            arr.get(*i as usize).cloned().unwrap_or(Value::Nil)
        }
        (Value::Array(arr), Value::I64(i)) if *i >= 0 => {
            arr.get(*i as usize).cloned().unwrap_or(Value::Nil)
        }
        (Value::Obj(obj), Value::Str(k)) => obj.get(k.as_str()).unwrap_or(Value::Nil),
        _ => Value::Nil,
    }
}

fn as_num(v: &Value) -> Option<(bool, i64, f64)> {
    match v {
        Value::Int(n) => Some((false, *n as i64, *n as f64)),
        Value::I64(n) => Some((false, *n, *n as f64)),
        Value::Uint(n) => Some((false, *n as i64, *n as f64)),
        Value::USize(n) => Some((false, *n as i64, *n as f64)),
        Value::Byte(n) => Some((false, *n as i64, *n as f64)),
        Value::Float(f) | Value::Double(f) => Some((true, *f as i64, *f)),
        _ => None,
    }
}

fn plain_str(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        Value::Nil => String::new(),
        other => format!("{other}"),
    }
}

fn add_values(l: Value, r: Value) -> Result<Value> {
    if matches!(l, Value::Str(_)) || matches!(r, Value::Str(_)) {
        return Ok(Value::str(&format!("{}{}", plain_str(&l), plain_str(&r))));
    }
    match (as_num(&l), as_num(&r)) {
        (Some((fl, il, f_l)), Some((fr, ir, f_r))) => {
            if fl || fr {
                Ok(Value::Float(f_l + f_r))
            } else {
                Ok(Value::I64(il.saturating_add(ir)))
            }
        }
        _ => miette::bail!("closure: cannot add {:?} and {:?}", l, r),
    }
}

fn sub_values(l: Value, r: Value) -> Result<Value> {
    match (as_num(&l), as_num(&r)) {
        (Some((fl, il, f_l)), Some((fr, ir, f_r))) => {
            if fl || fr {
                Ok(Value::Float(f_l - f_r))
            } else {
                Ok(Value::I64(il.saturating_sub(ir)))
            }
        }
        _ => miette::bail!("closure: cannot subtract {:?} and {:?}", l, r),
    }
}

fn mul_values(l: Value, r: Value) -> Result<Value> {
    match (as_num(&l), as_num(&r)) {
        (Some((fl, il, f_l)), Some((fr, ir, f_r))) => {
            if fl || fr {
                Ok(Value::Float(f_l * f_r))
            } else {
                Ok(Value::I64(il.saturating_mul(ir)))
            }
        }
        _ => miette::bail!("closure: cannot multiply {:?} and {:?}", l, r),
    }
}

fn div_values(l: Value, r: Value) -> Result<Value> {
    match (as_num(&l), as_num(&r)) {
        (Some((fl, il, f_l)), Some((fr, ir, f_r))) => {
            if (!fr && ir == 0) || (fr && f_r == 0.0) {
                miette::bail!("closure: division by zero");
            }
            if fl || fr {
                Ok(Value::Float(f_l / f_r))
            } else {
                il.checked_div(ir)
                    .map(Value::I64)
                    .ok_or_else(|| miette::miette!("closure: integer division overflow"))
            }
        }
        _ => miette::bail!("closure: cannot divide {:?} and {:?}", l, r),
    }
}

fn rem_values(l: Value, r: Value) -> Result<Value> {
    match (as_num(&l), as_num(&r)) {
        (Some((false, il, _)), Some((false, ir, _))) => {
            if ir == 0 {
                miette::bail!("closure: modulo by zero");
            }
            il.checked_rem(ir)
                .map(Value::I64)
                .ok_or_else(|| miette::miette!("closure: integer remainder overflow"))
        }
        (Some((_, _, f_l)), Some((_, _, f_r))) => {
            if f_r == 0.0 {
                miette::bail!("closure: modulo by zero");
            }
            Ok(Value::Float(f_l % f_r))
        }
        _ => miette::bail!("closure: cannot take remainder of {:?} and {:?}", l, r),
    }
}

fn eval_builtin_fn(name: &str, args: &[Value]) -> Result<Value> {
    match name {
        "len" => {
            let v = args.first().ok_or_else(|| miette::miette!("len() expects 1 arg"))?;
            let n = match v {
                Value::Str(s) => s.chars().count() as i64,
                Value::Array(a) => a.len() as i64,
                Value::Obj(o) => o.len() as i64,
                Value::Nil => 0,
                _ => miette::bail!("len() unsupported on {:?}", v),
            };
            Ok(Value::I64(n))
        }
        "upper" => Ok(Value::str(&plain_str(
            args.first().ok_or_else(|| miette::miette!("upper() expects 1 arg"))?,
        )
        .to_uppercase())),
        "lower" => Ok(Value::str(&plain_str(
            args.first().ok_or_else(|| miette::miette!("lower() expects 1 arg"))?,
        )
        .to_lowercase())),
        "trim" => Ok(Value::str(
            plain_str(args.first().ok_or_else(|| miette::miette!("trim() expects 1 arg"))?).trim(),
        )),
        "contains" => {
            if args.len() < 2 {
                miette::bail!("contains() expects 2 args");
            }
            let ok = match (&args[0], &args[1]) {
                (Value::Str(s), Value::Str(sub)) => s.contains(sub.as_str()),
                (Value::Array(arr), item) => arr.iter().any(|x| x == item),
                _ => false,
            };
            Ok(Value::Bool(ok))
        }
        "starts_with" => {
            if args.len() < 2 {
                miette::bail!("starts_with() expects 2 args");
            }
            Ok(Value::Bool(
                plain_str(&args[0]).starts_with(&plain_str(&args[1])),
            ))
        }
        "ends_with" => {
            if args.len() < 2 {
                miette::bail!("ends_with() expects 2 args");
            }
            Ok(Value::Bool(
                plain_str(&args[0]).ends_with(&plain_str(&args[1])),
            ))
        }
        "replace" => {
            if args.len() < 3 {
                miette::bail!("replace() expects 3 args");
            }
            Ok(Value::str(
                &plain_str(&args[0]).replace(&plain_str(&args[1]), &plain_str(&args[2])),
            ))
        }
        "split" => {
            if args.len() < 2 {
                miette::bail!("split() expects 2 args");
            }
            let parts: Vec<Value> = plain_str(&args[0])
                .split(&plain_str(&args[1]))
                .map(Value::str)
                .collect();
            Ok(Value::Array(Array::from_vec(parts)))
        }
        "join" => {
            if args.len() < 2 {
                miette::bail!("join() expects 2 args");
            }
            let sep = plain_str(&args[1]);
            match &args[0] {
                Value::Array(arr) => {
                    let s: Vec<String> = arr.iter().map(plain_str).collect();
                    Ok(Value::str(&s.join(&sep)))
                }
                other => Ok(Value::str(&plain_str(other))),
            }
        }
        "int" => {
            let v = args.first().ok_or_else(|| miette::miette!("int() expects 1 arg"))?;
            match v {
                Value::Int(n) => Ok(Value::I64(*n as i64)),
                Value::I64(n) => Ok(Value::I64(*n)),
                Value::Uint(n) => Ok(Value::I64(*n as i64)),
                Value::USize(n) => Ok(Value::I64(*n as i64)),
                Value::Byte(b) => Ok(Value::I64(*b as i64)),
                Value::Float(f) | Value::Double(f) => Ok(Value::I64(*f as i64)),
                Value::Bool(b) => Ok(Value::I64(if *b { 1 } else { 0 })),
                Value::Str(s) => s
                    .trim()
                    .parse::<i64>()
                    .map(Value::I64)
                    .map_err(|e| miette::miette!("int(): {}", e)),
                _ => miette::bail!("int() cannot convert {:?}", v),
            }
        }
        "float" => {
            let v = args.first().ok_or_else(|| miette::miette!("float() expects 1 arg"))?;
            match v {
                Value::Int(n) => Ok(Value::Float(*n as f64)),
                Value::I64(n) => Ok(Value::Float(*n as f64)),
                Value::Uint(n) => Ok(Value::Float(*n as f64)),
                Value::USize(n) => Ok(Value::Float(*n as f64)),
                Value::Byte(b) => Ok(Value::Float(*b as f64)),
                Value::Float(f) | Value::Double(f) => Ok(Value::Float(*f)),
                Value::Str(s) => s
                    .trim()
                    .parse::<f64>()
                    .map(Value::Float)
                    .map_err(|e| miette::miette!("float(): {}", e)),
                _ => miette::bail!("float() cannot convert {:?}", v),
            }
        }
        "str" => Ok(Value::str(&plain_str(
            args.first().ok_or_else(|| miette::miette!("str() expects 1 arg"))?,
        ))),
        "abs" => {
            let v = args.first().ok_or_else(|| miette::miette!("abs() expects 1 arg"))?;
            match v {
                Value::Int(n) => Ok(Value::I64((*n as i64).abs())),
                Value::I64(n) => Ok(Value::I64(n.saturating_abs())),
                Value::Float(f) | Value::Double(f) => Ok(Value::Float(f.abs())),
                _ => miette::bail!("abs() expects number"),
            }
        }
        "round" => {
            let v = args.first().ok_or_else(|| miette::miette!("round() expects 1 arg"))?;
            match v {
                Value::Float(f) | Value::Double(f) => Ok(Value::I64(f.round() as i64)),
                Value::Int(n) => Ok(Value::I64(*n as i64)),
                Value::I64(n) => Ok(Value::I64(*n)),
                _ => miette::bail!("round() expects number"),
            }
        }
        "min" | "max" => {
            if args.len() < 2 {
                miette::bail!("{name}() expects 2 args");
            }
            let lt = compare(&args[0], CmpOp::Lt, &args[1]);
            Ok(if (name == "min" && lt) || (name == "max" && !lt) {
                args[0].clone()
            } else {
                args[1].clone()
            })
        }
        "keys" => match args.first() {
            Some(Value::Obj(o)) => Ok(Value::Array(Array::from_vec(
                o.keys().into_iter().map(|k| Value::str(&k.to_string())).collect(),
            ))),
            _ => miette::bail!("keys() expects record"),
        },
        "values" => match args.first() {
            Some(Value::Obj(o)) => Ok(Value::Array(Array::from_vec(
                o.iter().map(|(_, v)| v.clone()).collect(),
            ))),
            _ => miette::bail!("values() expects record"),
        },
        "type_of" => {
            let v = args.first().ok_or_else(|| miette::miette!("type_of() expects 1 arg"))?;
            let ty = match v {
                Value::Nil => "nothing",
                Value::Bool(_) => "bool",
                Value::Int(_) | Value::I64(_) | Value::Uint(_) => "int",
                Value::Float(_) => "float",
                Value::Str(_) => "string",
                Value::Array(_) => "list",
                Value::Obj(_) => "record",
                _ => "any",
            };
            Ok(Value::str(ty))
        }
        _ => miette::bail!("closure: unknown function '{}'", name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_closure_vs_template() {
        assert!(parse_closure("{name}: {size}").is_none());
        let cl = parse_closure("{ |r| r.size > 10kb && r.name =~ \"rs$\" }").unwrap();
        assert_eq!(cl.params, vec!["r"]);
        assert_eq!(cl.body, "r.size > 10kb && r.name =~ \"rs$\"");

        let cl2 = parse_closure("{ |acc, x| $acc + $x }").unwrap();
        assert_eq!(cl2.params, vec!["acc", "x"]);
    }

    #[test]
    fn eval_closure_arithmetic_units_and_conditionals() {
        let mut obj = Obj::new();
        obj.set("name", Value::str("main.rs"));
        obj.set("size", Value::I64(20_480));
        let row = Value::Obj(Box::new(obj));

        let cl = parse_closure("{ |r| if r.size > 10kb { upper(r.name) } else { \"small\" } }")
            .unwrap();
        assert_eq!(cl.eval_one(&row).unwrap(), Value::str("MAIN.RS"));

        let cl_fold = parse_closure("{ |acc, x| $acc + $x * 2 }").unwrap();
        assert_eq!(
            cl_fold.eval_two(&Value::I64(10), &Value::I64(5)).unwrap(),
            Value::I64(20)
        );
    }
}
