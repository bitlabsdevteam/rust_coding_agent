use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionKind {
    Tool,
    Skill,
    Mcp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeMetadata {
    pub enabled: bool,
    pub args_schema: Option<Value>,
    pub healthcheck_command: Option<String>,
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RegistryEntry {
    pub name: String,
    pub description: String,
    pub content: Option<String>,
    pub command: Option<String>,
    pub path: Option<String>,
    pub runtime: RuntimeMetadata,
}

impl Default for RegistryEntry {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            content: None,
            command: None,
            path: None,
            runtime: RuntimeMetadata::default(),
        }
    }
}

impl Default for RuntimeMetadata {
    fn default() -> Self {
        Self {
            enabled: true,
            args_schema: None,
            healthcheck_command: None,
            timeout_seconds: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeExtension {
    pub kind: ExtensionKind,
    pub name: String,
    pub description: String,
    pub command: String,
    pub args_schema: Option<Value>,
    pub healthcheck_command: Option<String>,
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct RegistrySnapshot {
    pub tools: Vec<RegistryEntry>,
    pub skills: Vec<RegistryEntry>,
    pub mcps: Vec<RegistryEntry>,
}

impl RegistrySnapshot {
    pub fn summary(&self) -> String {
        let mut output = String::new();
        write_group(&mut output, "Tools", &self.tools);
        write_group(&mut output, "Skills", &self.skills);
        write_group(&mut output, "MCP", &self.mcps);
        output
    }

    pub fn runtime_extensions(&self) -> Vec<RuntimeExtension> {
        let mut extensions = Vec::new();
        extensions.extend(runtime_entries(&self.tools, ExtensionKind::Tool));
        extensions.extend(runtime_entries(&self.mcps, ExtensionKind::Mcp));
        extensions
    }

    pub fn skill_prompt_context(&self) -> Option<String> {
        let skills = self
            .skills
            .iter()
            .filter(|entry| entry.runtime.enabled)
            .filter_map(|entry| {
                entry
                    .content
                    .as_ref()
                    .map(|content| format!("### {}\n{}", entry.name, content.trim()))
            })
            .collect::<Vec<_>>();
        if skills.is_empty() {
            None
        } else {
            Some(format!("## Loaded Skills\n\n{}", skills.join("\n\n")))
        }
    }
}

pub fn save_entry(root: &Path, group: &str, entry: &RegistryEntry) -> Result<PathBuf> {
    let dir = root.join(".agent").join(group);
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.json", slugify(&entry.name)));
    fs::write(&path, serde_json::to_string_pretty(entry)?)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(path)
}

pub fn load_snapshot(root: &Path) -> Result<RegistrySnapshot> {
    Ok(RegistrySnapshot {
        tools: load_group(root, "tools")?,
        skills: load_group(root, "skills")?,
        mcps: load_group(root, "mcp")?,
    })
}

pub fn list_group(root: &Path, group: &str) -> Result<Vec<RegistryEntry>> {
    load_group(root, group)
}

fn load_group(root: &Path, group: &str) -> Result<Vec<RegistryEntry>> {
    let dir = root.join(".agent").join(group);
    if !dir.exists() {
        return Ok(Vec::new());
    }

    let mut entries = Vec::new();
    for item in fs::read_dir(&dir)? {
        let item = item?;
        let path = item.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let parsed: RegistryEntry = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse {}", path.display()))?;
        entries.push(parsed);
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

fn write_group(output: &mut String, label: &str, entries: &[RegistryEntry]) {
    let _ = writeln!(output, "{label}:");
    if entries.is_empty() {
        let _ = writeln!(output, "- none");
        return;
    }
    for entry in entries {
        let status = if entry.runtime.enabled {
            "enabled"
        } else {
            "disabled"
        };
        let runtime = if entry.command.is_some() {
            "runtime"
        } else {
            "metadata"
        };
        let _ = writeln!(
            output,
            "- {}: {} [{} {}]",
            entry.name, entry.description, runtime, status
        );
    }
}

fn runtime_entries(entries: &[RegistryEntry], kind: ExtensionKind) -> Vec<RuntimeExtension> {
    entries
        .iter()
        .filter(|entry| entry.runtime.enabled)
        .filter_map(|entry| {
            entry.command.as_ref().map(|command| RuntimeExtension {
                kind: kind.clone(),
                name: entry.name.clone(),
                description: entry.description.clone(),
                command: command.clone(),
                args_schema: entry.runtime.args_schema.clone(),
                healthcheck_command: entry.runtime.healthcheck_command.clone(),
                timeout_seconds: entry.runtime.timeout_seconds,
            })
        })
        .collect()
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
