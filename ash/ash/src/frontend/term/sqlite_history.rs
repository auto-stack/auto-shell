//! Reedline `History` adapter over `auto_shell::history_store::HistoryStore` (PLAN-090 T-01).

use auto_shell::history_store::{HistoryEntry, HistoryStore};
use reedline::{
    CommandLineSearch, History, HistoryItem, HistoryItemId, HistorySessionId, ReedlineError,
    ReedlineErrorVariants, SearchDirection, SearchQuery,
};

/// Reedline `History` implementation backed by `auto_shell::history_store::HistoryStore`.
pub struct AshSqliteHistory {
    store: HistoryStore,
    session_id: Option<HistorySessionId>,
    max_entries: usize,
}

impl AshSqliteHistory {
    pub fn new(
        store: HistoryStore,
        session_id: Option<HistorySessionId>,
        max_entries: usize,
    ) -> Self {
        Self {
            store,
            session_id,
            max_entries: max_entries.max(1),
        }
    }
}

fn db_err(_e: impl std::fmt::Display) -> ReedlineError {
    ReedlineError(ReedlineErrorVariants::OtherHistoryError(
        "sqlite history error",
    ))
}

fn entry_to_item(e: HistoryEntry, active_session: Option<HistorySessionId>) -> HistoryItem {
    let session_id = match (e.session_id, active_session) {
        (Some(raw), Some(sid)) if i64::from(sid) == raw => Some(sid),
        _ => None,
    };
    HistoryItem {
        id: Some(HistoryItemId(e.id)),
        start_timestamp: chrono::DateTime::from_timestamp_millis(e.timestamp_ms),
        command_line: e.command,
        session_id,
        hostname: None,
        cwd: e.cwd,
        exit_status: e.exit_status.map(|c| c as i64),
        duration: e.duration_ms.map(|ms| std::time::Duration::from_millis(ms.max(0) as u64)),
        more_info: None,
    }
}

fn item_to_entry(h: &HistoryItem) -> HistoryEntry {
    HistoryEntry {
        id: h.id.map(|id| id.0).unwrap_or(0),
        command: h.command_line.clone(),
        cwd: h.cwd.clone(),
        exit_status: h.exit_status.map(|c| c as i32),
        duration_ms: h.duration.map(|d| d.as_millis() as i64),
        session_id: h.session_id.map(i64::from),
        timestamp_ms: h
            .start_timestamp
            .map(|ts| ts.timestamp_millis())
            .unwrap_or_else(auto_shell::history_store::now_millis),
    }
}

impl History for AshSqliteHistory {
    fn save(&mut self, mut h: HistoryItem) -> reedline::Result<HistoryItem> {
        if h.session_id.is_none() {
            h.session_id = self.session_id;
        }
        let id = self.store.save(&item_to_entry(&h)).map_err(db_err)?;
        h.id = Some(HistoryItemId(id));
        Ok(h)
    }

    fn load(&self, id: HistoryItemId) -> reedline::Result<HistoryItem> {
        let entry = self
            .store
            .load(id.0)
            .map_err(db_err)?
            .ok_or_else(|| db_err(format!("history item {} not found", id.0)))?;
        Ok(entry_to_item(entry, self.session_id))
    }

    fn count(&self, query: SearchQuery) -> reedline::Result<i64> {
        Ok(self.search(query)?.len() as i64)
    }

    fn search(&self, query: SearchQuery) -> reedline::Result<Vec<HistoryItem>> {
        let (prefix, substr, exact) = match &query.filter.command_line {
            Some(CommandLineSearch::Prefix(p)) => (Some(p.as_str()), None, None),
            Some(CommandLineSearch::Substring(s)) => (None, Some(s.as_str()), None),
            Some(CommandLineSearch::Exact(e)) => (None, None, Some(e.as_str())),
            None => (None, None, None),
        };
        let cwd = query.filter.cwd_exact.as_deref();
        let session = query.filter.session.map(i64::from);
        let limit = query
            .limit
            .map(|l| l as usize)
            .unwrap_or(self.max_entries)
            .max(1);
        let ascending = query.direction == SearchDirection::Forward;

        // Fetch slightly more when post-filtering by exact/range/exit_successful/cwd_prefix.
        let entries = self.store.search(prefix, substr, cwd, session, limit * 4, ascending);
        let mut out = Vec::new();
        for entry in entries {
            if let Some(ex) = exact {
                if entry.command != ex {
                    continue;
                }
            }
            if let Some(ref cwd_pre) = query.filter.cwd_prefix {
                if !entry
                    .cwd
                    .as_deref()
                    .is_some_and(|c| c.starts_with(cwd_pre.as_str()))
                {
                    continue;
                }
            }
            if let Some(want_ok) = query.filter.exit_successful {
                let is_ok = entry.exit_status == Some(0);
                if is_ok != want_ok {
                    continue;
                }
            }
            if let Some(start_id) = query.start_id {
                let cmp_ok = if ascending {
                    entry.id > start_id.0
                } else {
                    entry.id < start_id.0
                };
                if !cmp_ok {
                    continue;
                }
            }
            out.push(entry_to_item(entry, self.session_id));
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    fn update(
        &mut self,
        id: HistoryItemId,
        updater: &dyn Fn(HistoryItem) -> HistoryItem,
    ) -> reedline::Result<()> {
        let current = self.load(id)?;
        let updated = updater(current);
        let mut entry = item_to_entry(&updated);
        entry.id = id.0;
        self.store.save(&entry).map_err(db_err)?;
        Ok(())
    }

    fn clear(&mut self) -> reedline::Result<()> {
        self.store.clear().map_err(db_err)
    }

    fn delete(&mut self, h: HistoryItemId) -> reedline::Result<()> {
        self.store.delete(h.0).map_err(db_err)
    }

    fn sync(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn session(&self) -> Option<HistorySessionId> {
        self.session_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reedline_history_save_search_and_update_context() {
        let store = HistoryStore::open_in_memory().unwrap();
        let sid = reedline::Reedline::create_history_session_id();
        let mut hist = AshSqliteHistory::new(store, sid, 100);

        let saved = hist
            .save(HistoryItem::from_command_line("git status"))
            .unwrap();
        let id = saved.id.unwrap();
        assert_eq!(saved.session_id, sid);

        hist.update(id, &|mut item| {
            item.cwd = Some("/repo".to_string());
            item.exit_status = Some(0);
            item.duration = Some(std::time::Duration::from_millis(25));
            item
        })
        .unwrap();

        let loaded = hist.load(id).unwrap();
        assert_eq!(loaded.cwd.as_deref(), Some("/repo"));
        assert_eq!(loaded.exit_status, Some(0));

        let found = hist
            .search(SearchQuery::last_with_prefix_and_cwd(
                "git".to_string(),
                "/repo".to_string(),
                sid,
            ))
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].command_line, "git status");
    }
}
