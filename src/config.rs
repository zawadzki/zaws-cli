//! What to watch: the portfolio's two Workers, the pages to probe, and the free-plan limits.

use std::process::Command;

pub struct Env {
    pub name: &'static str,
    /// The Worker script and its D1 database share this name (see the portfolio's README).
    pub script: &'static str,
    /// Known up front for production; staging is found from the account's workers.dev subdomain.
    pub url: Option<&'static str>,
}

pub const ENVS: [Env; 2] = [
    Env {
        name: "production",
        script: "zawdam-portfolio",
        url: Some("https://zawdam.dev"),
    },
    Env {
        name: "staging",
        script: "zawdam-portfolio-staging",
        url: None,
    },
];

/// (label, path, expected status). The last one checks that a missing page really answers 404.
pub const CHECKS: &[(&str, &str, u16)] = &[
    ("Home", "/", 200),
    ("Admin login", "/admin/login", 200),
    ("robots.txt", "/robots.txt", 200),
    ("sitemap.xml", "/sitemap.xml", 200),
    ("llms.txt", "/llms.txt", 200),
    ("Missing page", "/portfolio/zaws-health-check", 404),
];

/// Every probe is a real page render on the Worker and counts toward the daily request limit:
/// six pages every 5 minutes is about 1,700 requests a day per environment. `r` probes now.
pub const PROBE_EVERY_SECS: u64 = 300;

/// A probe slower than this counts as slow.
pub const SLOW_MS: u64 = 1500;

// Workers Free and D1 Free limits. Daily ones reset at 00:00 UTC.
pub const WORKER_REQUESTS_PER_DAY: f64 = 100_000.0;
pub const WORKER_CPU_MS: f64 = 10.0;
pub const D1_ROWS_READ_PER_DAY: f64 = 5_000_000.0;
pub const D1_ROWS_WRITTEN_PER_DAY: f64 = 100_000.0;
pub const D1_STORAGE_BYTES: f64 = 5_000_000_000.0;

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

pub fn account_id() -> Option<String> {
    std::env::var("CLOUDFLARE_ACCOUNT_ID")
        .ok()
        .filter(|id| !id.trim().is_empty())
}
