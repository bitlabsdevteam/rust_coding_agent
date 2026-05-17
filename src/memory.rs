use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::Utc;

use crate::config::SecretRedactionMode;
use crate::domain::{ExecutionPlan, VerificationReport};
use crate::redaction::Redactor;

#[derive(Debug, Clone)]
pub struct MemoryManager {
    root: PathBuf,
    redactor: Redactor,
}

impl MemoryManager {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self::new_with_redaction(root, SecretRedactionMode::Strict)
    }

    pub fn new_with_redaction(root: impl AsRef<Path>, mode: SecretRedactionMode) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
            redactor: Redactor::new(mode),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn run_dir(&self, run_id: &str) -> PathBuf {
        self.root.join(run_id)
    }

    pub fn group_dir(&self, group_run_id: &str) -> PathBuf {
        self.root.join(group_run_id)
    }

    pub fn supervisor_dir(&self, group_run_id: &str) -> PathBuf {
        self.group_dir(group_run_id).join("supervisor")
    }

    pub fn worker_dir(&self, group_run_id: &str, worker_id: &str) -> PathBuf {
        self.group_dir(group_run_id).join("workers").join(worker_id)
    }

    pub fn initialize_run(&self, run_id: &str, task: &str) -> Result<()> {
        let run_dir = self.run_dir(run_id);
        self.initialize_memory_dir(&run_dir, task)
    }

    pub fn initialize_supervisor_run(&self, group_run_id: &str, task: &str) -> Result<()> {
        fs::create_dir_all(self.group_dir(group_run_id).join("workers"))?;
        self.initialize_memory_dir(&self.supervisor_dir(group_run_id), task)
    }

    pub fn initialize_worker_run(
        &self,
        group_run_id: &str,
        worker_id: &str,
        task: &str,
    ) -> Result<()> {
        self.initialize_memory_dir(&self.worker_dir(group_run_id, worker_id), task)
    }

    pub fn write_plan(&self, run_id: &str, plan: &ExecutionPlan) -> Result<()> {
        self.write_plan_file(&self.run_dir(run_id), plan)
    }

    pub fn write_supervisor_plan(&self, group_run_id: &str, plan: &ExecutionPlan) -> Result<()> {
        self.write_plan_file(&self.supervisor_dir(group_run_id), plan)
    }

    pub fn write_worker_plan(
        &self,
        group_run_id: &str,
        worker_id: &str,
        plan: &ExecutionPlan,
    ) -> Result<()> {
        self.write_plan_file(&self.worker_dir(group_run_id, worker_id), plan)
    }

    pub fn append_note(&self, run_id: &str, heading: &str, note: &str) -> Result<()> {
        self.append_note_in_dir(&self.run_dir(run_id), heading, note)
    }

    pub fn append_supervisor_note(
        &self,
        group_run_id: &str,
        heading: &str,
        note: &str,
    ) -> Result<()> {
        self.append_note_in_dir(&self.supervisor_dir(group_run_id), heading, note)
    }

    pub fn append_worker_note(
        &self,
        group_run_id: &str,
        worker_id: &str,
        heading: &str,
        note: &str,
    ) -> Result<()> {
        self.append_note_in_dir(&self.worker_dir(group_run_id, worker_id), heading, note)
    }

    pub fn compact_context(&self, max_chars: usize) -> Result<CompactResult> {
        fs::create_dir_all(&self.root)?;
        let mut run_dirs = fs::read_dir(&self.root)
            .with_context(|| format!("failed to read {}", self.root.display()))?
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
            .collect::<Vec<_>>();
        run_dirs.sort_by_key(|entry| {
            entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
        });
        run_dirs.reverse();

        let mut sections = Vec::new();
        for entry in run_dirs.into_iter().take(12) {
            let run_id = entry.file_name().to_string_lossy().to_string();
            let dir = entry.path();
            let section = compact_run_dir(&run_id, &dir)?;
            if !section.trim().is_empty() {
                sections.push(section);
            }
        }

        let mut content = format!(
            "# Compacted Context\n\nGenerated: {}\nPurpose: high-efficiency context for future agent turns. This file intentionally omits raw tool logs, verbose transcripts, and likely secrets.\n\n",
            Utc::now().to_rfc3339()
        );
        if sections.is_empty() {
            content.push_str("No prior run memory was available to compact.\n");
        } else {
            content.push_str(&sections.join("\n\n"));
            content.push('\n');
        }
        let original_chars = content.len();
        if content.len() > max_chars {
            content.truncate(max_chars.saturating_sub(80));
            content.push_str("\n\n[compact.md truncated to configured max_chars]\n");
        }
        let path = self.root.join("compact.md");
        fs::write(&path, &content)
            .with_context(|| format!("failed to write {}", path.display()))?;
        Ok(CompactResult {
            path,
            source_runs: sections.len(),
            original_chars,
            compacted_chars: content.len(),
        })
    }

    pub fn read_compact_context(&self, max_chars: usize) -> Result<Option<String>> {
        let path = self.root.join("compact.md");
        if !path.exists() {
            return Ok(None);
        }
        let mut content = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        if content.len() > max_chars {
            content.truncate(max_chars.saturating_sub(60));
            content.push_str("\n[compact context truncated for prompt]\n");
        }
        Ok(Some(content))
    }

    pub fn write_summary(
        &self,
        run_id: &str,
        summary: &str,
        verification: &VerificationReport,
    ) -> Result<()> {
        self.write_summary_file(&self.run_dir(run_id), summary, verification)
    }

    pub fn write_worker_summary(
        &self,
        group_run_id: &str,
        worker_id: &str,
        summary: &str,
        verification: &VerificationReport,
    ) -> Result<()> {
        self.write_summary_file(
            &self.worker_dir(group_run_id, worker_id),
            summary,
            verification,
        )
    }

    pub fn append_resume_event(&self, run_id: &str, note: &str) -> Result<()> {
        self.append_note(run_id, "Resume Event", note)
    }

    fn initialize_memory_dir(&self, dir: &Path, task: &str) -> Result<()> {
        fs::create_dir_all(dir)?;
        fs::write(
            dir.join("working-memory.md"),
            format!(
                "# Working Memory\n\n## Task\n\n{}\n\n## Findings\n\n- Run started at {}\n",
                self.redactor
                    .sanitize_for_sink("memory.task", task)
                    .sanitized
                    .trim(),
                Utc::now().to_rfc3339()
            ),
        )?;
        Ok(())
    }

    fn write_plan_file(&self, dir: &Path, plan: &ExecutionPlan) -> Result<()> {
        fs::create_dir_all(dir)?;
        let body = format!(
            "# Plan\n\n## Summary\n\n{}\n\n## Steps\n\n{}\n\n## Risks\n\n{}\n\n## Assumptions\n\n{}\n\n## Success Criteria\n\n{}\n",
            plan.summary,
            plan.steps
                .iter()
                .map(|step| format!("- {}: {} -> {}", step.id, step.title, step.expected_result))
                .collect::<Vec<_>>()
                .join("\n"),
            bullet_lines(&plan.risks),
            bullet_lines(&plan.assumptions),
            bullet_lines(&plan.success_criteria)
        );
        fs::write(dir.join("plan.md"), body)?;
        Ok(())
    }

    fn append_note_in_dir(&self, dir: &Path, heading: &str, note: &str) -> Result<()> {
        fs::create_dir_all(dir)?;
        let path = dir.join("working-memory.md");
        let mut existing = fs::read_to_string(&path).unwrap_or_default();
        let sanitized_heading = self
            .redactor
            .sanitize_for_sink("memory.heading", heading)
            .sanitized;
        let sanitized_note = self
            .redactor
            .sanitize_for_sink("memory.note", note)
            .sanitized;
        existing.push_str(&format!(
            "\n## {}\n\n{}\n",
            sanitized_heading, sanitized_note
        ));
        fs::write(path, existing)?;
        Ok(())
    }

    fn write_summary_file(
        &self,
        dir: &Path,
        summary: &str,
        verification: &VerificationReport,
    ) -> Result<()> {
        fs::create_dir_all(dir)?;
        let content = format!(
            "# Summary\n\n{}\n\n## Verification\n\nPassed: {}\n\n{}\n",
            self.redactor
                .sanitize_for_sink("memory.summary", summary)
                .sanitized,
            verification.passed,
            verification
                .checks
                .iter()
                .map(|check| {
                    let details = self
                        .redactor
                        .sanitize_for_sink("memory.verification", &check.details)
                        .sanitized;
                    format!("- {}: {} ({})", check.name, check.passed, details)
                })
                .collect::<Vec<_>>()
                .join("\n")
        );
        fs::write(dir.join("summary.md"), content)
            .with_context(|| "failed to write summary.md".to_string())?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct CompactResult {
    pub path: PathBuf,
    pub source_runs: usize,
    pub original_chars: usize,
    pub compacted_chars: usize,
}

fn bullet_lines(items: &[String]) -> String {
    if items.is_empty() {
        "- none".to_string()
    } else {
        items
            .iter()
            .map(|item| format!("- {}", item))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn compact_run_dir(run_id: &str, dir: &Path) -> Result<String> {
    let mut lines = Vec::new();
    if let Some(task) = extract_section(&dir.join("working-memory.md"), "Task")? {
        lines.push(format!("- task: {}", one_line(&task, 240)));
    }
    if let Some(plan_summary) = extract_section(&dir.join("plan.md"), "Summary")? {
        lines.push(format!("- plan: {}", one_line(&plan_summary, 240)));
    }
    if let Some(summary) = extract_summary(&dir.join("summary.md"))? {
        lines.push(format!("- outcome: {}", one_line(&summary, 320)));
    }
    let findings = compact_findings(&dir.join("working-memory.md"))?;
    if !findings.is_empty() {
        lines.push(format!("- retained findings: {}", findings.join(" | ")));
    }

    if lines.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("## Run {run_id}\n{}", lines.join("\n")))
}

fn extract_section(path: &Path, heading: &str) -> Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    let content =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let marker = format!("## {heading}");
    let Some(start) = content.find(&marker) else {
        return Ok(None);
    };
    let after = &content[start + marker.len()..];
    let next_heading = after.find("\n## ").unwrap_or(after.len());
    let section = sanitize_text(&after[..next_heading]);
    Ok(Some(section.trim().to_string()).filter(|value| !value.is_empty()))
}

fn extract_summary(path: &Path) -> Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    let content =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let body = content
        .strip_prefix("# Summary")
        .unwrap_or(&content)
        .split("\n## Verification")
        .next()
        .unwrap_or("")
        .trim();
    let verification = extract_section(path, "Verification")?
        .map(|value| one_line(&value, 180))
        .unwrap_or_default();
    let summary = if verification.is_empty() {
        sanitize_text(body)
    } else {
        format!("{}; verification: {}", sanitize_text(body), verification)
    };
    Ok(Some(summary).filter(|value| !value.trim().is_empty()))
}

fn compact_findings(path: &Path) -> Result<Vec<String>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let content =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut findings = Vec::new();
    for section in content.split("\n## ").skip(1) {
        if section.starts_with("Task") || section.starts_with("Findings") {
            continue;
        }
        let mut section_lines = section.lines();
        let heading = section_lines.next().unwrap_or("").trim();
        let body = section_lines.collect::<Vec<_>>().join(" ");
        let sanitized = sanitize_text(&body);
        if sanitized.trim().is_empty() {
            continue;
        }
        findings.push(format!("{heading}: {}", one_line(&sanitized, 180)));
        if findings.len() >= 4 {
            break;
        }
    }
    Ok(findings)
}

fn sanitize_text(input: &str) -> String {
    Redactor::new(SecretRedactionMode::Strict)
        .sanitize_for_sink("memory.compact", input)
        .sanitized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            if line.len() > 400 {
                format!("{}...", &line[..400])
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn one_line(input: &str, max_chars: usize) -> String {
    let compact = input.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.len() > max_chars {
        format!("{}...", &compact[..max_chars])
    } else {
        compact
    }
}
