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

pub fn classify_provider_error(error: &anyhow::Error) -> String {
    let message = error.to_string();
    if message.contains("auth_or_config_error")
        || message.contains("OpenAI API key")
        || message.contains("401")
        || message.contains("403")
    {
        "auth/config error".to_string()
    } else if message.contains("transient")
        || message.contains("perplexity_provider_error 429")
        || message.contains("429")
        || message.contains("500")
        || message.contains("502")
        || message.contains("503")
        || message.contains("504")
        || message.contains("timed out")
    {
        "transient API outage".to_string()
    } else if message.contains("invalid JSON")
        || message.contains("schema mismatch")
        || message.contains("no text output")
    {
        "malformed output".to_string()
    } else if message.contains("refusal") {
        "model refusal".to_string()
    } else if message.contains("4") {
        "auth/input error".to_string()
    } else {
        "provider error".to_string()
    }
}
