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
    let changed_files_unique = changed_files
        .iter()
        .collect::<std::collections::BTreeSet<_>>();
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

    let patch_paths = patches
        .iter()
        .map(|patch| patch.path.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let patch_coverage_passed = changed_files_unique
        .iter()
        .all(|path| patch_paths.contains(path.as_str()));
    if !patch_coverage_passed {
        issues.push("patch artifacts are missing for one or more changed files".to_string());
    }
    checks.push(VerificationCheck {
        name: "patch_artifacts_cover_changed_files".to_string(),
        passed: patch_coverage_passed,
        details: format!(
            "changed_files={} patch_artifacts={}",
            changed_files.join(", "),
            patches
                .iter()
                .map(|patch| patch.path.clone())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    });

    for path in changed_files {
        let exists = tools.path_exists_in_workspace(path)?;
        let intentionally_deleted = patches
            .iter()
            .find(|patch| patch.path == *path)
            .is_some_and(|patch| patch.post_hash.is_none());
        let passed = exists || intentionally_deleted;
        if !passed {
            issues.push(format!("changed file is missing: {path}"));
        }
        checks.push(VerificationCheck {
            name: format!("changed_file_exists:{path}"),
            passed,
            details: if exists {
                "file exists".to_string()
            } else {
                "file is missing".to_string()
            },
        });
    }

    if let Some(build_command) = &config.build_command {
        let outcome = tools.run_shell_command(build_command)?;
        let passed = outcome.approved && outcome.exit_code == Some(0);
        if !passed {
            if !outcome.approved {
                issues.push(format!(
                    "build command denied by approval policy: {build_command}"
                ));
            } else {
                issues.push(format!(
                    "build command failed with exit code {:?}: {build_command}",
                    outcome.exit_code
                ));
            }
        }
        checks.push(VerificationCheck {
            name: "build_command".to_string(),
            passed,
            details: outcome.combined_output,
        });
    }

    if let Some(test_command) = &config.test_command {
        let outcome = tools.run_shell_command(test_command)?;
        let passed = outcome.approved && outcome.exit_code == Some(0);
        if !passed {
            if !outcome.approved {
                issues.push(format!(
                    "test command denied by approval policy: {test_command}"
                ));
            } else {
                issues.push(format!(
                    "test command failed with exit code {:?}: {test_command}",
                    outcome.exit_code
                ));
            }
        }
        checks.push(VerificationCheck {
            name: "test_command".to_string(),
            passed,
            details: outcome.combined_output,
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
