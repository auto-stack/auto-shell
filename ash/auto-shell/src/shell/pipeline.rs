use super::*;

impl Shell {
    pub(super) fn execute_chain_stages(
        &mut self,
        groups: &[(Vec<ash_core::parser::pipeline::PipeStage>, Option<ChainOp>)],
    ) -> Result<Option<String>> {
        let mut last_success = true;
        let mut final_output: Option<String> = None;
        let mut prev_op: Option<ChainOp> = None;
        let mut last_err: Option<miette::Report> = None;

        for (pipe_stages, next_op) in groups {
            let skip = match prev_op {
                Some(ChainOp::And) if !last_success => true,
                Some(ChainOp::Or) if last_success => true,
                _ => false,
            };
            if skip {
                prev_op = next_op.clone();
                continue;
            }
            if prev_op == Some(ChainOp::Seq) {
                last_err = None;
            }

            self.last_exit_code = 0;
            let res = if pipe_stages.len() == 1 {
                self.execute_simple_command(&pipe_stages[0].command)
            } else {
                self.execute_pipeline_stages_with_auto(pipe_stages)
            };
            match res {
                Ok(output) => {
                    if self.last_denial.is_some() {
                        return Ok(None);
                    }
                    if let Some(ref s) = output {
                        print_command_output(s);
                    }
                    final_output = output;
                    last_success = self.last_exit_code == 0;
                    if last_success {
                        last_err = None;
                    }
                }
                Err(e) => {
                    let is_security = e.chain().any(|c| {
                        c.downcast_ref::<ash_core::security::DeniedReason>()
                            .is_some()
                    });
                    if is_security {
                        return Err(e);
                    }
                    last_success = false;
                    if self.last_exit_code == 0 {
                        self.last_exit_code = 1;
                    }
                    last_err = Some(e);
                }
            }
            prev_op = next_op.clone();
        }

        if let Some(err) = last_err {
            return Err(err);
        }

        if self.bash_compat {
            Ok(final_output)
        } else {
            Ok(None)
        }
    }

    pub(super) fn execute_pipeline_stages_with_auto(
        &mut self,
        stages: &[ash_core::parser::pipeline::PipeStage],
    ) -> Result<Option<String>> {
        let out = self
            .execute_pipeline_stages_to_atom(stages)?
            .map(|p| self.format_output(p));
        self.resolve_pipestatus();
        Ok(out)
    }

    pub(super) fn resolve_pipestatus(&mut self) {
        if self.pending_pipe_statuses.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_pipe_statuses);
        let mut codes = Vec::with_capacity(pending.len());
        for (handle_opt, fallback) in pending {
            if let Some(handle) = handle_opt {
                let mut code = None;
                for _ in 0..40 {
                    if let Ok(guard) = handle.lock() {
                        if let Some(status) = guard.as_ref() {
                            code = Some(status.code().unwrap_or(1));
                            break;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                codes.push(code.unwrap_or(fallback));
            } else {
                codes.push(fallback);
            }
        }
        if !codes.is_empty() {
            self.last_exit_code = *codes.last().unwrap_or(&0);
            self.last_pipestatus = codes;
        }
    }

    /// PLAN-082: the pipeline core of [`execute_pipeline_with_auto`], returning
    /// the final-stage [`AtomPipeline`] instead of formatted text.
    pub(super) fn execute_pipeline_to_atom(
        &mut self,
        commands: &[String],
    ) -> Result<Option<AtomPipeline>> {
        let stages: Vec<ash_core::parser::pipeline::PipeStage> = commands
            .iter()
            .map(|c| ash_core::parser::pipeline::PipeStage {
                command: c.clone(),
                out_stream: ash_core::parser::pipeline::PipeKind::Stdout,
            })
            .collect();
        self.execute_pipeline_stages_to_atom(&stages)
    }

    pub(super) fn execute_pipeline_stages_to_atom(
        &mut self,
        stages: &[ash_core::parser::pipeline::PipeStage],
    ) -> Result<Option<AtomPipeline>> {
        self.execute_pipeline_stages_with_input(stages, None)
    }

    pub(super) fn execute_pipeline_stages_with_input(
        &mut self,
        stages: &[ash_core::parser::pipeline::PipeStage],
        initial_input: Option<AtomPipeline>,
    ) -> Result<Option<AtomPipeline>> {
        use crate::cmd::{auto, builtin, external};
        use crate::parser::quote::parse_args_with_meta;
        use ash_core::cmd::external::StreamCapture;
        use ash_core::parser::pipeline::PipeKind;

        if stages.is_empty() {
            return Ok(initial_input);
        }

        let proc_env = self.process_env();
        self.pending_pipe_statuses.clear();

        // Start with initial_input (or empty)
        let mut input_pipeline: Option<AtomPipeline> = initial_input;
        // Plan 031 M2.2: accumulate consecutive DSL stages and run them as a
        // single lazy pipeline (`build_lazy`) instead of one eager `apply` per
        // stage. Flushed when a non-DSL stage appears or the pipeline ends.
        let mut pending_dsl_ops: Vec<ash_core::pipeline::operators::PipelineOp> = Vec::new();

        // Flush accumulated DSL stages through the lazy pipeline, writing the
        // resulting Value back into `input_pipeline` as a structured Atom.
        //
        // Plan 031 M3: when the source is an ExternalStream (output from an
        // external command), build a streaming lazy pipeline via
        // `build_lazy_from_iter` instead of first buffering the entire output
        // into memory via `into_dsl_input`. Streaming operators (Filter, Take,
        // Select) can then short-circuit without reading the full stream.
        // Pipeline-breaking operators (SortBy, aggregate) still drain the
        // stream internally and produce equivalent results.
        macro_rules! flush_dsl_ops {
            () => {{
                if !pending_dsl_ops.is_empty() {
                    let ops = std::mem::take(&mut pending_dsl_ops);
                    let pipeline = input_pipeline.take();

                    let is_external_stream =
                        matches!(&pipeline, Some(AtomPipeline::ExternalStream(_)));

                    let result_val = if is_external_stream {
                        // Streaming path: wrap ExternalStream::lines() as a
                        // StreamSource — rows are pulled on demand, not
                        // buffered upfront.
                        let es = match pipeline.unwrap() {
                            AtomPipeline::ExternalStream(es) => es,
                            _ => unreachable!(),
                        };
                        let iter = es
                            .lines()
                            .filter_map(|r| r.ok())
                            .map(|line| auto_val::Value::str(&line));
                        ash_core::pipeline::lazy::build_lazy_from_iter(&ops, iter).collect()
                    } else {
                        // Materialized path: existing behaviour for Atom,
                        // Stream, Text, Empty, and None sources.
                        let source = match pipeline {
                            Some(p) => p.into_dsl_input(),
                            None => auto_val::Value::Array(auto_val::Array::new()),
                        };
                        ash_core::pipeline::lazy::build_lazy(&ops, source).collect()
                    };

                    input_pipeline = Some(ash_core::pipeline::AtomPipeline::from_atom(
                        ash_core::pipeline::Atom::new(
                            result_val,
                            ash_core::pipeline::AtomType::Table,
                        ),
                    ));
                }
            }};
        }

        for (i, stage) in stages.iter().enumerate() {
            let raw_cmd = &stage.command;
            let mut out_stream = stage.out_stream;
            let is_last = i == stages.len() - 1;

            // PLAN-103: parse per-stage redirections (`< in`, `2> err`, `2>&1`, `> out`)
            // on multi-stage pipelines. Single-stage `shell_query` calls intentionally
            // preserve PLAN-084 R-44/R-54/R-83 raw-line `platform-line` checks.
            // Skip predicate stages (`where`/`filter`) whose `<`, `>`, `<=`, `>=`
            // tokens are comparison operators rather than shell redirections.
            let first_word = raw_cmd.split_whitespace().next().unwrap_or("");
            let is_predicate_stage = matches!(first_word, "where" | "filter");
            let (clean_stage, stage_redir) = if stages.len() > 1 && !is_predicate_stage {
                parse_redirect(raw_cmd)
            } else {
                (raw_cmd.clone(), None)
            };
            let cmd = if stage_redir.is_some() {
                clean_stage.as_str()
            } else {
                raw_cmd.as_str()
            };

            // Parse command into tokens with quote metadata
            let tokens = parse_args_with_meta(cmd);
            if tokens.is_empty() {
                continue;
            }
            let head_quoted = tokens[0].quoted;
            let parts: Vec<String> = tokens.into_iter().map(|t| t.value).collect();

            // Plan 320: structured-pipeline DSL stage (filter/sort/select/...)?
            if let Some(op) = ash_core::parser::pipe_stages::parse_pipe_stage(cmd) {
                // Accumulate the DSL op; it runs lazily when the chain flushes.
                self.pending_pipe_statuses.push((None, 0));
                pending_dsl_ops.push(op);
                if is_last {
                    flush_dsl_ops!();
                    if let Some(ref redir) = stage_redir {
                        if redir.stdout.is_some() {
                            if let Some(out) = input_pipeline.take() {
                                let formatted = self.format_output(out);
                                self.apply_output_redirect(&formatted, redir)?;
                            }
                            self.resolve_pipestatus();
                            return Ok(None);
                        }
                    }
                    self.resolve_pipestatus();
                    return Ok(input_pipeline);
                }
                continue;
            }

            // A non-DSL stage: flush any accumulated DSL chain through the lazy
            // pipeline before dispatching this command.
            flush_dsl_ops!();

            // PLAN-103: validate redirect PATHS upfront (no file open/read yet)
            // so --sandbox/--read-only/--writable fail closed, and --no-exec/--deny/
            // DryRun/platform-line never trigger pre-denial disk side effects.
            let mut resolved_stdin: Option<PathBuf> = None;
            let mut resolved_stderr: Option<(PathBuf, bool)> = None;
            if let Some(ref redir) = stage_redir {
                if let Some(ref out_path) = redir.stdout {
                    let _ = self.resolve_path(out_path, true)?;
                }
                if let Some(ref in_path) = redir.stdin {
                    if input_pipeline.is_none() {
                        resolved_stdin = Some(self.resolve_path(in_path, false)?);
                    }
                }
                match &redir.stderr {
                    Some(StderrRedirect::ToStdout) => {
                        out_stream = PipeKind::StdoutAndStderr;
                    }
                    Some(StderrRedirect::File(path)) => {
                        resolved_stderr = Some((self.resolve_path(path, true)?, false));
                    }
                    Some(StderrRedirect::Append(path)) => {
                        resolved_stderr = Some((self.resolve_path(path, true)?, true));
                    }
                    None => {}
                }
            }

            let (force_external, cmd_name_owned, args_vec, ext_cmd_owned) =
                extract_force_external(&parts, head_quoted, cmd);
            let cmd_name = cmd_name_owned.as_str();
            let ext_cmd = ext_cmd_owned.as_str();

            // PLAN-084 R-44: a redirect left on a pipeline stage is opened by
            // the platform shell, not by ash (the stage keeps its text), so
            // the shell's path policy is applied to its targets here. A
            // refusal comes back as an error and `is_path_refusal` ends the
            // candidate's script with it.
            // Also keep the PLAN-084 R-44 check on the raw stage text when
            // non-last stdout redirects were not taken over by ash.
            if !is_last && stage_redir.as_ref().and_then(|r| r.stdout.as_ref()).is_some() {
                self.check_redirect_targets(raw_cmd)?;
            } else {
                self.check_redirect_targets(cmd)?;
            }

            // Plan 008 (MS2-A): security policy check for each pipeline stage.
            // Pipe-stages (filter/sort/...) are internal data ops — skip them.
            let is_external = force_external || self.classify_is_external(cmd_name);
            match self.policy.check(cmd_name, &args_vec, is_external) {
                Ok(ash_core::security::Decision::Allow) => {}
                Ok(ash_core::security::Decision::DryRun) => {
                    eprintln!("[dry-run] would execute: {}", cmd.trim());
                    continue;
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

            // Policy and path checks succeeded — now open stdin redirect if requested.
            if let Some(in_path) = resolved_stdin {
                let content = std::fs::read_to_string(&in_path).into_diagnostic()?;
                input_pipeline = Some(AtomPipeline::text(content));
            }

            // Helper macro for finishing the last stage when stdout is redirected.
            macro_rules! finish_last_stage {
                ($pipe:expr) => {{
                    if let Some(ref redir) = stage_redir {
                        if redir.stdout.is_some() {
                            if let Some(out) = $pipe {
                                let formatted = self.format_output(out);
                                self.apply_output_redirect(&formatted, redir)?;
                            }
                            self.resolve_pipestatus();
                            return Ok(None);
                        }
                    }
                    self.resolve_pipestatus();
                    return Ok($pipe);
                }};
            }

            // ── Phase 0.5: User-defined structured `def` command ──
            if !force_external {
                if cmd_name == "type" {
                    let out = self.cmd_type(&args_vec)?.unwrap_or_default();
                    let pipe = Some(AtomPipeline::text(out));
                    self.pending_pipe_statuses.push((None, self.last_exit_code));
                    if is_last {
                        finish_last_stage!(pipe);
                    }
                    input_pipeline = pipe;
                    continue;
                }
                if let Some(def) = self.custom_defs.get(cmd_name).cloned() {
                    let input = input_pipeline.take().unwrap_or_else(AtomPipeline::empty);
                    self.set_pipeline_last(is_last);
                    let out = self.execute_custom_def(&def, &args_vec, input)?;
                    self.pending_pipe_statuses.push((None, 0));
                    input_pipeline = Some(match out_stream {
                        PipeKind::Stderr => AtomPipeline::Empty,
                        PipeKind::Stdout | PipeKind::StdoutAndStderr => out,
                    });
                    if is_last {
                        finish_last_stage!(input_pipeline);
                    }
                    continue;
                }

                // ── Phase 1: Registered command (uses AtomPipeline via run_atom) ──
                if let Some(registered_cmd) = self.registry.get(cmd_name) {
                    let signature = registered_cmd.signature();
                    let input = input_pipeline.take().unwrap_or_else(AtomPipeline::empty);

                    // Tell the command whether it's the last in the pipeline so
                    // it can decide between streaming to stdout vs returning data.
                    self.set_pipeline_last(is_last && stage_redir.as_ref().and_then(|r| r.stdout.as_ref()).is_none());

                    match crate::cmd::parser::parse_args(&signature, &args_vec) {
                        Ok(parsed_args) => {
                            // Auto --help generation (prints help, doesn't pipeline)
                            if parsed_args.help_requested {
                                return Ok(Some(AtomPipeline::text(signature.format_help())));
                            }
                            match registered_cmd.run_atom(&parsed_args, input, self) {
                                Ok(output) => {
                                    self.pending_pipe_statuses.push((None, 0));
                                    input_pipeline = Some(match out_stream {
                                        PipeKind::Stderr => AtomPipeline::Empty,
                                        PipeKind::Stdout | PipeKind::StdoutAndStderr => output,
                                    });
                                }
                                Err(e) => {
                                    if matches!(out_stream, PipeKind::Stderr | PipeKind::StdoutAndStderr)
                                        && !is_last
                                    {
                                        self.last_exit_code = 1;
                                        self.pending_pipe_statuses.push((None, 1));
                                        input_pipeline = Some(AtomPipeline::text(format!("{e}")));
                                    } else {
                                        self.pending_pipe_statuses.push((None, 1));
                                        self.resolve_pipestatus();
                                        return Err(e);
                                    }
                                }
                            }
                        }
                        Err(e) => return Err(e),
                    }
                    if is_last {
                        finish_last_stage!(input_pipeline);
                    }
                    continue;
                }
            }

            // ── Phase 2: OS pipe chaining (external → external) ──
            //
            // If the previous command produced an ExternalStream AND the current
            // command is neither a legacy builtin nor an Auto function, we can
            // connect them with a real OS pipe — no in-memory buffering needed.
            let prev_is_stream = input_pipeline
                .as_ref()
                .map_or(false, |p| match p {
                    AtomPipeline::ExternalStream(es) => es.can_chain_raw_stdout(),
                    _ => false,
                });

            if prev_is_stream
                && out_stream == PipeKind::Stdout
                && resolved_stderr.is_none()
                && (force_external || (!builtin::is_legacy_builtin(cmd_name) && !self.has_auto_function(cmd_name)))
            {
                let stream = input_pipeline
                    .take()
                    .and_then(|p| p.into_external_stream())
                    .expect("just checked is_external_stream");
                let raw_stdout = stream.into_raw_stdout();
                let new_stream = external::spawn_external_chained_with_env(
                    ext_cmd,
                    &self.current_dir,
                    raw_stdout,
                    &proc_env,
                )?;
                self.pending_pipe_statuses
                    .push((Some(new_stream.exit_status_handle()), 0));
                input_pipeline = Some(AtomPipeline::ExternalStream(new_stream));
                if is_last {
                    finish_last_stage!(input_pipeline);
                }
                continue;
            }

            // ── Phase 3: Text-based path (builtins, auto functions, first external) ──
            let input_str = input_pipeline.take().and_then(|p| {
                if p.is_empty() {
                    None
                } else {
                    Some(p.into_text())
                }
            });

            let open_stderr = || -> Result<Option<std::fs::File>> {
                match resolved_stderr.as_ref() {
                    Some((path, false)) => Ok(Some(std::fs::File::create(path).into_diagnostic()?)),
                    Some((path, true)) => Ok(Some(
                        std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(path)
                            .into_diagnostic()?,
                    )),
                    None => Ok(None),
                }
            };

            let spawn_ext = |stdin_opt: Option<&str>| -> Result<ash_core::pipeline::ExternalStream> {
                if let Some(err_file) = open_stderr()? {
                    external::spawn_external_stream_with_stderr_file(
                        ext_cmd,
                        &self.current_dir,
                        stdin_opt,
                        err_file,
                        &proc_env,
                    )
                } else {
                    let capture = match out_stream {
                        PipeKind::Stdout => StreamCapture::Stdout,
                        PipeKind::Stderr => StreamCapture::Stderr,
                        PipeKind::StdoutAndStderr => StreamCapture::Both,
                    };
                    external::spawn_external_stream_with_mode_env(
                        ext_cmd,
                        &self.current_dir,
                        stdin_opt,
                        capture,
                        &proc_env,
                    )
                }
            };

            let output_pipeline = if let Some(input) = &input_str {
                // With pipeline input
                if !force_external {
                    if let Some(output) =
                        builtin::execute_builtin_with_input(cmd, &self.current_dir, Some(input))?
                    {
                        Some(AtomPipeline::text(output))
                    } else if self.has_auto_function(cmd_name) {
                        let output =
                            auto::execute_auto_function(self, cmd_name, &args_vec, Some(input))?;
                        output.map(|s| AtomPipeline::text(s))
                    } else {
                        let stream = spawn_ext(Some(input))?;
                        self.pending_pipe_statuses
                            .push((Some(stream.exit_status_handle()), 0));
                        Some(AtomPipeline::ExternalStream(stream))
                    }
                } else {
                    let stream = spawn_ext(Some(input))?;
                    self.pending_pipe_statuses
                        .push((Some(stream.exit_status_handle()), 0));
                    Some(AtomPipeline::ExternalStream(stream))
                }
            } else if !force_external {
                // No pipeline input
                if let Some(output) = builtin::execute_builtin(cmd, &self.current_dir)? {
                    self.pending_pipe_statuses.push((None, 0));
                    Some(AtomPipeline::text(output))
                } else if self.has_auto_function(cmd_name) {
                    self.pending_pipe_statuses.push((None, 0));
                    let output = auto::execute_auto_function(self, cmd_name, &args_vec, None)?;
                    output.map(|s| AtomPipeline::text(s))
                } else {
                    let stream = spawn_ext(None)?;
                    self.pending_pipe_statuses
                        .push((Some(stream.exit_status_handle()), 0));
                    Some(AtomPipeline::ExternalStream(stream))
                }
            } else {
                let stream = spawn_ext(None)?;
                self.pending_pipe_statuses
                    .push((Some(stream.exit_status_handle()), 0));
                Some(AtomPipeline::ExternalStream(stream))
            };

            // If this is the last command, return the final output (or write to redirect)
            if is_last {
                finish_last_stage!(output_pipeline);
            }

            // Store AtomPipeline for next command
            input_pipeline = output_pipeline;
        }

        // Flush any trailing DSL ops (defensive — is_last normally handles it).
        if !pending_dsl_ops.is_empty() {
            flush_dsl_ops!();
            return Ok(input_pipeline);
        }
        Ok(None)
    }

    /// Get the current working directory
    pub fn pwd(&self) -> PathBuf {
        self.current_dir.clone()
    }

    /// Plan 009 (MS2-B): Unified path resolution + sandbox/read-only check.
    ///
    /// - Relative paths are joined to the shell cwd.
    /// - The result is canonicalized (resolving symlinks) so that links
    ///   pointing outside the sandbox are detected.
    /// - When `--sandbox <dir>` is active, the canonical path must be inside
    ///   the sandbox root or the call is refused.
    /// - When `for_write` is true and `--read-only` is active, the call is
    ///   refused (path-level write interception).
    ///
    /// `arg` may be a relative or absolute path (NOT yet `~`-expanded —
    /// callers should expand `~` first if needed). Returns the canonicalized
    /// absolute path.
    pub fn resolve_path(&self, arg: &str, for_write: bool) -> Result<PathBuf> {
        use std::path::Path;
        // PLAN-084 R-45: a Windows device name is not a file on disk — `NUL`
        // discards, `CON` is the console — so the path policy does not apply
        // and it must not be canonicalised: `\\?\C:\…\NUL` is a literal file.
        if cfg!(windows) && is_windows_device(arg) {
            return Ok(PathBuf::from(arg));
        }
        let p = Path::new(arg);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.current_dir.join(p)
        };
        // Plan 008 read-only: refuse path-level writes (supplements the
        // command-name level check — this catches commands that write via
        // std::fs internally).
        if for_write && self.policy.read_only {
            return Err(denied_path(
                "read-only",
                Some(joined.clone()),
                format!("security: write to '{}' blocked by --read-only", joined.display()),
            ));
        }
        // Canonicalize, resolving symlinks. For paths that don't yet exist
        // (e.g. `touch newfile`), fall back to canonicalizing the parent and
        // appending the file name.
        let canonical = canonicalize_or_parent(&joined)?;
        if let Some(ref sandbox) = self.policy.sandbox_dir {
            let sandbox_canon = sandbox.canonicalize().into_diagnostic().map_err(|e| {
                denied_path(
                    "sandbox-invalid",
                    Some(sandbox.clone()),
                    format!("sandbox: invalid --sandbox {}: {}", sandbox.display(), e),
                )
            })?;
            if !canonical.starts_with(&sandbox_canon) {
                return Err(denied_path(
                    "sandbox-outside",
                    Some(canonical.clone()),
                    format!(
                        "sandbox: {} is outside sandbox {}",
                        canonical.display(),
                        sandbox_canon.display()
                    ),
                ));
            }
        }
        // PLAN-081 (R1): multi-root writable whitelist. When active, a write
        // must land inside one of the whitelist roots (symlink escapes are
        // already resolved by canonicalize_or_parent above — the same Plan
        // 009 semantics, extended from one root to many). Reads stay open.
        if for_write && !self.policy.writable_roots.is_empty() {
            let allowed = self
                .writable_roots_canon
                .iter()
                .any(|root| canonical.starts_with(root));
            if !allowed {
                return Err(denied_path(
                    "writable-outside",
                    Some(canonical.clone()),
                    format!(
                        "sandbox: write to '{}' denied: not under any --writable root",
                        canonical.display()
                    ),
                ));
            }
        }
        Ok(canonical)
    }

    /// Change the current directory
    pub fn cd(&mut self, path: &str) -> Result<()> {
        #[cfg(windows)]
        if let Some(drive) = windows_drive_letter(&self.current_dir) {
            self.drive_cwds.insert(drive, self.current_dir.clone());
        }

        let new_dir = if path == "-" {
            // Handle cd - (swap to previous dir)
            if let Some(prev) = &self.previous_dir {
                println!("{}", prev.display());
                prev.clone()
            } else {
                miette::bail!("cd: oldpwd not set");
            }
        } else if {
            #[cfg(windows)]
            {
                is_bare_windows_drive(path).is_some()
            }
            #[cfg(not(windows))]
            {
                false
            }
        } {
            #[cfg(windows)]
            {
                let drive = is_bare_windows_drive(path).unwrap();
                self.drive_cwds
                    .get(&drive)
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from(format!("{drive}:\\")))
            }
            #[cfg(not(windows))]
            {
                unreachable!()
            }
        } else if path.starts_with('/') {
            PathBuf::from(path)
        } else if path.starts_with('~') {
            // Expand ~ (and ~/sub) to home directory, preserving any suffix.
            // NOTE: strip_prefix("~") on "~/foo" yields "/foo" (keeps the
            // separator). PathBuf::join treats a value with a leading
            // separator as absolute and would REPLACE home, so we must strip
            // the leading separator (both '/' and '\') before joining.
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("~"));
            let suffix = path.strip_prefix("~").unwrap_or("");
            let rest = suffix.trim_start_matches(['/', '\\']);
            if rest.is_empty() {
                home
            } else {
                home.join(rest)
            }
        } else {
            self.current_dir.join(path)
        };

        // Try to canonicalize the path
        let canonical = new_dir.canonicalize().into_diagnostic()?;

        // Plan 009: sandbox check — cd must not escape the sandbox root.
        if let Some(ref sandbox) = self.policy.sandbox_dir {
            let sandbox_canon = sandbox.canonicalize().into_diagnostic().map_err(|e| {
                denied_path(
                    "sandbox-invalid",
                    Some(sandbox.clone()),
                    format!("sandbox: invalid --sandbox {}: {}", sandbox.display(), e),
                )
            })?;
            if !canonical.starts_with(&sandbox_canon) {
                return Err(denied_path(
                    "sandbox-outside",
                    Some(canonical.clone()),
                    format!(
                        "sandbox: cd to {} is outside sandbox {}",
                        canonical.display(),
                        sandbox_canon.display()
                    ),
                ));
            }
        }

        if canonical.is_dir() {
            // Update internal state
            self.previous_dir = Some(self.current_dir.clone());
            let old_dir = self.current_dir.clone();
            self.current_dir = canonical.clone();
            #[cfg(windows)]
            if let Some(drive) = windows_drive_letter(&canonical) {
                self.drive_cwds.insert(drive, canonical.clone());
            }
            // Update OS state (so Prompt and child processes see it)
            std::env::set_current_dir(&canonical).into_diagnostic()?;
            // Notify git cache: sync refresh + start filesystem watcher
            crate::prompt::context::on_directory_changed(canonical.clone());
            // Fire chdir hook
            self.fire_hook("chdir", &[
                &old_dir.to_string_lossy(),
                &canonical.to_string_lossy(),
            ]);
            Ok(())
        } else {
            miette::bail!("cd: {}: Not a directory", path);
        }
    }

    /// Get the command registry
    pub fn registry(&self) -> &CommandRegistry {
        &self.registry
    }

    /// Check if input looks like an AutoLang expression
    /// Plan 322: Conservative Auto expression detection.
    /// Only classify as Auto when there's a STRONG signal — default is Shell.
    pub(super) fn is_auto_expression(&self, input: &str) -> bool {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return false;
        }

        // 1. Auto keywords (strongest signal).
        // `type ` is shared between AutoLang type declarations and the shell
        // `type` builtin, so only treat `type ...` as Auto when it looks like a
        // declaration (`type Point { ... }`, `type Alias = ...`, etc.).
        for kw in ["fn ", "let ", "mut ", "const ", "use ", "enum "] {
            if trimmed.starts_with(kw) {
                return true;
            }
        }
        if looks_like_auto_type_decl(trimmed) {
            return true;
        }

        // 2. Known Auto function call: name(...)
        if self.is_function_call(trimmed) {
            return true;
        }

        // 3. String literal expression: "..." or '...'
        let first = trimmed.chars().next().unwrap();
        if first == '"' {
            return true;
        }

        // 4. Arithmetic expression: digit followed by operator, or parenthesized.
        //    e.g. "1 + 2", "3 * x", "(a + b)"
        //    But NOT bare numbers (could be a shell arg like `kill 1234`).
        if first.is_ascii_digit() || first == '(' {
            if is_arithmetic_expression(trimmed) {
                return true;
            }
        }

        // 5. Auto array literal: `[1, 2, 3]` (no space after [)
        //    Shell test has space: `[ -f file ]`
        if first == '[' {
            let second = trimmed.chars().nth(1);
            if second.is_some_and(|c| c != ' ' && c != '-') {
                return true;
            }
        }

        // 6. Auto object literal: `{key: value}` (key followed by `:`)
        //    Shell brace group has space: `{ echo hi; }`
        if first == '{' {
            let second = trimmed.chars().nth(1);
            if second.is_some_and(|c| c.is_alphabetic() || c == '"' || c == '_') {
                return true;
            }
        }

        // Removed (too aggressive, caused false positives):
        // - first_char == 'f'    (find, fmt, file, fd, figlet...)
        // - first_char == '{'    (brace expansion)
        // - first_char == '['    (test command)
        // - first_char == '-'    (flags like -la)
        // - first_char == '+'    (rare)
        // - first_char == '['   (arrays in shell)

        false // Default: Shell.
    }

    /// Check if input is GENUINELY Auto code (not a fallback candidate).
    /// Used to decide whether to mask Auto errors or attempt Shell fallback.
    pub(super) fn is_likely_genuine_auto(&self, input: &str) -> bool {
        let trimmed = input.trim();
        // Keyword-prefixed code is definitely Auto — don't fallback.
        for kw in ["fn ", "let ", "mut ", "const ", "use ", "enum "] {
            if trimmed.starts_with(kw) {
                return true;
            }
        }
        if looks_like_auto_type_decl(trimmed) {
            return true;
        }
        // Known Auto function call is definitely Auto.
        if self.is_function_call(trimmed) {
            return true;
        }
        false
    }

    /// Check if input looks like a function call to an Auto function
    /// (user-defined OR a language builtin such as `print`).
    pub(super) fn is_function_call(&self, input: &str) -> bool {
        // Check if it matches pattern: name(...)
        if let Some(paren_pos) = input.find('(') {
            if input.ends_with(')') {
                let func_name = input[..paren_pos].trim();
                // Check if this is a registered Auto function or builtin.
                // Builtins must be recognized here too: without this,
                // `print("hello")` fell through auto-detection to the Shell
                // path (PowerShell tried to run `print(hello)`).
                return self.has_auto_function(func_name)
                    || auto_builtin_names().contains(func_name);
            }
        }
        false
    }

    /// Plan 322: Execute input as a Shell command (fallback from Auto).
    /// This is the "Shell path" — after variable expansion, chain parsing, etc.
    pub(super) fn execute_shell_path(&mut self, input: &str) -> Result<Option<String>> {
        self.execute_inner(input)
    }

    /// Plan 011 (MS3-B): Run AutoLang code on the session with the shell-host
    /// bridge live. Wraps `session.run` so AutoLang natives (system/exit/
    /// export) can call back into this Shell during execution.
    ///
    /// SAFETY: `self as *mut Shell` is dereferenced only on this thread, only
    /// while `run()` is executing. `begin_run`/`end_run` bracket the call.
    pub(super) fn session_run(&mut self, _code: &str) -> auto_host_runtime::AutoResult<String> {
        Err("ash.engine/autovm-retired: AutoVM script engine is retired; use `av`".into())
    }

    /// Execute an AutoLang expression using persistent interpreter
    pub(super) fn execute_auto(&mut self, input: &str) -> Result<Option<String>> {
        if self.script_engine == ScriptEngine::Av {
            let (outcome, result) = self.run_av_submission(input, ScriptEntry::Repl, true);
            return match outcome {
                RunOutcome::Success => Ok(result),
                RunOutcome::Exit(_) | RunOutcome::Cancelled => Ok(None),
                RunOutcome::Failed(message) => Err(miette::miette!("{message}")),
            };
        }
        Err(miette::miette!(
            "ash.engine/autovm-retired: AutoVM script engine is retired; use `av`"
        ))
    }

    /// Plan 029 §6.2: public wrapper over [`execute_auto`] for AI features.
    ///
    /// Executes AutoLang code (expressions, statements, `fn` definitions) on
    /// the persistent interpreter and returns the formatted result. Used by
    /// NL→AutoLang (`ash ask`) so an Agent can generate and run scripts, see
    /// the output, and self-correct on errors.
    pub fn eval_auto(&mut self, code: &str) -> Result<Option<String>> {
        self.execute_auto(code)
    }

}

/// Distinguish AutoLang `type` declarations (`type Point { ... }`, `type A = ...`)
/// from the shell `type` builtin (`type ls`, `type -a echo`).
fn looks_like_auto_type_decl(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("type ") else {
        return false;
    };
    let rest = rest.trim_start();
    if rest.starts_with('-') {
        return false;
    }
    rest.contains('{')
        || rest.contains('=')
        || rest.contains(':')
        || rest.contains(" is ")
        || rest.contains(" as ")
}
