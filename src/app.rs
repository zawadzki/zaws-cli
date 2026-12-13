//! Everything the screen shows, updated from the background workers' messages.

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::{DateTime, Utc};
use ratatui::widgets::TableState;

use crate::cf::Deploy;
use crate::cf::{Cloud, EnvStats, LogEvent, LogPage, LogQuery, Month, RateLimit};
use crate::config::{CHECKS, ENVS, INCLUDED_D1_STORAGE_BYTES, PROBE_USER_AGENT};
use crate::deployment::{Report, Windows};
use crate::health::{Cache, Probe};
use crate::performance;

pub const HISTORY: usize = 60;

/// 0 all clear (90–100), 1 degraded (70–89), 2 trouble. Also `zaws-cli status`'s exit code.
pub fn grade(score: u8) -> i32 {
    match score {
        90.. => 0,
        70.. => 1,
        _ => 2,
    }
}

pub enum Msg {
    /// One probe's result: environment, check index, probe.
    Health(usize, usize, Probe),
    Cloud(Box<Cloud>),
    Comparison(u64, Result<Box<Report>, String>),
    Performance(performance::Query, Result<performance::Report, String>),
    D1(performance::Query, Result<crate::d1::Report, String>),
    /// A finished pass over one environment's checks, for the local history.
    Round(usize, crate::history::Round),
    History(LogQuery, anyhow::Result<LogPage>),
    Logs(usize, Result<Vec<LogEvent>, String>),
    /// A worker started (true) or finished (false) a round, for the spinner.
    Busy(bool),
    /// No usable token or account: the Cloudflare panels explain instead.
    NoCloud(String),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Overview,
    Logs,
    Performance,
    D1,
    History,
}

#[derive(Default)]
pub struct Check {
    pub last: Option<Probe>,
    /// Milliseconds, and whether the page cache missed.
    pub history: VecDeque<(u64, bool)>,
    pub passed: u32,
    pub total: u32,
}

pub struct ErrorGroup<'a> {
    pub message: &'a str,
    pub latest: &'a LogEvent,
    pub count: usize,
}

pub struct GroupView {
    pub message: String,
    search: String,
    origin: Option<serde_json::Value>,
}

pub struct RequestView {
    pub id: String,
    origin: serde_json::Value,
}

pub struct DeploymentView {
    pub selected: Deploy,
    pub scroll: u16,
    pub windows: Result<Windows, &'static str>,
    pub generation: u64,
    pub pending: bool,
    pub report: Option<Result<Box<Report>, String>>,
}

pub struct HistoryView {
    saved_filters: Option<(String, bool, bool)>,
    pub query: LogQuery,
    pub page: Option<LogPage>,
    pub error: Option<String>,
    pub loading: bool,
    pub retry_at: Option<DateTime<Utc>>,
    origin: Option<serde_json::Value>,
}

pub struct App {
    pub tab: Tab,
    pub env: usize,
    /// Index into `PROBE_STEPS`, per environment.
    pub probe_step: [usize; 2],
    pub comparison: Option<TableState>,
    pub show_usage: bool,
    pub deployment: Option<DeploymentView>,
    pub deploy_min: u64,
    pub help: bool,
    /// `esc` asks before quitting.
    pub confirm_quit: bool,
    pub tick: u64,
    pub busy: i32,
    pub checks: [Vec<Check>; 2],
    pub checked_at: [Option<DateTime<Utc>>; 2],
    pub cloud: Option<Cloud>,
    pub cloud_at: Option<DateTime<Utc>>,
    pub no_cloud: Option<String>,
    /// The last good events; a failed refresh keeps them.
    pub logs: [Option<Vec<LogEvent>>; 2],
    /// Why the latest logs refresh failed, cleared by the next good one.
    pub logs_error: [Option<String>; 2],
    pub export: Option<crate::export::Export>,
    pub follow: bool,
    pub paused: Option<Vec<LogEvent>>,
    pub performance: performance::View,
    pub d1: crate::d1::View,
    /// Local history. None until opened, and in tests.
    pub archive: Option<crate::history::Store>,
    /// Why the history could not be opened or written, cleared by the next good write.
    pub archive_error: Option<String>,
    notifier: crate::history::Notifier,
    /// Confirmed degradations and recoveries not yet handed to `watch`.
    pub alerts: Vec<String>,
    /// The Overview panel shown full size, an index into `ui::ZOOM`.
    pub zoom: Option<usize>,
    /// Sample data from `zaws-cli demo`, marked in the header.
    pub demo: bool,
    /// The `:` palette's query and selected match.
    pub palette: Option<(String, usize)>,
    pub history_days: i64,
    pub history_text: Option<Result<String, String>>,
    pub history_scroll: u16,
    pub time_picker: bool,
    pub history: Option<HistoryView>,
    pub pending: Option<LogQuery>,
    generation: u64,
    pub errors_only: bool,
    /// Hide our own page probes and anything they logged. On by default.
    pub hide_probes: bool,
    selected_group: Option<String>,
    pub group: Option<GroupView>,
    pub request: Option<RequestView>,
    pub search: String,
    pub search_input: Option<String>,
    pub log_table: TableState,
    /// The selected event's JSON shown alone, without borders, so it can be selected with the
    /// mouse. A copy, so a refresh cannot swap or blank the event being read.
    pub full_event: Option<String>,
    pub scroll: u16,
    /// The full view's visible rows, for paging; set when it is drawn.
    pub page: u16,
    pub help_scroll: u16,
    /// A short message for the footer, with the frame it appeared on.
    pub notice: Option<(String, u64)>,
    pub quit: bool,
    /// None if the bundled models could not be read; the panel then stays empty.
    pub logo: Option<crate::logo::Logo>,
}

impl App {
    pub fn new() -> Self {
        let checks = || CHECKS.iter().map(|_| Check::default()).collect();
        App {
            tab: Tab::Overview,
            env: 0,
            // Each environment starts at its own interval; App::new in the tests checks it is a step.
            probe_step: ENVS.each_ref().map(|env| {
                crate::config::PROBE_STEPS
                    .iter()
                    .position(|&(secs, _)| secs == env.probe_every_secs)
                    .expect("probe_every_secs is one of PROBE_STEPS")
            }),
            comparison: None,
            show_usage: false,
            deployment: None,
            deploy_min: crate::config::deploy_min_requests(),
            help: false,
            confirm_quit: false,
            tick: 0,
            busy: 0,
            checks: [checks(), checks()],
            checked_at: [None, None],
            cloud: None,
            cloud_at: None,
            no_cloud: None,
            logs: [None, None],
            logs_error: [None, None],
            export: None,
            follow: false,
            paused: None,
            performance: Default::default(),
            d1: Default::default(),
            archive: None,
            archive_error: None,
            notifier: Default::default(),
            alerts: Vec::new(),
            zoom: None,
            demo: false,
            palette: None,
            history_days: 7,
            history_text: None,
            history_scroll: 0,
            time_picker: false,
            history: None,
            pending: None,
            generation: 0,
            errors_only: false,
            hide_probes: true,
            selected_group: None,
            group: None,
            request: None,
            search: String::new(),
            search_input: None,
            log_table: TableState::new().with_selected(Some(0)),
            full_event: None,
            scroll: 0,
            page: 20,
            help_scroll: 0,
            notice: None,
            quit: false,
            logo: crate::logo::Logo::new().ok(),
        }
    }

    pub fn update(&mut self, msg: Msg) {
        match msg {
            Msg::Health(env, n, probe) => {
                if let Some(check) = self.checks[env].get_mut(n) {
                    // A page behind the Access login is neither passing nor failing.
                    if !probe.locked {
                        check.total += 1;
                        check.passed += u32::from(probe.ok());
                    }
                    if check.history.len() == HISTORY {
                        check.history.pop_front();
                    }
                    // A failed probe shows as a gap of zero in the latency line.
                    check.history.push_back((
                        probe.result.as_ref().map(|&(_, ms)| ms).unwrap_or(0),
                        probe.cache == Some(Cache::Miss),
                    ));
                    check.last = Some(probe);
                }
                self.checked_at[env] = Some(Utc::now());
            }
            Msg::Cloud(cloud) => {
                let mut new = *cloud;
                // The footer's age is of the last good traffic numbers.
                let traffic_now = new.traffic_ok;
                // A part that failed keeps the previous refresh's numbers instead of zeros.
                if let Some(old) = self.cloud.take() {
                    for (n, o) in new.envs.iter_mut().zip(old.envs) {
                        if !new.traffic_ok {
                            *n = EnvStats {
                                deployments: std::mem::take(&mut n.deployments),
                                deployments_ok: n.deployments_ok,
                                d1: n.d1.take(),
                                ..o.clone()
                            };
                        }
                        if !n.deployments_ok {
                            n.deployments = o.deployments;
                        }
                        if !new.d1_ok {
                            n.d1 = o.d1;
                        }
                    }
                    if !new.d1_ok {
                        new.month.d1_storage_bytes = old.month.d1_storage_bytes;
                    }
                    if !new.month_ok {
                        new.month = Month {
                            d1_storage_bytes: new.month.d1_storage_bytes,
                            ..old.month
                        };
                    }
                    new.traffic_ok |= old.traffic_ok;
                }
                if traffic_now {
                    self.cloud_at = Some(Utc::now());
                    for (env, stats) in new.envs.iter().enumerate() {
                        let saved = self
                            .archive
                            .as_ref()
                            .map(|s| s.add_snapshot(Utc::now(), env, stats));
                        self.archived(saved);
                    }
                }
                self.cloud = Some(new);
                if let Some(view) = &self.deployment {
                    if let Some(index) = self.deployment_index() {
                        // A late rollout can invalidate a previously complete window.
                        // Leave a valid snapshot fixed until the user asks for a refresh.
                        let bounds = Windows::new(self.deployments(), index, Utc::now());
                        if let Ok(old) = view.windows
                            && (bounds.is_err()
                                || bounds.is_ok_and(|new| {
                                    new.before.0 > old.before.0 || new.after.1 < old.after.1
                                }))
                        {
                            self.select_deployment(index);
                        }
                    } else {
                        self.deployment = None;
                        self.notice = Some(("Deployment left the latest five".into(), self.tick));
                    }
                }
            }
            Msg::Comparison(generation, report) => {
                if let Some(view) = &mut self.deployment
                    && view.generation == generation
                {
                    view.report = Some(report);
                }
            }
            Msg::Performance(query, result) => {
                if query.env == self.env {
                    self.performance.finish(query, result);
                }
            }
            Msg::Round(env, round) => {
                let saved = self.archive.as_ref().map(|s| s.add_round(env, &round));
                self.archived(saved);
                if let Some(alert) = self.notifier.see(env, &round) {
                    self.notice = Some((alert.clone(), self.tick));
                    self.alerts.push(alert);
                }
            }
            Msg::D1(query, result) => {
                if query.env == self.env {
                    self.d1.finish(query, result);
                }
            }
            Msg::History(query, result) => {
                if query.env != self.env
                    || self
                        .history
                        .as_ref()
                        .is_none_or(|h| h.query.generation != query.generation)
                {
                    return;
                }
                let selected = self.selected_event().map(|e| e.raw.clone());
                let view = self.history.as_mut().unwrap();
                view.loading = false;
                match result {
                    Ok(page) => {
                        view.page = Some(page);
                        view.error = None;
                        view.retry_at = None;
                        if let Some(raw) = selected {
                            self.restore_selection(&raw);
                        }
                    }
                    Err(err) => {
                        view.retry_at = err.downcast_ref::<RateLimit>().map(|r| r.0);
                        view.error = Some(err.to_string());
                    }
                }
            }
            Msg::Logs(env, Ok(events)) => {
                // Keep the cursor on the same event, wherever the refresh moved it.
                let active = env == self.env && self.history.is_none() && self.paused.is_none();
                let follow = active && self.follow && self.request.is_none();
                let selected = (active && !follow)
                    .then(|| self.selected_event().map(|e| e.raw.clone()))
                    .flatten();
                self.logs[env] = Some(events);
                self.logs_error[env] = None;
                if env == self.env {
                    self.sync_group_selection();
                }
                if follow {
                    self.log_table.select(Some(0));
                } else if let Some(raw) = selected {
                    self.restore_selection(&raw);
                }
            }
            Msg::Logs(env, Err(err)) => self.logs_error[env] = Some(err),
            Msg::Busy(true) => self.busy += 1,
            Msg::Busy(false) => self.busy = (self.busy - 1).max(0),
            Msg::NoCloud(why) => {
                self.close_history();
                self.no_cloud = Some(why);
            }
        }
    }

    pub fn env_name(&self) -> &'static str {
        ENVS[self.env].name
    }

    pub fn error_groups(&self) -> Vec<ErrorGroup<'_>> {
        let mut groups: Vec<ErrorGroup> = Vec::new();
        let mut indices = HashMap::new();
        for event in self.logs[self.env].iter().flatten() {
            if let Some(message) = error_message(event) {
                let index = *indices.entry(message).or_insert_with(|| {
                    groups.push(ErrorGroup {
                        message,
                        latest: event,
                        count: 0,
                    });
                    groups.len() - 1
                });
                groups[index].count += 1;
            }
        }
        groups.sort_by_key(|g| std::cmp::Reverse(g.count));
        groups
    }

    pub fn group_index(&self, groups: &[ErrorGroup]) -> usize {
        groups
            .iter()
            .position(|g| Some(g.message) == self.selected_group.as_deref())
            .unwrap_or(0)
    }

    fn sync_group_selection(&mut self) {
        let groups = self.error_groups();
        self.selected_group = groups
            .get(self.group_index(&groups))
            .map(|g| g.message.to_owned());
    }

    pub fn switch_environment(&mut self) {
        self.deployment = None;
        let tab = self.tab;
        self.leave_logs();
        self.tab = tab;
        self.env = (self.env + 1) % ENVS.len();
        self.performance = Default::default();
        self.d1 = Default::default();
        if self.tab == Tab::History {
            self.load_history();
        }
        self.selected_group = None;
        self.sync_group_selection();
        self.log_table.select(Some(0));
    }

    pub fn open_group(&mut self) {
        let groups = self.error_groups();
        let Some(group) = groups.get(self.group_index(&groups)) else {
            return;
        };
        let message = group.message.to_owned();
        self.selected_group = Some(message.clone());
        self.group = Some(GroupView {
            message,
            origin: self.selected_event().map(|event| event.raw.clone()),
            search: std::mem::take(&mut self.search),
        });
        self.log_table.select(Some(0));
        self.tab = Tab::Logs;
    }

    pub fn deployments(&self) -> &[Deploy] {
        self.cloud
            .as_ref()
            .map_or(&[], |c| c.envs[self.env].deployments.as_slice())
    }

    pub fn deployment_index(&self) -> Option<usize> {
        let selected = &self.deployment.as_ref()?.selected;
        self.deployments()
            .iter()
            .take(5)
            .position(|d| d == selected)
    }

    pub fn select_deployment(&mut self, index: usize) {
        let list = self.deployments();
        if list.is_empty() {
            self.notice = Some((
                self.no_cloud
                    .clone()
                    .unwrap_or_else(|| "No deployments available".into()),
                self.tick,
            ));
            return;
        }
        let index = index.min(list.len().min(5) - 1);
        let selected = list[index].clone();
        let windows = Windows::new(list, index, Utc::now());
        self.generation += 1;
        self.deployment = Some(DeploymentView {
            selected,
            scroll: 0,
            windows,
            generation: self.generation,
            pending: windows.is_ok(),
            report: None,
        });
    }

    pub fn open_version_logs(&mut self) {
        let Some(index) = self.deployment_index() else {
            return;
        };
        let list = self.deployments();
        let from = list[index].when;
        let to = list[..index]
            .iter()
            .rev()
            .find(|d| d.when > from)
            .map_or_else(Utc::now, |d| d.when - chrono::Duration::milliseconds(1));
        if to <= from {
            return;
        }
        let version = list[index].version.clone();
        self.start_history(from, to, Some(version), None);
        self.tab = Tab::Logs;
    }

    pub fn open_performance(&mut self) {
        self.leave_logs();
        self.deployment = None;
        self.tab = Tab::Performance;
        self.run_history('2');
    }

    fn archived(&mut self, saved: Option<anyhow::Result<()>>) {
        match saved {
            Some(Err(err)) => self.archive_error = Some(format!("History not saved: {err:#}")),
            Some(Ok(())) => self.archive_error = None,
            None => {}
        }
    }

    pub fn open_history(&mut self) {
        self.leave_logs();
        self.deployment = None;
        self.tab = Tab::History;
        self.load_history();
    }

    pub fn load_history(&mut self) {
        self.history_scroll = 0;
        let to = Utc::now();
        let from = to - chrono::Duration::days(self.history_days);
        self.history_text = Some(match &self.archive {
            Some(store) => store
                .summary(self.env, from, to)
                .map(|s| crate::history::markdown(self.env, &s))
                .map_err(|e| format!("{e:#}")),
            None => Err(self
                .archive_error
                .clone()
                .unwrap_or_else(|| "History unavailable".into())),
        });
    }

    /// The Cloudflare dashboard page for what this tab shows.
    pub fn dashboard_url(&self) -> Option<String> {
        let cloud = self.cloud.as_ref().filter(|c| !c.account.is_empty())?;
        let base = format!("https://dash.cloudflare.com/{}", cloud.account);
        let script = ENVS[self.env].script;
        Some(match self.tab {
            Tab::Logs | Tab::Performance => format!("{base}/workers-and-pages/observability/"),
            Tab::D1 => {
                let uuid = &cloud.envs[self.env].d1.as_ref()?.uuid;
                format!("{base}/workers/d1/databases/{uuid}")
            }
            Tab::Overview | Tab::History => {
                format!("{base}/workers/services/view/{script}/production")
            }
        })
    }

    pub fn open_d1(&mut self) {
        self.leave_logs();
        self.deployment = None;
        self.tab = Tab::D1;
        self.run_history('3');
    }

    pub fn open_slow_request(&mut self) {
        let view = &self.performance;
        let Some((query, report)) = &view.snapshot else {
            return;
        };
        let Some(request) = report.slow.get(view.requests.selected().unwrap_or(0)) else {
            return;
        };
        let id = request.id.clone();
        self.start_history(query.from, query.to, None, Some(id.clone()));
        self.request = Some(RequestView {
            id,
            origin: serde_json::Value::Null,
        });
        self.tab = Tab::Logs;
    }

    pub fn run_history(&mut self, range: char) {
        self.time_picker = false;
        if let Some(reason) = &self.no_cloud {
            self.notice = Some((reason.clone(), self.tick));
            return;
        }
        let to = Utc::now();
        let from = match range {
            '1' => to - chrono::Duration::minutes(15),
            '2' => to - chrono::Duration::hours(1),
            '3' => to - chrono::Duration::hours(24),
            'd' => {
                let Some(when) = self
                    .cloud
                    .as_ref()
                    .and_then(|cloud| cloud.envs[self.env].deployments.first().map(|d| d.when))
                    .filter(|when| *when < to)
                else {
                    self.notice = Some(("Deployment time unavailable".into(), self.tick));
                    return;
                };
                when
            }
            _ => return,
        };
        if matches!(self.tab, Tab::Performance | Tab::D1) {
            self.generation += 1;
            let query = performance::Query {
                env: self.env,
                generation: self.generation,
                range,
                from,
                to,
            };
            if self.tab == Tab::D1 {
                self.d1.start(query);
            } else {
                self.performance.start(query);
            }
        } else {
            self.start_history(from, to, None, None);
        }
    }

    fn start_history(
        &mut self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        version: Option<String>,
        request_id: Option<String>,
    ) {
        let origin = self.selected_event().map(|e| e.raw.clone());
        let saved_filters = version.as_ref().map(|_| {
            let filters = (
                std::mem::take(&mut self.search),
                self.errors_only,
                self.hide_probes,
            );
            self.errors_only = false;
            self.hide_probes = false;
            filters
        });
        self.generation += 1;
        let query = LogQuery {
            env: self.env,
            generation: self.generation,
            from,
            to,
            text: if request_id.is_some() {
                String::new()
            } else {
                self.search.clone()
            },
            version,
            request_id,
        };
        self.pending = Some(query.clone());
        self.history = Some(HistoryView {
            saved_filters,
            query,
            page: None,
            error: None,
            loading: true,
            retry_at: None,
            origin,
        });
        self.log_table.select(Some(0));
    }

    pub fn retry_history(&mut self) {
        let Some(view) = self.history.as_mut() else {
            return;
        };
        if view.loading || view.retry_at.is_some_and(|t| t > Utc::now()) {
            return;
        }
        view.loading = true;
        view.retry_at = None;
        self.pending = Some(view.query.clone());
    }

    pub fn close_history(&mut self) {
        self.pending = None;
        if let Some(view) = self.history.take() {
            if view.query.request_id.is_some() {
                self.request = None;
                self.tab = Tab::Performance;
            }
            if let Some((search, errors, probes)) = view.saved_filters {
                self.search = search;
                self.errors_only = errors;
                self.hide_probes = probes;
                self.tab = Tab::Overview;
            }
            self.log_table.select(Some(0));
            if let Some(raw) = view.origin {
                self.restore_selection(&raw);
            }
        }
    }

    pub fn toggle_pause(&mut self) {
        if self.paused.is_some() {
            let selected = self.selected_event().map(|e| e.raw.clone());
            self.paused = None;
            if self.follow {
                self.log_table.select(Some(0));
            } else if let Some(raw) = selected {
                self.restore_selection(&raw);
            }
        } else {
            self.paused = self.logs[self.env].clone();
        }
    }

    pub fn sample(&self) -> Option<&[LogEvent]> {
        match &self.history {
            Some(view) => view.page.as_ref().map(|p| p.events.as_slice()),
            None => self.paused.as_deref().or(self.logs[self.env].as_deref()),
        }
    }

    pub fn leave_logs(&mut self) {
        self.close_request();
        self.close_history();
        self.follow = false;
        if self.paused.is_some() {
            self.toggle_pause();
        }
        if let Some(view) = self.group.take() {
            self.search = view.search;
            self.log_table.select(Some(0));
            if let Some(raw) = view.origin {
                self.restore_selection(&raw);
            }
        }
        self.tab = Tab::Overview;
    }

    fn restore_selection(&mut self, raw: &serde_json::Value) {
        let row = self.visible_logs().iter().position(|e| &e.raw == raw);
        self.log_table.select(Some(row.unwrap_or(0)));
    }

    pub fn selected_request_id(&self) -> Option<&str> {
        request_id(self.selected_event()?)
    }

    pub fn inspect_request(&mut self) {
        let Some(event) = self.selected_event() else {
            return;
        };
        let Some(id) = request_id(event) else {
            self.notice = Some(("No request ID".into(), self.tick));
            return;
        };
        self.request = Some(RequestView {
            id: id.into(),
            origin: event.raw.clone(),
        });
        self.log_table.select(Some(0));
    }

    pub fn close_request(&mut self) {
        if self
            .history
            .as_ref()
            .is_some_and(|v| v.query.request_id.is_some())
        {
            self.close_history();
        } else if let Some(view) = self.request.take() {
            self.restore_selection(&view.origin);
        }
    }

    pub fn set_search(&mut self, query: String) {
        self.search = query;
        self.log_table.select(Some(0));
    }

    pub fn next_match(&mut self, backwards: bool) {
        if self.search.is_empty() {
            return;
        }
        if self.request.is_none() && self.history.is_none() && self.paused.is_none() {
            self.follow = false;
        }
        let count = self.visible_logs().len();
        if count > 0 {
            let row = self.log_table.selected().unwrap_or(0);
            let step = if backwards { count - 1 } else { 1 };
            self.log_table.select(Some((row + step) % count));
        }
    }

    /// The current sample after all local filters.
    pub fn visible_logs(&self) -> Vec<&LogEvent> {
        match self.sample() {
            Some(events) => {
                if let Some(view) = &self.request {
                    // The sample arrives newest first. Include every level and stack frame.
                    return events
                        .iter()
                        .rev()
                        .filter(|e| request_id(e) == Some(view.id.as_str()))
                        .collect();
                }
                // Cloudflare already applied the full-text search across all fields.
                let query = if self.history.is_some() {
                    String::new()
                } else {
                    self.search.to_lowercase()
                };
                // Overview counts all errors, including those from our probes.
                if let Some(view) = &self.group {
                    return events
                        .iter()
                        .filter(|e| error_message(e) == Some(view.message.as_str()))
                        .filter(|e| query.is_empty() || matches_search(e, &query))
                        .collect();
                }
                // Only the request event carries the user agent; its log lines share the request ID.
                let probes: HashSet<&str> = events
                    .iter()
                    .filter(|e| is_probe(e))
                    .filter_map(request_id)
                    .collect();
                events
                    .iter()
                    .filter(|e| !self.errors_only || is_error(e))
                    .filter(|e| {
                        !self.hide_probes
                            || !(is_probe(e) || request_id(e).is_some_and(|id| probes.contains(id)))
                    })
                    .filter(|e| query.is_empty() || matches_search(e, &query))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// The selected event as pretty JSON, everything Workers Logs returned for it.
    pub fn selected_json(&self) -> Option<String> {
        serde_json::to_string_pretty(&self.selected_event()?.raw).ok()
    }

    fn selected_event(&self) -> Option<&LogEvent> {
        let events = self.visible_logs();
        let row = self.log_table.selected().unwrap_or(0);
        events.get(row.min(events.len().saturating_sub(1))).copied()
    }

    pub fn move_selection(&mut self, by: isize) {
        if self.tab == Tab::Overview {
            let groups = self.error_groups();
            let index = self
                .group_index(&groups)
                .saturating_add_signed(by)
                .min(groups.len().saturating_sub(1));
            self.selected_group = groups.get(index).map(|g| g.message.to_owned());
            return;
        }
        if self.request.is_none() && self.history.is_none() && self.paused.is_none() {
            self.follow = false;
        }
        let count = self.visible_logs().len();
        if count == 0 {
            return;
        }
        let current = self.log_table.selected().unwrap_or(0) as isize;
        self.log_table
            .select(Some((current + by).clamp(0, count as isize - 1) as usize));
    }

    /// 0–100 from what is wrong right now, with the reasons. Production weighs more than staging.
    pub fn health(&self) -> (u8, Vec<String>) {
        self.health_at(Utc::now())
    }

    fn health_at(&self, now: DateTime<Utc>) -> (u8, Vec<String>) {
        let mut score: i32 = 100;
        let mut reasons = Vec::new();
        for (env, checks) in self.checks.iter().enumerate() {
            let weight = if env == 0 { 1 } else { 4 };
            for (check, &(label, _, _)) in checks.iter().zip(CHECKS) {
                let Some(probe) = check.last.as_ref().filter(|p| !p.locked) else {
                    continue;
                };
                if let Some(detail) = probe.problem() {
                    score -= 20 / weight;
                    reasons.push(format!("{} {label} {detail}", ENVS[env].name));
                } else if probe.missed_again {
                    score -= 11 / weight;
                    reasons.push(format!("{} {label} not cached", ENVS[env].name));
                } else if matches!(probe.result, Ok((_, ms)) if ms > crate::config::thresholds().slow_ms)
                {
                    score -= 4 / weight;
                    reasons.push(format!("{} {label} slow", ENVS[env].name));
                }
            }
        }
        if let Some(cloud) = &self.cloud {
            for (env, stats) in cloud.envs.iter().enumerate() {
                if let Some(since) = stats.uncleared() {
                    score -= if env == 0 { 11 } else { 2 };
                    reasons.push(format!(
                        "{} cache stale since {}",
                        ENVS[env].name,
                        since.with_timezone(&chrono::Local).format("%H:%M")
                    ));
                }
            }
            // Stale numbers can hide trouble, so the header must not say "All clear".
            if !cloud.problems.is_empty() {
                score -= 11;
                reasons.push("Cloudflare stats unavailable".into());
            }
            let prod = &cloud.envs[0];
            let rate = if prod.requests > 0.0 {
                prod.errors / prod.requests
            } else {
                0.0
            };
            let share = crate::config::thresholds().error_share;
            if rate > 5.0 * share {
                score -= 20;
                reasons.push(format!("{:.1}% errors", rate * 100.0));
            } else if rate > share {
                score -= 10;
                reasons.push(format!("{:.1}% errors", rate * 100.0));
            }
            // Past the included amounts the Paid plan bills overage; nothing stops working.
            let m = &cloud.month;
            let quota = m.usage(now).map(|u| (u.used, u.included, u.label));
            let storage = (m.d1_storage_bytes, INCLUDED_D1_STORAGE_BYTES, "D1 storage");
            for (value, included, what) in quota.into_iter().chain([storage]) {
                let Some(used) = value.map(|v| v / included) else {
                    continue;
                };
                if used > crate::config::thresholds().quota_share {
                    score -= 10;
                    reasons.push(format!(
                        "{what} at {:.0}% of the monthly included",
                        used * 100.0
                    ));
                }
            }
        }
        (score.clamp(0, 100) as u8, reasons)
    }
}

// Stack frames remain visible in the request inspector but do not form error groups.
fn error_message(event: &LogEvent) -> Option<&str> {
    let message = event.message.lines().next()?.trim();
    (is_error(event) && !message.is_empty() && !message.starts_with("at ")).then_some(message)
}

fn request_id(event: &LogEvent) -> Option<&str> {
    event.raw["$metadata"]["requestId"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
}

fn matches_search(event: &LogEvent, query: &str) -> bool {
    fn contains(value: &serde_json::Value, query: &str) -> bool {
        use serde_json::Value;
        match value {
            Value::String(s) => s.to_lowercase().contains(query),
            Value::Array(a) => a.iter().any(|v| contains(v, query)),
            Value::Object(o) => o.values().any(|v| contains(v, query)),
            _ => false,
        }
    }
    let raw = &event.raw;
    let meta = &raw["$metadata"];
    let workers = &raw["$workers"];
    event.message.to_lowercase().contains(query)
        || event.trigger.to_lowercase().contains(query)
        || [
            &meta["message"],
            &meta["requestId"],
            &meta["url"],
            &meta["error"],
            &workers["event"]["request"]["url"],
            &workers["exception"],
            &workers["exceptions"],
            &raw["message"],
            &raw["exception"],
            &raw["exceptions"],
        ]
        .iter()
        .any(|v| contains(v, query))
}

pub fn is_probe(event: &LogEvent) -> bool {
    event.raw["$workers"]["event"]["request"]["headers"]["user-agent"] == PROBE_USER_AGENT
}

pub fn is_error(event: &LogEvent) -> bool {
    matches!(event.level.as_str(), "error" | "fatal")
        || event.raw["$workers"]["outcome"]
            .as_str()
            // "canceled" means the client hung up, not that the Worker failed
            .is_some_and(|o| !matches!(o, "ok" | "canceled"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canceled_request_is_not_an_error() {
        let event = |outcome: &str| {
            LogEvent::from(&json!({"$metadata":{"level":"info"},"$workers":{"outcome":outcome}}))
        };
        assert!(!is_error(&event("canceled")));
        assert!(!is_error(&event("ok")));
        assert!(is_error(&event("exception")));
    }

    #[test]
    fn late_deployment_invalidates_overlapping_comparison() {
        let now = Utc::now();
        let deploy = |minutes| Deploy {
            when: now - chrono::Duration::minutes(minutes),
            version: format!("v{minutes}"),
            ..Default::default()
        };
        let mut cloud = Cloud::default();
        cloud.envs[0].deployments_ok = true;
        cloud.envs[0].deployments = vec![deploy(120), deploy(240)];
        let mut app = App::new();
        app.update(Msg::Cloud(Box::new(cloud.clone())));
        app.select_deployment(0);
        let old = app.deployment.as_ref().unwrap().generation;
        cloud.envs[0].deployments.insert(0, deploy(110));
        app.update(Msg::Cloud(Box::new(cloud)));
        assert_eq!(app.deployment_index(), Some(1));
        app.update(Msg::Comparison(old, Err("obsolete".into())));
        let view = app.deployment.unwrap();
        assert!(view.pending && view.report.is_none());
        let w = view.windows.unwrap();
        assert_eq!((w.after.1 - w.after.0).num_minutes(), 9);
    }

    #[test]
    fn only_observed_current_month_usage_affects_health() {
        use chrono::TimeZone;
        let mut app = App::new();
        let now = Utc.with_ymd_and_hms(2026, 4, 16, 0, 0, 0).unwrap();
        let mut cloud = Cloud::default();
        cloud.month.observed_at = Some(now);
        cloud.month.requests = Some(6e6);
        assert!(cloud.month.usage(now)[0].forecast.as_ref().unwrap().over > 0.0);
        app.cloud = Some(cloud);
        assert_eq!(app.health_at(now).0, 100);
        app.cloud.as_mut().unwrap().month.requests = Some(9e6);
        assert_eq!(app.health_at(now).0, 90);
        assert_eq!(app.health_at(now + chrono::Duration::days(15)).0, 100);
    }

    #[test]
    fn hides_our_probes_and_their_log_lines() {
        let event = |id: &str, ua: Option<&str>| {
            let mut raw = json!({ "$metadata": { "requestId": id, "level": "info" } });
            if let Some(ua) = ua {
                raw["$workers"]["event"]["request"]["headers"]["user-agent"] = json!(ua);
            }
            LogEvent::from(&raw)
        };
        let mut app = App::new();
        app.logs[0] = Some(vec![
            event("probe", Some(PROBE_USER_AGENT)),
            event("probe", None), // a console line inside the probe's request
            event("visit", Some("Mozilla/5.0")),
        ]);
        assert_eq!(app.visible_logs().len(), 1);
        app.hide_probes = false;
        assert_eq!(app.visible_logs().len(), 3);
    }
}
