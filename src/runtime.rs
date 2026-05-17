use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};

use crate::cli::{
    ApproveArgs, Cli, Commands, CompactArgs, RegistryCommand, RejectArgs, RepairArgs, ReviewArgs,
    RunGroupArgs, RunsArgs,
};
use crate::config::{AgentConfig, ExecutionStrategy};
use crate::domain::{PromptContext, SessionMode};
use crate::executor::{run_agent_session, run_plan_session};
use crate::extensibility::{RegistryEntry, RuntimeMetadata, list_group, load_snapshot, save_entry};
use crate::memory::MemoryManager;
use crate::progress::ConsoleProgress;
use crate::provider::openai::OpenAiProvider;
use crate::review_queue::ReviewQueue;
use crate::store::RunStore;
use crate::supervisor::SupervisorRuntime;
use crate::tools::ToolRegistry;
use crate::workspace::WorkspaceManager;

pub fn run_cli(cli: Cli) -> Result<()> {
    let workspace_root = std::env::current_dir().context("failed to resolve current directory")?;
    let config = AgentConfig::load_or_create(&workspace_root)?;
    config.ensure_layout(&workspace_root)?;
    let store = RunStore::new_with_redaction(
        config.store_path(&workspace_root),
        config.secret_redaction_mode.clone(),
    )?;
    let memory = MemoryManager::new_with_redaction(
        config.memory_root(&workspace_root),
        config.secret_redaction_mode.clone(),
    );
    let snapshot = load_snapshot(&workspace_root)?;
    let tools = ToolRegistry::new(&workspace_root, config.clone());
    let queue = ReviewQueue::with_cleanup(
        store.clone(),
        WorkspaceManager::new(&workspace_root),
        config.workspace_cleanup_on_exit,
    );
    let supervisor = SupervisorRuntime::new(
        &workspace_root,
        config.clone(),
        store.clone(),
        memory.clone(),
    );
    let mut progress = ConsoleProgress::new(config.log_format.clone());

    match cli.command {
        Commands::Tool { command } => {
            handle_registry_command(&workspace_root, "tools", command)?;
        }
        Commands::Skill { command } => {
            handle_registry_command(&workspace_root, "skills", command)?;
        }
        Commands::Mcp { command } => {
            handle_registry_command(&workspace_root, "mcp", command)?;
        }
        Commands::Runs(args) => {
            handle_runs(args, &store)?;
        }
        Commands::Status(args) => {
            handle_status(args, &store)?;
        }
        Commands::Review(args) => {
            handle_review(args, &store, &queue)?;
        }
        Commands::Approve(args) => {
            handle_approve(args, &queue)?;
        }
        Commands::Reject(args) => {
            handle_reject(args, &queue)?;
        }
        Commands::Repair(args) => {
            let provider = required_provider(&config)?;
            handle_repair(args, &supervisor, &provider, &mut progress)?;
        }
        Commands::Compact(args) => {
            handle_compact(args, &memory)?;
        }
        Commands::Plan(args) => {
            let provider = required_provider(&config)?;
            let prompt_context =
                build_prompt_context(&workspace_root, &config, &snapshot, &tools, false)?;
            let (task, resume_run_id) = resolve_task_request("plan", args.task, args.resume)?;
            let (run_id, plan) = run_plan_session(
                task.as_str(),
                resume_run_id.as_deref(),
                &provider,
                &prompt_context,
                &store,
                &memory,
                &config,
                &mut progress,
            )?;
            println!("run_id: {run_id}");
            println!("{}", serde_json::to_string_pretty(&plan)?);
        }
        Commands::Chat(args) => {
            if args.resume.is_none() && args.task.as_deref() == Some("/compact") {
                handle_compact(CompactArgs { max_chars: 8000 }, &memory)?;
                return Ok(());
            }
            let provider = required_provider(&config)?;
            let prompt_context =
                build_prompt_context(&workspace_root, &config, &snapshot, &tools, false)?;
            let (task, resume_run_id) = resolve_task_request("chat", args.task, args.resume)?;
            let (summary, _) = run_agent_session(
                SessionMode::Chat,
                task.as_str(),
                resume_run_id.as_deref(),
                &provider,
                &prompt_context,
                &store,
                &memory,
                &config,
                &tools,
                &mut progress,
            )?;
            println!("{}", summary.summary);
        }
        Commands::Exec(args) => {
            if args.resume.is_some() && args.multi_worker {
                return Err(anyhow!(
                    "exec --multi-worker does not support --resume; resume only applies to single-run exec sessions"
                ));
            }
            let use_multi_worker =
                args.multi_worker || config.execution_strategy == ExecutionStrategy::MultiWorker;
            if use_multi_worker {
                if !config.enable_multi_worker_review {
                    return Err(anyhow!(
                        "multi-worker review is disabled; set enable_multi_worker_review=true before using exec --multi-worker or execution_strategy=multi_worker"
                    ));
                }
            }
            let provider = required_provider(&config)?;
            let prompt_context =
                build_prompt_context(&workspace_root, &config, &snapshot, &tools, true)?;
            let (task, resume_run_id) = resolve_task_request("exec", args.task, args.resume)?;
            if use_multi_worker {
                let output =
                    supervisor.execute(task.as_str(), &provider, &prompt_context, &mut progress)?;
                println!("run_group_id: {}", output.group.group_run_id);
                println!("{}", output.group.summary);
                println!(
                    "\nreview_items:\n{}",
                    output
                        .workers
                        .iter()
                        .map(|worker| format!(
                            "- {} worker={} verification_passed={} changed_files={}",
                            worker.review_item.review_item_id,
                            worker.review_item.worker_id,
                            worker.review_item.verification_passed,
                            if worker.review_item.changed_files.is_empty() {
                                "(none)".to_string()
                            } else {
                                worker.review_item.changed_files.join(", ")
                            }
                        ))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            } else {
                let (summary, verification) = run_agent_session(
                    SessionMode::Execute,
                    task.as_str(),
                    resume_run_id.as_deref(),
                    &provider,
                    &prompt_context,
                    &store,
                    &memory,
                    &config,
                    &tools,
                    &mut progress,
                )?;
                println!("run_id: {}", summary.run_id);
                println!("{}", summary.summary);
                if let Some(report) = verification {
                    println!("verification_passed: {}", report.passed);
                }
            }
        }
    }

    Ok(())
}

pub fn build_prompt_context(
    workspace_root: &Path,
    config: &AgentConfig,
    snapshot: &crate::extensibility::RegistrySnapshot,
    tools: &ToolRegistry,
    allow_mutation: bool,
) -> Result<PromptContext> {
    let agent_instructions = merge_agent_instructions_with_compact_context(
        merge_optional_sections(
            read_optional_file(workspace_root.join("AGENT.md"))?,
            snapshot.skill_prompt_context(),
        ),
        &config.memory_root(workspace_root),
    )?;
    Ok(PromptContext {
        repo_snapshot: repo_snapshot(workspace_root)?,
        agent_instructions,
        config_summary: config.summary(workspace_root),
        tool_summary: tools.summary(allow_mutation),
        extensions_summary: snapshot.summary(),
    })
}

fn merge_agent_instructions_with_compact_context(
    agent_instructions: Option<String>,
    memory_root: &Path,
) -> Result<Option<String>> {
    let memory = MemoryManager::new(memory_root);
    let compact = memory.read_compact_context(8_000)?;
    Ok(match (agent_instructions, compact) {
        (None, None) => None,
        (Some(agent), None) => Some(agent),
        (None, Some(compact)) => Some(format!("Compacted run memory:\n\n{compact}")),
        (Some(agent), Some(compact)) => {
            Some(format!("{agent}\n\n## Compacted Run Memory\n\n{compact}"))
        }
    })
}

pub fn repo_snapshot(workspace_root: &Path) -> Result<String> {
    let mut entries = Vec::new();
    let config = AgentConfig::load_or_create(workspace_root)?;
    for entry in ignore::WalkBuilder::new(workspace_root)
        .max_depth(Some(3))
        .hidden(false)
        .git_ignore(true)
        .git_exclude(true)
        .parents(true)
        .filter_entry(|entry| !is_excluded_snapshot_path(entry.path()))
        .build()
        .filter_map(Result::ok)
    {
        if entry
            .file_type()
            .is_some_and(|file_type| file_type.is_file())
        {
            if entry
                .metadata()
                .map(|metadata| metadata.len() > config.max_file_bytes)
                .unwrap_or(false)
            {
                continue;
            }
            let relative = entry
                .path()
                .strip_prefix(workspace_root)
                .unwrap_or(entry.path())
                .display()
                .to_string();
            entries.push(relative);
        }
    }
    entries.sort();
    if entries.len() > config.max_repo_snapshot_entries {
        entries.truncate(config.max_repo_snapshot_entries);
    }
    Ok(entries.join("\n"))
}

fn is_excluded_snapshot_path(path: &Path) -> bool {
    let components = path
        .components()
        .map(|component| component.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>();
    components
        .iter()
        .any(|part| part == ".git" || part == "target")
        || components
            .windows(2)
            .any(|window| window[0] == ".agent" && window[1] == "workspaces")
}

fn read_optional_file(path: PathBuf) -> Result<Option<String>> {
    if path.exists() {
        Ok(Some(fs::read_to_string(&path).with_context(|| {
            format!("failed to read {}", path.display())
        })?))
    } else {
        Ok(None)
    }
}

fn merge_optional_sections(left: Option<String>, right: Option<String>) -> Option<String> {
    match (left, right) {
        (None, None) => None,
        (Some(left), None) => Some(left),
        (None, Some(right)) => Some(right),
        (Some(left), Some(right)) => Some(format!("{left}\n\n{right}")),
    }
}

fn try_provider(config: &AgentConfig) -> Result<OpenAiProvider> {
    OpenAiProvider::from_config(config)
}

fn required_provider(config: &AgentConfig) -> Result<OpenAiProvider> {
    try_provider(config)
}

fn resolve_task_request(
    command: &str,
    task: Option<String>,
    resume_run_id: Option<String>,
) -> Result<(String, Option<String>)> {
    if task.is_none() && resume_run_id.is_none() {
        return Err(anyhow!(
            "{command} requires a task, or use --resume <run_id> to continue an existing run"
        ));
    }
    if let Some(task) = task {
        if task.trim().is_empty() {
            return Err(anyhow!("{command} task cannot be empty"));
        }
        return Ok((task, resume_run_id));
    }
    Ok((String::new(), resume_run_id))
}

fn handle_runs(args: RunsArgs, store: &RunStore) -> Result<()> {
    if let Some(run_id) = args.show {
        let inspection = store
            .get_run_inspection(&run_id)?
            .ok_or_else(|| anyhow!("run `{run_id}` not found"))?;
        println!(
            "run_id: {}\nmode: {}\nstatus: {}\nstarted_at: {}\nfinished_at: {}\ntranscript_entries: {}\ntool_turns: {}\ntranscript_complete: {}\nresumable: {}\nsummary_saved: {}\nverification_passed: {}\ntask: {}",
            inspection.run.run_id,
            inspection.run.mode,
            inspection.run.status,
            inspection.run.started_at,
            inspection
                .run
                .finished_at
                .clone()
                .unwrap_or_else(|| "(none)".to_string()),
            inspection.transcript_entries,
            inspection.tool_turns,
            inspection.transcript_complete,
            inspection.resumable,
            inspection.run.summary.is_some(),
            inspection
                .run
                .verification_passed
                .map(|value| value.to_string())
                .unwrap_or_else(|| "(none)".to_string()),
            inspection.run.task
        );
        return Ok(());
    }

    for group in store.list_run_groups()? {
        println!(
            "{}  status={} workers={} pending_reviews={} task={}",
            group.group_run_id,
            group.status,
            group.worker_count,
            group.pending_review_count,
            group.task
        );
    }
    Ok(())
}

fn handle_status(args: RunGroupArgs, store: &RunStore) -> Result<()> {
    let group = store
        .get_run_group(&args.run_group_id)?
        .ok_or_else(|| anyhow!("run group `{}` not found", args.run_group_id))?;
    println!(
        "run_group_id: {}\nstatus: {}\nworkers: {}\npending_reviews: {}\nintegration_workspace: {}\nsummary: {}",
        group.group_run_id,
        group.status,
        group.worker_count,
        group.pending_review_count,
        group
            .integration_workspace
            .clone()
            .unwrap_or_else(|| "(none)".to_string()),
        group.summary
    );
    for worker in store.list_worker_sessions(&group.group_run_id)? {
        println!(
            "worker={} status={} review_item={} summary={}",
            worker.worker_id,
            worker.status,
            worker
                .review_item_id
                .unwrap_or_else(|| "(none)".to_string()),
            worker.summary.unwrap_or_else(|| "(pending)".to_string())
        );
    }
    Ok(())
}

fn handle_review(args: ReviewArgs, store: &RunStore, queue: &ReviewQueue) -> Result<()> {
    let group_run_id = match args.run_group_id {
        Some(id) => Some(id),
        None => store.latest_run_group()?.map(|group| group.group_run_id),
    };
    let Some(group_run_id) = group_run_id else {
        println!("No prior grouped runs recorded.");
        return Ok(());
    };
    let items = queue.list_pending(Some(&group_run_id))?;
    if items.is_empty() {
        println!("No pending review items for {group_run_id}.");
        return Ok(());
    }
    println!("run_group_id: {group_run_id}");
    for item in items {
        println!(
            "{}  worker={} revision={} verification_passed={} files={} summary={}",
            item.review_item_id,
            item.worker_id,
            item.revision,
            item.verification_passed,
            if item.changed_files.is_empty() {
                "(none)".to_string()
            } else {
                item.changed_files.join(", ")
            },
            item.summary
        );
    }
    Ok(())
}

fn handle_approve(args: ApproveArgs, queue: &ReviewQueue) -> Result<()> {
    let item = queue.approve(&args.review_item_id)?;
    println!(
        "approved {} worker={} revision={} status={}",
        item.review_item_id, item.worker_id, item.revision, item.status
    );
    Ok(())
}

fn handle_reject(args: RejectArgs, queue: &ReviewQueue) -> Result<()> {
    let item = queue.reject(&args.review_item_id, &args.reason)?;
    println!(
        "rejected {} worker={} revision={} status={}",
        item.review_item_id, item.worker_id, item.revision, item.status
    );
    Ok(())
}

fn handle_repair(
    args: RepairArgs,
    supervisor: &SupervisorRuntime,
    provider: &OpenAiProvider,
    progress: &mut ConsoleProgress,
) -> Result<()> {
    let output =
        supervisor.repair_review_item(&args.review_item_id, &args.reason, provider, progress)?;
    println!(
        "repair_review_item: {} -> new_review_item={} revision={} worker={}",
        args.review_item_id,
        output.review_item.review_item_id,
        output.review_item.revision,
        output.review_item.worker_id
    );
    Ok(())
}

fn handle_compact(args: CompactArgs, memory: &MemoryManager) -> Result<()> {
    let result = memory.compact_context(args.max_chars)?;
    println!("compact_path: {}", result.path.display());
    println!("source_runs: {}", result.source_runs);
    println!("original_chars: {}", result.original_chars);
    println!("compacted_chars: {}", result.compacted_chars);
    Ok(())
}

fn handle_registry_command(
    workspace_root: &Path,
    group: &str,
    command: RegistryCommand,
) -> Result<()> {
    match command {
        RegistryCommand::Add(args) => {
            let entry = RegistryEntry {
                name: args.name,
                description: args.description,
                content: args.content,
                command: args.command,
                path: args.path,
                runtime: RuntimeMetadata {
                    enabled: !args.disabled,
                    args_schema: args.args_schema,
                    healthcheck_command: args.healthcheck_command,
                    timeout_seconds: args.timeout_seconds,
                },
            };
            let saved = save_entry(workspace_root, group, &entry)?;
            println!("saved {} entry at {}", group, saved.display());
        }
        RegistryCommand::List => {
            let entries = list_group(workspace_root, group)?;
            if entries.is_empty() {
                println!("no {} entries found", group);
            } else {
                for entry in entries {
                    println!("{} - {}", entry.name, entry.description);
                }
            }
        }
    }
    Ok(())
}
