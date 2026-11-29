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
    about = "MCP-Server zum Posten auf dem persönlichen LinkedIn-Profil"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Bei LinkedIn anmelden (OAuth) und Token im System-Keyring speichern.
    Auth {
        /// Browser nicht automatisch öffnen.
        #[arg(long)]
        no_browser: bool,
    },
    /// MCP-Server über stdio starten (Standard).
    Serve {
        /// Alles ausführen außer den schreibenden LinkedIn-Aufrufen.
        #[arg(long)]
        dry_run: bool,
    },
    /// Token-Gültigkeit, Profil und Pfade anzeigen.
    Status,
    /// Gespeicherten Token aus dem Keyring entfernen.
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
        Command::Logout => auth::delete_token().map(|()| eprintln!("Token entfernt.")),
    };
    if let Err(e) = result {
        eprintln!("Fehler: {e}");
        std::process::exit(1);
    }
}

async fn cmd_auth(open_browser: bool) -> Result<()> {
    let cfg = Config::load()?;
    let token = auth::run_auth_flow(&cfg, open_browser).await?;
    let api = LinkedIn::new(cfg.linkedin_version.clone());
    let profile = api.userinfo(&token.access_token).await?;
    eprintln!(
        "Angemeldet als {} ({}). Token gültig bis {}.",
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
        .map_err(|e| {
            linkedin_mcp::error::Error::Invalid(format!("MCP-Start fehlgeschlagen: {e}"))
        })?;
    service
        .waiting()
        .await
        .map_err(|e| linkedin_mcp::error::Error::Invalid(format!("MCP-Server beendet: {e}")))?;
    Ok(())
}

async fn cmd_status() -> Result<()> {
    let cfg = Config::load()?;
    println!("Konfiguration: {}", config::config_path().display());
    println!("Datenbank:     {}", cfg.db_path().display());
    println!("LinkedIn-Version: {}", cfg.linkedin_version);
    println!(
        "Client-ID:     {}",
        if cfg.client_id.is_some() {
            "gesetzt"
        } else {
            "FEHLT"
        }
    );
    for d in cfg.media_dirs() {
        let ok = if d.is_dir() { "" } else { " (existiert nicht)" };
        println!("Medienordner:  {}{ok}", d.display());
    }
    match auth::load_token()? {
        None => println!("Token:         keiner – `linkedin-mcp auth` ausführen"),
        Some(t) => {
            let now = Utc::now();
            if t.is_expired(now) {
                println!(
                    "Token:         abgelaufen am {}",
                    t.expires_at.format("%Y-%m-%d")
                );
            } else {
                println!(
                    "Token:         gültig bis {} ({} Tage)",
                    t.expires_at.format("%Y-%m-%d"),
                    t.days_left(now)
                );
                if let Some(w) = t.expiry_warning(now) {
                    println!("               {w}");
                }
                let api = LinkedIn::new(cfg.linkedin_version.clone());
                match api.userinfo(&t.access_token).await {
                    Ok(p) => println!(
                        "Profil:        {} ({})",
                        p.name.as_deref().unwrap_or("?"),
                        p.urn
                    ),
                    Err(e) => println!("Profil:        Fehler: {e}"),
                }
            }
        }
    }
    Ok(())
}
