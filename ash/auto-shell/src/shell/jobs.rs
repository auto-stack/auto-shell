use super::*;

impl Shell {
    // ── Job control ──────────────────────────────────────

    /// Public accessor for the job manager (used by builtins).
    pub fn jobs_mut(&mut self) -> &mut JobManager {
        &mut self.jobs
    }

    /// PLAN-095: return `(running, stopped)` background/suspended job counts.
    pub fn job_counts(&self) -> (usize, usize) {
        self.jobs.counts()
    }

    /// PLAN-095: reap newly-finished background jobs and return formatted
    /// notification lines (`[id]  Done    cmd` / `[id]  Exit N  cmd`).
    pub fn reap_job_notifications(&mut self) -> Vec<String> {
        let finished = self.jobs.reap_finished();
        finished
            .into_iter()
            .map(|(id, cmd, code)| {
                if code == 0 {
                    format!("[{}]  Done    {}", id, cmd)
                } else {
                    format!("[{}]  Exit {} {}", id, code, cmd)
                }
            })
            .collect()
    }

    /// Reap finished background jobs and print notifications.
    pub(super) fn reap_jobs(&mut self) {
        for note in self.reap_job_notifications() {
            eprintln!("{}", note);
        }
    }

    /// Execute a command in the background (`cmd &`).
    pub(super) fn execute_background(&mut self, input: &str) -> Result<Option<String>> {
        use crate::cmd::external;
        use crate::core::cmd::external as core_external;

        let expanded = self.expand_variables(input);

        // Plan 008 (MS2-A): security check before backgrounding an external
        // command (the `cmd &` path bypasses execute_single_command).
        let parts = core_external::parse_command(&expanded);
        if let Some(cmd_name) = parts.first() {
            let args_vec: Vec<String> = parts[1..].to_vec();
            match self.policy.check(cmd_name, &args_vec, true) {
                Ok(ash_core::security::Decision::Allow) => {}
                Ok(ash_core::security::Decision::DryRun) => {
                    eprintln!("[dry-run] would background: {}", expanded.trim());
                    return Ok(None);
                }
                Err(e) => {
                    // PLAN-081 T-01: single-line denial under agent surfaces.
                    if !self.suppress_denial_print {
                        eprintln!("Error: {}", e);
                    }
                    self.last_exit_code = 1;
                    self.last_denial = Some(format!("{e}")); // Plan 072 M2
                    return Ok(None);
                }
            }
        }

        // PLAN-084 R-48: the trailing `&` path hands the whole line to the
        // platform shell, which opens its redirects; the policy applies to
        // those targets like the other dispatch paths'.
        self.check_redirect_targets(&expanded)?;

        let proc_env = self.process_env();
        let child = external::spawn_external_background_with_env(&expanded, &self.current_dir, &proc_env)?;
        let id = self.jobs.add(expanded, child);
        eprintln!("[{}]  Running in background", id);
        Ok(None)
    }

    /// `jobs` builtin — list background/suspended jobs.
    pub(super) fn cmd_jobs(&mut self) -> Result<Option<String>> {
        Ok(Some(self.jobs.format_jobs()))
    }

    /// `fg [N]` builtin — bring job N (or the most recent) to the foreground.
    pub(super) fn cmd_fg(&mut self, job_id: Option<u32>) -> Result<Option<String>> {
        let id = job_id
            .or_else(|| self.jobs.last_job_id())
            .ok_or_else(|| miette::miette!("fg: no current job"))?;

        let mut fg = self.jobs.take_for_foreground(id)?;
        let cmd_str = fg.command.clone();
        eprintln!("[{}]  Foreground  {}", id, cmd_str);

        // Wait for it to finish or be suspended again via Ctrl+Z
        let _guard = crate::signal::CtrlCGuard::new();
        let child = fg.child;
        match crate::core::cmd::external::wait_foreground_child(
            child,
            true,
            &crate::signal::take_suspend_request,
        ) {
            Ok(crate::core::cmd::external::ForegroundOutcome::Exited(code)) => {
                self.last_exit_code = code;
                Ok(None)
            }
            Ok(crate::core::cmd::external::ForegroundOutcome::Suspended(child)) => {
                fg.child = child;
                self.jobs.reinsert_stopped_job(fg);
                eprintln!("\n[{}]  Stopped  {}", id, cmd_str);
                self.last_exit_code = 148;
                Ok(None)
            }
            Err(e) => {
                self.last_exit_code = 1;
                Err(miette::miette!("fg: wait failed: {}", e))
            }
        }
    }

    /// `bg [N]` builtin — resume a stopped job in the background.
    pub(super) fn cmd_bg(&mut self, job_id: Option<u32>) -> Result<Option<String>> {
        let id = job_id
            .or_else(|| {
                // Find most recent stopped job
                let mut last_stopped = None;
                // Access jobs directly since we can't iterate pub fields
                for (jid, job) in self.jobs.jobs_raw() {
                    if job.state == crate::job::JobState::Stopped {
                        last_stopped = Some(*jid);
                    }
                }
                last_stopped.or_else(|| self.jobs.last_job_id())
            })
            .ok_or_else(|| miette::miette!("bg: no current job"))?;

        self.jobs.resume_job(id)?;
        let job = self.jobs.get_mut(id).unwrap();
        eprintln!("[{}]  Running  {}", id, job.command);
        Ok(None)
    }

    /// `suspend [N|%N]` builtin — suspend a running background job, or show Ctrl+Z hint.
    pub(super) fn cmd_suspend(&mut self, job_id: Option<u32>) -> Result<Option<String>> {
        if let Some(id) = job_id {
            self.jobs.suspend_job(id)?;
            let cmd = self
                .jobs
                .get_mut(id)
                .map(|j| j.command.clone())
                .unwrap_or_default();
            return Ok(Some(format!("[{}]  Stopped  {}", id, cmd)));
        }
        Ok(Some(
            "Use Ctrl+Z to suspend a running foreground command, or `suspend <job_id>` for a background job.".to_string(),
        ))
    }

    /// `disown [N|%N]` builtin — detach job from shell & Windows Job Object.
    pub(super) fn cmd_disown(&mut self, job_id: Option<u32>) -> Result<Option<String>> {
        let id = job_id
            .or_else(|| self.jobs.last_job_id())
            .ok_or_else(|| miette::miette!("disown: no current job"))?;
        let cmd = self.jobs.disown(id)?;
        Ok(Some(format!("[{}]  Disowned  {}", id, cmd)))
    }

    /// `wait [N|%N]` builtin — wait for a specific job or all background jobs.
    pub(super) fn cmd_wait(&mut self, job_id: Option<u32>) -> Result<Option<String>> {
        let code = self.jobs.wait_job(job_id)?;
        self.last_exit_code = code;
        Ok(None)
    }

    /// `overlay use|hide|list` builtin — reversible environment overlays.
    pub(super) fn cmd_overlay(&mut self, parts: &[&str]) -> Result<Option<String>> {
        use ash_core::shell::overlay::OverlayManager;
        let sub = parts.get(1).copied().unwrap_or("list");
        match sub {
            "venv" => {
                let mut path_arg: Option<&str> = None;
                let mut custom_name: Option<String> = None;
                let mut i = 2;
                while i < parts.len() {
                    if parts[i] == "--as" {
                        let n = parts
                            .get(i + 1)
                            .ok_or_else(|| miette::miette!("overlay venv: --as requires a name"))?;
                        custom_name = Some((*n).to_string());
                        i += 2;
                        continue;
                    } else if path_arg.is_none() {
                        path_arg = Some(parts[i]);
                    }
                    i += 1;
                }
                let raw_path = match path_arg {
                    Some(p) => p.to_string(),
                    None => {
                        if self.current_dir.join(".venv").is_dir() {
                            ".venv".to_string()
                        } else if self.current_dir.join("venv").is_dir() {
                            "venv".to_string()
                        } else {
                            miette::bail!("overlay venv: no .venv or venv directory found (pass explicit path)");
                        }
                    }
                };
                let resolved = self.resolve_path(&raw_path, false)?;
                let name = custom_name.unwrap_or_else(|| "venv".to_string());
                let spec = crate::shell::ecosystem::build_venv_overlay_spec(&resolved, &name)?;
                self.overlays
                    .use_overlay(name.clone(), spec, &mut self.vars, &mut self.aliases)?;
                Ok(Some(format!("overlay '{}' active", name)))
            }
            "conda" => {
                let target = parts
                    .get(2)
                    .copied()
                    .ok_or_else(|| miette::miette!("overlay conda: missing environment name or prefix path"))?;
                let mut custom_name: Option<String> = None;
                let mut i = 3;
                while i < parts.len() {
                    if parts[i] == "--as" {
                        let n = parts
                            .get(i + 1)
                            .ok_or_else(|| miette::miette!("overlay conda: --as requires a name"))?;
                        custom_name = Some((*n).to_string());
                        i += 2;
                        continue;
                    }
                    i += 1;
                }
                let env_conda = self.get_env_var("CONDA_PREFIX");
                let home = dirs::home_dir();
                let raw_prefix = if target.contains('/')
                    || target.contains('\\')
                    || self.current_dir.join(target).is_dir()
                {
                    self.resolve_path(target, false)?
                } else {
                    let found = crate::shell::ecosystem::resolve_conda_prefix(
                        target,
                        home.as_deref(),
                        env_conda.as_deref(),
                    )
                    .ok_or_else(|| miette::miette!("overlay conda: environment '{target}' not found"))?;
                    // Enforce --sandbox / path policy on resolved conda prefix too.
                    self.resolve_path(&found.to_string_lossy(), false)?
                };
                let env_name = std::path::Path::new(target)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .or_else(|| raw_prefix.file_name().and_then(|n| n.to_str()))
                    .unwrap_or(target);
                let name = custom_name.unwrap_or_else(|| "conda".to_string());
                let spec = crate::shell::ecosystem::build_conda_overlay_spec(&raw_prefix, env_name, &name)?;
                self.overlays
                    .use_overlay(name.clone(), spec, &mut self.vars, &mut self.aliases)?;
                Ok(Some(format!("overlay '{}' active", name)))
            }
            "use" => {
                let target = parts
                    .get(2)
                    .copied()
                    .ok_or_else(|| miette::miette!("overlay use: missing file path or --inline"))?;
                if target == "--inline" {
                    let name = parts
                        .get(3)
                        .copied()
                        .ok_or_else(|| miette::miette!("overlay use --inline: missing <name>"))?
                        .to_string();
                    let body = parts[4..].join("\n");
                    let spec = OverlayManager::parse_overlay_text(&body);
                    self.overlays
                        .use_overlay(name, spec, &mut self.vars, &mut self.aliases)?;
                    return Ok(None);
                }
                let mut custom_name: Option<String> = None;
                let mut i = 3;
                while i < parts.len() {
                    if parts[i] == "--as" {
                        if let Some(n) = parts.get(i + 1) {
                            custom_name = Some((*n).to_string());
                            i += 2;
                            continue;
                        }
                    }
                    i += 1;
                }
                let path = self.resolve_path(target, false)?;
                let content = std::fs::read_to_string(&path)
                    .map_err(|e| miette::miette!("overlay use: {}: {}", target, e))?;
                let spec = OverlayManager::parse_overlay_text(&content);
                let name = custom_name.unwrap_or_else(|| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or(target)
                        .to_string()
                });
                self.overlays
                    .use_overlay(name, spec, &mut self.vars, &mut self.aliases)?;
                Ok(None)
            }
            "hide" => {
                let name = parts.get(2).copied();
                let hidden =
                    self.overlays
                        .hide_overlay(name, &mut self.vars, &mut self.aliases)?;
                Ok(Some(format!("overlay '{}' hidden", hidden)))
            }
            "list" => {
                let list = self.overlays.list();
                if list.is_empty() {
                    return Ok(Some("No active overlays.\n".to_string()));
                }
                let mut out = String::from("NAME      ACTIVE  ENV  ALIASES\n");
                for info in list {
                    out.push_str(&format!(
                        "{:<8}  {:<6}  {:<3}  {}\n",
                        info.name, info.active, info.env_count, info.alias_count
                    ));
                }
                Ok(Some(out))
            }
            other => miette::bail!("overlay: unknown subcommand `{other}` (use|hide|list)"),
        }
    }

    /// `env-conv list|add|remove|get` builtin — manage `ENV_CONVERSIONS`.
    pub(super) fn cmd_env_conv(&mut self, parts: &[&str]) -> Result<Option<String>> {
        let sub = parts.get(1).copied().unwrap_or("list");
        match sub {
            "list" => {
                let items = self.vars.list_env_conversions();
                let mut out = String::from("KEY       SEP\n");
                for (k, sep) in items {
                    out.push_str(&format!("{:<8}  {:?}\n", k, sep));
                }
                Ok(Some(out))
            }
            "add" => {
                let key = parts
                    .get(2)
                    .ok_or_else(|| miette::miette!("env-conv add: missing <KEY>"))?;
                let sep = parts
                    .get(3)
                    .ok_or_else(|| miette::miette!("env-conv add: missing <SEP>"))?;
                self.vars
                    .set_env_conversion((*key).to_string(), (*sep).to_string());
                Ok(None)
            }
            "remove" => {
                let key = parts
                    .get(2)
                    .ok_or_else(|| miette::miette!("env-conv remove: missing <KEY>"))?;
                self.vars.remove_env_conversion(key);
                Ok(None)
            }
            "get" => {
                let key = parts
                    .get(2)
                    .ok_or_else(|| miette::miette!("env-conv get: missing <KEY>"))?;
                let val = self.vars.get_env_structured(key);
                Ok(Some(val.to_string()))
            }
            other => miette::bail!("env-conv: unknown subcommand `{other}`"),
        }
    }

    pub fn vars(&self) -> &ShellVars {
        &self.vars
    }

    pub fn vars_mut(&mut self) -> &mut ShellVars {
        &mut self.vars
    }
}

pub(super) fn parse_job_id_arg(arg: Option<&str>) -> Option<u32> {
    arg.and_then(|s| s.strip_prefix('%').unwrap_or(s).parse::<u32>().ok())
}
