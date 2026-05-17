use std::path::PathBuf;

use anyhow::{Result, anyhow};

use crate::domain::{MergeDecision, ReviewItem, ReviewStatus, WorkerStatus};
use crate::store::RunStore;
use crate::workspace::WorkspaceManager;

#[derive(Debug, Clone)]
pub struct ReviewQueue {
    store: RunStore,
    workspaces: WorkspaceManager,
}

impl ReviewQueue {
    pub fn new(store: RunStore, workspaces: WorkspaceManager) -> Self {
        Self { store, workspaces }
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
            self.workspaces.merge_worker_changes(
                &PathBuf::from(&worker.environment.workspace_path),
                &item.changed_files,
                &PathBuf::from(target_workspace),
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
        self.refresh_group(
            &item.group_run_id,
            &format!("Approved review item {review_item_id}"),
        )?;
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
        self.refresh_group(
            &item.group_run_id,
            &format!("Rejected review item {review_item_id}"),
        )?;
        self.store
            .get_review_item(review_item_id)?
            .ok_or_else(|| anyhow!("review item `{review_item_id}` missing after rejection"))
    }

    fn refresh_group(&self, group_run_id: &str, summary: &str) -> Result<()> {
        if let Some(mut group) = self.store.get_run_group(group_run_id)? {
            group.pending_review_count = self
                .store
                .list_review_items(Some(group_run_id), true)?
                .len();
            group.status = if group.pending_review_count == 0 {
                "review_complete".to_string()
            } else {
                "review_pending".to_string()
            };
            group.summary = summary.to_string();
            self.store.update_run_group(&group)?;
        }
        Ok(())
    }
}
