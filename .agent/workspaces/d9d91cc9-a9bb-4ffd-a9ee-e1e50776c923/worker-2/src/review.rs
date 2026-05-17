use anyhow::Result;

use crate::fallback::fallback_summary;
use crate::provider::ProviderAdapter;
use crate::store::RunStore;

pub fn review_latest_run_group(
    provider: Option<&impl ProviderAdapter>,
    store: &RunStore,
) -> Result<String> {
    let Some(group) = store.latest_run_group()? else {
        return Ok("No prior grouped runs recorded.".to_string());
    };

    let prompt = format!(
        "Review this supervisor-managed coding-agent run.\n\nRun group: {}\nTask: {}\nStatus: {}\nSummary: {}\nWorkers: {}\nPending review items: {}",
        group.group_run_id,
        group.task,
        group.status,
        group.summary,
        group.worker_count,
        group.pending_review_count
    );

    if let Some(provider) = provider {
        match provider.summarize(&prompt) {
            Ok(summary) => Ok(summary),
            Err(_) => Ok(fallback_summary(&prompt)),
        }
    } else {
        Ok(prompt)
    }
}
