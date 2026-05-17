use std::process::Command;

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

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("OpenAI API key not found"));
    assert!(
        stderr.contains("failed to call OpenAI Responses API")
            || stderr.contains("OpenAI API error")
    );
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

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("OpenAI API key not found"));
    assert!(
        stderr.contains("failed to call OpenAI Responses API")
            || stderr.contains("OpenAI API error")
    );
}
