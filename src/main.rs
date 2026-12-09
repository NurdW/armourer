use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use armourer::auth::{Role, invites, users};
use armourer::config::Config;
use armourer::db::Db;
use armourer::error::Error;
use armourer::game::control::Control;
use armourer::game::poller;
use armourer::game::poller::StatusCache;
use armourer::web::{self, AppState, limiter::LoginAttempts};
use std::sync::Arc;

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
    /// Apply what is staged: the queue, or the request numbers you name
    Apply {
        /// Show what would happen and change nothing
        #[arg(long)]
        dry_run: bool,
        /// Request numbers; with none, everything that is staged
        ids: Vec<i64>,
    },
    /// Snapshot the config, plugins, maps and database
    Backup {
        /// Label to remember it by; a named snapshot is never deleted by retention
        #[arg(long)]
        label: Option<String>,
        /// How many automatic snapshots to keep (default: snapshot_keep from the config)
        #[arg(long)]
        keep: Option<usize>,
        /// Unpack a snapshot into a folder you name, instead of making one
        #[arg(long, value_name = "ID")]
        unpack: Option<i64>,
        /// Where to unpack it; the folder must not already have files in it
        #[arg(long, value_name = "DIR", requires = "unpack")]
        into: Option<PathBuf>,
        /// List the snapshots instead of making one
        #[arg(long)]
        list: bool,
    },
    /// List the maps in the game folder
    Maps {
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Check the install: config, sudo, journal, rcon, SELinux, the proxy path
    Doctor {
        /// Also send a test message to Discord
        #[arg(long)]
        notify: bool,
    },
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
    if let Command::Doctor { notify } = cli.command {
        return doctor(&cli.config, notify);
    }

    let config = Config::load(&cli.config)?;
    for warning in &config.warnings {
        tracing::warn!("{warning}");
    }

    match &cli.command {
        Command::Serve => serve(config),
        Command::Status { json } => status(*json, &config),
        Command::Invite { days } => invite(&config, days.unwrap_or(config.invite_days)),
        Command::User { action } => user(&config, action),
        Command::Migrate => migrate(&config),
        Command::Apply { dry_run, ids } => apply(&config, *dry_run, ids),
        Command::Backup {
            label,
            keep,
            list,
            unpack,
            into,
        } => backup(
            &config,
            label.as_deref(),
            *keep,
            *list,
            *unpack,
            into.as_deref(),
        ),
        Command::Maps { json } => maps(&config, *json),
        Command::Doctor { .. } => unreachable!("handled before the config is loaded"),
    }
}

/// `arm backup` — one file you can put back when something is wrong and you are not sure what.
fn backup(
    config: &Config,
    label: Option<&str>,
    keep: Option<usize>,
    list: bool,
    unpack: Option<i64>,
    into: Option<&std::path::Path>,
) -> armourer::error::Result<()> {
    use armourer::mods::snapshot;
    let keep = keep.unwrap_or(config.snapshot_keep);
    let db = open_db(config)?;
    if let (Some(id), Some(dest)) = (unpack, into) {
        // Unpacking goes where you point it and nowhere else. Putting an old snapshot back
        // over a running server is a decision for a person, not a keystroke away.
        let snapshots = snapshot::list(&db)?;
        let snapshot = snapshots
            .into_iter()
            .find(|snapshot| snapshot.id == id)
            .ok_or_else(|| Error::Invalid(format!("there is no snapshot number {id}")))?;
        let written = snapshot::unpack(&snapshot.path, dest)?;
        println!("unpacked {} file(s) into {}", written.len(), dest.display());
        for name in written {
            println!("  {name}");
        }
        return Ok(());
    }
    if list {
        let snapshots = snapshot::list(&db)?;
        if snapshots.is_empty() {
            println!("no snapshots yet — `arm backup` makes one");
            return Ok(());
        }
        for snapshot in snapshots {
            let kept = if snapshot.created_by.is_some() {
                "kept"
            } else {
                "automatic"
            };
            println!(
                "#{:<6} {:>7} MiB  {:<20} {} [{}] {}",
                snapshot.id,
                snapshot.size_bytes / (1024 * 1024),
                snapshot.created_at,
                kept,
                snapshot.label,
                snapshot.path.display()
            );
        }
        return Ok(());
    }

    let snapshot = snapshot::take(
        &db,
        &config.state_dir,
        &config.game_dir,
        label,
        None,
        config.snapshot_max_mb * 1024 * 1024,
    )?;
    println!(
        "wrote {} ({} MiB, {})",
        snapshot.path.display(),
        snapshot.size_bytes / (1024 * 1024),
        snapshot.label
    );
    let removed = snapshot::prune(&db, keep)?;
    if !removed.is_empty() {
        println!(
            "pruned {} older automatic snapshot(s), keeping the newest {keep}",
            removed.len()
        );
    }
    Ok(())
}

/// `arm apply` — the same flow the web button runs, from a terminal.
///
/// This is the command you reach for over ssh at odd hours, so it prints one line per request
/// and exits non-zero if anything failed, which is what a script or a cron job can check.
fn apply(config: &Config, dry_run: bool, ids: &[i64]) -> armourer::error::Result<()> {
    use armourer::mods::queue;
    let db = open_db(config)?;
    let waiting: Vec<i64> = if ids.is_empty() {
        queue::waiting(&db)?
            .into_iter()
            .map(|request| request.id)
            .collect()
    } else {
        ids.to_vec()
    };
    if waiting.is_empty() {
        println!("nothing is waiting: no request is sitting in the staged state");
        return Ok(());
    }
    println!(
        "{} request(s) to {}:",
        waiting.len(),
        if dry_run { "check" } else { "apply" }
    );

    let config = Arc::new(config.clone());
    let control = Arc::new(Control::from_config(&config)?);
    let cache = StatusCache::new();
    let notify = armourer::notify::Notifier::from_config(&config)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::Invalid(format!("cannot start the async runtime: {e}")))?;

    let outcomes = runtime.block_on(async move {
        // The apply waits for the server to come back *newly started*, which needs somebody
        // asking it. On the web the poller is always running; here we start one for the
        // duration of the command.
        let poller = tokio::spawn(poller::run(
            cache.clone(),
            config.clone(),
            control.clone(),
            notify.clone(),
        ));
        let mut outcomes = Vec::new();
        for id in &waiting {
            let flow = queue::Flow {
                db: &db,
                config: &config,
                control: &control,
                cache: &cache,
                notify: &notify,
                actor: None,
            };
            let outcome = queue::apply_one(&flow, *id, dry_run).await;
            println!("  #{id}: {}", outcome.sentence());
            outcomes.push(outcome);
        }
        poller.abort();
        outcomes
    });

    let failed = outcomes.iter().filter(|outcome| !outcome.ok()).count();
    if failed > 0 {
        return Err(Error::Invalid(format!(
            "{failed} of {} request(s) did not apply",
            outcomes.len()
        )));
    }
    Ok(())
}

/// `arm maps` — what is in the game folder, so "is de_nuke installed?" has an answer without
/// anyone ssh-ing somewhere and running ls.
fn maps(config: &Config, json: bool) -> armourer::error::Result<()> {
    use armourer::mods::maps;
    let maps = maps::installed(&config.game_dir)?;
    if json {
        println!(
            "{}",
            serde_json::json!({
                "game_dir": config.game_dir.display().to_string(),
                "maps": maps.iter().map(|map| serde_json::json!({
                    "name": map.name,
                    "size_bytes": map.size_bytes,
                })).collect::<Vec<_>>(),
            })
        );
        return Ok(());
    }
    if maps.is_empty() {
        println!(
            "no maps found in {}",
            maps::maps_dir(&config.game_dir).display()
        );
        return Ok(());
    }
    println!("maps in {}:", maps::maps_dir(&config.game_dir).display());
    for map in &maps {
        println!(
            "  {:<28} {:>6} MiB",
            map.name,
            (map.size_bytes / (1024 * 1024)).max(1)
        );
    }
    println!("{} map(s)", maps.len());
    Ok(())
}

/// Run the install checks. Works with a half-finished config: a missing file is a line of
/// output, not a crash.
fn doctor(path: &std::path::Path, notify: bool) -> armourer::error::Result<()> {
    use armourer::cli::doctor;
    let checks = match Config::load(path) {
        Ok(config) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| armourer::error::Error::Internal(e.to_string()))?;
            runtime.block_on(doctor::run(&config, notify))
        }
        Err(err) => {
            // Nothing else can be checked without a config, so say which key is wrong.
            vec![doctor::Check::bad("config", format!("{err}"))]
        }
    };
    print!("{}", doctor::render(&checks));
    if doctor::all_ok(&checks) {
        Ok(())
    } else {
        Err(armourer::error::Error::Permission(
            "some checks failed; see the list above".to_string(),
        ))
    }
}

fn open_db(config: &Config) -> armourer::error::Result<Db> {
    let db = Db::open(&config.db_path())?;
    db.migrate()?;
    Ok(db)
}

fn migrate(config: &Config) -> armourer::error::Result<()> {
    open_db(config)?;
    println!("database at {} is up to date", config.db_path().display());
    Ok(())
}

fn serve(config: Config) -> armourer::error::Result<()> {
    let config = Arc::new(config);
    let db = Arc::new(open_db(&config)?);
    let control = Arc::new(Control::from_config(&config)?);
    let cache = StatusCache::new();
    let notify = armourer::notify::Notifier::from_config(&config)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::Invalid(format!("cannot start the async runtime: {e}")))?;

    runtime.block_on(async move {
        // The poller runs beside the web server and keeps a cached answer, so a page load
        // never waits on a UDP round trip to the game server.
        tokio::spawn(poller::run(
            cache.clone(),
            config.clone(),
            control.clone(),
            notify.clone(),
        ));
        let state = AppState {
            config,
            db,
            cache,
            control,
            attempts: Arc::new(LoginAttempts::default()),
            notify,
            control_busy: Arc::new(tokio::sync::Mutex::new(())),
        };
        // "Apply when the server is empty" needs somebody awake watching for it.
        tokio::spawn(web::waiter::watch_for_empty(state.clone()));
        web::serve(state).await
    })
}

fn invite(config: &Config, days: u32) -> armourer::error::Result<()> {
    let db = open_db(config)?;
    let admin = users::list(&db)?
        .into_iter()
        .find(|user| user.role == Role::Admin && !user.disabled)
        .ok_or_else(|| {
            Error::invalid("there is no admin yet — make one with `arm user add <name> --admin`")
        })?;
    let invite = invites::create(&db, admin.id, days)?;
    // The code is the only output on its own line, so `arm invite | xclip` works.
    println!("{}", invite.code);
    eprintln!("# one person, until {}", invite.expires_at);
    Ok(())
}

fn user(config: &Config, action: &UserAction) -> armourer::error::Result<()> {
    let db = open_db(config)?;
    match action {
        UserAction::Add { name, admin } => {
            let password = prompt_twice()?;
            let role = if *admin { Role::Admin } else { Role::Player };
            let made = users::create(&db, name, name, &password, role)?;
            println!(
                "made {} ({}). They can sign in at the web page now.",
                made.username,
                role.as_str()
            );
            Ok(())
        }
        UserAction::Passwd { name } => {
            let user = users::by_username(&db, name)?
                .ok_or_else(|| Error::invalid(format!("there is no account called {name}")))?;
            let password = prompt_twice()?;
            users::set_password(&db, user.id, &password)?;
            println!("password set for {name}; every browser signed in as them is now out.");
            Ok(())
        }
        UserAction::List => {
            let all = users::list(&db)?;
            if all.is_empty() {
                println!("no accounts yet — `arm user add <name> --admin` makes the first.");
            }
            for user in all {
                println!(
                    "{:<14} {:<24} {:<7}{}",
                    user.username,
                    user.display_name,
                    user.role.as_str(),
                    if user.disabled { " (disabled)" } else { "" }
                );
            }
            Ok(())
        }
    }
}

/// Ask twice, because a mistyped password that nobody can see is a nasty surprise later.
fn prompt_twice() -> armourer::error::Result<String> {
    let first = rpassword::prompt_password("password: ")
        .map_err(|e| Error::Io(e).context("could not read the password"))?;
    let second = rpassword::prompt_password("type it again: ")
        .map_err(|e| Error::Io(e).context("could not read the password"))?;
    if first != second {
        return Err(Error::invalid(
            "the two entries did not match — nothing was changed",
        ));
    }
    Ok(first)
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
                "degraded": status.degraded,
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
        if let Some(note) = &status.degraded {
            println!("second-hand:  {note}");
        }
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
