use thiserror::Error;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Not logged in or token expired – please run `linkedin-mcp auth`.")]
    NotAuthenticated,

    #[error("Keyring error: {0}")]
    Keyring(String),

    #[error("Database error: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("{0}")]
    Invalid(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error(transparent)]
    Api(#[from] ApiError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Analytics export: {0}")]
    Analytics(String),
}

/// Errors from LinkedIn API calls. Messages never contain the access token.
#[derive(Debug, Error)]
pub enum ApiError {
    #[error("LinkedIn: 401 – token invalid or expired. Please run `linkedin-mcp auth`.")]
    Unauthorized,

    #[error(
        "LinkedIn: 403 – access denied. Is a product (\"Share on LinkedIn\", \
         \"Sign In with LinkedIn using OpenID Connect\") or a scope \
         (openid profile email w_member_social) missing in the developer app? Details: {0}"
    )]
    Forbidden(String),

    #[error("LinkedIn: 422 – request rejected: {0}")]
    Unprocessable(String),

    #[error(
        "LinkedIn: 429 – rate limit reached. Deliberately not retried automatically \
         (risk of a duplicate post). Try again later."
    )]
    RateLimited,

    #[error("LinkedIn: HTTP {status}: {message}")]
    Status { status: u16, message: String },

    #[error("LinkedIn: unexpected response: {0}")]
    Unexpected(String),

    #[error("Network error: {0}")]
    Transport(String),
}

impl From<reqwest::Error> for ApiError {
    fn from(e: reqwest::Error) -> Self {
        // reqwest errors may contain the URL (never the token); strip it anyway
        // because upload URLs carry signed query parameters.
        ApiError::Transport(e.without_url().to_string())
    }
}
