//! HTTP probes of the live pages: status and time to the full response.

use std::time::{Duration, Instant};

use crate::config::CHECKS;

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
        .user_agent("zaws-cloudflare-cli health check")
        .build()
        .into()
}

/// `access` is a Cloudflare Access service token (client ID, secret), sent only to this base.
pub fn probe_all(agent: &ureq::Agent, base: &str, access: Option<&(String, String)>) -> Vec<Probe> {
    CHECKS
        .iter()
        .map(|&(_, path, expected)| {
            let started = Instant::now();
            let mut locked = false;
            let mut request = agent.get(format!("{base}{path}"));
            if let Some((id, secret)) = access {
                request = request
                    .header("CF-Access-Client-Id", id)
                    .header("CF-Access-Client-Secret", secret);
            }
            let result = request
                .call()
                .map(|mut response| {
                    let location = response
                        .headers()
                        .get("location")
                        .and_then(|v| v.to_str().ok());
                    locked = is_access_login(response.status().as_u16(), location);
                    // Read the body so the time covers the whole page, not only the headers.
                    let _ = response.body_mut().read_to_vec();
                    (
                        response.status().as_u16(),
                        started.elapsed().as_millis() as u64,
                    )
                })
                .map_err(|err| err.to_string());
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
        let probes = super::probe_all(&super::agent(), "https://zawdam.dev", None);
        for (probe, (label, _, _)) in probes.iter().zip(crate::config::CHECKS) {
            println!("{label:14} {:?}", probe.result);
            assert!(probe.ok(), "{label} answered {:?}", probe.result);
        }
    }
}
