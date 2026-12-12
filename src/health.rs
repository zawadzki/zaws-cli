//! HTTP probes of the live pages, including content and response timings.

use std::time::{Duration, Instant};

use crate::config::{CHECKS, MCP_PATH, PROBE_USER_AGENT};

#[derive(Clone)]
pub struct Probe {
    /// Status and milliseconds, or why no answer came.
    pub result: Result<(u16, u64), String>,
    /// ureq returns when headers are available. This is an upper bound on first-byte time.
    pub headers_ms: Option<u64>,
    pub expected: u16,
    pub issue: Option<String>,
    pub content: crate::content::Content,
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
        self.issue.is_none() && matches!(self.result, Ok((status, _)) if status == self.expected)
    }

    /// Why the probe failed, without the page's label. None when it passed.
    pub fn problem(&self) -> Option<String> {
        if self.ok() {
            return None;
        }
        Some(match (&self.result, &self.issue) {
            (Ok((status, _)), Some(reason)) => format!("HTTP {status} · {reason}"),
            (Ok((status, _)), None) => format!("HTTP {status} · expected {}", self.expected),
            (Err(_), _) => "down".to_owned(),
        })
    }
}

/// An Access redirect points at the team's `*.cloudflareaccess.com` login.
fn is_access_login(status: u16, location: Option<&str>) -> bool {
    (300..400).contains(&status)
        && location
            .and_then(|l| l.parse::<ureq::http::Uri>().ok())
            .is_some_and(|url| {
                url.scheme_str() == Some("https")
                    && url
                        .host()
                        .is_some_and(|h| h.ends_with(".cloudflareaccess.com"))
            })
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

/// `access` is a Cloudflare Access service token (client ID, secret), sent only to this base.
/// `mcp_key` is this environment's MCP API key; without one the MCP check expects a 401.
/// Lazy: each probe runs when the caller asks for it, so results can be shown as they come.
pub fn probe_all(
    agent: &ureq::Agent,
    base: &str,
    access: Option<&(String, String)>,
    mcp_key: Option<&str>,
) -> impl Iterator<Item = Probe> {
    let mut latest = None;
    CHECKS.iter().map(move |&(_, path, expected)| {
        let mut first = probe(agent, base, path, expected, access, mcp_key);
        // One miss is normal after a deploy or a clear; a second straight after means no caching.
        if first.cache == Some(Cache::Miss) {
            first.missed_again =
                probe(agent, base, path, expected, access, mcp_key).cache == Some(Cache::Miss);
        }
        if path == "/blog" {
            latest = first.content.latest_article.clone();
        } else if path == "/sitemap.xml"
            && first.ok()
            && latest.is_some()
            && latest != first.content.latest_article
        {
            first.issue = Some(
                if first.content.latest_article.is_none() {
                    "latest post missing from sitemap"
                } else {
                    "Blog and sitemap disagree on newest post"
                }
                .into(),
            );
        }
        first
    })
}

pub fn probe(
    agent: &ureq::Agent,
    base: &str,
    path: &str,
    expected: u16,
    access: Option<&(String, String)>,
    mcp_key: Option<&str>,
) -> Probe {
    let started = Instant::now();
    let mut headers_ms = None;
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
    let mut issue = None;
    let mut content = crate::content::Content::default();
    let result = call.map_err(|err| err.to_string()).map(|mut response| {
        headers_ms = Some(started.elapsed().as_millis() as u64);
        let status = response.status().as_u16();
        let header = |name| response.headers().get(name).and_then(|v| v.to_str().ok());
        locked = base == crate::config::ENVS[1].url && is_access_login(status, header("location"));
        cache = Cache::from_headers(header("x-opennext-cache"), header("x-nextjs-cache"));
        let body = response.body_mut().read_to_vec();
        let elapsed = started.elapsed().as_millis() as u64;
        if !locked && status == expected && expected != 401 {
            match body
                .map_err(|_| "body read failed".to_owned())
                .and_then(|body| crate::content::validate(path, &body))
            {
                Ok(value) => content = value,
                Err(reason) => issue = Some(reason),
            }
        }
        (status, elapsed)
    });
    Probe {
        result,
        headers_ms,
        issue,
        content,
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
    fn headers_arrive_before_the_body_and_validation_keeps_the_status() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            for line in BufReader::new(&socket).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n")
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
            socket.write_all(b"Error").unwrap();
        });
        let result = super::probe(&super::agent(), &base, "/", 200, None, None);
        worker.join().unwrap();
        assert!(!result.ok());
        assert_eq!(result.issue.as_deref(), Some("wrong title"));
        let (status, total) = result.result.unwrap();
        assert_eq!(status, 200);
        assert!(total > result.headers_ms.unwrap());
    }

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
    fn only_a_redirect_to_access_counts_as_locked() {
        let login = "https://zawdam.cloudflareaccess.com/cdn-cgi/access/login/x";
        assert!(super::is_access_login(302, Some(login)));
        assert!(!super::is_access_login(302, Some("https://zawdam.dev/")));
        assert!(!super::is_access_login(200, Some(login)));
        assert!(!super::is_access_login(
            302,
            Some("https://example.org/a.cloudflareaccess.com/")
        ));
    }

    #[test]
    #[ignore]
    fn live_staging_answers_or_requires_access() {
        let key = crate::config::mcp_key("staging");
        let access = crate::config::access_token();
        let mut failed = Vec::new();
        for (probe, (label, _, _)) in super::probe_all(
            &super::agent(),
            crate::config::ENVS[1].url,
            access.as_ref(),
            key.as_deref(),
        )
        .zip(crate::config::CHECKS)
        {
            println!(
                "{label:14} {:?} locked={} {:?}",
                probe.result, probe.locked, probe.issue
            );
            if !probe.locked && !probe.ok() {
                failed.push(label);
            }
        }
        assert!(failed.is_empty(), "failed checks: {failed:?}");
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
            println!("{label:14} {:?} {:?}", probe.result, probe.issue);
            assert!(
                probe.ok(),
                "{label} answered {:?} {:?}",
                probe.result,
                probe.issue
            );
        }
        // Home was just probed, so it must now come from the cache.
        let again = super::probe(&super::agent(), "https://zawdam.dev", "/", 200, None, None);
        assert_eq!(again.cache, Some(Cache::Hit));
    }
}
