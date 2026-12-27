use clap::{Parser, Subcommand};
use mtga_tools::daemon;
use mtga_tools::tui;

#[derive(Parser)]
#[command(name = "mtga-tools", about = "MTGA collection deck matcher TUI")]
struct Cli {
    #[arg(long, default_value = "mtga.db")]
    db: String,

    #[arg(long, help = "Path to an MTGA collection JSON file")]
    collection: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the background scan daemon (started automatically by the TUI)
    Daemon,
    /// Stop the background scan daemon
    KillServer,
}

fn main() {
    let cli = Cli::parse();

    match cli.command {
        Some(Command::Daemon) => {
            if let Err(e) = daemon::run_daemon() {
                eprintln!("Daemon error: {e}");
                std::process::exit(1);
            }
        }
        Some(Command::KillServer) => match daemon::kill_daemon() {
            Ok(message) => println!("{message}"),
            Err(e) => {
                eprintln!("Failed to stop daemon: {e}");
                std::process::exit(1);
            }
        },
        None => {
            if let Err(e) = tui::run(cli.db, cli.collection) {
                eprintln!("Error: {e}");
                std::process::exit(1);
            }
        }
    }
}
