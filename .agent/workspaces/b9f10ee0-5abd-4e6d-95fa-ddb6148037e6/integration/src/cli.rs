use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "agent")]
#[command(about = "CLI-first Rust coding agent with supervisor-managed workers", long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    Chat(TaskArgs),
    Plan(TaskArgs),
    Exec(TaskArgs),
    Status(RunGroupArgs),
    Review(ReviewArgs),
    Approve(ApproveArgs),
    Reject(RejectArgs),
    Repair(RepairArgs),
    Runs,
    Tool {
        #[command(subcommand)]
        command: RegistryCommand,
    },
    Skill {
        #[command(subcommand)]
        command: RegistryCommand,
    },
    Mcp {
        #[command(subcommand)]
        command: RegistryCommand,
    },
}

#[derive(Debug, Args)]
pub struct TaskArgs {
    pub task: String,
}

#[derive(Debug, Args)]
pub struct RunGroupArgs {
    pub run_group_id: String,
}

#[derive(Debug, Args)]
pub struct ReviewArgs {
    pub run_group_id: Option<String>,
}

#[derive(Debug, Args)]
pub struct ApproveArgs {
    pub review_item_id: String,
}

#[derive(Debug, Args)]
pub struct RejectArgs {
    pub review_item_id: String,
    #[arg(long)]
    pub reason: String,
}

#[derive(Debug, Args)]
pub struct RepairArgs {
    pub review_item_id: String,
    #[arg(long)]
    pub reason: String,
}

#[derive(Debug, Subcommand)]
pub enum RegistryCommand {
    Add(RegistryAddArgs),
    List,
}

#[derive(Debug, Args)]
pub struct RegistryAddArgs {
    pub name: String,
    #[arg(long)]
    pub description: String,
    #[arg(long)]
    pub content: Option<String>,
    #[arg(long)]
    pub command: Option<String>,
    #[arg(long)]
    pub path: Option<String>,
}
