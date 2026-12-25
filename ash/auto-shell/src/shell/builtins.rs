use super::*;

impl Shell {
    /// Handle the `alias` builtin command.
    ///
    /// - `alias` — list all aliases
    /// - `alias name=command` — define an alias (also supports `alias name command`)
    /// - `alias name='command with args'` — define alias with spaces
    pub(super) fn cmd_alias(&mut self, input: &str) -> Result<Option<String>> {
        // Strip the "alias" keyword
        let rest = input.trim_start().strip_prefix("alias").unwrap_or("").trim();

        if rest.is_empty() {
            // List all aliases
            if self.aliases.is_empty() {
                return Ok(None);
            }
            let mut output = String::new();
            let mut names: Vec<&String> = self.aliases.keys().collect();
            names.sort();
            for name in names {
                let value = &self.aliases[name];
                output.push_str(&format!("alias {}='{}'\n", name, value));
            }
            return Ok(Some(output.trim_end().to_string()));
        }

        // Parse: alias name=value or alias name=value
        // Support: alias ll='ls -la', alias ll=ls, alias ll ls -la
        if let Some(eq_pos) = rest.find('=') {
            let name = rest[..eq_pos].trim().to_string();
            let value = rest[eq_pos + 1..].trim().to_string();
            let value = value.trim_matches('\'').trim_matches('"').to_string();
            if !name.is_empty() && !value.is_empty() {
                self.aliases.insert(name, value);
            }
        } else {
            // Space-separated: alias ll "ls -la"
            let mut parts = rest.splitn(2, |c: char| c.is_whitespace());
            if let (Some(name), Some(value)) = (parts.next(), parts.next()) {
                let name = name.to_string();
                let value = value.trim_matches('\'').trim_matches('"').to_string();
                if !name.is_empty() && !value.is_empty() {
                    self.aliases.insert(name, value);
                }
            }
        }

        Ok(None)
    }

    /// Set an alias programmatically (used by ash.toml config loader).
    pub fn set_alias(&mut self, name: &str, value: &str) {
        self.aliases.insert(name.to_string(), value.to_string());
    }

    /// Handle the `unalias` builtin command.
    pub(super) fn cmd_unalias(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            miette::bail!("unalias: missing alias name");
        }
        for name in &parts[1..] {
            if self.aliases.remove(*name).is_none() {
                eprintln!("unalias: {}: not found", name);
            }
        }
        Ok(None)
    }

    /// Manage abbreviations: `abbr -a [opts] name "expansion"` / `abbr -l` / `abbr -r name`
    pub(super) fn cmd_abbr(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            return Ok(Some(
                "abbr — manage abbreviations\n\nUSAGE:\n  abbr -a [--position command|anywhere] [--regex <pat>] [--set-cursor[=<marker>]] <name> <expansion>\n  abbr -r <name>               Remove abbreviation\n  abbr -l, abbr list           List all abbreviations\n\nAbbreviations expand inline on Space (Ctrl+Space inserts literal space).\n".to_string()
            ));
        }
        match parts[1] {
            "-a" | "--add" => {
                let mut position = crate::abbr::AbbrPosition::Command;
                let mut regex: Option<String> = None;
                let mut set_cursor: Option<String> = None;
                let mut idx = 2usize;

                while idx < parts.len() {
                    let arg = parts[idx];
                    if arg == "--position" {
                        let val = parts.get(idx + 1).ok_or_else(|| {
                            miette::miette!("abbr -a: --position requires command|anywhere")
                        })?;
                        position = match *val {
                            "command" => crate::abbr::AbbrPosition::Command,
                            "anywhere" => crate::abbr::AbbrPosition::Anywhere,
                            other => {
                                return Err(miette::miette!(
                                    "abbr -a: invalid --position '{}' (expected command|anywhere)",
                                    other
                                ))
                            }
                        };
                        idx += 2;
                    } else if let Some(val) = arg.strip_prefix("--position=") {
                        position = match val {
                            "command" => crate::abbr::AbbrPosition::Command,
                            "anywhere" => crate::abbr::AbbrPosition::Anywhere,
                            other => {
                                return Err(miette::miette!(
                                    "abbr -a: invalid --position '{}' (expected command|anywhere)",
                                    other
                                ))
                            }
                        };
                        idx += 1;
                    } else if arg == "--regex" {
                        let val = parts.get(idx + 1).ok_or_else(|| {
                            miette::miette!("abbr -a: --regex requires a pattern")
                        })?;
                        regex = Some(val.trim_matches('\'').trim_matches('"').to_string());
                        idx += 2;
                    } else if let Some(val) = arg.strip_prefix("--regex=") {
                        regex = Some(val.trim_matches('\'').trim_matches('"').to_string());
                        idx += 1;
                    } else if arg == "--set-cursor" {
                        set_cursor = Some("%".to_string());
                        idx += 1;
                    } else if let Some(val) = arg.strip_prefix("--set-cursor=") {
                        let marker = val.trim_matches('\'').trim_matches('"');
                        if marker.is_empty() {
                            return Err(miette::miette!("abbr -a: --set-cursor marker cannot be empty"));
                        }
                        set_cursor = Some(marker.to_string());
                        idx += 1;
                    } else {
                        break;
                    }
                }

                if idx + 1 >= parts.len() {
                    return Err(miette::miette!("abbr -a: requires name and expansion"));
                }
                let name = parts[idx];
                let expansion = parts[idx + 1..].join(" ");
                let expansion = expansion.trim_matches('\'').trim_matches('"').to_string();
                let entry = crate::abbr::AbbrEntry::new(name, expansion, position, regex, set_cursor)?;
                let mut table = self
                    .abbreviations
                    .write()
                    .unwrap_or_else(|p| p.into_inner());
                table.add(entry)?;
                Ok(None)
            }
            "-r" | "--remove" => {
                if parts.len() < 3 {
                    return Err(miette::miette!("abbr -r: requires name"));
                }
                let removed = self
                    .abbreviations
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(parts[2]);
                if !removed {
                    eprintln!("abbr: {}: not found", parts[2]);
                }
                Ok(None)
            }
            "-l" | "--list" | "list" => {
                let table = self
                    .abbreviations
                    .read()
                    .unwrap_or_else(|p| p.into_inner());
                if table.is_empty() {
                    return Ok(Some("No abbreviations.\n".to_string()));
                }
                let mut out = String::new();
                for entry in table.list() {
                    out.push_str(&entry.format_declaration());
                    out.push('\n');
                }
                Ok(Some(out))
            }
            _ => Err(miette::miette!("abbr: unknown option '{}'. Use -a, -r, or -l", parts[1])),
        }
    }

    /// Manage shell configuration: `config get <key>`, `config set <key> <value>`, `config list`
    pub(super) fn cmd_config(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            return Ok(Some(
                "config — manage shell configuration\n\nUSAGE:\n  config list             Show all settings\n  config get <key>        Get a setting value\n  config set <key> <val>  Set a setting value\n\nKEYS:\n  shell.history_size           History size (integer)\n  shell.autosuggestion         Fish-style autosuggestions (true/false)\n  shell.autosuggestion_min_chars  Min chars for autosuggestion (integer)\n  shell.edit_mode              \"emacs\" or \"vi\"\n  shell.syntax_highlighting    Syntax highlighting (true/false)\n  completion.case_sensitive    Case-sensitive completion (true/false)\n\nSettings are saved to ~/.config/ash.toml\n".to_string()
            ));
        }
        match parts[1] {
            "list" | "ls" | "show" => {
                let config = crate::config::AshShellConfig::load();
                let mut out = String::new();
                out.push_str(&format!("  shell.history_size = {}\n", config.history_size));
                out.push_str(&format!("  shell.autosuggestion = {}\n", config.autosuggestion));
                out.push_str(&format!("  shell.autosuggestion_min_chars = {}\n", config.autosuggestion_min_chars));
                out.push_str(&format!("  shell.edit_mode = \"{}\"\n", config.edit_mode));
                out.push_str(&format!("  shell.syntax_highlighting = {}\n", config.syntax_highlighting));
                out.push_str(&format!("  shell.bracketed_paste = {}\n", config.bracketed_paste));
                out.push_str(&format!("  shell.kitty_keyboard = {}\n", config.kitty_keyboard));
                out.push_str(&format!("  shell.shell_integration = {}\n", config.shell_integration));
                out.push_str(&format!("  shell.inline_abbr = {}\n", config.inline_abbr));
                out.push_str(&format!("  shell.live_tail = {}\n", config.live_tail));
                out.push_str(&format!("  completion.case_sensitive = {}\n", config.completion_case_sensitive));
                out.push_str(&format!("  completion.external_completer = \"{}\"\n", config.external_completer));
                if !config.aliases.is_empty() {
                    out.push_str("\n  [aliases]\n");
                    let mut names: Vec<&String> = config.aliases.keys().collect();
                    names.sort();
                    for name in names {
                        out.push_str(&format!("  {} = \"{}\"\n", name, config.aliases[name]));
                    }
                }
                Ok(Some(out))
            }
            "get" => {
                if parts.len() < 3 {
                    return Err(miette::miette!("config get: missing key"));
                }
                let config = crate::config::AshShellConfig::load();
                let value = match parts[2] {
                    "shell.history_size" => config.history_size.to_string(),
                    "shell.autosuggestion" => config.autosuggestion.to_string(),
                    "shell.autosuggestion_min_chars" => config.autosuggestion_min_chars.to_string(),
                    "shell.edit_mode" => config.edit_mode.clone(),
                    "shell.syntax_highlighting" => config.syntax_highlighting.to_string(),
                    "shell.bracketed_paste" => config.bracketed_paste.to_string(),
                    "shell.kitty_keyboard" => config.kitty_keyboard.to_string(),
                    "shell.shell_integration" => config.shell_integration.to_string(),
                    "shell.inline_abbr" => config.inline_abbr.to_string(),
                    "shell.live_tail" => config.live_tail.to_string(),
                    "completion.case_sensitive" => config.completion_case_sensitive.to_string(),
                    "completion.external_completer" => config.external_completer.clone(),
                    _ => return Err(miette::miette!("config: unknown key '{}'", parts[2])),
                };
                Ok(Some(format!("{}\n", value)))
            }
            "set" => {
                if parts.len() < 4 {
                    return Err(miette::miette!("config set: requires key and value"));
                }
                let key = parts[2];
                let value = parts[3..].join(" ");
                self.config_set(key, &value)?;
                Ok(Some(format!("{} = {}\n", key, value)))
            }
            "migrate" => self.config_migrate(),
            _ => Err(miette::miette!("config: unknown subcommand '{}'. Use list, get, set, or migrate", parts[1])),
        }
    }

    /// Manage key bindings: `bind <key> <action>` or `bind list`
    /// Bindings are saved to ~/.config/ash/bindings.toml and loaded on next start.
    pub(super) fn cmd_bind(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            return Ok(Some(
                "bind — manage key bindings\n\nUSAGE:\n  bind list                    List current bindings\n  bind <key> <action>          Bind a key to an action\n\nKEYS (examples):\n  ctrl+r, ctrl+s, ctrl+e, ctrl+f\n  alt+left, alt+right\n  f1, f2, ... f12\n  enter, tab, escape, backspace\n\nACTIONS:\n  history-search    Search history\n  complete          Accept autosuggestion\n  edit-line         Open in $EDITOR\n  repaint           Repaint prompt\n\nBindings take effect on next shell start.\n".to_string()
            ));
        }

        match parts[1] {
            "list" | "ls" => {
                let bindings_path = dirs::config_dir()
                    .unwrap_or_else(|| std::path::PathBuf::from("."))
                    .join("ash")
                    .join("bindings.toml");

                if bindings_path.exists() {
                    let content = std::fs::read_to_string(&bindings_path)
                        .map_err(|e| miette::miette!("bind: {}", e))?;
                    Ok(Some(format!("Custom bindings ({}):\n{}\n", bindings_path.display(), content)))
                } else {
                    Ok(Some("No custom bindings configured.\nDefault bindings:\n  Ctrl+R  — history search\n  Ctrl+S  — forward search\n  Alt+E   — edit in $EDITOR\n  Ctrl+F  — accept autosuggestion\n  Ctrl+→  — accept next word\n  Tab     — completion\n\nUse 'bind <key> <action>' to add bindings.\n".to_string()))
                }
            }
            key => {
                if parts.len() < 3 {
                    return Err(miette::miette!("bind: missing action for key '{}'", key));
                }
                let action = parts[2];
                self.save_binding(key, action)?;
                Ok(Some(format!("bind: {} → {} (saved, takes effect on next start)\n", key, action)))
            }
        }
    }

    /// Save a key binding to ~/.config/ash/bindings.toml
    pub(super) fn save_binding(&mut self, key: &str, action: &str) -> Result<()> {
        let bindings_dir = dirs::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("ash");
        let bindings_path = bindings_dir.join("bindings.toml");

        let _ = std::fs::create_dir_all(&bindings_dir);

        // Read existing or create new
        let mut doc = if bindings_path.exists() {
            let content = std::fs::read_to_string(&bindings_path).unwrap_or_default();
            content.parse::<toml_edit::DocumentMut>().unwrap_or_default()
        } else {
            toml_edit::DocumentMut::new()
        };

        doc[key] = toml_edit::Item::Value(toml_edit::Value::from(action));

        std::fs::write(&bindings_path, doc.to_string())
            .map_err(|e| miette::miette!("bind: failed to write: {}", e))
    }

    /// Write a config value to `~/.config/ash/config.at` (Plan 318 Auto/Atom).
    pub(super) fn config_set(&mut self, key: &str, value: &str) -> Result<()> {
        // Load existing config.at (auto_config map).
        let mut cfg = crate::auto_config::load();

        // Parse key into block + field (e.g. "shell.edit_mode").
        let (block, field) = if let Some(dot) = key.find('.') {
            (&key[..dot], &key[dot + 1..])
        } else {
            ("shell", key)
        };
        cfg.entry(block.to_string())
            .or_default()
            .insert(field.to_string(), value.trim_matches('"').to_string());

        // Write config.at.
        let path = crate::auto_config::write_path("config.at")
            .ok_or_else(|| miette::miette!("config: no config dir"))?;
        let text = crate::auto_config::serialize(&cfg);
        std::fs::write(&path, text)
            .map_err(|e| miette::miette!("config: failed to write {}: {}", path.display(), e))?;
        Ok(())
    }

    /// Migrate `~/.config/ash.toml` → `~/.config/ash/config.at` (Plan 318).
    pub(super) fn config_migrate(&mut self) -> Result<Option<String>> {
        let toml_path = dirs::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("ash.toml");
        if !toml_path.exists() {
            miette::bail!("config migrate: ash.toml not found at {}", toml_path.display());
        }
        let content = std::fs::read_to_string(&toml_path)
            .map_err(|e| miette::miette!("config migrate: {}", e))?;
        let old = crate::config::AshShellConfig::parse_toml(&content);

        // Build auto_config map from the parsed TOML config.
        use std::collections::HashMap;
        let mut cfg: HashMap<String, HashMap<String, String>> = HashMap::new();
        let mut shell = HashMap::new();
        shell.insert("history_size".into(), old.history_size.to_string());
        shell.insert("autosuggestion".into(), old.autosuggestion.to_string());
        shell.insert("autosuggestion_min_chars".into(), old.autosuggestion_min_chars.to_string());
        shell.insert("edit_mode".into(), old.edit_mode.clone());
        shell.insert("syntax_highlighting".into(), old.syntax_highlighting.to_string());
        cfg.insert("shell".into(), shell);
        if !old.aliases.is_empty() {
            cfg.insert("aliases".into(), old.aliases.clone());
        }
        if old.completion_case_sensitive {
            let mut comp = HashMap::new();
            comp.insert("case_sensitive".into(), "true".into());
            cfg.insert("completion".into(), comp);
        }

        let path = crate::auto_config::write_path("config.at")
            .ok_or_else(|| miette::miette!("config migrate: no config dir"))?;
        std::fs::write(&path, crate::auto_config::serialize(&cfg))
            .map_err(|e| miette::miette!("config migrate: write {}: {}", path.display(), e))?;
        Ok(Some(format!(
            "migrated ash.toml → {} (you can now delete the old ash.toml)",
            path.display()
        )))
    }

    /// Expand abbreviations in the input line (fallback on Enter submission).
    /// Returns the expanded line and whether any expansion occurred.
    pub fn expand_abbreviations(&self, line: &str) -> (String, bool) {
        let table = self
            .abbreviations
            .read()
            .unwrap_or_else(|p| p.into_inner());
        table.expand_line(line)
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 1.3 + 3.3: RC file / source
    // -----------------------------------------------------------------------

    /// Try to auto-load a command from ~/.config/ash/functions/<name>.at
    /// Returns Some(output) if the file was found and sourced, None if not found.
    /// This implements Fish-style function auto-loading: when a command is not
    /// found in the registry, builtins, or Auto functions, check if a file
    /// exists in the functions directory and source it.
    pub(super) fn try_autoload(&mut self, name: &str) -> Result<Option<Option<String>>> {
        let func_dir = crate::auto_config::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("ash")
            .join("functions");

        let candidate = func_dir.join(format!("{}.at", name));
        if candidate.exists() {
            self.source_file(&candidate)?;
            Ok(Some(None)) // sourced successfully
        } else {
            Ok(None) // not found
        }
    }

    /// Execute each line of a file in the current shell context.
    ///
    /// Used by both `~/.ashrc` loading and the `source` builtin.
    /// Supports `>` prefix syntax for shell commands within mixed scripts.
    pub fn source_file(&mut self, path: &std::path::Path) -> Result<()> {
        let content = std::fs::read_to_string(path)
            .into_diagnostic()
            .map_err(|e| miette::miette!("source: {}: {}", path.display(), e))?;

        self.with_script_scope(Some(path), |shell| {
            if shell.script_engine == ScriptEngine::AutoVm {
                return shell.execute_script_content(&content);
            }
            match shell.run_av_submission(&content, ScriptEntry::Repl, false).0 {
                RunOutcome::Failed(message) => Err(miette::miette!("{message}")),
                _ => Ok(()),
            }
        })
    }

    // -----------------------------------------------------------------------
    // Plan 303 Step 2: Script execution with `>` shell syntax
    // -----------------------------------------------------------------------

    /// Execute a script file with `>` shell syntax support.
    ///
    /// Usage: `ash deploy.at` — runs the file, treating `>`-prefixed lines
    /// as shell commands and everything else as AutoLang code.
    /// Handle the `source` and `.` builtin commands.
    pub(super) fn cmd_source(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            miette::bail!("source: missing file path");
        }
        let path = std::path::Path::new(parts[1]);
        // Resolve relative paths against cwd
        let path = if path.is_relative() {
            self.current_dir.join(path)
        } else {
            path.to_path_buf()
        };
        self.source_file(&path)?;
        Ok(None)
    }

    /// Plan 036: Try to interpret `cmd_name` as a script path and source it.
    ///
    /// Triggered when the first token looks like a path to an ash/Auto script
    /// (starts with `./`, `../`, `/`, or ends with `.ash`/`.at`/`.as`/`.au`).
    /// This enables bash-like `./script.ash` and `script.ash` behaviour.
    ///
    /// Any extra arguments after the script path are set as positional args
    /// (`$1`, `$2`, ...) for the sourced script, matching `ash script.ash arg1`
    /// semantics.
    ///
    /// Returns `true` if the path was found and sourced, `false` otherwise.
    pub(super) fn try_source_script_path(&mut self, cmd_name: &str, args: &[String]) -> bool {
        // Quick rejection: must look like a script path
        let looks_like_path = cmd_name.starts_with("./")
            || cmd_name.starts_with("../")
            || cmd_name.starts_with('/')
            || cmd_name.starts_with(".\\")
            || cmd_name.starts_with("..\\")
            || cmd_name.starts_with('\\')
            || cmd_name.ends_with(".ash")
            || cmd_name.ends_with(".at")
            || cmd_name.ends_with(".as")
            || cmd_name.ends_with(".au");

        if !looks_like_path {
            return false;
        }

        // Resolve the path
        let path = std::path::Path::new(cmd_name);
        let resolved = if path.is_relative() {
            self.current_dir.join(path)
        } else {
            path.to_path_buf()
        };

        // Must exist and be a file
        if !resolved.is_file() {
            return false;
        }

        // Save previous script args, set new ones, restore after
        let prev_args = std::mem::take(&mut self.script_args);
        self.script_args = args.to_vec();

        let result = self.source_file(&resolved);

        // Restore previous args
        self.script_args = prev_args;

        match result {
            Ok(()) => {
                // success — script was sourced
                true
            }
            Err(e) => {
                // Report the error but don't fall through to external execution
                // (which would give a confusing "program not found" for a
                // script that exists but has errors).
                eprintln!("ash: {}: {}", resolved.display(), e);
                self.last_exit_code = 1;
                true // handled (don't fall through to external exec)
            }
        }
    }

    // -----------------------------------------------------------------------
    // Plan 302 Step 3.5: Directory stack (pushd / popd / dirs)
    // -----------------------------------------------------------------------

    /// `pushd [dir]` — push current dir onto stack and cd to `dir`.
    /// `pushd` (no arg) — swap top two entries (like bash).
    pub(super) fn cmd_pushd(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            // No arg: swap current dir with top of stack
            if self.dir_stack.is_empty() {
                miette::bail!("pushd: no other directory");
            }
            let old_current = self.current_dir.clone();
            let new_dir = self.dir_stack.pop().unwrap();
            self.cd(&new_dir.to_string_lossy())?;
            self.dir_stack.push(old_current);
        } else {
            let target = parts[1];
            // Push current dir, then cd to target
            self.dir_stack.push(self.current_dir.clone());
            if let Err(e) = self.cd(target) {
                // cd failed — restore stack
                self.dir_stack.pop();
                return Err(e);
            }
        }
        Ok(Some(self.format_dir_stack()))
    }

    /// `popd` — pop from stack and cd to it.
    /// `popd +N` — remove the Nth entry (0-indexed from top) without cd.
    pub(super) fn cmd_popd(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if self.dir_stack.is_empty() {
            miette::bail!("popd: directory stack empty");
        }

        if parts.len() > 1 && parts[1].starts_with('+') {
            // popd +N: remove Nth entry from stack (0 = top)
            if let Ok(n) = parts[1][1..].parse::<usize>() {
                if n < self.dir_stack.len() {
                    let idx = self.dir_stack.len() - 1 - n;
                    self.dir_stack.remove(idx);
                    return Ok(Some(self.format_dir_stack()));
                }
            }
            miette::bail!("popd: invalid index: {}", parts[1]);
        }

        let target = self.dir_stack.pop().unwrap();
        self.cd(&target.to_string_lossy())?;
        Ok(Some(self.format_dir_stack()))
    }

    /// `dirs` — display the directory stack.
    /// `dirs -c` — clear the stack.
    /// `dirs -v` — verbose (one per line with indices).
    pub(super) fn cmd_dirs(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() > 1 {
            match parts[1] {
                "-c" => {
                    self.dir_stack.clear();
                    return Ok(None);
                }
                "-v" => {
                    let mut output = format!(" 0  {}\n", self.current_dir.display());
                    for (i, dir) in self.dir_stack.iter().rev().enumerate() {
                        output.push_str(&format!(" {}  {}\n", i + 1, dir.display()));
                    }
                    return Ok(Some(output.trim_end().to_string()));
                }
                _ => {}
            }
        }
        Ok(Some(self.format_dir_stack()))
    }

    /// Format the directory stack as a single line: current_dir dir1 dir2 ...
    pub(super) fn format_dir_stack(&self) -> String {
        let mut parts = vec![self.current_dir.display().to_string()];
        for dir in self.dir_stack.iter().rev() {
            parts.push(dir.display().to_string());
        }
        parts.join(" ")
    }

    /// `path` command — manage the PATH environment variable as a list.
    ///
    /// Subcommands:
    ///   `path add <dir>`     — prepend a directory to PATH
    ///   `path append <dir>`  — append a directory to PATH
    ///   `path remove <dir>`  — remove a directory from PATH
    ///   `path list`          — show PATH entries, one per line
    ///   `path clear`         — clear PATH
    pub(super) fn cmd_path(&mut self, parts: &[&str]) -> Result<Option<String>> {
        let subcmd = parts.get(1).copied().unwrap_or("list");
        let separator = if cfg!(windows) { ';' } else { ':' };

        match subcmd {
            "add" | "prepend" => {
                if parts.len() < 3 {
                    miette::bail!("path add: missing directory argument");
                }
                let dir = parts[2..].join(" ");
                let current = self.vars.get_env("PATH").unwrap_or_default();
                let new_path = if current.is_empty() {
                    dir
                } else {
                    format!("{}{}{}", dir, separator, current)
                };
                self.vars.set_env("PATH".to_string(), new_path);
                Ok(None)
            }
            "append" => {
                if parts.len() < 3 {
                    miette::bail!("path append: missing directory argument");
                }
                let dir = parts[2..].join(" ");
                let current = self.vars.get_env("PATH").unwrap_or_default();
                let new_path = if current.is_empty() {
                    dir
                } else {
                    format!("{}{}{}", current, separator, dir)
                };
                self.vars.set_env("PATH".to_string(), new_path);
                Ok(None)
            }
            "remove" | "rm" => {
                if parts.len() < 3 {
                    miette::bail!("path remove: missing directory argument");
                }
                let dir = parts[2..].join(" ");
                let current = self.vars.get_env("PATH").unwrap_or_default();
                let entries: Vec<&str> = current.split(separator).filter(|e| *e != dir).collect();
                let new_path = entries.join(&separator.to_string());
                self.vars.set_env("PATH".to_string(), new_path);
                Ok(None)
            }
            "list" | "ls" => {
                let current = self.vars.get_env("PATH").unwrap_or_default();
                let entries: Vec<&str> = current.split(separator).filter(|e| !e.is_empty()).collect();
                Ok(Some(entries.join("\n")))
            }
            "clear" => {
                self.vars.set_env("PATH".to_string(), String::new());
                Ok(None)
            }
            _ => {
                miette::bail!("path: unknown subcommand '{}'. Use: add, append, remove, list, clear", subcmd);
            }
        }
    }

    /// `env` / `env.path` commands — environment variable and PATH management.
    /// (Plan 301 / Plan 309 Task 1.2 — Phase 2)
    ///
    /// Subcommands use a **space** separator (works with the exact-match
    /// builtin dispatch); the dotted form `env.path.add` is a future alias.
    ///
    ///   `env`                → list all env vars (table)
    ///   `env NAME`           → query single var (empty string if absent)
    ///   `env NAME=val`       → set env var
    ///   `env -rm NAME`       → remove env var (PATH refused)
    ///   `env.path`           → list PATH entries (table: #, path, exists, dup)
    ///   `env.path add DIR`   → append to PATH
    ///   `env.path pre DIR`   → prepend to PATH
    ///   `env.path rm DIR|#N` → remove by path or index
    ///   `env.path dedup`     → deduplicate (case-insensitive)
    ///   `env.path clean`     → dedup + drop nonexistent dirs
    ///   `env.path move #N to #M` → reorder entry
    pub(super) fn cmd_env(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts[0] == "env.path" {
            return self.cmd_env_path(&parts[1..]);
        }

        // head == "env"
        let args = &parts[1..];
        if args.is_empty() {
            return Ok(Some(self.format_env_table()));
        }

        let first = args[0];
        if first == "-rm" {
            let name = args
                .get(1)
                .ok_or_else(|| miette::miette!("env -rm: missing NAME"))?;
            if name.eq_ignore_ascii_case("PATH") {
                miette::bail!("不能删除 PATH，请使用 env.path 命令操作");
            }
            Self::env_persist_remove(name); // Plan 309 Task 1.2 P4: also drop persisted line
            self.vars.unset_env(name);
            return Ok(None);
        }
        if first == "-save" {
            // Plan 301 §二 / Plan 309 Task 1.2 P4 — persist to ~/.config/ash/env.at
            let name = args
                .get(1)
                .ok_or_else(|| miette::miette!("env -save: missing NAME"))?;
            let val = args
                .get(2)
                .ok_or_else(|| miette::miette!("env -save: missing VALUE"))?;
            if name.eq_ignore_ascii_case("PATH") {
                miette::bail!("PATH 请使用 env.path 命令操作");
            }
            self.vars.set_env(name.to_string(), val.to_string());
            Self::env_persist_upsert(name, val)?;
            return Ok(None);
        }
        if first == "-load" {
            self.load_env_persistence();
            return Ok(None);
        }
        if first.starts_with('-') {
            miette::bail!("env: unknown flag '{}'", first);
        }
        if let Some((name, val)) = first.split_once('=') {
            if name.is_empty() {
                miette::bail!("env: empty variable name");
            }
            self.vars.set_env(name.to_string(), val.to_string());
            return Ok(None);
        }
        // Query single var: empty string if absent (no error), per Plan 301 §1.6.
        Ok(Some(self.vars.get_env(first).unwrap_or_default()))
    }

    // ── Plan 301 §二 / Plan 309 Task 1.2 P4 — env persistence ────────────
    //
    // ~/.config/ash/env.at is a plain list of shell command lines (one per line,
    // `//` comments allowed), e.g.:
    //   env EDITOR=vim
    //   env LANG=zh_CN.UTF-8
    //   env.path pre /usr/local/bin
    // `env -save` upserts an `env NAME=val` line; `env -load` (and startup)
    // execute each line. PATH lines etc. are executed too, so the file format is
    // forward-compatible with any persisted shell command.

    /// Best-effort: read `env.at` and execute each non-comment line.
    pub fn load_env_persistence(&mut self) {
        if let Some(path) = Self::env_file_path_for_read() {
            self.load_env_persistence_from(&path);
        }
    }

    /// Execute each non-comment line of an env-persistence file at `path`.
    pub(super) fn load_env_persistence_from(&mut self, path: &std::path::Path) {
        if let Ok(content) = std::fs::read_to_string(path) {
            for line in content.lines() {
                let l = line.trim();
                if l.is_empty() || l.starts_with("//") {
                    continue;
                }
                let _ = self.execute(l);
            }
        }
    }

    /// Candidate `env.at` paths in priority order: `~/.config/ash/env.at`,
    /// then `<config_dir>/ash/env.at` (`%APPDATA%` on Windows).
    pub(super) fn env_file_candidates() -> Vec<PathBuf> {
        let mut v = Vec::new();
        if let Some(home) = crate::auto_config::home_dir() {
            v.push(home.join(".config").join("ash").join("env.at"));
        }
        if let Some(cfg) = crate::auto_config::config_dir() {
            v.push(cfg.join("ash").join("env.at"));
        }
        v
    }

    pub(super) fn env_file_path_for_read() -> Option<PathBuf> {
        Self::env_file_candidates().into_iter().find(|p| p.exists())
    }

    pub(super) fn env_file_path_for_write() -> Option<PathBuf> {
        for cand in Self::env_file_candidates() {
            if let Some(parent) = cand.parent() {
                if std::fs::create_dir_all(parent).is_ok() {
                    return Some(cand);
                }
            }
        }
        None
    }

    /// Upsert a persisted `env NAME=val` line (replaces an existing line for NAME).
    pub(super) fn env_persist_upsert(name: &str, val: &str) -> Result<()> {
        let path = Self::env_file_path_for_write()
            .ok_or_else(|| miette::miette!("env -save: no writable config dir"))?;
        Self::env_persist_upsert_at(&path, name, val)
    }

    /// Core upsert logic operating on a specific file path (testable).
    pub(super) fn env_persist_upsert_at(path: &std::path::Path, name: &str, val: &str) -> Result<()> {
        let line = format!("env {}={}", name, val);
        let content = std::fs::read_to_string(path).unwrap_or_default();
        let mut lines: Vec<String> = content.lines().map(|s| s.to_string()).collect();
        let prefix = format!("env {}=", name);
        if let Some(slot) = lines.iter_mut().find(|l| l.trim_start().starts_with(&prefix)) {
            *slot = line;
        } else {
            lines.push(line);
        }
        let mut out = lines.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        std::fs::write(path, out).map_err(|e| miette::miette!("env -save: {}", e))?;
        Ok(())
    }

    /// Remove any persisted `env NAME=...` line from candidate files.
    pub(super) fn env_persist_remove(name: &str) {
        for path in Self::env_file_candidates() {
            Self::env_persist_remove_at(&path, name);
        }
    }

    /// Core remove logic for a specific file path (testable).
    pub(super) fn env_persist_remove_at(path: &std::path::Path, name: &str) {
        if !path.exists() {
            return;
        }
        let Ok(content) = std::fs::read_to_string(path) else {
            return;
        };
        let prefix = format!("env {}=", name);
        let kept: Vec<&str> = content
            .lines()
            .filter(|l| !l.trim_start().starts_with(&prefix))
            .collect();
        let new_content = kept.join("\n");
        let to_write = if new_content.is_empty() {
            new_content
        } else {
            format!("{}\n", new_content)
        };
        let _ = std::fs::write(path, to_write);
    }

    /// `env.path` subcommand dispatcher.
    pub(super) fn cmd_env_path(&mut self, args: &[&str]) -> Result<Option<String>> {
        let sub = args.get(0).copied().unwrap_or("list");
        match sub {
            "list" | "show" => Ok(Some(self.format_path_table())),
            "add" | "append" => {
                let dir = args
                    .get(1)
                    .ok_or_else(|| miette::miette!("env.path add: missing DIR"))?;
                self.vars.path_add(dir);
                Ok(None)
            }
            "pre" | "prepend" => {
                let dir = args
                    .get(1)
                    .ok_or_else(|| miette::miette!("env.path pre: missing DIR"))?;
                self.vars.path_prepend(dir);
                Ok(None)
            }
            "rm" | "remove" => {
                let arg = args
                    .get(1)
                    .ok_or_else(|| miette::miette!("env.path rm: missing argument"))?;
                if let Some(n) = arg.strip_prefix('#').and_then(|s| s.parse::<usize>().ok()) {
                    self.vars
                        .path_remove_index(n)
                        .map_err(|e| miette::miette!("{}", e))?;
                } else {
                    self.vars.path_remove(arg);
                }
                Ok(None)
            }
            "dedup" => {
                self.vars.path_dedup();
                Ok(None)
            }
            "clean" => {
                self.vars.path_clean();
                Ok(None)
            }
            "move" => {
                let from = args
                    .get(1)
                    .and_then(|s| s.strip_prefix('#'))
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or_else(|| miette::miette!("env.path move: usage: move #N to #M"))?;
                // layout: `move #N to #M`
                let to = args
                    .get(3)
                    .and_then(|s| s.strip_prefix('#'))
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or_else(|| miette::miette!("env.path move: usage: move #N to #M"))?;
                self.vars
                    .path_move(from, to)
                    .map_err(|e| miette::miette!("{}", e))?;
                Ok(None)
            }
            other => miette::bail!("env.path: unknown subcommand '{}'", other),
        }
    }

    /// Render all environment variables as a two-column aligned table.
    pub(super) fn format_env_table(&self) -> String {
        let mut map = self.vars.effective_env();
        for (k, v) in self.universal_vars.exported_entries() {
            map.entry(k).or_insert(v);
        }
        let mut entries: Vec<(String, String)> = map.into_iter().collect();
        entries.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));

        let name_w = entries.iter().map(|(n, _)| n.chars().count()).max().unwrap_or(4).max(4);
        let mut out = String::new();
        out.push_str(&format!("{:<width$}  VALUE\n", "NAME", width = name_w));
        out.push_str(&format!("{}  ─────\n", "─".repeat(name_w)));
        for (name, value) in entries {
            // Show value on one line; collapse nothing.
            out.push_str(&format!("{:<width$}  {}\n", name, value, width = name_w));
        }
        out
    }

    /// Render PATH entries as a table with index / path / exists / duplicate.
    pub(super) fn format_path_table(&self) -> String {
        let entries = self.vars.get_path_entries();
        let path_w = entries
            .iter()
            .map(|e| e.path.chars().count())
            .max()
            .unwrap_or(4)
            .max(4);
        let mut out = String::new();
        out.push_str(&format!("{:>2}  {:<width$}  EXISTS\n", "#", "PATH", width = path_w));
        out.push_str(&format!("{:─>2}  {}  ──────\n", "", "─".repeat(path_w)));
        for e in &entries {
            let mark = if e.exists { '✓' } else { '✗' };
            let dup = if e.duplicate { "  (duplicate)" } else { "" };
            out.push_str(&format!(
                "{:>2}  {:<width$}  {}{}\n",
                e.index, e.path, mark, dup, width = path_w
            ));
        }
        out
    }

    // ── Plan 315 Phase 2 — `completions` management builtin ──────────────

    /// `completions` — manage three-tier completion specs.
    ///
    ///   completions generate <cmd> [--refresh]   probe `<cmd> --help` → write generated/<cmd>.at
    ///   completions list                        list specs in user/generated/cache
    ///   completions clear <cmd>                 delete cache entry for <cmd>
    ///   completions clear --cache               delete the whole cache tier
    ///   completions path                        print the three tier dir paths
    pub(super) fn cmd_completions(&mut self, parts: &[&str]) -> Result<Option<String>> {
        let sub = parts.get(1).copied().unwrap_or("");
        match sub {
            "" | "-h" | "--help" => Ok(Some(COMPLETIONS_HELP.to_string())),
            "generate" | "gen" => self.completions_generate(&parts[2..]),
            "list" | "ls" => Ok(Some(self.completions_list())),
            "clear" | "rm" => self.completions_clear(&parts[2..]),
            "path" | "paths" => Ok(Some(self.completions_path())),
            other => miette::bail!("completions: unknown subcommand '{}'", other),
        }
    }

    pub(super) fn completions_generate(&self, args: &[&str]) -> Result<Option<String>> {
        let mut cmd: Option<&str> = None;
        let mut refresh = false;
        for &a in args {
            match a {
                "--refresh" | "-r" => refresh = true,
                "--man" => {
                    miette::bail!("--man (man-page parsing) is Phase 3, not yet supported")
                }
                other if !other.starts_with('-') => {
                    if cmd.is_some() {
                        miette::bail!("completions generate: only one command at a time");
                    }
                    cmd = Some(other);
                }
                other => miette::bail!("completions generate: unknown flag '{}'", other),
            }
        }
        let cmd = cmd.ok_or_else(|| miette::miette!("completions generate: missing command name"))?;

        let help = Self::capture_cmd_output(&format!("{} --help", cmd), &self.current_dir);
        if help.trim().is_empty() {
            miette::bail!(
                "completions generate: `{} --help` produced no output (is it on PATH?)",
                cmd
            );
        }
        let spec = crate::core::completions::help_parser::parse_help(cmd, &help);
        let dir = crate::completions::spec_tiers::generated_dir()
            .ok_or_else(|| miette::miette!("completions: no writable config dir"))?;
        std::fs::create_dir_all(&dir)
            .map_err(|e| miette::miette!("completions generate: {}", e))?;
        let path = dir.join(format!("{}.at", cmd));
        std::fs::write(&path, crate::core::completions::spec_format::serialize(&spec))
            .map_err(|e| miette::miette!("completions generate: {}", e))?;

        if refresh {
            // Drop any stale cache entry so the new generated spec is unambiguous.
            if let Some(cache) = crate::completions::spec_tiers::cache_dir() {
                let _ = std::fs::remove_file(cache.join(format!("{}.at", cmd)));
            }
        }
        Ok(Some(format!(
            "generated completion spec for '{}' → {} ({} flag{}, {} subcommand{})",
            cmd,
            path.display(),
            spec.flags.len(),
            if spec.flags.len() == 1 { "" } else { "s" },
            spec.subcommands.len(),
            if spec.subcommands.len() == 1 { "" } else { "s" },
        )))
    }

    pub(super) fn completions_list(&self) -> String {
        let mut out = String::new();
        for (name, dir) in [
            ("user", crate::completions::spec_tiers::user_dir()),
            ("generated", crate::completions::spec_tiers::generated_dir()),
            ("cache", crate::completions::spec_tiers::cache_dir()),
        ] {
            match &dir {
                Some(d) => {
                    let specs: Vec<String> = std::fs::read_dir(d)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .filter_map(|e| {
                            let p = e.path();
                            if p.extension().and_then(|x| x.to_str()) != Some("at") {
                                return None;
                            }
                            p.file_stem().map(|s| s.to_string_lossy().into_owned())
                        })
                        .collect();
                    out.push_str(&format!(
                        "{} ({}): {}\n",
                        name,
                        d.display(),
                        if specs.is_empty() { "(none)".to_string() } else { specs.join(", ") }
                    ));
                }
                None => out.push_str(&format!("{}: (no config dir)\n", name)),
            }
        }
        out
    }

    pub(super) fn completions_clear(&self, args: &[&str]) -> Result<Option<String>> {
        let cache_dir = crate::completions::spec_tiers::cache_dir()
            .ok_or_else(|| miette::miette!("completions: no config dir"))?;
        let mut removed = 0u32;
        for &a in args {
            if a == "--cache" || a == "-a" {
                if cache_dir.exists() {
                    for entry in std::fs::read_dir(&cache_dir).into_iter().flatten().flatten() {
                        if entry.path().extension().and_then(|x| x.to_str()) == Some("at") {
                            if std::fs::remove_file(entry.path()).is_ok() {
                                removed += 1;
                            }
                        }
                    }
                }
            } else if !a.starts_with('-') {
                let p = cache_dir.join(format!("{}.at", a));
                if p.exists() && std::fs::remove_file(&p).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(Some(format!("removed {} cache entr{}", removed, if removed == 1 { "y" } else { "ies" })))
    }

    pub(super) fn completions_path(&self) -> String {
        let mut out = String::new();
        for (name, dir) in [
            ("user", crate::completions::spec_tiers::user_dir()),
            ("generated", crate::completions::spec_tiers::generated_dir()),
            ("cache", crate::completions::spec_tiers::cache_dir()),
        ] {
            out.push_str(&format!(
                "{}: {}\n",
                name,
                dir.map(|d| d.display().to_string())
                    .unwrap_or_else(|| "(none)".to_string())
            ));
        }
        out
    }

    /// Run `cmd` via the platform shell, returning stdout regardless of exit code
    /// (some tools' `--help` exits non-zero while still printing usage to stdout).
    pub(super) fn capture_cmd_output(cmd: &str, cwd: &std::path::Path) -> String {
        let result = if cfg!(windows) {
            std::process::Command::new("cmd")
                .args(["/C", cmd])
                .current_dir(cwd)
                .output()
        } else {
            std::process::Command::new("sh")
                .args(["-c", cmd])
                .current_dir(cwd)
                .output()
        };
        match result {
            Ok(o) => ash_core::cmd::encoding::decode_external_bytes(&o.stdout),
            Err(_) => String::new(),
        }
    }

    // Plan 037 M2.2: the `color` builtin (rainbow/depth) moved to the ash-tui
    // crate (`ash_tui::commands::ColorCommand`), registered via
    // `Shell::register_commands`. It depended on nu-ansi-term helpers that
    // now live in `ash_tui::term::color`.

    pub(super) fn execute_custom_def(
        &mut self,
        def: &crate::custom_def::CustomDef,
        args: &[String],
        input: AtomPipeline,
    ) -> Result<AtomPipeline> {
        if args.iter().any(|a| a == "--help" || a == "-h") {
            return Ok(AtomPipeline::text(def.format_help()));
        }
        if self.def_depth >= 32 {
            miette::bail!("def '{}': recursion depth limit exceeded", def.name);
        }
        let body = def.expand_body(args)?;
        let chain = ash_core::parser::pipeline::parse_chain(&body);
        let stages: Vec<ash_core::parser::pipeline::PipeStage> = chain
            .into_iter()
            .filter(|s| !s.command.trim().is_empty())
            .map(|s| ash_core::parser::pipeline::PipeStage {
                command: s.command,
                out_stream: match s.op {
                    Some(ash_core::parser::pipeline::ChainOp::ErrPipe) => {
                        ash_core::parser::pipeline::PipeKind::Stderr
                    }
                    Some(ash_core::parser::pipeline::ChainOp::OutErrPipe) => {
                        ash_core::parser::pipeline::PipeKind::StdoutAndStderr
                    }
                    _ => ash_core::parser::pipeline::PipeKind::Stdout,
                },
            })
            .collect();
        self.def_depth += 1;
        let res = self.execute_pipeline_stages_with_input(&stages, Some(input));
        self.def_depth -= 1;
        Ok(res?.unwrap_or(AtomPipeline::Empty))
    }

    /// Return names of all user-defined `def` commands (for completion).
    pub fn custom_def_names(&self) -> Vec<&str> {
        self.custom_defs.keys().map(String::as_str).collect()
    }

    /// Return completion signatures for user-defined `def` commands only.
    pub fn custom_def_signatures(&self) -> Vec<ash_core::completions::CompletionSignature> {
        self.custom_defs
            .iter()
            .map(|(name, def)| ash_core::completions::CompletionSignature {
                name: name.clone(),
                description: def
                    .description
                    .clone()
                    .unwrap_or_else(|| "Custom command".to_string()),
                arguments: def
                    .params
                    .iter()
                    .map(|p| ash_core::completions::CompletionArgument {
                        name: p.name.clone(),
                        description: p
                            .param_type
                            .clone()
                            .unwrap_or_else(|| "any".to_string()),
                        required: p.default.is_none(),
                        is_flag: false,
                        short: None,
                        is_option: false,
                    })
                    .collect(),
            })
            .collect()
    }

    /// Return completion signatures for all registered commands and user-defined `def` commands.
    pub fn completion_signatures(&self) -> Vec<ash_core::completions::CompletionSignature> {
        let mut sigs: Vec<ash_core::completions::CompletionSignature> = self
            .registry
            .params()
            .into_iter()
            .map(Into::into)
            .collect();
        sigs.extend(self.custom_def_signatures());
        sigs
    }

    /// `def` — define a shell function (structured pipeline `CustomDef` or AutoLang `fn`).
    pub(super) fn cmd_def(&mut self, input: &str) -> Result<Option<String>> {
        if let Ok(parsed) = crate::custom_def::parse_def(input) {
            if !crate::custom_def::body_is_autolang_script(&parsed.body) {
                let shell_only = parsed.description.is_some()
                    || parsed.name.contains('-')
                    || parsed
                        .params
                        .iter()
                        .any(|p| p.param_type.is_some() || p.default.is_some())
                    || parsed.body.contains('|')
                    || parsed.body.contains('{');
                self.custom_defs.insert(parsed.name.clone(), parsed);
                if shell_only {
                    return Ok(None);
                }
            } else {
                self.custom_defs.remove(&parsed.name);
            }
        }
        // Parse: def name [params] { body }
        // Strip leading "def "
        let rest = input.strip_prefix("def ").unwrap_or(input).trim();

        // Find the name (first word)
        let (name, remainder) = rest.split_once(|c: char| c.is_whitespace() || c == '[' || c == '{')
            .ok_or_else(|| miette::miette!("def: expected function name"))?;

        let name = name.trim();
        let remainder = remainder.trim();

        // Extract parameters (between [] or before {)
        let (params, body) = if remainder.starts_with('[') {
            // Fish-style: def name [param1 param2] { body }
            if let Some(end) = remainder.find(']') {
                let param_str = remainder[1..end].trim();
                let params: Vec<&str> = if param_str.is_empty() {
                    vec![]
                } else {
                    param_str.split_whitespace().collect()
                };
                let auto_params = params.iter().map(|p| format!("{} str", p)).collect::<Vec<_>>().join(", ");
                let after_bracket = remainder[end + 1..].trim();
                (auto_params, after_bracket)
            } else {
                (String::new(), remainder)
            }
        } else {
            (String::new(), remainder)
        };

        // Extract body (between { })
        let body = body.trim_start_matches('{').trim();
        let body = body.trim_end_matches('}').trim();

        // Convert body lines: shell commands get > prefix, Auto code stays as-is
        let mut auto_body = String::new();
        for line in body.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() { continue; }

            // If the line looks like a shell command (not Auto code), prefix with >
            if !trimmed.starts_with('>')
                && !trimmed.starts_with("let ")
                && !trimmed.starts_with("var ")
                && !trimmed.starts_with("for ")
                && !trimmed.starts_with("if ")
                && !trimmed.starts_with("fn ")
                && !trimmed.starts_with("return ")
                && !trimmed.starts_with("print")
            {
                auto_body.push_str("> ");
            }
            auto_body.push_str(trimmed);
            auto_body.push('\n');
        }

        // A shell command body without an explicit return is a procedure.
        // AV needs the return type because the command bridge itself returns
        // a status, independent of the definition's return value.
        let return_type = if self.script_engine == ScriptEngine::Av
            && !body.lines().any(|line| line.trim_start().starts_with("return "))
        {
            " void"
        } else {
            ""
        };
        let auto_fn = format!("fn {name}({params}){return_type} {{\n{}\n}}", auto_body.trim_end());

        self.execute_auto(&auto_fn).map_err(|e| miette::miette!("def: {}", e))?;
        Ok(None)
    }

    /// Manage multi-listener event hooks (PLAN-105).
    ///
    /// Supports:
    /// - `hook <event> <function>` / `hook add <event> <function>`
    /// - `hook <event> --cmd <shell_cmd...>` / `hook add <event> --cmd <shell_cmd...>`
    /// - `hook remove|rm <event> <target>`
    /// - `hook clear [event]`
    /// - `hook list|ls`
    pub(super) fn cmd_hook(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.len() < 2 {
            return Ok(Some(
                "hook — manage multi-listener event hooks\n\nUSAGE:\n  hook <event> <function>\n  hook [add] <event> --cmd <command...>\n  hook remove|rm <event> <target>\n  hook clear [event]\n  hook list|ls\n\nEVENTS:\n  chdir    — fired on directory change, args: (old_dir, new_dir)\n  preexec  — fired before command execution, args: (command_line)\n  precmd   — fired after command execution, args: (exit_code)\n".to_string()
            ));
        }
        match parts[1] {
            "list" | "ls" => {
                let mut events: Vec<&String> = self
                    .hooks
                    .iter()
                    .filter(|(_, list)| !list.is_empty())
                    .map(|(ev, _)| ev)
                    .collect();
                if events.is_empty() {
                    return Ok(Some("No hooks registered.\n".to_string()));
                }
                events.sort();
                let mut out = String::from("Registered hooks:\n");
                for event in events {
                    for listener in &self.hooks[event] {
                        out.push_str(&format!(
                            "  {} [{}] → {}\n",
                            event,
                            listener.kind_label(),
                            listener.target()
                        ));
                    }
                }
                Ok(Some(out))
            }
            "clear" => {
                if let Some(&event) = parts.get(2) {
                    validate_hook_event(event)?;
                    self.clear_hooks(Some(event));
                    Ok(Some(format!("hook: cleared {}\n", event)))
                } else {
                    self.clear_hooks(None);
                    Ok(Some("hook: cleared all hooks\n".to_string()))
                }
            }
            "remove" | "rm" => {
                let event = parts
                    .get(2)
                    .copied()
                    .ok_or_else(|| miette::miette!("hook remove: missing event name"))?;
                validate_hook_event(event)?;
                if parts.len() < 4 {
                    miette::bail!("hook remove {}: missing target", event);
                }
                let target = parts[3..].join(" ");
                if self.remove_hook(event, &target) {
                    Ok(Some(format!("hook: removed {} from {}\n", target, event)))
                } else {
                    miette::bail!("hook remove: listener '{}' not found on {}", target, event);
                }
            }
            "add" => {
                let event = parts
                    .get(2)
                    .copied()
                    .ok_or_else(|| miette::miette!("hook add: missing event name"))?;
                self.cmd_hook_add(event, &parts[3..])
            }
            event @ ("chdir" | "preexec" | "precmd") => self.cmd_hook_add(event, &parts[2..]),
            other => Err(miette::miette!(
                "hook: unknown event or subcommand '{}'. Valid events: chdir, preexec, precmd",
                other
            )),
        }
    }

    fn cmd_hook_add(&mut self, event: &str, rest: &[&str]) -> Result<Option<String>> {
        validate_hook_event(event)?;
        if rest.is_empty() {
            return Err(miette::miette!("hook {}: missing listener target", event));
        }
        if rest[0] == "--cmd" {
            if rest.len() < 2 {
                return Err(miette::miette!("hook {} --cmd: missing shell command", event));
            }
            let cmd = rest[1..].join(" ");
            self.register_hook_listener(event, HookListener::ShellCmd(cmd.clone()));
            Ok(Some(format!("hook: {} [cmd] → {}\n", event, cmd)))
        } else {
            if rest.len() > 1 {
                miette::bail!(
                    "hook {}: unexpected trailing arguments for function listener (use --cmd for shell commands)",
                    event
                );
            }
            let func_name = rest[0];
            validate_hook_fn_name(func_name)?;
            self.register_hook(event, func_name);
            Ok(Some(format!("hook: {} [fn] → {}\n", event, func_name)))
        }
    }

    /// Register an AutoLang function hook listener (idempotent, preserves order).
    pub(super) fn register_hook(&mut self, event: &str, func_name: &str) {
        self.register_hook_listener(event, HookListener::AutoFn(func_name.to_string()));
    }

    /// Register a built-in ecosystem bridge hook listener (idempotent).
    pub(super) fn register_bridge_hook(&mut self, event: &str, bridge: &str) {
        self.register_hook_listener(event, HookListener::BuiltinBridge(bridge.to_string()));
    }

    pub(super) fn register_hook_listener(&mut self, event: &str, listener: HookListener) {
        let list = self.hooks.entry(event.to_string()).or_default();
        if !list.contains(&listener) {
            list.push(listener);
        }
    }

    /// Remove a hook listener matching `target` (function name, shell cmd, or bridge).
    pub(super) fn remove_hook(&mut self, event: &str, target: &str) -> bool {
        let Some(list) = self.hooks.get_mut(event) else {
            return false;
        };
        let before = list.len();
        list.retain(|l| l.target() != target);
        let removed = list.len() != before;
        if list.is_empty() {
            self.hooks.remove(event);
        }
        removed
    }

    /// Clear hook listeners for a specific event, or all events when `None`.
    pub(super) fn clear_hooks(&mut self, event: Option<&str>) {
        if let Some(ev) = event {
            self.hooks.remove(ev);
        } else {
            self.hooks.clear();
        }
    }

    /// Return formatted listener labels for `event` (used by tests & diagnostics).
    #[cfg(test)]
    pub(super) fn hook_listeners(&self, event: &str) -> Vec<String> {
        self.hooks
            .get(event)
            .map(|list| {
                list.iter()
                    .map(|l| format!("[{}] {}", l.kind_label(), l.target()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Fire all listeners for `event` in registration order.
    ///
    /// Protected by a re-entrancy guard (`hook_depth`) so hooks cannot trigger
    /// infinite recursion, and preserves `self.last_exit_code` so hooks never
    /// corrupt `$?`. Errors are printed and swallowed (best-effort).
    pub(super) fn fire_hook(&mut self, event: &str, args: &[&str]) {
        if self.hook_depth > 0 {
            return;
        }
        let Some(listeners) = self.hooks.get(event).cloned() else {
            return;
        };
        if listeners.is_empty() {
            return;
        }

        let saved_exit_code = self.last_exit_code;
        let saved_pipestatus = self.last_pipestatus.clone();
        self.hook_depth += 1;

        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for listener in listeners {
                match listener {
                    HookListener::AutoFn(func_name) => {
                        let args_vec: Vec<String> = args
                            .iter()
                            .map(|s| format!("\"{}\"", escape_auto_hook_arg(s)))
                            .collect();
                        let call = format!("{}({})", func_name, args_vec.join(", "));
                        if let Err(e) = self.execute_auto(&call) {
                            eprintln!("hook {}:fn:{}: {}", event, func_name, e);
                        }
                    }
                    HookListener::ShellCmd(cmd) => {
                        self.vars.push_scope();
                        self.vars
                            .set_env_scoped("ASH_HOOK_EVENT".to_string(), event.to_string());
                        self.vars.set_env_scoped(
                            "ASH_HOOK_ARG1".to_string(),
                            args.first().copied().unwrap_or("").to_string(),
                        );
                        self.vars.set_env_scoped(
                            "ASH_HOOK_ARG2".to_string(),
                            args.get(1).copied().unwrap_or("").to_string(),
                        );
                        let inner_panic =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                self.execute_inner(&cmd)
                            }));
                        self.vars.pop_scope();
                        match inner_panic {
                            Ok(Ok(_)) => {}
                            Ok(Err(e)) => {
                                eprintln!("hook {}:cmd:{}: {}", event, cmd, e);
                            }
                            Err(payload) => std::panic::resume_unwind(payload),
                        }
                    }
                    HookListener::BuiltinBridge(name) => {
                        self.fire_bridge_hook(&name, event, args);
                    }
                }
            }
        }));

        self.hook_depth -= 1;
        self.last_exit_code = saved_exit_code;
        self.last_pipestatus = saved_pipestatus;
        if let Err(payload) = panic_res {
            std::panic::resume_unwind(payload);
        }
    }

    pub(super) fn get_variable(&self, name: &str) -> Option<String> {
        // Special variables (Plan 304)
        match name {
            "?" => return Some(self.last_exit_code.to_string()),
            "_" => return self.last_command_line.clone(),
            "!" => return self.last_command_last_arg.clone(),
            "@" => return Some(self.last_command_args.join(" ")),
            "#" => return Some(self.last_command_args.len().to_string()),
            "PWD" => return Some(self.current_dir.to_string_lossy().to_string()),
            "OLDPWD" => return self.previous_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
            "PIPESTATUS" => {
                return Some(
                    self.last_pipestatus
                        .iter()
                        .map(|c| c.to_string())
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            _ => {}
        }

        if let Some(rest) = name.strip_prefix("PIPESTATUS[").and_then(|s| s.strip_suffix(']')) {
            if let Ok(idx) = rest.parse::<usize>() {
                return self.last_pipestatus.get(idx).map(|c| c.to_string());
            }
        }

        // First check local shell variables
        if let Some(value) = self.vars.get_local(name) {
            return Some(value.clone());
        }

        // Then check session environment variables
        if let Some(value) = self.vars.get_env(name) {
            return Some(value);
        }

        // Finally check cross-session Universal variables
        self.universal_vars.get(name)
    }

    /// Check if a name is a registered Auto function
    pub fn has_auto_function(&self, name: &str) -> bool {
        match self.script_engine {
            ScriptEngine::AutoVm => false,
            ScriptEngine::Av => self.av_session.has_function(name),
        }
    }

    /// Get Auto function by name
    pub fn get_auto_function(&self, name: &str) -> Option<Value> {
        // Note: AutovmReplSession doesn't easily expose the Value itself yet,
        // but we can check if it exists. For now return Nil if it exists.
        if self.has_auto_function(name) {
            Some(Value::Nil)
        } else {
            None
        }
    }

    /// Execute Auto function with arguments
    pub fn execute_auto_function(
        &mut self,
        func_name: &str,
        args: Vec<String>,
    ) -> Result<Option<String>> {
        // Build Auto function call expression
        let args_str = args.join(", ");
        let call = format!("{}({})", func_name, args_str);

        self.execute_auto(&call)
    }

    /// Import a stdlib module
    pub(super) fn import_module(&mut self, module: &str) -> Result<Option<String>> {
        // Try to import from stdlib
        let module_path = format!("use auto:{}:*", module);
        match self.execute_auto(&module_path) {
            Ok(_) => Ok(None),
            Err(e) => Err(miette::miette!("{}", e)),
        }
    }

    /// Execute variable management commands
    pub(super) fn execute_var_command(&mut self, parts: &[&str]) -> Result<Option<String>> {
        if parts.is_empty() {
            return Ok(None);
        }

        match parts[0] {
            "set" => {
                if parts.len() < 2 {
                    miette::bail!("set: missing variable name");
                }

                // Fish-style universal variable flags: `set -U` / `set -Ux` / `set -xU` / `set --universal`
                let mut is_universal = false;
                let mut is_exported = false;
                let mut idx = 1usize;
                while idx < parts.len() {
                    let tok = parts[idx];
                    if tok == "--universal" || tok == "-U" {
                        is_universal = true;
                        idx += 1;
                    } else if tok == "-Ux" || tok == "-xU" {
                        is_universal = true;
                        is_exported = true;
                        idx += 1;
                    } else if tok == "-x" || tok == "--export" {
                        is_exported = true;
                        idx += 1;
                    } else {
                        break;
                    }
                }

                if is_universal {
                    if idx >= parts.len() {
                        let entries = self.universal_vars.list();
                        if entries.is_empty() {
                            return Ok(Some("No universal variables set.\n".to_string()));
                        }
                        let mut out = String::new();
                        for (k, entry) in entries {
                            let scope = if entry.exported { "Ux" } else { "U" };
                            out.push_str(&format!("-{scope} {k}={}\n", entry.value));
                        }
                        return Ok(Some(out));
                    }
                    let arg = parts[idx];
                    let (name, value) = if let Some(eq_pos) = arg.find('=') {
                        (arg[..eq_pos].to_string(), arg[eq_pos + 1..].to_string())
                    } else if idx + 1 < parts.len() {
                        (arg.to_string(), parts[idx + 1..].join(" "))
                    } else {
                        (arg.to_string(), String::new())
                    };
                    self.universal_vars.set(name, value, is_exported)?;
                    return Ok(None);
                }

                if idx >= parts.len() {
                    miette::bail!("set: missing variable name");
                }
                // Parse variable assignment: set name=value or set name value
                let arg = parts[idx];
                if let Some(eq_pos) = arg.find('=') {
                    let name = arg[..eq_pos].to_string();
                    let value = arg[eq_pos + 1..].to_string();
                    if is_exported {
                        self.vars.set_env(name, value);
                    } else {
                        self.vars.set_local(name, value);
                    }
                } else if idx + 1 < parts.len() {
                    let name = parts[idx].to_string();
                    let value = parts[idx + 1..].join(" ");
                    if is_exported {
                        self.vars.set_env(name, value);
                    } else {
                        self.vars.set_local(name, value);
                    }
                } else {
                    let name = parts[idx].to_string();
                    if is_exported {
                        self.vars.set_env(name, String::new());
                    } else {
                        self.vars.set_local(name, String::new());
                    }
                }

                Ok(None)
            }
            "export" => {
                if parts.len() < 2 {
                    miette::bail!("export: missing variable name");
                }

                // Parse variable assignment: export name=value or export name value
                let arg = parts[1];
                if let Some(eq_pos) = arg.find('=') {
                    let name = arg[..eq_pos].to_string();
                    let value = arg[eq_pos + 1..].to_string();
                    self.vars.set_env(name, value);
                } else if parts.len() >= 3 {
                    let name = parts[1].to_string();
                    let value = parts[2..].join(" ");
                    self.vars.set_env(name, value);
                } else {
                    // Export existing local variable
                    let name = parts[1].to_string();
                    if let Some(value) = self.vars.get_local(&name) {
                        self.vars.set_env(name.clone(), value.clone());
                    }
                }

                Ok(None)
            }
            "unset" => {
                if parts.len() < 2 {
                    miette::bail!("unset: missing variable name");
                }

                if matches!(parts[1], "-U" | "--universal") {
                    let name = parts
                        .get(2)
                        .ok_or_else(|| miette::miette!("unset -U: missing variable name"))?;
                    self.universal_vars.unset(name)?;
                    return Ok(None);
                }

                let name = parts[1];
                // Try to unset as local variable first
                if self.vars.get_local(name).is_some() {
                    self.vars.unset_local(name);
                } else {
                    // Otherwise unset as environment variable
                    self.vars.unset_env(name);
                }

                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Execute 'u' (up) command
    pub(super) fn execute_up_command(&mut self, parts: &[&str]) -> Result<Option<String>> {
        let n = if parts.len() > 1 {
            parts[1].parse::<usize>().unwrap_or(1)
        } else {
            1
        };

        let mut target = String::new();
        for i in 0..n {
            if i > 0 {
                target.push('/');
            }
            target.push_str("..");
        }

        match self.cd(&target) {
            Ok(()) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Execute 'b' (bookmark) command
    pub(super) fn execute_bookmark_command(&mut self, parts: &[&str]) -> Result<Option<String>> {
        use miette::IntoDiagnostic;

        if parts.len() < 2 {
            // List bookmarks
            return self.list_bookmarks();
        }

        match parts[1] {
            "add" => {
                let name = if parts.len() >= 3 {
                    parts[2].to_string()
                } else {
                    // Default to current dir name if no name provided? User said "b add <name>"
                    miette::bail!("b add: missing bookmark name");
                };

                let path = self.pwd();
                self.bookmarks.add(name, path).into_diagnostic()?;
                Ok(None)
            }
            "del" => {
                if parts.len() < 3 {
                    miette::bail!("b del: missing bookmark name");
                }
                let name = parts[2];
                if self.bookmarks.del(name).into_diagnostic()? {
                    Ok(Some(format!("Deleted bookmark '{}'", name)))
                } else {
                    miette::bail!("Bookmark '{}' not found", name);
                }
            }
            "list" => self.list_bookmarks(),
            name => {
                // Jump to bookmark
                if let Some(path) = self.bookmarks.get(name) {
                    let path_str = path.to_string_lossy().to_string();
                    match self.cd(&path_str) {
                        Ok(()) => Ok(None),
                        Err(e) => Err(e),
                    }
                } else {
                    miette::bail!("Bookmark '{}' not found", name);
                }
            }
        }
    }

    pub(super) fn list_bookmarks(&self) -> Result<Option<String>> {
        let bookmarks = self.bookmarks.list();
        if bookmarks.is_empty() {
            return Ok(Some("No bookmarks found.".to_string()));
        }

        let mut output = String::new();
        output.push_str("Bookmarks:\n");
        for (name, path) in bookmarks {
            output.push_str(&format!("  {:<15} {}\n", name, path.display()));
        }
        Ok(Some(output))
    }

    /// PLAN-104: `type [-a] <name...>` — describe how each name would be resolved.
    pub(super) fn cmd_type(&mut self, args: &[String]) -> Result<Option<String>> {
        let mut show_all = false;
        let mut names: Vec<&str> = Vec::new();
        for arg in args {
            if arg == "-a" && names.is_empty() {
                show_all = true;
            } else {
                names.push(arg.as_str());
            }
        }
        if names.is_empty() {
            self.last_exit_code = 1;
            miette::bail!("type: missing command name");
        }

        let path_var = self.get_env_var("PATH");
        let pathext_var = self.get_env_var("PATHEXT");
        let mut lines: Vec<String> = Vec::new();
        let mut any_missing = false;

        for name in names {
            let mut found = false;

            if let Some(val) = self.aliases.get(name) {
                lines.push(format!("{name} is aliased to `{val}`"));
                found = true;
            }
            if !found || show_all {
                let abbr_exp = self
                    .abbreviations
                    .read()
                    .unwrap_or_else(|p| p.into_inner())
                    .list()
                    .into_iter()
                    .find(|e| e.name == name)
                    .map(|e| e.expansion.clone());
                if let Some(exp) = abbr_exp {
                    lines.push(format!("{name} is an abbreviation for `{exp}`"));
                    found = true;
                }
            }
            if (!found || show_all) && self.custom_defs.contains_key(name) {
                lines.push(format!("{name} is a custom command (def)"));
                found = true;
            }
            if (!found || show_all)
                && (self.registry.get(name).is_some() || is_shell_builtin_name(name))
            {
                lines.push(format!("{name} is a shell builtin"));
                found = true;
            }
            if (!found || show_all) && self.has_auto_function(name) {
                lines.push(format!("{name} is an Auto function"));
                found = true;
            }
            if !found || show_all {
                let ext_matches = crate::cmd::commands::which::find_in_path_with_env(
                    name,
                    path_var.as_deref(),
                    pathext_var.as_deref(),
                );
                for m in ext_matches {
                    lines.push(format!("{name} is {m}"));
                    found = true;
                    if !show_all {
                        break;
                    }
                }
            }

            if !found {
                lines.push(format!("{name}: not found"));
                any_missing = true;
            }
        }

        self.last_exit_code = if any_missing { 1 } else { 0 };
        Ok(Some(lines.join("\n")))
    }

    /// PLAN-104: `kill [-s SIG | -SIG] <pid | %job_id>...` — signal processes or jobs.
    pub(super) fn cmd_kill(&mut self, args: &[String]) -> Result<Option<String>> {
        if args.is_empty() {
            self.last_exit_code = 1;
            miette::bail!("kill: usage: kill [-s SIG | -SIG] <pid | %job_id>...");
        }

        let mut sig = KillSignal::Term;
        let mut idx = 0;
        if let Some(first) = args.first() {
            if first == "-s" {
                let sig_name = args
                    .get(1)
                    .ok_or_else(|| miette::miette!("kill: -s requires a signal name"))?;
                sig = parse_kill_signal(sig_name)?;
                idx = 2;
            } else if first.starts_with('-') && first.len() > 1 && first != "--" {
                sig = parse_kill_signal(&first[1..])?;
                idx = 1;
            }
        }
        if args.get(idx).map(String::as_str) == Some("--") {
            idx += 1;
        }
        let targets = &args[idx..];
        if targets.is_empty() {
            self.last_exit_code = 1;
            miette::bail!("kill: missing target pid or %job_id");
        }

        let mut messages = Vec::new();
        let mut had_error = false;
        for target in targets {
            if let Some(job_str) = target.strip_prefix('%') {
                let Ok(job_id) = job_str.parse::<u32>() else {
                    messages.push(format!("kill: invalid job id: {target}"));
                    had_error = true;
                    continue;
                };
                let res = match sig {
                    KillSignal::Stop => self.jobs.suspend_job(job_id).map(|_| format!("[{job_id}] Stopped")),
                    KillSignal::Cont => self.jobs.resume_job(job_id).map(|_| format!("[{job_id}] Continued")),
                    _ => self.jobs.kill_job(job_id),
                };
                match res {
                    Ok(msg) => {
                        if !msg.is_empty() {
                            messages.push(msg);
                        }
                    }
                    Err(e) => {
                        messages.push(format!("kill: {e}"));
                        had_error = true;
                    }
                }
            } else if let Ok(pid) = target.parse::<u32>() {
                if pid == 0 || pid > i32::MAX as u32 {
                    messages.push(format!("kill: invalid pid: {pid}"));
                    had_error = true;
                    continue;
                }
                if let Err(e) = send_signal_to_pid(pid, sig) {
                    messages.push(format!("kill: ({pid}) - {e}"));
                    had_error = true;
                }
            } else {
                messages.push(format!("kill: invalid target: {target}"));
                had_error = true;
            }
        }

        self.last_exit_code = if had_error { 1 } else { 0 };
        if messages.is_empty() {
            Ok(None)
        } else {
            Ok(Some(messages.join("\n")))
        }
    }

    /// PLAN-104: `read [-p <prompt>] [var_name]` — read one line from stdin.
    pub(super) fn cmd_read(&mut self, args: &[&str]) -> Result<Option<String>> {
        let stdin = std::io::stdin();
        let mut handle = stdin.lock();
        self.read_from_reader(args, &mut handle)
    }

    /// Testable core for `read [-p <prompt>] [var_name]`.
    pub(super) fn read_from_reader(
        &mut self,
        args: &[&str],
        reader: &mut impl std::io::BufRead,
    ) -> Result<Option<String>> {
        use std::io::Write;
        let mut prompt: Option<&str> = None;
        let mut var_name = "REPLY";
        let mut idx = 0;
        while idx < args.len() {
            if args[idx] == "-p" {
                let p = args
                    .get(idx + 1)
                    .ok_or_else(|| miette::miette!("read: -p requires a prompt string"))?;
                prompt = Some(p);
                idx += 2;
            } else {
                var_name = args[idx];
                break;
            }
        }
        if let Some(p) = prompt {
            print!("{p}");
            let _ = std::io::stdout().flush();
        }
        let mut line = String::new();
        let n = reader.read_line(&mut line).into_diagnostic()?;
        if n == 0 {
            self.last_exit_code = 1;
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]).to_string();
        self.vars.set_local(var_name.to_string(), trimmed);
        self.last_exit_code = 0;
        Ok(None)
    }

    /// PLAN-104: `time <command...>` — measure wall-clock execution time.
    pub(super) fn cmd_time(&mut self, rest: &str) -> Result<Option<String>> {
        let rest = rest.trim();
        if rest.is_empty() {
            eprintln!("real\t0.000s");
            self.last_exit_code = 0;
            return Ok(None);
        }
        let start = std::time::Instant::now();
        let result = self.execute_inner(rest);
        let elapsed = start.elapsed();
        eprintln!("\nreal\t{:.3}s", elapsed.as_secs_f64());
        result
    }

    /// PLAN-104: `eval <args...>` — execute joined arguments in the current shell.
    pub(super) fn cmd_eval(&mut self, args: &[&str]) -> Result<Option<String>> {
        let joined = args.join(" ");
        let trimmed = joined.trim();
        if trimmed.is_empty() {
            self.last_exit_code = 0;
            return Ok(None);
        }
        self.execute_inner(trimmed)
    }

    /// PLAN-104: `exec <cmd> [args...]` — replace shell process (Unix) or
    /// run and request REPL exit with the child's status (Windows).
    pub(super) fn cmd_exec(&mut self, args: &[String]) -> Result<Option<String>> {
        if args.is_empty() {
            self.last_exit_code = 0;
            return Ok(None);
        }
        let exec_cmd = &args[0];
        let exec_args: Vec<String> = args[1..].to_vec();
        let raw_tail = args.join(" ");
        let audit_cmd = format!("exec {raw_tail}");
        self.check_redirect_targets(&raw_tail)?;

        // Check `exec` itself against explicit deny list and check target command as external.
        if self.policy.deny.iter().any(|d| d == "exec") {
            let reason = format!("security: command 'exec' is in deny list");
            if !self.suppress_denial_print {
                eprintln!("Error: {reason}");
            }
            self.last_exit_code = 1;
            self.last_denial = Some(reason.clone());
            self.policy.audit(&ash_core::security::AuditRecord {
                command: audit_cmd,
                timestamp: chrono::Utc::now().to_rfc3339(),
                decision: "denied".into(),
                exit_code: Some(1),
                reason: Some(reason),
            });
            return Ok(None);
        }
        if !self.check_policy_and_audit(&audit_cmd, exec_cmd, &exec_args, true) {
            return Ok(None);
        }

        let mut cmd = ash_core::cmd::external::build_direct_command(
            exec_cmd,
            &exec_args,
            &self.current_dir,
            &self.process_env(),
        );

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let err = cmd.exec();
            self.last_exit_code = 127;
            Err(miette::miette!("exec: {exec_cmd}: {err}"))
        }

        #[cfg(windows)]
        {
            let status = cmd
                .status()
                .map_err(|e| miette::miette!("exec: {exec_cmd}: {e}"))?;
            let code = status.code().unwrap_or(1);
            self.last_exit_code = code;
            self.host.request_exit(code);
            Ok(None)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KillSignal {
    Hup,
    Int,
    Kill,
    Term,
    Stop,
    Cont,
    Number(i32),
}

fn parse_kill_signal(raw: &str) -> Result<KillSignal> {
    let upper = raw.trim().to_ascii_uppercase();
    let stripped = upper.strip_prefix("SIG").unwrap_or(&upper);
    match stripped {
        "HUP" | "1" => Ok(KillSignal::Hup),
        "INT" | "2" => Ok(KillSignal::Int),
        "KILL" | "9" => Ok(KillSignal::Kill),
        "TERM" | "15" => Ok(KillSignal::Term),
        "STOP" => Ok(KillSignal::Stop),
        "CONT" => Ok(KillSignal::Cont),
        other => {
            if let Ok(n) = other.parse::<i32>() {
                #[cfg(any(
                    target_os = "macos",
                    target_os = "ios",
                    target_os = "freebsd",
                    target_os = "openbsd",
                    target_os = "netbsd"
                ))]
                match n {
                    17 => return Ok(KillSignal::Stop),
                    19 => return Ok(KillSignal::Cont),
                    _ => {}
                }
                #[cfg(not(any(
                    target_os = "macos",
                    target_os = "ios",
                    target_os = "freebsd",
                    target_os = "openbsd",
                    target_os = "netbsd"
                )))]
                match n {
                    19 => return Ok(KillSignal::Stop),
                    18 => return Ok(KillSignal::Cont),
                    _ => {}
                }
                Ok(KillSignal::Number(n))
            } else {
                miette::bail!("kill: unknown signal: {raw}")
            }
        }
    }
}

#[cfg(unix)]
fn send_signal_to_pid(pid: u32, sig: KillSignal) -> Result<()> {
    if pid == 0 || pid > i32::MAX as u32 {
        miette::bail!("invalid pid: {pid}");
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    const SIGSTOP: i32 = 17;
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    const SIGSTOP: i32 = 19;

    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    const SIGCONT: i32 = 19;
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    const SIGCONT: i32 = 18;

    let sig_num = match sig {
        KillSignal::Hup => 1,
        KillSignal::Int => 2,
        KillSignal::Kill => 9,
        KillSignal::Term => 15,
        KillSignal::Stop => SIGSTOP,
        KillSignal::Cont => SIGCONT,
        KillSignal::Number(n) => n,
    };
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let ret = unsafe { kill(pid as i32, sig_num) };
    if ret != 0 {
        miette::bail!("{}", std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn send_signal_to_pid(pid: u32, sig: KillSignal) -> Result<()> {
    match sig {
        KillSignal::Stop => return crate::job::platform::suspend_pids(&[pid]),
        KillSignal::Cont => return crate::job::platform::resume_pids(&[pid]),
        KillSignal::Number(0) => {
            // Signal 0 checks whether the process exists without terminating it.
            const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
            extern "system" {
                fn OpenProcess(
                    dwDesiredAccess: u32,
                    bInheritHandle: i32,
                    dwProcessId: u32,
                ) -> *mut std::ffi::c_void;
                fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;
            }
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if handle.is_null() {
                miette::bail!("{}", std::io::Error::last_os_error());
            }
            unsafe { CloseHandle(handle) };
            return Ok(());
        }
        _ => {}
    }
    const PROCESS_TERMINATE: u32 = 0x0001;
    extern "system" {
        fn OpenProcess(
            dwDesiredAccess: u32,
            bInheritHandle: i32,
            dwProcessId: u32,
        ) -> *mut std::ffi::c_void;
        fn TerminateProcess(hProcess: *mut std::ffi::c_void, uExitCode: u32) -> i32;
        fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;
    }
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        miette::bail!("{}", std::io::Error::last_os_error());
    }
    let ok = unsafe { TerminateProcess(handle, 1) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        miette::bail!("{}", std::io::Error::last_os_error());
    }
    Ok(())
}

fn validate_hook_event(event: &str) -> Result<()> {
    match event {
        "chdir" | "preexec" | "precmd" => Ok(()),
        other => Err(miette::miette!(
            "hook: unknown event '{}'. Valid events: chdir, preexec, precmd",
            other
        )),
    }
}

fn validate_hook_fn_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let valid_first = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let valid_rest = chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid_first || !valid_rest {
        miette::bail!(
            "hook: invalid function name '{}' (expected ASCII identifier [A-Za-z_][A-Za-z0-9_]*)",
            name
        );
    }
    Ok(())
}

pub(super) fn escape_auto_hook_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn is_shell_builtin_name(name: &str) -> bool {
    matches!(
        name,
        "cd" | "pwd" | "echo" | "help" | "clear" | "exit" | "quit"
            | "alias" | "unalias" | "abbr" | "source" | "." | "set" | "export"
            | "unset" | "use" | "jobs" | "fg" | "bg" | "disown" | "wait"
            | "suspend" | "overlay" | "env-conv" | "history" | "up" | "u" | "b"
            | "pushd" | "popd" | "dirs" | "hook" | "config" | "bind"
            | "completions" | "def" | "env" | "env.path" | "path" | "type"
            | "which" | "command" | "true" | "false" | "kill" | "read"
            | "time" | "eval" | "exec" | "bridge" | "z" | "zi"
    )
}
