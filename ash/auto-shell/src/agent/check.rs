//! AST-level static pre-check and risk classification for Agent mode (PLAN-097).

use ash_core::parser::{parse_chain, parse_pipeline, parse_redirect};
use ash_core::security::{
    Decision, DeniedReason, NETWORK_COMMANDS, NETWORK_EXTERNALS, WRITE_COMMANDS,
};

use crate::shell::Shell;

use super::envelope::{CheckDecision, CheckResult, DenialInfo, RiskLevel, AGENT_SCHEMA_VERSION};

const DESTRUCTIVE_EXTERNALS: &[&str] = &["mkfs", "fdisk", "parted", "dd", "shutdown", "reboot"];

fn extract_rule_and_path(err: &miette::Report) -> (String, Option<String>) {
    for cause in err.chain() {
        if let Some(dr) = cause.downcast_ref::<DeniedReason>() {
            return (
                dr.rule_id.to_string(),
                dr.path.as_ref().map(|p| p.display().to_string()),
            );
        }
    }
    let msg = format!("{err}");
    let rule_id = if let Some(idx) = msg.find("[rule=") {
        let rest = &msg[idx + 6..];
        rest.split([' ', ']']).next().unwrap_or("security-policy").to_string()
    } else {
        "security-policy".to_string()
    };
    (rule_id, None)
}

fn remediation_for_rule(rule_id: &str) -> String {
    match rule_id {
        "writable-outside" | "sandbox-outside" => {
            "Target path is outside the allowed sandbox/writable roots. Rewrite the path inside an allowed directory or request user approval.".to_string()
        }
        "read-only" => {
            "Session is in --read-only mode; remove write operations or ask the user to grant write access.".to_string()
        }
        "no-network" => {
            "Session is in --no-network mode; avoid network commands or ask the user to enable network access.".to_string()
        }
        "no-exec" => {
            "Session is in --no-exec mode; use built-in structured commands instead of external binaries.".to_string()
        }
        "deny-list" | "allow-list" => {
            "Command is blocked by allow/deny policy; choose an allowed built-in command or request approval.".to_string()
        }
        "dangerous-pattern" => {
            "Command matches a destructive pattern and cannot be auto-approved.".to_string()
        }
        _ => "Adjust the command or target path to satisfy the active SecurityPolicy.".to_string(),
    }
}

fn stage_risk(cmd_name: &str, args: &[String], has_write_redirect: bool, is_external: bool) -> RiskLevel {
    let lower = cmd_name.to_ascii_lowercase();
    if DESTRUCTIVE_EXTERNALS.contains(&lower.as_str()) {
        return RiskLevel::Destructive;
    }
    if lower == "rm" && args.iter().any(|a| a.contains('r') && a.starts_with('-')) {
        return RiskLevel::Destructive;
    }
    if NETWORK_EXTERNALS.contains(&lower.as_str()) || NETWORK_COMMANDS.contains(&lower.as_str()) {
        return RiskLevel::Network;
    }
    if has_write_redirect
        || WRITE_COMMANDS.contains(&lower.as_str())
        || matches!(lower.as_str(), "save" | "export" | "set")
    {
        return RiskLevel::Write;
    }
    if is_external {
        return RiskLevel::Exec;
    }
    RiskLevel::Read
}

/// Statically analyze `input` (chains, pipelines, redirects, args) against `shell.policy`
/// without executing any side effects.
pub fn check_command(shell: &Shell, input: &str) -> CheckResult {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return CheckResult {
            schema_version: AGENT_SCHEMA_VERSION.to_string(),
            command: String::new(),
            allowed: false,
            decision: CheckDecision::Deny,
            risk_level: RiskLevel::Read,
            commands: Vec::new(),
            touched_paths: Vec::new(),
            denied_reasons: vec![DenialInfo {
                rule_id: "invalid-input".to_string(),
                path: None,
                message: "command string is empty".to_string(),
                remediation: "Provide a non-empty command string.".to_string(),
            }],
        };
    }

    let mut commands = Vec::new();
    let mut touched_paths = Vec::new();
    let mut denied_reasons = Vec::new();
    let mut max_risk = RiskLevel::Read;
    let mut dry_run_seen = false;

    for chain_seg in parse_chain(trimmed) {
        for stage in parse_pipeline(&chain_seg.command) {
            let (clean_cmd, redir) = parse_redirect(&stage);
            let parts = crate::parser::quote::parse_args(&clean_cmd);
            if parts.is_empty() {
                continue;
            }
            let cmd_name = parts[0].clone();
            let args: Vec<String> = parts[1..].to_vec();
            if !commands.contains(&cmd_name) {
                commands.push(cmd_name.clone());
            }

            let is_external = shell.classify_is_external_pub(&cmd_name);
            let has_write_redir = redir
                .as_ref()
                .is_some_and(|r| r.stdout.is_some() || r.stderr.is_some());
            let risk = stage_risk(&cmd_name, &args, has_write_redir, is_external);
            if risk > max_risk {
                max_risk = risk;
            }

            match shell.policy.check(&cmd_name, &args, is_external) {
                Ok(Decision::Allow) => {}
                Ok(Decision::DryRun) => {
                    dry_run_seen = true;
                }
                Err(e) => {
                    let (rule_id, path) = extract_rule_and_path(&e);
                    let remediation = remediation_for_rule(&rule_id);
                    denied_reasons.push(DenialInfo {
                        rule_id,
                        path,
                        message: format!("{e}"),
                        remediation,
                    });
                }
            }

            // Check redirect targets via resolve_path
            if let Some(r) = redir.as_ref() {
                let stderr_target = match r.stderr.as_ref() {
                    Some(ash_core::parser::StderrRedirect::File(p))
                    | Some(ash_core::parser::StderrRedirect::Append(p)) => Some(p.as_str()),
                    _ => None,
                };
                for (target, for_write) in [
                    (r.stdout.as_deref(), true),
                    (stderr_target, true),
                    (r.stdin.as_deref(), false),
                ] {
                    if let Some(t) = target {
                        if !touched_paths.contains(&t.to_string()) {
                            touched_paths.push(t.to_string());
                        }
                        if let Err(e) = shell.resolve_path(t, for_write) {
                            let (rule_id, path) = extract_rule_and_path(&e);
                            let remediation = remediation_for_rule(&rule_id);
                            denied_reasons.push(DenialInfo {
                                rule_id,
                                path: path.or_else(|| Some(t.to_string())),
                                message: format!("{e}"),
                                remediation,
                            });
                        }
                    }
                }
            }

            // Check write command path arguments via resolve_path
            let lower = cmd_name.to_ascii_lowercase();
            if WRITE_COMMANDS.contains(&lower.as_str()) || lower == "save" {
                for arg in &args {
                    if arg.starts_with('-') {
                        continue;
                    }
                    if !touched_paths.contains(arg) {
                        touched_paths.push(arg.clone());
                    }
                    if let Err(e) = shell.resolve_path(arg, true) {
                        let (rule_id, path) = extract_rule_and_path(&e);
                        let remediation = remediation_for_rule(&rule_id);
                        denied_reasons.push(DenialInfo {
                            rule_id,
                            path: path.or_else(|| Some(arg.clone())),
                            message: format!("{e}"),
                            remediation,
                        });
                    }
                }
            }
        }
    }

    let decision = if !denied_reasons.is_empty() {
        CheckDecision::Deny
    } else if dry_run_seen || max_risk == RiskLevel::Destructive {
        CheckDecision::NeedsApproval
    } else {
        CheckDecision::Allow
    };

    CheckResult {
        schema_version: AGENT_SCHEMA_VERSION.to_string(),
        command: trimmed.to_string(),
        allowed: decision == CheckDecision::Allow,
        decision,
        risk_level: max_risk,
        commands,
        touched_paths,
        denied_reasons,
    }
}
