use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;

use crate::domain::{
    ExecutionPlan, MergeDecision, PatchArtifact, ReviewItem, ReviewStatus, RunGroupSummary,
    RunRecord, RunSummary, ToolCallRecord, VerificationReport, WorkerSession, WorkerStatus,
};

#[derive(Debug, Clone)]
pub struct RunStore {
    db_path: PathBuf,
}

impl RunStore {
    pub fn new(db_path: impl AsRef<Path>) -> Result<Self> {
        let store = Self {
            db_path: db_path.as_ref().to_path_buf(),
        };
        store.init()?;
        Ok(store)
    }

    fn connect(&self) -> Result<Connection> {
        Connection::open(&self.db_path)
            .with_context(|| format!("failed to open {}", self.db_path.display()))
    }

    fn init(&self) -> Result<()> {
        let conn = self.connect()?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS runs (
                run_id TEXT PRIMARY KEY,
                mode TEXT NOT NULL,
                task TEXT NOT NULL,
                model TEXT NOT NULL,
                status TEXT NOT NULL,
                started_at TEXT NOT NULL,
                finished_at TEXT,
                summary TEXT,
                changed_files_json TEXT,
                verification_passed INTEGER
            );
            CREATE TABLE IF NOT EXISTS plans (
                run_id TEXT PRIMARY KEY,
                plan_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS tool_calls (
                run_id TEXT NOT NULL,
                idx INTEGER NOT NULL,
                tool TEXT NOT NULL,
                arguments_json TEXT NOT NULL,
                approved INTEGER NOT NULL,
                output TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS patches (
                run_id TEXT NOT NULL,
                path TEXT NOT NULL,
                summary TEXT NOT NULL,
                diff TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS verifications (
                run_id TEXT PRIMARY KEY,
                report_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS run_groups (
                group_run_id TEXT PRIMARY KEY,
                mode TEXT NOT NULL,
                task TEXT NOT NULL,
                model TEXT NOT NULL,
                status TEXT NOT NULL,
                summary TEXT,
                started_at TEXT NOT NULL,
                finished_at TEXT,
                worker_count INTEGER NOT NULL,
                pending_review_count INTEGER NOT NULL,
                integration_workspace TEXT
            );
            CREATE TABLE IF NOT EXISTS worker_sessions (
                worker_run_id TEXT PRIMARY KEY,
                group_run_id TEXT NOT NULL,
                worker_id TEXT NOT NULL,
                status TEXT NOT NULL,
                task_json TEXT NOT NULL,
                environment_json TEXT NOT NULL,
                started_at TEXT NOT NULL,
                finished_at TEXT,
                summary TEXT,
                changed_files_json TEXT NOT NULL,
                verification_passed INTEGER,
                review_item_id TEXT
            );
            CREATE TABLE IF NOT EXISTS review_items (
                review_item_id TEXT PRIMARY KEY,
                parent_review_item_id TEXT,
                group_run_id TEXT NOT NULL,
                worker_run_id TEXT NOT NULL,
                worker_id TEXT NOT NULL,
                status TEXT NOT NULL,
                revision INTEGER NOT NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                changed_files_json TEXT NOT NULL,
                verification_passed INTEGER NOT NULL,
                artifact_json TEXT NOT NULL,
                reviewer_comment TEXT,
                merge_decision TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            "#,
        )?;
        Ok(())
    }

    pub fn start_run(&self, record: &RunRecord) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO runs (run_id, mode, task, model, status, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                record.run_id,
                serde_json::to_string(&record.mode)?,
                record.task,
                record.model,
                "running",
                record.started_at,
            ],
        )?;
        Ok(())
    }

    pub fn save_plan(&self, run_id: &str, plan: &ExecutionPlan) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT OR REPLACE INTO plans (run_id, plan_json) VALUES (?1, ?2)",
            params![run_id, serde_json::to_string_pretty(plan)?],
        )?;
        Ok(())
    }

    pub fn append_tool_call(
        &self,
        run_id: &str,
        idx: usize,
        record: &ToolCallRecord,
    ) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO tool_calls (run_id, idx, tool, arguments_json, approved, output, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                run_id,
                idx as i64,
                record.tool,
                record.arguments_json,
                if record.approved { 1 } else { 0 },
                record.output,
                record.created_at
            ],
        )?;
        Ok(())
    }

    pub fn save_patch(&self, run_id: &str, patch: &PatchArtifact) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO patches (run_id, path, summary, diff, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![run_id, patch.path, patch.summary, patch.diff, patch.created_at],
        )?;
        Ok(())
    }

    pub fn save_verification(&self, run_id: &str, report: &VerificationReport) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT OR REPLACE INTO verifications (run_id, report_json) VALUES (?1, ?2)",
            params![run_id, serde_json::to_string_pretty(report)?],
        )?;
        Ok(())
    }

    pub fn finish_run(&self, summary: &RunSummary) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "UPDATE runs SET status = ?2, finished_at = ?3, summary = ?4, changed_files_json = ?5, verification_passed = ?6 WHERE run_id = ?1",
            params![
                summary.run_id,
                "finished",
                summary.finished_at,
                summary.summary,
                serde_json::to_string(&summary.changed_files)?,
                if summary.verification_passed { 1 } else { 0 }
            ],
        )?;
        Ok(())
    }

    pub fn latest_run_summary(&self) -> Result<Option<RunSummary>> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT run_id, mode, task, model, COALESCE(summary, ''), COALESCE(changed_files_json, '[]'), COALESCE(verification_passed, 0), started_at, COALESCE(finished_at, '') FROM runs ORDER BY started_at DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([])?;
        if let Some(row) = rows.next()? {
            let mode_json: String = row.get(1)?;
            let changed_files_json: String = row.get(5)?;
            Ok(Some(RunSummary {
                run_id: row.get(0)?,
                mode: serde_json::from_str(&mode_json)?,
                task: row.get(2)?,
                model: row.get(3)?,
                summary: row.get(4)?,
                changed_files: serde_json::from_str(&changed_files_json)?,
                verification_passed: row.get::<_, i64>(6)? == 1,
                started_at: row.get(7)?,
                finished_at: row.get(8)?,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn create_run_group(&self, summary: &RunGroupSummary) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT OR REPLACE INTO run_groups (group_run_id, mode, task, model, status, summary, started_at, finished_at, worker_count, pending_review_count, integration_workspace) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                summary.group_run_id,
                serde_json::to_string(&summary.mode)?,
                summary.task,
                summary.model,
                summary.status,
                summary.summary,
                summary.started_at,
                summary.finished_at,
                summary.worker_count as i64,
                summary.pending_review_count as i64,
                summary.integration_workspace,
            ],
        )?;
        Ok(())
    }

    pub fn update_run_group(&self, summary: &RunGroupSummary) -> Result<()> {
        self.create_run_group(summary)
    }

    pub fn get_run_group(&self, group_run_id: &str) -> Result<Option<RunGroupSummary>> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT group_run_id, mode, task, model, status, COALESCE(summary, ''), started_at, finished_at, worker_count, pending_review_count, integration_workspace FROM run_groups WHERE group_run_id = ?1",
            params![group_run_id],
            |row| {
                let mode_json: String = row.get(1)?;
                Ok(RunGroupSummary {
                    group_run_id: row.get(0)?,
                    mode: deserialize_json_column(&mode_json)?,
                    task: row.get(2)?,
                    model: row.get(3)?,
                    status: row.get(4)?,
                    summary: row.get(5)?,
                    started_at: row.get(6)?,
                    finished_at: row.get(7)?,
                    worker_count: row.get::<_, i64>(8)? as usize,
                    pending_review_count: row.get::<_, i64>(9)? as usize,
                    integration_workspace: row.get(10)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn latest_run_group(&self) -> Result<Option<RunGroupSummary>> {
        let conn = self.connect()?;
        let maybe_id = conn
            .query_row(
                "SELECT group_run_id FROM run_groups ORDER BY started_at DESC LIMIT 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        maybe_id
            .map(|id| {
                self.get_run_group(&id)?
                    .ok_or_else(|| anyhow!("missing run group {id} after lookup"))
            })
            .transpose()
    }

    pub fn list_run_groups(&self) -> Result<Vec<RunGroupSummary>> {
        let conn = self.connect()?;
        let mut stmt =
            conn.prepare("SELECT group_run_id FROM run_groups ORDER BY started_at DESC")?;
        let ids = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|id| {
                self.get_run_group(&id)?
                    .ok_or_else(|| anyhow!("missing run group {id} after listing"))
            })
            .collect()
    }

    pub fn save_worker_session(&self, session: &WorkerSession) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT OR REPLACE INTO worker_sessions (worker_run_id, group_run_id, worker_id, status, task_json, environment_json, started_at, finished_at, summary, changed_files_json, verification_passed, review_item_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                session.worker_run_id,
                session.group_run_id,
                session.worker_id,
                serde_json::to_string(&session.status)?,
                serde_json::to_string_pretty(&session.task)?,
                serde_json::to_string_pretty(&session.environment)?,
                session.started_at,
                session.finished_at,
                session.summary,
                serde_json::to_string(&session.changed_files)?,
                session.verification_passed.map(|passed| if passed { 1 } else { 0 }),
                session.review_item_id,
            ],
        )?;
        Ok(())
    }

    pub fn get_worker_session(&self, worker_run_id: &str) -> Result<Option<WorkerSession>> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT group_run_id, worker_run_id, worker_id, status, task_json, environment_json, started_at, finished_at, summary, changed_files_json, verification_passed, review_item_id FROM worker_sessions WHERE worker_run_id = ?1",
            params![worker_run_id],
            |row| {
                let status_json: String = row.get(3)?;
                let task_json: String = row.get(4)?;
                let environment_json: String = row.get(5)?;
                let changed_files_json: String = row.get(9)?;
                Ok(WorkerSession {
                    group_run_id: row.get(0)?,
                    worker_run_id: row.get(1)?,
                    worker_id: row.get(2)?,
                    status: deserialize_json_column(&status_json)?,
                    task: deserialize_json_column(&task_json)?,
                    environment: deserialize_json_column(&environment_json)?,
                    started_at: row.get(6)?,
                    finished_at: row.get(7)?,
                    summary: row.get(8)?,
                    changed_files: deserialize_json_column(&changed_files_json)?,
                    verification_passed: row.get::<_, Option<i64>>(10)?.map(|value| value == 1),
                    review_item_id: row.get(11)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_worker_sessions(&self, group_run_id: &str) -> Result<Vec<WorkerSession>> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT worker_run_id FROM worker_sessions WHERE group_run_id = ?1 ORDER BY started_at ASC",
        )?;
        let ids = stmt
            .query_map(params![group_run_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|id| {
                self.get_worker_session(&id)?
                    .ok_or_else(|| anyhow!("missing worker session {id} after listing"))
            })
            .collect()
    }

    pub fn update_worker_status(
        &self,
        worker_run_id: &str,
        status: WorkerStatus,
        review_item_id: Option<&str>,
    ) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "UPDATE worker_sessions SET status = ?2, review_item_id = COALESCE(?3, review_item_id) WHERE worker_run_id = ?1",
            params![worker_run_id, serde_json::to_string(&status)?, review_item_id],
        )?;
        Ok(())
    }

    pub fn create_review_item(&self, item: &ReviewItem) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT OR REPLACE INTO review_items (review_item_id, parent_review_item_id, group_run_id, worker_run_id, worker_id, status, revision, title, summary, changed_files_json, verification_passed, artifact_json, reviewer_comment, merge_decision, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                item.review_item_id,
                item.parent_review_item_id,
                item.group_run_id,
                item.worker_run_id,
                item.worker_id,
                serde_json::to_string(&item.status)?,
                item.revision as i64,
                item.title,
                item.summary,
                serde_json::to_string(&item.changed_files)?,
                if item.verification_passed { 1 } else { 0 },
                serde_json::to_string_pretty(&item.artifact)?,
                item.reviewer_comment,
                serde_json::to_string(&item.merge_decision)?,
                item.created_at,
                item.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_review_item(&self, review_item_id: &str) -> Result<Option<ReviewItem>> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT review_item_id, parent_review_item_id, group_run_id, worker_run_id, worker_id, status, revision, title, summary, changed_files_json, verification_passed, artifact_json, reviewer_comment, merge_decision, created_at, updated_at FROM review_items WHERE review_item_id = ?1",
            params![review_item_id],
            |row| {
                let status_json: String = row.get(5)?;
                let changed_files_json: String = row.get(9)?;
                let artifact_json: String = row.get(11)?;
                let merge_json: String = row.get(13)?;
                Ok(ReviewItem {
                    review_item_id: row.get(0)?,
                    parent_review_item_id: row.get(1)?,
                    group_run_id: row.get(2)?,
                    worker_run_id: row.get(3)?,
                    worker_id: row.get(4)?,
                    status: deserialize_json_column(&status_json)?,
                    revision: row.get::<_, i64>(6)? as usize,
                    title: row.get(7)?,
                    summary: row.get(8)?,
                    changed_files: deserialize_json_column(&changed_files_json)?,
                    verification_passed: row.get::<_, i64>(10)? == 1,
                    artifact: deserialize_json_column(&artifact_json)?,
                    reviewer_comment: row.get(12)?,
                    merge_decision: deserialize_json_column(&merge_json)?,
                    created_at: row.get(14)?,
                    updated_at: row.get(15)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_review_items(
        &self,
        group_run_id: Option<&str>,
        pending_only: bool,
    ) -> Result<Vec<ReviewItem>> {
        let conn = self.connect()?;
        let sql = match (group_run_id.is_some(), pending_only) {
            (true, true) => {
                "SELECT review_item_id FROM review_items WHERE group_run_id = ?1 AND status = ?2 ORDER BY created_at ASC"
            }
            (true, false) => {
                "SELECT review_item_id FROM review_items WHERE group_run_id = ?1 ORDER BY created_at ASC"
            }
            (false, true) => {
                "SELECT review_item_id FROM review_items WHERE status = ?1 ORDER BY created_at ASC"
            }
            (false, false) => "SELECT review_item_id FROM review_items ORDER BY created_at ASC",
        };
        let mut stmt = conn.prepare(sql)?;
        let pending_json = serde_json::to_string(&ReviewStatus::Pending)?;
        let ids = match (group_run_id, pending_only) {
            (Some(group), true) => stmt
                .query_map(params![group, pending_json], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
            (Some(group), false) => stmt
                .query_map(params![group], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
            (None, true) => stmt
                .query_map(params![pending_json], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
            (None, false) => stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        };
        ids.into_iter()
            .map(|id| {
                self.get_review_item(&id)?
                    .ok_or_else(|| anyhow!("missing review item {id} after listing"))
            })
            .collect()
    }

    pub fn update_review_item(
        &self,
        review_item_id: &str,
        status: ReviewStatus,
        comment: Option<&str>,
        merge_decision: MergeDecision,
    ) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "UPDATE review_items SET status = ?2, reviewer_comment = ?3, merge_decision = ?4, updated_at = datetime('now') WHERE review_item_id = ?1",
            params![
                review_item_id,
                serde_json::to_string(&status)?,
                comment,
                serde_json::to_string(&merge_decision)?,
            ],
        )?;
        Ok(())
    }

    pub fn next_review_revision(&self, worker_id: &str, group_run_id: &str) -> Result<usize> {
        let conn = self.connect()?;
        let revision = conn.query_row(
            "SELECT COALESCE(MAX(revision), 0) FROM review_items WHERE group_run_id = ?1 AND worker_id = ?2",
            params![group_run_id, worker_id],
            |row| row.get::<_, i64>(0),
        )?;
        Ok(revision as usize + 1)
    }
}

fn deserialize_json_column<T: DeserializeOwned>(raw: &str) -> rusqlite::Result<T> {
    serde_json::from_str(raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })
}
