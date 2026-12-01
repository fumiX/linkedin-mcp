use std::sync::Arc;

use chrono::Utc;
use clap::{Parser, Subcommand};
use rmcp::ServiceExt;
use tracing_subscriber::EnvFilter;

use linkedin_mcp::auth;
use linkedin_mcp::config::{self, Config};
use linkedin_mcp::db::Db;
use linkedin_mcp::error::Result;
use linkedin_mcp::linkedin::LinkedIn;
use linkedin_mcp::server::{AppState, LinkedInServer, TokenSource};

#[derive(Parser)]
#[command(
    version,
    about = "MCP server for posting to your personal LinkedIn profile"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Log in to LinkedIn (OAuth) and store the token in the system keyring.
    Auth {
        /// Do not open the browser automatically.
        #[arg(long)]
        no_browser: bool,
    },
    /// Start the MCP server over stdio (default).
    Serve {
        /// Run everything except the writing LinkedIn calls.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show token validity, profile and paths.
    Status,
    /// Remove the stored token from the keyring.
    Logout,
}

#[tokio::main]
async fn main() {
    // stdout belongs to the MCP transport; log to stderr only.
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("LINKEDIN_MCP_LOG").unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let cli = Cli::parse();
    let result = match cli.command.unwrap_or(Command::Serve { dry_run: false }) {
        Command::Auth { no_browser } => cmd_auth(!no_browser).await,
        Command::Serve { dry_run } => cmd_serve(dry_run).await,
        Command::Status => cmd_status().await,
        Command::Logout => auth::delete_token().map(|()| eprintln!("Token removed.")),
    };
    if let Err(e) = result {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

async fn cmd_auth(open_browser: bool) -> Result<()> {
    let cfg = Config::load()?;
    let token = auth::run_auth_flow(&cfg, open_browser).await?;
    let api = LinkedIn::new(cfg.linkedin_version.clone());
    let profile = api.userinfo(&token.access_token).await?;
    eprintln!(
        "Logged in as {} ({}). Token valid until {}.",
        profile.name.as_deref().unwrap_or("?"),
        profile.urn,
        token.expires_at.format("%Y-%m-%d")
    );
    Ok(())
}

async fn cmd_serve(dry_run: bool) -> Result<()> {
    let cfg = Config::load()?;
    let db = Db::open(&cfg.db_path())?;
    let api = LinkedIn::new(cfg.linkedin_version.clone());
    let state = Arc::new(AppState::new(cfg, db, api, TokenSource::Keyring, dry_run));
    let service = LinkedInServer::new(state)
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|e| linkedin_mcp::error::Error::Invalid(format!("MCP start failed: {e}")))?;
    service
        .waiting()
        .await
        .map_err(|e| linkedin_mcp::error::Error::Invalid(format!("MCP server terminated: {e}")))?;
    Ok(())
}

async fn cmd_status() -> Result<()> {
    let cfg = Config::load()?;
    println!("Configuration: {}", config::config_path().display());
    println!("Database:      {}", cfg.db_path().display());
    println!("LinkedIn-Version: {}", cfg.linkedin_version);
    println!(
        "Client ID:     {}",
        if cfg.client_id.is_some() {
            "set"
        } else {
            "MISSING"
        }
    );
    for d in cfg.media_dirs() {
        let ok = if d.is_dir() { "" } else { " (does not exist)" };
        println!("Media dir:     {}{ok}", d.display());
    }
    match auth::load_token()? {
        None => println!("Token:         none – run `linkedin-mcp auth`"),
        Some(t) => {
            let now = Utc::now();
            if t.is_expired(now) {
                println!(
                    "Token:         expired on {}",
                    t.expires_at.format("%Y-%m-%d")
                );
            } else {
                println!(
                    "Token:         valid until {} ({} days)",
                    t.expires_at.format("%Y-%m-%d"),
                    t.days_left(now)
                );
                if let Some(w) = t.expiry_warning(now) {
                    println!("               {w}");
                }
                let api = LinkedIn::new(cfg.linkedin_version.clone());
                match api.userinfo(&t.access_token).await {
                    Ok(p) => println!(
                        "Profile:       {} ({})",
                        p.name.as_deref().unwrap_or("?"),
                        p.urn
                    ),
                    Err(e) => println!("Profile:       error: {e}"),
                }
            }
        }
    }
    Ok(())
}
