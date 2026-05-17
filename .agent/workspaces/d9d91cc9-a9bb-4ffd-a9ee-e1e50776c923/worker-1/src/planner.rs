use anyhow::Result;

use crate::domain::{ExecutionPlan, PromptContext};
use crate::fallback::fallback_plan;
use crate::provider::ProviderAdapter;

pub fn build_plan(
    provider: &impl ProviderAdapter,
    task: &str,
    context: &PromptContext,
) -> Result<ExecutionPlan> {
    match provider.plan(task, context) {
        Ok(plan) => Ok(plan),
        Err(error) => Ok(fallback_plan(task, context, &error)),
    }
}
