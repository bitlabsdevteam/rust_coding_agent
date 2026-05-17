use std::io::{self, Write};

use anyhow::Result;

use crate::config::{AgentConfig, ApprovalMode};

#[derive(Debug, Clone)]
pub struct ApprovalDecision {
    pub approved: bool,
    pub reason: String,
}

pub fn evaluate_command(command: &str, config: &AgentConfig) -> Result<ApprovalDecision> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Ok(ApprovalDecision {
            approved: false,
            reason: "empty command".to_string(),
        });
    }

    let explicit_approval_tokens = [
        "curl ",
        "wget ",
        "ssh ",
        "scp ",
        "nc ",
        "python -m http.server",
    ];
    if explicit_approval_tokens
        .iter()
        .any(|token| trimmed.contains(token) || trimmed.starts_with(token.trim()))
    {
        return require_explicit_user_approval(
            command,
            config,
            "command matched a network or download pattern",
        );
    }

    let destructive_tokens = [" rm ", "rm -", "git reset", "git clean"];
    if destructive_tokens
        .iter()
        .any(|token| trimmed.contains(token) || trimmed.starts_with(token.trim()))
    {
        return prompt_if_needed(command, config, "command matched a destructive pattern");
    }

    if config
        .allowed_command_prefixes
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
    {
        return Ok(ApprovalDecision {
            approved: true,
            reason: "matched allowlisted prefix".to_string(),
        });
    }

    prompt_if_needed(command, config, "command was not allowlisted")
}

pub fn evaluate_download(url: &str, path: &str, config: &AgentConfig) -> Result<ApprovalDecision> {
    require_explicit_user_approval(
        &format!("download {url} -> {path}"),
        config,
        "downloading files requires explicit user approval",
    )
}

fn prompt_if_needed(command: &str, config: &AgentConfig, reason: &str) -> Result<ApprovalDecision> {
    match config.approval_mode {
        ApprovalMode::Auto => Ok(ApprovalDecision {
            approved: true,
            reason: format!("auto-approved although {}", reason),
        }),
        ApprovalMode::Deny => Ok(ApprovalDecision {
            approved: false,
            reason: format!("denied because {}", reason),
        }),
        ApprovalMode::Prompt => {
            print!(
                "Approval required for `{}` ({}). Allow? [y/N]: ",
                command, reason
            );
            io::stdout().flush()?;
            let mut answer = String::new();
            io::stdin().read_line(&mut answer)?;
            let approved = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
            Ok(ApprovalDecision {
                approved,
                reason: if approved {
                    "approved by user".to_string()
                } else {
                    format!("denied because {}", reason)
                },
            })
        }
    }
}

fn require_explicit_user_approval(
    command: &str,
    config: &AgentConfig,
    reason: &str,
) -> Result<ApprovalDecision> {
    match config.approval_mode {
        ApprovalMode::Prompt => prompt_if_needed(command, config, reason),
        ApprovalMode::Auto | ApprovalMode::Deny => Ok(ApprovalDecision {
            approved: false,
            reason: format!("denied because {reason}; switch to prompt mode for explicit approval"),
        }),
    }
}
