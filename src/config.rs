//! Configuration (`~/.config/linkedin-mcp/config.toml`) and data paths.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{Error, Result};

/// Default `LinkedIn-Version` header (YYYYMM). Versions expire after ~12 months,
/// so this must be bumped regularly or overridden in the config file.
pub const DEFAULT_LINKEDIN_VERSION: &str = "202610";
pub const DEFAULT_REDIRECT_PORT: u16 = 8787;
const DEFAULT_MEDIA_DIR: &str = "~/Dokumente/fumiX/Marketing/articles";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Client ID of the LinkedIn developer app.
    #[serde(default)]
    pub client_id: Option<String>,
    /// Value of the `LinkedIn-Version` header (YYYYMM).
    #[serde(default = "default_version")]
    pub linkedin_version: String,
    /// Directories from which images/thumbnails may be read.
    #[serde(default = "default_media_dirs")]
    pub media_dirs: Vec<String>,
    /// Port of the local OAuth callback (`http://localhost:<port>/callback`).
    #[serde(default = "default_port")]
    pub redirect_port: u16,
    /// Override for the SQLite database location.
    #[serde(default)]
    pub db_path: Option<String>,
}

fn default_version() -> String {
    DEFAULT_LINKEDIN_VERSION.to_string()
}
fn default_media_dirs() -> Vec<String> {
    vec![DEFAULT_MEDIA_DIR.to_string()]
}
fn default_port() -> u16 {
    DEFAULT_REDIRECT_PORT
}

impl Default for Config {
    fn default() -> Self {
        Self {
            client_id: None,
            linkedin_version: default_version(),
            media_dirs: default_media_dirs(),
            redirect_port: default_port(),
            db_path: None,
        }
    }
}

impl Config {
    /// Load the config file; a missing file yields the defaults.
    pub fn load() -> Result<Self> {
        Self::load_from(&config_path())
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let cfg: Config = match std::fs::read_to_string(path) {
            Ok(s) => {
                toml::from_str(&s).map_err(|e| Error::Config(format!("{}: {e}", path.display())))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(Error::Config(format!("{}: {e}", path.display()))),
        };
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        let v = &self.linkedin_version;
        if v.len() != 6 || !v.chars().all(|c| c.is_ascii_digit()) {
            return Err(Error::Config(format!(
                "linkedin_version muss das Format YYYYMM haben, ist aber {v:?}"
            )));
        }
        Ok(())
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://localhost:{}/callback", self.redirect_port)
    }

    pub fn media_dirs(&self) -> Vec<PathBuf> {
        self.media_dirs.iter().map(|d| expand_tilde(d)).collect()
    }

    pub fn db_path(&self) -> PathBuf {
        match &self.db_path {
            Some(p) => expand_tilde(p),
            None => data_dir().join("db.sqlite"),
        }
    }
}

pub fn config_path() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config")
        .join("linkedin-mcp")
        .join("config.toml")
}

pub fn data_dir() -> PathBuf {
    xdg_dir("XDG_DATA_HOME", ".local/share").join("linkedin-mcp")
}

fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home().join(fallback),
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_tilde(p: &str) -> PathBuf {
    if p == "~" {
        home()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(p)
    }
}

pub const EXAMPLE_CONFIG: &str = r#"# ~/.config/linkedin-mcp/config.toml
client_id = "<Client ID der LinkedIn-App>"
linkedin_version = "202610"
media_dirs = ["~/Dokumente/fumiX/Marketing/articles"]
redirect_port = 8787
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example_and_defaults() {
        let cfg: Config = toml::from_str(EXAMPLE_CONFIG).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.redirect_uri(), "http://localhost:8787/callback");
        let empty: Config = toml::from_str("").unwrap();
        assert_eq!(empty.linkedin_version, DEFAULT_LINKEDIN_VERSION);
        assert_eq!(empty.media_dirs.len(), 1);
    }

    #[test]
    fn rejects_bad_version() {
        let cfg: Config = toml::from_str("linkedin_version = \"2026-10\"").unwrap();
        assert!(cfg.validate().is_err());
    }
}
