use std::io::{self, Write};

use crate::config::LogFormat;
use crate::domain::{ExecutionPlan, SessionMode};

pub trait ProgressReporter {
    fn session_started(&mut self, _mode: &SessionMode, _task: &str) {}
    fn planning(&mut self) {}
    fn plan_ready(&mut self, _plan: &ExecutionPlan) {}
    fn thinking(&mut self, _turn: usize) {}
    fn tool_call(&mut self, _tool: &str, _arguments_json: &str) {}
    fn tool_result(&mut self, _tool: &str, _summary: &str) {}
    fn verifying(&mut self) {}
    fn repair_loop(&mut self, _issues: &[String]) {}
    fn completed(&mut self, _summary: &str) {}
}

pub struct ConsoleProgress {
    format: LogFormat,
}

impl ConsoleProgress {
    pub fn new(format: LogFormat) -> Self {
        Self { format }
    }

    fn compact(input: &str, max_len: usize) -> String {
        let single_line = input.split_whitespace().collect::<Vec<_>>().join(" ");
        if single_line.len() > max_len {
            format!("{}...", &single_line[..max_len])
        } else {
            single_line
        }
    }

    fn line(&self, event: &str, message: &str) {
        let mut stdout = io::stdout().lock();
        match self.format {
            LogFormat::Console => {
                let _ = writeln!(stdout, "{message}");
            }
            LogFormat::Json => {
                let payload = serde_json::json!({
                    "event": event,
                    "message": message,
                });
                let _ = writeln!(stdout, "{payload}");
            }
        }
    }
}

impl ProgressReporter for ConsoleProgress {
    fn session_started(&mut self, mode: &SessionMode, task: &str) {
        self.line(
            "session_started",
            &format!("[agent] mode={:?} task={}", mode, task),
        );
    }

    fn planning(&mut self) {
        self.line("planning", "[agent] thinking: building plan");
    }

    fn plan_ready(&mut self, plan: &ExecutionPlan) {
        self.line(
            "plan_ready",
            &format!(
                "[agent] plan ready: {} step(s) - {}",
                plan.steps.len(),
                plan.summary
            ),
        );
    }

    fn thinking(&mut self, turn: usize) {
        self.line(
            "thinking",
            &format!("[agent] thinking: deciding next action (turn {})", turn),
        );
    }

    fn tool_call(&mut self, tool: &str, arguments_json: &str) {
        self.line(
            "tool_call",
            &format!(
                "[agent] calling tool: {} {}",
                tool,
                Self::compact(arguments_json, 140)
            ),
        );
    }

    fn tool_result(&mut self, tool: &str, summary: &str) {
        self.line(
            "tool_result",
            &format!(
                "[agent] tool finished: {} -> {}",
                tool,
                Self::compact(summary, 140)
            ),
        );
    }

    fn verifying(&mut self) {
        self.line("verifying", "[agent] working: running verification");
    }

    fn repair_loop(&mut self, issues: &[String]) {
        let details = if issues.is_empty() {
            "unknown issue".to_string()
        } else {
            issues.join(" | ")
        };
        self.line(
            "repair_loop",
            &format!("[agent] working: repair loop triggered - {}", details),
        );
    }

    fn completed(&mut self, summary: &str) {
        self.line("completed", &format!("[agent] completed: {}", summary));
    }
}

#[derive(Default)]
pub struct NullProgress;

impl ProgressReporter for NullProgress {}
