use anyhow::Result;

use crate::domain::{
    AssistantDecision, ExecutionPlan, PromptContext, SessionMode, TranscriptEntry,
};

pub mod openai;

pub trait ProviderAdapter {
    fn plan(&self, task: &str, context: &PromptContext) -> Result<ExecutionPlan>;
    fn next_decision(
        &self,
        mode: SessionMode,
        task: &str,
        plan: &ExecutionPlan,
        context: &PromptContext,
        transcript: &[TranscriptEntry],
        allow_mutation: bool,
    ) -> Result<AssistantDecision>;
    fn summarize(&self, prompt: &str) -> Result<String>;
}
