use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use armourer::config::Config;
use armourer::error::Error;

#[derive(Parser)]
#[command(
    name = "arm",
    version,
    about = "armourer — the kit room for a CS:GO 128-tick server",
    long_about = "Players request maps and plugins; admins check the server and start or stop it."
)]
struct Cli {
    /// Path to armourer's config file
    #[arg(
        short,
        long,
        global = true,
        default_value = "/etc/armourer/armourer.toml",
        env = "ARM_CONFIG"
    )]
    config: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the web server (this is what systemd runs)
    Serve,
    /// Print the same status the dashboard shows
    Status {
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Print a one-time invite code for a new player
    Invite {
        /// How many days the code stays valid
        #[arg(long)]
        days: Option<u32>,
    },
    /// Manage accounts
    User {
        #[command(subcommand)]
        action: UserAction,
    },
    /// Apply the staged queue of approved changes
    Apply {
        /// Show what would happen and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Make a backup now
    Backup {
        /// Label to remember it by
        #[arg(long)]
        label: Option<String>,
    },
    /// Check the install: config, sudo, journal, rcon, SELinux, the proxy path
    Doctor,
    /// Apply pending database migrations
    Migrate,
}

#[derive(Subcommand)]
enum UserAction {
    /// Create an account (start here: the first admin must be made on the command line)
    Add {
        name: String,
        /// Make the new account an admin
        #[arg(long)]
        admin: bool,
    },
    /// Set someone's password, prompting twice
    Passwd { name: String },
    /// List accounts
    List,
}

fn main() -> ExitCode {
    init_logging();
    let cli = Cli::parse();
    match dispatch(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("arm: {err}");
            if let Error::Permission(msg) = &err {
                eprintln!("     hint: {msg}");
            }
            ExitCode::FAILURE
        }
    }
}

fn dispatch(cli: &Cli) -> armourer::error::Result<()> {
    // These commands do not need a config file, so they work on a fresh box.
    match &cli.command {
        Command::Doctor => return not_built("doctor"),
        Command::Migrate => return not_built("migrate"),
        _ => {}
    }

    let config = Config::load(&cli.config)?;
    for warning in &config.warnings {
        tracing::warn!("{warning}");
    }

    match &cli.command {
        Command::Serve => not_built("serve"),
        Command::Status { json } => status(*json, &config),
        Command::Invite { .. } => not_built("invite"),
        Command::User { .. } => not_built("user"),
        Command::Apply { .. } => not_built("apply"),
        Command::Backup { .. } => not_built("backup"),
        Command::Doctor | Command::Migrate => unreachable!("handled above"),
    }
}

fn status(json: bool, config: &Config) -> armourer::error::Result<()> {
    let addr = config.resolve_game_addr();
    if json {
        println!(
            "{{\"game_addr\":\"{addr}\",\"data_dir\":\"{}\",\"unit\":\"{}\"}}",
            config.data_dir.display(),
            config.container_unit
        );
    } else {
        println!("game server:   {addr}");
        println!("data dir:      {}", config.data_dir.display());
        println!("systemd unit:  {}", config.container_unit);
    }
    not_built("status (the live query lands in milestone 3)")
}

fn not_built(what: &str) -> armourer::error::Result<()> {
    Err(Error::Invalid(format!(
        "{what} is not implemented yet — see docs/plans/2026-12-08-armourer.md"
    )))
}

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,armourer=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();
}
