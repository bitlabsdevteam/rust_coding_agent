use std::path::PathBuf;

use anyhow::{Result, anyhow};

use crate::domain::{MergeDecision, ReviewItem, ReviewStatus, WorkerStatus};
use crate::store::RunStore;
use crate::workspace::WorkspaceManager;

#[derive(Debug, Clone)]
pub struct ReviewQueue {
    store: RunStore,
    workspaces: WorkspaceManager,
    cleanup_enabled: bool,
}

impl ReviewQueue {
    pub fn new(store: RunStore, workspaces: WorkspaceManager) -> Self {
        Self::with_cleanup(store, workspaces, true)
    }

    pub fn with_cleanup(
        store: RunStore,
        workspaces: WorkspaceManager,
        cleanup_enabled: bool,
    ) -> Self {
        Self {
            store,
            workspaces,
            cleanup_enabled,
        }
    }

    pub fn list_pending(&self, group_run_id: Option<&str>) -> Result<Vec<ReviewItem>> {
        self.store.list_review_items(group_run_id, true)
    }

    pub fn approve(&self, review_item_id: &str) -> Result<ReviewItem> {
        let item = self
            .store
            .get_review_item(review_item_id)?
            .ok_or_else(|| anyhow!("review item `{review_item_id}` not found"))?;
        let worker = self
            .store
            .get_worker_session(&item.worker_run_id)?
            .ok_or_else(|| anyhow!("worker session `{}` not found", item.worker_run_id))?;

        if let Some(target_workspace) = &worker.environment.integration_workspace_path {
            let target_workspace = PathBuf::from(target_workspace);
            let preflight = self
                .workspaces
                .merge_preflight(&item.changed_files, &target_workspace)?;
            if preflight.stale {
                let conflict_path = self.workspaces.materialize_conflict(
                    &item.group_run_id,
                    review_item_id,
                    &item.changed_files,
                    &preflight,
                )?;
                self.store.mark_review_item_stale(
                    review_item_id,
                    preflight.base_revision.as_deref(),
                    preflight.integration_revision.as_deref(),
                    &format!(
                        "integration workspace diverged from worker base for changed files; conflict materialized at {}",
                        conflict_path.display()
                    ),
                )?;
                self.store.update_worker_status(
                    &worker.worker_run_id,
                    WorkerStatus::Repairing,
                    worker.review_item_id.as_deref(),
                )?;
                self.refresh_group(
                    &item.group_run_id,
                    &format!("Review item {review_item_id} is stale and requires repair"),
                )?;
                return self.store.get_review_item(review_item_id)?.ok_or_else(|| {
                    anyhow!("review item `{review_item_id}` missing after stale mark")
                });
            }
            self.workspaces.merge_worker_changes(
                &PathBuf::from(&worker.environment.workspace_path),
                &item.changed_files,
                &target_workspace,
            )?;
        }

        self.store.update_review_item(
            review_item_id,
            ReviewStatus::Merged,
            Some("approved"),
            MergeDecision::Merged,
        )?;
        self.store.update_worker_status(
            &worker.worker_run_id,
            WorkerStatus::Approved,
            worker.review_item_id.as_deref(),
        )?;
        let remaining = self.refresh_group(
            &item.group_run_id,
            &format!("Approved review item {review_item_id}"),
        )?;
        if remaining == 0 && self.cleanup_enabled {
            self.workspaces
                .cleanup_group_workspace(&item.group_run_id)?;
        }
        self.store
            .get_review_item(review_item_id)?
            .ok_or_else(|| anyhow!("review item `{review_item_id}` missing after approval"))
    }

    pub fn reject(&self, review_item_id: &str, reason: &str) -> Result<ReviewItem> {
        let item = self
            .store
            .get_review_item(review_item_id)?
            .ok_or_else(|| anyhow!("review item `{review_item_id}` not found"))?;
        let worker = self
            .store
            .get_worker_session(&item.worker_run_id)?
            .ok_or_else(|| anyhow!("worker session `{}` not found", item.worker_run_id))?;
        self.store.update_review_item(
            review_item_id,
            ReviewStatus::Rejected,
            Some(reason),
            MergeDecision::Rejected,
        )?;
        self.store.update_worker_status(
            &worker.worker_run_id,
            WorkerStatus::Rejected,
            worker.review_item_id.as_deref(),
        )?;
        let remaining = self.refresh_group(
            &item.group_run_id,
            &format!("Rejected review item {review_item_id}"),
        )?;
        if remaining == 0 && self.cleanup_enabled {
            self.workspaces
                .cleanup_group_workspace(&item.group_run_id)?;
        }
        self.store
            .get_review_item(review_item_id)?
            .ok_or_else(|| anyhow!("review item `{review_item_id}` missing after rejection"))
    }

    fn refresh_group(&self, group_run_id: &str, summary: &str) -> Result<usize> {
        if let Some(mut group) = self.store.get_run_group(group_run_id)? {
            group.pending_review_count = self
                .store
                .list_review_items(Some(group_run_id), true)?
                .len();
            let stale_count = self
                .store
                .list_review_items(Some(group_run_id), false)?
                .into_iter()
                .filter(|item| item.stale_conflict_status.is_some())
                .count();
            group.status = if stale_count > 0 {
                "stale_review_requires_repair".to_string()
            } else if group.pending_review_count == 0 {
                "review_complete".to_string()
            } else {
                "review_pending".to_string()
            };
            group.summary = summary.to_string();
            self.store.update_run_group(&group)?;
            return Ok(group.pending_review_count);
        }
        Ok(0)
    }
}
