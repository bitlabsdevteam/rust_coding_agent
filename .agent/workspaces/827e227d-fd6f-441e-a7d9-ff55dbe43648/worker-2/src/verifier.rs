use anyhow::Result;

use crate::config::AgentConfig;
use crate::domain::{PatchArtifact, VerificationCheck, VerificationReport};
use crate::tools::ToolRegistry;

pub fn verify(
    task: &str,
    summary: &str,
    changed_files: &[String],
    patches: &[PatchArtifact],
    config: &AgentConfig,
    tools: &ToolRegistry,
) -> Result<VerificationReport> {
    let mut checks = Vec::new();
    let mut issues = Vec::new();

    let edit_expected = task_requires_edit(task);
    let changed = !changed_files.is_empty();
    let files_check = VerificationCheck {
        name: "expected_changes_present".to_string(),
        passed: !edit_expected || changed,
        details: if changed {
            format!("changed files: {}", changed_files.join(", "))
        } else {
            "no changed files recorded".to_string()
        },
    };
    if !files_check.passed {
        issues.push(
            "task appeared to require edits but no patch artifacts were recorded".to_string(),
        );
    }
    checks.push(files_check);

    if let Some(build_command) = &config.build_command {
        let outcome = tools.run_shell_command(build_command)?;
        let passed = outcome.approved && outcome.output.contains("exit_code=0");
        if !passed {
            issues.push(format!("build command failed: {build_command}"));
        }
        checks.push(VerificationCheck {
            name: "build_command".to_string(),
            passed,
            details: outcome.output,
        });
    }

    if let Some(test_command) = &config.test_command {
        let outcome = tools.run_shell_command(test_command)?;
        let passed = outcome.approved && outcome.output.contains("exit_code=0");
        if !passed {
            issues.push(format!("test command failed: {test_command}"));
        }
        checks.push(VerificationCheck {
            name: "test_command".to_string(),
            passed,
            details: outcome.output,
        });
    }

    for patch in patches {
        if patch.diff.lines().count() > 800 {
            issues.push(format!(
                "diff smell: patch for {} is very large",
                patch.path
            ));
        }
        if patch.diff.contains("\n-\n") && !patch.diff.contains("\n+") {
            issues.push(format!(
                "diff smell: patch for {} looks like deletion only",
                patch.path
            ));
        }
    }

    let summary_ok =
        changed_files.iter().all(|path| summary.contains(path)) || changed_files.is_empty();
    if !summary_ok {
        issues.push("final summary does not mention every changed file".to_string());
    }
    checks.push(VerificationCheck {
        name: "summary_mentions_changes".to_string(),
        passed: summary_ok,
        details: summary.to_string(),
    });

    Ok(VerificationReport {
        passed: issues.is_empty() && checks.iter().all(|check| check.passed),
        checks,
        issues,
    })
}

fn task_requires_edit(task: &str) -> bool {
    let task = task.to_ascii_lowercase();
    [
        "create",
        "add",
        "update",
        "change",
        "fix",
        "write",
        "edit",
        "implement",
    ]
    .iter()
    .any(|word| task.contains(word))
}
