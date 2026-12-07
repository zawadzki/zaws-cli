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
pub fn probe_all(
    agent: &ureq::Agent,
    base: &str,
    access: Option<&(String, String)>,
    mcp_key: Option<&str>,
) -> Vec<Probe> {
    CHECKS
        .iter()
        .map(|&(_, path, expected)| {
            let started = Instant::now();
            let mut locked = false;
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
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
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
        );
        for (probe, (label, _, _)) in probes.iter().zip(crate::config::CHECKS) {
            println!("{label:14} {:?}", probe.result);
            assert!(probe.ok(), "{label} answered {:?}", probe.result);
        }
    }
}
