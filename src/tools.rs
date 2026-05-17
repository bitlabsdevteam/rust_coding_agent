use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow};
use chrono::Utc;
use ignore::WalkBuilder;
use reqwest::blocking::Client as HttpClient;
use serde_json::Value;

use crate::approval::{evaluate_command, evaluate_download};
use crate::config::AgentConfig;
use crate::domain::{CommandOutcome, ExtensionInvocationRecord, PatchArtifact, ToolOutcome};
use crate::errors::AgentError;
use crate::extensibility::{ExtensionKind, RuntimeExtension, load_snapshot};
use crate::patch::unified_diff;
use crate::web_search::{PerplexitySearchClient, WebSearchRequest};

#[derive(Debug, Clone)]
pub struct ToolRegistry {
    workspace_root: PathBuf,
    config: AgentConfig,
    runtime_extensions: Vec<RuntimeExtension>,
}

impl ToolRegistry {
    pub fn new(workspace_root: impl AsRef<Path>, config: AgentConfig) -> Self {
        let workspace_root = workspace_root.as_ref().to_path_buf();
        let runtime_extensions = if config.extension_runtime_enabled {
            load_snapshot(&workspace_root)
                .map(|snapshot| snapshot.runtime_extensions())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Self {
            workspace_root,
            config,
            runtime_extensions,
        }
    }

    pub fn summary(&self, allow_mutation: bool) -> String {
        let mut tools = vec![
            "list_files { path?: string, max_entries?: number }".to_string(),
            "search_files { pattern: string, path?: string, max_matches?: number }".to_string(),
            "read_file { path: string, start_line?: number, end_line?: number }".to_string(),
            "web_search { query: string, max_results?: number, country?: string, domains?: string[] }"
                .to_string(),
            "git_status {}".to_string(),
            "git_diff {}".to_string(),
        ];
        if allow_mutation {
            tools.extend([
                "run_command { command: string, cwd?: string }".to_string(),
                "download_file { url: string, path: string }".to_string(),
                "apply_patch { path: string, content: string, summary: string }".to_string(),
            ]);
            for extension in &self.runtime_extensions {
                tools.push(match extension.kind {
                    ExtensionKind::Tool => {
                        format!("tool::{} {{ input?: object }}", slugify(&extension.name))
                    }
                    ExtensionKind::Mcp => {
                        format!("mcp::{} {{ input?: object }}", slugify(&extension.name))
                    }
                    ExtensionKind::Skill => continue,
                });
            }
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
            other if allow_mutation => self.execute_extension(other, arguments),
            other => Err(anyhow!("unknown or disallowed tool `{other}`")),
        }
    }

    pub fn run_shell_command(&self, command: &str) -> Result<CommandOutcome> {
        let approval = evaluate_command(command, &self.config)?;
        if !approval.approved {
            let reason = approval.reason.clone();
            return Ok(CommandOutcome {
                approved: false,
                exit_code: None,
                stdout: String::new(),
                stderr: reason.clone(),
                combined_output: format!("command denied: {}", reason),
                approval: Some(approval.structured),
            });
        }
        let output = Command::new("zsh")
            .arg("-lc")
            .arg(command)
            .current_dir(&self.workspace_root)
            .output()
            .with_context(|| format!("failed to execute `{command}`"))?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let mut rendered = stdout.clone();
        if !output.stderr.is_empty() {
            rendered.push_str("\n[stderr]\n");
            rendered.push_str(&stderr);
        }
        if rendered.len() > self.config.command_output_limit {
            rendered.truncate(self.config.command_output_limit);
            rendered.push_str("\n... [truncated]");
        }
        let exit_code = output.status.code().unwrap_or(-1);
        let combined_output = format!("{}\nexit_code={}", rendered.trim(), exit_code);
        Ok(CommandOutcome {
            approved: true,
            exit_code: Some(exit_code),
            stdout,
            stderr,
            combined_output,
            approval: Some(approval.structured),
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
        for entry in self.workspace_walker(&base).build().filter_map(Result::ok) {
            if entry
                .file_type()
                .is_some_and(|file_type| file_type.is_file())
            {
                files.push(self.relative_display(entry.path()));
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
            command_outcome: None,
            extension_invocation: None,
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
        let mut skipped_binary = 0usize;
        let mut skipped_oversized = 0usize;
        for entry in self.workspace_walker(&base).build().filter_map(Result::ok) {
            if !entry
                .file_type()
                .is_some_and(|file_type| file_type.is_file())
            {
                continue;
            }
            let file_path = entry.path();
            if self.is_oversized(file_path, self.config.max_search_file_bytes)? {
                skipped_oversized += 1;
                continue;
            }
            if is_binary_file(file_path)? {
                skipped_binary += 1;
                continue;
            }
            let Ok(content) = fs::read_to_string(file_path) else {
                skipped_binary += 1;
                continue;
            };
            for (idx, line) in content.lines().enumerate() {
                if line.contains(pattern) {
                    matches.push(format!(
                        "{}:{}:{}",
                        self.relative_display(file_path),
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
        let mut display = matches.join("\n");
        if skipped_binary > 0 || skipped_oversized > 0 {
            if !display.is_empty() {
                display.push('\n');
            }
            display.push_str(&format!(
                "skipped_files: binary={} oversized={}",
                skipped_binary, skipped_oversized
            ));
        }
        Ok(ToolOutcome {
            display,
            changed_files: Vec::new(),
            patch: None,
            command_outcome: None,
            extension_invocation: None,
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
        if self.is_oversized(&full_path, self.config.max_file_bytes)? {
            return Err(anyhow!(
                "read_file refused oversized file {} (limit {} bytes)",
                path,
                self.config.max_file_bytes
            ));
        }
        if is_binary_file(&full_path)? {
            return Err(anyhow!("read_file refused binary file {}", path));
        }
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
            command_outcome: None,
            extension_invocation: None,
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
            command_outcome: None,
            extension_invocation: None,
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
            command_outcome: None,
            extension_invocation: None,
        })
    }

    fn run_command(&self, arguments: &Value) -> Result<ToolOutcome> {
        let command = arguments
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("run_command requires `command`"))?;
        let outcome = self.run_shell_command(command)?;
        Ok(ToolOutcome {
            display: outcome.combined_output.clone(),
            changed_files: Vec::new(),
            patch: None,
            command_outcome: Some(outcome),
            extension_invocation: None,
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
        let previous_bytes = fs::read(&full_path).unwrap_or_default();
        let previous = String::from_utf8_lossy(&previous_bytes).to_string();
        let pre_hash = Some(hash_bytes(&previous_bytes));
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&full_path, content)
            .with_context(|| format!("failed to write {}", full_path.display()))?;
        let post_hash = Some(hash_bytes(content.as_bytes()));
        let diff = unified_diff(path, &previous, content);
        let artifact = PatchArtifact {
            path: path.to_string(),
            summary: summary.to_string(),
            diff,
            pre_hash,
            post_hash,
            created_at: Utc::now().to_rfc3339(),
        };
        Ok(ToolOutcome {
            display: format!("updated {}", path),
            changed_files: vec![path.to_string()],
            patch: Some(artifact),
            command_outcome: None,
            extension_invocation: None,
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
                command_outcome: None,
                extension_invocation: None,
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
            command_outcome: None,
            extension_invocation: None,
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
        let client = PerplexitySearchClient::from_config(&self.config)?;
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
            command_outcome: None,
            extension_invocation: None,
        })
    }

    fn execute_extension(&self, tool: &str, arguments: &Value) -> Result<ToolOutcome> {
        let Some(extension) = self
            .runtime_extensions
            .iter()
            .find(|entry| runtime_tool_name(entry) == tool)
        else {
            return Err(anyhow!("unknown or disallowed tool `{tool}`"));
        };
        validate_extension_arguments(extension, arguments)?;

        if let Some(healthcheck) = extension.healthcheck_command.as_deref() {
            let outcome = self.run_shell_command(healthcheck)?;
            if !outcome.approved || outcome.exit_code != Some(0) {
                return Err(anyhow!(
                    "{} `{}` health check failed: {}",
                    extension_kind_label(&extension.kind),
                    extension.name,
                    outcome.combined_output
                ));
            }
        }

        let approval = evaluate_command(&extension.command, &self.config)?;
        if !approval.approved {
            let output = format!(
                "{} `{}` denied by approval policy: {}",
                extension_kind_label(&extension.kind),
                extension.name,
                approval.reason
            );
            return Ok(ToolOutcome {
                display: output.clone(),
                changed_files: Vec::new(),
                patch: None,
                command_outcome: Some(CommandOutcome {
                    approved: false,
                    exit_code: None,
                    stdout: String::new(),
                    stderr: approval.reason.clone(),
                    combined_output: output.clone(),
                    approval: Some(approval.structured),
                }),
                extension_invocation: Some(ExtensionInvocationRecord {
                    extension_type: extension_kind_label(&extension.kind).to_string(),
                    name: extension.name.clone(),
                    command: extension.command.clone(),
                    approved: false,
                    success: false,
                    output,
                    created_at: Utc::now().to_rfc3339(),
                }),
            });
        }

        let input_json = serde_json::to_string(arguments)?;
        let output = Command::new("zsh")
            .arg("-lc")
            .arg(&extension.command)
            .env("AGENT_EXTENSION_INPUT", &input_json)
            .env("AGENT_EXTENSION_NAME", &extension.name)
            .current_dir(&self.workspace_root)
            .output()
            .with_context(|| {
                format!(
                    "failed to execute {} `{}`",
                    extension_kind_label(&extension.kind),
                    extension.name
                )
            })?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let combined = if stderr.trim().is_empty() {
            stdout.clone()
        } else if stdout.trim().is_empty() {
            stderr.clone()
        } else {
            format!("{stdout}\n[stderr]\n{stderr}")
        };
        let success = output.status.success();
        Ok(ToolOutcome {
            display: combined.clone(),
            changed_files: Vec::new(),
            patch: None,
            command_outcome: None,
            extension_invocation: Some(ExtensionInvocationRecord {
                extension_type: extension_kind_label(&extension.kind).to_string(),
                name: extension.name.clone(),
                command: extension.command.clone(),
                approved: true,
                success,
                output: combined,
                created_at: Utc::now().to_rfc3339(),
            }),
        })
    }

    fn resolve_path(&self, path: &str) -> Result<PathBuf> {
        let workspace = canonical_or_normalized(&self.workspace_root)?;
        let candidate = normalize_path(&self.workspace_root.join(path));
        if candidate.exists() {
            let canonical = fs::canonicalize(&candidate)
                .with_context(|| format!("failed to canonicalize {}", candidate.display()))?;
            if !canonical.starts_with(&workspace) {
                return Err(AgentError::PathOutsideWorkspace(canonical).into());
            }
            return Ok(canonical);
        }
        let existing_ancestor = nearest_existing_ancestor(&candidate);
        let ancestor_canonical = fs::canonicalize(existing_ancestor).with_context(|| {
            format!(
                "failed to canonicalize ancestor {}",
                existing_ancestor.display()
            )
        })?;
        if !ancestor_canonical.starts_with(&workspace) {
            return Err(AgentError::PathOutsideWorkspace(candidate).into());
        }
        Ok(candidate)
    }

    pub fn path_exists_in_workspace(&self, path: &str) -> Result<bool> {
        Ok(self.resolve_path(path)?.exists())
    }

    fn relative_display(&self, path: &Path) -> String {
        path.strip_prefix(&self.workspace_root)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    fn workspace_walker(&self, base: &Path) -> WalkBuilder {
        let mut builder = WalkBuilder::new(base);
        builder
            .hidden(false)
            .git_ignore(true)
            .git_exclude(true)
            .parents(true)
            .filter_entry(|entry| {
                let components = entry
                    .path()
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy().to_string())
                    .collect::<Vec<_>>();
                !components
                    .iter()
                    .any(|part| part == ".git" || part == "target")
                    && !components
                        .windows(2)
                        .any(|window| window[0] == ".agent" && window[1] == "workspaces")
            });
        builder
    }

    fn is_oversized(&self, path: &Path, max_bytes: u64) -> Result<bool> {
        Ok(fs::metadata(path)
            .with_context(|| format!("failed to stat {}", path.display()))?
            .len()
            > max_bytes)
    }
}

fn runtime_tool_name(extension: &RuntimeExtension) -> String {
    match extension.kind {
        ExtensionKind::Tool => format!("tool::{}", slugify(&extension.name)),
        ExtensionKind::Mcp => format!("mcp::{}", slugify(&extension.name)),
        ExtensionKind::Skill => format!("skill::{}", slugify(&extension.name)),
    }
}

fn extension_kind_label(kind: &ExtensionKind) -> &'static str {
    match kind {
        ExtensionKind::Tool => "tool",
        ExtensionKind::Skill => "skill",
        ExtensionKind::Mcp => "mcp",
    }
}

fn validate_extension_arguments(extension: &RuntimeExtension, arguments: &Value) -> Result<()> {
    let Some(schema) = extension.args_schema.as_ref() else {
        return Ok(());
    };
    let Some(required) = schema.get("required").and_then(Value::as_array) else {
        return Ok(());
    };
    let object = arguments
        .as_object()
        .ok_or_else(|| anyhow!("extension `{}` expected object arguments", extension.name))?;
    for key in required.iter().filter_map(Value::as_str) {
        if !object.contains_key(key) {
            return Err(anyhow!(
                "extension `{}` missing required argument `{}`",
                extension.name,
                key
            ));
        }
    }
    Ok(())
}

fn slugify(input: &str) -> String {
    input
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

pub fn hash_file_if_exists(path: &Path) -> Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    Ok(Some(hash_bytes(&bytes)))
}

fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn canonical_or_normalized(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        fs::canonicalize(path).with_context(|| format!("failed to canonicalize {}", path.display()))
    } else {
        Ok(normalize_path(path))
    }
}

fn nearest_existing_ancestor(path: &Path) -> &Path {
    let mut current = path;
    while !current.exists() {
        let Some(parent) = current.parent() else {
            break;
        };
        current = parent;
    }
    current
}

fn is_binary_file(path: &Path) -> Result<bool> {
    let mut file = fs::File::open(path)
        .with_context(|| format!("failed to open {} for binary check", path.display()))?;
    let mut buffer = [0u8; 1024];
    let len = file
        .read(&mut buffer)
        .with_context(|| format!("failed to read {}", path.display()))?;
    Ok(buffer[..len].contains(&0))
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
