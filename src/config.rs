//! What to watch: the portfolio's two Workers, the pages to probe, and the Paid plan's included usage.

use std::process::Command;

pub struct Env {
    pub name: &'static str,
    /// The Worker script and its D1 database share this name (see the portfolio's README).
    pub script: &'static str,
    /// The custom domain. workers.dev is off for both Workers.
    pub url: &'static str,
    /// Seconds between page probes. `r` probes every environment now.
    pub probe_every_secs: u64,
}

pub const ENVS: [Env; 2] = [
    Env {
        name: "production",
        script: "zawdam-portfolio",
        url: "https://zawdam.dev",
        probe_every_secs: 10 * 60,
    },
    Env {
        name: "staging",
        script: "zawdam-portfolio-staging",
        url: "https://staging.zawdam.dev",
        probe_every_secs: 5 * 60 * 60,
    },
];

/// Preview pages deliberately point to the public site too.
pub const SITE_ORIGIN: &str = ENVS[0].url;
pub const HOME_TITLE: &str = "Damian Zawadzki — Full-stack Dev.";
pub const MCP_TOOLS: &[&str] = &["findProjects", "findPosts", "findHomepage", "uploadMedia"];

/// (label, path, expected status). Content checks live in content.rs.
pub const CHECKS: &[(&str, &str, u16)] = &[
    ("Home", "/", 200),
    ("Blog", "/blog", 200),
    ("Admin login", "/admin/login", 200),
    ("robots.txt", "/robots.txt", 200),
    ("sitemap.xml", "/sitemap.xml", 200),
    ("llms.txt", "/llms.txt", 200),
    ("Missing page", "/portfolio/zaws-health-check", 404),
    // Probed with an MCP `tools/list` call; see `health::probe_all`. 401 without a key.
    ("MCP", MCP_PATH, 200),
];

pub const MCP_PATH: &str = "/api/mcp";

// Every probe is a real page render on the Worker and counts toward its requests and CPU time:
// eight pages every 10 minutes is about 1,150 requests a day on production, every 5 hours about 38 on staging.
// A cached page that misses is probed once more.

/// Page probe intervals `p` steps through on the Overview. Each environment starts at its
/// `probe_every_secs`, which must be one of these.
pub const PROBE_STEPS: [(u64, &str); 5] = [
    (60, "1m"),
    (300, "5m"),
    (600, "10m"),
    (3600, "1h"),
    (18000, "5h"),
];

/// Workers Logs events fetched per refresh (the API allows up to 2,000). A full list covers
/// less than 24 hours, and the titles then say so.
pub const LOG_LIMIT: usize = 500;

/// Minimum requests on each side of a deployment before warning.
pub fn deploy_min_requests() -> u64 {
    std::env::var("ZAWS_DEPLOY_MIN_REQUESTS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(100)
}

/// A share of failed requests above this lowers health and reddens a Traffic hour.
pub const ERROR_SHARE: f64 = 0.01;

/// A probe slower than this counts as slow.
pub const SLOW_MS: u64 = 1500;

// Workers Paid: usage included each month, account-wide, before overage is billed.
// Months here are calendar months in UTC, which may not match the billing cycle.
pub const INCLUDED_REQUESTS: f64 = 10_000_000.0;
pub const INCLUDED_CPU_MS: f64 = 30_000_000.0;
pub const INCLUDED_D1_ROWS_READ: f64 = 25_000_000_000.0;
pub const INCLUDED_D1_ROWS_WRITTEN: f64 = 50_000_000.0;
pub const INCLUDED_D1_STORAGE_BYTES: f64 = 5_000_000_000.0;

/// CPU bars fill at these many milliseconds. The Paid limit (30 s per request) would leave them empty.
pub const CPU_SCALE_MS: f64 = 100.0;
/// The slowest 1% (cold starts, admin) run far above the median; red past ~1.7 s is worth a look.
pub const CPU_P99_SCALE_MS: f64 = 2000.0;

/// Sent with every page probe, so Workers Logs can tell our probes from visitors.
pub const PROBE_USER_AGENT: &str = "zaws-cloudflare-cli health check";

pub const KEYCHAIN_SERVICE: &str = "zaws-cloudflare-cli";

/// The token comes from CLOUDFLARE_API_TOKEN, or from the macOS Keychain so it never sits in a file.
pub fn token() -> Option<String> {
    if let Ok(token) = std::env::var("CLOUDFLARE_API_TOKEN")
        && !token.trim().is_empty()
    {
        return Some(token.trim().to_owned());
    }
    keychain(KEYCHAIN_SERVICE)
}

fn keychain(service: &str) -> Option<String> {
    let out = Command::new("security")
        .args(["find-generic-password", "-s", service, "-w"])
        .output()
        .ok()?;
    let value = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !value.is_empty()).then_some(value)
}

/// A Cloudflare Access service token for staging, so probes reach the pages behind the login.
/// From CF_ACCESS_CLIENT_ID and CF_ACCESS_CLIENT_SECRET, or the Keychain items
/// `zaws-cloudflare-cli-access-id` and `zaws-cloudflare-cli-access-secret`.
pub fn access_token() -> Option<(String, String)> {
    let pick = |var: &str, item: &str| {
        std::env::var(var)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| keychain(&format!("{KEYCHAIN_SERVICE}-{item}")))
    };
    Some((
        pick("CF_ACCESS_CLIENT_ID", "access-id")?,
        pick("CF_ACCESS_CLIENT_SECRET", "access-secret")?,
    ))
}

/// A portfolio MCP API key (Payload → Accounts → API keys) for one environment, from
/// ZAWS_MCP_KEY_PRODUCTION / ZAWS_MCP_KEY_STAGING or the Keychain item `zaws-cloudflare-cli-mcp-<env>`.
pub fn mcp_key(env: &str) -> Option<String> {
    std::env::var(format!("ZAWS_MCP_KEY_{}", env.to_uppercase()))
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| keychain(&format!("{KEYCHAIN_SERVICE}-mcp-{env}")))
}

pub fn account_id() -> Option<String> {
    std::env::var("CLOUDFLARE_ACCOUNT_ID")
        .ok()
        .filter(|id| !id.trim().is_empty())
}
