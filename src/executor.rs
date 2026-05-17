use anyhow::{Result, anyhow};
use chrono::Utc;
use uuid::Uuid;

use crate::config::AgentConfig;
use crate::domain::{
    DecisionAction, ExecutionPlan, PatchArtifact, PromptContext, RunRecord, RunStatus, RunSummary,
    SessionMode, StoredRun, ToolCallRecord, TranscriptEntry, VerificationReport,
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

#[derive(Debug)]
struct PreparedRun {
    run_id: String,
    task: String,
    started_at: String,
    resumed: bool,
    stored_run: Option<StoredRun>,
}

#[derive(Debug)]
struct AgentSessionState {
    prepared: PreparedRun,
    plan: ExecutionPlan,
    transcript: Vec<TranscriptEntry>,
    changed_files: Vec<String>,
    patches: Vec<PatchArtifact>,
    repair_attempted: bool,
    tool_turns: usize,
}

pub fn run_plan_session(
    task: &str,
    resume_run_id: Option<&str>,
    provider: &impl ProviderAdapter,
    context: &PromptContext,
    store: &RunStore,
    memory: &MemoryManager,
    config: &AgentConfig,
    progress: &mut impl ProgressReporter,
) -> Result<(String, ExecutionPlan)> {
    let prepared = prepare_run(SessionMode::Plan, task, resume_run_id, store, config)?;
    let run_id = prepared.run_id.clone();
    let result =
        run_plan_session_inner(prepared, provider, context, store, memory, progress, config);
    if result.is_err() {
        mark_run_failed(store, &run_id)?;
    }
    result
}

pub fn run_agent_session(
    mode: SessionMode,
    task: &str,
    resume_run_id: Option<&str>,
    provider: &impl ProviderAdapter,
    context: &PromptContext,
    store: &RunStore,
    memory: &MemoryManager,
    config: &AgentConfig,
    tools: &ToolRegistry,
    progress: &mut impl ProgressReporter,
) -> Result<(RunSummary, Option<VerificationReport>)> {
    let prepared = prepare_run(mode.clone(), task, resume_run_id, store, config)?;
    let run_id = prepared.run_id.clone();
    let result = run_agent_session_inner(
        mode, prepared, provider, context, store, memory, config, tools, progress,
    );
    if result.is_err() {
        mark_run_failed(store, &run_id)?;
    }
    result
}

fn run_plan_session_inner(
    prepared: PreparedRun,
    provider: &impl ProviderAdapter,
    context: &PromptContext,
    store: &RunStore,
    memory: &MemoryManager,
    progress: &mut impl ProgressReporter,
    config: &AgentConfig,
) -> Result<(String, ExecutionPlan)> {
    store.update_run_status(&prepared.run_id, RunStatus::Running, None)?;
    if prepared.resumed {
        memory.append_resume_event(
            &prepared.run_id,
            &format!("Resumed plan run at {}", Utc::now().to_rfc3339()),
        )?;
    } else {
        memory.initialize_run(&prepared.run_id, &prepared.task)?;
    }

    progress.session_started(&SessionMode::Plan, &prepared.task);
    progress.planning();

    let plan = if let Some(plan) = store.load_plan(&prepared.run_id)? {
        plan
    } else {
        build_plan(provider, &prepared.task, context)?
    };
    progress.plan_ready(&plan);
    store.save_plan(&prepared.run_id, &plan)?;
    ensure_plan_transcript(store, &prepared.run_id, &plan)?;
    memory.write_plan(&prepared.run_id, &plan)?;

    let summary = RunSummary {
        run_id: prepared.run_id.clone(),
        mode: SessionMode::Plan,
        task: prepared.task,
        model: prepared
            .stored_run
            .as_ref()
            .map(|run| run.model.clone())
            .unwrap_or_else(|| config.model.clone()),
        summary: plan.summary.clone(),
        changed_files: Vec::new(),
        verification_passed: true,
        started_at: prepared.started_at,
        finished_at: Utc::now().to_rfc3339(),
    };
    store.finish_run(&summary)?;
    progress.completed(&summary.summary);
    Ok((summary.run_id, plan))
}

fn run_agent_session_inner(
    mode: SessionMode,
    prepared: PreparedRun,
    provider: &impl ProviderAdapter,
    context: &PromptContext,
    store: &RunStore,
    memory: &MemoryManager,
    config: &AgentConfig,
    tools: &ToolRegistry,
    progress: &mut impl ProgressReporter,
) -> Result<(RunSummary, Option<VerificationReport>)> {
    let allow_mutation = matches!(mode, SessionMode::Execute);
    let mut state =
        initialize_agent_session(mode.clone(), prepared, provider, context, store, memory, progress)?;

    let summary_text: String;
    let verification_report = loop {
        if state.tool_turns >= config.max_turns {
            let timeout_summary = format!(
                "Stopped after reaching the turn budget ({} tool turns). Partial changed files: {}",
                config.max_turns,
                if state.changed_files.is_empty() {
                    "none".to_string()
                } else {
                    state.changed_files.join(", ")
                }
            );
            let report = if allow_mutation {
                let report = verify(
                    &state.prepared.task,
                    &timeout_summary,
                    &state.changed_files,
                    &state.patches,
                    config,
                    tools,
                )?;
                store.save_verification(&state.prepared.run_id, &report)?;
                Some(report)
            } else {
                None
            };
            summary_text = timeout_summary;
            break report;
        }

        progress.thinking(state.tool_turns + 1);
        let decision = match provider.next_decision(
            mode.clone(),
            &state.prepared.task,
            &state.plan,
            context,
            &state.transcript,
            allow_mutation,
        ) {
            Ok(decision) => decision,
            Err(error) => {
                store.save_provider_failure(&crate::domain::ProviderFailureRecord {
                    run_id: state.prepared.run_id.clone(),
                    phase: "next_decision".to_string(),
                    classification: classify_provider_error(&error),
                    message: error.to_string(),
                    retry_count: 0,
                    created_at: Utc::now().to_rfc3339(),
                })?;
                fallback_next_decision(
                    mode.clone(),
                    &state.prepared.task,
                    &state.plan,
                    context,
                    &state.transcript,
                    allow_mutation,
                    config.degraded_mutation_mode,
                    &error,
                )
            }
        };

        match decision.action {
            DecisionAction::ToolCall { tool, arguments } => {
                state.tool_turns += 1;
                let arguments_json = serde_json::to_string(&arguments)?;
                progress.tool_call(&tool, &arguments_json);
                let outcome = tools.execute(&tool, &arguments, allow_mutation)?;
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
                store.append_tool_call(&state.prepared.run_id, state.transcript.len(), &tool_call)?;
                store.update_run_status(
                    &state.prepared.run_id,
                    RunStatus::FailedResumeIncomplete,
                    None,
                )?;
                if let Some(extension) = outcome.extension_invocation.as_ref() {
                    store.save_extension_invocation(
                        &state.prepared.run_id,
                        state.transcript.len(),
                        extension,
                    )?;
                }
                memory.append_note(
                    &state.prepared.run_id,
                    &format!("Tool {}", tool),
                    &format!(
                        "Rationale: {}\n\nArguments:\n{}\n\nOutput:\n{}",
                        decision.rationale,
                        serde_json::to_string_pretty(&arguments)?,
                        output_text
                    ),
                )?;
                merge_changed_files(&mut state.changed_files, outcome.changed_files.clone());
                if let Some(patch) = outcome.patch {
                    store.save_patch(&state.prepared.run_id, &patch)?;
                    remember_patch(&mut state.changed_files, &mut state.patches, patch);
                }
                append_persisted_transcript(
                    store,
                    &state.prepared.run_id,
                    &mut state.transcript,
                    transcript_entry(
                        "tool_result",
                        format!(
                            "tool={}\nrationale={}\nargs={}\noutput={}",
                            tool,
                            decision.rationale,
                            serde_json::to_string(&arguments)?,
                            output_text
                        ),
                        Some("tool_result".to_string()),
                    ),
                )?;
                store.update_run_status(&state.prepared.run_id, RunStatus::Running, None)?;
            }
            DecisionAction::Final {
                summary,
                changed_files: model_changed_files,
                next_steps,
            } => {
                let mut merged_changed_files = state.changed_files.clone();
                merge_changed_files(&mut merged_changed_files, model_changed_files);
                let final_summary = summary.clone();
                append_persisted_transcript(
                    store,
                    &state.prepared.run_id,
                    &mut state.transcript,
                    transcript_entry(
                        "assistant_final",
                        format!("summary={summary}\nnext_steps={}", next_steps.join(" | ")),
                        Some("assistant_final".to_string()),
                    ),
                )?;

                if allow_mutation {
                    progress.verifying();
                    let report = verify(
                        &state.prepared.task,
                        &final_summary,
                        &merged_changed_files,
                        &state.patches,
                        config,
                        tools,
                    )?;
                    store.save_verification(&state.prepared.run_id, &report)?;
                    memory.append_note(
                        &state.prepared.run_id,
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
                    if !report.passed && !state.repair_attempted {
                        state.repair_attempted = true;
                        progress.repair_loop(&report.issues);
                        append_persisted_transcript(
                            store,
                            &state.prepared.run_id,
                            &mut state.transcript,
                            transcript_entry(
                                "verifier",
                                format!("Verification failed. Issues:\n{}", report.issues.join("\n")),
                                Some("verifier".to_string()),
                            ),
                        )?;
                        state.changed_files = merged_changed_files;
                        continue;
                    }
                    state.changed_files = merged_changed_files;
                    summary_text = final_summary;
                    break Some(report);
                } else {
                    state.changed_files = merged_changed_files;
                    summary_text = final_summary;
                    break None;
                }
            }
        }
    };

    let verification_passed = verification_report
        .as_ref()
        .map(|report| report.passed)
        .unwrap_or(true);
    let summary = RunSummary {
        run_id: state.prepared.run_id.clone(),
        mode,
        task: state.prepared.task.clone(),
        model: config.model.clone(),
        summary: summary_text.clone(),
        changed_files: state.changed_files.clone(),
        verification_passed,
        started_at: state.prepared.started_at.clone(),
        finished_at: Utc::now().to_rfc3339(),
    };
    store.finish_run(&summary)?;
    let final_report = verification_report.unwrap_or(VerificationReport {
        passed: true,
        checks: Vec::new(),
        issues: Vec::new(),
    });
    memory.write_summary(&state.prepared.run_id, summary.summary.as_str(), &final_report)?;
    progress.completed(summary.summary.as_str());
    Ok((
        summary,
        if allow_mutation {
            Some(final_report)
        } else {
            None
        },
    ))
}

fn prepare_run(
    mode: SessionMode,
    task: &str,
    resume_run_id: Option<&str>,
    store: &RunStore,
    config: &AgentConfig,
) -> Result<PreparedRun> {
    if let Some(run_id) = resume_run_id {
        let run = store
            .get_run(run_id)?
            .ok_or_else(|| anyhow!("run `{run_id}` not found"))?;
        validate_resume_mode(&mode, &run)?;
        let transcript = store.repair_incomplete_run_transcript(run_id)?;
        let transcript_complete = {
            if transcript.is_empty() {
                false
            } else {
                let tool_entries = transcript
                    .iter()
                    .filter(|entry| entry.role == "tool_result")
                    .count();
                tool_entries >= store.load_tool_calls(run_id)?.len()
            }
        };
        if matches!(mode, SessionMode::Plan) && run.status == RunStatus::Completed {
            return Err(anyhow!(
                "plan run `{run_id}` is already completed and cannot be resumed"
            ));
        }
        if !run
            .status
            .is_resumable(run.summary.is_some(), transcript_complete)
        {
            return Err(anyhow!(
                "run `{run_id}` is not resumable: status={} summary_saved={} transcript_complete={}",
                run.status,
                run.summary.is_some(),
                transcript_complete
            ));
        }
        return Ok(PreparedRun {
            run_id: run.run_id.clone(),
            task: if task.trim().is_empty() {
                run.task.clone()
            } else {
                task.to_string()
            },
            started_at: run.started_at.clone(),
            resumed: true,
            stored_run: Some(run),
        });
    }

    let run_id = Uuid::new_v4().to_string();
    let started_at = Utc::now().to_rfc3339();
    let record = RunRecord {
        run_id: run_id.clone(),
        mode,
        task: task.to_string(),
        model: config.model.clone(),
        started_at: started_at.clone(),
    };
    store.start_run(&record)?;
    Ok(PreparedRun {
        run_id,
        task: task.to_string(),
        started_at,
        resumed: false,
        stored_run: None,
    })
}

fn initialize_agent_session(
    mode: SessionMode,
    prepared: PreparedRun,
    provider: &impl ProviderAdapter,
    context: &PromptContext,
    store: &RunStore,
    memory: &MemoryManager,
    progress: &mut impl ProgressReporter,
) -> Result<AgentSessionState> {
    store.update_run_status(&prepared.run_id, RunStatus::Running, None)?;
    if prepared.resumed {
        memory.append_resume_event(
            &prepared.run_id,
            &format!("Resumed {} run at {}", mode, Utc::now().to_rfc3339()),
        )?;
    } else {
        memory.initialize_run(&prepared.run_id, &prepared.task)?;
    }

    progress.session_started(&mode, &prepared.task);

    let plan = if let Some(plan) = store.load_plan(&prepared.run_id)? {
        plan
    } else {
        progress.planning();
        let plan = build_plan(provider, &prepared.task, context)?;
        progress.plan_ready(&plan);
        store.save_plan(&prepared.run_id, &plan)?;
        memory.write_plan(&prepared.run_id, &plan)?;
        ensure_plan_transcript(store, &prepared.run_id, &plan)?;
        plan
    };
    if prepared.resumed {
        progress.plan_ready(&plan);
    } else if store.load_transcript(&prepared.run_id)?.is_empty() {
        ensure_plan_transcript(store, &prepared.run_id, &plan)?;
    }
    if prepared.resumed {
        memory.write_plan(&prepared.run_id, &plan)?;
    }

    let transcript = store.repair_incomplete_run_transcript(&prepared.run_id)?;
    let mut changed_files = prepared
        .stored_run
        .as_ref()
        .map(|run| run.changed_files.clone())
        .unwrap_or_default();
    let mut patches = store.load_patches(&prepared.run_id)?;
    for patch in &patches {
        if !changed_files.contains(&patch.path) {
            changed_files.push(patch.path.clone());
        }
    }
    let tool_turns = store.load_tool_calls(&prepared.run_id)?.len();
    let repair_attempted = transcript.iter().any(|entry| entry.role == "verifier");
    Ok(AgentSessionState {
        prepared,
        plan,
        transcript,
        changed_files,
        repair_attempted,
        tool_turns,
        patches: {
            patches.sort_by(|left, right| left.created_at.cmp(&right.created_at));
            patches
        },
    })
}

fn validate_resume_mode(mode: &SessionMode, run: &StoredRun) -> Result<()> {
    if &run.mode == mode {
        return Ok(());
    }
    Err(anyhow!(
        "cannot resume run `{}` with `{}`; original mode is `{}`",
        run.run_id,
        mode,
        run.mode
    ))
}

fn ensure_plan_transcript(store: &RunStore, run_id: &str, plan: &ExecutionPlan) -> Result<()> {
    let transcript = store.load_transcript(run_id)?;
    if transcript.iter().any(|entry| entry.role == "plan") {
        return Ok(());
    }
    store.append_transcript_entry(
        run_id,
        &transcript_entry(
            "plan",
            serde_json::to_string_pretty(plan)?,
            Some("plan".to_string()),
        ),
    )?;
    Ok(())
}

fn append_persisted_transcript(
    store: &RunStore,
    run_id: &str,
    transcript: &mut Vec<TranscriptEntry>,
    entry: TranscriptEntry,
) -> Result<()> {
    store.append_transcript_entry(run_id, &entry)?;
    transcript.push(entry);
    Ok(())
}

fn transcript_entry(role: &str, content: String, kind: Option<String>) -> TranscriptEntry {
    TranscriptEntry {
        role: role.to_string(),
        content,
        kind,
        created_at: Some(Utc::now().to_rfc3339()),
    }
}

fn merge_changed_files(target: &mut Vec<String>, incoming: Vec<String>) {
    for path in incoming {
        if !target.contains(&path) {
            target.push(path);
        }
    }
}

fn remember_patch(
    changed_files: &mut Vec<String>,
    patches: &mut Vec<PatchArtifact>,
    patch: PatchArtifact,
) {
    if !changed_files.contains(&patch.path) {
        changed_files.push(patch.path.clone());
    }
    patches.push(patch);
}

fn mark_run_failed(store: &RunStore, run_id: &str) -> Result<()> {
    let status = store
        .get_run(run_id)?
        .map(|run| run.status)
        .unwrap_or(RunStatus::Failed);
    if status == RunStatus::FailedResumeIncomplete {
        return Ok(());
    }
    store.update_run_status(run_id, RunStatus::Failed, Some(&Utc::now().to_rfc3339()))
}
