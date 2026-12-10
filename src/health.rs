//! HTTP probes of the live pages: status and time to the full response.

use std::time::{Duration, Instant};

use crate::config::{CHECKS, MCP_PATH, PROBE_USER_AGENT};

#[derive(Clone)]
pub struct Probe {
    /// Status and milliseconds, or why no answer came.
    pub result: Result<(u16, u64), String>,
    pub expected: u16,
    /// Cloudflare Access sent the probe to its login page: the site is up but private.
    pub locked: bool,
    /// The page cache's answer; None for pages that are never cached.
    pub cache: Option<Cache>,
    /// A miss, and the retry straight after missed too: the page is not being cached.
    pub missed_again: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cache {
    Hit,
    Miss,
    Stale,
}

impl Cache {
    /// OpenNext's header, or Next's when OpenNext sent none.
    fn from_headers(opennext: Option<&str>, nextjs: Option<&str>) -> Option<Cache> {
        match opennext.or(nextjs)?.to_ascii_uppercase().as_str() {
            "HIT" => Some(Cache::Hit),
            "MISS" => Some(Cache::Miss),
            "STALE" => Some(Cache::Stale),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Cache::Hit => "HIT",
            Cache::Miss => "MISS",
            Cache::Stale => "STALE",
        }
    }
}

impl Probe {
    pub fn ok(&self) -> bool {
        matches!(self.result, Ok((status, _)) if status == self.expected)
    }
}

/// An Access redirect points at the team's `*.cloudflareaccess.com` login.
fn is_access_login(status: u16, location: Option<&str>) -> bool {
    (300..400).contains(&status) && location.is_some_and(|l| l.contains(".cloudflareaccess.com/"))
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        // A redirect is an answer worth seeing (a login wall, a moved page), not something to follow.
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(10)))
        .user_agent(PROBE_USER_AGENT)
        .build()
        .into()
}

fn with_access<B>(
    request: ureq::RequestBuilder<B>,
    access: Option<&(String, String)>,
) -> ureq::RequestBuilder<B> {
    match access {
        Some((id, secret)) => request
            .header("CF-Access-Client-Id", id)
            .header("CF-Access-Client-Secret", secret),
        None => request,
    }
}

/// A 200 from the MCP endpoint can still carry a JSON-RPC error; only a tool list counts.
fn mcp_answered(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body).is_ok_and(|v| v["result"]["tools"].is_array())
}

/// `access` is a Cloudflare Access service token (client ID, secret), sent only to this base.
/// `mcp_key` is this environment's MCP API key; without one the MCP check expects a 401.
/// Lazy: each probe runs when the caller asks for it, so results can be shown as they come.
pub fn probe_all(
    agent: &ureq::Agent,
    base: &str,
    access: Option<&(String, String)>,
    mcp_key: Option<&str>,
) -> impl Iterator<Item = Probe> {
    CHECKS.iter().map(move |&(_, path, expected)| {
        let mut first = probe(agent, base, path, expected, access, mcp_key);
        // One miss is normal after a deploy or a clear; a second straight after means no caching.
        if first.cache == Some(Cache::Miss) {
            first.missed_again =
                probe(agent, base, path, expected, access, mcp_key).cache == Some(Cache::Miss);
        }
        first
    })
}

fn probe(
    agent: &ureq::Agent,
    base: &str,
    path: &str,
    expected: u16,
    access: Option<&(String, String)>,
    mcp_key: Option<&str>,
) -> Probe {
    let started = Instant::now();
    let mut locked = false;
    let mut cache = None;
    let mcp = path == MCP_PATH;
    let expected = if mcp && mcp_key.is_none() {
        401
    } else {
        expected
    };
    let url = format!("{base}{path}");
    let call = if mcp {
        let mut request = with_access(agent.post(url), access)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if let Some(key) = mcp_key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        request.send(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
    } else {
        with_access(agent.get(url), access).call()
    };
    let result = call
        .map_err(|err| err.to_string())
        .and_then(|mut response| {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok());
            locked = is_access_login(response.status().as_u16(), location);
            let header = |name| response.headers().get(name).and_then(|v| v.to_str().ok());
            cache = Cache::from_headers(header("x-opennext-cache"), header("x-nextjs-cache"));
            // Read the body so the time covers the whole page, not only the headers.
            let body = response.body_mut().read_to_vec().unwrap_or_default();
            let status = response.status().as_u16();
            if mcp && status == 200 && !mcp_answered(&body) {
                return Err("no tool list".into());
            }
            Ok((status, started.elapsed().as_millis() as u64))
        });
    Probe {
        result,
        expected,
        locked,
        cache,
        missed_again: false,
    }
}

#[cfg(test)]
mod tests {
    use super::Cache;

    #[test]
    fn cache_header_prefers_opennext_and_ignores_case() {
        assert_eq!(
            Cache::from_headers(Some("HIT"), Some("MISS")),
            Some(Cache::Hit)
        );
        assert_eq!(Cache::from_headers(None, Some("stale")), Some(Cache::Stale));
        assert_eq!(Cache::from_headers(Some("miss"), None), Some(Cache::Miss));
        assert_eq!(Cache::from_headers(None, None), None);
    }
    #[test]
    fn mcp_counts_only_a_tool_list() {
        assert!(super::mcp_answered(
            br#"{"result":{"tools":[]},"jsonrpc":"2.0","id":1}"#
        ));
        assert!(!super::mcp_answered(
            br#"{"error":{"code":-32601},"jsonrpc":"2.0","id":1}"#
        ));
        assert!(!super::mcp_answered(b"<html>"));
    }

    #[test]
    fn only_a_redirect_to_access_counts_as_locked() {
        let login = "https://zawdam.cloudflareaccess.com/cdn-cgi/access/login/x";
        assert!(super::is_access_login(302, Some(login)));
        assert!(!super::is_access_login(302, Some("https://zawdam.dev/")));
        assert!(!super::is_access_login(200, Some(login)));
    }

    /// Probes the live site: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_production_answers_as_expected() {
        let probes = super::probe_all(
            &super::agent(),
            "https://zawdam.dev",
            None,
            crate::config::mcp_key("production").as_deref(),
        )
        .collect::<Vec<_>>();
        for (probe, (label, _, _)) in probes.iter().zip(crate::config::CHECKS) {
            println!("{label:14} {:?}", probe.result);
            assert!(probe.ok(), "{label} answered {:?}", probe.result);
        }
        // Home was just probed, so it must now come from the cache.
        let again = super::probe(&super::agent(), "https://zawdam.dev", "/", 200, None, None);
        assert_eq!(again.cache, Some(Cache::Hit));
    }
}
