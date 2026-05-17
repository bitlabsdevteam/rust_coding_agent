use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRequest {
    pub task: String,
    pub mode: SessionMode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    Plan,
    Chat,
    Execute,
}

impl fmt::Display for SessionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Plan => "plan",
            Self::Chat => "chat",
            Self::Execute => "exec",
        };
        write!(f, "{value}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Paused,
    Completed,
    Failed,
    FailedResumeIncomplete,
    Aborted,
}

impl RunStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Aborted)
    }

    pub fn is_resumable(&self, summary_present: bool, transcript_complete: bool) -> bool {
        if !transcript_complete {
            return false;
        }
        match self {
            Self::Running | Self::Paused => true,
            Self::Failed | Self::FailedResumeIncomplete => !summary_present,
            Self::Completed | Self::Aborted => false,
        }
    }
}

impl fmt::Display for RunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::FailedResumeIncomplete => "failed_resume_incomplete",
            Self::Aborted => "aborted",
        };
        write!(f, "{value}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionPlan {
    pub summary: String,
    pub steps: Vec<PlanStep>,
    pub risks: Vec<String>,
    pub assumptions: Vec<String>,
    pub success_criteria: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: usize,
    pub title: String,
    pub action: String,
    pub expected_result: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptContext {
    pub repo_snapshot: String,
    pub agent_instructions: Option<String>,
    pub config_summary: String,
    pub tool_summary: String,
    pub extensions_summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssistantDecision {
    pub rationale: String,
    #[serde(flatten)]
    pub action: DecisionAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum DecisionAction {
    ToolCall {
        tool: String,
        arguments: Value,
    },
    Final {
        summary: String,
        changed_files: Vec<String>,
        next_steps: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub tool: String,
    pub arguments_json: String,
    pub approved: bool,
    pub output: String,
    pub command_outcome: Option<CommandOutcome>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchArtifact {
    pub path: String,
    pub summary: String,
    pub diff: String,
    pub pre_hash: Option<String>,
    pub post_hash: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationCheck {
    pub name: String,
    pub passed: bool,
    pub details: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationReport {
    pub passed: bool,
    pub checks: Vec<VerificationCheck>,
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub run_id: String,
    pub mode: SessionMode,
    pub task: String,
    pub model: String,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSummary {
    pub run_id: String,
    pub mode: SessionMode,
    pub task: String,
    pub model: String,
    pub summary: String,
    pub changed_files: Vec<String>,
    pub verification_passed: bool,
    pub started_at: String,
    pub finished_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredRun {
    pub run_id: String,
    pub mode: SessionMode,
    pub task: String,
    pub model: String,
    pub status: RunStatus,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub summary: Option<String>,
    pub changed_files: Vec<String>,
    pub verification_passed: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunInspection {
    pub run: StoredRun,
    pub transcript_entries: usize,
    pub tool_turns: usize,
    pub transcript_complete: bool,
    pub resumable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub approved: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub combined_output: String,
    pub approval: Option<CommandApprovalResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandApprovalResult {
    pub original_command: String,
    pub parsed_segments: Vec<CommandSegmentDecision>,
    pub final_decision: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandSegmentDecision {
    pub segment: String,
    pub approved: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolOutcome {
    pub display: String,
    pub changed_files: Vec<String>,
    pub patch: Option<PatchArtifact>,
    pub command_outcome: Option<CommandOutcome>,
    pub extension_invocation: Option<ExtensionInvocationRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupervisorTask {
    pub group_run_id: String,
    pub task: String,
    pub mode: SessionMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskGraph {
    pub summary: String,
    pub tasks: Vec<WorkerTask>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerTask {
    pub worker_id: String,
    pub title: String,
    pub task: String,
    pub plan_step_ids: Vec<usize>,
    pub allow_mutation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkerStatus {
    Queued,
    Running,
    ReviewPending,
    Approved,
    Rejected,
    Repairing,
    Complete,
    Failed,
}

impl fmt::Display for WorkerStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::ReviewPending => "review_pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Repairing => "repairing",
            Self::Complete => "complete",
            Self::Failed => "failed",
        };
        write!(f, "{value}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Pending,
    Approved,
    Rejected,
    RepairRequested,
    Repairing,
    Merged,
}

impl fmt::Display for ReviewStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::RepairRequested => "repair_requested",
            Self::Repairing => "repairing",
            Self::Merged => "merged",
        };
        write!(f, "{value}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergeDecision {
    Pending,
    Approved,
    Rejected,
    RepairRequested,
    Merged,
    Skipped,
}

impl fmt::Display for MergeDecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::RepairRequested => "repair_requested",
            Self::Merged => "merged",
            Self::Skipped => "skipped",
        };
        write!(f, "{value}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionEnvironment {
    pub workspace_path: String,
    pub integration_workspace_path: Option<String>,
    pub branch: Option<String>,
    pub isolation_kind: String,
    pub degraded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerSession {
    pub group_run_id: String,
    pub worker_run_id: String,
    pub worker_id: String,
    pub task: WorkerTask,
    pub status: WorkerStatus,
    pub environment: ExecutionEnvironment,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub summary: Option<String>,
    pub changed_files: Vec<String>,
    pub verification_passed: Option<bool>,
    pub review_item_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerArtifact {
    pub worker_run_id: String,
    pub worker_id: String,
    pub revision: usize,
    pub patch_summary: String,
    pub changed_files: Vec<String>,
    pub verification: VerificationReport,
    pub evidence: Vec<String>,
    pub patch_paths: Vec<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewItem {
    pub review_item_id: String,
    pub parent_review_item_id: Option<String>,
    pub group_run_id: String,
    pub worker_run_id: String,
    pub worker_id: String,
    pub title: String,
    pub status: ReviewStatus,
    pub revision: usize,
    pub summary: String,
    pub changed_files: Vec<String>,
    pub verification_passed: bool,
    pub artifact: WorkerArtifact,
    pub reviewer_comment: Option<String>,
    pub merge_decision: MergeDecision,
    pub worker_base_revision: Option<String>,
    pub integration_revision_at_review: Option<String>,
    pub stale_conflict_status: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderFailureRecord {
    pub run_id: String,
    pub phase: String,
    pub classification: String,
    pub message: String,
    pub retry_count: usize,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionInvocationRecord {
    pub extension_type: String,
    pub name: String,
    pub command: String,
    pub approved: bool,
    pub success: bool,
    pub output: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunGroupSummary {
    pub group_run_id: String,
    pub mode: SessionMode,
    pub task: String,
    pub model: String,
    pub status: String,
    pub summary: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub worker_count: usize,
    pub pending_review_count: usize,
    pub integration_workspace: Option<String>,
}
