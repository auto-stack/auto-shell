//! Inline abbreviation edit mode (PLAN-089 T-03).
//!
//! Wraps reedline's `EditMode` (Emacs or Vi) to expand abbreviations in-place
//! when the user presses Space:
//! - Normal `Space` at a matching abbreviation: atomically backspaces the token,
//!   inserts the expansion (plus trailing space unless `--set-cursor` matched),
//!   and moves the cursor left by `cursor_back`.
//! - `Ctrl+Space`: inserts a literal space without expanding.
//! - Vi Normal mode and `Event::Paste`: never trigger abbreviation expansion.

use std::sync::{Arc, Mutex, RwLock};

use auto_shell::abbr::AbbrTable;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use reedline::{
    EditCommand, EditMode, PromptEditMode, PromptViMode, ReedlineEvent, ReedlineRawEvent,
};

use super::highlight::LiveBuffer;

pub struct AbbrEditMode {
    inner: Box<dyn EditMode>,
    abbrs: Arc<RwLock<AbbrTable>>,
    live_buffer: Arc<Mutex<LiveBuffer>>,
    enabled: bool,
}

impl AbbrEditMode {
    pub fn new(
        inner: Box<dyn EditMode>,
        abbrs: Arc<RwLock<AbbrTable>>,
        live_buffer: Arc<Mutex<LiveBuffer>>,
        enabled: bool,
    ) -> Self {
        Self {
            inner,
            abbrs,
            live_buffer,
            enabled,
        }
    }
}

impl EditMode for AbbrEditMode {
    fn parse_event(&mut self, event: ReedlineRawEvent) -> ReedlineEvent {
        let raw_event: Event = event.into();

        if self.enabled
            && !matches!(
                self.inner.edit_mode(),
                PromptEditMode::Vi(PromptViMode::Normal)
            )
        {
            if let Event::Key(KeyEvent {
                code: KeyCode::Char(' '),
                modifiers,
                kind,
                ..
            }) = &raw_event
            {
                if *kind != KeyEventKind::Release {
                    // Ctrl+Space: explicit literal space, skip abbreviation expansion.
                    if *modifiers == KeyModifiers::CONTROL {
                        return ReedlineEvent::Edit(vec![EditCommand::InsertChar(' ')]);
                    }
                    // Plain Space: attempt inline expansion at the live cursor.
                    if *modifiers == KeyModifiers::NONE {
                        let snapshot = self
                            .live_buffer
                            .lock()
                            .ok()
                            .map(|g| (g.text.clone(), g.cursor));
                        if let Some((line, cursor)) = snapshot {
                            let matched = self
                                .abbrs
                                .read()
                                .unwrap_or_else(|p| p.into_inner())
                                .match_at_cursor(&line, cursor);
                            if let Some(exp) = matched {
                                let mut edits = Vec::with_capacity(
                                    exp.replace_chars + 1 + exp.cursor_back,
                                );
                                for _ in 0..exp.replace_chars {
                                    edits.push(EditCommand::Backspace);
                                }
                                let mut inserted = exp.replacement.clone();
                                if exp.append_space {
                                    inserted.push(' ');
                                }
                                edits.push(EditCommand::InsertString(inserted));
                                for _ in 0..exp.cursor_back {
                                    edits.push(EditCommand::MoveLeft { select: false });
                                }
                                // Keep LiveBuffer coherent until the next repaint.
                                if let Ok(mut guard) = self.live_buffer.lock() {
                                    guard.text.clear();
                                    guard.cursor = 0;
                                }
                                return ReedlineEvent::Edit(edits);
                            }
                        }
                    }
                }
            }
        }

        match ReedlineRawEvent::try_from(raw_event) {
            Ok(raw) => self.inner.parse_event(raw),
            Err(()) => ReedlineEvent::None,
        }
    }

    fn edit_mode(&self) -> PromptEditMode {
        self.inner.edit_mode()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use auto_shell::abbr::{AbbrEntry, AbbrPosition};
    use crossterm::event::KeyEventState;
    use reedline::{default_emacs_keybindings, default_vi_insert_keybindings, default_vi_normal_keybindings, Emacs, Vi};

    fn key_event(code: KeyCode, modifiers: KeyModifiers) -> ReedlineRawEvent {
        ReedlineRawEvent::try_from(Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::empty(),
        }))
        .unwrap()
    }

    fn setup_abbr_mode(
        inner: Box<dyn EditMode>,
        line: &str,
        cursor: usize,
        enabled: bool,
    ) -> AbbrEditMode {
        let mut tbl = AbbrTable::new();
        tbl.add(AbbrEntry::simple("gs", "git status")).unwrap();
        tbl.add(
            AbbrEntry::new(
                "gc",
                "git commit -m '%'",
                AbbrPosition::Command,
                None,
                Some("%".to_string()),
            )
            .unwrap(),
        )
        .unwrap();
        let live = Arc::new(Mutex::new(LiveBuffer {
            text: line.to_string(),
            cursor,
        }));
        AbbrEditMode::new(inner, Arc::new(RwLock::new(tbl)), live, enabled)
    }

    #[test]
    fn space_expands_abbreviation_atomically() {
        let emacs = Box::new(Emacs::new(default_emacs_keybindings()));
        let mut mode = setup_abbr_mode(emacs, "gs", 2, true);
        let ev = mode.parse_event(key_event(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(
            ev,
            ReedlineEvent::Edit(vec![
                EditCommand::Backspace,
                EditCommand::Backspace,
                EditCommand::InsertString("git status ".to_string()),
            ])
        );
    }

    #[test]
    fn ctrl_space_inserts_literal_space_without_expanding() {
        let emacs = Box::new(Emacs::new(default_emacs_keybindings()));
        let mut mode = setup_abbr_mode(emacs, "gs", 2, true);
        let ev = mode.parse_event(key_event(KeyCode::Char(' '), KeyModifiers::CONTROL));
        assert_eq!(ev, ReedlineEvent::Edit(vec![EditCommand::InsertChar(' ')]));
    }

    #[test]
    fn set_cursor_moves_left_and_skips_trailing_space() {
        let emacs = Box::new(Emacs::new(default_emacs_keybindings()));
        let mut mode = setup_abbr_mode(emacs, "gc", 2, true);
        let ev = mode.parse_event(key_event(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(
            ev,
            ReedlineEvent::Edit(vec![
                EditCommand::Backspace,
                EditCommand::Backspace,
                EditCommand::InsertString("git commit -m ''".to_string()),
                EditCommand::MoveLeft { select: false },
            ])
        );
    }

    #[test]
    fn vi_normal_mode_and_paste_do_not_expand() {
        let vi = Box::new(Vi::new(
            default_vi_insert_keybindings(),
            default_vi_normal_keybindings(),
        ));
        let mut mode = setup_abbr_mode(vi, "gs", 2, true);
        // Switch Vi from Insert to Normal via Esc
        let _ = mode.parse_event(key_event(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(
            mode.edit_mode(),
            PromptEditMode::Vi(PromptViMode::Normal)
        ));

        let ev = mode.parse_event(key_event(KeyCode::Char(' '), KeyModifiers::NONE));
        // In Vi Normal mode, Space should NOT produce Backspace+InsertString expansion
        assert!(
            !matches!(ev, ReedlineEvent::Edit(ref cmds) if cmds.iter().any(|c| matches!(c, EditCommand::InsertString(_))))
        );

        let emacs = Box::new(Emacs::new(default_emacs_keybindings()));
        let mut mode = setup_abbr_mode(emacs, "gs", 2, true);
        let paste = ReedlineRawEvent::try_from(Event::Paste("gs ".to_string())).unwrap();
        let paste_ev = mode.parse_event(paste);
        assert_eq!(
            paste_ev,
            ReedlineEvent::Edit(vec![EditCommand::InsertString("gs ".to_string())])
        );
    }
}
