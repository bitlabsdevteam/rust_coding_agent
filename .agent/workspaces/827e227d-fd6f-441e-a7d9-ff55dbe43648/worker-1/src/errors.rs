use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("OpenAI API key not found. Set OPENAI_API_KEY before using provider-backed commands.")]
    MissingApiKey,
    #[error("path escapes workspace root: {0}")]
    PathOutsideWorkspace(PathBuf),
    #[error("approval denied for command: {0}")]
    ApprovalDenied(String),
    #[error("provider returned no text output")]
    MissingModelOutput,
    #[error("provider returned invalid JSON: {0}")]
    InvalidModelJson(String),
}
