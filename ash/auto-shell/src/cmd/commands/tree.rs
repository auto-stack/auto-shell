//! `tree` command — cross-platform `.gitignore`-aware directory tree with
//! depth/entry budgets and optional structured table output (PLAN-100).

use std::fs;
use std::path::Path;

use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use glob::Pattern;
use miette::{IntoDiagnostic, Result};
use serde::{Deserialize, Serialize};

use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};

#[derive(Debug, Clone)]
pub(crate) struct IgnoreRule {
    pattern: Pattern,
    dir_only: bool,
    anchored: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct IgnoreRules {
    rules: Vec<IgnoreRule>,
}

impl IgnoreRules {
    pub(crate) fn load_from_dir(dir: &Path) -> Self {
        let mut out = Self::default();
        let gi = dir.join(".gitignore");
        if let Ok(raw) = fs::read_to_string(&gi) {
            out.extend_from_str(&raw);
        }
        out
    }

    pub(crate) fn extend_from_str(&mut self, content: &str) {
        for raw_line in content.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
                continue;
            }
            let dir_only = trimmed.ends_with('/');
            let mut pat_str = trimmed.trim_end_matches('/');
            let anchored = pat_str.starts_with('/');
            if anchored {
                pat_str = pat_str.trim_start_matches('/');
            }
            if pat_str.is_empty() {
                continue;
            }
            if let Ok(pattern) = Pattern::new(pat_str) {
                self.rules.push(IgnoreRule {
                    pattern,
                    dir_only,
                    anchored,
                });
            }
        }
    }

    pub(crate) fn is_ignored(&self, rel_slash: &str, name: &str, is_dir: bool) -> bool {
        if name == ".git" {
            return true;
        }
        for rule in &self.rules {
            if rule.dir_only && !is_dir {
                continue;
            }
            if rule.anchored || rule.pattern.as_str().contains('/') {
                if rule.pattern.matches(rel_slash) {
                    return true;
                }
            } else if rule.pattern.matches(name) {
                return true;
            }
        }
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeEntry {
    pub path: String,
    pub name: String,
    #[serde(rename = "type")]
    pub entry_type: String,
    pub depth: usize,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeOutput {
    pub root: String,
    pub rendered: String,
    pub entries: Vec<TreeEntry>,
    pub total_entries: usize,
    pub truncated: bool,
}

pub fn run_tree_structured(
    root: &Path,
    max_depth: usize,
    max_entries: usize,
    show_all: bool,
    respect_gitignore: bool,
) -> Result<TreeOutput> {
    if !root.exists() {
        miette::bail!("tree: {}: No such file or directory", root.display());
    }
    if !root.is_dir() {
        miette::bail!("tree: {}: Not a directory", root.display());
    }

    let rules = if respect_gitignore {
        IgnoreRules::load_from_dir(root)
    } else {
        IgnoreRules::default()
    };

    let mut entries = Vec::new();
    let mut rendered = format!("{}\n", root.display());
    let mut truncated = false;

    #[allow(clippy::too_many_arguments)]
    fn walk(
        dir: &Path,
        rel_prefix: &str,
        prefix_str: &str,
        depth: usize,
        max_depth: usize,
        max_entries: usize,
        show_all: bool,
        respect_gitignore: bool,
        base_rules: &IgnoreRules,
        entries: &mut Vec<TreeEntry>,
        rendered: &mut String,
        truncated: &mut bool,
    ) -> Result<()> {
        if depth > max_depth || *truncated {
            return Ok(());
        }

        let mut local_rules = base_rules.clone();
        if respect_gitignore && depth > 1 {
            let sub_gi = dir.join(".gitignore");
            if let Ok(raw) = fs::read_to_string(&sub_gi) {
                local_rules.extend_from_str(&raw);
            }
        }

        let mut children = Vec::new();
        for item in fs::read_dir(dir).into_diagnostic()?.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                continue;
            }
            if !show_all && name.starts_with('.') {
                continue;
            }
            let Ok(ft) = item.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let is_dir = ft.is_dir();
            let rel = if rel_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_prefix}/{name}")
            };
            if respect_gitignore && local_rules.is_ignored(&rel, &name, is_dir) {
                continue;
            }
            let size = if is_dir {
                0
            } else {
                item.metadata().map(|m| m.len()).unwrap_or(0)
            };
            children.push((name, rel, item.path(), is_dir, size));
        }

        children.sort_by(|a, b| b.3.cmp(&a.3).then(a.0.cmp(&b.0)));

        let total = children.len();
        for (idx, (name, rel, path, is_dir, size)) in children.into_iter().enumerate() {
            if entries.len() >= max_entries {
                *truncated = true;
                rendered.push_str(&format!("{prefix_str}... (truncated at {max_entries} entries)\n"));
                break;
            }
            let is_last = idx + 1 == total;
            let connector = if is_last { "└── " } else { "├── " };
            let display_name = if is_dir { format!("{name}/") } else { name.clone() };
            rendered.push_str(&format!("{prefix_str}{connector}{display_name}\n"));

            entries.push(TreeEntry {
                path: rel.clone(),
                name,
                entry_type: if is_dir { "dir" } else { "file" }.to_string(),
                depth,
                size,
            });

            if is_dir && depth < max_depth {
                let next_prefix = if is_last {
                    format!("{prefix_str}    ")
                } else {
                    format!("{prefix_str}│   ")
                };
                walk(
                    &path,
                    &rel,
                    &next_prefix,
                    depth + 1,
                    max_depth,
                    max_entries,
                    show_all,
                    respect_gitignore,
                    &local_rules,
                    entries,
                    rendered,
                    truncated,
                )?;
                if *truncated {
                    break;
                }
            }
        }
        Ok(())
    }

    walk(
        root,
        "",
        "",
        1,
        max_depth,
        max_entries,
        show_all,
        respect_gitignore,
        &rules,
        &mut entries,
        &mut rendered,
        &mut truncated,
    )?;

    let total_entries = entries.len();
    Ok(TreeOutput {
        root: root.display().to_string(),
        rendered,
        entries,
        total_entries,
        truncated,
    })
}

pub struct TreeCommand;

impl Command for TreeCommand {
    fn name(&self) -> &str {
        "tree"
    }

    fn signature(&self) -> Signature {
        Signature::new("tree", "Display directory tree with depth/entry budgets and .gitignore support")
            .optional("path", "Directory path (default: .)")
            .option_with_short("depth", 'd', "Maximum directory depth (default: 4)")
            .option_with_short("max-entries", 'm', "Maximum entries to return (default: 200)")
            .flag_with_short("all", 'a', "Include hidden files (except .git)")
            .flag("no-ignore", "Do not filter files using .gitignore")
            .flag("table", "Emit structured table rows instead of ASCII tree text")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        _input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let path_arg = args.positionals.first().map(String::as_str).unwrap_or(".");
        let resolved = shell.resolve_path(path_arg, false)?;
        let depth = args
            .get_option("depth")
            .map(|s| s.parse::<usize>())
            .transpose()
            .map_err(|_| miette::miette!("tree: invalid --depth value"))?
            .unwrap_or(4);
        let max_entries = args
            .get_option("max-entries")
            .map(|s| s.parse::<usize>())
            .transpose()
            .map_err(|_| miette::miette!("tree: invalid --max-entries value"))?
            .unwrap_or(200);
        let show_all = args.has_flag("all");
        let respect_gitignore = !args.has_flag("no-ignore");
        let output = run_tree_structured(&resolved, depth, max_entries, show_all, respect_gitignore)?;

        if args.has_flag("table") {
            let rows: Vec<Value> = output
                .entries
                .into_iter()
                .map(|e| {
                    let mut obj = Obj::new();
                    obj.set("path", Value::str(e.path));
                    obj.set("name", Value::str(e.name));
                    obj.set("type", Value::str(e.entry_type));
                    obj.set("depth", Value::Int(e.depth as i32));
                    obj.set("size", Value::I64(e.size as i64));
                    Value::Obj(Box::new(obj))
                })
                .collect();
            Ok(PipelineData::from_value(Value::Array(Array { values: rows })))
        } else {
            Ok(PipelineData::from_text(output.rendered))
        }
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let data = self.run(args, crate::cmd::pipeline_convert::atom_to_pipeline_data(input), shell)?;
        match data {
            PipelineData::Value(val) => {
                Ok(AtomPipeline::from_atom(Atom::new(val, AtomType::Table)))
            }
            PipelineData::Text(t) => Ok(AtomPipeline::text(t)),
            _ => Ok(AtomPipeline::empty()),
        }
    }
}
