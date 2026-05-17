use clap::Parser;

use agent_cli::cli::Cli;
use agent_cli::runtime::run_cli;

fn main() {
    dotenvy::dotenv().ok();
    if std::env::var_os("OPENAI_API_KEY").is_none() {
        if let Some(value) = std::env::var_os("openai_OPENAI_API_KEY") {
            // Safety: this process updates its environment once during startup, before spawning
            // any threads or handing control to the rest of the runtime.
            unsafe {
                std::env::set_var("OPENAI_API_KEY", value);
            }
        }
    }
    let cli = Cli::parse();
    if let Err(error) = run_cli(cli) {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}
