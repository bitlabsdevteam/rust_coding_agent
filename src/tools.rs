use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow};
use chrono::Utc;
use reqwest::blocking::Client as HttpClient;
use serde_json::Value;
use walkdir::WalkDir;

use crate::approval::{evaluate_command, evaluate_download};
use crate::config::AgentConfig;
use crate::domain::{CommandOutcome, PatchArtifact, ToolOutcome};
use crate::errors::AgentError;
use crate::patch::unified_diff;
use crate::web_search::{PerplexitySearchClient, WebSearchRequest};

#[derive(Debug, Clone)]
pub struct ToolRegistry {
    workspace_root: PathBuf,
    config: AgentConfig,
}

impl ToolRegistry {
    pub fn new(workspace_root: impl AsRef<Path>, config: AgentConfig) -> Self {
        Self {
            workspace_root: workspace_root.as_ref().to_path_buf(),
            config,
        }
    }

    pub fn summary(&self, allow_mutation: bool) -> String {
        let mut tools = vec![
            "list_files { path?: string, max_entries?: number }",
            "search_files { pattern: string, path?: string, max_matches?: number }",
            "read_file { path: string, start_line?: number, end_line?: number }",
            "web_search { query: string, max_results?: number, country?: string, domains?: string[] }",
            "git_status {}",
            "git_diff {}",
        ];
        if allow_mutation {
            tools.extend([
                "run_command { command: string, cwd?: string }",
                "download_file { url: string, path: string }",
                "apply_patch { path: string, content: string, summary: string }",
            ]);
        }
        tools.join("\n")
    }

    pub fn execute(
        &self,
        tool: &str,
        arguments: &Value,
        allow_mutation: bool,
    ) -> Result<ToolOutcome> {
        match tool {
            "list_files" => self.list_files(arguments),
            "search_files" => self.search_files(arguments),
            "read_file" => self.read_file(arguments),
            "web_search" => self.web_search(arguments),
            "git_status" => self.git_status(),
            "git_diff" => self.git_diff(),
            "run_command" if allow_mutation => self.run_command(arguments),
            "download_file" if allow_mutation => self.download_file(arguments),
            "apply_patch" if allow_mutation => self.apply_patch(arguments),
            other => Err(anyhow!("unknown or disallowed tool `{other}`")),
        }
    }

    pub fn run_shell_command(&self, command: &str) -> Result<CommandOutcome> {
        let approval = evaluate_command(command, &self.config)?;
        if !approval.approved {
            return Ok(CommandOutcome {
                approved: false,
                output: approval.reason,
            });
        }
        let output = Command::new("zsh")
            .arg("-lc")
            .arg(command)
            .current_dir(&self.workspace_root)
            .output()
            .with_context(|| format!("failed to execute `{command}`"))?;
        let mut rendered = String::new();
        rendered.push_str(&String::from_utf8_lossy(&output.stdout));
        if !output.stderr.is_empty() {
            rendered.push_str("\n[stderr]\n");
            rendered.push_str(&String::from_utf8_lossy(&output.stderr));
        }
        if rendered.len() > self.config.command_output_limit {
            rendered.truncate(self.config.command_output_limit);
            rendered.push_str("\n... [truncated]");
        }
        Ok(CommandOutcome {
            approved: true,
            output: format!(
                "{}\nexit_code={}",
                rendered.trim(),
                output.status.code().unwrap_or(-1)
            ),
        })
    }

    fn list_files(&self, arguments: &Value) -> Result<ToolOutcome> {
        let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
        let max_entries = arguments
            .get("max_entries")
            .and_then(Value::as_u64)
            .unwrap_or(200) as usize;
        let base = self.resolve_path(path)?;
        let mut files = Vec::new();
        for entry in WalkDir::new(base).into_iter().filter_map(Result::ok) {
            if entry.file_type().is_file() {
                files.push(
                    entry
                        .path()
                        .strip_prefix(&self.workspace_root)
                        .unwrap_or(entry.path())
                        .display()
                        .to_string(),
                );
            }
            if files.len() >= max_entries {
                break;
            }
        }
        files.sort();
        Ok(ToolOutcome {
            display: files.join("\n"),
            changed_files: Vec::new(),
            patch: None,
        })
    }

    fn search_files(&self, arguments: &Value) -> Result<ToolOutcome> {
        let pattern = arguments
            .get("pattern")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("search_files requires `pattern`"))?;
        let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
        let max_matches = arguments
            .get("max_matches")
            .and_then(Value::as_u64)
            .unwrap_or(100) as usize;
        let base = self.resolve_path(path)?;

        let mut matches = Vec::new();
        for entry in WalkDir::new(base).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let file_path = entry.path();
            let Ok(content) = fs::read_to_string(file_path) else {
                continue;
            };
            for (idx, line) in content.lines().enumerate() {
                if line.contains(pattern) {
                    matches.push(format!(
                        "{}:{}:{}",
                        file_path
                            .strip_prefix(&self.workspace_root)
                            .unwrap_or(file_path)
                            .display(),
                        idx + 1,
                        line.trim()
                    ));
                    if matches.len() >= max_matches {
                        break;
                    }
                }
            }
            if matches.len() >= max_matches {
                break;
            }
        }
        Ok(ToolOutcome {
            display: matches.join("\n"),
            changed_files: Vec::new(),
            patch: None,
        })
    }

    fn read_file(&self, arguments: &Value) -> Result<ToolOutcome> {
        let path = arguments
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("read_file requires `path`"))?;
        let start_line = arguments
            .get("start_line")
            .and_then(Value::as_u64)
            .unwrap_or(1) as usize;
        let end_line = arguments
            .get("end_line")
            .and_then(Value::as_u64)
            .unwrap_or(start_line as u64 + 200) as usize;
        let full_path = self.resolve_path(path)?;
        let content = fs::read_to_string(&full_path)
            .with_context(|| format!("failed to read {}", full_path.display()))?;
        let rendered = content
            .lines()
            .enumerate()
            .filter(|(idx, _)| {
                let line_no = *idx + 1;
                line_no >= start_line && line_no <= end_line
            })
            .map(|(idx, line)| format!("{:>4}: {}", idx + 1, line))
            .collect::<Vec<_>>()
            .join("\n");
        Ok(ToolOutcome {
            display: rendered,
            changed_files: Vec::new(),
            patch: None,
        })
    }

    fn git_status(&self) -> Result<ToolOutcome> {
        let outcome = Command::new("git")
            .arg("status")
            .arg("--short")
            .current_dir(&self.workspace_root)
            .output();
        let display = match outcome {
            Ok(output) => String::from_utf8_lossy(&output.stdout).to_string(),
            Err(_) => "git status unavailable (not a git repo or git missing)".to_string(),
        };
        Ok(ToolOutcome {
            display,
            changed_files: Vec::new(),
            patch: None,
        })
    }

    fn git_diff(&self) -> Result<ToolOutcome> {
        let outcome = Command::new("git")
            .arg("diff")
            .current_dir(&self.workspace_root)
            .output();
        let display = match outcome {
            Ok(output) => String::from_utf8_lossy(&output.stdout).to_string(),
            Err(_) => "git diff unavailable (not a git repo or git missing)".to_string(),
        };
        Ok(ToolOutcome {
            display,
            changed_files: Vec::new(),
            patch: None,
        })
    }

    fn run_command(&self, arguments: &Value) -> Result<ToolOutcome> {
        let command = arguments
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("run_command requires `command`"))?;
        let outcome = self.run_shell_command(command)?;
        Ok(ToolOutcome {
            display: outcome.output,
            changed_files: Vec::new(),
            patch: None,
        })
    }

    fn apply_patch(&self, arguments: &Value) -> Result<ToolOutcome> {
        let path = arguments
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("apply_patch requires `path`"))?;
        let content = arguments
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("apply_patch requires `content`"))?;
        let summary = arguments
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("model-generated patch");

        let full_path = self.resolve_path(path)?;
        let previous = fs::read_to_string(&full_path).unwrap_or_default();
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&full_path, content)
            .with_context(|| format!("failed to write {}", full_path.display()))?;
        let diff = unified_diff(path, &previous, content);
        let artifact = PatchArtifact {
            path: path.to_string(),
            summary: summary.to_string(),
            diff,
            created_at: Utc::now().to_rfc3339(),
        };
        Ok(ToolOutcome {
            display: format!("updated {}", path),
            changed_files: vec![path.to_string()],
            patch: Some(artifact),
        })
    }

    fn download_file(&self, arguments: &Value) -> Result<ToolOutcome> {
        let url = arguments
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("download_file requires `url`"))?;
        let path = arguments
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("download_file requires `path`"))?;

        let approval = evaluate_download(url, path, &self.config)?;
        if !approval.approved {
            return Ok(ToolOutcome {
                display: approval.reason,
                changed_files: Vec::new(),
                patch: None,
            });
        }

        let full_path = self.resolve_path(path)?;
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let response = HttpClient::new()
            .get(url)
            .send()
            .with_context(|| format!("failed to download {url}"))?
            .error_for_status()
            .with_context(|| format!("download request failed for {url}"))?;
        let bytes = response.bytes().context("failed to read download body")?;
        fs::write(&full_path, &bytes)
            .with_context(|| format!("failed to write {}", full_path.display()))?;

        Ok(ToolOutcome {
            display: format!("downloaded {url} -> {path} ({} bytes)", bytes.len()),
            changed_files: vec![path.to_string()],
            patch: None,
        })
    }

    fn web_search(&self, arguments: &Value) -> Result<ToolOutcome> {
        let query = arguments
            .get("query")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("web_search requires `query`"))?;
        let max_results = arguments
            .get("max_results")
            .and_then(Value::as_u64)
            .map(|value| value as usize);
        let country = arguments
            .get("country")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let domains = arguments
            .get("domains")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|items| !items.is_empty());

        let request = WebSearchRequest {
            query: query.to_string(),
            max_results,
            country,
            search_domain_filter: domains,
        };
        let client = PerplexitySearchClient::from_env()?;
        let response = client.search(&request)?;
        let rendered = if response.results.is_empty() {
            "no search results returned".to_string()
        } else {
            response
                .results
                .iter()
                .enumerate()
                .map(|(idx, result)| {
                    let date = result
                        .date
                        .as_deref()
                        .filter(|value| !value.is_empty())
                        .unwrap_or("unknown");
                    format!(
                        "{}. {}\n   url: {}\n   date: {}\n   snippet: {}",
                        idx + 1,
                        result.title,
                        result.url,
                        date,
                        result.snippet
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(ToolOutcome {
            display: rendered,
            changed_files: Vec::new(),
            patch: None,
        })
    }

    fn resolve_path(&self, path: &str) -> Result<PathBuf> {
        let candidate = self.workspace_root.join(path);
        let normalized = normalize_path(&candidate);
        let workspace = normalize_path(&self.workspace_root);
        if !normalized.starts_with(&workspace) {
            return Err(AgentError::PathOutsideWorkspace(normalized).into());
        }
        Ok(normalized)
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            std::path::Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}
