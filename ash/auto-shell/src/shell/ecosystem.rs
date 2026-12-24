//! Ecosystem bridges for PLAN-105 (Stage 3 of Design 043).
//!
//! Provides:
//! - Reversible Python `venv` and `conda` overlays (`overlay venv`, `overlay conda`).
//! - `zoxide` integration (`bridge enable zoxide`, `z`, `zi`).
//! - `direnv` integration (`bridge enable direnv`) using pure JSON parsing via
//!   `serde_json` (never shell `eval`).
//! - `bridge status|enable|disable` management builtin.

use super::*;
use ash_core::shell::overlay::OverlaySpec;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BRIDGE_TIMEOUT: Duration = Duration::from_secs(2);

/// Validate overlay name used in generated `deactivate` alias to block
/// command injection and quoting ambiguities.
pub(crate) fn validate_overlay_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid {
        miette::bail!(
            "overlay: invalid name '{name}' (allowed: ASCII letters, digits, '_', '-', '.')"
        );
    }
    Ok(())
}

/// Build a reversible `OverlaySpec` for a Python virtualenv directory.
pub(crate) fn build_venv_overlay_spec(
    venv_root: &Path,
    overlay_name: &str,
) -> Result<OverlaySpec> {
    validate_overlay_name(overlay_name)?;
    let canonical = venv_root
        .canonicalize()
        .map_err(|e| miette::miette!("overlay venv: {}: {}", venv_root.display(), e))?;
    let bin_dir = if cfg!(windows) {
        canonical.join("Scripts")
    } else {
        canonical.join("bin")
    };
    let pyvenv_cfg = canonical.join("pyvenv.cfg");
    if !bin_dir.is_dir() && !pyvenv_cfg.is_file() {
        miette::bail!(
            "overlay venv: '{}' does not look like a Python virtualenv (missing {} and pyvenv.cfg)",
            canonical.display(),
            bin_dir.display()
        );
    }

    let prompt = read_pyvenv_prompt(&pyvenv_cfg)
        .or_else(|| {
            canonical
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "venv".to_string());

    let venv_str = strip_windows_verbatim(canonical.to_string_lossy().as_ref());
    let bin_str = strip_windows_verbatim(bin_dir.to_string_lossy().as_ref());

    Ok(OverlaySpec {
        env_set: vec![
            ("VIRTUAL_ENV".to_string(), venv_str),
            ("VIRTUAL_ENV_PROMPT".to_string(), format!("({prompt}) ")),
        ],
        env_unset: vec!["PYTHONHOME".to_string()],
        path_prepend: if bin_dir.is_dir() {
            vec![bin_str]
        } else {
            Vec::new()
        },
        aliases: vec![(
            "deactivate".to_string(),
            format!("overlay hide {overlay_name}"),
        )],
    })
}

fn read_pyvenv_prompt(cfg_path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(cfg_path).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim().eq_ignore_ascii_case("prompt") {
                let val = v.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

/// Resolve a conda environment name or explicit prefix path.
pub(crate) fn resolve_conda_prefix(
    name_or_path: &str,
    home: Option<&Path>,
    env_conda_prefix: Option<&str>,
) -> Option<PathBuf> {
    let as_path = Path::new(name_or_path);
    if looks_like_conda_prefix(as_path) {
        return Some(as_path.to_path_buf());
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(cp) = env_conda_prefix {
        let p = PathBuf::from(cp);
        // If CONDA_PREFIX is `<base>/envs/<name>`, parent().parent() is `<base>`.
        if p.parent().and_then(|d| d.file_name()).and_then(|n| n.to_str()) == Some("envs") {
            if let Some(base) = p.parent().and_then(|d| d.parent()) {
                roots.push(base.to_path_buf());
            }
        } else {
            roots.push(p);
        }
    }
    if let Some(h) = home {
        for sub in ["miniconda3", "anaconda3", "miniforge3", "mambaforge"] {
            roots.push(h.join(sub));
        }
    }

    for root in roots {
        let candidate = if name_or_path == "base" {
            root
        } else {
            root.join("envs").join(name_or_path)
        };
        if looks_like_conda_prefix(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn looks_like_conda_prefix(path: &Path) -> bool {
    path.is_dir()
        && (path.join("conda-meta").is_dir()
            || path.join("bin").is_dir()
            || path.join("Scripts").is_dir())
}

/// Build a reversible `OverlaySpec` for a resolved conda environment prefix.
pub(crate) fn build_conda_overlay_spec(
    prefix: &Path,
    env_name: &str,
    overlay_name: &str,
) -> Result<OverlaySpec> {
    validate_overlay_name(overlay_name)?;
    let canonical = prefix
        .canonicalize()
        .map_err(|e| miette::miette!("overlay conda: {}: {}", prefix.display(), e))?;
    if !looks_like_conda_prefix(&canonical) {
        miette::bail!(
            "overlay conda: '{}' does not look like a conda environment prefix",
            canonical.display()
        );
    }

    let prefix_str = strip_windows_verbatim(canonical.to_string_lossy().as_ref());
    let mut path_prepend = Vec::new();
    if cfg!(windows) {
        for candidate in [
            canonical.clone(),
            canonical.join("Scripts"),
            canonical.join("Library").join("bin"),
        ] {
            if candidate.is_dir() {
                path_prepend.push(strip_windows_verbatim(candidate.to_string_lossy().as_ref()));
            }
        }
    } else {
        let bin = canonical.join("bin");
        if bin.is_dir() {
            path_prepend.push(bin.to_string_lossy().into_owned());
        }
    }

    Ok(OverlaySpec {
        env_set: vec![
            ("CONDA_PREFIX".to_string(), prefix_str),
            ("CONDA_DEFAULT_ENV".to_string(), env_name.to_string()),
            ("CONDA_PROMPT_MODIFIER".to_string(), format!("({env_name}) ")),
        ],
        env_unset: Vec::new(),
        path_prepend,
        aliases: vec![(
            "deactivate".to_string(),
            format!("overlay hide {overlay_name}"),
        )],
    })
}

/// Strip Windows `\\?\` verbatim disk prefix for clean env vars / PATH entries.
fn strip_windows_verbatim(s: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    s.to_string()
}

/// Apply `direnv export json` output directly into `ShellVars` without shell `eval`.
///
/// String values call `set_env`, JSON `null` values call `unset_env`, and all
/// other value types are ignored safely.
pub(crate) fn apply_direnv_json(json_str: &str, vars: &mut ShellVars) -> Result<usize> {
    let trimmed = json_str.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(trimmed)
        .map_err(|e| miette::miette!("direnv: invalid JSON output: {e}"))?;
    let mut changed = 0usize;
    for (key, val) in map {
        if key.is_empty() {
            continue;
        }
        match val {
            serde_json::Value::String(s) => {
                vars.set_env(key, s);
                changed += 1;
            }
            serde_json::Value::Null => {
                vars.unset_env(&key);
                changed += 1;
            }
            _ => {}
        }
    }
    Ok(changed)
}

/// Run a command with `stdin(null)`, piped stdout, ignored stderr, and a hard timeout.
/// Returns `Ok(Some(stdout))` on exit 0, `Ok(None)` on non-zero or timeout.
fn run_command_with_timeout(cmd: &mut Command, timeout: Duration) -> Result<Option<String>> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(ash_core::cmd::external::not_started)?;
    let stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader.join().unwrap_or_default();
                if status.success() {
                    return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
                } else {
                    return Ok(None);
                }
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Ok(None);
            }
        }
    }
}

impl Shell {
    /// Active virtual environment or conda badge name from session env vars.
    pub fn active_venv_name(&self) -> Option<String> {
        if let Some(prompt) = self.get_env_var("VIRTUAL_ENV_PROMPT") {
            let clean = prompt.trim().trim_start_matches('(').trim_end_matches(')');
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
        if let Some(venv) = self.get_env_var("VIRTUAL_ENV") {
            if let Some(name) = Path::new(&venv).file_name().and_then(|n| n.to_str()) {
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
        if let Some(conda) = self.get_env_var("CONDA_DEFAULT_ENV") {
            let trimmed = conda.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        None
    }

    /// Enable a built-in ecosystem bridge (`zoxide` or `direnv`).
    pub fn enable_bridge(&mut self, name: &str) -> Result<()> {
        match name {
            "zoxide" => {
                self.register_bridge_hook("chdir", "zoxide");
                Ok(())
            }
            "direnv" => {
                self.register_bridge_hook("chdir", "direnv");
                self.fire_direnv_sync();
                Ok(())
            }
            other => miette::bail!("bridge: unknown bridge `{other}` (expected zoxide|direnv)"),
        }
    }

    /// Disable a built-in ecosystem bridge.
    pub fn disable_bridge(&mut self, name: &str) -> bool {
        let mut removed = false;
        for event in ["chdir", "preexec", "precmd"] {
            if let Some(list) = self.hooks.get_mut(event) {
                let before = list.len();
                list.retain(|l| !matches!(l, HookListener::BuiltinBridge(b) if b == name));
                if list.len() != before {
                    removed = true;
                }
                if list.is_empty() {
                    self.hooks.remove(event);
                }
            }
        }
        removed
    }

    fn is_bridge_enabled(&self, name: &str) -> bool {
        self.hooks.values().any(|list| {
            list.iter()
                .any(|l| matches!(l, HookListener::BuiltinBridge(b) if b == name))
        })
    }

    /// Dispatch a built-in ecosystem bridge hook event.
    pub(super) fn fire_bridge_hook(&mut self, name: &str, event: &str, args: &[&str]) {
        if event != "chdir" {
            return;
        }
        match name {
            "zoxide" => {
                if let Some(&new_dir) = args.get(1) {
                    self.fire_zoxide_add(new_dir);
                }
            }
            "direnv" => self.fire_direnv_sync(),
            _ => {}
        }
    }

    fn fire_zoxide_add(&self, new_dir: &str) {
        let args = vec!["add".to_string(), "--".to_string(), new_dir.to_string()];
        if !matches!(
            self.policy.check("zoxide", &args, true),
            Ok(ash_core::security::Decision::Allow)
        ) {
            return;
        }
        let mut cmd = ash_core::cmd::external::build_direct_command(
            "zoxide",
            &args,
            &self.current_dir,
            &self.process_env(),
        );
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        std::thread::spawn(move || {
            if let Ok(mut child) = cmd.spawn() {
                let _ = child.wait();
            }
        });
    }

    fn fire_direnv_sync(&mut self) {
        let args = vec!["export".to_string(), "json".to_string()];
        if !matches!(
            self.policy.check("direnv", &args, true),
            Ok(ash_core::security::Decision::Allow)
        ) {
            return;
        }
        let mut cmd = ash_core::cmd::external::build_direct_command(
            "direnv",
            &args,
            &self.current_dir,
            &self.process_env(),
        );
        if let Ok(Some(json_out)) = run_command_with_timeout(&mut cmd, BRIDGE_TIMEOUT) {
            if let Err(e) = apply_direnv_json(&json_out, &mut self.vars) {
                eprintln!("bridge direnv: {e}");
            }
        }
    }

    /// `bridge status | enable <zoxide|direnv> | disable <zoxide|direnv>`
    pub(super) fn cmd_bridge(&mut self, args: &[&str]) -> Result<Option<String>> {
        let sub = args.first().copied().unwrap_or("status");
        match sub {
            "status" => {
                let path_var = self.get_env_var("PATH");
                let pathext_var = self.get_env_var("PATHEXT");
                let mut out = String::from("BRIDGE    ENABLED  BINARY\n");
                for name in ["zoxide", "direnv"] {
                    let enabled = self.is_bridge_enabled(name);
                    let found = !crate::cmd::commands::which::find_in_path_with_env(
                        name,
                        path_var.as_deref(),
                        pathext_var.as_deref(),
                    )
                    .is_empty();
                    out.push_str(&format!(
                        "{:<8}  {:<7}  {}\n",
                        name,
                        if enabled { "yes" } else { "no" },
                        if found { "found" } else { "missing" }
                    ));
                }
                let starship_found = !crate::cmd::commands::which::find_in_path_with_env(
                    "starship",
                    path_var.as_deref(),
                    pathext_var.as_deref(),
                )
                .is_empty();
                out.push_str(&format!(
                    "{:<8}  {:<7}  {}\n",
                    "starship",
                    "prompt",
                    if starship_found { "found" } else { "missing" }
                ));
                Ok(Some(out))
            }
            "enable" => {
                let target = args
                    .get(1)
                    .copied()
                    .ok_or_else(|| miette::miette!("bridge enable: missing name (zoxide|direnv)"))?;
                self.enable_bridge(target)?;
                Ok(Some(format!("bridge: enabled {target}")))
            }
            "disable" => {
                let target = args
                    .get(1)
                    .copied()
                    .ok_or_else(|| miette::miette!("bridge disable: missing name (zoxide|direnv)"))?;
                if self.disable_bridge(target) {
                    Ok(Some(format!("bridge: disabled {target}")))
                } else {
                    Ok(Some(format!("bridge: {target} was not enabled")))
                }
            }
            other => miette::bail!("bridge: unknown subcommand `{other}` (status|enable|disable)"),
        }
    }

    /// `z [query...]` / `zi [query...]` — zoxide directory jump builtin.
    pub(super) fn cmd_z(&mut self, args: &[String], interactive: bool) -> Result<Option<String>> {
        if !interactive {
            if args.is_empty() {
                self.cd("~")?;
                return Ok(None);
            }
            if args.len() == 1 && args[0] == "-" {
                self.cd("-")?;
                return Ok(None);
            }
        }

        let mut z_args = vec!["query".to_string()];
        if interactive {
            z_args.push("-i".to_string());
        } else {
            z_args.push("--exclude".to_string());
            z_args.push(self.current_dir.to_string_lossy().into_owned());
        }
        z_args.push("--".to_string());
        z_args.extend(args.iter().cloned());

        let audit_line = format!("zoxide {}", z_args.join(" "));
        if !self.check_policy_and_audit(&audit_line, "zoxide", &z_args, true) {
            return Ok(None);
        }

        let mut cmd = ash_core::cmd::external::build_direct_command(
            "zoxide",
            &z_args,
            &self.current_dir,
            &self.process_env(),
        );
        let selected = if interactive {
            cmd.stdin(Stdio::inherit())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());
            let output = cmd.output().map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    miette::miette!("zi: 'zoxide' not found on PATH")
                } else {
                    miette::miette!("zi: {e}")
                }
            })?;
            if !output.status.success() {
                self.last_exit_code = output.status.code().unwrap_or(1);
                return Ok(None);
            }
            Some(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            run_command_with_timeout(&mut cmd, BRIDGE_TIMEOUT).map_err(|e| {
                if e.to_string().contains("not found") || e.to_string().contains("cannot find") {
                    miette::miette!("z: 'zoxide' not found on PATH")
                } else {
                    e
                }
            })?
        };

        let Some(target) = selected.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
            self.last_exit_code = 1;
            miette::bail!("z: no matching directory found");
        };
        self.cd(&target)?;
        Ok(None)
    }
}
