use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryEntry {
    pub name: String,
    pub description: String,
    pub content: Option<String>,
    pub command: Option<String>,
    pub path: Option<String>,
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
        let _ = writeln!(output, "- {}: {}", entry.name, entry.description);
    }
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
