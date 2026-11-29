//! OAuth 2.0 authorization-code flow with a local callback, and token storage
//! in the system keyring.

use std::time::Duration;

use chrono::{DateTime, Utc};
use oauth2::basic::BasicClient;
use oauth2::{
    AuthType, AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, RedirectUrl, Scope,
    TokenResponse, TokenUrl,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::config::Config;
use crate::error::{Error, Result};

pub const AUTH_URL: &str = "https://www.linkedin.com/oauth/v2/authorization";
pub const TOKEN_URL: &str = "https://www.linkedin.com/oauth/v2/accessToken";
pub const SCOPES: &[&str] = &["openid", "profile", "email", "w_member_social"];

const KEYRING_SERVICE: &str = "linkedin-mcp";
const KEYRING_TOKEN: &str = "access-token";
const KEYRING_SECRET: &str = "client-secret";
/// Environment variable that may hold the client secret instead of the keyring.
pub const SECRET_ENV: &str = "LINKEDIN_CLIENT_SECRET";

/// Tokens expiring within this window cause a warning in every tool result.
pub const EXPIRY_WARNING_DAYS: i64 = 7;
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Serialize, Deserialize)]
pub struct Token {
    pub access_token: String,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub scope: Option<String>,
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Token")
            .field("access_token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("scope", &self.scope)
            .finish()
    }
}

impl Token {
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        now >= self.expires_at
    }

    pub fn days_left(&self, now: DateTime<Utc>) -> i64 {
        (self.expires_at - now).num_days()
    }

    /// Warning text if the token expires soon, `None` otherwise.
    pub fn expiry_warning(&self, now: DateTime<Utc>) -> Option<String> {
        if self.is_expired(now) {
            Some("Token abgelaufen – `linkedin-mcp auth` ausführen.".into())
        } else if self.expires_at - now <= chrono::Duration::days(EXPIRY_WARNING_DAYS) {
            Some(format!(
                "Token läuft am {} ab (in {} Tag(en)) – rechtzeitig `linkedin-mcp auth` ausführen.",
                self.expires_at.format("%Y-%m-%d"),
                self.days_left(now)
            ))
        } else {
            None
        }
    }
}

fn entry(user: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, user).map_err(|e| Error::Keyring(e.to_string()))
}

fn get_entry(user: &str) -> Result<Option<String>> {
    match entry(user)?.get_password() {
        Ok(s) => Ok(Some(s)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(Error::Keyring(e.to_string())),
    }
}

pub fn load_token() -> Result<Option<Token>> {
    match get_entry(KEYRING_TOKEN)? {
        Some(s) => serde_json::from_str(&s)
            .map(Some)
            .map_err(|_| Error::Keyring("gespeicherter Token ist unlesbar".into())),
        None => Ok(None),
    }
}

pub fn store_token(t: &Token) -> Result<()> {
    let s = serde_json::to_string(t).expect("token serializes");
    entry(KEYRING_TOKEN)?
        .set_password(&s)
        .map_err(|e| Error::Keyring(e.to_string()))
}

pub fn delete_token() -> Result<()> {
    match entry(KEYRING_TOKEN)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(Error::Keyring(e.to_string())),
    }
}

/// Client secret from the environment, the keyring, or (interactively) the user.
fn client_secret(interactive: bool) -> Result<String> {
    if let Ok(s) = std::env::var(SECRET_ENV)
        && !s.is_empty()
    {
        return Ok(s);
    }
    if let Some(s) = get_entry(KEYRING_SECRET)? {
        return Ok(s);
    }
    if !interactive {
        return Err(Error::Config("Client-Secret fehlt".into()));
    }
    let s = rpassword::prompt_password(
        "Client Secret der LinkedIn-App (wird im Keyring gespeichert): ",
    )?;
    let s = s.trim().to_string();
    if s.is_empty() {
        return Err(Error::Config("kein Client-Secret eingegeben".into()));
    }
    entry(KEYRING_SECRET)?
        .set_password(&s)
        .map_err(|e| Error::Keyring(e.to_string()))?;
    Ok(s)
}

/// Run the interactive OAuth flow and store the resulting token.
pub async fn run_auth_flow(cfg: &Config, open_browser: bool) -> Result<Token> {
    let client_id = cfg.client_id.clone().ok_or_else(|| {
        Error::Config(format!(
            "`client_id` fehlt in {}. Beispiel:\n{}",
            crate::config::config_path().display(),
            crate::config::EXAMPLE_CONFIG
        ))
    })?;
    let secret = client_secret(true)?;

    let client = BasicClient::new(ClientId::new(client_id))
        .set_client_secret(ClientSecret::new(secret))
        .set_auth_uri(AuthUrl::new(AUTH_URL.into()).expect("valid url"))
        .set_token_uri(TokenUrl::new(TOKEN_URL.into()).expect("valid url"))
        .set_redirect_uri(
            RedirectUrl::new(cfg.redirect_uri()).map_err(|e| Error::Config(e.to_string()))?,
        )
        // LinkedIn expects client_id/client_secret in the request body.
        .set_auth_type(AuthType::RequestBody);

    let (auth_url, csrf) = client
        .authorize_url(CsrfToken::new_random)
        .add_scopes(SCOPES.iter().map(|s| Scope::new(s.to_string())))
        .url();

    // Bind before showing the URL so the callback can't race us.
    let listener = TcpListener::bind(("127.0.0.1", cfg.redirect_port)).await?;

    eprintln!("Bitte im Browser bei LinkedIn anmelden und den Zugriff erlauben:\n\n  {auth_url}\n");
    if open_browser {
        let _ = std::process::Command::new("xdg-open")
            .arg(auth_url.as_str())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    let code = tokio::time::timeout(
        CALLBACK_TIMEOUT,
        wait_for_callback(&listener, csrf.secret()),
    )
    .await
    .map_err(|_| Error::Invalid("Keine Antwort von LinkedIn innerhalb von 5 Minuten.".into()))??;

    let http = oauth2::reqwest::ClientBuilder::new()
        // Don't follow redirects (SSRF protection, as recommended by oauth2).
        .redirect(oauth2::reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| Error::Invalid(e.to_string()))?;
    let resp = client
        .exchange_code(AuthorizationCode::new(code))
        .request_async(&http)
        .await
        .map_err(|e| {
            Error::Invalid(format!(
                "Token-Austausch fehlgeschlagen: {}",
                describe_token_error(&e)
            ))
        })?;

    let expires_in = resp
        .expires_in()
        .unwrap_or(Duration::from_secs(60 * 24 * 3600));
    let token = Token {
        access_token: resp.access_token().secret().clone(),
        expires_at: Utc::now() + chrono::Duration::from_std(expires_in).unwrap_or_default(),
        scope: resp
            .scopes()
            .map(|s| s.iter().map(|x| x.as_str()).collect::<Vec<_>>().join(" ")),
    };
    store_token(&token)?;
    Ok(token)
}

fn describe_token_error<RE: std::error::Error + 'static>(
    e: &oauth2::RequestTokenError<RE, oauth2::basic::BasicErrorResponse>,
) -> String {
    match e {
        oauth2::RequestTokenError::ServerResponse(r) => {
            let mut s = r.error().to_string();
            if let Some(d) = r.error_description() {
                s.push_str(": ");
                s.push_str(d);
            }
            s
        }
        oauth2::RequestTokenError::Request(_) => "Netzwerkfehler".into(),
        oauth2::RequestTokenError::Parse(_, _) => "unerwartete Antwort von LinkedIn".into(),
        oauth2::RequestTokenError::Other(s) => s.clone(),
    }
}

/// Accept connections until a request to `/callback` arrives; validate `state`.
async fn wait_for_callback(listener: &TcpListener, expected_state: &str) -> Result<String> {
    loop {
        let (mut sock, _) = listener.accept().await?;
        let mut buf = vec![0u8; 8192];
        let n = sock.read(&mut buf).await?;
        let req = String::from_utf8_lossy(&buf[..n]);
        let target = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("")
            .to_string();
        let Ok(url) = url::Url::parse(&format!("http://localhost{target}")) else {
            respond(&mut sock, 400, "Ungültige Anfrage").await;
            continue;
        };
        if url.path() != "/callback" {
            respond(&mut sock, 404, "Nicht gefunden").await;
            continue;
        }
        let param = |k: &str| {
            url.query_pairs()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.into_owned())
        };
        if param("state").as_deref() != Some(expected_state) {
            respond(
                &mut sock,
                400,
                "Ungültiger state-Parameter – Anmeldung abgebrochen.",
            )
            .await;
            return Err(Error::Invalid(
                "OAuth-Callback mit falschem state-Parameter (möglicher CSRF-Versuch).".into(),
            ));
        }
        if let Some(err) = param("error") {
            let desc = param("error_description").unwrap_or_default();
            respond(
                &mut sock,
                400,
                "Anmeldung abgelehnt. Das Fenster kann geschlossen werden.",
            )
            .await;
            return Err(Error::Invalid(format!(
                "LinkedIn hat die Anmeldung abgelehnt: {err} {desc}"
            )));
        }
        let Some(code) = param("code") else {
            respond(&mut sock, 400, "Kein Code erhalten").await;
            return Err(Error::Invalid("OAuth-Callback ohne `code`".into()));
        };
        respond(
            &mut sock,
            200,
            "Anmeldung erfolgreich. Das Fenster kann geschlossen werden.",
        )
        .await;
        return Ok(code);
    }
}

async fn respond(sock: &mut tokio::net::TcpStream, status: u16, msg: &str) {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let body =
        format!("<!doctype html><meta charset=utf-8><title>linkedin-mcp</title><p>{msg}</p>");
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = sock.write_all(resp.as_bytes()).await;
    let _ = sock.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_token() {
        let t = Token {
            access_token: "SECRET123".into(),
            expires_at: Utc::now(),
            scope: None,
        };
        assert!(!format!("{t:?}").contains("SECRET123"));
    }

    #[test]
    fn expiry_warning_window() {
        let now = Utc::now();
        let mk = |days| Token {
            access_token: String::new(),
            expires_at: now + chrono::Duration::days(days),
            scope: None,
        };
        assert!(mk(30).expiry_warning(now).is_none());
        assert!(mk(6).expiry_warning(now).is_some());
        assert!(mk(-1).expiry_warning(now).unwrap().contains("abgelaufen"));
    }

    #[tokio::test]
    async fn callback_checks_state() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = tokio::spawn(async move {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            s.write_all(b"GET /favicon.ico HTTP/1.1\r\n\r\n")
                .await
                .unwrap();
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            s.write_all(b"GET /callback?code=abc&state=good HTTP/1.1\r\n\r\n")
                .await
                .unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        });
        let code = wait_for_callback(&listener, "good").await.unwrap();
        assert_eq!(code, "abc");
        assert!(client.await.unwrap().starts_with("HTTP/1.1 200"));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            s.write_all(b"GET /callback?code=abc&state=evil HTTP/1.1\r\n\r\n")
                .await
                .unwrap();
        });
        assert!(wait_for_callback(&listener, "good").await.is_err());
    }
}
