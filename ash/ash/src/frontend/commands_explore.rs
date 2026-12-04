//! `explore` command — interactive TUI structured data browser (PLAN-095 Phase 3D).
//!
//! Accepts structured pipeline data (Table, Record, List, Text) or an optional
//! file path (`.json`, `.csv`, or plain text) and lets the user navigate cells,
//! drill down into nested objects/arrays with breadcrumbs, sort columns, search,
//! filter rows, transpose, inspect cell details, or `--peek` a cell/row back into
//! the pipeline.
//!
//! When stdin/stdout is not a TTY or `--non-interactive` is passed, falls back
//! cleanly to plain aligned text (or directly returns the `--peek` value).

use std::io::{IsTerminal, Write};

use ash_core::pipeline::atom::AtomType;
use ash_core::pipeline::AtomPipeline;
use auto_shell::cmd::parser::ParsedArgs;
use auto_shell::cmd::{Command, PipelineData, ShellContext, Signature};
use auto_val::{Array as ValueArray, Obj, Value};
use crossterm::cursor;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::style::{Attribute, Color, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor};
use crossterm::terminal::{self, Clear, ClearType};
use miette::{IntoDiagnostic, Result};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::commands_less::{AltScreenGuard, RawModeGuard};

/// What the user picked when exiting `explore` (if any).
#[derive(Debug, Clone, PartialEq)]
pub enum ExploreOutcome {
    /// Normal exit (`q` / `Esc` at root).
    Quit,
    /// User pressed `p` (cell) or `P` (row), or `--peek` selected a value.
    Peek(Value),
}

/// Column sort state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    None,
    Asc,
    Desc,
}

/// Input prompt mode in the status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Search(String),
    Filter(String),
}

/// One navigation frame on the breadcrumb stack.
#[derive(Debug, Clone)]
pub struct ExploreFrame {
    pub title: String,
    pub columns: Vec<String>,
    /// Each row is `(original_row_value, cells_matching_columns)`.
    pub base_rows: Vec<(Value, Vec<Value>)>,
    /// Visible row indices into `base_rows` after filtering + sorting.
    pub visible_indices: Vec<usize>,
    pub row_cursor: usize,
    pub col_cursor: usize,
    pub row_offset: usize,
    pub col_offset: usize,
    pub sort_col: Option<usize>,
    pub sort_order: SortOrder,
    pub filter_query: String,
    pub transposed: bool,
}

impl ExploreFrame {
    pub fn from_value(title: impl Into<String>, value: Value) -> Self {
        let title = title.into();
        let (columns, base_rows) = extract_table_data(&value);
        let visible_indices: Vec<usize> = (0..base_rows.len()).collect();
        Self {
            title,
            columns,
            base_rows,
            visible_indices,
            row_cursor: 0,
            col_cursor: 0,
            row_offset: 0,
            col_offset: 0,
            sort_col: None,
            sort_order: SortOrder::None,
            filter_query: String::new(),
            transposed: false,
        }
    }

    pub fn row_count(&self) -> usize {
        if self.transposed {
            self.columns.len()
        } else {
            self.visible_indices.len()
        }
    }

    pub fn col_count(&self) -> usize {
        if self.transposed {
            1 + self.visible_indices.len()
        } else {
            self.columns.len()
        }
    }

    pub fn column_header(&self, col_idx: usize) -> String {
        if self.transposed {
            if col_idx == 0 {
                "field".to_string()
            } else {
                format!("row[{}]", col_idx - 1)
            }
        } else {
            self.columns.get(col_idx).cloned().unwrap_or_default()
        }
    }

    pub fn cell_value(&self, vis_row: usize, col_idx: usize) -> Option<Value> {
        if self.transposed {
            let field_name = self.columns.get(vis_row)?;
            if col_idx == 0 {
                Some(Value::str(field_name))
            } else {
                let base_idx = *self.visible_indices.get(col_idx - 1)?;
                self.base_rows.get(base_idx)?.1.get(vis_row).cloned()
            }
        } else {
            let base_idx = *self.visible_indices.get(vis_row)?;
            self.base_rows.get(base_idx)?.1.get(col_idx).cloned()
        }
    }

    pub fn current_row_value(&self) -> Option<Value> {
        if self.transposed {
            if self.col_cursor == 0 {
                let field_name = self.columns.get(self.row_cursor)?;
                Some(Value::str(field_name))
            } else {
                let base_idx = *self.visible_indices.get(self.col_cursor - 1)?;
                self.base_rows.get(base_idx).map(|(rv, _)| rv.clone())
            }
        } else {
            let base_idx = *self.visible_indices.get(self.row_cursor)?;
            self.base_rows.get(base_idx).map(|(rv, _)| rv.clone())
        }
    }

    pub fn current_cell_value(&self) -> Option<Value> {
        self.cell_value(self.row_cursor, self.col_cursor)
    }

    fn rebuild_visible(&mut self) {
        let query = self.filter_query.to_lowercase();
        let mut indices: Vec<usize> = self
            .base_rows
            .iter()
            .enumerate()
            .filter(|(_, (_, cells))| {
                if query.is_empty() {
                    true
                } else {
                    cells
                        .iter()
                        .any(|v| format_cell_inline(v).to_lowercase().contains(&query))
                }
            })
            .map(|(i, _)| i)
            .collect();

        if let Some(sc) = self.sort_col {
            match self.sort_order {
                SortOrder::None => {}
                SortOrder::Asc => {
                    indices.sort_by(|&a, &b| {
                        let va = self.base_rows[a].1.get(sc);
                        let vb = self.base_rows[b].1.get(sc);
                        cmp_values(va, vb)
                    });
                }
                SortOrder::Desc => {
                    indices.sort_by(|&a, &b| {
                        let va = self.base_rows[a].1.get(sc);
                        let vb = self.base_rows[b].1.get(sc);
                        cmp_values(vb, va)
                    });
                }
            }
        }

        self.visible_indices = indices;
        self.clamp_cursors();
    }

    fn clamp_cursors(&mut self) {
        let rc = self.row_count();
        let cc = self.col_count();
        if rc == 0 {
            self.row_cursor = 0;
            self.row_offset = 0;
        } else if self.row_cursor >= rc {
            self.row_cursor = rc - 1;
        }
        if cc == 0 {
            self.col_cursor = 0;
            self.col_offset = 0;
        } else if self.col_cursor >= cc {
            self.col_cursor = cc - 1;
        }
    }
}

/// Pure, testable state machine for the `explore` browser.
pub struct ExploreModel {
    pub stack: Vec<ExploreFrame>,
    pub input_mode: InputMode,
    pub search_query: String,
    pub search_matches: Vec<(usize, usize)>,
    pub search_match_idx: usize,
    pub show_inspector: bool,
    pub show_help: bool,
    pub peek_on_exit: bool,
    pub outcome: Option<ExploreOutcome>,
    pub viewport_rows: usize,
    pub viewport_cols: usize,
}

impl ExploreModel {
    pub fn new(title: impl Into<String>, root: Value, peek_on_exit: bool) -> Self {
        let frame = ExploreFrame::from_value(title, root);
        Self {
            stack: vec![frame],
            input_mode: InputMode::Normal,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_match_idx: 0,
            show_inspector: false,
            show_help: false,
            peek_on_exit,
            outcome: None,
            viewport_rows: 20,
            viewport_cols: 80,
        }
    }

    pub fn current(&self) -> &ExploreFrame {
        self.stack.last().expect("explore stack is never empty")
    }

    pub fn current_mut(&mut self) -> &mut ExploreFrame {
        self.stack.last_mut().expect("explore stack is never empty")
    }

    pub fn breadcrumb(&self) -> String {
        self.stack
            .iter()
            .map(|f| f.title.as_str())
            .collect::<Vec<_>>()
            .join(" > ")
    }

    pub fn set_viewport(&mut self, rows: usize, cols: usize) {
        self.viewport_rows = rows.max(1);
        self.viewport_cols = cols.max(10);
        self.ensure_cursor_visible();
    }

    fn ensure_cursor_visible(&mut self) {
        let vp_rows = self.viewport_rows.max(1);
        let frame = self.current_mut();
        if frame.row_cursor < frame.row_offset {
            frame.row_offset = frame.row_cursor;
        } else if frame.row_cursor >= frame.row_offset + vp_rows {
            frame.row_offset = frame.row_cursor + 1 - vp_rows;
        }
        if frame.col_cursor < frame.col_offset {
            frame.col_offset = frame.col_cursor;
        }
    }

    pub fn select_row_col(&mut self, row: Option<usize>, col_name: Option<&str>) {
        let frame = self.current_mut();
        if let Some(r) = row {
            if frame.row_count() > 0 {
                frame.row_cursor = r.min(frame.row_count() - 1);
            }
        }
        if let Some(name) = col_name {
            if let Some(idx) = frame.columns.iter().position(|c| c == name) {
                frame.col_cursor = idx;
            }
        }
        self.ensure_cursor_visible();
    }

    pub fn move_down(&mut self, n: usize) {
        let frame = self.current_mut();
        let rc = frame.row_count();
        if rc > 0 {
            frame.row_cursor = (frame.row_cursor + n).min(rc - 1);
        }
        self.ensure_cursor_visible();
    }

    pub fn move_up(&mut self, n: usize) {
        let frame = self.current_mut();
        frame.row_cursor = frame.row_cursor.saturating_sub(n);
        self.ensure_cursor_visible();
    }

    pub fn move_right(&mut self) {
        let frame = self.current_mut();
        let cc = frame.col_count();
        if cc > 0 {
            frame.col_cursor = (frame.col_cursor + 1).min(cc - 1);
        }
        self.ensure_cursor_visible();
    }

    pub fn move_left(&mut self) {
        let frame = self.current_mut();
        frame.col_cursor = frame.col_cursor.saturating_sub(1);
        self.ensure_cursor_visible();
    }

    pub fn jump_top(&mut self) {
        self.current_mut().row_cursor = 0;
        self.ensure_cursor_visible();
    }

    pub fn jump_bottom(&mut self) {
        let rc = self.current().row_count();
        if rc > 0 {
            self.current_mut().row_cursor = rc - 1;
        }
        self.ensure_cursor_visible();
    }

    pub fn jump_first_col(&mut self) {
        self.current_mut().col_cursor = 0;
        self.ensure_cursor_visible();
    }

    pub fn jump_last_col(&mut self) {
        let cc = self.current().col_count();
        if cc > 0 {
            self.current_mut().col_cursor = cc - 1;
        }
        self.ensure_cursor_visible();
    }

    pub fn drill_down_or_inspect(&mut self) {
        let Some(cell) = self.current().current_cell_value() else {
            return;
        };
        if matches!(cell, Value::Obj(_) | Value::Array(_)) {
            let col_name = self.current().column_header(self.current().col_cursor);
            let row_idx = self.current().row_cursor;
            let label = format!("[{}].{}", row_idx, col_name);
            self.stack.push(ExploreFrame::from_value(label, cell));
            self.show_inspector = false;
            self.recompute_search_matches();
        } else {
            self.show_inspector = !self.show_inspector;
        }
    }

    pub fn go_back(&mut self) -> bool {
        if self.show_help {
            self.show_help = false;
            return true;
        }
        if self.show_inspector {
            self.show_inspector = false;
            return true;
        }
        if self.stack.len() > 1 {
            self.stack.pop();
            self.recompute_search_matches();
            return true;
        }
        false
    }

    pub fn cycle_sort(&mut self) {
        let frame = self.current_mut();
        if frame.transposed || frame.columns.is_empty() {
            return;
        }
        let col = frame.col_cursor;
        if frame.sort_col == Some(col) {
            frame.sort_order = match frame.sort_order {
                SortOrder::None => SortOrder::Asc,
                SortOrder::Asc => SortOrder::Desc,
                SortOrder::Desc => {
                    frame.sort_col = None;
                    SortOrder::None
                }
            };
        } else {
            frame.sort_col = Some(col);
            frame.sort_order = SortOrder::Asc;
        }
        frame.rebuild_visible();
        self.recompute_search_matches();
        self.ensure_cursor_visible();
    }

    pub fn toggle_transpose(&mut self) {
        let frame = self.current_mut();
        frame.transposed = !frame.transposed;
        frame.row_cursor = 0;
        frame.col_cursor = 0;
        frame.row_offset = 0;
        frame.col_offset = 0;
        self.recompute_search_matches();
    }

    pub fn apply_filter(&mut self, query: String) {
        let frame = self.current_mut();
        frame.filter_query = query;
        frame.rebuild_visible();
        self.recompute_search_matches();
        self.ensure_cursor_visible();
    }

    pub fn apply_search(&mut self, query: String) {
        self.search_query = query;
        self.recompute_search_matches();
        if !self.search_matches.is_empty() {
            self.search_match_idx = 0;
            let (r, c) = self.search_matches[0];
            self.current_mut().row_cursor = r;
            self.current_mut().col_cursor = c;
            self.ensure_cursor_visible();
        }
    }

    pub fn next_match(&mut self, forward: bool) {
        if self.search_matches.is_empty() {
            return;
        }
        if forward {
            self.search_match_idx = (self.search_match_idx + 1) % self.search_matches.len();
        } else if self.search_match_idx == 0 {
            self.search_match_idx = self.search_matches.len() - 1;
        } else {
            self.search_match_idx -= 1;
        }
        let (r, c) = self.search_matches[self.search_match_idx];
        self.current_mut().row_cursor = r;
        self.current_mut().col_cursor = c;
        self.ensure_cursor_visible();
    }

    fn recompute_search_matches(&mut self) {
        self.search_matches.clear();
        self.search_match_idx = 0;
        if self.search_query.is_empty() {
            return;
        }
        let q = self.search_query.to_lowercase();
        let mut matches = Vec::new();
        {
            let frame = self.current();
            for r in 0..frame.row_count() {
                for c in 0..frame.col_count() {
                    if let Some(val) = frame.cell_value(r, c) {
                        if format_cell_inline(&val).to_lowercase().contains(&q) {
                            matches.push((r, c));
                        }
                    }
                }
            }
        }
        self.search_matches = matches;
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        match &mut self.input_mode {
            InputMode::Search(buf) => match key.code {
                KeyCode::Enter => {
                    let q = buf.clone();
                    self.input_mode = InputMode::Normal;
                    self.apply_search(q);
                }
                KeyCode::Esc => {
                    self.input_mode = InputMode::Normal;
                }
                KeyCode::Backspace => {
                    buf.pop();
                }
                KeyCode::Char(c) => {
                    buf.push(c);
                }
                _ => {}
            },
            InputMode::Filter(buf) => match key.code {
                KeyCode::Enter => {
                    let q = buf.clone();
                    self.input_mode = InputMode::Normal;
                    self.apply_filter(q);
                }
                KeyCode::Esc => {
                    self.input_mode = InputMode::Normal;
                }
                KeyCode::Backspace => {
                    buf.pop();
                }
                KeyCode::Char(c) => {
                    buf.push(c);
                }
                _ => {}
            },
            InputMode::Normal => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Char('q') => {
                        self.outcome = Some(if self.peek_on_exit {
                            ExploreOutcome::Peek(
                                self.current()
                                    .current_cell_value()
                                    .unwrap_or(Value::Nil),
                            )
                        } else {
                            ExploreOutcome::Quit
                        });
                    }
                    KeyCode::Esc => {
                        if !self.go_back() {
                            self.outcome = Some(ExploreOutcome::Quit);
                        }
                    }
                    KeyCode::Backspace => {
                        let _ = self.go_back();
                    }
                    KeyCode::Char('p') if !ctrl => {
                        let val = self
                            .current()
                            .current_cell_value()
                            .unwrap_or(Value::Nil);
                        self.outcome = Some(ExploreOutcome::Peek(val));
                    }
                    KeyCode::Char('P') => {
                        let val = self
                            .current()
                            .current_row_value()
                            .unwrap_or(Value::Nil);
                        self.outcome = Some(ExploreOutcome::Peek(val));
                    }
                    KeyCode::Char('j') | KeyCode::Down => self.move_down(1),
                    KeyCode::Char('k') | KeyCode::Up => self.move_up(1),
                    KeyCode::Char('l') | KeyCode::Right => self.move_right(),
                    KeyCode::Char('h') | KeyCode::Left => self.move_left(),
                    KeyCode::Char('g') | KeyCode::Home => self.jump_top(),
                    KeyCode::Char('G') | KeyCode::End => self.jump_bottom(),
                    KeyCode::Char('0') | KeyCode::Char('^') => self.jump_first_col(),
                    KeyCode::Char('$') => self.jump_last_col(),
                    KeyCode::PageDown => {
                        let step = self.viewport_rows.saturating_sub(1).max(1);
                        self.move_down(step);
                    }
                    KeyCode::PageUp => {
                        let step = self.viewport_rows.saturating_sub(1).max(1);
                        self.move_up(step);
                    }
                    KeyCode::Char('d') if ctrl => {
                        let step = (self.viewport_rows / 2).max(1);
                        self.move_down(step);
                    }
                    KeyCode::Char('u') if ctrl => {
                        let step = (self.viewport_rows / 2).max(1);
                        self.move_up(step);
                    }
                    KeyCode::Enter => self.drill_down_or_inspect(),
                    KeyCode::Char('s') => self.cycle_sort(),
                    KeyCode::Char('t') => self.toggle_transpose(),
                    KeyCode::Char('/') => {
                        self.input_mode = InputMode::Search(String::new());
                    }
                    KeyCode::Char('f') => {
                        let cur = self.current().filter_query.clone();
                        self.input_mode = InputMode::Filter(cur);
                    }
                    KeyCode::Char('n') => self.next_match(true),
                    KeyCode::Char('N') => self.next_match(false),
                    KeyCode::Char('?') => self.show_help = !self.show_help,
                    _ => {}
                }
            }
        }
    }

    /// Render a clean plain-text table preview (for non-TTY / `--non-interactive`).
    pub fn render_plain_text(&self, max_rows: usize) -> String {
        let frame = self.current();
        let rc = frame.row_count();
        let cc = frame.col_count();
        if cc == 0 {
            return "(empty)\n".to_string();
        }
        let show_rows = rc.min(max_rows);
        let mut widths = vec![0usize; cc];
        for c in 0..cc {
            widths[c] = widths[c].max(display_width(&frame.column_header(c))).min(40);
        }
        for r in 0..show_rows {
            for c in 0..cc {
                if let Some(v) = frame.cell_value(r, c) {
                    let s = format_cell_inline(&v);
                    widths[c] = widths[c].max(display_width(&s)).min(40);
                }
            }
        }

        let mut out = String::new();
        out.push_str(&format!("# {} ({} rows)\n", self.breadcrumb(), rc));
        // Header
        for (c, w) in widths.iter().enumerate() {
            if c > 0 {
                out.push_str(" │ ");
            }
            out.push_str(&pad_to_width(&frame.column_header(c), *w));
        }
        out.push('\n');
        for (c, w) in widths.iter().enumerate() {
            if c > 0 {
                out.push_str("─┼─");
            }
            out.push_str(&"─".repeat(*w));
        }
        out.push('\n');
        for r in 0..show_rows {
            for (c, w) in widths.iter().enumerate() {
                if c > 0 {
                    out.push_str(" │ ");
                }
                let text = frame
                    .cell_value(r, c)
                    .map(|v| format_cell_inline(&v))
                    .unwrap_or_default();
                out.push_str(&pad_to_width(&text, *w));
            }
            out.push('\n');
        }
        if rc > show_rows {
            out.push_str(&format!("... ({} more rows)\n", rc - show_rows));
        }
        out
    }
}

/// Interactive TUI driver for `ExploreModel`.
struct ExploreTui {
    model: ExploreModel,
    cols: u16,
    rows: u16,
}

impl ExploreTui {
    fn new(mut model: ExploreModel) -> Result<Self> {
        let (cols, rows) = terminal::size().into_diagnostic()?;
        model.set_viewport(rows.saturating_sub(4) as usize, cols as usize);
        Ok(Self { model, cols, rows })
    }

    fn run(&mut self) -> Result<ExploreOutcome> {
        loop {
            self.render()?;
            if let Some(outcome) = self.model.outcome.take() {
                return Ok(outcome);
            }
            match event::read().into_diagnostic()? {
                Event::Key(key) => {
                    self.model.handle_key(key);
                    if let Some(outcome) = self.model.outcome.take() {
                        return Ok(outcome);
                    }
                }
                Event::Resize(c, r) => {
                    self.cols = c;
                    self.rows = r;
                    self.model
                        .set_viewport(r.saturating_sub(4) as usize, c as usize);
                }
                _ => {}
            }
        }
    }

    fn compute_visible_columns(&mut self) -> Vec<(usize, usize)> {
        let frame = self.model.current();
        let cc = frame.col_count();
        if cc == 0 {
            return Vec::new();
        }
        let max_col_w = 32usize.min((self.cols as usize).saturating_sub(4)).max(8);
        let rc = frame.row_count();
        let sample_end = (frame.row_offset + self.model.viewport_rows).min(rc);

        let mut all_widths = vec![0usize; cc];
        for c in 0..cc {
            let mut w = display_width(&frame.column_header(c)) + 2; // room for sort arrow
            for r in frame.row_offset..sample_end {
                if let Some(v) = frame.cell_value(r, c) {
                    w = w.max(display_width(&format_cell_inline(&v)));
                }
            }
            all_widths[c] = w.clamp(4, max_col_w);
        }

        // Adjust col_offset so col_cursor fits horizontally.
        let mut offset = frame.col_offset.min(cc - 1);
        if frame.col_cursor < offset {
            offset = frame.col_cursor;
        }
        loop {
            let mut used = 0usize;
            let mut fits_cursor = false;
            for c in offset..cc {
                let sep = if c > offset { 3 } else { 0 };
                let need = sep + all_widths[c];
                if used + need > self.cols as usize && c > offset {
                    break;
                }
                used += need;
                if c == frame.col_cursor {
                    fits_cursor = true;
                }
            }
            if fits_cursor || offset >= frame.col_cursor {
                break;
            }
            offset += 1;
        }
        self.model.current_mut().col_offset = offset;

        let mut visible = Vec::new();
        let mut used = 0usize;
        for c in offset..cc {
            let sep = if visible.is_empty() { 0 } else { 3 };
            let w = all_widths[c];
            if used + sep + w > self.cols as usize && !visible.is_empty() {
                break;
            }
            used += sep + w;
            visible.push((c, w.min((self.cols as usize).saturating_sub(used.saturating_sub(w)))));
        }
        visible
    }

    fn render(&mut self) -> Result<()> {
        let mut stdout = std::io::stdout();
        let w = self.cols as usize;
        let vis_cols = self.compute_visible_columns();
        let frame = self.model.current().clone();

        execute!(stdout, cursor::Hide, cursor::MoveTo(0, 0)).into_diagnostic()?;

        // Row 0: Breadcrumb header
        let filter_tag = if frame.filter_query.is_empty() {
            String::new()
        } else {
            format!("  [filter: {}]", frame.filter_query)
        };
        let header = format!(
            " explore │ {}{} │ ({}x{})",
            self.model.breadcrumb(),
            filter_tag,
            frame.row_count(),
            frame.col_count()
        );
        execute!(
            stdout,
            SetForegroundColor(Color::Cyan),
            SetAttribute(Attribute::Bold)
        )
        .into_diagnostic()?;
        write!(stdout, "{}", pad_to_width(&header, w)).into_diagnostic()?;
        execute!(stdout, ResetColor, Clear(ClearType::UntilNewLine)).into_diagnostic()?;

        // Row 1: Column headers
        execute!(stdout, cursor::MoveTo(0, 1)).into_diagnostic()?;
        execute!(stdout, SetAttribute(Attribute::Bold)).into_diagnostic()?;
        for (idx, (col_idx, col_w)) in vis_cols.iter().enumerate() {
            if idx > 0 {
                write!(stdout, " │ ").into_diagnostic()?;
            }
            let mut label = frame.column_header(*col_idx);
            if !frame.transposed && frame.sort_col == Some(*col_idx) {
                match frame.sort_order {
                    SortOrder::Asc => label.push_str(" ▲"),
                    SortOrder::Desc => label.push_str(" ▼"),
                    SortOrder::None => {}
                }
            }
            if *col_idx == frame.col_cursor {
                execute!(stdout, SetForegroundColor(Color::Yellow)).into_diagnostic()?;
                write!(stdout, "{}", pad_to_width(&label, *col_w)).into_diagnostic()?;
                execute!(stdout, SetForegroundColor(Color::Reset)).into_diagnostic()?;
            } else {
                write!(stdout, "{}", pad_to_width(&label, *col_w)).into_diagnostic()?;
            }
        }
        execute!(stdout, ResetColor, Clear(ClearType::UntilNewLine)).into_diagnostic()?;

        // Row 2: Separator
        execute!(stdout, cursor::MoveTo(0, 2)).into_diagnostic()?;
        let sep_line: String = vis_cols
            .iter()
            .enumerate()
            .map(|(i, (_, cw))| {
                if i > 0 {
                    format!("─┼─{}", "─".repeat(*cw))
                } else {
                    "─".repeat(*cw)
                }
            })
            .collect();
        write!(stdout, "{}", truncate_to_width(&sep_line, w)).into_diagnostic()?;
        execute!(stdout, Clear(ClearType::UntilNewLine)).into_diagnostic()?;

        // Data rows
        let body_rows = self.rows.saturating_sub(4) as usize;
        let rc = frame.row_count();
        for vr in 0..body_rows {
            let screen_y = (3 + vr) as u16;
            execute!(stdout, cursor::MoveTo(0, screen_y)).into_diagnostic()?;
            let data_r = frame.row_offset + vr;
            if data_r < rc {
                let is_cur_row = data_r == frame.row_cursor;
                for (idx, (col_idx, col_w)) in vis_cols.iter().enumerate() {
                    if idx > 0 {
                        write!(stdout, " │ ").into_diagnostic()?;
                    }
                    let cell_text = frame
                        .cell_value(data_r, *col_idx)
                        .map(|v| format_cell_inline(&v))
                        .unwrap_or_default();
                    let is_cur_cell = is_cur_row && *col_idx == frame.col_cursor;
                    let is_match = !self.model.search_query.is_empty()
                        && cell_text
                            .to_lowercase()
                            .contains(&self.model.search_query.to_lowercase());
                    if is_cur_cell {
                        execute!(stdout, SetAttribute(Attribute::Reverse)).into_diagnostic()?;
                        write!(stdout, "{}", pad_to_width(&cell_text, *col_w)).into_diagnostic()?;
                        execute!(stdout, SetAttribute(Attribute::NoReverse)).into_diagnostic()?;
                    } else if is_match {
                        execute!(
                            stdout,
                            SetBackgroundColor(Color::DarkYellow),
                            SetForegroundColor(Color::Black)
                        )
                        .into_diagnostic()?;
                        write!(stdout, "{}", pad_to_width(&cell_text, *col_w)).into_diagnostic()?;
                        execute!(stdout, ResetColor).into_diagnostic()?;
                    } else if is_cur_row {
                        execute!(stdout, SetAttribute(Attribute::Bold)).into_diagnostic()?;
                        write!(stdout, "{}", pad_to_width(&cell_text, *col_w)).into_diagnostic()?;
                        execute!(stdout, SetAttribute(Attribute::NoBold)).into_diagnostic()?;
                    } else {
                        write!(stdout, "{}", pad_to_width(&cell_text, *col_w)).into_diagnostic()?;
                    }
                }
            }
            execute!(stdout, ResetColor, Clear(ClearType::UntilNewLine)).into_diagnostic()?;
        }

        // Optional overlays (help or detail inspector)
        if self.model.show_help {
            self.render_overlay(
                &mut stdout,
                " Keybindings ",
                &[
                    "j/k/h/l, Arrows : Navigate cells",
                    "g/G, Home/End   : Top / Bottom row",
                    "0/$, PgUp/PgDn  : First/Last col, Page",
                    "Enter           : Drill into Obj/Array or Inspect cell",
                    "Backspace / Esc : Back up / Close overlay / Quit",
                    "s               : Cycle column sort (Asc/Desc/None)",
                    "/ , n / N       : Search / Next / Prev match",
                    "f               : Live row filter (empty clears)",
                    "t               : Toggle transpose view",
                    "p / P           : Peek cell / row Value and exit",
                    "q               : Quit",
                ],
            )?;
        } else if self.model.show_inspector {
            let val = frame.current_cell_value().unwrap_or(Value::Nil);
            let title = format!(" Cell: {} ({}) ", frame.column_header(frame.col_cursor), value_type_label(&val));
            let text = format_cell_detail(&val);
            let lines: Vec<String> = text.lines().take(12).map(|l| l.to_string()).collect();
            let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
            self.render_overlay(&mut stdout, &title, &refs)?;
        }

        // Bottom status bar
        let bottom = self.rows.saturating_sub(1);
        execute!(stdout, cursor::MoveTo(0, bottom), SetAttribute(Attribute::Reverse))
            .into_diagnostic()?;
        let status = match &self.model.input_mode {
            InputMode::Search(q) => format!(" /{}█", q),
            InputMode::Filter(q) => format!(" filter: {}█", q),
            InputMode::Normal => {
                let match_info = if !self.model.search_query.is_empty() {
                    format!(
                        "  match {}/{}",
                        if self.model.search_matches.is_empty() {
                            0
                        } else {
                            self.model.search_match_idx + 1
                        },
                        self.model.search_matches.len()
                    )
                } else {
                    String::new()
                };
                format!(
                    " row {}/{} col {}/{}{}  |  Enter:open  s:sort  /:search  f:filter  t:transpose  p/P:peek  ?:help  q:quit",
                    if rc == 0 { 0 } else { frame.row_cursor + 1 },
                    rc,
                    if frame.col_count() == 0 { 0 } else { frame.col_cursor + 1 },
                    frame.col_count(),
                    match_info
                )
            }
        };
        write!(stdout, "{}", pad_to_width(&status, w)).into_diagnostic()?;
        execute!(stdout, SetAttribute(Attribute::NoReverse), ResetColor).into_diagnostic()?;
        stdout.flush().into_diagnostic()?;
        Ok(())
    }

    fn render_overlay(
        &self,
        stdout: &mut std::io::Stdout,
        title: &str,
        lines: &[&str],
    ) -> Result<()> {
        let box_w = (self.cols as usize).saturating_sub(8).clamp(24, 68);
        let start_x = ((self.cols as usize).saturating_sub(box_w)) / 2;
        let start_y = 4u16.min(self.rows.saturating_sub(4));
        let inner_w = box_w.saturating_sub(4);

        execute!(
            stdout,
            cursor::MoveTo(start_x as u16, start_y),
            SetBackgroundColor(Color::Black),
            SetForegroundColor(Color::Cyan)
        )
        .into_diagnostic()?;
        let top_bar = format!("┌{}┐", pad_to_width(title, box_w.saturating_sub(2)).replace(' ', "─"));
        write!(stdout, "{}", top_bar).into_diagnostic()?;

        for (i, line) in lines.iter().enumerate() {
            let y = start_y + 1 + i as u16;
            if y >= self.rows.saturating_sub(1) {
                break;
            }
            execute!(stdout, cursor::MoveTo(start_x as u16, y)).into_diagnostic()?;
            write!(stdout, "│ {} │", pad_to_width(line, inner_w)).into_diagnostic()?;
        }
        let bot_y = start_y + 1 + lines.len() as u16;
        if bot_y < self.rows.saturating_sub(1) {
            execute!(stdout, cursor::MoveTo(start_x as u16, bot_y)).into_diagnostic()?;
            write!(stdout, "└{}┘", "─".repeat(box_w.saturating_sub(2))).into_diagnostic()?;
        }
        execute!(stdout, ResetColor).into_diagnostic()?;
        Ok(())
    }
}

/// The `explore` shell command.
pub struct ExploreCommand;

impl Command for ExploreCommand {
    fn name(&self) -> &str {
        "explore"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "explore",
            "Interactive structured data explorer (Nushell-style TUI)",
        )
        .flag_with_short("peek", 'p', "Return the selected cell/row Value to the pipeline on exit")
        .flag("non-interactive", "Force plain-text / non-TTY mode")
        .option("row", "Preselect row index (0-based)")
        .option("col", "Preselect column name")
        .option("max-rows", "Maximum rows to display in non-interactive mode (default 50)")
        .optional("path", "Optional file path (.json, .csv, or text) to explore")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let atom_in = auto_shell::cmd::pipeline_convert::pipeline_data_to_atom(input);
        let atom_out = self.run_atom(args, atom_in, shell)?;
        Ok(auto_shell::cmd::pipeline_convert::atom_to_pipeline_data(atom_out))
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let peek = args.has_flag("peek") || args.has_flag("p");
        let non_interactive = args.has_flag("non-interactive");
        let pre_row = args.get_option("row").and_then(|s| s.parse::<usize>().ok());
        let pre_col = args.get_option("col").map(|s| s.as_str());
        let max_rows = args
            .get_option("max-rows")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(50);

        let (title, root_val) = if let Some(path_str) = args.get_positional(0) {
            let resolved = shell.resolve_path(path_str, false)?;
            let val = load_value_from_file(&resolved)?;
            (path_str.clone(), val)
        } else {
            ("pipeline".to_string(), atom_pipeline_to_value(input))
        };

        let mut model = ExploreModel::new(title, root_val, peek);
        model.select_row_col(pre_row, pre_col);

        let is_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
        if is_tty && !non_interactive {
            let _raw = RawModeGuard::enter()?;
            let _alt = AltScreenGuard::enter()?;
            let mut tui = ExploreTui::new(model)?;
            match tui.run()? {
                ExploreOutcome::Peek(val) => {
                    let at = infer_atom_type(&val);
                    return Ok(AtomPipeline::atom(val, at));
                }
                ExploreOutcome::Quit => {
                    return Ok(AtomPipeline::Empty);
                }
            }
        }

        // Non-interactive / non-TTY fallback
        if peek || pre_row.is_some() || pre_col.is_some() {
            let val = if pre_col.is_some() {
                model.current().current_cell_value().unwrap_or(Value::Nil)
            } else if pre_row.is_some() {
                model.current().current_row_value().unwrap_or(Value::Nil)
            } else {
                model.current().current_cell_value().unwrap_or(Value::Nil)
            };
            let at = infer_atom_type(&val);
            Ok(AtomPipeline::atom(val, at))
        } else {
            Ok(AtomPipeline::text(model.render_plain_text(max_rows)))
        }
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────────

fn infer_atom_type(val: &Value) -> AtomType {
    match val {
        Value::Obj(_) => AtomType::Record,
        Value::Array(_) => AtomType::Table,
        Value::Nil => AtomType::Nothing,
        _ => AtomType::Text,
    }
}

fn atom_pipeline_to_value(input: AtomPipeline) -> Value {
    match auto_shell::cmd::pipeline_convert::atom_to_pipeline_data(input) {
        PipelineData::Value(v) => v,
        PipelineData::Text(s) => Value::str(&s),
    }
}

fn load_value_from_file(path: &std::path::Path) -> Result<Value> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| miette::miette!("explore: cannot read '{}': {}", path.display(), e))?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "json" => {
            let jv: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| miette::miette!("explore: invalid JSON '{}': {}", path.display(), e))?;
            Ok(json_to_value(&jv))
        }
        "csv" => Ok(parse_csv_to_value(&text)),
        _ => Ok(Value::str(&text)),
    }
}

fn json_to_value(jv: &serde_json::Value) -> Value {
    match jv {
        serde_json::Value::Null => Value::Nil,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::I64(i)
            } else if let Some(u) = n.as_u64() {
                Value::I64(u as i64)
            } else if let Some(f) = n.as_f64() {
                Value::Double(f)
            } else {
                Value::str(&n.to_string())
            }
        }
        serde_json::Value::String(s) => Value::str(s),
        serde_json::Value::Array(arr) => {
            let items: Vec<Value> = arr.iter().map(json_to_value).collect();
            Value::Array(ValueArray::from_vec(items))
        }
        serde_json::Value::Object(map) => {
            let mut obj = Obj::new();
            for (k, v) in map {
                obj.set(k.as_str(), json_to_value(v));
            }
            Value::Obj(Box::new(obj))
        }
    }
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == ',' {
            fields.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    fields.push(cur);
    fields
}

fn parse_csv_to_value(text: &str) -> Value {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let Some(header_line) = lines.next() else {
        return Value::Array(ValueArray::new());
    };
    let headers = parse_csv_line(header_line);
    let mut rows = Vec::new();
    for line in lines {
        let fields = parse_csv_line(line);
        let mut obj = Obj::new();
        for (i, h) in headers.iter().enumerate() {
            let val = fields.get(i).map(String::as_str).unwrap_or("");
            obj.set(h.as_str(), Value::str(val));
        }
        rows.push(Value::Obj(Box::new(obj)));
    }
    Value::Array(ValueArray::from_vec(rows))
}

fn extract_table_data(value: &Value) -> (Vec<String>, Vec<(Value, Vec<Value>)>) {
    match value {
        Value::Array(arr) => {
            let items: Vec<Value> = arr.iter().cloned().collect();
            if items.is_empty() {
                return (vec!["value".to_string()], Vec::new());
            }
            if items.iter().any(|v| matches!(v, Value::Obj(_))) {
                let mut cols: Vec<String> = Vec::new();
                for item in &items {
                    if let Value::Obj(obj) = item {
                        for (k, _) in obj.iter() {
                            let ks = k.to_string();
                            if !cols.contains(&ks) {
                                cols.push(ks);
                            }
                        }
                    }
                }
                if cols.is_empty() {
                    cols.push("value".to_string());
                }
                let mut rows = Vec::with_capacity(items.len());
                for item in items {
                    let cells = match &item {
                        Value::Obj(obj) => cols
                            .iter()
                            .map(|c| obj.get(c.as_str()).unwrap_or(Value::Nil))
                            .collect(),
                        other => {
                            let mut c = vec![other.clone()];
                            c.resize(cols.len(), Value::Nil);
                            c
                        }
                    };
                    rows.push((item, cells));
                }
                (cols, rows)
            } else {
                let cols = vec!["index".to_string(), "value".to_string()];
                let rows = items
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let cells = vec![Value::I64(i as i64), v.clone()];
                        (v, cells)
                    })
                    .collect();
                (cols, rows)
            }
        }
        Value::Obj(obj) => {
            let cols = vec!["field".to_string(), "value".to_string()];
            let rows = obj
                .iter()
                .map(|(k, v)| {
                    let mut row_obj = Obj::new();
                    row_obj.set("field", Value::str(&k.to_string()));
                    row_obj.set("value", v.clone());
                    (Value::Obj(Box::new(row_obj)), vec![Value::str(&k.to_string()), v.clone()])
                })
                .collect();
            (cols, rows)
        }
        Value::Str(s) => {
            let cols = vec!["line".to_string(), "text".to_string()];
            let rows = s
                .lines()
                .enumerate()
                .map(|(i, l)| {
                    let tv = Value::str(l);
                    (tv.clone(), vec![Value::I64((i + 1) as i64), tv])
                })
                .collect();
            (cols, rows)
        }
        Value::Nil => (vec!["value".to_string()], Vec::new()),
        other => (
            vec!["value".to_string()],
            vec![(other.clone(), vec![other.clone()])],
        ),
    }
}

fn format_cell_inline(val: &Value) -> String {
    match val {
        Value::Nil => "∅".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::I64(i) => i.to_string(),
        Value::Uint(u) => u.to_string(),
        Value::USize(u) => u.to_string(),
        Value::Byte(b) => b.to_string(),
        Value::Float(f) | Value::Double(f) => format!("{:.}", f),
        Value::Str(s) => s.as_str().replace('\r', "").replace('\n', " ↵ "),
        Value::Array(arr) => format!("[list: {} items]", arr.len()),
        Value::Obj(obj) => format!("{{record: {} fields}}", obj.len()),
        other => other.as_str().to_string(),
    }
}

fn format_cell_detail(val: &Value) -> String {
    match val {
        Value::Str(s) => s.to_string(),
        other => format_cell_inline(other),
    }
}

fn value_type_label(val: &Value) -> &'static str {
    match val {
        Value::Nil => "nil",
        Value::Bool(_) => "bool",
        Value::Int(_) | Value::I64(_) | Value::Uint(_) | Value::USize(_) | Value::Byte(_) => "int",
        Value::Float(_) | Value::Double(_) => "float",
        Value::Str(_) => "string",
        Value::Array(_) => "list",
        Value::Obj(_) => "record",
        _ => "value",
    }
}

fn cmp_values(a: Option<&Value>, b: Option<&Value>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(va), Some(vb)) => {
            if let (Some(na), Some(nb)) = (as_f64(va), as_f64(vb)) {
                na.partial_cmp(&nb).unwrap_or(Ordering::Equal)
            } else {
                format_cell_inline(va)
                    .to_lowercase()
                    .cmp(&format_cell_inline(vb).to_lowercase())
            }
        }
    }
}

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::I64(i) => Some(*i as f64),
        Value::Uint(u) => Some(*u as f64),
        Value::USize(u) => Some(*u as f64),
        Value::Byte(b) => Some(*b as f64),
        Value::Float(f) | Value::Double(f) => Some(*f),
        _ => None,
    }
}

fn display_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

fn truncate_to_width(s: &str, max_w: usize) -> String {
    if display_width(s) <= max_w {
        return s.to_string();
    }
    if max_w == 0 {
        return String::new();
    }
    if max_w == 1 {
        return "…".to_string();
    }
    let target = max_w - 1;
    let mut out = String::new();
    let mut w = 0usize;
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > target {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

fn pad_to_width(s: &str, width: usize) -> String {
    let t = truncate_to_width(s, width);
    let tw = display_width(&t);
    if tw >= width {
        t
    } else {
        format!("{}{}", t, " ".repeat(width - tw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_table() -> Value {
        let mut r1 = Obj::new();
        r1.set("name", Value::str("alpha"));
        r1.set("size", Value::I64(200));
        let mut meta1 = Obj::new();
        meta1.set("owner", Value::str("alice"));
        r1.set("meta", Value::Obj(Box::new(meta1)));

        let mut r2 = Obj::new();
        r2.set("name", Value::str("beta"));
        r2.set("size", Value::I64(50));
        let mut meta2 = Obj::new();
        meta2.set("owner", Value::str("bob"));
        r2.set("meta", Value::Obj(Box::new(meta2)));

        Value::Array(ValueArray::from_vec(vec![Value::Obj(Box::new(r1)), Value::Obj(Box::new(r2))]))
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        }
    }

    #[test]
    fn explore_navigation_and_drill_down() {
        let mut model = ExploreModel::new("root", sample_table(), false);
        assert_eq!(model.current().row_count(), 2);
        assert_eq!(model.current().col_count(), 3);

        // Move down to row 1 ("beta"), right twice to "meta"
        model.handle_key(key(KeyCode::Char('j')));
        model.handle_key(key(KeyCode::Char('l')));
        model.handle_key(key(KeyCode::Char('l')));
        assert_eq!(model.current().row_cursor, 1);
        assert_eq!(model.current().col_cursor, 2);

        // Enter drills into meta Obj
        model.handle_key(key(KeyCode::Enter));
        assert_eq!(model.stack.len(), 2);
        assert_eq!(model.breadcrumb(), "root > [1].meta");
        assert_eq!(
            model.current().cell_value(0, 1),
            Some(Value::str("bob"))
        );

        // Backspace pops back to root
        model.handle_key(key(KeyCode::Backspace));
        assert_eq!(model.stack.len(), 1);
        assert_eq!(model.breadcrumb(), "root");
    }

    #[test]
    fn explore_sort_search_filter_transpose_and_peek() {
        let mut model = ExploreModel::new("root", sample_table(), false);
        // Move to "size" column (col 1) and sort Asc -> 50 ("beta") first
        model.handle_key(key(KeyCode::Char('l')));
        model.handle_key(key(KeyCode::Char('s')));
        assert_eq!(model.current().cell_value(0, 0), Some(Value::str("beta")));
        // Sort Desc -> 200 ("alpha") first
        model.handle_key(key(KeyCode::Char('s')));
        assert_eq!(model.current().cell_value(0, 0), Some(Value::str("alpha")));

        // Filter for "beta"
        model.apply_filter("beta".to_string());
        assert_eq!(model.current().row_count(), 1);
        assert_eq!(model.current().cell_value(0, 0), Some(Value::str("beta")));

        // Clear filter and search for "alice" (in meta? no, meta is Obj inline string; search "alpha")
        model.apply_filter(String::new());
        model.apply_search("alpha".to_string());
        assert_eq!(model.search_matches.len(), 1);
        assert_eq!(model.current().row_cursor, 0);

        // Peek cell ('p')
        model.handle_key(key(KeyCode::Char('p')));
        assert_eq!(model.outcome, Some(ExploreOutcome::Peek(Value::str("alpha"))));
        model.outcome = None;

        // Transpose ('t')
        model.handle_key(key(KeyCode::Char('t')));
        assert!(model.current().transposed);
        assert_eq!(model.current().row_count(), 3);
        assert_eq!(model.current().col_count(), 3);
    }

    #[test]
    fn explore_cjk_truncation_is_utf8_and_width_safe() {
        let s = "中文测试文件名很长很长.txt";
        let trunc = truncate_to_width(s, 10);
        assert!(trunc.ends_with('…'));
        assert!(display_width(&trunc) <= 10);
        let out = pad_to_width(s, 10);
        assert_eq!(display_width(&out), 10);
    }

    #[test]
    fn explore_record_and_plain_text_render() {
        let mut obj = Obj::new();
        obj.set("host", Value::str("localhost"));
        obj.set("port", Value::I64(8080));
        let model = ExploreModel::new("cfg", Value::Obj(Box::new(obj)), false);
        let text = model.render_plain_text(50);
        assert!(text.contains("field"));
        assert!(text.contains("localhost"));
        assert!(text.contains("8080"));
    }
}
