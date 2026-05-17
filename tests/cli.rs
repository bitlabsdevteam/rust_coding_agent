use std::process::Command;

use agent_cli::config::AgentConfig;
use agent_cli::domain::{RunRecord, SessionMode, TranscriptEntry};
use agent_cli::store::RunStore;

fn agent_binary() -> String {
    option_env!("CARGO_BIN_EXE_agent_cli")
        .expect("CARGO_BIN_EXE_agent_cli should be set by cargo test")
        .to_string()
}

#[test]
fn review_command_runs_without_prior_history() {
    let temp = tempfile::tempdir().expect("tempdir");
    let output = Command::new(agent_binary())
        .arg("review")
        .current_dir(temp.path())
        .output()
        .expect("run review");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("No prior grouped runs recorded."));
}

#[test]
fn plan_command_requires_openai_api_key() {
    let temp = tempfile::tempdir().expect("tempdir");
    let output = Command::new(agent_binary())
        .arg("plan")
        .arg("Create a single HTML page")
        .current_dir(temp.path())
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run plan");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("OpenAI API key not found"));
}

#[test]
fn plan_command_reads_api_key_from_dotenv_file() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        temp.path().join(".env"),
        "OPENAI_API_KEY=fake_key_for_dotenv_test\n",
    )
    .expect("write .env");

    let output = Command::new(agent_binary())
        .arg("plan")
        .arg("Create a single HTML page")
        .current_dir(temp.path())
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run plan");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("run_id:"));
    assert!(stdout.contains("\"summary\""));
}

#[test]
fn plan_command_reads_api_key_from_prefixed_dotenv_file() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        temp.path().join(".env"),
        "openai_OPENAI_API_KEY=fake_key_for_prefixed_dotenv_test\n",
    )
    .expect("write .env");

    let output = Command::new(agent_binary())
        .arg("plan")
        .arg("Create a single HTML page")
        .current_dir(temp.path())
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run plan");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("run_id:"));
    assert!(stdout.contains("\"summary\""));
}

#[test]
fn exec_multi_worker_requires_config_opt_in() {
    let temp = tempfile::tempdir().expect("tempdir");

    let output = Command::new(agent_binary())
        .arg("exec")
        .arg("--multi-worker")
        .arg("Create a single HTML page")
        .current_dir(temp.path())
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run exec");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("multi-worker review is disabled"));
}

#[test]
fn compact_command_runs_without_api_key() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(temp.path().join(".agent/runs/demo")).expect("memory dir");
    std::fs::write(
        temp.path().join(".agent/runs/demo/working-memory.md"),
        "# Working Memory\n\n## Task\n\nRemember only the useful details.\n",
    )
    .expect("write memory");

    let output = Command::new(agent_binary())
        .arg("compact")
        .arg("--max-chars")
        .arg("1200")
        .current_dir(temp.path())
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run compact");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("compact_path:"));
    assert!(temp.path().join(".agent/runs/compact.md").exists());
}

#[test]
fn chat_slash_compact_runs_without_api_key() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(temp.path().join(".agent/runs/demo")).expect("memory dir");
    std::fs::write(
        temp.path().join(".agent/runs/demo/working-memory.md"),
        "# Working Memory\n\n## Task\n\nCompact via slash command.\n",
    )
    .expect("write memory");

    let output = Command::new(agent_binary())
        .arg("chat")
        .arg("/compact")
        .current_dir(temp.path())
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run slash compact");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("compact_path:"));
    assert!(temp.path().join(".agent/runs/compact.md").exists());
}

#[test]
fn chat_resume_rejects_exec_run_id_with_clear_error() {
    let temp = tempfile::tempdir().expect("tempdir");
    let config = AgentConfig::default();
    config.ensure_layout(temp.path()).expect("layout");
    let store = RunStore::new(config.store_path(temp.path())).expect("store");
    let run = RunRecord {
        run_id: "exec-run".to_string(),
        mode: SessionMode::Execute,
        task: "Mutate files".to_string(),
        model: config.model.clone(),
        started_at: "2026-05-17T00:00:00Z".to_string(),
    };
    store.start_run(&run).expect("start");
    store
        .append_transcript_entry(
            &run.run_id,
            &TranscriptEntry {
                role: "plan".to_string(),
                content: "{}".to_string(),
                kind: Some("plan".to_string()),
                created_at: Some("2026-05-17T00:00:01Z".to_string()),
            },
        )
        .expect("transcript");

    let output = Command::new(agent_binary())
        .arg("chat")
        .arg("--resume")
        .arg(&run.run_id)
        .current_dir(temp.path())
        .env("OPENAI_API_KEY", "fake_key_for_resume_validation")
        .output()
        .expect("run chat resume");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot resume run `exec-run` with `chat`"));
}

#[test]
fn runs_show_reports_resumable_state() {
    let temp = tempfile::tempdir().expect("tempdir");
    let config = AgentConfig::default();
    config.ensure_layout(temp.path()).expect("layout");
    let store = RunStore::new(config.store_path(temp.path())).expect("store");
    let run = RunRecord {
        run_id: "run-show".to_string(),
        mode: SessionMode::Chat,
        task: "Inspect files".to_string(),
        model: config.model.clone(),
        started_at: "2026-05-17T00:00:00Z".to_string(),
    };
    store.start_run(&run).expect("start");
    store
        .append_transcript_entry(
            &run.run_id,
            &TranscriptEntry {
                role: "plan".to_string(),
                content: "{}".to_string(),
                kind: Some("plan".to_string()),
                created_at: Some("2026-05-17T00:00:01Z".to_string()),
            },
        )
        .expect("transcript");

    let output = Command::new(agent_binary())
        .arg("runs")
        .arg("--show")
        .arg(&run.run_id)
        .current_dir(temp.path())
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run runs show");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("run_id: run-show"));
    assert!(stdout.contains("mode: chat"));
    assert!(stdout.contains("resumable: true"));
    assert!(stdout.contains("transcript_complete: true"));
}
