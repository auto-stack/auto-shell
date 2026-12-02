//! PLAN-084: explicit script-engine selection for the script entries.
//!
//! `ash -s` and `ash <script>` run their Auto source on ONE of two engines.
//! The default is unchanged — the persistent AutoVM session. The explicit
//! candidate is the ACE/AV lane. Selection is never implicit: an unknown
//! name is a usage error, and a selected engine reports its own failures
//! instead of silently retrying the script on the other one.

/// Which engine evaluates script-mode Auto source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScriptEngine {
    /// The persistent AutoVM session — the historical path (`autovm`).
    #[default]
    AutoVm,
    /// The explicit ACE/AV candidate — PLAN-084's pilot path (`av`).
    Av,
}

impl ScriptEngine {
    /// The canonical `--script-engine` spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AutoVm => "autovm",
            Self::Av => "av",
        }
    }

    /// Parse a `--script-engine` value. `None` means the name is not known.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "autovm" => Some(Self::AutoVm),
            "av" => Some(Self::Av),
            _ => None,
        }
    }
}

/// Which script entry submitted the source — the attribution carried by
/// the `ASH_ENGINE_TRACE` dispatch records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptEntry {
    /// `ash -s` (source read from stdin).
    Stdin,
    /// `ash <script>` (and the `source` builtin).
    File,
    /// An interactive submission (the F2 AutoScript editor).
    Repl,
    /// A SmartCommand body.
    Command,
}

impl ScriptEntry {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdin => "stdin",
            Self::File => "file",
            Self::Repl => "repl",
            Self::Command => "command",
        }
    }
}

/// Observe the old runtime itself, including calls outside script-file dispatch.
pub(crate) fn trace_autovm(event: &str) {
    use std::io::Write;

    let Some(path) = std::env::var_os("ASH_AUTOVM_TRACE") else {
        return;
    };
    let line = format!(
        "pid={} thread={:?} autovm={event}\n",
        std::process::id(),
        std::thread::current().id(),
    );
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two canonical names and nothing else — the engine is never
    /// picked implicitly, so every other spelling is a usage error.
    #[test]
    fn parse_accepts_exactly_the_two_names() {
        assert_eq!(ScriptEngine::parse("autovm"), Some(ScriptEngine::AutoVm));
        assert_eq!(ScriptEngine::parse("av"), Some(ScriptEngine::Av));
        for unknown in ["", "AV", "Av", "ace-av", "auto", "vm", "autovm ", " av"] {
            assert_eq!(ScriptEngine::parse(unknown), None, "{unknown:?}");
        }
    }

    /// The default is the historical engine, and names round-trip.
    #[test]
    fn default_is_autovm_and_names_round_trip() {
        assert_eq!(ScriptEngine::default(), ScriptEngine::AutoVm);
        for engine in [ScriptEngine::AutoVm, ScriptEngine::Av] {
            assert_eq!(ScriptEngine::parse(engine.as_str()), Some(engine));
        }
    }
}
