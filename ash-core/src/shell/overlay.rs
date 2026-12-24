//! Reversible environment overlays (`overlay use / hide / list`, PLAN-092 T-02).
//!
//! Snapshots the exact pre-overlay state of every touched environment variable,
//! PATH, and alias so `overlay hide` restores the session cleanly.

use super::vars::ShellVars;
use miette::Result;
use std::collections::HashMap;

/// Parsed overlay definition from an overlay file or inline directives.
#[derive(Debug, Clone, Default)]
pub struct OverlaySpec {
    pub env_set: Vec<(String, String)>,
    pub env_unset: Vec<String>,
    pub path_prepend: Vec<String>,
    pub aliases: Vec<(String, String)>,
}

/// Summary info for `overlay list`.
#[derive(Debug, Clone)]
pub struct OverlayInfo {
    pub name: String,
    pub active: bool,
    pub env_count: usize,
    pub alias_count: usize,
}

#[derive(Debug, Clone)]
struct OverlayState {
    name: String,
    active: bool,
    env_prev: HashMap<String, Option<String>>,
    env_applied: HashMap<String, String>,
    aliases_added: Vec<(String, Option<String>)>,
}

/// Manages active and inactive environment overlays.
#[derive(Debug, Clone, Default)]
pub struct OverlayManager {
    overlays: Vec<OverlayState>,
}

impl OverlayManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse overlay directives (`export K=V`, `K=V`, `path prepend <dir>`, `alias k=v`).
    pub fn parse_overlay_text(content: &str) -> OverlaySpec {
        let mut spec = OverlaySpec::default();
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("alias ") {
                if let Some((k, v)) = split_kv(rest) {
                    spec.aliases.push((k, v));
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("path prepend ") {
                let dir = strip_quotes(rest.trim());
                if !dir.is_empty() {
                    spec.path_prepend.push(dir);
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("unset ") {
                let key = rest.trim();
                if !key.is_empty() {
                    spec.env_unset.push(key.to_string());
                }
                continue;
            }
            let kv_line = line.strip_prefix("export ").unwrap_or(line);
            if let Some((k, v)) = split_kv(kv_line) {
                if k == "PATH_PREPEND" {
                    spec.path_prepend.push(v);
                } else {
                    spec.env_set.push((k, v));
                }
            }
        }
        spec
    }

    /// Activate an overlay, recording exact pre-overlay state for rollback.
    pub fn use_overlay(
        &mut self,
        name: String,
        spec: OverlaySpec,
        vars: &mut ShellVars,
        aliases: &mut HashMap<String, String>,
    ) -> Result<()> {
        // If already active under the same name, hide first so rollback stays clean.
        if self.overlays.iter().any(|o| o.name == name && o.active) {
            let _ = self.hide_overlay(Some(&name), vars, aliases);
        }
        self.overlays.retain(|o| o.name != name);

        let mut env_prev: HashMap<String, Option<String>> = HashMap::new();
        let mut env_applied: HashMap<String, String> = HashMap::new();

        for (k, v) in &spec.env_set {
            if !env_prev.contains_key(k) {
                env_prev.insert(k.clone(), vars.get_env(k));
            }
            vars.set_env(k.clone(), v.clone());
            env_applied.insert(k.clone(), v.clone());
        }

        for k in &spec.env_unset {
            if !env_prev.contains_key(k) {
                env_prev.insert(k.clone(), vars.get_env(k));
            }
            vars.unset_env(k);
        }

        if !spec.path_prepend.is_empty() {
            if !env_prev.contains_key("PATH") {
                env_prev.insert("PATH".to_string(), vars.get_env("PATH"));
            }
            for dir in spec.path_prepend.iter().rev() {
                vars.path_prepend(dir);
            }
            if let Some(p) = vars.get_env("PATH") {
                env_applied.insert("PATH".to_string(), p);
            }
        }

        let mut aliases_added = Vec::with_capacity(spec.aliases.len());
        for (alias_name, target) in &spec.aliases {
            let prev = aliases.insert(alias_name.clone(), target.clone());
            aliases_added.push((alias_name.clone(), prev));
        }

        self.overlays.push(OverlayState {
            name,
            active: true,
            env_prev,
            env_applied,
            aliases_added,
        });
        Ok(())
    }

    /// Hide the named active overlay (or the most recently activated one if `None`),
    /// restoring all previous env vars, PATH, and aliases.
    pub fn hide_overlay(
        &mut self,
        name: Option<&str>,
        vars: &mut ShellVars,
        aliases: &mut HashMap<String, String>,
    ) -> Result<String> {
        let idx = match name {
            Some(target) => self
                .overlays
                .iter()
                .rposition(|o| o.name == target && o.active)
                .ok_or_else(|| miette::miette!("overlay: active overlay `{target}` not found"))?,
            None => self
                .overlays
                .iter()
                .rposition(|o| o.active)
                .ok_or_else(|| miette::miette!("overlay: no active overlay to hide"))?,
        };

        let mut state = self.overlays.remove(idx);
        state.active = false;

        for (k, prev) in state.env_prev {
            match prev {
                Some(v) => vars.set_env(k, v),
                None => vars.unset_env(&k),
            }
        }

        for (alias_name, prev_target) in state.aliases_added.into_iter().rev() {
            match prev_target {
                Some(prev) => {
                    aliases.insert(alias_name, prev);
                }
                None => {
                    aliases.remove(&alias_name);
                }
            }
        }

        Ok(state.name)
    }

    /// List overlays in activation order.
    pub fn list(&self) -> Vec<OverlayInfo> {
        self.overlays
            .iter()
            .map(|o| OverlayInfo {
                name: o.name.clone(),
                active: o.active,
                env_count: o.env_applied.len(),
                alias_count: o.aliases_added.len(),
            })
            .collect()
    }
}

fn split_kv(s: &str) -> Option<(String, String)> {
    let eq = s.find('=')?;
    let key = s[..eq].trim().to_string();
    if key.is_empty() {
        return None;
    }
    let val = strip_quotes(s[eq + 1..].trim());
    Some((key, val))
}

fn strip_quotes(s: &str) -> String {
    if ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
        && s.len() >= 2
    {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_unset_restores_previous_value() {
        let mut mgr = OverlayManager::new();
        let mut vars = ShellVars::new();
        let mut aliases = HashMap::new();
        vars.set_env("PYTHONHOME".into(), "/custom/python".into());

        let spec = OverlayManager::parse_overlay_text(
            "export VIRTUAL_ENV=/tmp/venv\nunset PYTHONHOME\nalias deactivate=\"overlay hide venv\"",
        );
        assert_eq!(spec.env_unset, vec!["PYTHONHOME"]);
        mgr.use_overlay("venv".into(), spec, &mut vars, &mut aliases)
            .unwrap();
        assert_eq!(vars.get_env("VIRTUAL_ENV").as_deref(), Some("/tmp/venv"));
        assert!(vars.get_env("PYTHONHOME").is_none());
        assert_eq!(
            aliases.get("deactivate").map(String::as_str),
            Some("overlay hide venv")
        );

        mgr.hide_overlay(Some("venv"), &mut vars, &mut aliases)
            .unwrap();
        assert_eq!(vars.get_env("PYTHONHOME").as_deref(), Some("/custom/python"));
        assert!(!aliases.contains_key("deactivate"));
    }
}
