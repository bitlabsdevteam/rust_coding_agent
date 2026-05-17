use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;

use crate::config::SecretRedactionMode;
use crate::domain::{
    ExecutionPlan, ExtensionInvocationRecord, MergeDecision, PatchArtifact, ProviderFailureRecord,
    ReviewItem, ReviewStatus, RunGroupSummary, RunInspection, RunRecord, RunStatus, RunSummary,
    SessionMode, StoredRun, ToolCallRecord, TranscriptEntry, VerificationReport, WorkerSession,
    WorkerStatus,
};
use crate::redaction::Redactor;

#[derive(Debug, Clone)]
pub struct RunStore {
    db_path: PathBuf,
    redactor: Redactor,
}

impl RunStore {
    pub fn new(db_path: impl AsRef<Path>) -> Result<Self> {
        Self::new_with_redaction(db_path, SecretRedactionMode::Strict)
    }

    pub fn new_with_redaction(
        db_path: impl AsRef<Path>,
        mode: SecretRedactionMode,
    ) -> Result<Self> {
        let store = Self {
            db_path: db_path.as_ref().to_path_buf(),
            redactor: Redactor::new(mode),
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
            CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                description TEXT NOT NULL,
                applied_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS redaction_events (
                run_id TEXT NOT NULL,
                sink TEXT NOT NULL,
                reason TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS extension_invocations (
                run_id TEXT NOT NULL,
                idx INTEGER NOT NULL,
                extension_type TEXT NOT NULL,
                name TEXT NOT NULL,
                command TEXT NOT NULL,
                approved INTEGER NOT NULL,
                success INTEGER NOT NULL,
                output TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            "#,
        )?;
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
            CREATE TABLE IF NOT EXISTS transcript_entries (
                run_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                kind TEXT,
                created_at TEXT NOT NULL,
                PRIMARY KEY (run_id, seq)
            );
            CREATE TABLE IF NOT EXISTS tool_calls (
                run_id TEXT NOT NULL,
                idx INTEGER NOT NULL,
                tool TEXT NOT NULL,
                arguments_json TEXT NOT NULL,
                approved INTEGER NOT NULL,
                output TEXT NOT NULL,
                command_outcome_json TEXT,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS patches (
                run_id TEXT NOT NULL,
                path TEXT NOT NULL,
                summary TEXT NOT NULL,
                diff TEXT NOT NULL,
                pre_hash TEXT,
                post_hash TEXT,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS verifications (
                run_id TEXT PRIMARY KEY,
                report_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS provider_failures (
                run_id TEXT NOT NULL,
                phase TEXT NOT NULL,
                classification TEXT NOT NULL,
                message TEXT NOT NULL,
                retry_count INTEGER NOT NULL,
                created_at TEXT NOT NULL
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
                worker_base_revision TEXT,
                integration_revision_at_review TEXT,
                stale_conflict_status TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            "#,
        )?;
        self.apply_migrations(&conn)?;
        Ok(())
    }

    fn apply_migrations(&self, conn: &Connection) -> Result<()> {
        for migration in MIGRATIONS {
            let exists = conn
                .query_row(
                    "SELECT 1 FROM schema_migrations WHERE version = ?1",
                    params![migration.version],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            if exists {
                continue;
            }
            (migration.apply)(conn)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, description, applied_at) VALUES (?1, ?2, datetime('now'))",
                params![migration.version, migration.description],
            )?;
        }
        Ok(())
    }

    pub fn start_run(&self, record: &RunRecord) -> Result<()> {
        let conn = self.connect()?;
        let task = self
            .redactor
            .sanitize_for_sink("store.run.task", &record.task);
        conn.execute(
            "INSERT INTO runs (run_id, mode, task, model, status, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                record.run_id,
                serde_json::to_string(&record.mode)?,
                task.sanitized,
                record.model,
                serde_json::to_string(&RunStatus::Running)?,
                record.started_at,
            ],
        )?;
        self.persist_redaction_events(&conn, &record.run_id, task.events)?;
        Ok(())
    }

    pub fn update_run_status(
        &self,
        run_id: &str,
        status: RunStatus,
        finished_at: Option<&str>,
    ) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "UPDATE runs SET status = ?2, finished_at = COALESCE(?3, finished_at) WHERE run_id = ?1",
            params![run_id, serde_json::to_string(&status)?, finished_at],
        )?;
        Ok(())
    }

    pub fn get_run(&self, run_id: &str) -> Result<Option<StoredRun>> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT run_id, mode, task, model, status, started_at, finished_at, summary, COALESCE(changed_files_json, '[]'), verification_passed FROM runs WHERE run_id = ?1",
            params![run_id],
            |row| {
                let mode_json: String = row.get(1)?;
                let status_json: String = row.get(4)?;
                let changed_files_json: String = row.get(8)?;
                Ok(StoredRun {
                    run_id: row.get(0)?,
                    mode: deserialize_json_column(&mode_json)?,
                    task: row.get(2)?,
                    model: row.get(3)?,
                    status: deserialize_json_column_with_fallback(&status_json, parse_run_status)?,
                    started_at: row.get(5)?,
                    finished_at: row.get(6)?,
                    summary: row.get(7)?,
                    changed_files: deserialize_json_column(&changed_files_json)?,
                    verification_passed: row.get::<_, Option<i64>>(9)?.map(|value| value == 1),
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_run_inspection(&self, run_id: &str) -> Result<Option<RunInspection>> {
        let Some(run) = self.get_run(run_id)? else {
            return Ok(None);
        };
        let transcript = self.load_transcript(run_id)?;
        let transcript_complete = self.transcript_persistence_complete(run_id, &transcript)?;
        let tool_turns = self.load_tool_calls(run_id)?.len();
        let resumable = run
            .status
            .is_resumable(run.summary.is_some(), transcript_complete);
        Ok(Some(RunInspection {
            run,
            transcript_entries: transcript.len(),
            tool_turns,
            transcript_complete,
            resumable,
        }))
    }

    pub fn is_resumable(&self, run_id: &str, mode: SessionMode) -> Result<bool> {
        let Some(run) = self.get_run(run_id)? else {
            return Ok(false);
        };
        if run.mode != mode {
            return Ok(false);
        }
        let transcript = self.load_transcript(run_id)?;
        Ok(run
            .status
            .is_resumable(run.summary.is_some(), self.transcript_persistence_complete(run_id, &transcript)?))
    }

    pub fn save_plan(&self, run_id: &str, plan: &ExecutionPlan) -> Result<()> {
        let conn = self.connect()?;
        let plan_json = self
            .redactor
            .sanitize_for_sink("store.plan", &serde_json::to_string_pretty(plan)?);
        conn.execute(
            "INSERT OR REPLACE INTO plans (run_id, plan_json) VALUES (?1, ?2)",
            params![run_id, plan_json.sanitized],
        )?;
        self.persist_redaction_events(&conn, run_id, plan_json.events)?;
        Ok(())
    }

    pub fn load_plan(&self, run_id: &str) -> Result<Option<ExecutionPlan>> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT plan_json FROM plans WHERE run_id = ?1",
            params![run_id],
            |row| {
                let plan_json: String = row.get(0)?;
                deserialize_json_column(&plan_json)
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn append_transcript_entry(&self, run_id: &str, entry: &TranscriptEntry) -> Result<()> {
        let conn = self.connect()?;
        let seq = conn.query_row(
            "SELECT COALESCE(MAX(seq), -1) + 1 FROM transcript_entries WHERE run_id = ?1",
            params![run_id],
            |row| row.get::<_, i64>(0),
        )?;
        let content = self
            .redactor
            .sanitize_for_sink("store.transcript.content", &entry.content);
        let created_at = entry
            .created_at
            .clone()
            .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
        conn.execute(
            "INSERT INTO transcript_entries (run_id, seq, role, content, kind, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                run_id,
                seq,
                entry.role,
                content.sanitized,
                entry.kind,
                created_at,
            ],
        )?;
        self.persist_redaction_events(&conn, run_id, content.events)?;
        Ok(())
    }

    pub fn load_transcript(&self, run_id: &str) -> Result<Vec<TranscriptEntry>> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT role, content, kind, created_at FROM transcript_entries WHERE run_id = ?1 ORDER BY seq ASC",
        )?;
        let entries = stmt
            .query_map(params![run_id], |row| {
                Ok(TranscriptEntry {
                    role: row.get(0)?,
                    content: row.get(1)?,
                    kind: row.get(2)?,
                    created_at: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(entries)
    }

    pub fn append_tool_call(
        &self,
        run_id: &str,
        idx: usize,
        record: &ToolCallRecord,
    ) -> Result<()> {
        let conn = self.connect()?;
        let arguments = self
            .redactor
            .sanitize_for_sink("store.tool_call.arguments", &record.arguments_json);
        let output = self
            .redactor
            .sanitize_for_sink("store.tool_call.output", &record.output);
        let command_outcome_json = record
            .command_outcome
            .as_ref()
            .map(serde_json::to_string_pretty)
            .transpose()?
            .map(|value| {
                self.redactor
                    .sanitize_for_sink("store.tool_call.command_outcome", &value)
            });
        conn.execute(
            "INSERT INTO tool_calls (run_id, idx, tool, arguments_json, approved, output, command_outcome_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                run_id,
                idx as i64,
                record.tool,
                arguments.sanitized,
                if record.approved { 1 } else { 0 },
                output.sanitized,
                command_outcome_json.as_ref().map(|value| value.sanitized.clone()),
                record.created_at
            ],
        )?;
        self.persist_redaction_events(
            &conn,
            run_id,
            arguments
                .events
                .into_iter()
                .chain(output.events)
                .chain(
                    command_outcome_json
                        .into_iter()
                        .flat_map(|value| value.events.into_iter()),
                )
                .collect(),
        )?;
        Ok(())
    }

    pub fn save_patch(&self, run_id: &str, patch: &PatchArtifact) -> Result<()> {
        let conn = self.connect()?;
        let summary = self
            .redactor
            .sanitize_for_sink("store.patch.summary", &patch.summary);
        let diff = self
            .redactor
            .sanitize_for_sink("store.patch.diff", &patch.diff);
        conn.execute(
            "INSERT INTO patches (run_id, path, summary, diff, pre_hash, post_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                run_id,
                patch.path,
                summary.sanitized,
                diff.sanitized,
                patch.pre_hash,
                patch.post_hash,
                patch.created_at
            ],
        )?;
        self.persist_redaction_events(
            &conn,
            run_id,
            summary.events.into_iter().chain(diff.events).collect(),
        )?;
        Ok(())
    }

    pub fn save_provider_failure(&self, failure: &ProviderFailureRecord) -> Result<()> {
        let conn = self.connect()?;
        let message = self
            .redactor
            .sanitize_for_sink("store.provider_failure", &failure.message);
        conn.execute(
            "INSERT INTO provider_failures (run_id, phase, classification, message, retry_count, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                failure.run_id,
                failure.phase,
                failure.classification,
                message.sanitized,
                failure.retry_count as i64,
                failure.created_at,
            ],
        )?;
        self.persist_redaction_events(&conn, &failure.run_id, message.events)?;
        Ok(())
    }

    pub fn save_verification(&self, run_id: &str, report: &VerificationReport) -> Result<()> {
        let conn = self.connect()?;
        let report_json = self
            .redactor
            .sanitize_for_sink("store.verification", &serde_json::to_string_pretty(report)?);
        conn.execute(
            "INSERT OR REPLACE INTO verifications (run_id, report_json) VALUES (?1, ?2)",
            params![run_id, report_json.sanitized],
        )?;
        self.persist_redaction_events(&conn, run_id, report_json.events)?;
        Ok(())
    }

    pub fn finish_run(&self, summary: &RunSummary) -> Result<()> {
        let conn = self.connect()?;
        let sanitized = self
            .redactor
            .sanitize_for_sink("store.run.summary", &summary.summary);
        conn.execute(
            "UPDATE runs SET status = ?2, finished_at = ?3, summary = ?4, changed_files_json = ?5, verification_passed = ?6 WHERE run_id = ?1",
            params![
                summary.run_id,
                serde_json::to_string(&RunStatus::Completed)?,
                summary.finished_at,
                sanitized.sanitized,
                serde_json::to_string(&summary.changed_files)?,
                if summary.verification_passed { 1 } else { 0 }
            ],
        )?;
        self.persist_redaction_events(&conn, &summary.run_id, sanitized.events)?;
        Ok(())
    }

    pub fn load_tool_calls(&self, run_id: &str) -> Result<Vec<ToolCallRecord>> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT tool, arguments_json, approved, output, command_outcome_json, created_at FROM tool_calls WHERE run_id = ?1 ORDER BY idx ASC",
        )?;
        let records = stmt
            .query_map(params![run_id], |row| {
                let command_outcome_json: Option<String> = row.get(4)?;
                Ok(ToolCallRecord {
                    tool: row.get(0)?,
                    arguments_json: row.get(1)?,
                    approved: row.get::<_, i64>(2)? == 1,
                    output: row.get(3)?,
                    command_outcome: command_outcome_json
                        .as_deref()
                        .map(deserialize_json_column)
                        .transpose()?,
                    created_at: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(records)
    }

    pub fn load_patches(&self, run_id: &str) -> Result<Vec<PatchArtifact>> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT path, summary, diff, pre_hash, post_hash, created_at FROM patches WHERE run_id = ?1 ORDER BY created_at ASC",
        )?;
        let records = stmt
            .query_map(params![run_id], |row| {
                Ok(PatchArtifact {
                    path: row.get(0)?,
                    summary: row.get(1)?,
                    diff: row.get(2)?,
                    pre_hash: row.get(3)?,
                    post_hash: row.get(4)?,
                    created_at: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(records)
    }

    pub fn load_verification(&self, run_id: &str) -> Result<Option<VerificationReport>> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT report_json FROM verifications WHERE run_id = ?1",
            params![run_id],
            |row| {
                let report_json: String = row.get(0)?;
                deserialize_json_column(&report_json)
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn save_extension_invocation(
        &self,
        run_id: &str,
        idx: usize,
        record: &ExtensionInvocationRecord,
    ) -> Result<()> {
        let conn = self.connect()?;
        let output = self
            .redactor
            .sanitize_for_sink("store.extension.output", &record.output);
        conn.execute(
            "INSERT INTO extension_invocations (run_id, idx, extension_type, name, command, approved, success, output, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                run_id,
                idx as i64,
                record.extension_type,
                record.name,
                record.command,
                if record.approved { 1 } else { 0 },
                if record.success { 1 } else { 0 },
                output.sanitized,
                record.created_at,
            ],
        )?;
        self.persist_redaction_events(&conn, run_id, output.events)?;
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
        let task = self
            .redactor
            .sanitize_for_sink("store.run_group.task", &summary.task);
        let summary_text = self
            .redactor
            .sanitize_for_sink("store.run_group.summary", &summary.summary);
        conn.execute(
            "INSERT OR REPLACE INTO run_groups (group_run_id, mode, task, model, status, summary, started_at, finished_at, worker_count, pending_review_count, integration_workspace) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                summary.group_run_id,
                serde_json::to_string(&summary.mode)?,
                task.sanitized,
                summary.model,
                summary.status,
                summary_text.sanitized,
                summary.started_at,
                summary.finished_at,
                summary.worker_count as i64,
                summary.pending_review_count as i64,
                summary.integration_workspace,
            ],
        )?;
        self.persist_redaction_events(
            &conn,
            &summary.group_run_id,
            task.events.into_iter().chain(summary_text.events).collect(),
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
        let task_json = self.redactor.sanitize_for_sink(
            "store.worker.task",
            &serde_json::to_string_pretty(&session.task)?,
        );
        let environment_json = self.redactor.sanitize_for_sink(
            "store.worker.environment",
            &serde_json::to_string_pretty(&session.environment)?,
        );
        let summary = self.redactor.sanitize_for_sink(
            "store.worker.summary",
            session.summary.as_deref().unwrap_or_default(),
        );
        conn.execute(
            "INSERT OR REPLACE INTO worker_sessions (worker_run_id, group_run_id, worker_id, status, task_json, environment_json, started_at, finished_at, summary, changed_files_json, verification_passed, review_item_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                session.worker_run_id,
                session.group_run_id,
                session.worker_id,
                serde_json::to_string(&session.status)?,
                task_json.sanitized,
                environment_json.sanitized,
                session.started_at,
                session.finished_at,
                if summary.sanitized.is_empty() {
                    None::<String>
                } else {
                    Some(summary.sanitized)
                },
                serde_json::to_string(&session.changed_files)?,
                session.verification_passed.map(|passed| if passed { 1 } else { 0 }),
                session.review_item_id,
            ],
        )?;
        self.persist_redaction_events(
            &conn,
            &session.worker_run_id,
            task_json
                .events
                .into_iter()
                .chain(environment_json.events)
                .chain(summary.events)
                .collect(),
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
        let summary = self
            .redactor
            .sanitize_for_sink("store.review.summary", &item.summary);
        let artifact_json = self.redactor.sanitize_for_sink(
            "store.review.artifact",
            &serde_json::to_string_pretty(&item.artifact)?,
        );
        let comment = self.redactor.sanitize_for_sink(
            "store.review.comment",
            item.reviewer_comment.as_deref().unwrap_or_default(),
        );
        conn.execute(
            "INSERT OR REPLACE INTO review_items (review_item_id, parent_review_item_id, group_run_id, worker_run_id, worker_id, status, revision, title, summary, changed_files_json, verification_passed, artifact_json, reviewer_comment, merge_decision, worker_base_revision, integration_revision_at_review, stale_conflict_status, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                item.review_item_id,
                item.parent_review_item_id,
                item.group_run_id,
                item.worker_run_id,
                item.worker_id,
                serde_json::to_string(&item.status)?,
                item.revision as i64,
                item.title,
                summary.sanitized,
                serde_json::to_string(&item.changed_files)?,
                if item.verification_passed { 1 } else { 0 },
                artifact_json.sanitized,
                if comment.sanitized.is_empty() {
                    None::<String>
                } else {
                    Some(comment.sanitized)
                },
                serde_json::to_string(&item.merge_decision)?,
                item.worker_base_revision,
                item.integration_revision_at_review,
                item.stale_conflict_status,
                item.created_at,
                item.updated_at,
            ],
        )?;
        self.persist_redaction_events(
            &conn,
            &item.worker_run_id,
            summary
                .events
                .into_iter()
                .chain(artifact_json.events)
                .chain(comment.events)
                .collect(),
        )?;
        Ok(())
    }

    pub fn get_review_item(&self, review_item_id: &str) -> Result<Option<ReviewItem>> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT review_item_id, parent_review_item_id, group_run_id, worker_run_id, worker_id, status, revision, title, summary, changed_files_json, verification_passed, artifact_json, reviewer_comment, merge_decision, worker_base_revision, integration_revision_at_review, stale_conflict_status, created_at, updated_at FROM review_items WHERE review_item_id = ?1",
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
                    worker_base_revision: row.get(14)?,
                    integration_revision_at_review: row.get(15)?,
                    stale_conflict_status: row.get(16)?,
                    created_at: row.get(17)?,
                    updated_at: row.get(18)?,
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

    pub fn mark_review_item_stale(
        &self,
        review_item_id: &str,
        base_revision: Option<&str>,
        integration_revision: Option<&str>,
        status_text: &str,
    ) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "UPDATE review_items SET status = ?2, merge_decision = ?3, worker_base_revision = ?4, integration_revision_at_review = ?5, stale_conflict_status = ?6, updated_at = datetime('now') WHERE review_item_id = ?1",
            params![
                review_item_id,
                serde_json::to_string(&ReviewStatus::RepairRequested)?,
                serde_json::to_string(&MergeDecision::RepairRequested)?,
                base_revision,
                integration_revision,
                status_text,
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

    pub fn repair_incomplete_run_transcript(&self, run_id: &str) -> Result<Vec<TranscriptEntry>> {
        let transcript = self.load_transcript(run_id)?;
        let tool_calls = self.load_tool_calls(run_id)?;
        let tool_entries = transcript
            .iter()
            .filter(|entry| entry.role == "tool_result")
            .count();
        if tool_entries >= tool_calls.len() {
            return Ok(transcript);
        }

        let missing_calls = &tool_calls[tool_entries..];
        for call in missing_calls {
            let entry = TranscriptEntry {
                role: "tool_result".to_string(),
                content: format!(
                    "tool={}\nrationale=[recovered from persisted tool call]\nargs={}\noutput={}",
                    call.tool, call.arguments_json, call.output
                ),
                kind: Some("synthetic_recovery".to_string()),
                created_at: Some(call.created_at.clone()),
            };
            self.append_transcript_entry(run_id, &entry)?;
        }
        let repaired = self.load_transcript(run_id)?;
        let status = self
            .get_run(run_id)?
            .map(|run| run.status)
            .unwrap_or(RunStatus::Running);
        if status == RunStatus::FailedResumeIncomplete {
            self.update_run_status(run_id, RunStatus::Failed, None)?;
        }
        Ok(repaired)
    }

    fn transcript_persistence_complete(
        &self,
        run_id: &str,
        transcript: &[TranscriptEntry],
    ) -> Result<bool> {
        if transcript.is_empty() {
            return Ok(false);
        }
        let tool_calls = self.load_tool_calls(run_id)?;
        let tool_entries = transcript
            .iter()
            .filter(|entry| entry.role == "tool_result")
            .count();
        Ok(tool_entries >= tool_calls.len())
    }

    fn persist_redaction_events(
        &self,
        conn: &Connection,
        run_id: &str,
        events: Vec<crate::redaction::RedactionEvent>,
    ) -> Result<()> {
        for event in events {
            conn.execute(
                "INSERT INTO redaction_events (run_id, sink, reason, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![run_id, event.sink, event.reason, event.created_at],
            )?;
        }
        Ok(())
    }
}

struct Migration {
    version: i64,
    description: &'static str,
    apply: fn(&Connection) -> Result<()>,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        description: "add additive production readiness columns",
        apply: |conn| {
            add_column_if_missing(conn, "tool_calls", "command_outcome_json", "TEXT")?;
            add_column_if_missing(conn, "patches", "pre_hash", "TEXT")?;
            add_column_if_missing(conn, "patches", "post_hash", "TEXT")?;
            add_column_if_missing(conn, "review_items", "worker_base_revision", "TEXT")?;
            add_column_if_missing(
                conn,
                "review_items",
                "integration_revision_at_review",
                "TEXT",
            )?;
            add_column_if_missing(conn, "review_items", "stale_conflict_status", "TEXT")?;
            Ok(())
        },
    },
    Migration {
        version: 2,
        description: "add transcript entries table for exact run resume",
        apply: |conn| {
            conn.execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS transcript_entries (
                    run_id TEXT NOT NULL,
                    seq INTEGER NOT NULL,
                    role TEXT NOT NULL,
                    content TEXT NOT NULL,
                    kind TEXT,
                    created_at TEXT NOT NULL,
                    PRIMARY KEY (run_id, seq)
                );
                "#,
            )?;
            Ok(())
        },
    },
];

fn deserialize_json_column<T: DeserializeOwned>(raw: &str) -> rusqlite::Result<T> {
    serde_json::from_str(raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })
}

fn deserialize_json_column_with_fallback<T: DeserializeOwned>(
    raw: &str,
    fallback: fn(&str) -> Option<T>,
) -> rusqlite::Result<T> {
    match serde_json::from_str(raw) {
        Ok(value) => Ok(value),
        Err(_) => fallback(raw).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                "failed to deserialize legacy text value".into(),
            )
        }),
    }
}

fn parse_run_status(raw: &str) -> Option<RunStatus> {
    match raw.trim_matches('"') {
        "running" => Some(RunStatus::Running),
        "paused" => Some(RunStatus::Paused),
        "completed" | "finished" => Some(RunStatus::Completed),
        "failed" => Some(RunStatus::Failed),
        "failed_resume_incomplete" => Some(RunStatus::FailedResumeIncomplete),
        "aborted" => Some(RunStatus::Aborted),
        _ => None,
    }
}

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    column_type: &str,
) -> Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !columns.iter().any(|name| name == column) {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {column_type}"),
            [],
        )?;
    }
    Ok(())
}
