use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use chrono::Utc;
use uuid::Uuid;

use crate::config::AgentConfig;
use crate::domain::{
    ExecutionPlan, PromptContext, RunGroupSummary, SessionMode, SupervisorTask, TaskGraph,
    WorkerTask,
};
use crate::memory::MemoryManager;
use crate::planner::build_plan;
use crate::progress::ProgressReporter;
use crate::provider::ProviderAdapter;
use crate::store::RunStore;
use crate::tools::ToolRegistry;
use crate::worker::{WorkerRunOutput, run_worker_session};
use crate::workspace::WorkspaceManager;

const MAX_WORKERS: usize = 3;

#[derive(Debug, Clone)]
pub struct SupervisorRunOutput {
    pub group: RunGroupSummary,
    pub plan: ExecutionPlan,
    pub task_graph: TaskGraph,
    pub workers: Vec<WorkerRunOutput>,
}

#[derive(Debug, Clone)]
pub struct SupervisorRuntime {
    config: AgentConfig,
    store: RunStore,
    memory: MemoryManager,
    workspaces: WorkspaceManager,
}

impl SupervisorRuntime {
    pub fn new(
        workspace_root: impl AsRef<Path>,
        config: AgentConfig,
        store: RunStore,
        memory: MemoryManager,
    ) -> Self {
        let workspace_root = workspace_root.as_ref().to_path_buf();
        Self {
            workspaces: WorkspaceManager::new(&workspace_root),
            config,
            store,
            memory,
        }
    }

    pub fn plan_only(
        &self,
        task: &str,
        provider: &impl ProviderAdapter,
        context: &PromptContext,
        progress: &mut impl ProgressReporter,
    ) -> Result<(String, ExecutionPlan, TaskGraph)> {
        let group_run_id = Uuid::new_v4().to_string();
        let started_at = Utc::now().to_rfc3339();
        let mut group = RunGroupSummary {
            group_run_id: group_run_id.clone(),
            mode: SessionMode::Plan,
            task: task.to_string(),
            model: self.config.model.clone(),
            status: "planning".to_string(),
            summary: String::new(),
            started_at,
            finished_at: None,
            worker_count: 0,
            pending_review_count: 0,
            integration_workspace: None,
        };
        self.store.create_run_group(&group)?;
        self.memory.initialize_supervisor_run(&group_run_id, task)?;
        progress.session_started(&SessionMode::Plan, task);
        progress.planning();
        let plan = build_plan(provider, task, context)?;
        progress.plan_ready(&plan);
        let graph = self.decompose(
            &SupervisorTask {
                group_run_id: group_run_id.clone(),
                task: task.to_string(),
                mode: SessionMode::Plan,
            },
            &plan,
        );
        self.store.save_plan(&group_run_id, &plan)?;
        self.memory.write_supervisor_plan(&group_run_id, &plan)?;
        self.memory.append_supervisor_note(
            &group_run_id,
            "Task Graph",
            &graph
                .tasks
                .iter()
                .map(|task| {
                    format!(
                        "- {} [{}]",
                        task.worker_id,
                        task.plan_step_ids
                            .iter()
                            .map(|id| id.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )?;
        group.status = "planned".to_string();
        group.summary = plan.summary.clone();
        group.worker_count = graph.tasks.len();
        group.finished_at = Some(Utc::now().to_rfc3339());
        self.store.update_run_group(&group)?;
        Ok((group_run_id, plan, graph))
    }

    pub fn execute(
        &self,
        task: &str,
        provider: &impl ProviderAdapter,
        context: &PromptContext,
        progress: &mut impl ProgressReporter,
    ) -> Result<SupervisorRunOutput> {
        let group_run_id = Uuid::new_v4().to_string();
        let started_at = Utc::now().to_rfc3339();
        let integration_env = self
            .workspaces
            .prepare_group_integration_workspace(&group_run_id)?;
        let mut group = RunGroupSummary {
            group_run_id: group_run_id.clone(),
            mode: SessionMode::Execute,
            task: task.to_string(),
            model: self.config.model.clone(),
            status: "planning".to_string(),
            summary: String::new(),
            started_at,
            finished_at: None,
            worker_count: 0,
            pending_review_count: 0,
            integration_workspace: integration_env.integration_workspace_path.clone(),
        };
        self.store.create_run_group(&group)?;
        self.memory.initialize_supervisor_run(&group_run_id, task)?;
        progress.session_started(&SessionMode::Execute, task);
        progress.planning();
        let plan = build_plan(provider, task, context)?;
        progress.plan_ready(&plan);
        self.store.save_plan(&group_run_id, &plan)?;
        self.memory.write_supervisor_plan(&group_run_id, &plan)?;

        let supervisor_task = SupervisorTask {
            group_run_id: group_run_id.clone(),
            task: task.to_string(),
            mode: SessionMode::Execute,
        };
        let task_graph = self.decompose(&supervisor_task, &plan);
        self.memory.append_supervisor_note(
            &group_run_id,
            "Delegation",
            &task_graph
                .tasks
                .iter()
                .map(|task| format!("- {}: {}", task.worker_id, task.title))
                .collect::<Vec<_>>()
                .join("\n"),
        )?;

        let integration_path = integration_env
            .integration_workspace_path
            .clone()
            .map(PathBuf::from);
        let mut workers = Vec::new();
        for worker_task in &task_graph.tasks {
            let environment = self.workspaces.prepare_worker_workspace(
                &group_run_id,
                &worker_task.worker_id,
                integration_path.as_deref(),
            )?;
            let worker_tools = ToolRegistry::new(
                PathBuf::from(&environment.workspace_path),
                self.config.clone(),
            );
            let worker_context =
                build_worker_prompt_context(&environment.workspace_path, &self.config, true)?;
            let revision = self
                .store
                .next_review_revision(&worker_task.worker_id, &group_run_id)?;
            let output = run_worker_session(
                &group_run_id,
                worker_task,
                provider,
                &worker_context,
                &self.store,
                &self.memory,
                &self.config,
                &worker_tools,
                environment,
                progress,
                None,
                revision,
            )?;
            workers.push(output);
        }

        group.status = "review_pending".to_string();
        group.summary = format!(
            "Supervisor created {} worker run(s). {} review item(s) pending in {}.",
            workers.len(),
            workers.len(),
            group
                .integration_workspace
                .clone()
                .unwrap_or_else(|| "(no integration workspace)".to_string())
        );
        group.worker_count = workers.len();
        group.pending_review_count = workers.len();
        group.finished_at = Some(Utc::now().to_rfc3339());
        self.store.update_run_group(&group)?;

        Ok(SupervisorRunOutput {
            group,
            plan,
            task_graph,
            workers,
        })
    }

    pub fn repair_review_item(
        &self,
        review_item_id: &str,
        reason: &str,
        provider: &impl ProviderAdapter,
        progress: &mut impl ProgressReporter,
    ) -> Result<WorkerRunOutput> {
        let review_item = self
            .store
            .get_review_item(review_item_id)?
            .ok_or_else(|| anyhow!("review item `{review_item_id}` not found"))?;
        let worker_session = self
            .store
            .get_worker_session(&review_item.worker_run_id)?
            .ok_or_else(|| anyhow!("worker session `{}` not found", review_item.worker_run_id))?;

        self.store.update_review_item(
            &review_item.review_item_id,
            crate::domain::ReviewStatus::Repairing,
            Some(reason),
            crate::domain::MergeDecision::RepairRequested,
        )?;
        self.store.update_worker_status(
            &worker_session.worker_run_id,
            crate::domain::WorkerStatus::Repairing,
            worker_session.review_item_id.as_deref(),
        )?;

        let repair_task = WorkerTask {
            task: format!(
                "{}\n\nRepair request:\n{}\n\nPrevious summary:\n{}",
                worker_session.task.task, reason, review_item.summary
            ),
            ..worker_session.task.clone()
        };
        let integration_path = worker_session
            .environment
            .integration_workspace_path
            .as_deref()
            .map(PathBuf::from);
        let environment = self.workspaces.prepare_worker_workspace(
            &review_item.group_run_id,
            &repair_task.worker_id,
            integration_path.as_deref(),
        )?;
        let tools = ToolRegistry::new(
            PathBuf::from(&environment.workspace_path),
            self.config.clone(),
        );
        let context = build_worker_prompt_context(&environment.workspace_path, &self.config, true)?;
        let revision = self
            .store
            .next_review_revision(&repair_task.worker_id, &review_item.group_run_id)?;
        let output = run_worker_session(
            &review_item.group_run_id,
            &repair_task,
            provider,
            &context,
            &self.store,
            &self.memory,
            &self.config,
            &tools,
            environment,
            progress,
            Some(review_item.review_item_id.clone()),
            revision,
        )?;

        if let Some(mut group) = self.store.get_run_group(&review_item.group_run_id)? {
            group.status = "review_pending".to_string();
            group.pending_review_count = self
                .store
                .list_review_items(Some(&review_item.group_run_id), true)?
                .len();
            group.summary = format!(
                "Repair revision {} created for worker {}. Pending review items: {}.",
                revision, repair_task.worker_id, group.pending_review_count
            );
            self.store.update_run_group(&group)?;
        }

        Ok(output)
    }

    fn decompose(&self, supervisor_task: &SupervisorTask, plan: &ExecutionPlan) -> TaskGraph {
        if plan.steps.is_empty() {
            return TaskGraph {
                summary: "Single worker task derived from empty plan".to_string(),
                tasks: vec![WorkerTask {
                    worker_id: "worker-1".to_string(),
                    title: "Complete task".to_string(),
                    task: supervisor_task.task.clone(),
                    plan_step_ids: Vec::new(),
                    allow_mutation: matches!(supervisor_task.mode, SessionMode::Execute),
                }],
            };
        }

        let worker_count = plan.steps.len().min(MAX_WORKERS);
        let mut buckets: Vec<Vec<_>> = vec![Vec::new(); worker_count];
        for (idx, step) in plan.steps.iter().enumerate() {
            buckets[idx % worker_count].push(step);
        }

        let tasks = buckets
            .into_iter()
            .enumerate()
            .filter(|(_, steps)| !steps.is_empty())
            .map(|(idx, steps)| WorkerTask {
                worker_id: format!("worker-{}", idx + 1),
                title: steps
                    .iter()
                    .map(|step| step.title.clone())
                    .collect::<Vec<_>>()
                    .join(" + "),
                task: format!(
                    "{}\n\nAssigned plan steps:\n{}",
                    supervisor_task.task,
                    steps
                        .iter()
                        .map(|step| format!(
                            "- [{}] {}: {} -> {}",
                            step.id, step.title, step.action, step.expected_result
                        ))
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
                plan_step_ids: steps.iter().map(|step| step.id).collect(),
                allow_mutation: matches!(supervisor_task.mode, SessionMode::Execute),
            })
            .collect::<Vec<_>>();

        TaskGraph {
            summary: format!(
                "Split {} plan step(s) across {} worker task(s)",
                plan.steps.len(),
                tasks.len()
            ),
            tasks,
        }
    }
}

fn build_worker_prompt_context(
    workspace_root: &str,
    config: &AgentConfig,
    allow_mutation: bool,
) -> Result<PromptContext> {
    let workspace_root = PathBuf::from(workspace_root);
    let tools = ToolRegistry::new(&workspace_root, config.clone());
    Ok(PromptContext {
        repo_snapshot: crate::runtime::repo_snapshot(&workspace_root)?,
        agent_instructions: read_optional_file(workspace_root.join("AGENT.md"))?,
        config_summary: config.summary(&workspace_root),
        tool_summary: tools.summary(allow_mutation),
        extensions_summary: "worker workspace".to_string(),
    })
}

fn read_optional_file(path: PathBuf) -> Result<Option<String>> {
    if path.exists() {
        Ok(Some(std::fs::read_to_string(&path).with_context(|| {
            format!("failed to read {}", path.display())
        })?))
    } else {
        Ok(None)
    }
}
