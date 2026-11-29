use thiserror::Error;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Konfigurationsfehler: {0}")]
    Config(String),

    #[error("Nicht angemeldet oder Token abgelaufen – bitte `linkedin-mcp auth` ausführen.")]
    NotAuthenticated,

    #[error("Keyring-Fehler: {0}")]
    Keyring(String),

    #[error("Datenbankfehler: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("{0}")]
    Invalid(String),

    #[error("Nicht gefunden: {0}")]
    NotFound(String),

    #[error(transparent)]
    Api(#[from] ApiError),

    #[error("E/A-Fehler: {0}")]
    Io(#[from] std::io::Error),

    #[error("Analytics-Export: {0}")]
    Analytics(String),
}

/// Errors from LinkedIn API calls. Messages never contain the access token.
#[derive(Debug, Error)]
pub enum ApiError {
    #[error("LinkedIn: 401 – Token ungültig oder abgelaufen. Bitte `linkedin-mcp auth` ausführen.")]
    Unauthorized,

    #[error(
        "LinkedIn: 403 – Zugriff verweigert. Fehlt in der Developer-App ein Produkt \
         („Share on LinkedIn“, „Sign In with LinkedIn using OpenID Connect“) oder ein Scope \
         (openid profile email w_member_social)? Details: {0}"
    )]
    Forbidden(String),

    #[error("LinkedIn: 422 – Anfrage abgelehnt: {0}")]
    Unprocessable(String),

    #[error(
        "LinkedIn: 429 – Rate-Limit erreicht. Es wird bewusst nicht automatisch wiederholt \
         (Gefahr eines Doppelposts). Später erneut versuchen."
    )]
    RateLimited,

    #[error("LinkedIn: HTTP {status}: {message}")]
    Status { status: u16, message: String },

    #[error("LinkedIn: unerwartete Antwort: {0}")]
    Unexpected(String),

    #[error("Netzwerkfehler: {0}")]
    Transport(String),
}

impl From<reqwest::Error> for ApiError {
    fn from(e: reqwest::Error) -> Self {
        // reqwest errors may contain the URL (never the token); strip it anyway
        // because upload URLs carry signed query parameters.
        ApiError::Transport(e.without_url().to_string())
    }
}
