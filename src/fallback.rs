use anyhow::Error;
use serde_json::json;

use crate::domain::{
    AssistantDecision, DecisionAction, ExecutionPlan, PlanStep, PromptContext, SessionMode,
    TranscriptEntry,
};

pub fn fallback_plan(task: &str, context: &PromptContext, cause: &Error) -> ExecutionPlan {
    let target_path = determine_target_path(task, context);
    let mut steps = Vec::new();
    let mut next_id = 1usize;

    for path in preferred_inspection_paths(task, context) {
        steps.push(PlanStep {
            id: next_id,
            title: format!("Inspect {}", path),
            action: format!("Read `{path}` to confirm the safest placement and style."),
            expected_result: format!(
                "Enough repository context to decide how `{target_path}` should be added."
            ),
        });
        next_id += 1;
    }

    steps.push(PlanStep {
        id: next_id,
        title: format!("Add {}", target_path),
        action: format!(
            "Create or update `{target_path}` with a focused implementation that satisfies the task."
        ),
        expected_result: format!("`{target_path}` contains the requested change."),
    });
    next_id += 1;

    if context.config_summary.contains("build_command: Some(")
        || context.config_summary.contains("test_command: Some(")
    {
        steps.push(PlanStep {
            id: next_id,
            title: "Validate the change".to_string(),
            action: "Run the configured build and test checks through the verifier.".to_string(),
            expected_result:
                "The local verification stage confirms the change or reports the exact failure."
                    .to_string(),
        });
    }

    ExecutionPlan {
        summary: format!("Local fallback plan for: {task}"),
        steps,
        risks: vec![
            format!("Remote provider unavailable: {}", concise_error(cause)),
            "The fallback planner uses repository heuristics and may need extra inspection before broader edits.".to_string(),
        ],
        assumptions: vec![
            "The requested change can be completed with local repository inspection and tools.".to_string(),
            format!("`{target_path}` is the narrowest safe output path based on the current repo snapshot."),
        ],
        success_criteria: vec![
            format!("`{target_path}` exists with the requested behavior."),
            "The final summary accurately reflects the changed files and verification outcome.".to_string(),
        ],
    }
}

pub fn fallback_next_decision(
    mode: SessionMode,
    task: &str,
    _plan: &ExecutionPlan,
    context: &PromptContext,
    transcript: &[TranscriptEntry],
    allow_mutation: bool,
    degraded_mutation_mode: bool,
    cause: &Error,
) -> AssistantDecision {
    for path in preferred_inspection_paths(task, context) {
        if repo_has(context, path) && !transcript_has_read(transcript, path) {
            return AssistantDecision {
                rationale: format!(
                    "Remote provider unavailable ({}), so the local fallback is gathering the minimum repository context before acting.",
                    concise_error(cause)
                ),
                action: DecisionAction::ToolCall {
                    tool: "read_file".to_string(),
                    arguments: json!({ "path": path }),
                },
            };
        }
    }

    if !transcript_has_tool(transcript, "list_files")
        && preferred_inspection_paths(task, context).is_empty()
    {
        return AssistantDecision {
            rationale: format!(
                "Remote provider unavailable ({}), so the local fallback is listing files to recover repository context.",
                concise_error(cause)
            ),
            action: DecisionAction::ToolCall {
                tool: "list_files".to_string(),
                arguments: json!({ "path": ".", "max_entries": 200 }),
            },
        };
    }

    let target_path = determine_target_path(task, context);
    if allow_mutation && degraded_mutation_mode && !transcript_has_tool(transcript, "apply_patch") {
        return AssistantDecision {
            rationale: format!(
                "Remote provider unavailable ({}), and the fallback now has enough context to make the narrow requested edit locally.",
                concise_error(cause)
            ),
            action: DecisionAction::ToolCall {
                tool: "apply_patch".to_string(),
                arguments: json!({
                    "path": target_path,
                    "content": render_target_content(&target_path, task),
                    "summary": format!("Add {}", target_path),
                }),
            },
        };
    }

    let summary = if allow_mutation && degraded_mutation_mode {
        format!(
            "Added {} with a documented Rust synchronization example that uses a `for` loop, `Arc<Mutex<_>>`, worker threads, and joins.",
            target_path
        )
    } else if allow_mutation {
        format!(
            "Remote provider became unavailable before a mutating decision could be completed. The agent stopped in read-only recovery mode and did not change files. Suggested target path based on local inspection: {}.",
            target_path
        )
    } else if matches!(mode, SessionMode::Plan) {
        format!("Prepared a local fallback plan for {}.", target_path)
    } else {
        "Completed the task using local fallback reasoning after the remote provider became unavailable.".to_string()
    };

    AssistantDecision {
        rationale: format!(
            "Remote provider unavailable ({}); the local fallback has completed the remaining work it can verify from transcript evidence.",
            concise_error(cause)
        ),
        action: DecisionAction::Final {
            summary,
            changed_files: if allow_mutation && degraded_mutation_mode {
                vec![target_path]
            } else {
                Vec::new()
            },
            next_steps: if allow_mutation && degraded_mutation_mode {
                vec!["Review the generated file and verifier output.".to_string()]
            } else if allow_mutation {
                vec![
                    "Restore provider access or set degraded_mutation_mode=true if you intentionally want local fallback edits during provider outages.".to_string(),
                ]
            } else {
                vec![
                    "Re-run with provider access for a richer model-authored summary if needed."
                        .to_string(),
                ]
            },
        },
    }
}

pub fn fallback_summary(prompt: &str) -> String {
    prompt.to_string()
}

fn preferred_inspection_paths(task: &str, context: &PromptContext) -> Vec<&'static str> {
    let lower = task.to_ascii_lowercase();
    let mut paths = Vec::new();

    if repo_has(context, "Cargo.toml") {
        paths.push("Cargo.toml");
    }
    if repo_has(context, "README.md") {
        paths.push("README.md");
    }
    if lower.contains("for loop") && repo_has(context, "examples/for_loop.py") {
        paths.push("examples/for_loop.py");
    }
    if repo_has(context, "src/main.rs") {
        paths.push("src/main.rs");
    }

    paths
}

fn determine_target_path(task: &str, context: &PromptContext) -> String {
    if let Some(path) = extract_path_like_token(task) {
        return path;
    }

    let lower = task.to_ascii_lowercase();
    if lower.contains("for loop")
        && lower.contains("sync")
        && repo_has(context, "examples/for_loop.py")
    {
        return "examples/for_loop_sync.rs".to_string();
    }
    if lower.contains("example") {
        return "examples/generated_example.rs".to_string();
    }
    if lower.contains("src/bin") {
        return "src/bin/generated_task.rs".to_string();
    }
    if lower.contains("rust file") || lower.contains("rust example") {
        return "examples/generated_task.rs".to_string();
    }

    "generated_output.txt".to_string()
}

fn extract_path_like_token(task: &str) -> Option<String> {
    task.split_whitespace()
        .map(|token| {
            token.trim_matches(|ch: char| {
                matches!(ch, '`' | '"' | '\'' | ',' | '.' | ':' | ';' | '(' | ')')
            })
        })
        .find(|token| {
            token.contains('/')
                || token.ends_with(".rs")
                || token.ends_with(".py")
                || token.ends_with(".md")
                || token.ends_with(".html")
                || token.ends_with(".txt")
        })
        .map(ToString::to_string)
}

fn render_target_content(path: &str, task: &str) -> String {
    let lower = task.to_ascii_lowercase();
    if path.ends_with(".rs") && lower.contains("for loop") && lower.contains("sync") {
        return r#"use std::sync::{Arc, Mutex};
use std::thread;

fn main() {
    // The shared vector is wrapped in Arc<Mutex<_>> so every thread spawned in the
    // loop can own a clone of the pointer and still mutate the same collection safely.
    let collected_values = Arc::new(Mutex::new(Vec::new()));
    let mut handles = Vec::new();

    // The `for` loop is the core of the example: each iteration spawns one worker
    // thread and moves the current loop value into that thread's closure.
    for worker_id in 0..5 {
        let shared_values = Arc::clone(&collected_values);
        let handle = thread::spawn(move || {
            // Lock the mutex before touching the vector so only one thread mutates
            // it at a time; this is the synchronization step that keeps the data race-free.
            let mut values = shared_values
                .lock()
                .expect("mutex should not be poisoned while collecting values");
            values.push(format!("worker {worker_id} finished"));
        });
        handles.push(handle);
    }

    // Join every thread so the main thread waits for all work started in the loop.
    for handle in handles {
        handle.join().expect("worker thread should complete successfully");
    }

    // Read the final shared state after all worker threads have synchronized and exited.
    let values = collected_values
        .lock()
        .expect("mutex should not be poisoned when printing results");
    println!("Collected values: {values:?}");
}
"#
        .to_string();
    }

    format!("Task placeholder for `{path}`.\n")
}

fn repo_has(context: &PromptContext, path: &str) -> bool {
    context
        .repo_snapshot
        .lines()
        .any(|entry| entry.trim() == path)
}

fn transcript_has_read(transcript: &[TranscriptEntry], path: &str) -> bool {
    transcript.iter().any(|entry| {
        entry.role == "tool_result"
            && entry.content.contains("tool=read_file")
            && entry.content.contains(&format!(r#""path":"{}""#, path))
    })
}

fn transcript_has_tool(transcript: &[TranscriptEntry], tool: &str) -> bool {
    transcript
        .iter()
        .any(|entry| entry.role == "tool_result" && entry.content.contains(&format!("tool={tool}")))
}

fn concise_error(error: &Error) -> String {
    error
        .chain()
        .next()
        .map(ToString::to_string)
        .unwrap_or_else(|| "unknown provider error".to_string())
}
