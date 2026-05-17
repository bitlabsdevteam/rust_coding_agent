use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    Auto,
    Prompt,
    Deny,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStrategy {
    SingleWorker,
    MultiWorker,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SecretRedactionMode {
    Strict,
    Off,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    Console,
    Json,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    pub model: String,
    pub reasoning_effort: String,
    pub approval_mode: ApprovalMode,
    pub execution_strategy: ExecutionStrategy,
    pub enable_multi_worker_review: bool,
    pub degraded_mutation_mode: bool,
    pub extension_runtime_enabled: bool,
    pub secret_redaction_mode: SecretRedactionMode,
    pub workspace_cleanup_on_exit: bool,
    pub log_format: LogFormat,
    pub allowed_command_prefixes: Vec<String>,
    pub test_command: Option<String>,
    pub build_command: Option<String>,
    pub run_store_path: String,
    pub short_term_memory_dir: String,
    pub max_turns: usize,
    pub command_output_limit: usize,
    pub http_timeout_seconds: u64,
    pub http_connect_timeout_seconds: u64,
    pub http_max_retries: usize,
    pub max_file_bytes: u64,
    pub max_search_file_bytes: u64,
    pub max_repo_snapshot_entries: usize,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            model: "gpt-5.4".to_string(),
            reasoning_effort: "medium".to_string(),
            approval_mode: ApprovalMode::Prompt,
            execution_strategy: ExecutionStrategy::SingleWorker,
            enable_multi_worker_review: false,
            degraded_mutation_mode: false,
            extension_runtime_enabled: true,
            secret_redaction_mode: SecretRedactionMode::Strict,
            workspace_cleanup_on_exit: true,
            log_format: LogFormat::Console,
            allowed_command_prefixes: vec![
                "cargo check".to_string(),
                "cargo test".to_string(),
                "git status".to_string(),
                "git diff".to_string(),
                "ls".to_string(),
                "find".to_string(),
                "rg".to_string(),
                "sed".to_string(),
                "cat".to_string(),
                "pwd".to_string(),
                "python3".to_string(),
            ],
            test_command: Some("cargo test".to_string()),
            build_command: Some("cargo check".to_string()),
            run_store_path: ".agent/store/runs.sqlite".to_string(),
            short_term_memory_dir: ".agent/runs".to_string(),
            max_turns: 8,
            command_output_limit: 12_000,
            http_timeout_seconds: 60,
            http_connect_timeout_seconds: 10,
            http_max_retries: 3,
            max_file_bytes: 262_144,
            max_search_file_bytes: 262_144,
            max_repo_snapshot_entries: 250,
        }
    }
}

impl AgentConfig {
    pub fn load_or_create(workspace_root: &Path) -> Result<Self> {
        let config_path = workspace_root.join("agent.config.json");
        if config_path.exists() {
            let raw = fs::read_to_string(&config_path)
                .with_context(|| format!("failed to read {}", config_path.display()))?;
            let config: AgentConfig = serde_json::from_str(&raw)
                .with_context(|| format!("failed to parse {}", config_path.display()))?;
            Ok(config)
        } else {
            let config = Self::default();
            let pretty = serde_json::to_string_pretty(&config)?;
            fs::write(&config_path, pretty)
                .with_context(|| format!("failed to write {}", config_path.display()))?;
            Ok(config)
        }
    }

    pub fn ensure_layout(&self, workspace_root: &Path) -> Result<()> {
        for dir in [
            workspace_root.join(".agent"),
            self.memory_root(workspace_root),
            self.store_path(workspace_root)
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(|| workspace_root.join(".agent/store")),
            workspace_root.join(".agent/tools"),
            workspace_root.join(".agent/skills"),
            workspace_root.join(".agent/mcp"),
        ] {
            fs::create_dir_all(&dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
        }
        Ok(())
    }

    pub fn store_path(&self, workspace_root: &Path) -> PathBuf {
        workspace_root.join(&self.run_store_path)
    }

    pub fn memory_root(&self, workspace_root: &Path) -> PathBuf {
        workspace_root.join(&self.short_term_memory_dir)
    }

    pub fn summary(&self, workspace_root: &Path) -> String {
        let mut output = String::new();
        let _ = writeln!(output, "model: {}", self.model);
        let _ = writeln!(output, "reasoning_effort: {}", self.reasoning_effort);
        let _ = writeln!(output, "approval_mode: {:?}", self.approval_mode);
        let _ = writeln!(output, "execution_strategy: {:?}", self.execution_strategy);
        let _ = writeln!(
            output,
            "enable_multi_worker_review: {}",
            self.enable_multi_worker_review
        );
        let _ = writeln!(
            output,
            "degraded_mutation_mode: {}",
            self.degraded_mutation_mode
        );
        let _ = writeln!(
            output,
            "extension_runtime_enabled: {}",
            self.extension_runtime_enabled
        );
        let _ = writeln!(
            output,
            "secret_redaction_mode: {:?}",
            self.secret_redaction_mode
        );
        let _ = writeln!(
            output,
            "workspace_cleanup_on_exit: {}",
            self.workspace_cleanup_on_exit
        );
        let _ = writeln!(output, "log_format: {:?}", self.log_format);
        let _ = writeln!(output, "test_command: {:?}", self.test_command);
        let _ = writeln!(output, "build_command: {:?}", self.build_command);
        let _ = writeln!(
            output,
            "run_store_path: {}",
            self.store_path(workspace_root).display()
        );
        let _ = writeln!(
            output,
            "short_term_memory_dir: {}",
            self.memory_root(workspace_root).display()
        );
        let _ = writeln!(output, "max_turns: {}", self.max_turns);
        let _ = writeln!(output, "max_file_bytes: {}", self.max_file_bytes);
        let _ = writeln!(
            output,
            "max_search_file_bytes: {}",
            self.max_search_file_bytes
        );
        let _ = writeln!(
            output,
            "max_repo_snapshot_entries: {}",
            self.max_repo_snapshot_entries
        );
        let _ = writeln!(
            output,
            "allowed_command_prefixes: {}",
            self.allowed_command_prefixes.join(", ")
        );
        output
    }
}
