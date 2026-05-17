use anyhow::Result;
use chrono::Utc;
use uuid::Uuid;

use crate::config::AgentConfig;
use crate::domain::{
    DecisionAction, MergeDecision, PromptContext, ReviewItem, ReviewStatus, SessionMode,
    ToolCallRecord, TranscriptEntry, WorkerArtifact, WorkerSession, WorkerStatus, WorkerTask,
};
use crate::fallback::fallback_next_decision;
use crate::memory::MemoryManager;
use crate::planner::build_plan;
use crate::progress::ProgressReporter;
use crate::provider::ProviderAdapter;
use crate::provider::classify_provider_error;
use crate::store::RunStore;
use crate::tools::ToolRegistry;
use crate::verifier::verify;

#[derive(Debug, Clone)]
pub struct WorkerRunOutput {
    pub session: WorkerSession,
    pub artifact: WorkerArtifact,
    pub review_item: ReviewItem,
}

pub fn run_worker_session(
    group_run_id: &str,
    worker_task: &WorkerTask,
    provider: &impl ProviderAdapter,
    context: &PromptContext,
    store: &RunStore,
    memory: &MemoryManager,
    config: &AgentConfig,
    tools: &ToolRegistry,
    environment: crate::domain::ExecutionEnvironment,
    progress: &mut impl ProgressReporter,
    parent_review_item_id: Option<String>,
    revision: usize,
) -> Result<WorkerRunOutput> {
    let worker_run_id = Uuid::new_v4().to_string();
    let started_at = Utc::now().to_rfc3339();
    let mut session = WorkerSession {
        group_run_id: group_run_id.to_string(),
        worker_run_id: worker_run_id.clone(),
        worker_id: worker_task.worker_id.clone(),
        task: worker_task.clone(),
        status: WorkerStatus::Queued,
        environment: environment.clone(),
        started_at: started_at.clone(),
        finished_at: None,
        summary: None,
        changed_files: Vec::new(),
        verification_passed: None,
        review_item_id: None,
    };
    store.save_worker_session(&session)?;
    memory.initialize_worker_run(group_run_id, &worker_task.worker_id, &worker_task.task)?;

    session.status = WorkerStatus::Running;
    store.save_worker_session(&session)?;
    progress.session_started(&SessionMode::Execute, &worker_task.task);
    progress.planning();
    let plan = build_plan(provider, &worker_task.task, context)?;
    progress.plan_ready(&plan);
    store.save_plan(&worker_run_id, &plan)?;
    memory.write_worker_plan(group_run_id, &worker_task.worker_id, &plan)?;

    let mut transcript = vec![TranscriptEntry {
        role: "plan".to_string(),
        content: serde_json::to_string_pretty(&plan)?,
        kind: Some("plan".to_string()),
        created_at: Some(Utc::now().to_rfc3339()),
    }];
    let mut changed_files = Vec::new();
    let mut patches = Vec::new();
    let mut repair_attempted = false;
    let summary_text: String;
    let mut tool_turns = 0usize;
    let verification_report = loop {
        if tool_turns >= config.max_turns {
            let timeout_summary = format!(
                "Stopped after reaching the turn budget ({} tool turns). Partial changed files: {}",
                config.max_turns,
                if changed_files.is_empty() {
                    "none".to_string()
                } else {
                    changed_files.join(", ")
                }
            );
            let report = verify(
                &worker_task.task,
                &timeout_summary,
                &changed_files,
                &patches,
                config,
                tools,
            )?;
            store.save_verification(&worker_run_id, &report)?;
            summary_text = timeout_summary;
            break report;
        }

        progress.thinking(tool_turns + 1);
        let decision = match provider.next_decision(
            SessionMode::Execute,
            &worker_task.task,
            &plan,
            context,
            &transcript,
            worker_task.allow_mutation,
        ) {
            Ok(decision) => decision,
            Err(error) => {
                store.save_provider_failure(&crate::domain::ProviderFailureRecord {
                    run_id: worker_run_id.clone(),
                    phase: "worker_next_decision".to_string(),
                    classification: classify_provider_error(&error),
                    message: error.to_string(),
                    retry_count: 0,
                    created_at: Utc::now().to_rfc3339(),
                })?;
                fallback_next_decision(
                    SessionMode::Execute,
                    &worker_task.task,
                    &plan,
                    context,
                    &transcript,
                    worker_task.allow_mutation,
                    config.degraded_mutation_mode,
                    &error,
                )
            }
        };
        match decision.action {
            DecisionAction::ToolCall { tool, arguments } => {
                tool_turns += 1;
                let arguments_json = serde_json::to_string(&arguments)?;
                progress.tool_call(&tool, &arguments_json);
                let outcome = tools.execute(&tool, &arguments, worker_task.allow_mutation)?;
                let output_text = outcome.display.clone();
                progress.tool_result(&tool, &output_text);
                let tool_call = ToolCallRecord {
                    tool: tool.clone(),
                    arguments_json: serde_json::to_string_pretty(&arguments)?,
                    approved: outcome
                        .command_outcome
                        .as_ref()
                        .map(|command| command.approved)
                        .unwrap_or(true),
                    output: output_text.clone(),
                    command_outcome: outcome.command_outcome.clone(),
                    created_at: Utc::now().to_rfc3339(),
                };
                store.append_tool_call(&worker_run_id, transcript.len(), &tool_call)?;
                if let Some(extension) = outcome.extension_invocation.as_ref() {
                    store.save_extension_invocation(&worker_run_id, transcript.len(), extension)?;
                }
                memory.append_worker_note(
                    group_run_id,
                    &worker_task.worker_id,
                    &format!("Tool {}", tool),
                    &format!(
                        "Rationale: {}\n\nArguments:\n{}\n\nOutput:\n{}",
                        decision.rationale,
                        serde_json::to_string_pretty(&arguments)?,
                        output_text
                    ),
                )?;
                changed_files.extend(outcome.changed_files.clone());
                if let Some(patch) = outcome.patch {
                    store.save_patch(&worker_run_id, &patch)?;
                    patches.push(patch);
                }
                transcript.push(TranscriptEntry {
                    role: "tool_result".to_string(),
                    content: format!(
                        "tool={}\nrationale={}\nargs={}\noutput={}",
                        tool,
                        decision.rationale,
                        serde_json::to_string(&arguments)?,
                        output_text
                    ),
                    kind: Some("tool_result".to_string()),
                    created_at: Some(Utc::now().to_rfc3339()),
                });
            }
            DecisionAction::Final {
                summary,
                changed_files: model_changed_files,
                next_steps,
            } => {
                let mut merged_changed_files = changed_files.clone();
                for path in model_changed_files {
                    if !merged_changed_files.contains(&path) {
                        merged_changed_files.push(path);
                    }
                }
                let final_summary = summary.clone();
                transcript.push(TranscriptEntry {
                    role: "assistant_final".to_string(),
                    content: format!("summary={summary}\nnext_steps={}", next_steps.join(" | ")),
                    kind: Some("assistant_final".to_string()),
                    created_at: Some(Utc::now().to_rfc3339()),
                });
                progress.verifying();
                let report = verify(
                    &worker_task.task,
                    &final_summary,
                    &merged_changed_files,
                    &patches,
                    config,
                    tools,
                )?;
                store.save_verification(&worker_run_id, &report)?;
                memory.append_worker_note(
                    group_run_id,
                    &worker_task.worker_id,
                    "Verifier",
                    &format!(
                        "Passed: {}\n\nIssues:\n{}",
                        report.passed,
                        if report.issues.is_empty() {
                            "- none".to_string()
                        } else {
                            report
                                .issues
                                .iter()
                                .map(|issue| format!("- {}", issue))
                                .collect::<Vec<_>>()
                                .join("\n")
                        }
                    ),
                )?;
                if !report.passed && !repair_attempted {
                    repair_attempted = true;
                    progress.repair_loop(&report.issues);
                    transcript.push(TranscriptEntry {
                        role: "verifier".to_string(),
                        content: format!(
                            "Verification failed. Issues:\n{}",
                            report.issues.join("\n")
                        ),
                        kind: Some("verifier".to_string()),
                        created_at: Some(Utc::now().to_rfc3339()),
                    });
                    changed_files = merged_changed_files;
                    continue;
                }
                changed_files = merged_changed_files;
                summary_text = final_summary;
                break report;
            }
        }
    };

    memory.write_worker_summary(
        group_run_id,
        &worker_task.worker_id,
        &summary_text,
        &verification_report,
    )?;

    let artifact = WorkerArtifact {
        worker_run_id: worker_run_id.clone(),
        worker_id: worker_task.worker_id.clone(),
        revision,
        patch_summary: summary_text.clone(),
        changed_files: changed_files.clone(),
        verification: verification_report.clone(),
        evidence: patches
            .iter()
            .map(|patch| format!("{}: {}", patch.path, patch.summary))
            .collect(),
        patch_paths: patches.iter().map(|patch| patch.path.clone()).collect(),
        created_at: Utc::now().to_rfc3339(),
    };

    let review_item_id = Uuid::new_v4().to_string();
    let review_item = ReviewItem {
        review_item_id: review_item_id.clone(),
        parent_review_item_id,
        group_run_id: group_run_id.to_string(),
        worker_run_id: worker_run_id.clone(),
        worker_id: worker_task.worker_id.clone(),
        title: worker_task.title.clone(),
        status: ReviewStatus::Pending,
        revision,
        summary: summary_text.clone(),
        changed_files: changed_files.clone(),
        verification_passed: verification_report.passed,
        artifact: artifact.clone(),
        reviewer_comment: None,
        merge_decision: MergeDecision::Pending,
        worker_base_revision: None,
        integration_revision_at_review: None,
        stale_conflict_status: None,
        created_at: Utc::now().to_rfc3339(),
        updated_at: Utc::now().to_rfc3339(),
    };
    store.create_review_item(&review_item)?;

    session.status = WorkerStatus::ReviewPending;
    session.finished_at = Some(Utc::now().to_rfc3339());
    session.summary = Some(summary_text.clone());
    session.changed_files = changed_files;
    session.verification_passed = Some(verification_report.passed);
    session.review_item_id = Some(review_item_id);
    store.save_worker_session(&session)?;

    progress.completed(&summary_text);

    Ok(WorkerRunOutput {
        session,
        artifact,
        review_item,
    })
}
