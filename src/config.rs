//! Configuration: `cookfile.toml`, overridden by `COOKFILE_<SECTION>_<KEY>` environment variables.
//!
//! Load order:
//! 1. Built-in defaults (suitable for local development).
//! 2. The file given by `--config` / `COOKFILE_CONFIG`, or `./cookfile.toml` if it exists.
//! 3. Environment variables, e.g. `COOKFILE_SERVER_BIND`, `COOKFILE_DATABASE_PATH`.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// Config file read from the working directory when no path is given.
pub const DEFAULT_CONFIG_FILE: &str = "cookfile.toml";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub limits: LimitsConfig,
}

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    /// Address to listen on.
    pub bind: SocketAddr,
    /// Externally visible base URL, used to build links (no trailing slash). Its host,
    /// plus loopback names, is the allow-list for the MCP endpoint's Host header.
    pub public_url: String,
    /// Secret for signing web session cookies. Required once web login ships (M5).
    pub cookie_secret: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DatabaseConfig {
    /// Path to the SQLite database file. Created if missing.
    pub path: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsConfig {
    /// Per-member request budget for authenticated endpoints.
    pub requests_per_minute: u32,
    /// Largest Cooklang source accepted by `save_recipe`.
    pub max_recipe_bytes: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 8080)),
            public_url: "http://localhost:8080".to_owned(),
            cookie_secret: None,
        }
    }
}

impl fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerConfig")
            .field("bind", &self.bind)
            .field("public_url", &self.public_url)
            .field(
                "cookie_secret",
                &self.cookie_secret.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            path: PathBuf::from("cookfile.db"),
        }
    }
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            requests_per_minute: 60,
            max_recipe_bytes: 64 * 1024,
        }
    }
}

impl Config {
    /// Load configuration from defaults, an optional file, and the process environment.
    ///
    /// An explicit `path` must exist. Without one, `./cookfile.toml` is used if present.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let default_path = Path::new(DEFAULT_CONFIG_FILE);
        let mut config = match path {
            Some(path) => Self::from_file(path)?,
            None if default_path.exists() => Self::from_file(default_path)?,
            None => Self::default(),
        };
        config.apply_env(|key| std::env::var(key).ok())?;
        config.finish()?;
        Ok(config)
    }

    /// Parse a TOML config file. Does not apply environment overrides.
    pub fn from_file(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config file {}", path.display()))?;
        Self::from_toml(&text).with_context(|| format!("parsing config file {}", path.display()))
    }

    /// Parse TOML text. Unknown keys are rejected so typos fail loudly.
    pub fn from_toml(text: &str) -> Result<Self> {
        Ok(toml::from_str(text)?)
    }

    /// Apply `COOKFILE_<SECTION>_<KEY>` overrides, reading variables through `get`.
    pub fn apply_env(&mut self, get: impl Fn(&str) -> Option<String>) -> Result<()> {
        fn parse<T: std::str::FromStr>(key: &str, value: &str) -> Result<T>
        where
            T::Err: fmt::Display,
        {
            value
                .parse()
                .map_err(|e| anyhow::anyhow!("invalid {key}={value:?}: {e}"))
        }

        if let Some(v) = get("COOKFILE_SERVER_BIND") {
            self.server.bind = parse("COOKFILE_SERVER_BIND", &v)?;
        }
        if let Some(v) = get("COOKFILE_SERVER_PUBLIC_URL") {
            self.server.public_url = v;
        }
        if let Some(v) = get("COOKFILE_SERVER_COOKIE_SECRET") {
            self.server.cookie_secret = Some(v);
        }
        if let Some(v) = get("COOKFILE_DATABASE_PATH") {
            self.database.path = PathBuf::from(v);
        }
        if let Some(v) = get("COOKFILE_LIMITS_REQUESTS_PER_MINUTE") {
            self.limits.requests_per_minute = parse("COOKFILE_LIMITS_REQUESTS_PER_MINUTE", &v)?;
        }
        if let Some(v) = get("COOKFILE_LIMITS_MAX_RECIPE_BYTES") {
            self.limits.max_recipe_bytes = parse("COOKFILE_LIMITS_MAX_RECIPE_BYTES", &v)?;
        }
        Ok(())
    }

    /// Validate and normalize after all sources are applied.
    pub fn finish(&mut self) -> Result<()> {
        let url = self.server.public_url.trim().trim_end_matches('/');
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            bail!(
                "server.public_url must start with http:// or https:// (got {:?})",
                self.server.public_url
            );
        }
        self.server.public_url = url.to_owned();

        if self
            .server
            .cookie_secret
            .as_deref()
            .is_some_and(str::is_empty)
        {
            self.server.cookie_secret = None;
        }
        if self.limits.requests_per_minute == 0 {
            bail!("limits.requests_per_minute must be greater than 0");
        }
        if self.limits.max_recipe_bytes == 0 {
            bail!("limits.max_recipe_bytes must be greater than 0");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn defaults_are_local_dev_friendly() {
        let mut config = Config::default();
        config.finish().unwrap();
        assert_eq!(config.server.bind.to_string(), "127.0.0.1:8080");
        assert_eq!(config.server.public_url, "http://localhost:8080");
        assert_eq!(config.database.path, PathBuf::from("cookfile.db"));
        assert_eq!(config.limits.requests_per_minute, 60);
        assert_eq!(config.limits.max_recipe_bytes, 65536);
    }

    #[test]
    fn file_values_override_defaults_and_missing_keys_keep_defaults() {
        let config = Config::from_toml(
            r#"
            [server]
            bind = "0.0.0.0:9000"

            [database]
            path = "/data/cookfile.db"
            "#,
        )
        .unwrap();
        assert_eq!(config.server.bind.to_string(), "0.0.0.0:9000");
        assert_eq!(config.server.public_url, "http://localhost:8080");
        assert_eq!(config.database.path, PathBuf::from("/data/cookfile.db"));
        assert_eq!(config.limits.requests_per_minute, 60);
    }

    #[test]
    fn example_file_parses_and_matches_defaults() {
        let mut example = Config::from_toml(include_str!("../cookfile.example.toml")).unwrap();
        example.finish().unwrap();
        let mut defaults = Config::default();
        defaults.finish().unwrap();
        assert_eq!(format!("{example:?}"), format!("{defaults:?}"));
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let err = Config::from_toml("[server]\nbnid = \"0.0.0.0:1\"\n").unwrap_err();
        assert!(err.to_string().contains("bnid"), "{err}");
    }

    #[test]
    fn env_overrides_file() {
        let env: HashMap<&str, &str> = [
            ("COOKFILE_SERVER_BIND", "0.0.0.0:8081"),
            ("COOKFILE_SERVER_PUBLIC_URL", "https://cook.example.com/"),
            ("COOKFILE_SERVER_COOKIE_SECRET", "s3cret"),
            ("COOKFILE_DATABASE_PATH", "/tmp/x.db"),
            ("COOKFILE_LIMITS_REQUESTS_PER_MINUTE", "120"),
            ("COOKFILE_LIMITS_MAX_RECIPE_BYTES", "1024"),
        ]
        .into();
        let mut config = Config::from_toml("[server]\nbind = \"127.0.0.1:1\"\n").unwrap();
        config
            .apply_env(|k| env.get(k).map(|v| (*v).to_owned()))
            .unwrap();
        config.finish().unwrap();
        assert_eq!(config.server.bind.to_string(), "0.0.0.0:8081");
        assert_eq!(config.server.public_url, "https://cook.example.com");
        assert_eq!(config.server.cookie_secret.as_deref(), Some("s3cret"));
        assert_eq!(config.database.path, PathBuf::from("/tmp/x.db"));
        assert_eq!(config.limits.requests_per_minute, 120);
        assert_eq!(config.limits.max_recipe_bytes, 1024);
    }

    #[test]
    fn bad_env_value_names_the_variable() {
        let mut config = Config::default();
        let err = config
            .apply_env(|k| (k == "COOKFILE_SERVER_BIND").then(|| "nope".to_owned()))
            .unwrap_err();
        assert!(err.to_string().contains("COOKFILE_SERVER_BIND"), "{err}");
    }

    #[test]
    fn public_url_must_be_http() {
        let mut config = Config::default();
        config.server.public_url = "cook.example.com".into();
        assert!(config.finish().is_err());
    }

    #[test]
    fn debug_output_redacts_cookie_secret() {
        let mut config = Config::default();
        config.server.cookie_secret = Some("hunter2".into());
        let debug = format!("{config:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("[redacted]"), "{debug}");
    }
}
