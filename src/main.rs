use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use armourer::config::Config;
use armourer::error::Error;
use armourer::game::control::Control;
use armourer::game::poller;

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
    let control = Control::from_config(config)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::Invalid(format!("cannot start the async runtime: {e}")))?;
    let snap = runtime.block_on(poller::poll_once(config, &control));
    let status = &snap.status;

    if json {
        println!(
            "{}",
            serde_json::json!({
                "up": status.up,
                "problem": status.problem,
                "hostname": status.hostname,
                "map": status.map,
                "players": status.players,
                "max_players": status.max_players,
                "tickrate": status.tickrate,
                "checked_at": status.checked_at,
                "unit": snap.unit,
                "unit_state": snap.unit_state,
                "started_at": snap.started_at,
                "metrics": {
                    "load1": snap.metrics.load1,
                    "mem_total_mib": snap.metrics.mem_total_mib,
                    "mem_available_mib": snap.metrics.mem_available_mib,
                    "disk_free_gib": snap.metrics.disk_free_gib,
                    "disk_total_gib": snap.metrics.disk_total_gib,
                    "game_pid": snap.metrics.game_pid,
                    "game_rss_mib": snap.metrics.game_rss_mib,
                    "game_cpu_percent": snap.metrics.game_cpu_percent,
                },
            })
        );
        return Ok(());
    }

    println!("container:    {} — {}", snap.unit, snap.unit_state);
    match snap.started_at.as_deref() {
        Some(when) => println!("last started: {when}"),
        None => println!("last started: unknown"),
    }
    println!("game server:  {}", config.resolve_game_addr());
    if status.up {
        println!("server:       {}", status.headline());
        println!(
            "tickrate:     {}",
            status
                .tickrate
                .map(|t| t.to_string())
                .unwrap_or_else(|| "unknown".into())
        );
        println!("players:      {}", status.players.len());
        for player in &status.players {
            println!(
                "  {:<24} {:>3}  {}",
                player.name, player.score, player.seconds_on_server
            );
        }
    } else {
        println!(
            "server:       DOWN — {}",
            status.problem.clone().unwrap_or_default()
        );
    }
    let m = &snap.metrics;
    println!(
        "host:         load {:.2} · mem {} of {} MiB free · disk {} of {} GiB free",
        m.load1, m.mem_available_mib, m.mem_total_mib, m.disk_free_gib, m.disk_total_gib
    );
    if let (Some(pid), Some(rss)) = (m.game_pid, m.game_rss_mib) {
        println!("srcds:        pid {pid}, {rss} MiB resident");
    }
    Ok(())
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
    // Logs go to stderr so that `arm status --json | jq` stays valid JSON.
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();
}
