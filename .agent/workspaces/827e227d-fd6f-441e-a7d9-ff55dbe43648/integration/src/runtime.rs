use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};

use crate::cli::{
    ApproveArgs, Cli, Commands, RegistryCommand, RejectArgs, RepairArgs, ReviewArgs, RunGroupArgs,
};
use crate::config::AgentConfig;
use crate::domain::{PromptContext, SessionMode};
use crate::executor::run_agent_session;
use crate::extensibility::{RegistryEntry, list_group, load_snapshot, save_entry};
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
    let store = RunStore::new(config.store_path(&workspace_root))?;
    let memory = MemoryManager::new(config.memory_root(&workspace_root));
    let snapshot = load_snapshot(&workspace_root)?;
    let tools = ToolRegistry::new(&workspace_root, config.clone());
    let queue = ReviewQueue::new(store.clone(), WorkspaceManager::new(&workspace_root));
    let supervisor = SupervisorRuntime::new(
        &workspace_root,
        config.clone(),
        store.clone(),
        memory.clone(),
    );
    let mut progress = ConsoleProgress::new();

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
        Commands::Runs => {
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
        Commands::Plan(args) => {
            let provider = required_provider(&config)?;
            let prompt_context =
                build_prompt_context(&workspace_root, &config, &snapshot, &tools, false)?;
            let (group_run_id, plan, graph) =
                supervisor.plan_only(&args.task, &provider, &prompt_context, &mut progress)?;
            println!("run_group_id: {group_run_id}");
            println!("{}", serde_json::to_string_pretty(&plan)?);
            println!("\nworker_tasks: {}", graph.tasks.len());
        }
        Commands::Chat(args) => {
            let provider = required_provider(&config)?;
            let prompt_context =
                build_prompt_context(&workspace_root, &config, &snapshot, &tools, false)?;
            let (summary, _) = run_agent_session(
                SessionMode::Chat,
                &args.task,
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
            let provider = required_provider(&config)?;
            let prompt_context =
                build_prompt_context(&workspace_root, &config, &snapshot, &tools, true)?;
            let output =
                supervisor.execute(&args.task, &provider, &prompt_context, &mut progress)?;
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
    let agent_instructions = read_optional_file(workspace_root.join("AGENT.md"))?;
    Ok(PromptContext {
        repo_snapshot: repo_snapshot(workspace_root)?,
        agent_instructions,
        config_summary: config.summary(workspace_root),
        tool_summary: tools.summary(allow_mutation),
        extensions_summary: snapshot.summary(),
    })
}

pub fn repo_snapshot(workspace_root: &Path) -> Result<String> {
    let mut entries = Vec::new();
    for entry in walkdir::WalkDir::new(workspace_root)
        .max_depth(3)
        .into_iter()
        .filter_map(Result::ok)
    {
        if entry.file_type().is_file() {
            let relative = entry
                .path()
                .strip_prefix(workspace_root)
                .unwrap_or(entry.path())
                .display()
                .to_string();
            if relative.starts_with("target/") || relative.starts_with(".agent/workspaces/") {
                continue;
            }
            entries.push(relative);
        }
    }
    entries.sort();
    if entries.len() > 250 {
        entries.truncate(250);
    }
    Ok(entries.join("\n"))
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

fn try_provider(config: &AgentConfig) -> Result<OpenAiProvider> {
    OpenAiProvider::from_env(config.model.clone(), config.reasoning_effort.clone())
}

fn required_provider(config: &AgentConfig) -> Result<OpenAiProvider> {
    try_provider(config)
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
