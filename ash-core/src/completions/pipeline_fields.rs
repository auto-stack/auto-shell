//! Pipeline `AtomType` field-name completion (PLAN-090 T-03).
//!
//! Infers the upstream pipeline schema (from `ls`, `ps`, `sys`, `grep`, `wc`,
//! `find`, `du`, `stat`, `history`, `env`, `path`, narrowed by intermediate
//! `select` stages) and completes `.field` / `field` in downstream stages like
//! `filter .<Tab>`, `where <Tab>`, `sort .<Tab>`, `select <Tab>`, `each <Tab>`,
//! `group-by .<Tab>`, `sum .<Tab>`, etc.

use crate::pipeline::AtomType;

use super::{Completion, CompletionKind};

/// Schema metadata for a single field on a structured `AtomType` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldSpec {
    pub name: &'static str,
    pub ty: &'static str,
    pub description: &'static str,
}

const FILE_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "name", ty: "str", description: "File or directory name" },
    FieldSpec { name: "type", ty: "str", description: "Entry type (file/dir/symlink)" },
    FieldSpec { name: "size", ty: "int", description: "Size in bytes" },
    FieldSpec { name: "modified", ty: "str", description: "Last modified timestamp" },
    FieldSpec { name: "permissions", ty: "str", description: "File permissions" },
];

const PROCESS_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "pid", ty: "int", description: "Process ID" },
    FieldSpec { name: "ppid", ty: "int", description: "Parent process ID" },
    FieldSpec { name: "name", ty: "str", description: "Process name" },
    FieldSpec { name: "status", ty: "str", description: "Process status" },
    FieldSpec { name: "cpu", ty: "float", description: "CPU usage %" },
    FieldSpec { name: "mem", ty: "int", description: "Memory usage bytes" },
    FieldSpec { name: "command", ty: "str", description: "Command line" },
];

const DISK_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "device", ty: "str", description: "Device identifier" },
    FieldSpec { name: "fs", ty: "str", description: "Filesystem type" },
    FieldSpec { name: "mount", ty: "str", description: "Mount point" },
    FieldSpec { name: "total", ty: "int", description: "Total bytes" },
    FieldSpec { name: "free", ty: "int", description: "Free bytes" },
    FieldSpec { name: "removable", ty: "bool", description: "Removable media flag" },
];

const CPU_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "name", ty: "str", description: "CPU name" },
    FieldSpec { name: "brand", ty: "str", description: "CPU brand" },
    FieldSpec { name: "frequency", ty: "int", description: "Frequency (MHz)" },
    FieldSpec { name: "cores", ty: "int", description: "Core count" },
    FieldSpec { name: "usage", ty: "float", description: "CPU usage %" },
];

const MEMORY_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "total", ty: "int", description: "Total memory bytes" },
    FieldSpec { name: "free", ty: "int", description: "Free memory bytes" },
    FieldSpec { name: "available", ty: "int", description: "Available memory bytes" },
    FieldSpec { name: "used", ty: "int", description: "Used memory bytes" },
    FieldSpec { name: "usage_percent", ty: "float", description: "Memory usage %" },
];

const MATCH_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "file", ty: "str", description: "Matched file path" },
    FieldSpec { name: "line", ty: "int", description: "1-based line number" },
    FieldSpec { name: "line_number", ty: "int", description: "1-based line number" },
    FieldSpec { name: "text", ty: "str", description: "Matched line text" },
];

const COUNT_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "lines", ty: "int", description: "Line count" },
    FieldSpec { name: "words", ty: "int", description: "Word count" },
    FieldSpec { name: "bytes", ty: "int", description: "Byte count" },
    FieldSpec { name: "chars", ty: "int", description: "Character count" },
    FieldSpec { name: "file", ty: "str", description: "Source file" },
];

const FIND_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "path", ty: "str", description: "Matched path" },
    FieldSpec { name: "name", ty: "str", description: "Entry name" },
    FieldSpec { name: "type", ty: "str", description: "Entry type" },
    FieldSpec { name: "size", ty: "int", description: "Size in bytes" },
];

const DU_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "path", ty: "str", description: "Directory/file path" },
    FieldSpec { name: "size", ty: "str", description: "Formatted size" },
    FieldSpec { name: "bytes", ty: "int", description: "Size in bytes" },
];

const HISTORY_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "id", ty: "int", description: "History entry ID" },
    FieldSpec { name: "command", ty: "str", description: "Executed command" },
    FieldSpec { name: "cwd", ty: "str", description: "Working directory" },
    FieldSpec { name: "exit_code", ty: "int", description: "Process exit code" },
    FieldSpec { name: "duration_ms", ty: "int", description: "Duration in milliseconds" },
    FieldSpec { name: "session_id", ty: "int", description: "REPL session ID" },
    FieldSpec { name: "timestamp", ty: "str", description: "Execution timestamp" },
];

const ENV_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "name", ty: "str", description: "Variable name" },
    FieldSpec { name: "value", ty: "str", description: "Variable value" },
    FieldSpec { name: "exported", ty: "bool", description: "Exported to child processes" },
];

const PATH_FIELDS: &[FieldSpec] = &[
    FieldSpec { name: "index", ty: "int", description: "0-based PATH index" },
    FieldSpec { name: "path", ty: "str", description: "Directory path" },
    FieldSpec { name: "exists", ty: "bool", description: "Directory exists on disk" },
    FieldSpec { name: "duplicate", ty: "bool", description: "Duplicate PATH entry" },
];

/// Return known field schemas for a semantic `AtomType`.
pub fn schema_for_atom_type(atom_type: AtomType) -> &'static [FieldSpec] {
    match atom_type {
        AtomType::FileList | AtomType::FileEntry => FILE_FIELDS,
        AtomType::ProcessList | AtomType::ProcessEntry => PROCESS_FIELDS,
        AtomType::DiskEntry => DISK_FIELDS,
        AtomType::CpuInfo => CPU_FIELDS,
        AtomType::MemoryInfo => MEMORY_FIELDS,
        AtomType::MatchList => MATCH_FIELDS,
        AtomType::CountResult => COUNT_FIELDS,
        _ => &[],
    }
}

/// Infer the output fields produced by the pipeline prefix before the last `|`.
pub fn infer_upstream_fields(before_last_pipe: &str) -> Option<Vec<FieldSpec>> {
    let stages: Vec<&str> = before_last_pipe
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if stages.is_empty() {
        return None;
    }

    let first_parts: Vec<&str> = stages[0].split_whitespace().collect();
    let head_cmd = first_parts.first().copied()?;
    let mut fields: Vec<FieldSpec> = match head_cmd {
        "ls" | "l" => schema_for_atom_type(AtomType::FileList).to_vec(),
        "ps" => schema_for_atom_type(AtomType::ProcessList).to_vec(),
        "sys" => match first_parts.get(1).copied() {
            Some("disks") => schema_for_atom_type(AtomType::DiskEntry).to_vec(),
            Some("cpu") => schema_for_atom_type(AtomType::CpuInfo).to_vec(),
            Some("mem") => schema_for_atom_type(AtomType::MemoryInfo).to_vec(),
            _ => return None,
        },
        "grep" => schema_for_atom_type(AtomType::MatchList).to_vec(),
        "wc" => schema_for_atom_type(AtomType::CountResult).to_vec(),
        "find" => FIND_FIELDS.to_vec(),
        "du" => DU_FIELDS.to_vec(),
        "stat" => FILE_FIELDS.to_vec(),
        "history" => HISTORY_FIELDS.to_vec(),
        "env" => ENV_FIELDS.to_vec(),
        "path" => PATH_FIELDS.to_vec(),
        _ => return None,
    };

    // Walk intermediate stages: `select` narrows visible fields; `grep` produces MatchList.
    for stage in &stages[1..] {
        let parts: Vec<&str> = stage.split_whitespace().collect();
        let Some(&cmd) = parts.first() else {
            continue;
        };
        if cmd == "select" && parts.len() > 1 {
            let selected: Vec<&str> = parts[1..]
                .iter()
                .map(|s| s.trim_start_matches('.'))
                .collect();
            let narrowed: Vec<FieldSpec> = fields
                .iter()
                .copied()
                .filter(|f| selected.contains(&f.name))
                .collect();
            if !narrowed.is_empty() {
                fields = narrowed;
            }
        } else if cmd == "grep" {
            fields = schema_for_atom_type(AtomType::MatchList).to_vec();
        }
    }

    Some(fields)
}

/// Complete field names in a field-aware downstream pipeline stage.
/// Returns `None` when the cursor is not in a field-completion position or the
/// upstream command has no known structured schema.
pub fn complete_pipeline_fields(before_cursor: &str) -> Option<Vec<Completion>> {
    let pipe_idx = before_cursor.rfind('|')?;
    let upstream = &before_cursor[..pipe_idx];
    let after_pipe = &before_cursor[pipe_idx + 1..];
    let ends_with_space = after_pipe.ends_with(char::is_whitespace);
    let trimmed = after_pipe.trim_start();
    if trimmed.is_empty() {
        return None;
    }

    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    let (dot_mode, prefix) = detect_field_target(&parts, ends_with_space)?;

    let fields = infer_upstream_fields(upstream)?;
    let mut out = Vec::new();
    for field in fields {
        if field.name.starts_with(prefix) {
            let replacement = if dot_mode {
                format!(".{}", field.name)
            } else {
                field.name.to_string()
            };
            out.push(Completion::with_description(
                replacement.clone(),
                replacement,
                format!("{} — {}", field.ty, field.description),
                CompletionKind::Variable,
            ));
        }
    }
    Some(out)
}

fn detect_field_target<'a>(parts: &[&'a str], ends_with_space: bool) -> Option<(bool, &'a str)> {
    if parts.is_empty() {
        return None;
    }

    // Bare `.field` stage: `ls | .si`
    if parts.len() == 1 && !ends_with_space && parts[0].starts_with('.') {
        return Some((true, &parts[0][1..]));
    }

    let cmd = parts[0];
    let current = if ends_with_space {
        ""
    } else {
        parts.last().copied().unwrap_or("")
    };

    // Dot-prefix DSL stages (`filter .f`, `sort .f`, `group-by .f`, `sum .f`, etc.)
    if matches!(cmd, "filter" | "group-by" | "sum" | "avg" | "min" | "max") {
        if ends_with_space && parts.len() == 1 {
            return Some((true, ""));
        }
        if !ends_with_space && current.starts_with('.') {
            return Some((true, &current[1..]));
        }
        if ends_with_space && matches!(current, "&&" | "||") {
            return Some((true, ""));
        }
        return None;
    }

    // Dual-style commands (`where`, `select`, `get`, `each`, `update`, `insert`, `sort`, etc.)
    if matches!(
        cmd,
        "where"
            | "select"
            | "get"
            | "each"
            | "par-each"
            | "update"
            | "insert"
            | "sort"
            | "reject"
            | "rename"
            | "compact"
            | "default"
            | "upsert"
            | "flatten"
            | "join"
    ) {
        if !ends_with_space && current.starts_with('.') {
            return Some((true, &current[1..]));
        }
        let is_first_arg = (parts.len() == 1 && ends_with_space)
            || (parts.len() == 2 && !ends_with_space);
        let multi_field_cmd = cmd == "select" || cmd == "get";
        if is_first_arg || multi_field_cmd {
            return Some((false, current));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_dot_fields_for_ls_and_ps() {
        let comps = complete_pipeline_fields("ls | filter .").unwrap();
        let names: Vec<&str> = comps.iter().map(|c| c.replacement.as_str()).collect();
        assert!(names.contains(&".name"));
        assert!(names.contains(&".size"));

        let filtered = complete_pipeline_fields("ls | filter .si").unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].replacement, ".size");

        let ps_comps = complete_pipeline_fields("ps | sort .c").unwrap();
        let ps_names: Vec<&str> = ps_comps.iter().map(|c| c.replacement.as_str()).collect();
        assert!(ps_names.contains(&".cpu"));
        assert!(ps_names.contains(&".command"));
    }

    #[test]
    fn select_narrows_downstream_fields_and_history_works() {
        let narrowed = complete_pipeline_fields("ls | select name size | where ").unwrap();
        let names: Vec<&str> = narrowed.iter().map(|c| c.replacement.as_str()).collect();
        assert_eq!(names, vec!["name", "size"]);

        let hist = complete_pipeline_fields("history | filter .e").unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].replacement, ".exit_code");
    }

    #[test]
    fn unknown_upstream_returns_none() {
        assert!(complete_pipeline_fields("echo hi | filter .").is_none());
    }
}
