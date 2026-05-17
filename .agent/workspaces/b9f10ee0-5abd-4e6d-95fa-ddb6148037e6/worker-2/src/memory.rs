use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::Utc;

use crate::domain::{ExecutionPlan, VerificationReport};

#[derive(Debug, Clone)]
pub struct MemoryManager {
    root: PathBuf,
}

impl MemoryManager {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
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

    fn initialize_memory_dir(&self, dir: &Path, task: &str) -> Result<()> {
        fs::create_dir_all(dir)?;
        fs::write(
            dir.join("working-memory.md"),
            format!(
                "# Working Memory\n\n## Task\n\n{}\n\n## Findings\n\n- Run started at {}\n",
                task,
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
        existing.push_str(&format!("\n## {}\n\n{}\n", heading, note));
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
            summary,
            verification.passed,
            verification
                .checks
                .iter()
                .map(|check| format!("- {}: {} ({})", check.name, check.passed, check.details))
                .collect::<Vec<_>>()
                .join("\n")
        );
        fs::write(dir.join("summary.md"), content)
            .with_context(|| "failed to write summary.md".to_string())?;
        Ok(())
    }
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
