//! `cookfile` command-line entry point.
//!
//! Commands print their primary result (an ID, a token, a table) to stdout and
//! human guidance to stderr, so `ID=$(cookfile household create ...)` works.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use cookfile::auth;
use cookfile::config::Config;
use cookfile::core::ingredients::Seed;
use cookfile::server;
use cookfile::store::{RevokeOutcome, Store};

#[derive(Debug, Parser)]
#[command(name = "cookfile", version, about, long_about = None)]
struct Cli {
    /// Config file [default: ./cookfile.toml if it exists]
    #[arg(
        long,
        short,
        global = true,
        env = "COOKFILE_CONFIG",
        value_name = "PATH"
    )]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the server (MCP endpoint and web pages). Applies pending migrations first.
    Serve,
    /// Apply pending database migrations, then list what's applied.
    Migrate,
    /// Manage households.
    #[command(subcommand)]
    Household(HouseholdCommand),
    /// Manage household members and their access tokens.
    #[command(subcommand)]
    User(UserCommand),
}

#[derive(Debug, Subcommand)]
enum HouseholdCommand {
    /// Create a household and print its ID.
    Create {
        /// Display name, e.g. "Example household".
        #[arg(long)]
        name: String,
        /// IANA time zone used for "today" and "this week", e.g. America/New_York.
        #[arg(long = "tz", value_name = "TIME_ZONE")]
        time_zone: String,
    },
    /// List households.
    List,
}

#[derive(Debug, Subcommand)]
enum UserCommand {
    /// Add a member and print their access token (shown only once).
    Add {
        /// Household ID (see `cookfile household list`).
        #[arg(long)]
        household: String,
        /// Member's display name.
        #[arg(long)]
        name: String,
    },
    /// List a household's members, including revoked ones.
    List {
        /// Household ID (see `cookfile household list`).
        #[arg(long)]
        household: String,
    },
    /// Revoke a member's token. They can no longer sign in.
    Revoke {
        /// Member ID (see `cookfile user list`).
        member_id: String,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    init_tracing(matches!(cli.command, Command::Serve));
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Logs go to stderr: JSON when not on a terminal (deployments), compact text otherwise.
/// `RUST_LOG` overrides the default level (info for `serve`, warn for admin commands).
fn init_tracing(serving: bool) {
    // rmcp logs every stateless request at info; keep only its warnings.
    let default = if serving { "info,rmcp=warn" } else { "warn" };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr);
    if std::io::stderr().is_terminal() {
        builder.compact().init();
    } else {
        builder
            .json()
            .flatten_event(true)
            .with_current_span(true)
            .with_span_list(false)
            .init();
    }
}

async fn run(cli: Cli) -> Result<()> {
    let config = Config::load(cli.config.as_deref())?;
    match cli.command {
        Command::Serve => server::serve(config).await,
        Command::Migrate => migrate(&config).await,
        Command::Household(command) => household(&config, command).await,
        Command::User(command) => user(&config, command).await,
    }
}

/// Open the configured database and bring its schema up to date.
async fn open_store(config: &Config) -> Result<Store> {
    let path = &config.database.path;
    let store = Store::open(path)
        .await
        .with_context(|| format!("opening database {}", path.display()))?;
    store.migrate().await.context("applying migrations")?;
    Ok(store)
}

async fn migrate(config: &Config) -> Result<()> {
    let store = open_store(config).await?;
    let seed = Seed::embedded().context("reading the built-in ingredient seed")?;
    let seeded = store
        .apply_seed(&seed)
        .await
        .context("applying ingredient seed")?;
    eprintln!(
        "Database {} is up to date (ingredient seed: {} ingredients and {} aliases added).",
        config.database.path.display(),
        seeded.ingredients_added,
        seeded.aliases_added
    );
    for (version, description) in store.applied_migrations().await? {
        println!("{version:04} {description}");
    }
    Ok(())
}

async fn household(config: &Config, command: HouseholdCommand) -> Result<()> {
    let store = open_store(config).await?;
    match command {
        HouseholdCommand::Create { name, time_zone } => {
            let name = non_empty("--name", &name)?;
            let time_zone = canonical_time_zone(&time_zone)?;
            let household = store.create_household(name, &time_zone).await?;
            println!("{}", household.id);
            eprintln!(
                "Created household {:?} in {}.\nNext: cookfile user add --household {} --name <name>",
                household.name, household.time_zone, household.id
            );
        }
        HouseholdCommand::List => {
            let households = store.list_households().await?;
            if households.is_empty() {
                eprintln!(
                    "No households yet. Create one with: cookfile household create --name <name> --tz <time-zone>"
                );
            }
            for h in households {
                println!("{}  {}  {}", h.id, h.time_zone, h.name);
            }
        }
    }
    Ok(())
}

async fn user(config: &Config, command: UserCommand) -> Result<()> {
    let store = open_store(config).await?;
    match command {
        UserCommand::Add { household, name } => {
            let name = non_empty("--name", &name)?;
            let household = store
                .get_household(&household)
                .await?
                .with_context(|| no_household(&household))?;
            let token = auth::generate_token();
            let member = store
                .add_member(&household.id, name, &auth::hash_token(&token))
                .await?;
            eprintln!(
                "Added {} (member {}) to {:?}.\n\
                 Their token is below. It is shown only once; store it in a password manager.\n\
                 MCP clients send it as `Authorization: Bearer <token>`.",
                member.name, member.id, household.name
            );
            println!("{token}");
        }
        UserCommand::List { household } => {
            if store.get_household(&household).await?.is_none() {
                bail!(no_household(&household));
            }
            for m in store.list_members(&household).await? {
                let status = match &m.revoked_at {
                    Some(at) => format!("revoked {at}"),
                    None => "active".to_owned(),
                };
                println!("{}  {:<20}  {}", m.id, m.name, status);
            }
        }
        UserCommand::Revoke { member_id } => match store.revoke_member(&member_id).await? {
            RevokeOutcome::Revoked(m) => eprintln!("Revoked {} ({}).", m.name, m.id),
            RevokeOutcome::AlreadyRevoked(m) => eprintln!(
                "{} ({}) was already revoked at {}.",
                m.name,
                m.id,
                m.revoked_at.as_deref().unwrap_or("?")
            ),
            RevokeOutcome::NotFound => {
                bail!("no member with ID {member_id:?}; see `cookfile user list --household <id>`")
            }
        },
    }
    Ok(())
}

fn no_household(id: &str) -> String {
    format!("no household with ID {id:?}; see `cookfile household list`")
}

fn non_empty<'a>(flag: &str, value: &'a str) -> Result<&'a str> {
    let value = value.trim();
    if value.is_empty() {
        bail!("{flag} must not be empty");
    }
    Ok(value)
}

/// Validate an IANA time zone name and return its canonical spelling.
fn canonical_time_zone(name: &str) -> Result<String> {
    let name = non_empty("--tz", name)?;
    let tz = jiff::tz::TimeZone::get(name).with_context(|| {
        format!(
            "unknown time zone {name:?}; use an IANA name like America/New_York or Europe/London"
        )
    })?;
    Ok(tz.iana_name().unwrap_or(name).to_owned())
}
