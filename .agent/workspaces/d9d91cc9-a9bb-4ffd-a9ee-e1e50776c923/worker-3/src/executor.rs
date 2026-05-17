use anyhow::Result;
use chrono::Utc;
use uuid::Uuid;

use crate::config::AgentConfig;
use crate::domain::{
    DecisionAction, ExecutionPlan, PromptContext, RunRecord, RunSummary, SessionMode,
    ToolCallRecord, TranscriptEntry, VerificationReport,
};
use crate::fallback::fallback_next_decision;
use crate::memory::MemoryManager;
use crate::planner::build_plan;
use crate::progress::ProgressReporter;
use crate::provider::ProviderAdapter;
use crate::store::RunStore;
use crate::tools::ToolRegistry;
use crate::verifier::verify;

pub fn run_plan_session(
    task: &str,
    provider: &impl ProviderAdapter,
    context: &PromptContext,
    store: &RunStore,
    memory: &MemoryManager,
    config: &AgentConfig,
    progress: &mut impl ProgressReporter,
) -> Result<(String, ExecutionPlan)> {
    let run_id = Uuid::new_v4().to_string();
    let started_at = Utc::now().to_rfc3339();
    let record = RunRecord {
        run_id: run_id.clone(),
        mode: SessionMode::Plan,
        task: task.to_string(),
        model: config.model.clone(),
        started_at: started_at.clone(),
    };
    store.start_run(&record)?;
    memory.initialize_run(&run_id, task)?;
    progress.session_started(&SessionMode::Plan, task);
    progress.planning();
    let plan = build_plan(provider, task, context)?;
    progress.plan_ready(&plan);
    store.save_plan(&run_id, &plan)?;
    memory.write_plan(&run_id, &plan)?;
    let summary = RunSummary {
        run_id: run_id.clone(),
        mode: SessionMode::Plan,
        task: task.to_string(),
        model: config.model.clone(),
        summary: plan.summary.clone(),
        changed_files: Vec::new(),
        verification_passed: true,
        started_at,
        finished_at: Utc::now().to_rfc3339(),
    };
    store.finish_run(&summary)?;
    Ok((run_id, plan))
}

pub fn run_agent_session(
    mode: SessionMode,
    task: &str,
    provider: &impl ProviderAdapter,
    context: &PromptContext,
    store: &RunStore,
    memory: &MemoryManager,
    config: &AgentConfig,
    tools: &ToolRegistry,
    progress: &mut impl ProgressReporter,
) -> Result<(RunSummary, Option<VerificationReport>)> {
    let run_id = Uuid::new_v4().to_string();
    let started_at = Utc::now().to_rfc3339();
    let allow_mutation = matches!(mode, SessionMode::Execute);
    let record = RunRecord {
        run_id: run_id.clone(),
        mode: mode.clone(),
        task: task.to_string(),
        model: config.model.clone(),
        started_at: started_at.clone(),
    };
    store.start_run(&record)?;
    memory.initialize_run(&run_id, task)?;
    progress.session_started(&mode, task);

    progress.planning();
    let plan = build_plan(provider, task, context)?;
    progress.plan_ready(&plan);
    store.save_plan(&run_id, &plan)?;
    memory.write_plan(&run_id, &plan)?;

    let mut transcript = vec![TranscriptEntry {
        role: "plan".to_string(),
        content: serde_json::to_string_pretty(&plan)?,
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
            let report = if allow_mutation {
                let report = verify(
                    task,
                    &timeout_summary,
                    &changed_files,
                    &patches,
                    config,
                    tools,
                )?;
                store.save_verification(&run_id, &report)?;
                Some(report)
            } else {
                None
            };
            summary_text = timeout_summary;
            break report;
        }
        progress.thinking(tool_turns + 1);
        let decision = match provider.next_decision(
            mode.clone(),
            task,
            &plan,
            context,
            &transcript,
            allow_mutation,
        ) {
            Ok(decision) => decision,
            Err(error) => fallback_next_decision(
                mode.clone(),
                task,
                &plan,
                context,
                &transcript,
                allow_mutation,
                &error,
            ),
        };
        match decision.action {
            DecisionAction::ToolCall { tool, arguments } => {
                tool_turns += 1;
                let arguments_json = serde_json::to_string(&arguments)?;
                progress.tool_call(&tool, &arguments_json);
                let outcome = tools.execute(&tool, &arguments, allow_mutation)?;
                let output_text = outcome.display.clone();
                progress.tool_result(&tool, &output_text);
                let tool_call = ToolCallRecord {
                    tool: tool.clone(),
                    arguments_json: serde_json::to_string_pretty(&arguments)?,
                    approved: true,
                    output: output_text.clone(),
                    created_at: Utc::now().to_rfc3339(),
                };
                store.append_tool_call(&run_id, transcript.len(), &tool_call)?;
                memory.append_note(
                    &run_id,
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
                    store.save_patch(&run_id, &patch)?;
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
                });

                if allow_mutation {
                    progress.verifying();
                    let report = verify(
                        task,
                        &final_summary,
                        &merged_changed_files,
                        &patches,
                        config,
                        tools,
                    )?;
                    store.save_verification(&run_id, &report)?;
                    memory.append_note(
                        &run_id,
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
                        });
                        changed_files = merged_changed_files;
                        continue;
                    }
                    changed_files = merged_changed_files;
                    summary_text = final_summary;
                    break Some(report);
                } else {
                    changed_files = merged_changed_files;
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
        run_id: run_id.clone(),
        mode,
        task: task.to_string(),
        model: config.model.clone(),
        summary: summary_text.clone(),
        changed_files: changed_files.clone(),
        verification_passed,
        started_at,
        finished_at: Utc::now().to_rfc3339(),
    };
    store.finish_run(&summary)?;
    let final_report = verification_report.unwrap_or(VerificationReport {
        passed: true,
        checks: Vec::new(),
        issues: Vec::new(),
    });
    memory.write_summary(&run_id, summary.summary.as_str(), &final_report)?;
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
