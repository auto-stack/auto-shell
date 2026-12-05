//! Envelope v2 data model and structured-Atom serialization (PLAN-097).

use ash_core::pipeline::Atom;
use auto_val::Value;
use serde::{Deserialize, Serialize};

pub const AGENT_SCHEMA_VERSION: &str = "2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentOutcome {
    Exited,
    Denied,
    NotFound,
    TimedOut,
    IdleTimedOut,
    Cancelled,
    InvalidInput,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Success,
    Failed,
    Denied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaField {
    pub name: String,
    pub field_type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructuredPayload {
    pub atom_type: String,
    pub schema: Vec<SchemaField>,
    pub total_rows: usize,
    pub data: serde_json::Value,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputHandle {
    pub output_id: String,
    pub total_bytes: usize,
    pub total_lines: usize,
    pub preview_head: String,
    pub preview_tail: String,
    pub error_highlights: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DenialInfo {
    pub rule_id: String,
    pub path: Option<String>,
    pub message: String,
    pub remediation: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimingInfo {
    pub wall_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinarySummary {
    pub binary: bool,
    pub bytes: usize,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideEffects {
    pub created: Vec<String>,
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
}

impl SideEffects {
    pub fn is_empty(&self) -> bool {
        self.created.is_empty() && self.modified.is_empty() && self.deleted.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRunResult {
    pub schema_version: String,
    pub status: AgentStatus,
    pub outcome: AgentOutcome,
    pub exit_code: Option<i32>,
    pub pipe_statuses: Vec<i32>,
    pub cwd: String,
    pub stdout: String,
    pub stderr: String,
    pub structured: Option<StructuredPayload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary_output: Option<BinarySummary>,
    pub output_handle: Option<OutputHandle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side_effects: Option<SideEffects>,
    pub denial: Option<DenialInfo>,
    pub timing: TimingInfo,
    pub command_echo: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadOutputResult {
    pub schema_version: String,
    pub output_id: String,
    pub offset: usize,
    pub limit: usize,
    pub total_lines: usize,
    pub matched_lines: usize,
    pub returned_lines: usize,
    pub has_more: bool,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Read,
    Write,
    Exec,
    Network,
    Destructive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckDecision {
    Allow,
    NeedsApproval,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub schema_version: String,
    pub command: String,
    pub allowed: bool,
    pub decision: CheckDecision,
    pub risk_level: RiskLevel,
    pub commands: Vec<String>,
    pub touched_paths: Vec<String>,
    pub denied_reasons: Vec<DenialInfo>,
}

fn value_type_name(val: &Value) -> &'static str {
    match val {
        Value::Nil => "nil",
        Value::Bool(_) => "bool",
        Value::Int(_) | Value::I64(_) | Value::Uint(_) | Value::USize(_) | Value::Byte(_) => "int",
        Value::Float(_) | Value::Double(_) => "float",
        Value::Str(_) => "str",
        Value::Array(_) => "list",
        Value::Obj(_) => "record",
        _ => "any",
    }
}

fn value_to_serde_json(val: &Value) -> serde_json::Value {
    let raw = crate::cmd::commands::to_json::value_to_json(val, 0, 0);
    serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::Value::String(val.as_str().to_string()))
}

/// Convert a structured `Atom` into Envelope v2 [`StructuredPayload`],
/// capping table rows at `max_rows` to protect Agent context budgets.
pub fn atom_to_structured_payload(atom: &Atom, max_rows: usize) -> Option<StructuredPayload> {
    if !atom.is_structured() {
        return None;
    }
    let atom_type = format!("{:?}", atom.atom_type);
    match &atom.value {
        Value::Array(arr) => {
            let items: Vec<Value> = arr.iter().cloned().collect();
            let total_rows = items.len();
            let mut schema = Vec::new();
            if let Some(Value::Obj(first)) = items.first() {
                for (k, v) in first.iter() {
                    schema.push(SchemaField {
                        name: k.to_string(),
                        field_type: value_type_name(&v).to_string(),
                    });
                }
            }
            if schema.is_empty() {
                for f in ash_core::completions::pipeline_fields::schema_for_atom_type(atom.atom_type)
                {
                    schema.push(SchemaField {
                        name: f.name.to_string(),
                        field_type: f.ty.to_string(),
                    });
                }
            }
            let truncated = total_rows > max_rows;
            let slice = if truncated {
                &items[..max_rows]
            } else {
                &items[..]
            };
            let data = serde_json::Value::Array(slice.iter().map(value_to_serde_json).collect());
            Some(StructuredPayload {
                atom_type,
                schema,
                total_rows,
                data,
                truncated,
            })
        }
        Value::Obj(obj) => {
            let mut schema = Vec::new();
            for (k, v) in obj.iter() {
                schema.push(SchemaField {
                    name: k.to_string(),
                    field_type: value_type_name(&v).to_string(),
                });
            }
            let data = value_to_serde_json(&atom.value);
            Some(StructuredPayload {
                atom_type,
                schema,
                total_rows: 1,
                data,
                truncated: false,
            })
        }
        _ => None,
    }
}
