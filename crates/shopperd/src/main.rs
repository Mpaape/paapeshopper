//! `paapeshopperd`: daemon, schema migration, token management, backup,
//! source manifest validation and a one-shot search for the command line.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand};
use paapeos_app_sdk::Secret;
use shopper_domain::auth::{Principal, Scope, TokenKind};
use shopper_domain::search::{SearchFilters, SearchRequest, SortOrder};
use shopper_domain::{Currency, Money, PersonId, SourceId, TokenId};
use shopper_engine::{Engine, EngineConfig, SystemClock};
use shopper_sources::Registry;
use shopper_store::SqliteStore;
use shopperd::ServeConfig;

#[derive(Parser)]
#[command(
    name = "paapeshopperd",
    version,
    about = "PaapeShopper: deterministic marketplace search, monitoring and MCP"
)]
struct Cli {
    /// SQLite database file (SQLite WAL is enabled automatically).
    #[arg(
        long,
        global = true,
        default_value = "data/shopper.db",
        env = "SHOPPER_DB"
    )]
    db: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the REST API, MCP, web interface, paapeOS adapter and scheduler
    Serve(ServeArgs),
    /// Create or update the database schema and exit
    Migrate,
    /// Manage personal bearer tokens
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },
    /// Take away the confirmation code of a person who forgot it
    Code {
        #[command(subcommand)]
        command: CodeCommand,
    },
    /// Write a consistent online backup of the whole store
    Backup {
        /// Destination file (must not exist)
        #[arg(long)]
        to: PathBuf,
    },
    /// Validate source manifests and list what they declare
    Source {
        #[command(subcommand)]
        command: SourceCommand,
    },
    /// Run one search, wait for it and print the result page as JSON
    Search(SearchArgs),
}

#[derive(clap::Args)]
struct ServeArgs {
    /// Address to listen on (keep it on loopback or a private network)
    #[arg(long, default_value = "127.0.0.1:8787", env = "SHOPPER_BIND")]
    bind: String,
    /// Directory with reviewed real manifests (ignored when absent)
    #[arg(long, env = "SHOPPER_SOURCES")]
    sources: Option<PathBuf>,
    /// Directory with synthetic fixture manifests and routes
    #[arg(long, env = "SHOPPER_FIXTURES")]
    fixtures: Option<PathBuf>,
    /// Public base address of the web UI, used in links shown inside paapeOS
    #[arg(long, env = "SHOPPER_WEB_BASE_URL")]
    web_base_url: Option<String>,
    /// Scheduler tick period in milliseconds
    #[arg(long, default_value_t = 5000, env = "SHOPPER_WORKER_INTERVAL_MS")]
    worker_interval_ms: u64,
}

#[derive(Subcommand)]
enum SourceCommand {
    /// Compile every manifest and print what each source declares
    Check(SourceCheckArgs),
    /// Ask every store one real search, slowly, and say which ones changed
    Ask(SourceAskArgs),
    /// Read a kept answer with one manifest, without the network
    Read {
        #[arg(long)]
        manifest: PathBuf,
        /// The answer, as `source ask --keep` wrote it
        #[arg(long)]
        file: PathBuf,
        /// The word it answers
        #[arg(long, default_value = "teste")]
        word: String,
        /// Read it as the page of this listing instead of a search
        #[arg(long)]
        listing: Option<String>,
    },
}

#[derive(clap::Args)]
struct SourceAskArgs {
    /// Directory with real manifests
    #[arg(long, default_value = "sources", env = "SHOPPER_SOURCES")]
    sources: PathBuf,
    /// Ask only this store (repeatable)
    #[arg(long)]
    only: Vec<String>,
    /// What each store answered before; the record of the release when the
    /// file does not exist
    #[arg(long, default_value = "catalog/answers.json")]
    record: PathBuf,
    /// Write what is seen now over the record
    #[arg(long)]
    write: bool,
    /// Also ask a word nobody sells, one listing, its link and its picture
    #[arg(long)]
    full: bool,
    /// Stores asked at the same time (1 to 8)
    #[arg(long, default_value_t = 4)]
    at_once: usize,
    /// Keep the answers in this directory
    #[arg(long)]
    keep: Option<PathBuf>,
}

#[derive(clap::Args)]
struct SourceCheckArgs {
    /// Directory with real manifests (default: ./sources when it exists)
    #[arg(long)]
    sources: Option<PathBuf>,
    /// Directory with synthetic fixtures (routes.json + sources/)
    #[arg(long)]
    fixtures: Option<PathBuf>,
}

#[derive(Subcommand)]
enum TokenCommand {
    /// Create a token; the plaintext is printed once and only its hash is stored
    Create {
        /// Opaque person key that owns the token
        #[arg(long)]
        person: String,
        /// Human label for the token list
        #[arg(long)]
        label: String,
        /// "all" or a comma-separated list of scopes:
        /// sources:read,listings:read,history:read,favorites:read,favorites:write,
        /// watches:read,watches:write,admin:sources,accounts:manage
        #[arg(long, default_value = "all")]
        scopes: String,
        /// The token of one agent: works for REST and MCP, opens no page and
        /// ends in 90 days. Name its scopes; it holds neither admin:sources
        /// nor accounts:manage, and only it may hold requests:read,
        /// buy:request and drafts:write
        #[arg(long, requires = "scopes")]
        agent: bool,
    },
    /// List tokens of a person (hashes are never shown)
    List {
        #[arg(long)]
        person: String,
    },
    /// Revoke one token
    Revoke {
        #[arg(long)]
        person: String,
        #[arg(long)]
        id: String,
    },
}

#[derive(Subcommand)]
enum CodeCommand {
    /// The person chooses another one on the page of the limits
    Remove {
        #[arg(long)]
        person: String,
    },
}

#[derive(clap::Args)]
struct SearchArgs {
    /// Query text
    #[arg(long)]
    query: String,
    /// Explicit source id (repeatable); absent means enabled eligible sources
    #[arg(long = "source")]
    sources: Vec<String>,
    /// Directory with synthetic fixtures
    #[arg(long)]
    fixtures: Option<PathBuf>,
    /// Directory with real manifests
    #[arg(long)]
    real_sources: Option<PathBuf>,
    /// Maximum price in BRL centavos (e.g. 25000 = R$ 250,00)
    #[arg(long)]
    max_price_minor: Option<i64>,
    /// Only this condition: new, used, refurbished, for_parts
    #[arg(long)]
    condition: Option<String>,
    /// relevance, price_asc, price_desc, newest
    #[arg(long, default_value = "relevance")]
    order: String,
    /// Maximum number of seconds to wait for sources
    #[arg(long, default_value_t = 30)]
    wait_seconds: u64,
}

/// Reads the account master key from environment or a mounted file. The key
/// is base64 (32 bytes); its version label is required beside it and is kept
/// with every ciphertext. Nothing is printed on error.
fn master_key_from_env() -> anyhow::Result<Option<shopper_engine::MasterKey>> {
    let encoded = match std::env::var("SHOPPER_MASTER_KEY") {
        Ok(value) if !value.trim().is_empty() => value,
        _ => match std::env::var("SHOPPER_MASTER_KEY_FILE") {
            Ok(path) if !path.trim().is_empty() => std::fs::read_to_string(path.trim())
                .map_err(|_| anyhow::anyhow!("SHOPPER_MASTER_KEY_FILE could not be read"))?,
            _ => return Ok(None),
        },
    };
    let version = std::env::var("SHOPPER_MASTER_KEY_VERSION").unwrap_or_else(|_| "1".to_owned());
    let key = shopper_engine::MasterKey::from_base64(&version, &encoded)
        .map_err(|e| anyhow::anyhow!("SHOPPER_MASTER_KEY is invalid: {}", e.message()))?;
    Ok(Some(key))
}

fn env_text(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The sign-in of paapeOS through a reverse proxy. Off unless both the
/// proxy's address and the secret it proves itself with are given; one without
/// the other is a mistake that stops the start, never a weaker check.
fn web_config_from_env() -> Result<shopper_web::WebConfig> {
    let proxies = env_text("SHOPPER_TRUSTED_PROXIES");
    let secret = match env_text("SHOPPER_PROXY_SECRET") {
        Some(secret) => Some(secret),
        None => match env_text("SHOPPER_PROXY_SECRET_FILE") {
            Some(path) => Some(
                std::fs::read_to_string(&path)
                    .context("SHOPPER_PROXY_SECRET_FILE could not be read")?,
            ),
            None => None,
        },
    };
    let trust = match (proxies, secret) {
        (None, None) => None,
        (Some(proxies), Some(secret)) => Some(
            shopper_web::ProxyTrust::new(&proxies, &secret)
                .map_err(|problem| anyhow!("SHOPPER_TRUSTED_PROXIES or its secret: {problem}"))?,
        ),
        (Some(_), None) => bail!(
            "SHOPPER_TRUSTED_PROXIES needs SHOPPER_PROXY_SECRET (or _FILE): an address alone proves nothing"
        ),
        (None, Some(_)) => bail!("SHOPPER_PROXY_SECRET needs SHOPPER_TRUSTED_PROXIES"),
    };
    let paapeos_url = match env_text("SHOPPER_PAAPEOS_URL") {
        Some(url) if url.starts_with("https://") || url.starts_with("http://") => Some(url),
        Some(_) => bail!("SHOPPER_PAAPEOS_URL must start with https:// or http://"),
        None => None,
    };
    Ok(shopper_web::WebConfig { trust, paapeos_url })
}

fn parse_scopes(text: &str) -> Result<Vec<Scope>> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("all") {
        return Ok(Scope::ALL.to_vec());
    }
    let mut scopes = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let scope = Scope::parse(part).map_err(|e| anyhow!(e.to_string()))?;
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    if scopes.is_empty() {
        bail!("at least one scope is required (or use --scopes all)");
    }
    Ok(scopes)
}

/// Engine with an empty registry, used by commands that only touch the store.
async fn store_engine(db: &std::path::Path) -> Result<Arc<Engine>> {
    let store = Arc::new(
        SqliteStore::open(db)
            .await
            .map_err(|e| anyhow!("could not open database: {e}"))?,
    );
    Engine::new(
        store,
        Arc::new(Registry::new()),
        Arc::new(SystemClock),
        EngineConfig::default(),
    )
    .await
    .map_err(|e| anyhow!(e.message()))
}

fn parse_condition(text: &str) -> Result<shopper_domain::Condition> {
    match text.trim() {
        "new" => Ok(shopper_domain::Condition::New),
        "used" => Ok(shopper_domain::Condition::Used),
        "refurbished" => Ok(shopper_domain::Condition::Refurbished),
        "for_parts" => Ok(shopper_domain::Condition::ForParts),
        other => bail!("unknown condition '{other}' (use new, used, refurbished or for_parts)"),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Migrate => {
            shopperd::migrate(&cli.db).await?;
            println!("schema up to date at {}", cli.db.display());
        }
        Command::Backup { to } => {
            shopperd::backup(&cli.db, &to).await?;
            println!("backup written to {}", to.display());
        }
        Command::Source { command } => match command {
            SourceCommand::Ask(args) => {
                let changed = shopperd::ask::ask(&shopperd::ask::AskOptions {
                    sources: args.sources,
                    only: args.only,
                    record: args.record,
                    write: args.write,
                    full: args.full,
                    at_once: args.at_once,
                    keep: args.keep,
                })
                .await?;
                if changed > 0 {
                    std::process::exit(1);
                }
            }
            SourceCommand::Read {
                manifest,
                file,
                word,
                listing,
            } => {
                let seen = shopperd::ask::read(&manifest, &file, &word, listing.as_deref()).await?;
                println!("{seen}");
            }
            SourceCommand::Check(args) => {
                let sources = args.sources.or_else(|| {
                    let default = PathBuf::from("sources");
                    default.is_dir().then_some(default)
                });
                let lines = shopperd::check_sources(sources.as_deref(), args.fixtures.as_deref())?;
                if lines.is_empty() {
                    println!("no source manifests found");
                }
                for line in lines {
                    println!("{line}");
                }
            }
        },
        Command::Token { command } => match command {
            TokenCommand::Create {
                person,
                label,
                scopes,
                agent,
            } => {
                let engine = store_engine(&cli.db).await?;
                let person = PersonId::parse(person.trim()).map_err(|e| anyhow!(e.to_string()))?;
                let scopes = parse_scopes(&scopes)?;
                let made = if agent {
                    engine.create_agent_token(person, label, scopes).await
                } else {
                    engine.create_token(person, label, scopes).await
                };
                let (record, plaintext) = made.map_err(|e| anyhow!(e.message()))?;
                println!("token id: {}", record.id);
                println!("person:   {}", record.person_id);
                println!(
                    "scopes:   {}",
                    record
                        .scopes
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                );
                if let Some(end) = record.expires_at {
                    println!("ends:     {end}");
                }
                println!("token:    {plaintext}");
                eprintln!("Store this token now: it is shown once and only its hash is kept.");
            }
            TokenCommand::List { person } => {
                let engine = store_engine(&cli.db).await?;
                let person = PersonId::parse(person.trim()).map_err(|e| anyhow!(e.to_string()))?;
                for record in engine
                    .list_tokens(&person)
                    .await
                    .map_err(|e| anyhow!(e.message()))?
                {
                    println!(
                        "{}  {}  kind={}  scopes={}  label={}  revoked={}",
                        record.id,
                        record.created_at,
                        match record.kind {
                            TokenKind::Personal => "personal",
                            TokenKind::Agent => "agent",
                        },
                        record
                            .scopes
                            .iter()
                            .map(|s| s.as_str())
                            .collect::<Vec<_>>()
                            .join(","),
                        record.label,
                        record.revoked_at.is_some()
                    );
                }
            }
            TokenCommand::Revoke { person, id } => {
                let engine = store_engine(&cli.db).await?;
                let person = PersonId::parse(person.trim()).map_err(|e| anyhow!(e.to_string()))?;
                let id = TokenId::parse(id.trim()).map_err(|e| anyhow!(e.to_string()))?;
                if engine
                    .revoke_token(&person, &id)
                    .await
                    .map_err(|e| anyhow!(e.message()))?
                {
                    println!("token {id} revoked");
                } else {
                    bail!("token {id} was not found, is already revoked, or belongs to another person");
                }
            }
        },
        Command::Code {
            command: CodeCommand::Remove { person },
        } => {
            let engine = store_engine(&cli.db).await?;
            let person = PersonId::parse(person.trim()).map_err(|e| anyhow!(e.to_string()))?;
            if engine
                .remove_code(&person)
                .await
                .map_err(|e| anyhow!(e.message()))?
            {
                println!("code of {person} removed");
            } else {
                bail!("{person} has no code");
            }
        }
        Command::Search(args) => {
            let web_base_url = "http://127.0.0.1:8787".to_owned();
            let running = shopperd::build(&ServeConfig {
                db: cli.db.clone(),
                bind: "127.0.0.1:0".into(),
                sources_dir: args.real_sources.clone(),
                fixtures_dir: args.fixtures.clone(),
                web_base_url,
                admin_token: None,
                worker_interval_ms: 60_000,
                paapeos_secret: None,
                master_key: None,
                browser_url: None,
                web: Default::default(),
            })
            .await?;
            let principal = Principal {
                person_id: PersonId::parse("cli").map_err(|e| anyhow!(e.to_string()))?,
                scopes: Scope::ALL.to_vec(),
                token_id: None,
            };
            let request = SearchRequest {
                query: args.query,
                sources: args
                    .sources
                    .iter()
                    .map(|s| SourceId::parse(s).map_err(|e| anyhow!(e.to_string())))
                    .collect::<Result<Vec<_>>>()?,
                filters: SearchFilters {
                    max_price: args
                        .max_price_minor
                        .map(|cents| Money::new(Currency::parse("BRL").expect("BRL"), cents))
                        .transpose()
                        .map_err(|e| anyhow!(e.to_string()))?,
                    conditions: args
                        .condition
                        .as_deref()
                        .map(parse_condition)
                        .transpose()?
                        .into_iter()
                        .collect(),
                    ..Default::default()
                },
                order: SortOrder::parse(&args.order).map_err(|e| anyhow!(e.to_string()))?,
                limit: Some(50),
            };
            let run = running
                .engine
                .start_search(&principal, request)
                .await
                .map_err(|e| anyhow!("search failed: {}", e.message()))?;
            let state = running
                .engine
                .wait_for_search(&run.id, std::time::Duration::from_secs(args.wait_seconds))
                .await
                .map_err(|e| anyhow!(e.message()))?;
            let page = running
                .engine
                .search_page(&principal, &run.id, None, Some(50))
                .await
                .map_err(|e| anyhow!(e.message()))?;
            println!("{}", serde_json::to_string_pretty(&page)?);
            if !state.is_terminal() {
                eprintln!(
                    "search {} still {state:?} after {}s",
                    run.id, args.wait_seconds
                );
            }
        }
        Command::Serve(args) => {
            let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_owned());
            let _ = tracing_subscriber::fmt()
                .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
                .with_writer(std::io::stderr)
                .try_init();
            let admin_token = std::env::var("SHOPPER_ADMIN_TOKEN")
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty());
            let paapeos_secret = Secret::from_env().ok();
            if paapeos_secret.is_none() {
                tracing::info!(
                    "paapeOS app protocol not mounted: PAAPEOS_APP_SECRET(_FILE) is not set"
                );
            }
            let master_key = master_key_from_env()?;
            if master_key.is_none() {
                tracing::info!(
                    "account credential storage disabled: SHOPPER_MASTER_KEY(_FILE) is not set"
                );
            }
            let web_base_url = args.web_base_url.unwrap_or_else(|| {
                let host = if args.bind.starts_with("0.0.0.0:") || args.bind.starts_with("[::]:") {
                    format!(
                        "127.0.0.1:{}",
                        args.bind.rsplit(':').next().unwrap_or("8787")
                    )
                } else {
                    args.bind.clone()
                };
                format!("http://{host}")
            });
            let config = ServeConfig {
                db: cli.db.clone(),
                bind: args.bind.clone(),
                sources_dir: args.sources.clone(),
                fixtures_dir: args.fixtures.clone(),
                web_base_url,
                admin_token: admin_token.clone(),
                worker_interval_ms: args.worker_interval_ms,
                paapeos_secret,
                master_key,
                browser_url: std::env::var("SHOPPER_BROWSER_URL")
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty()),
                web: web_config_from_env()?,
            };
            if config.web.trust.is_some() {
                tracing::info!("the sign-in of paapeOS is accepted from the configured proxy");
            }
            let running = shopperd::build(&config).await?;
            if admin_token.is_none() {
                tracing::info!("no SHOPPER_ADMIN_TOKEN set: only database tokens can authenticate");
            }
            let listener = tokio::net::TcpListener::bind(&config.bind)
                .await
                .with_context(|| format!("could not bind {}", config.bind))?;
            let local = listener.local_addr()?;
            eprintln!(
                "paapeshopperd listening on http://{local} (db: {})",
                config.db.display()
            );
            let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            let worker = shopperd::spawn_worker(
                running.engine.clone(),
                config.worker_interval_ms,
                shutdown_rx,
            );
            let serve = axum::serve(listener, shopperd::service(running.app.clone()))
                .with_graceful_shutdown(async move {
                    let _ = tokio::signal::ctrl_c().await;
                });
            let result = serve.await;
            let _ = shutdown_tx.send(true);
            let _ = worker.await;
            result.context("server error")?;
        }
    }
    Ok(())
}
