use anyhow::Result;

use crate::domain::{ExecutionPlan, PromptContext};
use crate::provider::ProviderAdapter;

pub fn build_plan(
    provider: &impl ProviderAdapter,
    task: &str,
    context: &PromptContext,
) -> Result<ExecutionPlan> {
    provider.plan(task, context)
}
