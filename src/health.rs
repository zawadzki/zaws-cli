//! HTTP probes of the live pages: status and time to the full response.

use std::time::{Duration, Instant};

use crate::config::CHECKS;

#[derive(Clone)]
pub struct Probe {
    /// Status and milliseconds, or why no answer came.
    pub result: Result<(u16, u64), String>,
    pub expected: u16,
}

impl Probe {
    pub fn ok(&self) -> bool {
        matches!(self.result, Ok((status, _)) if status == self.expected)
    }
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

pub fn probe_all(agent: &ureq::Agent, base: &str) -> Vec<Probe> {
    CHECKS
        .iter()
        .map(|&(_, path, expected)| {
            let started = Instant::now();
            let result = agent
                .get(format!("{base}{path}"))
                .call()
                .map(|mut response| {
                    // Read the body so the time covers the whole page, not only the headers.
                    let _ = response.body_mut().read_to_vec();
                    (
                        response.status().as_u16(),
                        started.elapsed().as_millis() as u64,
                    )
                })
                .map_err(|err| err.to_string());
            Probe { result, expected }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    /// Probes the live site: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_production_answers_as_expected() {
        let probes = super::probe_all(&super::agent(), "https://zawdam.dev");
        for (probe, (label, _, _)) in probes.iter().zip(crate::config::CHECKS) {
            println!("{label:14} {:?}", probe.result);
            assert!(probe.ok(), "{label} answered {:?}", probe.result);
        }
    }
}
