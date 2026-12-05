//! Live tool catalog and redacted policy summary for Agent mode (PLAN-097).

use serde_json::{json, Map, Value};

use crate::shell::Shell;

use super::envelope::AGENT_SCHEMA_VERSION;

/// Export all registered commands from `shell.registry()` as JSON Schema descriptors.
pub fn describe_tools(shell: &Shell, format: &str) -> Value {
    let mut names: Vec<&str> = shell.registry().names().map(String::as_str).collect();
    names.sort_unstable();

    let mut tools = Vec::with_capacity(names.len());
    for name in names {
        let Some(cmd) = shell.registry().get(name) else {
            continue;
        };
        let sig = cmd.signature();
        let mut props = Map::new();
        let mut required = Vec::new();

        for arg in &sig.arguments {
            let schema = if arg.is_flag {
                json!({
                    "type": "boolean",
                    "description": arg.description,
                })
            } else {
                if arg.required {
                    required.push(Value::String(arg.name.clone()));
                }
                json!({
                    "type": "string",
                    "description": arg.description,
                })
            };
            props.insert(arg.name.clone(), schema);
        }

        if format == "mcp" {
            tools.push(json!({
                "name": sig.name,
                "description": sig.description,
                "inputSchema": {
                    "type": "object",
                    "properties": props,
                    "required": required,
                }
            }));
        } else {
            let compact_args: Vec<Value> = sig
                .arguments
                .iter()
                .map(|arg| {
                    json!({
                        "name": arg.name,
                        "type": if arg.is_flag { "bool" } else { "str" },
                        "required": arg.required,
                    })
                })
                .collect();
            tools.push(json!({
                "name": sig.name,
                "description": sig.description,
                "args": compact_args,
            }));
        }
    }

    json!({
        "schema_version": AGENT_SCHEMA_VERSION,
        "format": format,
        "tool_count": tools.len(),
        "tools": tools,
    })
}

/// Export a redacted capability summary of the active `SecurityPolicy` (no paths or secrets).
pub fn describe_policy(shell: &Shell) -> Value {
    json!({
        "schema_version": AGENT_SCHEMA_VERSION,
        "policy": shell.policy.summarize(),
        "os_sandbox": super::sandbox::probe_os_sandbox(
            &shell.policy,
            &super::sandbox::SandboxLimits::default(),
        ),
    })
}
