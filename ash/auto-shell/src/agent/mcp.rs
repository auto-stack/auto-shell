//! Stdio JSON-RPC 2.0 & Model Context Protocol (MCP) Server (PLAN-097).
//!
//! Exposes a persistent stateful `AgentSession` (`cwd`, `env`, `overlay`,
//! `alias`, AV `PreparedSessionCache`) over newline-delimited JSON-RPC 2.0.

use std::io::{BufRead, BufReader, Write};

use miette::{IntoDiagnostic, Result};
use serde_json::{json, Value};

use crate::cmd::commands::patch::apply_patch;
use crate::cmd::commands::search::run_search_structured;
use crate::cmd::commands::tree::run_tree_structured;
use crate::cmd::ShellContext;

use super::describe::{describe_policy, describe_tools};
use super::{AgentSession, RunOverrides};

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

fn mcp_tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "ash_run",
                "description": "Execute a shell command or pipeline in the persistent ash session, returning Envelope v2 JSON (structured data, exit code, spill handle, secret redaction).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Command or pipeline to execute" },
                        "timeout_ms": { "type": "integer", "description": "Optional wall-clock timeout in ms" },
                        "idle_timeout_ms": { "type": "integer", "description": "Optional output-idle timeout in ms" },
                        "max_output_bytes": { "type": "integer", "description": "Optional inline stdout byte budget" },
                        "max_lines": { "type": "integer", "description": "Optional inline stdout line budget" },
                        "stdin_data": { "type": "string", "description": "Optional stdin payload for external commands" },
                        "track_side_effects": { "type": "boolean", "description": "Optional flag to track created/modified/deleted files in cwd" }
                    },
                    "required": ["command"]
                }
            },
            {
                "name": "ash_check",
                "description": "Statically analyze a command AST against SecurityPolicy without executing any side effects.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Command to pre-check" }
                    },
                    "required": ["command"]
                }
            },
            {
                "name": "ash_read_output",
                "description": "Paginate or grep a spilled long command output by output_id.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "output_id": { "type": "string", "description": "Output handle ID returned by ash_run" },
                        "offset": { "type": "integer", "description": "0-based starting line offset (default 0)" },
                        "limit": { "type": "integer", "description": "Maximum lines to return (default 100, max 2000)" },
                        "grep": { "type": "string", "description": "Optional case-insensitive regex/substring filter" }
                    },
                    "required": ["output_id"]
                }
            },
            {
                "name": "ash_describe_policy",
                "description": "Return the redacted capability summary of the active SecurityPolicy.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "ash_describe_tools",
                "description": "List all registered ash built-in commands and their schemas.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "format": { "type": "string", "description": "compact | mcp" }
                    }
                }
            },
            {
                "name": "ash_eval_script",
                "description": "Evaluate an AutoLang/AV script block in the persistent session.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "script": { "type": "string", "description": "AutoLang/AV script source" }
                    },
                    "required": ["script"]
                }
            },
            {
                "name": "ash_job_start",
                "description": "Start a managed background process in the persistent session, returning job_id and pid.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Single foreground command to run in the background" }
                    },
                    "required": ["command"]
                }
            },
            {
                "name": "ash_job_list",
                "description": "List all managed background jobs in this session.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "ash_job_status",
                "description": "Query the current state, exit code, and output counters of a managed job.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job_id": { "type": "string", "description": "Job handle ID returned by ash_job_start" }
                    },
                    "required": ["job_id"]
                }
            },
            {
                "name": "ash_job_tail",
                "description": "Incrementally read output lines from a managed background job starting at cursor.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job_id": { "type": "string", "description": "Job handle ID" },
                        "cursor": { "type": "integer", "description": "0-based line cursor (default 0)" },
                        "limit": { "type": "integer", "description": "Maximum lines to return (default 100, max 2000)" }
                    },
                    "required": ["job_id"]
                }
            },
            {
                "name": "ash_job_wait",
                "description": "Wait until a managed job emits a line matching until_pattern or exits, up to timeout_ms.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job_id": { "type": "string", "description": "Job handle ID" },
                        "until_pattern": { "type": "string", "description": "Optional regex pattern to wait for in job output" },
                        "timeout_ms": { "type": "integer", "description": "Maximum wait duration in ms (default 15000)" },
                        "from_cursor": { "type": "integer", "description": "Optional starting line cursor for pattern matching" }
                    },
                    "required": ["job_id"]
                }
            },
            {
                "name": "ash_job_send",
                "description": "Write text to the stdin pipe of a running managed background job.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job_id": { "type": "string", "description": "Job handle ID" },
                        "text": { "type": "string", "description": "Text payload to send to stdin" }
                    },
                    "required": ["job_id", "text"]
                }
            },
            {
                "name": "ash_job_kill",
                "description": "Terminate a managed background job and its entire process tree.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job_id": { "type": "string", "description": "Job handle ID" }
                    },
                    "required": ["job_id"]
                }
            },
            {
                "name": "ash_checkpoint_create",
                "description": "Create a transactional workspace snapshot (GitTree zero-index-pollution or DirCopy).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "label": { "type": "string", "description": "Optional human-readable label" },
                        "root": { "type": "string", "description": "Optional root directory (defaults to session cwd)" }
                    }
                }
            },
            {
                "name": "ash_checkpoint_list",
                "description": "List all saved checkpoints in this session's checkpoint store.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "ash_checkpoint_diff",
                "description": "Diff a saved checkpoint against the current filesystem state.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "checkpoint_id": { "type": "string", "description": "Checkpoint ID returned by ash_checkpoint_create" }
                    },
                    "required": ["checkpoint_id"]
                }
            },
            {
                "name": "ash_checkpoint_restore",
                "description": "Restore files to a saved checkpoint state (subject to SecurityPolicy).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "checkpoint_id": { "type": "string", "description": "Checkpoint ID returned by ash_checkpoint_create" }
                    },
                    "required": ["checkpoint_id"]
                }
            },
            {
                "name": "ash_checkpoint_drop",
                "description": "Delete a saved checkpoint snapshot from disk.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "checkpoint_id": { "type": "string", "description": "Checkpoint ID returned by ash_checkpoint_create" }
                    },
                    "required": ["checkpoint_id"]
                }
            },
            {
                "name": "ash_search",
                "description": "Cross-platform .gitignore-aware code search returning structured matches.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Regex or fixed-string search pattern" },
                        "path": { "type": "string", "description": "Optional directory or file path (defaults to cwd)" },
                        "glob": { "type": "string", "description": "Optional file glob filter (e.g. *.rs)" },
                        "ignore_case": { "type": "boolean", "description": "Case-insensitive matching" },
                        "fixed_strings": { "type": "boolean", "description": "Treat pattern as literal text" },
                        "max_results": { "type": "integer", "description": "Maximum matches (default 200)" },
                        "no_ignore": { "type": "boolean", "description": "Disable .gitignore filtering" }
                    },
                    "required": ["pattern"]
                }
            },
            {
                "name": "ash_tree",
                "description": "Cross-platform .gitignore-aware directory tree with depth and entry budgets.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Optional directory path (defaults to cwd)" },
                        "depth": { "type": "integer", "description": "Maximum directory depth (default 4)" },
                        "max_entries": { "type": "integer", "description": "Maximum entries (default 200)" },
                        "all": { "type": "boolean", "description": "Include hidden entries (except .git)" },
                        "no_ignore": { "type": "boolean", "description": "Disable .gitignore filtering" }
                    }
                }
            },
            {
                "name": "ash_patch",
                "description": "Deterministic file search-and-replace guarded by SecurityPolicy.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string", "description": "Target file path" },
                        "old": { "type": "string", "description": "Exact text to replace" },
                        "new": { "type": "string", "description": "Replacement text" },
                        "all": { "type": "boolean", "description": "Replace all occurrences instead of requiring unique match" },
                        "dry_run": { "type": "boolean", "description": "Validate without writing changes" }
                    },
                    "required": ["file", "old", "new"]
                }
            }
        ]
    })
}

fn call_tool(session: &mut AgentSession, name: &str, args: &Value) -> std::result::Result<(Value, bool), (i64, String)> {
    match name {
        "ash_run" => {
            let cmd = args
                .get("command")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'command'".to_string()))?;
            let overrides = RunOverrides {
                timeout_ms: args.get("timeout_ms").and_then(|v| v.as_u64()),
                idle_timeout_ms: args.get("idle_timeout_ms").and_then(|v| v.as_u64()),
                max_output_bytes: args
                    .get("max_output_bytes")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize),
                max_lines: args
                    .get("max_lines")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize),
                stdin_data: args
                    .get("stdin_data")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                track_side_effects: args.get("track_side_effects").and_then(|v| v.as_bool()),
            };
            let res = session.run(cmd, Some(overrides));
            let is_err = !matches!(res.status, super::envelope::AgentStatus::Success);
            let val = serde_json::to_value(&res).map_err(|e| (-32603, e.to_string()))?;
            Ok((val, is_err))
        }
        "ash_check" => {
            let cmd = args
                .get("command")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'command'".to_string()))?;
            let res = session.check(cmd);
            let val = serde_json::to_value(&res).map_err(|e| (-32603, e.to_string()))?;
            Ok((val, false))
        }
        "ash_read_output" => {
            let id = args
                .get("output_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'output_id'".to_string()))?;
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize;
            let grep = args.get("grep").and_then(|v| v.as_str());
            match session.read_output(id, offset, limit, grep) {
                Ok(res) => {
                    let val = serde_json::to_value(&res).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_describe_policy" => Ok((describe_policy(&session.shell), false)),
        "ash_describe_tools" => {
            let fmt = args
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("mcp");
            Ok((describe_tools(&session.shell, fmt), false))
        }
        "ash_eval_script" => {
            let script = args
                .get("script")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'script'".to_string()))?;
            let res = session.eval_script(script);
            let is_err = !matches!(res.status, super::envelope::AgentStatus::Success);
            let val = serde_json::to_value(&res).map_err(|e| (-32603, e.to_string()))?;
            Ok((val, is_err))
        }
        "ash_job_start" => {
            let cmd = args
                .get("command")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'command'".to_string()))?;
            match session.job_start(cmd) {
                Ok(info) => {
                    let val = serde_json::to_value(&info).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_job_list" => {
            let jobs = session.job_list();
            Ok((json!({ "jobs": jobs }), false))
        }
        "ash_job_status" => {
            let job_id = args
                .get("job_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'job_id'".to_string()))?;
            match session.job_status(job_id) {
                Ok(info) => {
                    let val = serde_json::to_value(&info).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_job_tail" => {
            let job_id = args
                .get("job_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'job_id'".to_string()))?;
            let cursor = args.get("cursor").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize;
            match session.job_tail(job_id, cursor, limit) {
                Ok(res) => {
                    let val = serde_json::to_value(&res).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_job_wait" => {
            let job_id = args
                .get("job_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'job_id'".to_string()))?;
            let until_pattern = args.get("until_pattern").and_then(|v| v.as_str());
            let timeout_ms = args
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(15_000);
            let from_cursor = args
                .get("from_cursor")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            match session.job_wait(job_id, until_pattern, timeout_ms, from_cursor) {
                Ok(res) => {
                    let val = serde_json::to_value(&res).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_job_send" => {
            let job_id = args
                .get("job_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'job_id'".to_string()))?;
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'text'".to_string()))?;
            match session.job_send(job_id, text) {
                Ok(info) => {
                    let val = serde_json::to_value(&info).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_job_kill" => {
            let job_id = args
                .get("job_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'job_id'".to_string()))?;
            match session.job_kill(job_id) {
                Ok(info) => {
                    let val = serde_json::to_value(&info).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_checkpoint_create" => {
            let label = args.get("label").and_then(|v| v.as_str());
            let root = args
                .get("root")
                .and_then(|v| v.as_str())
                .map(std::path::PathBuf::from);
            match session.checkpoint_create(label, root.as_deref()) {
                Ok(info) => {
                    let val = serde_json::to_value(&info).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_checkpoint_list" => match session.checkpoint_list() {
            Ok(list) => Ok((json!({ "checkpoints": list }), false)),
            Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
        },
        "ash_checkpoint_diff" => {
            let cp_id = args
                .get("checkpoint_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'checkpoint_id'".to_string()))?;
            match session.checkpoint_diff(cp_id) {
                Ok(diff) => {
                    let val = serde_json::to_value(&diff).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_checkpoint_restore" => {
            let cp_id = args
                .get("checkpoint_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'checkpoint_id'".to_string()))?;
            match session.checkpoint_restore(cp_id) {
                Ok(res) => {
                    let val = serde_json::to_value(&res).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_checkpoint_drop" => {
            let cp_id = args
                .get("checkpoint_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'checkpoint_id'".to_string()))?;
            match session.checkpoint_drop(cp_id) {
                Ok(()) => Ok((json!({ "dropped": true, "checkpoint_id": cp_id }), false)),
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_search" => {
            let pattern = args
                .get("pattern")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'pattern'".to_string()))?;
            let path_arg = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            let glob_filter = args.get("glob").and_then(|v| v.as_str());
            let ignore_case = args.get("ignore_case").and_then(|v| v.as_bool()).unwrap_or(false);
            let fixed_strings = args.get("fixed_strings").and_then(|v| v.as_bool()).unwrap_or(false);
            let max_results = args.get("max_results").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
            let no_ignore = args.get("no_ignore").and_then(|v| v.as_bool()).unwrap_or(false);

            if let Err(e) = session.shell.policy.check("search", &[], false) {
                return Ok((json!({ "error": format!("{e}") }), true));
            }
            let resolved = match ShellContext::resolve_path(&session.shell, path_arg, false) {
                Ok(p) => p,
                Err(e) => return Ok((json!({ "error": format!("{e}") }), true)),
            };
            match run_search_structured(
                &resolved,
                pattern,
                glob_filter,
                ignore_case,
                fixed_strings,
                max_results,
                !no_ignore,
            ) {
                Ok(out) => {
                    let val = serde_json::to_value(&out).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_tree" => {
            let path_arg = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(4) as usize;
            let max_entries = args.get("max_entries").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
            let show_all = args.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
            let no_ignore = args.get("no_ignore").and_then(|v| v.as_bool()).unwrap_or(false);

            if let Err(e) = session.shell.policy.check("tree", &[], false) {
                return Ok((json!({ "error": format!("{e}") }), true));
            }
            let resolved = match ShellContext::resolve_path(&session.shell, path_arg, false) {
                Ok(p) => p,
                Err(e) => return Ok((json!({ "error": format!("{e}") }), true)),
            };
            match run_tree_structured(&resolved, depth, max_entries, show_all, !no_ignore) {
                Ok(out) => {
                    let val = serde_json::to_value(&out).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        "ash_patch" => {
            let file_arg = args
                .get("file")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'file'".to_string()))?;
            let old = args
                .get("old")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'old'".to_string()))?;
            let new = args
                .get("new")
                .and_then(|v| v.as_str())
                .ok_or_else(|| (-32602, "missing string parameter 'new'".to_string()))?;
            let replace_all = args.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
            let dry_run = args.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);

            if let Err(e) = session.shell.policy.check("patch", &[], false) {
                return Ok((json!({ "error": format!("{e}") }), true));
            }
            let resolved = match ShellContext::resolve_path(&session.shell, file_arg, true) {
                Ok(p) => p,
                Err(e) => return Ok((json!({ "error": format!("{e}") }), true)),
            };
            match apply_patch(&resolved, old, new, replace_all, dry_run) {
                Ok(res) => {
                    let val = serde_json::to_value(&res).map_err(|e| (-32603, e.to_string()))?;
                    Ok((val, false))
                }
                Err(e) => Ok((json!({ "error": format!("{e}") }), true)),
            }
        }
        other => Err((-32602, format!("unknown tool: {other}"))),
    }
}

/// Handle a single JSON-RPC 2.0 / MCP request line.
/// Returns `None` for notifications (messages without `id`).
pub fn handle_jsonrpc_message(session: &mut AgentSession, line: &str) -> Option<Value> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let req: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return Some(jsonrpc_err(
                Value::Null,
                -32700,
                format!("Parse error: {e}"),
            ));
        }
    };

    let id = req.get("id").cloned();
    let Some(method) = req.get("method").and_then(|m| m.as_str()) else {
        return id.map(|i| jsonrpc_err(i, -32600, "Invalid Request: missing method"));
    };

    // Notifications (no `id`) must not emit a response.
    let Some(req_id) = id else {
        return None;
    };

    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => Some(jsonrpc_ok(
            req_id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "ash-agent",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }),
        )),
        "ping" => Some(jsonrpc_ok(req_id, json!({}))),
        "tools/list" => Some(jsonrpc_ok(req_id, mcp_tools_list())),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
                return Some(jsonrpc_err(req_id, -32602, "tools/call: missing params.name"));
            };
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match call_tool(session, name, &args) {
                Ok((structured, is_error)) => {
                    let text = serde_json::to_string(&structured).unwrap_or_default();
                    Some(jsonrpc_ok(
                        req_id,
                        json!({
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": structured,
                            "isError": is_error,
                        }),
                    ))
                }
                Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
            }
        }
        "ash/run" => match call_tool(session, "ash_run", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/check" => match call_tool(session, "ash_check", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/read_output" => match call_tool(session, "ash_read_output", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/describe_tools" => match call_tool(session, "ash_describe_tools", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/describe_policy" => match call_tool(session, "ash_describe_policy", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/eval_script" => match call_tool(session, "ash_eval_script", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/job_start" => match call_tool(session, "ash_job_start", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/job_list" => match call_tool(session, "ash_job_list", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/job_status" => match call_tool(session, "ash_job_status", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/job_tail" => match call_tool(session, "ash_job_tail", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/job_wait" => match call_tool(session, "ash_job_wait", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/job_send" => match call_tool(session, "ash_job_send", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/job_kill" => match call_tool(session, "ash_job_kill", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/checkpoint_create" => match call_tool(session, "ash_checkpoint_create", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/checkpoint_list" => match call_tool(session, "ash_checkpoint_list", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/checkpoint_diff" => match call_tool(session, "ash_checkpoint_diff", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/checkpoint_restore" => match call_tool(session, "ash_checkpoint_restore", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/checkpoint_drop" => match call_tool(session, "ash_checkpoint_drop", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/search" => match call_tool(session, "ash_search", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/tree" => match call_tool(session, "ash_tree", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/patch" => match call_tool(session, "ash_patch", &params) {
            Ok((val, _)) => Some(jsonrpc_ok(req_id, val)),
            Err((code, msg)) => Some(jsonrpc_err(req_id, code, msg)),
        },
        "ash/session_info" => Some(jsonrpc_ok(
            req_id,
            json!({
                "cwd": session.shell.pwd().display().to_string(),
                "policy": session.shell.policy.summarize(),
                "spill_dir": session.spill_store.base_dir().display().to_string(),
                "script_engine": format!("{:?}", session.shell.script_engine()),
            }),
        )),
        other => Some(jsonrpc_err(req_id, -32601, format!("Method not found: {other}"))),
    }
}

/// Run the blocking Stdio JSON-RPC 2.0 / MCP server loop until EOF.
pub fn serve_stdio(session: &mut AgentSession) -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();

    for line_res in reader.lines() {
        let line = line_res.into_diagnostic()?;
        if let Some(resp) = handle_jsonrpc_message(session, &line) {
            let encoded = serde_json::to_string(&resp).into_diagnostic()?;
            writeln!(writer, "{encoded}").into_diagnostic()?;
            writer.flush().into_diagnostic()?;
        }
    }
    Ok(())
}
