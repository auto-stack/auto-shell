//! `search` command — `.gitignore`-aware cross-platform code search with
//! glob filtering, binary skipping, and structured `MatchList` output (PLAN-100).

use std::fs;
use std::path::Path;

use ash_core::pipeline::{Atom, AtomPipeline, AtomType};
use auto_val::{Array, Obj, Value};
use glob::Pattern;
use miette::{IntoDiagnostic, Result};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::agent::spill::is_binary_bytes;
use crate::cmd::parser::ParsedArgs;
use crate::cmd::{Command, PipelineData, ShellContext, Signature};

use super::tree::IgnoreRules;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchMatch {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchOutput {
    pub pattern: String,
    pub root: String,
    pub matches: Vec<SearchMatch>,
    pub total_matches: usize,
    pub truncated: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn run_search_structured(
    root: &Path,
    pattern: &str,
    glob_filter: Option<&str>,
    ignore_case: bool,
    fixed_strings: bool,
    max_results: usize,
    respect_gitignore: bool,
) -> Result<SearchOutput> {
    if pattern.is_empty() {
        miette::bail!("search: pattern cannot be empty");
    }
    if !root.exists() {
        miette::bail!("search: {}: No such file or directory", root.display());
    }

    let regex_pat = if fixed_strings {
        regex::escape(pattern)
    } else {
        pattern.to_string()
    };
    let re = RegexBuilder::new(&regex_pat)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|e| miette::miette!("search: invalid regex '{pattern}': {e}"))?;

    let glob_pat = match glob_filter {
        Some(g) => Some(
            Pattern::new(g)
                .map_err(|e| miette::miette!("search: invalid glob '{g}': {e}"))?,
        ),
        None => None,
    };

    let mut matches = Vec::new();
    let mut truncated = false;

    if root.is_file() {
        search_single_file(
            root,
            &root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.display().to_string()),
            &re,
            max_results,
            &mut matches,
            &mut truncated,
        );
    } else {
        let base_rules = if respect_gitignore {
            IgnoreRules::load_from_dir(root)
        } else {
            IgnoreRules::default()
        };
        walk_and_search(
            root,
            "",
            &re,
            glob_pat.as_ref(),
            max_results,
            respect_gitignore,
            &base_rules,
            &mut matches,
            &mut truncated,
        )?;
    }

    let total_matches = matches.len();
    Ok(SearchOutput {
        pattern: pattern.to_string(),
        root: root.display().to_string(),
        matches,
        total_matches,
        truncated,
    })
}

fn search_single_file(
    path: &Path,
    rel_name: &str,
    re: &Regex,
    max_results: usize,
    matches: &mut Vec<SearchMatch>,
    truncated: &mut bool,
) {
    let Ok(bytes) = fs::read(path) else {
        return;
    };
    if is_binary_bytes(&bytes) {
        return;
    }
    let text = String::from_utf8_lossy(&bytes);
    for (idx, line) in text.lines().enumerate() {
        if let Some(m) = re.find(line) {
            if matches.len() >= max_results {
                *truncated = true;
                return;
            }
            matches.push(SearchMatch {
                file: rel_name.to_string(),
                line: idx + 1,
                column: m.start() + 1,
                text: line.to_string(),
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_and_search(
    dir: &Path,
    rel_prefix: &str,
    re: &Regex,
    glob_pat: Option<&Pattern>,
    max_results: usize,
    respect_gitignore: bool,
    base_rules: &IgnoreRules,
    matches: &mut Vec<SearchMatch>,
    truncated: &mut bool,
) -> Result<()> {
    if *truncated {
        return Ok(());
    }
    let mut local_rules = base_rules.clone();
    if respect_gitignore && !rel_prefix.is_empty() {
        let sub_gi = dir.join(".gitignore");
        if let Ok(raw) = fs::read_to_string(&sub_gi) {
            local_rules.extend_from_str(&raw);
        }
    }

    let mut entries: Vec<_> = fs::read_dir(dir)
        .into_diagnostic()?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        if *truncated {
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        if respect_gitignore && (name == "target" || name == "node_modules") {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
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
        if is_dir {
            walk_and_search(
                &entry.path(),
                &rel,
                re,
                glob_pat,
                max_results,
                respect_gitignore,
                &local_rules,
                matches,
                truncated,
            )?;
        } else if ft.is_file() {
            if let Some(pat) = glob_pat {
                if !pat.matches(&rel) && !pat.matches(&name) {
                    continue;
                }
            }
            search_single_file(&entry.path(), &rel, re, max_results, matches, truncated);
        }
    }
    Ok(())
}

pub struct SearchCommand;

impl Command for SearchCommand {
    fn name(&self) -> &str {
        "search"
    }

    fn signature(&self) -> Signature {
        Signature::new(
            "search",
            "Cross-platform .gitignore-aware code search returning MatchList",
        )
        .required("pattern", "Regex or fixed-string search pattern")
        .optional("path", "File or directory to search (default: .)")
        .flag_with_short("ignore-case", 'i', "Case-insensitive matching")
        .flag_with_short("fixed-strings", 'F', "Treat pattern as a literal string")
        .option_with_short("glob", 'g', "Only search files matching glob pattern")
        .option("max-results", "Maximum matches to return (default: 200)")
        .flag("no-ignore", "Do not filter files using .gitignore")
    }

    fn run(
        &self,
        args: &ParsedArgs,
        _input: PipelineData,
        shell: &mut dyn ShellContext,
    ) -> Result<PipelineData> {
        let Some(pattern) = args.positionals.first() else {
            miette::bail!("search: missing required <pattern>");
        };
        let path_arg = args.positionals.get(1).map(String::as_str).unwrap_or(".");
        let resolved = shell.resolve_path(path_arg, false)?;
        let ignore_case = args.has_flag("ignore-case");
        let fixed_strings = args.has_flag("fixed-strings");
        let glob_filter = args.get_option("glob").map(String::as_str);
        let max_results = args
            .get_option("max-results")
            .map(|s| s.parse::<usize>())
            .transpose()
            .map_err(|_| miette::miette!("search: invalid --max-results value"))?
            .unwrap_or(200);
        let respect_gitignore = !args.has_flag("no-ignore");

        let out = run_search_structured(
            &resolved,
            pattern,
            glob_filter,
            ignore_case,
            fixed_strings,
            max_results,
            respect_gitignore,
        )?;
        let rows: Vec<Value> = out
            .matches
            .into_iter()
            .map(|m| {
                let mut obj = Obj::new();
                obj.set("file", Value::str(m.file));
                obj.set("line", Value::Int(m.line as i32));
                obj.set("column", Value::Int(m.column as i32));
                obj.set("text", Value::str(m.text));
                Value::Obj(Box::new(obj))
            })
            .collect();
        Ok(PipelineData::from_value(Value::Array(Array { values: rows })))
    }

    fn run_atom(
        &self,
        args: &ParsedArgs,
        input: AtomPipeline,
        shell: &mut dyn ShellContext,
    ) -> Result<AtomPipeline> {
        let data = self.run(
            args,
            crate::cmd::pipeline_convert::atom_to_pipeline_data(input),
            shell,
        )?;
        match data {
            PipelineData::Value(val) => Ok(AtomPipeline::from_atom(Atom::new(
                val,
                AtomType::MatchList,
            ))),
            _ => Ok(AtomPipeline::empty()),
        }
    }
}
