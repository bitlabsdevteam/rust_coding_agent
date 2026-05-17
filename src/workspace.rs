use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::domain::ExecutionEnvironment;
use crate::tools::hash_file_if_exists;

#[derive(Debug, Clone)]
pub struct MergePreflight {
    pub base_revision: Option<String>,
    pub integration_revision: Option<String>,
    pub stale: bool,
}

#[derive(Debug, Clone)]
pub struct WorkspaceManager {
    workspace_root: PathBuf,
    root: PathBuf,
}

impl WorkspaceManager {
    pub fn new(workspace_root: impl AsRef<Path>) -> Self {
        let workspace_root = workspace_root.as_ref().to_path_buf();
        Self {
            root: workspace_root.join(".agent").join("workspaces"),
            workspace_root,
        }
    }

    pub fn prepare_group_integration_workspace(
        &self,
        group_run_id: &str,
    ) -> Result<ExecutionEnvironment> {
        let path = self.root.join(group_run_id).join("integration");
        let git_available = self.git_available();
        if git_available {
            self.create_git_worktree(&path)?;
        } else {
            self.copy_workspace_into(&path)?;
        }
        Ok(ExecutionEnvironment {
            workspace_path: path.display().to_string(),
            integration_workspace_path: Some(path.display().to_string()),
            branch: None,
            isolation_kind: if git_available {
                "git_worktree".to_string()
            } else {
                "copied_workspace".to_string()
            },
            degraded: !git_available,
        })
    }

    pub fn prepare_worker_workspace(
        &self,
        group_run_id: &str,
        worker_id: &str,
        integration_workspace: Option<&Path>,
    ) -> Result<ExecutionEnvironment> {
        let path = self.root.join(group_run_id).join(worker_id);
        let git_available = self.git_available();
        if git_available {
            self.create_git_worktree(&path)?;
        } else {
            self.copy_workspace_into(&path)?;
        }
        Ok(ExecutionEnvironment {
            workspace_path: path.display().to_string(),
            integration_workspace_path: integration_workspace
                .map(|path| path.display().to_string()),
            branch: None,
            isolation_kind: if git_available {
                "git_worktree".to_string()
            } else {
                "copied_workspace".to_string()
            },
            degraded: !git_available,
        })
    }

    pub fn merge_worker_changes(
        &self,
        worker_workspace: &Path,
        changed_files: &[String],
        target_workspace: &Path,
    ) -> Result<()> {
        for relative in changed_files {
            let source = worker_workspace.join(relative);
            let target = target_workspace.join(relative);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            if source.exists() {
                fs::copy(&source, &target).with_context(|| {
                    format!(
                        "failed to merge {} into {}",
                        source.display(),
                        target.display()
                    )
                })?;
            } else if target.exists() {
                fs::remove_file(&target).with_context(|| {
                    format!("failed to remove {} during merge", target.display())
                })?;
            }
        }
        Ok(())
    }

    pub fn materialize_conflict(
        &self,
        group_run_id: &str,
        review_item_id: &str,
        changed_files: &[String],
        preflight: &MergePreflight,
    ) -> Result<PathBuf> {
        let path = self
            .root
            .join(group_run_id)
            .join("conflicts")
            .join(format!("{review_item_id}.md"));
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(
            &path,
            format!(
                "# Merge Conflict Materialization\n\nreview_item_id: {review_item_id}\nbase_revision: {}\nintegration_revision: {}\nchanged_files:\n{}\n",
                preflight
                    .base_revision
                    .clone()
                    .unwrap_or_else(|| "(unknown)".to_string()),
                preflight
                    .integration_revision
                    .clone()
                    .unwrap_or_else(|| "(unknown)".to_string()),
                changed_files
                    .iter()
                    .map(|path| format!("- {path}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        )?;
        Ok(path)
    }

    pub fn merge_preflight(
        &self,
        changed_files: &[String],
        target_workspace: &Path,
    ) -> Result<MergePreflight> {
        let mut base_hashes = Vec::new();
        let mut integration_hashes = Vec::new();
        let mut stale = false;
        for relative in changed_files {
            let base = self.workspace_root.join(relative);
            let integration = target_workspace.join(relative);
            let base_hash = hash_file_if_exists(&base)?;
            let integration_hash = hash_file_if_exists(&integration)?;
            if base_hash != integration_hash {
                stale = true;
            }
            base_hashes.push(format!(
                "{}={}",
                relative,
                base_hash.clone().unwrap_or_else(|| "(missing)".to_string())
            ));
            integration_hashes.push(format!(
                "{}={}",
                relative,
                integration_hash
                    .clone()
                    .unwrap_or_else(|| "(missing)".to_string())
            ));
        }
        Ok(MergePreflight {
            base_revision: Some(base_hashes.join(";")),
            integration_revision: Some(integration_hashes.join(";")),
            stale,
        })
    }

    fn git_available(&self) -> bool {
        Command::new("git")
            .arg("rev-parse")
            .arg("--show-toplevel")
            .current_dir(&self.workspace_root)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn create_git_worktree(&self, destination: &Path) -> Result<()> {
        if destination.exists() {
            fs::remove_dir_all(destination).with_context(|| {
                format!(
                    "failed to clear existing workspace {}",
                    destination.display()
                )
            })?;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let output = Command::new("git")
            .arg("worktree")
            .arg("add")
            .arg("--detach")
            .arg(destination)
            .current_dir(&self.workspace_root)
            .output()
            .with_context(|| "failed to create git worktree".to_string())?;
        if !output.status.success() {
            return Err(anyhow::anyhow!(
                "git worktree add failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(())
    }

    fn copy_workspace_into(&self, destination: &Path) -> Result<()> {
        if destination.exists() {
            fs::remove_dir_all(destination).with_context(|| {
                format!(
                    "failed to clear existing workspace {}",
                    destination.display()
                )
            })?;
        }
        fs::create_dir_all(destination)?;
        self.copy_dir_contents(&self.workspace_root, destination)
    }

    fn copy_dir_contents(&self, source: &Path, destination: &Path) -> Result<()> {
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "target" || name == ".agent" {
                continue;
            }
            let target = destination.join(entry.file_name());
            if path.is_dir() {
                fs::create_dir_all(&target)?;
                self.copy_dir_contents(&path, &target)?;
            } else {
                fs::copy(&path, &target).with_context(|| {
                    format!("failed to copy {} to {}", path.display(), target.display())
                })?;
            }
        }
        Ok(())
    }

    pub fn cleanup_group_workspace(&self, group_run_id: &str) -> Result<()> {
        let path = self.root.join(group_run_id);
        if path.exists() {
            fs::remove_dir_all(&path)
                .with_context(|| format!("failed to clean {}", path.display()))?;
        }
        Ok(())
    }
}
