use clap::{Args, Parser, Subcommand};
use serde_json::Value;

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
    Compact(CompactArgs),
    Plan(TaskArgs),
    Exec(ExecArgs),
    Status(RunGroupArgs),
    Review(ReviewArgs),
    Approve(ApproveArgs),
    Reject(RejectArgs),
    Repair(RepairArgs),
    Runs(RunsArgs),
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
    #[arg(long)]
    pub resume: Option<String>,
    pub task: Option<String>,
}

#[derive(Debug, Args)]
pub struct ExecArgs {
    #[arg(long)]
    pub multi_worker: bool,
    #[arg(long)]
    pub resume: Option<String>,
    pub task: Option<String>,
}

#[derive(Debug, Args)]
pub struct CompactArgs {
    #[arg(long, default_value_t = 8000)]
    pub max_chars: usize,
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

#[derive(Debug, Args)]
pub struct RunsArgs {
    #[arg(long)]
    pub show: Option<String>,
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
    #[arg(long)]
    pub healthcheck_command: Option<String>,
    #[arg(long)]
    pub disabled: bool,
    #[arg(long)]
    pub timeout_seconds: Option<u64>,
    #[arg(long, value_parser = parse_json_value)]
    pub args_schema: Option<Value>,
}

fn parse_json_value(input: &str) -> Result<Value, String> {
    serde_json::from_str(input).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{Cli, Commands};
    use clap::Parser;

    #[test]
    fn chat_resume_flag_parses_without_task() {
        let cli = Cli::try_parse_from(["agent", "chat", "--resume", "run-123"]).expect("parse");
        match cli.command {
            Commands::Chat(args) => {
                assert_eq!(args.resume.as_deref(), Some("run-123"));
                assert!(args.task.is_none());
            }
            _ => panic!("expected chat command"),
        }
    }

    #[test]
    fn exec_resume_flag_parses_with_task_override() {
        let cli =
            Cli::try_parse_from(["agent", "exec", "--resume", "run-123", "repair task"]).expect("parse");
        match cli.command {
            Commands::Exec(args) => {
                assert_eq!(args.resume.as_deref(), Some("run-123"));
                assert_eq!(args.task.as_deref(), Some("repair task"));
            }
            _ => panic!("expected exec command"),
        }
    }

    #[test]
    fn runs_show_flag_parses() {
        let cli = Cli::try_parse_from(["agent", "runs", "--show", "run-123"]).expect("parse");
        match cli.command {
            Commands::Runs(args) => assert_eq!(args.show.as_deref(), Some("run-123")),
            _ => panic!("expected runs command"),
        }
    }
}
