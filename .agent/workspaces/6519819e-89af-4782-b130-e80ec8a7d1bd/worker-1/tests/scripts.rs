use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn script_path(name: &str) -> PathBuf {
    repo_root().join("scripts").join(name)
}

#[test]
fn live_demo_script_fails_cleanly_without_key() {
    let temp = tempfile::tempdir().expect("tempdir");
    let output = Command::new("bash")
        .arg(script_path("run_live_demo.sh"))
        .arg("html")
        .current_dir(temp.path())
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run live demo script");

    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("OPENAI_API_KEY is not set."));
}

#[test]
fn inspect_latest_run_script_runs_without_sqlite_cli() {
    let output = Command::new("bash")
        .arg(script_path("inspect_latest_run.sh"))
        .current_dir(repo_root())
        .output()
        .expect("run inspect script");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Latest SQLite runs:"));
}

#[test]
fn validate_live_demo_script_fails_cleanly_without_run() {
    let temp = tempfile::tempdir().expect("tempdir");
    let output = Command::new("bash")
        .arg(script_path("validate_live_demo.sh"))
        .arg("html")
        .current_dir(temp.path())
        .output()
        .expect("run validate script");

    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("No runs recorded. Execute a live demo first.")
            || stdout.contains("Run store is missing. Execute a live demo first.")
            || stdout.contains("Live demo validation failed:")
    );
}

#[test]
fn complete_live_demo_script_fails_cleanly_without_key() {
    let temp = tempfile::tempdir().expect("tempdir");
    let output = Command::new("bash")
        .arg(script_path("complete_live_demo.sh"))
        .arg("html")
        .current_dir(temp.path())
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run complete demo script");

    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("OPENAI_API_KEY is not set."));
}
