use std::cell::{Cell, RefCell};
use std::env;
use std::fs;

use agent_cli::approval::{evaluate_command, evaluate_download};
use agent_cli::config::AgentConfig;
use agent_cli::config::ApprovalMode;
use agent_cli::domain::{
    AssistantDecision, DecisionAction, ExecutionPlan, MergeDecision, PlanStep, PromptContext,
    ReviewItem, ReviewStatus, RunGroupSummary, RunRecord, RunStatus, RunSummary, SessionMode,
    ToolCallRecord, TranscriptEntry, VerificationReport, WorkerArtifact, WorkerSession,
    WorkerStatus, WorkerTask,
};
use agent_cli::executor::{run_agent_session, run_plan_session};
use agent_cli::memory::MemoryManager;
use agent_cli::patch::unified_diff;
use agent_cli::progress::ProgressReporter;
use agent_cli::provider::ProviderAdapter;
use agent_cli::provider::openai::extract_output_text;
use agent_cli::review_queue::ReviewQueue;
use agent_cli::runtime::repo_snapshot;
use agent_cli::store::RunStore;
use agent_cli::supervisor::SupervisorRuntime;
use agent_cli::tools::ToolRegistry;
use agent_cli::verifier::verify;
use agent_cli::workspace::WorkspaceManager;
use anyhow::Result;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn approval_allows_known_safe_prefixes() {
    let config = AgentConfig {
        approval_mode: ApprovalMode::Deny,
        ..AgentConfig::default()
    };
    let decision = evaluate_command("cargo check", &config).expect("decision");
    assert!(decision.approved);
}

#[test]
fn approval_denies_network_like_commands() {
    let config = AgentConfig {
        approval_mode: ApprovalMode::Deny,
        ..AgentConfig::default()
    };
    let decision = evaluate_command("curl https://example.com", &config).expect("decision");
    assert!(!decision.approved);
}

#[test]
fn approval_denies_destructive_commands_without_prompt_approval() {
    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        build_command: None,
        test_command: None,
        ..AgentConfig::default()
    };
    let decision = evaluate_command("rm -rf target/tmp", &config).expect("decision");
    assert!(!decision.approved);
    assert!(decision.reason.contains("explicit approval"));
}

#[test]
fn approval_denies_mixed_chained_command_segments() {
    let config = AgentConfig {
        approval_mode: ApprovalMode::Deny,
        ..AgentConfig::default()
    };
    let decision =
        evaluate_command("cargo test && curl https://example.com", &config).expect("decision");
    assert!(!decision.approved);
    assert_eq!(decision.structured.parsed_segments.len(), 2);
    assert!(
        decision
            .structured
            .parsed_segments
            .iter()
            .any(|segment| segment.segment.starts_with("curl") && !segment.approved)
    );
}

#[test]
fn approval_denies_mixed_piped_command_segments() {
    let config = AgentConfig {
        approval_mode: ApprovalMode::Deny,
        ..AgentConfig::default()
    };
    let decision =
        evaluate_command("cat Cargo.toml | nc example.com 80", &config).expect("decision");
    assert!(!decision.approved);
    assert_eq!(decision.structured.parsed_segments.len(), 2);
}

#[test]
fn approval_denies_shell_redirection_and_env_prefixed_commands() {
    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        ..AgentConfig::default()
    };
    let redirect = evaluate_command("cargo test > output.log", &config).expect("decision");
    assert!(!redirect.approved);
    assert!(redirect.reason.contains("explicit approval"));

    let env_prefixed =
        evaluate_command("OPENAI_API_KEY=sk-test cargo test", &config).expect("decision");
    assert!(!env_prefixed.approved);
    assert!(env_prefixed.reason.contains("explicit approval"));
}

#[test]
fn approval_denies_downloads_without_explicit_prompt_mode() {
    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        ..AgentConfig::default()
    };
    let decision =
        evaluate_download("https://example.com/demo.txt", "demo.txt", &config).expect("decision");
    assert!(!decision.approved);
    assert!(decision.reason.contains("explicit user approval"));
}

#[test]
fn unified_diff_includes_path_context() {
    let diff = unified_diff(
        "src/main.rs",
        "fn main() {}\n",
        "fn main() {\n    println!(\"hi\");\n}\n",
    );
    assert!(diff.contains("after:src/main.rs"));
    assert!(diff.contains("+    println!(\"hi\");"));
}

#[test]
fn extract_output_text_collects_message_text() {
    let response = json!({
        "output": [
            {
                "type": "message",
                "role": "assistant",
                "content": [
                    {"type": "output_text", "text": "{\"ok\":true}"},
                    {"type": "output_text", "text": "\nsecond"}
                ]
            }
        ]
    });
    let text = extract_output_text(&response).expect("text");
    assert_eq!(text, "{\"ok\":true}\n\nsecond");
}

#[test]
fn store_persists_and_reads_latest_summary() {
    let temp = tempdir().expect("tempdir");
    let db_path = temp.path().join("runs.sqlite");
    let store = RunStore::new(&db_path).expect("store");
    let run = RunRecord {
        run_id: "run-1".to_string(),
        mode: SessionMode::Plan,
        task: "Plan something".to_string(),
        model: "gpt-5.4".to_string(),
        started_at: "2026-05-17T00:00:00Z".to_string(),
    };
    store.start_run(&run).expect("start run");
    store
        .save_plan(
            &run.run_id,
            &ExecutionPlan {
                summary: "demo".to_string(),
                steps: vec![PlanStep {
                    id: 1,
                    title: "Inspect".to_string(),
                    action: "Look around".to_string(),
                    expected_result: "Understand repo".to_string(),
                }],
                risks: vec![],
                assumptions: vec![],
                success_criteria: vec!["Plan exists".to_string()],
            },
        )
        .expect("save plan");
    store
        .finish_run(&RunSummary {
            run_id: run.run_id.clone(),
            mode: SessionMode::Plan,
            task: run.task.clone(),
            model: run.model.clone(),
            summary: "done".to_string(),
            changed_files: vec![],
            verification_passed: true,
            started_at: run.started_at.clone(),
            finished_at: "2026-05-17T00:01:00Z".to_string(),
        })
        .expect("finish run");

    let latest = store
        .latest_run_summary()
        .expect("latest")
        .expect("summary");
    assert_eq!(latest.run_id, "run-1");
    assert_eq!(latest.summary, "done");
}

#[test]
fn store_records_schema_migrations_and_redaction_events() {
    let temp = tempdir().expect("tempdir");
    let store = RunStore::new(temp.path().join("runs.sqlite")).expect("store");
    let run = RunRecord {
        run_id: "run-redaction".to_string(),
        mode: SessionMode::Execute,
        task: "Use OPENAI_API_KEY=sk-secret safely".to_string(),
        model: "gpt-5.4".to_string(),
        started_at: "2026-05-17T00:00:00Z".to_string(),
    };
    store.start_run(&run).expect("start");

    let db = rusqlite::Connection::open(temp.path().join("runs.sqlite")).expect("db");
    let migrations: i64 = db
        .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .expect("migrations");
    let redactions: i64 = db
        .query_row("SELECT COUNT(*) FROM redaction_events", [], |row| {
            row.get(0)
        })
        .expect("redactions");

    assert!(migrations >= 1);
    assert!(redactions >= 1);
}

#[test]
fn store_transcript_round_trips_and_repairs_incomplete_runs() {
    let temp = tempdir().expect("tempdir");
    let store = RunStore::new(temp.path().join("runs.sqlite")).expect("store");
    let run = RunRecord {
        run_id: "run-transcript".to_string(),
        mode: SessionMode::Chat,
        task: "Resume me".to_string(),
        model: "gpt-5.4".to_string(),
        started_at: "2026-05-17T00:00:00Z".to_string(),
    };
    store.start_run(&run).expect("start");
    store
        .append_transcript_entry(
            &run.run_id,
            &TranscriptEntry {
                role: "plan".to_string(),
                content: "{\"summary\":\"demo\"}".to_string(),
                kind: Some("plan".to_string()),
                created_at: Some("2026-05-17T00:00:01Z".to_string()),
            },
        )
        .expect("append plan transcript");
    store
        .append_tool_call(
            &run.run_id,
            1,
            &ToolCallRecord {
                tool: "read_file".to_string(),
                arguments_json: "{\"path\":\"README.md\"}".to_string(),
                approved: true,
                output: "README".to_string(),
                command_outcome: None,
                created_at: "2026-05-17T00:00:02Z".to_string(),
            },
        )
        .expect("append tool call");
    store
        .update_run_status(&run.run_id, RunStatus::FailedResumeIncomplete, None)
        .expect("mark incomplete");

    let repaired = store
        .repair_incomplete_run_transcript(&run.run_id)
        .expect("repair transcript");
    assert_eq!(repaired.len(), 2);
    assert_eq!(repaired[1].role, "tool_result");
    assert_eq!(repaired[1].kind.as_deref(), Some("synthetic_recovery"));
    assert!(repaired[1].content.contains("tool=read_file"));

    let inspection = store
        .get_run_inspection(&run.run_id)
        .expect("inspection")
        .expect("stored run");
    assert!(inspection.transcript_complete);
    assert!(inspection.resumable);
}

#[test]
fn old_runs_without_transcript_are_not_resumable() {
    let temp = tempdir().expect("tempdir");
    let store = RunStore::new(temp.path().join("runs.sqlite")).expect("store");
    let run = RunRecord {
        run_id: "legacy-run".to_string(),
        mode: SessionMode::Chat,
        task: "Legacy".to_string(),
        model: "gpt-5.4".to_string(),
        started_at: "2026-05-17T00:00:00Z".to_string(),
    };
    store.start_run(&run).expect("start");
    store
        .update_run_status(&run.run_id, RunStatus::Paused, None)
        .expect("pause");

    let inspection = store
        .get_run_inspection(&run.run_id)
        .expect("inspection")
        .expect("stored run");
    assert!(!inspection.transcript_complete);
    assert!(!inspection.resumable);
    assert!(
        !store
            .is_resumable(&run.run_id, SessionMode::Chat)
            .expect("resumable")
    );
}

#[test]
fn memory_manager_writes_plan_and_summary_files() {
    let temp = tempdir().expect("tempdir");
    let memory = MemoryManager::new(temp.path());
    memory
        .initialize_run("run-2", "Create a file")
        .expect("init");
    memory
        .write_plan(
            "run-2",
            &ExecutionPlan {
                summary: "Create a file".to_string(),
                steps: vec![PlanStep {
                    id: 1,
                    title: "Write".to_string(),
                    action: "Write the file".to_string(),
                    expected_result: "File exists".to_string(),
                }],
                risks: vec!["Wrong path".to_string()],
                assumptions: vec!["Workspace writable".to_string()],
                success_criteria: vec!["File created".to_string()],
            },
        )
        .expect("write plan");
    memory
        .write_summary(
            "run-2",
            "Created demo.txt",
            &VerificationReport {
                passed: true,
                checks: vec![],
                issues: vec![],
            },
        )
        .expect("write summary");

    let plan = fs::read_to_string(temp.path().join("run-2/plan.md")).expect("plan");
    let summary = fs::read_to_string(temp.path().join("run-2/summary.md")).expect("summary");
    assert!(plan.contains("Create a file"));
    assert!(summary.contains("Created demo.txt"));
}

#[test]
fn memory_manager_compacts_run_memory_with_redaction_and_bounds() {
    let temp = tempdir().expect("tempdir");
    let memory = MemoryManager::new(temp.path());
    memory
        .initialize_run("run-compact", "Create a compact context feature")
        .expect("init");
    memory
        .write_plan(
            "run-compact",
            &ExecutionPlan {
                summary: "Add /compact support".to_string(),
                steps: vec![PlanStep {
                    id: 1,
                    title: "Compact".to_string(),
                    action: "Summarize run memory".to_string(),
                    expected_result: "compact.md exists".to_string(),
                }],
                risks: vec![],
                assumptions: vec![],
                success_criteria: vec!["Compact summary is bounded".to_string()],
            },
        )
        .expect("plan");
    memory
        .append_note(
            "run-compact",
            "Tool run_command",
            "OPENAI_API_KEY=sk-secret\nlarge raw output that should be compressed into a short finding",
        )
        .expect("note");
    memory
        .write_summary(
            "run-compact",
            "Created compact.md support",
            &VerificationReport {
                passed: true,
                checks: vec![],
                issues: vec![],
            },
        )
        .expect("summary");

    let result = memory.compact_context(1200).expect("compact");
    let compact = fs::read_to_string(result.path).expect("compact file");
    assert!(compact.contains("# Compacted Context"));
    assert!(compact.contains("Create a compact context feature"));
    assert!(compact.contains("Add /compact support"));
    assert!(compact.contains("[redacted sensitive line]"));
    assert!(!compact.contains("sk-secret"));
    assert!(compact.len() <= 1200);
}

#[test]
fn tool_registry_rejects_missing_required_arguments() {
    let temp = tempdir().expect("tempdir");
    let registry = ToolRegistry::new(
        temp.path(),
        AgentConfig {
            approval_mode: ApprovalMode::Deny,
            ..AgentConfig::default()
        },
    );

    let error = registry
        .execute("search_files", &json!({}), false)
        .expect_err("missing pattern should fail");
    assert!(
        error
            .to_string()
            .contains("search_files requires `pattern`")
    );
}

#[test]
fn tool_registry_advertises_and_validates_web_search_tool() {
    let temp = tempdir().expect("tempdir");
    let registry = ToolRegistry::new(
        temp.path(),
        AgentConfig {
            approval_mode: ApprovalMode::Deny,
            ..AgentConfig::default()
        },
    );

    assert!(registry.summary(false).contains("web_search"));
    let error = registry
        .execute("web_search", &json!({}), false)
        .expect_err("missing query should fail");
    assert!(error.to_string().contains("web_search requires `query`"));
}

#[test]
fn tool_registry_download_file_requires_url_and_explicit_approval() {
    let temp = tempdir().expect("tempdir");
    let registry = ToolRegistry::new(
        temp.path(),
        AgentConfig {
            approval_mode: ApprovalMode::Auto,
            ..AgentConfig::default()
        },
    );

    assert!(registry.summary(true).contains("download_file"));
    let error = registry
        .execute("download_file", &json!({"path":"demo.txt"}), true)
        .expect_err("missing url should fail");
    assert!(error.to_string().contains("download_file requires `url`"));

    let outcome = registry
        .execute(
            "download_file",
            &json!({"url":"https://example.com/demo.txt","path":"demo.txt"}),
            true,
        )
        .expect("download tool outcome");
    assert!(outcome.display.contains("explicit user approval"));
    assert!(outcome.changed_files.is_empty());
}

#[test]
fn tool_registry_apply_patch_writes_file_and_patch_artifact() {
    let temp = tempdir().expect("tempdir");
    let registry = ToolRegistry::new(
        temp.path(),
        AgentConfig {
            approval_mode: ApprovalMode::Auto,
            ..AgentConfig::default()
        },
    );

    let outcome = registry
        .execute(
            "apply_patch",
            &json!({
                "path": "examples/demo/loop.py",
                "content": "for i in range(5):\n    print(i)\n",
                "summary": "Create Python loop demo"
            }),
            true,
        )
        .expect("apply patch");

    let written = fs::read_to_string(temp.path().join("examples/demo/loop.py")).expect("file");
    assert!(written.contains("for i in range(5):"));
    assert_eq!(
        outcome.changed_files,
        vec!["examples/demo/loop.py".to_string()]
    );
    let patch = outcome.patch.expect("patch artifact");
    assert!(patch.diff.contains("after:examples/demo/loop.py"));
}

#[test]
fn tool_registry_rejects_path_traversal_outside_workspace() {
    let temp = tempdir().expect("tempdir");
    let registry = ToolRegistry::new(temp.path(), AgentConfig::default());
    let error = registry
        .execute("read_file", &json!({"path":"../outside.txt"}), false)
        .expect_err("outside path should fail");
    assert!(error.to_string().contains("path escapes workspace root"));
}

#[test]
fn read_file_rejects_binary_and_oversized_files() {
    let temp = tempdir().expect("tempdir");
    fs::write(temp.path().join("binary.bin"), b"abc\0def").expect("binary");
    fs::write(temp.path().join("large.txt"), "0123456789").expect("large");
    let registry = ToolRegistry::new(
        temp.path(),
        AgentConfig {
            max_file_bytes: 8,
            ..AgentConfig::default()
        },
    );

    let binary_error = registry
        .execute("read_file", &json!({"path":"binary.bin"}), false)
        .expect_err("binary rejected");
    assert!(binary_error.to_string().contains("binary file"));
    let large_error = registry
        .execute("read_file", &json!({"path":"large.txt"}), false)
        .expect_err("large rejected");
    assert!(large_error.to_string().contains("oversized file"));
}

#[test]
fn search_files_reports_skipped_binary_and_oversized_files() {
    let temp = tempdir().expect("tempdir");
    fs::write(temp.path().join("ok.txt"), "needle\n").expect("ok");
    fs::write(temp.path().join("binary.bin"), b"needle\0").expect("binary");
    fs::write(temp.path().join("large.txt"), "needle in a long file").expect("large");
    let registry = ToolRegistry::new(
        temp.path(),
        AgentConfig {
            max_search_file_bytes: 8,
            ..AgentConfig::default()
        },
    );

    let outcome = registry
        .execute("search_files", &json!({"pattern":"needle"}), false)
        .expect("search");
    assert!(outcome.display.contains("ok.txt:1:needle"));
    assert!(outcome.display.contains("skipped_files:"));
    assert!(outcome.display.contains("oversized=1"));
}

#[test]
#[ignore = "requires PERPLEXITY_API_KEY and network"]
fn web_search_tool_calls_perplexity_api_when_key_present() {
    dotenvy::from_filename(".env").ok();
    if env::var("PERPLEXITY_API_KEY").is_err() {
        panic!("PERPLEXITY_API_KEY must be available via environment or .env");
    }

    let temp = tempdir().expect("tempdir");
    let registry = ToolRegistry::new(
        temp.path(),
        AgentConfig {
            approval_mode: ApprovalMode::Deny,
            ..AgentConfig::default()
        },
    );

    let outcome = registry
        .execute(
            "web_search",
            &json!({
                "query": "Rust programming language",
                "max_results": 3
            }),
            false,
        )
        .expect("web search");

    assert!(!outcome.display.is_empty());
    assert!(!outcome.display.contains("no search results returned"));
    assert!(outcome.display.contains("url: "));
}

#[test]
fn verifier_fails_when_summary_omits_changed_file() {
    let temp = tempdir().expect("tempdir");
    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        build_command: Some("pwd".to_string()),
        test_command: Some("pwd".to_string()),
        ..AgentConfig::default()
    };
    let registry = ToolRegistry::new(temp.path(), config.clone());
    fs::create_dir_all(temp.path().join("src")).expect("src dir");
    fs::write(temp.path().join("src/demo.rs"), "fn demo() {}\n").expect("demo file");
    let patch = agent_cli::domain::PatchArtifact {
        path: "src/demo.rs".to_string(),
        summary: "Add demo file".to_string(),
        diff: unified_diff("src/demo.rs", "", "fn demo() {}\n"),
        pre_hash: Some("empty".to_string()),
        post_hash: Some("demo".to_string()),
        created_at: "2026-05-17T00:00:00Z".to_string(),
    };

    let report = verify(
        "Create a demo file",
        "Created a helper",
        &[String::from("src/demo.rs")],
        &[patch],
        &config,
        &registry,
    )
    .expect("verification");

    assert!(!report.passed);
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.contains("final summary does not mention every changed file"))
    );
}

#[test]
fn verifier_fails_when_required_command_is_denied() {
    let temp = tempdir().expect("tempdir");
    fs::create_dir_all(temp.path().join("examples/demo")).expect("demo dir");
    fs::write(temp.path().join("examples/demo/hello.html"), "hello\n").expect("file");
    let config = AgentConfig {
        approval_mode: ApprovalMode::Deny,
        build_command: Some("curl https://example.com".to_string()),
        test_command: None,
        ..AgentConfig::default()
    };
    let registry = ToolRegistry::new(temp.path(), config.clone());
    let patch = agent_cli::domain::PatchArtifact {
        path: "examples/demo/hello.html".to_string(),
        summary: "Create HTML demo".to_string(),
        diff: unified_diff("examples/demo/hello.html", "", "hello\n"),
        pre_hash: Some("empty".to_string()),
        post_hash: Some("demo".to_string()),
        created_at: "2026-05-17T00:00:00Z".to_string(),
    };

    let report = verify(
        "Create an HTML demo page",
        "Created examples/demo/hello.html",
        &[String::from("examples/demo/hello.html")],
        &[patch],
        &config,
        &registry,
    )
    .expect("verification");

    assert!(!report.passed);
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.contains("build command denied by approval policy"))
    );
}

#[test]
fn verifier_passes_for_safe_commands_and_matching_summary() {
    let temp = tempdir().expect("tempdir");
    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        build_command: Some("pwd".to_string()),
        test_command: Some("pwd".to_string()),
        ..AgentConfig::default()
    };
    let registry = ToolRegistry::new(temp.path(), config.clone());
    fs::create_dir_all(temp.path().join("examples/demo")).expect("demo dir");
    fs::write(
        temp.path().join("examples/demo/hello.html"),
        "<!doctype html>\n<title>Hello</title>\n",
    )
    .expect("html file");
    let patch = agent_cli::domain::PatchArtifact {
        path: "examples/demo/hello.html".to_string(),
        summary: "Create HTML demo".to_string(),
        diff: unified_diff(
            "examples/demo/hello.html",
            "",
            "<!doctype html>\n<title>Hello</title>\n",
        ),
        pre_hash: Some("empty".to_string()),
        post_hash: Some("demo".to_string()),
        created_at: "2026-05-17T00:00:00Z".to_string(),
    };

    let report = verify(
        "Create an HTML demo page",
        "Created examples/demo/hello.html",
        &[String::from("examples/demo/hello.html")],
        &[patch],
        &config,
        &registry,
    )
    .expect("verification");

    assert!(report.passed);
    assert!(report.issues.is_empty());
}

#[test]
fn plan_session_reports_progress_messages() {
    let temp = tempdir().expect("tempdir");
    let config = AgentConfig::default();
    config.ensure_layout(temp.path()).expect("layout");
    let store = RunStore::new(config.store_path(temp.path())).expect("store");
    let memory = MemoryManager::new(config.memory_root(temp.path()));
    let provider = FakeProvider::plan_only();
    let context = minimal_context();
    let mut reporter = RecordingProgress::default();

    let (_run_id, plan) = run_plan_session(
        "Create a plan",
        None,
        &provider,
        &context,
        &store,
        &memory,
        &config,
        &mut reporter,
    )
    .expect("plan session");

    assert_eq!(plan.summary, "Fake plan");
    assert_eq!(
        reporter.events,
        vec![
            "session_started:Plan:Create a plan",
            "planning",
            "plan_ready:1",
            "completed:Fake plan",
        ]
    );
}

#[test]
fn agent_session_reports_thinking_tool_and_verification_progress() {
    let temp = tempdir().expect("tempdir");
    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        build_command: Some("pwd".to_string()),
        test_command: Some("pwd".to_string()),
        ..AgentConfig::default()
    };
    config.ensure_layout(temp.path()).expect("layout");
    let store = RunStore::new(config.store_path(temp.path())).expect("store");
    let memory = MemoryManager::new(config.memory_root(temp.path()));
    let tools = ToolRegistry::new(temp.path(), config.clone());
    let provider = FakeProvider::with_decisions(vec![
        AssistantDecision {
            rationale: "Need to create the file".to_string(),
            action: DecisionAction::ToolCall {
                tool: "apply_patch".to_string(),
                arguments: json!({
                    "path": "examples/demo/hello.html",
                    "content": "<!doctype html>\n<title>Hello</title>\n",
                    "summary": "Create demo page"
                }),
            },
        },
        AssistantDecision {
            rationale: "Work is complete".to_string(),
            action: DecisionAction::Final {
                summary: "Created examples/demo/hello.html".to_string(),
                changed_files: vec!["examples/demo/hello.html".to_string()],
                next_steps: vec![],
            },
        },
    ]);
    let context = minimal_context();
    let mut reporter = RecordingProgress::default();

    let (summary, verification) = run_agent_session(
        SessionMode::Execute,
        "Create examples/demo/hello.html",
        None,
        &provider,
        &context,
        &store,
        &memory,
        &config,
        &tools,
        &mut reporter,
    )
    .expect("agent session");

    assert_eq!(summary.summary, "Created examples/demo/hello.html");
    assert!(verification.expect("verification").passed);
    assert!(store.list_run_groups().expect("run groups").is_empty());
    assert!(reporter.events.contains(&"planning".to_string()));
    assert!(reporter.events.contains(&"plan_ready:1".to_string()));
    assert!(reporter.events.contains(&"thinking:1".to_string()));
    assert!(
        reporter
            .events
            .iter()
            .any(|event| event.starts_with("tool_call:apply_patch:"))
    );
    assert!(reporter.events.iter().any(|event| {
        event.starts_with("tool_result:apply_patch:updated examples/demo/hello.html")
    }));
    assert!(reporter.events.contains(&"verifying".to_string()));
    assert!(
        reporter
            .events
            .contains(&"completed:Created examples/demo/hello.html".to_string())
    );
}

#[test]
fn resumed_chat_run_continues_existing_run_id() {
    let temp = tempdir().expect("tempdir");
    let config = AgentConfig::default();
    config.ensure_layout(temp.path()).expect("layout");
    let store = RunStore::new(config.store_path(temp.path())).expect("store");
    let memory = MemoryManager::new(config.memory_root(temp.path()));
    let tools = ToolRegistry::new(temp.path(), config.clone());
    let context = minimal_context();
    let run = RunRecord {
        run_id: "resume-chat".to_string(),
        mode: SessionMode::Chat,
        task: "Inspect the repo".to_string(),
        model: config.model.clone(),
        started_at: "2026-05-17T00:00:00Z".to_string(),
    };
    let plan = ExecutionPlan {
        summary: "Inspect the repo".to_string(),
        steps: vec![PlanStep {
            id: 1,
            title: "Read README".to_string(),
            action: "Inspect README.md".to_string(),
            expected_result: "Understand repo".to_string(),
        }],
        risks: vec![],
        assumptions: vec![],
        success_criteria: vec!["Repo understood".to_string()],
    };
    store.start_run(&run).expect("start");
    memory
        .initialize_run(&run.run_id, &run.task)
        .expect("initialize memory");
    store.save_plan(&run.run_id, &plan).expect("save plan");
    store
        .append_transcript_entry(
            &run.run_id,
            &TranscriptEntry {
                role: "plan".to_string(),
                content: serde_json::to_string_pretty(&plan).expect("plan json"),
                kind: Some("plan".to_string()),
                created_at: Some("2026-05-17T00:00:01Z".to_string()),
            },
        )
        .expect("append plan transcript");
    store
        .append_tool_call(
            &run.run_id,
            1,
            &ToolCallRecord {
                tool: "read_file".to_string(),
                arguments_json: "{\"path\":\"README.md\"}".to_string(),
                approved: true,
                output: "README contents".to_string(),
                command_outcome: None,
                created_at: "2026-05-17T00:00:02Z".to_string(),
            },
        )
        .expect("append tool");
    store
        .append_transcript_entry(
            &run.run_id,
            &TranscriptEntry {
                role: "tool_result".to_string(),
                content: "tool=read_file\nrationale=inspect\nargs={\"path\":\"README.md\"}\noutput=README contents".to_string(),
                kind: Some("tool_result".to_string()),
                created_at: Some("2026-05-17T00:00:02Z".to_string()),
            },
        )
        .expect("append tool transcript");
    store
        .update_run_status(&run.run_id, RunStatus::Paused, None)
        .expect("pause");

    let provider = FakeProvider::with_decisions(vec![AssistantDecision {
        rationale: "Enough context is available".to_string(),
        action: DecisionAction::Final {
            summary: "Inspected the repo.".to_string(),
            changed_files: vec![],
            next_steps: vec!["Continue with implementation if needed.".to_string()],
        },
    }]);

    let (summary, verification) = run_agent_session(
        SessionMode::Chat,
        "",
        Some(&run.run_id),
        &provider,
        &context,
        &store,
        &memory,
        &config,
        &tools,
        &mut RecordingProgress::default(),
    )
    .expect("resume run");

    assert_eq!(summary.run_id, run.run_id);
    assert_eq!(summary.summary, "Inspected the repo.");
    assert!(verification.is_none());
    let inspection = store
        .get_run_inspection(&run.run_id)
        .expect("inspection")
        .expect("stored run");
    assert_eq!(inspection.run.status, RunStatus::Completed);
    assert_eq!(inspection.transcript_entries, 3);
}

#[test]
fn execute_session_falls_back_when_provider_is_unavailable() {
    let temp = tempdir().expect("tempdir");
    fs::write(
        temp.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(temp.path().join("README.md"), "# Demo\n").expect("write README");
    fs::create_dir_all(temp.path().join("examples")).expect("examples dir");
    fs::write(
        temp.path().join("examples/for_loop.py"),
        "for number in range(1, 6):\n    print(number)\n",
    )
    .expect("write reference example");

    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        build_command: None,
        test_command: None,
        ..AgentConfig::default()
    };
    let store = RunStore::new(temp.path().join("runs.sqlite")).expect("store");
    let memory = MemoryManager::new(temp.path().join("memory"));
    let tools = ToolRegistry::new(temp.path(), config.clone());
    let context = PromptContext {
        repo_snapshot: repo_snapshot(temp.path()).expect("snapshot"),
        agent_instructions: None,
        config_summary: config.summary(temp.path()),
        tool_summary: tools.summary(true),
        extensions_summary: String::new(),
    };
    let provider = FailingProvider;
    let mut reporter = RecordingProgress::default();

    let (summary, verification) = run_agent_session(
        SessionMode::Execute,
        "Create a rust file with a for loop and sync. I want full detailed comment too",
        None,
        &provider,
        &context,
        &store,
        &memory,
        &config,
        &tools,
        &mut reporter,
    )
    .expect("fallback execute");

    let example_path = temp.path().join("examples/for_loop_sync.rs");
    assert!(!example_path.exists());
    assert!(summary.summary.contains("did not change files"));
    assert!(!summary.verification_passed);
    let verification = verification.expect("verification");
    assert!(
        verification
            .issues
            .iter()
            .any(|issue| issue.contains("task appeared to require edits"))
    );
}

#[test]
fn execute_session_can_opt_into_degraded_mutation_mode() {
    let temp = tempdir().expect("tempdir");
    fs::write(
        temp.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(temp.path().join("README.md"), "# Demo\n").expect("write README");
    fs::create_dir_all(temp.path().join("examples")).expect("examples dir");
    fs::write(
        temp.path().join("examples/for_loop.py"),
        "for number in range(1, 6):\n    print(number)\n",
    )
    .expect("write reference example");

    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        build_command: None,
        test_command: None,
        degraded_mutation_mode: true,
        ..AgentConfig::default()
    };
    let store = RunStore::new(temp.path().join("runs.sqlite")).expect("store");
    let memory = MemoryManager::new(temp.path().join("memory"));
    let tools = ToolRegistry::new(temp.path(), config.clone());
    let context = PromptContext {
        repo_snapshot: repo_snapshot(temp.path()).expect("snapshot"),
        agent_instructions: None,
        config_summary: config.summary(temp.path()),
        tool_summary: tools.summary(true),
        extensions_summary: String::new(),
    };
    let provider = FailingProvider;
    let mut reporter = RecordingProgress::default();

    let (summary, verification) = run_agent_session(
        SessionMode::Execute,
        "Create a rust file with a for loop and sync. I want full detailed comment too",
        None,
        &provider,
        &context,
        &store,
        &memory,
        &config,
        &tools,
        &mut reporter,
    )
    .expect("fallback execute");

    let example_path = temp.path().join("examples/for_loop_sync.rs");
    assert!(example_path.exists());
    let content = fs::read_to_string(&example_path).expect("read example");
    assert!(content.contains("Arc<Mutex"));
    assert!(content.contains("for worker_id in 0..5"));
    assert!(summary.summary.contains("examples/for_loop_sync.rs"));
    assert!(summary.verification_passed);
    assert_eq!(verification.expect("verification").issues.len(), 0);
}

#[test]
fn prompt_context_includes_compacted_run_memory() {
    let temp = tempdir().expect("tempdir");
    let config = AgentConfig::default();
    config.ensure_layout(temp.path()).expect("layout");
    let memory = MemoryManager::new(config.memory_root(temp.path()));
    memory
        .initialize_run("run-1", "Remember this")
        .expect("init");
    memory
        .append_note("run-1", "Finding", "Important compacted fact")
        .expect("note");
    memory.compact_context(2000).expect("compact");
    let snapshot = agent_cli::extensibility::load_snapshot(temp.path()).expect("snapshot");
    let tools = ToolRegistry::new(temp.path(), config.clone());

    let context =
        agent_cli::runtime::build_prompt_context(temp.path(), &config, &snapshot, &tools, false)
            .expect("context");

    let instructions = context.agent_instructions.expect("instructions");
    assert!(instructions.contains("Compacted"));
    assert!(instructions.contains("Important compacted fact"));
}

#[test]
fn prompt_context_includes_enabled_skill_content() {
    let temp = tempdir().expect("tempdir");
    let config = AgentConfig::default();
    config.ensure_layout(temp.path()).expect("layout");
    agent_cli::extensibility::save_entry(
        temp.path(),
        "skills",
        &agent_cli::extensibility::RegistryEntry {
            name: "repo-style".to_string(),
            description: "Style guidance".to_string(),
            content: Some("Prefer narrow patches.".to_string()),
            command: None,
            path: None,
            runtime: agent_cli::extensibility::RuntimeMetadata::default(),
        },
    )
    .expect("save skill");
    let snapshot = agent_cli::extensibility::load_snapshot(temp.path()).expect("snapshot");
    let tools = ToolRegistry::new(temp.path(), config.clone());
    let context =
        agent_cli::runtime::build_prompt_context(temp.path(), &config, &snapshot, &tools, false)
            .expect("context");

    let instructions = context.agent_instructions.expect("instructions");
    assert!(instructions.contains("Loaded Skills"));
    assert!(instructions.contains("Prefer narrow patches."));
}

#[test]
fn runtime_registered_tool_can_be_invoked_and_audited() {
    let temp = tempdir().expect("tempdir");
    agent_cli::extensibility::save_entry(
        temp.path(),
        "tools",
        &agent_cli::extensibility::RegistryEntry {
            name: "echo-json".to_string(),
            description: "Echo extension input".to_string(),
            content: None,
            command: Some(
                "python3 -c \"import os; print(os.environ['AGENT_EXTENSION_INPUT'])\"".to_string(),
            ),
            path: None,
            runtime: agent_cli::extensibility::RuntimeMetadata {
                enabled: true,
                args_schema: Some(json!({"required":["message"]})),
                healthcheck_command: None,
                timeout_seconds: None,
            },
        },
    )
    .expect("save tool");
    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        ..AgentConfig::default()
    };
    let store = RunStore::new(temp.path().join("runs.sqlite")).expect("store");
    let memory = MemoryManager::new(temp.path().join("memory"));
    let tools = ToolRegistry::new(temp.path(), config.clone());
    let provider = FakeProvider::with_decisions(vec![
        AssistantDecision {
            rationale: "Use extension".to_string(),
            action: DecisionAction::ToolCall {
                tool: "tool::echo-json".to_string(),
                arguments: json!({"message":"hello"}),
            },
        },
        AssistantDecision {
            rationale: "Complete".to_string(),
            action: DecisionAction::Final {
                summary: "No files changed; extension call completed".to_string(),
                changed_files: vec![],
                next_steps: vec![],
            },
        },
        AssistantDecision {
            rationale: "Complete after verification feedback".to_string(),
            action: DecisionAction::Final {
                summary: "No files changed; extension call completed".to_string(),
                changed_files: vec![],
                next_steps: vec![],
            },
        },
    ]);
    let context = PromptContext {
        repo_snapshot: repo_snapshot(temp.path()).expect("snapshot"),
        agent_instructions: None,
        config_summary: config.summary(temp.path()),
        tool_summary: tools.summary(true),
        extensions_summary: agent_cli::extensibility::load_snapshot(temp.path())
            .expect("snapshot")
            .summary(),
    };

    let (summary, _) = run_agent_session(
        SessionMode::Execute,
        "Call the extension tool",
        None,
        &provider,
        &context,
        &store,
        &memory,
        &config,
        &tools,
        &mut RecordingProgress::default(),
    )
    .expect("run session");

    assert!(summary.summary.contains("extension"));
    let db = rusqlite::Connection::open(temp.path().join("runs.sqlite")).expect("db");
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM extension_invocations", [], |row| {
            row.get(0)
        })
        .expect("count");
    assert_eq!(count, 1);
}

#[test]
fn runtime_registered_mcp_healthcheck_failure_is_clear() {
    let temp = tempdir().expect("tempdir");
    agent_cli::extensibility::save_entry(
        temp.path(),
        "mcp",
        &agent_cli::extensibility::RegistryEntry {
            name: "broken-mcp".to_string(),
            description: "Broken MCP".to_string(),
            content: None,
            command: Some("python3 -c \"print('mcp run')\"".to_string()),
            path: None,
            runtime: agent_cli::extensibility::RuntimeMetadata {
                enabled: true,
                args_schema: None,
                healthcheck_command: Some("python3 -c \"import sys; sys.exit(2)\"".to_string()),
                timeout_seconds: None,
            },
        },
    )
    .expect("save mcp");
    let registry = ToolRegistry::new(
        temp.path(),
        AgentConfig {
            approval_mode: ApprovalMode::Auto,
            ..AgentConfig::default()
        },
    );
    let error = registry
        .execute("mcp::broken-mcp", &json!({}), true)
        .expect_err("healthcheck should fail");
    assert!(error.to_string().contains("health check failed"));
}

struct FakeProvider {
    plan: ExecutionPlan,
    decisions: RefCell<Vec<AssistantDecision>>,
    cursor: Cell<usize>,
}

impl FakeProvider {
    fn plan_only() -> Self {
        Self::with_decisions(Vec::new())
    }

    fn with_decisions(decisions: Vec<AssistantDecision>) -> Self {
        Self {
            plan: ExecutionPlan {
                summary: "Fake plan".to_string(),
                steps: vec![PlanStep {
                    id: 1,
                    title: "Inspect".to_string(),
                    action: "Do the work".to_string(),
                    expected_result: "Task completed".to_string(),
                }],
                risks: vec![],
                assumptions: vec![],
                success_criteria: vec!["Task completed".to_string()],
            },
            decisions: RefCell::new(decisions),
            cursor: Cell::new(0),
        }
    }
}

impl ProviderAdapter for FakeProvider {
    fn plan(&self, _task: &str, _context: &PromptContext) -> Result<ExecutionPlan> {
        Ok(self.plan.clone())
    }

    fn next_decision(
        &self,
        _mode: SessionMode,
        _task: &str,
        _plan: &ExecutionPlan,
        _context: &PromptContext,
        _transcript: &[TranscriptEntry],
        _allow_mutation: bool,
    ) -> Result<AssistantDecision> {
        let idx = self.cursor.get();
        let decisions = self.decisions.borrow();
        let decision = decisions.get(idx).expect("decision").clone();
        self.cursor.set(idx + 1);
        Ok(decision)
    }

    fn summarize(&self, prompt: &str) -> Result<String> {
        Ok(prompt.to_string())
    }
}

struct FailingProvider;

impl ProviderAdapter for FailingProvider {
    fn plan(&self, _task: &str, _context: &PromptContext) -> Result<ExecutionPlan> {
        anyhow::bail!("failed to call OpenAI Responses API")
    }

    fn next_decision(
        &self,
        _mode: SessionMode,
        _task: &str,
        _plan: &ExecutionPlan,
        _context: &PromptContext,
        _transcript: &[TranscriptEntry],
        _allow_mutation: bool,
    ) -> Result<AssistantDecision> {
        anyhow::bail!("failed to call OpenAI Responses API")
    }

    fn summarize(&self, _prompt: &str) -> Result<String> {
        anyhow::bail!("failed to call OpenAI Responses API")
    }
}

#[derive(Default)]
struct RecordingProgress {
    events: Vec<String>,
}

impl ProgressReporter for RecordingProgress {
    fn session_started(&mut self, mode: &SessionMode, task: &str) {
        self.events.push(format!("session_started:{mode:?}:{task}"));
    }

    fn planning(&mut self) {
        self.events.push("planning".to_string());
    }

    fn plan_ready(&mut self, plan: &ExecutionPlan) {
        self.events.push(format!("plan_ready:{}", plan.steps.len()));
    }

    fn thinking(&mut self, turn: usize) {
        self.events.push(format!("thinking:{turn}"));
    }

    fn tool_call(&mut self, tool: &str, arguments_json: &str) {
        self.events
            .push(format!("tool_call:{tool}:{arguments_json}"));
    }

    fn tool_result(&mut self, tool: &str, summary: &str) {
        self.events.push(format!("tool_result:{tool}:{summary}"));
    }

    fn verifying(&mut self) {
        self.events.push("verifying".to_string());
    }

    fn repair_loop(&mut self, issues: &[String]) {
        self.events.push(format!("repair:{}", issues.join("|")));
    }

    fn completed(&mut self, summary: &str) {
        self.events.push(format!("completed:{summary}"));
    }
}

fn minimal_context() -> PromptContext {
    PromptContext {
        repo_snapshot: String::new(),
        agent_instructions: None,
        config_summary: String::new(),
        tool_summary: String::new(),
        extensions_summary: String::new(),
    }
}

#[test]
fn store_tracks_grouped_runs_workers_and_review_items() {
    let temp = tempdir().expect("tempdir");
    let store = RunStore::new(temp.path().join("runs.sqlite")).expect("store");
    let group = RunGroupSummary {
        group_run_id: "group-1".to_string(),
        mode: SessionMode::Execute,
        task: "Create demo".to_string(),
        model: "gpt-5.4".to_string(),
        status: "review_pending".to_string(),
        summary: "pending review".to_string(),
        started_at: "2026-05-17T00:00:00Z".to_string(),
        finished_at: Some("2026-05-17T00:01:00Z".to_string()),
        worker_count: 1,
        pending_review_count: 1,
        integration_workspace: Some("/tmp/integration".to_string()),
    };
    store.create_run_group(&group).expect("group");

    let worker = WorkerSession {
        group_run_id: group.group_run_id.clone(),
        worker_run_id: "worker-run-1".to_string(),
        worker_id: "worker-1".to_string(),
        task: WorkerTask {
            worker_id: "worker-1".to_string(),
            title: "Create demo".to_string(),
            task: "Create demo".to_string(),
            plan_step_ids: vec![1],
            allow_mutation: true,
        },
        status: WorkerStatus::ReviewPending,
        environment: agent_cli::domain::ExecutionEnvironment {
            workspace_path: "/tmp/worker".to_string(),
            integration_workspace_path: Some("/tmp/integration".to_string()),
            branch: None,
            isolation_kind: "copied_workspace".to_string(),
            degraded: true,
        },
        started_at: "2026-05-17T00:00:00Z".to_string(),
        finished_at: Some("2026-05-17T00:01:00Z".to_string()),
        summary: Some("Created demo".to_string()),
        changed_files: vec!["examples/demo/hello.html".to_string()],
        verification_passed: Some(true),
        review_item_id: Some("review-1".to_string()),
    };
    store.save_worker_session(&worker).expect("worker");

    let review = ReviewItem {
        review_item_id: "review-1".to_string(),
        parent_review_item_id: None,
        group_run_id: group.group_run_id.clone(),
        worker_run_id: worker.worker_run_id.clone(),
        worker_id: worker.worker_id.clone(),
        title: worker.task.title.clone(),
        status: ReviewStatus::Pending,
        revision: 1,
        summary: "Created demo".to_string(),
        changed_files: worker.changed_files.clone(),
        verification_passed: true,
        artifact: WorkerArtifact {
            worker_run_id: worker.worker_run_id.clone(),
            worker_id: worker.worker_id.clone(),
            revision: 1,
            patch_summary: "Created demo".to_string(),
            changed_files: worker.changed_files.clone(),
            verification: VerificationReport {
                passed: true,
                checks: vec![],
                issues: vec![],
            },
            evidence: vec!["examples/demo/hello.html: Create demo".to_string()],
            patch_paths: worker.changed_files.clone(),
            created_at: "2026-05-17T00:01:00Z".to_string(),
        },
        reviewer_comment: None,
        merge_decision: MergeDecision::Pending,
        worker_base_revision: None,
        integration_revision_at_review: None,
        stale_conflict_status: None,
        created_at: "2026-05-17T00:01:00Z".to_string(),
        updated_at: "2026-05-17T00:01:00Z".to_string(),
    };
    store.create_review_item(&review).expect("review");

    let latest_group = store.latest_run_group().expect("latest").expect("group");
    assert_eq!(latest_group.group_run_id, "group-1");
    assert_eq!(
        store
            .list_worker_sessions("group-1")
            .expect("workers")
            .len(),
        1
    );
    assert_eq!(
        store
            .list_review_items(Some("group-1"), true)
            .expect("review items")
            .len(),
        1
    );
}

#[test]
fn supervisor_exec_creates_grouped_run_and_pending_review_item() {
    let temp = tempdir().expect("tempdir");
    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        build_command: Some("pwd".to_string()),
        test_command: Some("pwd".to_string()),
        ..AgentConfig::default()
    };
    config.ensure_layout(temp.path()).expect("layout");
    let store = RunStore::new(config.store_path(temp.path())).expect("store");
    let memory = MemoryManager::new(config.memory_root(temp.path()));
    let supervisor = SupervisorRuntime::new(temp.path(), config.clone(), store.clone(), memory);
    let provider = FakeProvider::with_decisions(vec![
        AssistantDecision {
            rationale: "Need to create the file".to_string(),
            action: DecisionAction::ToolCall {
                tool: "apply_patch".to_string(),
                arguments: json!({
                    "path": "examples/demo/hello.html",
                    "content": "<!doctype html>\n<title>Hello</title>\n",
                    "summary": "Create demo page"
                }),
            },
        },
        AssistantDecision {
            rationale: "Work is complete".to_string(),
            action: DecisionAction::Final {
                summary: "Created examples/demo/hello.html".to_string(),
                changed_files: vec!["examples/demo/hello.html".to_string()],
                next_steps: vec![],
            },
        },
    ]);
    let tools = ToolRegistry::new(temp.path(), config.clone());
    let snapshot = agent_cli::extensibility::load_snapshot(temp.path()).expect("snapshot");
    let context =
        agent_cli::runtime::build_prompt_context(temp.path(), &config, &snapshot, &tools, true)
            .expect("context");
    let mut reporter = RecordingProgress::default();

    let output = supervisor
        .execute(
            "Create examples/demo/hello.html",
            &provider,
            &context,
            &mut reporter,
        )
        .expect("execute");

    assert_eq!(output.group.worker_count, 1);
    assert_eq!(output.workers.len(), 1);
    assert_eq!(output.group.pending_review_count, 1);
    assert_eq!(
        store
            .list_review_items(Some(&output.group.group_run_id), true)
            .expect("review items")
            .len(),
        1
    );
    assert!(reporter.events.contains(&"planning".to_string()));
}

#[test]
fn review_queue_approve_merges_into_integration_workspace() {
    let temp = tempdir().expect("tempdir");
    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        build_command: Some("pwd".to_string()),
        test_command: Some("pwd".to_string()),
        ..AgentConfig::default()
    };
    config.ensure_layout(temp.path()).expect("layout");
    let store = RunStore::new(config.store_path(temp.path())).expect("store");
    let memory = MemoryManager::new(config.memory_root(temp.path()));
    let supervisor = SupervisorRuntime::new(temp.path(), config.clone(), store.clone(), memory);
    let queue = ReviewQueue::with_cleanup(store.clone(), WorkspaceManager::new(temp.path()), false);
    let provider = FakeProvider::with_decisions(vec![
        AssistantDecision {
            rationale: "Need to create the file".to_string(),
            action: DecisionAction::ToolCall {
                tool: "apply_patch".to_string(),
                arguments: json!({
                    "path": "examples/demo/hello.html",
                    "content": "<!doctype html>\n<title>Hello</title>\n",
                    "summary": "Create demo page"
                }),
            },
        },
        AssistantDecision {
            rationale: "Work is complete".to_string(),
            action: DecisionAction::Final {
                summary: "Created examples/demo/hello.html".to_string(),
                changed_files: vec!["examples/demo/hello.html".to_string()],
                next_steps: vec![],
            },
        },
    ]);
    let tools = ToolRegistry::new(temp.path(), config.clone());
    let snapshot = agent_cli::extensibility::load_snapshot(temp.path()).expect("snapshot");
    let context =
        agent_cli::runtime::build_prompt_context(temp.path(), &config, &snapshot, &tools, true)
            .expect("context");

    let output = supervisor
        .execute(
            "Create examples/demo/hello.html",
            &provider,
            &context,
            &mut RecordingProgress::default(),
        )
        .expect("execute");
    let review_item_id = output.workers[0].review_item.review_item_id.clone();

    let approved = queue.approve(&review_item_id).expect("approve");
    let integration_workspace = output
        .group
        .integration_workspace
        .clone()
        .expect("integration workspace");
    let merged = fs::read_to_string(
        std::path::Path::new(&integration_workspace).join("examples/demo/hello.html"),
    )
    .expect("merged file");

    assert_eq!(approved.status, ReviewStatus::Merged);
    assert!(merged.contains("<title>Hello</title>"));
    let group = store
        .get_run_group(&output.group.group_run_id)
        .expect("group")
        .expect("group exists");
    assert_eq!(group.pending_review_count, 0);
}

#[test]
fn review_queue_cleans_up_workspace_after_last_decision_when_enabled() {
    let temp = tempdir().expect("tempdir");
    let config = AgentConfig {
        approval_mode: ApprovalMode::Auto,
        build_command: Some("pwd".to_string()),
        test_command: Some("pwd".to_string()),
        ..AgentConfig::default()
    };
    config.ensure_layout(temp.path()).expect("layout");
    let store = RunStore::new(config.store_path(temp.path())).expect("store");
    let memory = MemoryManager::new(config.memory_root(temp.path()));
    let supervisor = SupervisorRuntime::new(temp.path(), config.clone(), store.clone(), memory);
    let queue = ReviewQueue::with_cleanup(store.clone(), WorkspaceManager::new(temp.path()), true);
    let provider = FakeProvider::with_decisions(vec![
        AssistantDecision {
            rationale: "Need to create the file".to_string(),
            action: DecisionAction::ToolCall {
                tool: "apply_patch".to_string(),
                arguments: json!({
                    "path": "examples/demo/hello.html",
                    "content": "<!doctype html>\n<title>Hello</title>\n",
                    "summary": "Create demo page"
                }),
            },
        },
        AssistantDecision {
            rationale: "Work is complete".to_string(),
            action: DecisionAction::Final {
                summary: "Created examples/demo/hello.html".to_string(),
                changed_files: vec!["examples/demo/hello.html".to_string()],
                next_steps: vec![],
            },
        },
    ]);
    let tools = ToolRegistry::new(temp.path(), config.clone());
    let snapshot = agent_cli::extensibility::load_snapshot(temp.path()).expect("snapshot");
    let context =
        agent_cli::runtime::build_prompt_context(temp.path(), &config, &snapshot, &tools, true)
            .expect("context");

    let output = supervisor
        .execute(
            "Create examples/demo/hello.html",
            &provider,
            &context,
            &mut RecordingProgress::default(),
        )
        .expect("execute");
    let review_item_id = output.workers[0].review_item.review_item_id.clone();
    queue.approve(&review_item_id).expect("approve");

    let integration_workspace = output
        .group
        .integration_workspace
        .clone()
        .expect("integration workspace");
    assert!(!std::path::Path::new(&integration_workspace).exists());
}
