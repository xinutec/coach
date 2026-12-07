//! Runtime configuration, read from the environment at startup.
//!
//! Secrets (session secret, NC OAuth client) come from the environment so
//! they can be supplied as k8s secrets in deployment and a `.env`-style shell
//! locally. Nothing here is hard-coded.

use anyhow::{Context, Result};

#[derive(Clone, Debug)]
pub struct Config {
    /// MariaDB connection string, e.g. `mysql://coach:pw@host/coach`.
    pub database_url: String,
    /// HMAC key for signing session cookies.
    pub session_secret: String,
    /// Address to bind the HTTP server to.
    pub bind_addr: String,

    /// Base URL of the Nextcloud instance, no trailing slash.
    pub nc_base_url: String,
    /// OAuth2 client registered in NC admin (identity flow).
    pub nc_client_id: String,
    pub nc_client_secret: String,
    /// Must match the redirect URI registered for the OAuth2 client.
    pub nc_redirect_uri: String,

    /// Directory of the built Angular bundle to serve (with SPA fallback). When
    /// unset the server is API-only — e.g. in dev, where `ng serve` proxies.
    pub static_dir: Option<String>,

    /// Directory of the training-library seed bundle (exercises/muscles/
    /// equipment/images), loaded into the DB at boot. Default `data/catalog`
    /// (repo-relative locally; `/app/data/catalog` in the container).
    pub catalog_dir: String,

    /// DEV ONLY. When set, `/dev-login` mints a session for this user id
    /// without Nextcloud. Absent in production → the route 404s. Never set this
    /// in a deployed environment.
    pub dev_login_user: Option<String>,

    /// health-sync integration (optional): health's `/internal/v1`, the token
    /// that names coach to it, and the one user whose data that token reads.
    /// All three set, location auto-detection and biometric readiness are on
    /// for that user; otherwise off (manual location, volume-based deload).
    pub health: Option<HealthLink>,
    /// The commit this image was built from (CI passes it to the Dockerfile, which
    /// puts it in the environment). Served at `/version` so a deploy can prove the
    /// running pod is the commit it pushed. `dev` for a local build. Read at
    /// runtime, not `env!`: a compile-time stamp would invalidate the Rust build
    /// cache on every commit and turn a 30-second CI into a full rebuild.
    pub git_sha: String,
}

/// Health's internal API, as coach reaches it.
#[derive(Clone, Debug)]
pub struct HealthLink {
    /// In-cluster base URL, no trailing slash.
    pub url: String,
    /// `HEALTH_TOKEN`: names coach to health.
    pub token: String,
    /// `HEALTH_USER`: the user health reads for coach's token. Anyone else
    /// signed in to coach gets nothing from health, not this user's data.
    pub user: String,
}

impl HealthLink {
    /// Whether health answers for `user` over this link: only its one user.
    pub fn serves(&self, user: &str) -> bool {
        self.user == user
    }
}

/// All of `HEALTH_INTERNAL_URL`, `HEALTH_TOKEN` and `HEALTH_USER`, or none.
pub fn health_link(
    url: Option<String>,
    token: Option<String>,
    user: Option<String>,
) -> Option<HealthLink> {
    Some(HealthLink {
        url: url?.trim_end_matches('/').to_string(),
        token: token?,
        user: user?,
    })
}

impl Config {
    /// The health link, for `user` only if it is the user health reads.
    pub fn health_for(&self, user: &str) -> Option<&HealthLink> {
        self.health.as_ref().filter(|h| h.serves(user))
    }
}

fn env(key: &str) -> Result<String> {
    std::env::var(key).with_context(|| format!("missing required env var {key}"))
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let nc_base_url = env("NC_BASE_URL")?.trim_end_matches('/').to_string();
        // Fail fast at boot rather than panicking inside the /login handler at
        // request time: identity::authorize_url parses this as a base URL.
        let parsed = url::Url::parse(&nc_base_url)
            .with_context(|| format!("NC_BASE_URL is not a valid URL: {nc_base_url:?}"))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
            anyhow::bail!("NC_BASE_URL must be an http(s) URL with a host: {nc_base_url:?}");
        }
        Ok(Self {
            database_url: env("DATABASE_URL")?,
            session_secret: env("SESSION_SECRET")?,
            bind_addr: env_or("BIND_ADDR", "0.0.0.0:8080"),
            nc_base_url,
            nc_client_id: env("NC_CLIENT_ID")?,
            nc_client_secret: env("NC_CLIENT_SECRET")?,
            nc_redirect_uri: env("NC_REDIRECT_URI")?,
            static_dir: std::env::var("STATIC_DIR").ok(),
            catalog_dir: env_or("CATALOG_DIR", "data/catalog"),
            dev_login_user: std::env::var("DEV_LOGIN_USER").ok(),
            health: health_link(
                std::env::var("HEALTH_INTERNAL_URL").ok(),
                std::env::var("HEALTH_TOKEN").ok(),
                std::env::var("HEALTH_USER").ok(),
            ),
            git_sha: env_or("GIT_SHA", "dev"),
        })
    }
}
