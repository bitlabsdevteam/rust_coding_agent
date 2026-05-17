use std::io::{self, Write};

use anyhow::Result;

use crate::config::{AgentConfig, ApprovalMode};
use crate::domain::{CommandApprovalResult, CommandSegmentDecision};

#[derive(Debug, Clone)]
pub struct ApprovalDecision {
    pub approved: bool,
    pub reason: String,
    pub structured: CommandApprovalResult,
}

pub fn evaluate_command(command: &str, config: &AgentConfig) -> Result<ApprovalDecision> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Ok(ApprovalDecision {
            approved: false,
            reason: "empty command".to_string(),
            structured: CommandApprovalResult {
                original_command: command.to_string(),
                parsed_segments: Vec::new(),
                final_decision: false,
                reason: "empty command".to_string(),
            },
        });
    }

    if let Some(reason) = classify_approval_sensitive_syntax(trimmed) {
        let decisions = vec![CommandSegmentDecision {
            segment: trimmed.to_string(),
            approved: false,
            reason: reason.to_string(),
        }];
        return require_explicit_user_approval(command, config, reason, decisions);
    }

    let segments = split_command_segments(trimmed);
    let mut decisions = Vec::with_capacity(segments.len());
    for segment in &segments {
        decisions.push(evaluate_segment(segment, config));
    }
    let all_segment_safe = decisions.iter().all(|decision| decision.approved);
    if all_segment_safe {
        return Ok(finalize_decision(
            command,
            decisions,
            true,
            "all command segments matched allowlisted policy".to_string(),
        ));
    }

    let reason = decisions
        .iter()
        .find(|decision| !decision.approved)
        .map(|decision| decision.reason.clone())
        .unwrap_or_else(|| "command was not allowlisted".to_string());
    let requires_explicit_prompt = decisions.iter().any(|decision| {
        decision.reason.contains("network or download pattern")
            || decision.reason.contains("destructive pattern")
    });
    if requires_explicit_prompt {
        return require_explicit_user_approval(command, config, &reason, decisions);
    }
    prompt_if_needed(command, config, &reason, decisions)
}

pub fn evaluate_download(url: &str, path: &str, config: &AgentConfig) -> Result<ApprovalDecision> {
    let command = format!("download {url} -> {path}");
    let reason = "downloading files requires explicit user approval";
    require_explicit_user_approval(
        &command,
        config,
        reason,
        vec![CommandSegmentDecision {
            segment: command.clone(),
            approved: false,
            reason: reason.to_string(),
        }],
    )
}

fn prompt_if_needed(
    command: &str,
    config: &AgentConfig,
    reason: &str,
    decisions: Vec<CommandSegmentDecision>,
) -> Result<ApprovalDecision> {
    match config.approval_mode {
        ApprovalMode::Auto => Ok(finalize_decision(
            command,
            decisions,
            true,
            format!("auto-approved although {}", reason),
        )),
        ApprovalMode::Deny => Ok(finalize_decision(
            command,
            decisions,
            false,
            format!("denied because {}", reason),
        )),
        ApprovalMode::Prompt => {
            print!(
                "Approval required for `{}` ({}). Allow? [y/N]: ",
                command, reason
            );
            io::stdout().flush()?;
            let mut answer = String::new();
            io::stdin().read_line(&mut answer)?;
            let approved = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
            let reason = if approved {
                "approved by user".to_string()
            } else {
                format!("denied because {}", reason)
            };
            Ok(finalize_decision(command, decisions, approved, reason))
        }
    }
}

fn require_explicit_user_approval(
    command: &str,
    config: &AgentConfig,
    reason: &str,
    decisions: Vec<CommandSegmentDecision>,
) -> Result<ApprovalDecision> {
    match config.approval_mode {
        ApprovalMode::Prompt => prompt_if_needed(command, config, reason, decisions),
        ApprovalMode::Auto | ApprovalMode::Deny => Ok(finalize_decision(
            command,
            decisions,
            false,
            format!("denied because {reason}; switch to prompt mode for explicit approval"),
        )),
    }
}

fn evaluate_segment(segment: &str, config: &AgentConfig) -> CommandSegmentDecision {
    let segment = segment.trim();
    let explicit_approval_tokens = ["curl", "wget", "ssh", "scp", "nc"];
    if command_starts_with_token(segment, &explicit_approval_tokens)
        || segment.starts_with("python -m http.server")
        || segment.starts_with("python3 -m http.server")
    {
        return CommandSegmentDecision {
            segment: segment.to_string(),
            approved: false,
            reason: "command segment matched a network or download pattern".to_string(),
        };
    }

    let destructive_prefixes = ["rm", "git reset", "git clean"];
    if command_starts_with_token(segment, &destructive_prefixes) {
        return CommandSegmentDecision {
            segment: segment.to_string(),
            approved: false,
            reason: "command segment matched a destructive pattern".to_string(),
        };
    }

    if config
        .allowed_command_prefixes
        .iter()
        .any(|prefix| segment_matches_prefix(segment, prefix))
    {
        return CommandSegmentDecision {
            segment: segment.to_string(),
            approved: true,
            reason: "matched allowlisted prefix".to_string(),
        };
    }

    CommandSegmentDecision {
        segment: segment.to_string(),
        approved: false,
        reason: "command segment was not allowlisted".to_string(),
    }
}

fn split_command_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = command.chars().peekable();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            current.push(ch);
            escaped = true;
            continue;
        }
        if let Some(active_quote) = quote {
            current.push(ch);
            if ch == active_quote {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                current.push(ch);
            }
            ';' | '|' => {
                push_segment(&mut segments, &mut current);
                if ch == '|' && chars.peek() == Some(&'|') {
                    chars.next();
                }
            }
            '&' if chars.peek() == Some(&'&') => {
                chars.next();
                push_segment(&mut segments, &mut current);
            }
            _ => current.push(ch),
        }
    }
    push_segment(&mut segments, &mut current);
    segments
}

fn classify_approval_sensitive_syntax(command: &str) -> Option<&'static str> {
    if command.contains("$(") || command.contains('`') {
        return Some("command used command substitution and requires explicit approval");
    }
    if command.contains('>') || command.contains('<') {
        return Some("command used shell redirection and requires explicit approval");
    }
    if command.contains('*') || command.contains('?') {
        return Some("command used glob-sensitive syntax and requires explicit approval");
    }
    if looks_like_subshell(command) {
        return Some("command used a subshell and requires explicit approval");
    }
    if starts_with_env_assignment(command) {
        return Some("command used env-prefixed execution and requires explicit approval");
    }
    None
}

fn looks_like_subshell(command: &str) -> bool {
    let trimmed = command.trim_start();
    trimmed.starts_with('(') || trimmed.contains(" (") || trimmed.ends_with(')')
}

fn starts_with_env_assignment(command: &str) -> bool {
    let first = command.split_whitespace().next().unwrap_or_default();
    let Some((name, value)) = first.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && !value.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
}

fn push_segment(segments: &mut Vec<String>, current: &mut String) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        segments.push(trimmed.to_string());
    }
    current.clear();
}

fn command_starts_with_token(segment: &str, tokens: &[&str]) -> bool {
    tokens
        .iter()
        .any(|token| segment_matches_prefix(segment, token))
}

fn segment_matches_prefix(segment: &str, prefix: &str) -> bool {
    segment == prefix
        || segment
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

fn finalize_decision(
    command: &str,
    parsed_segments: Vec<CommandSegmentDecision>,
    approved: bool,
    reason: String,
) -> ApprovalDecision {
    ApprovalDecision {
        approved,
        reason: reason.clone(),
        structured: CommandApprovalResult {
            original_command: command.to_string(),
            parsed_segments,
            final_decision: approved,
            reason,
        },
    }
}
