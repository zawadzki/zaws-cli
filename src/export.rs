//! Local JSON Lines export. Never serialize a raw event or arbitrary log text.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

use chrono::Utc;
use serde_json::json;

use crate::cf::LogEvent;

pub struct Export {
    pub name: String,
    pub count: usize,
    data: Vec<u8>,
}

fn group<'a>(groups: &mut HashMap<&'a str, usize>, key: Option<&'a str>) -> Option<usize> {
    let key = key.filter(|value| !value.trim().is_empty())?;
    let next = groups.len() + 1;
    Some(*groups.entry(key).or_insert(next))
}

impl Export {
    /// Freeze the exact filtered rows before asking for confirmation.
    pub fn prepare(env: &str, events: &[&LogEvent]) -> Option<Self> {
        if events.is_empty() {
            return None;
        }
        let mut requests = HashMap::new();
        let mut messages = HashMap::new();
        let mut data = Vec::new();
        for e in events {
            let workers = &e.raw["$workers"];
            let http = &workers["event"];
            let level = match e.level.as_str() {
                "debug" | "info" | "log" | "warn" | "error" | "fatal" => Some(&e.level),
                _ => None,
            };
            let method = http["request"]["method"].as_str().filter(|m| {
                matches!(
                    *m,
                    "GET"
                        | "POST"
                        | "PUT"
                        | "PATCH"
                        | "DELETE"
                        | "HEAD"
                        | "OPTIONS"
                        | "CONNECT"
                        | "TRACE"
                )
            });
            let row = json!({
                "environment": env,
                "timestamp": e.time.map(|t| t.to_rfc3339()),
                "level": level,
                "error": crate::app::is_error(e),
                "method": method,
                "status": http["response"]["status"].as_u64().filter(|n| (100..600).contains(n)),
                "requestGroup": group(&mut requests, e.raw["$metadata"]["requestId"].as_str()),
                "messageGroup": group(&mut messages, e.message.lines().next().map(str::trim)),
            });
            data.extend_from_slice(row.to_string().as_bytes());
            data.push(b'\n');
        }
        let name = format!(
            "zaws-{env}-{}.jsonl",
            Utc::now().format("%Y%m%dT%H%M%S%.3fZ")
        );
        Some(Self {
            name,
            count: events.len(),
            data,
        })
    }

    pub fn save(&self, directory: &Path) -> io::Result<()> {
        let path = directory.join(&self.name);
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        if let Err(error) = file.write_all(&self.data).and_then(|_| file.sync_all()) {
            let _ = std::fs::remove_file(path);
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn only_allowlisted_fields_reach_disk() {
        let raw = json!({
            "timestamp":1234,
            "$metadata":{"requestId":"SECRET-id","message":"Bearer SECRET","level":"error"},
            "$workers":{"exception":{"stack":"SECRET"},"event":{
                "request":{"method":"POST","url":"/SECRET","headers":{"cookie":"SECRET"}},
                "response":{"status":403}
            }},
            "extra":{"nested":["SECRET"]}
        });
        let event = LogEvent::from(&raw);
        let mut other = event.clone();
        other.level = "SECRET".into();
        other.raw["$workers"]["event"]["request"]["method"] = json!("SECRET");
        let export = Export::prepare("staging", &[&event, &other]).unwrap();
        let directory = std::env::temp_dir();
        export.save(&directory).unwrap();
        let path = directory.join(&export.name);
        let data = std::fs::read_to_string(&path).unwrap();
        let collision = export.save(&directory).unwrap_err();
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            path.metadata().unwrap().permissions().mode()
        };
        std::fs::remove_file(path).unwrap();
        #[cfg(unix)]
        assert_eq!(mode & 0o077, 0);
        assert_eq!(collision.kind(), io::ErrorKind::AlreadyExists);
        assert!(!data.contains("SECRET"));
        let rows: Vec<Value> = data
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["method"], "POST");
        assert_eq!(rows[0]["status"], 403);
        assert_eq!(rows[0]["requestGroup"], 1);
        assert_eq!(rows[1]["requestGroup"], 1);
        assert_eq!(rows[1]["messageGroup"], 1);
        assert!(rows[1]["method"].is_null() && rows[1]["level"].is_null());
        assert!(Export::prepare("staging", &[]).is_none());
    }
}
