//! Per-host consent for view actions, tab muting and opening HTTP(S) URLs.
use super::{
    actions::{self, Remote},
    navigation::Visit,
    tabs::TabTarget,
    workspace::{HostId, Workspace},
};
use icu_properties::{CodePointMapData, props::GeneralCategory};
use rex_rune::connection::{
    HostCommand, ViewFetchOutcome,
    perform::{MAX_WAIT, Outcome, Pending, sanitize_text},
};
use rune::Tx;
use std::{
    cell::Cell,
    collections::HashMap,
    time::{Duration, Instant},
};

pub struct Navigation {
    host: HostId,
    pending: Pending,
    id: u64,
    deadline: Instant,
}

pub struct PendingMute {
    host: HostId,
    pending: Pending,
    fetch_id: u64,
    session: String,
    deadline: Instant,
}

enum MuteTarget {
    Ready(TabTarget),
    FetchSession(String),
}

const TYPING: Duration = Duration::from_millis(1500);
const REMOTE_OFF: &str = "Remote control is off for this host in Rex Rune. The person at that computer can turn it on in Settings → Remote Hosts. Nothing was done.";
const MAX_URL_BYTES: usize = 8192;
const HOST_URL_LIMIT: usize = 5;
const HOST_URL_WINDOW: Duration = Duration::from_secs(30);

/// At most five launch attempts in a rolling 30-second window, oldest timestamp first.
#[derive(Clone, Copy, Default)]
pub(super) struct UrlOpenRate([Option<Instant>; HOST_URL_LIMIT]);

impl UrlOpenRate {
    fn after_open(mut self, now: Instant) -> Option<Self> {
        if self.0[0].is_some_and(|oldest| now.duration_since(oldest) < HOST_URL_WINDOW) {
            return None;
        }
        self.0.rotate_left(1);
        self.0[HOST_URL_LIMIT - 1] = Some(now);
        Some(self)
    }
}

/// Reject syntax the URL parser would have to repair. Pass the serialized URL so
/// the opener receives the same scheme, host and escaping that were validated.
fn web_url(input: &str) -> Option<url::Url> {
    let categories = CodePointMapData::<GeneralCategory>::new();
    if input.len() > MAX_URL_BYTES
        || input.chars().any(|c| {
            c.is_control() || c.is_whitespace() || categories.get(c) == GeneralCategory::Format
        })
    {
        return None;
    }
    let violation = Cell::new(false);
    url::Url::options()
        .syntax_violation_callback(Some(&|_| violation.set(true)))
        .parse(input)
        .ok()
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && !violation.get()
                && url.as_str().len() <= MAX_URL_BYTES
        })
}

fn sanitize_label(label: &str) -> String {
    let cleaned = sanitize_text(label, 60);
    if cleaned.trim().is_empty() {
        "tab".into()
    } else {
        cleaned
    }
}

impl Workspace {
    pub fn toggle_remote_control(&mut self, host: usize) {
        self.settings.hosts[host].remote_control = !self.settings.hosts[host].remote_control;
        if !self.settings.hosts[host].remote_control {
            self.poll_remote_mutes(Instant::now());
        }
        self.save();
    }

    fn note_remote_off(&mut self, host: usize, pending: &Pending) {
        if self.remote_off_notices.insert(self.hosts[host].id) {
            self.inform(format!(
                "{} on {} asked for {}. Remote control is off (Settings → Remote Hosts).",
                pending.request.requester, self.settings.hosts[host].label, pending.request.action
            ));
        }
    }

    fn resolve_remote_mute(&self, host: usize, pending: &Pending) -> Result<MuteTarget, Outcome> {
        let request = &pending.request;
        let Some(window_id) = request.args["window_id"].as_str() else {
            return Err(Outcome::error(
                "bad_request",
                "Remote client.tab.mute requires window_id and muted; nothing was done.",
            ));
        };
        if !request.args["muted"].is_boolean() {
            return Err(Outcome::error(
                "bad_request",
                "Remote client.tab.mute requires window_id and muted; nothing was done.",
            ));
        }
        let model = &self.hosts[host].model;
        if !model.connected || pending.received.elapsed() >= MAX_WAIT {
            return Err(Outcome::error(
                "internal",
                "Rex Rune did not act in time or the host disconnected; nothing was done.",
            ));
        }
        let arg_session = request.args["session_id"].as_str();
        let env_session = request.session_id.as_deref();
        let env_block = request.block_id.as_deref();
        if let Some(session_id) = arg_session {
            if env_session.is_some_and(|id| id != session_id) {
                return Err(Outcome::error(
                    "refused",
                    "The requested tab does not belong to the request's session; nothing was done.",
                ));
            }
            if !model.sessions.iter().any(|s| s.session_id == session_id) {
                return Err(Outcome::error(
                    "not_found",
                    "That session does not exist on this host.",
                ));
            }
            if !model.views.contains_key(session_id) {
                return Ok(MuteTarget::FetchSession(session_id.to_owned()));
            }
            let Some(target) = self.tab_target(host, session_id, window_id) else {
                return Err(Outcome::error(
                    "not_found",
                    "That tab does not exist in the requested session.",
                ));
            };
            if env_block.is_some_and(|block| !self.tab_has_block(&target, block)) {
                return Err(Outcome::error(
                    "refused",
                    "The requested pane does not belong to that tab; nothing was done.",
                ));
            }
            return Ok(MuteTarget::Ready(target));
        }
        if let Some(target) = self.find_tab(host, window_id, None) {
            if env_session.is_some_and(|id| id != target.session) {
                return Err(Outcome::error(
                    "refused",
                    "The requested tab does not belong to the request's session; nothing was done.",
                ));
            }
            if env_block.is_some_and(|block| !self.tab_has_block(&target, block)) {
                return Err(Outcome::error(
                    "refused",
                    "The requested pane does not belong to that tab; nothing was done.",
                ));
            }
            return Ok(MuteTarget::Ready(target));
        }
        if let Some(session_id) = env_session
            && model.sessions.iter().any(|s| s.session_id == session_id)
            && !model.views.contains_key(session_id)
        {
            return Ok(MuteTarget::FetchSession(session_id.to_owned()));
        }
        Err(Outcome::error(
            "not_found",
            "That tab does not exist on this host.",
        ))
    }

    fn apply_remote_mute(&mut self, host: usize, pending: Pending, target: TabTarget) {
        let muted = pending.request.args["muted"]
            .as_bool()
            .expect("validated muted bool");
        let changed = self.set_tab_muted(&target, muted);
        let notice = changed.then(|| {
            let verb = if muted { "muted" } else { "unmuted" };
            format!(
                "{}: {} {verb} \"{}\"",
                self.settings.hosts[host].label,
                pending.request.requester,
                sanitize_label(&target.name)
            )
        });
        self.remote_reply_with_notice(host, pending, Outcome::Performed, notice);
    }

    fn remote_gate(&mut self, host: usize, pending: &Pending) -> Result<Remote, Outcome> {
        let request = &pending.request;
        let Some(spec) = actions::offered_specs().find(|spec| spec.name == request.action) else {
            return Err(Outcome::error(
                "not_supported",
                "This remote action is not supported by Rex Rune; nothing was done.",
            ));
        };
        let remote = spec.remote();
        if let Remote::Never(message) = remote {
            return Err(Outcome::error(
                "not_supported",
                format!(
                    "{} is not available remotely. {message} Nothing was done.",
                    request.action
                ),
            ));
        }
        if remote == Remote::OpenUrl
            && (!self.hosts[host].model.connected || pending.received.elapsed() >= MAX_WAIT)
        {
            return Err(Outcome::error(
                "internal",
                "Rex Rune did not act in time or the host disconnected; nothing was done.",
            ));
        }
        if !self.settings.hosts[host].remote_control {
            self.note_remote_off(host, pending);
            return Err(Outcome::error("refused", REMOTE_OFF));
        }
        if remote == Remote::OpenUrl && !super::platform::open::URL_SUPPORTED {
            return Err(Outcome::error(
                "not_supported",
                "Opening URLs is not supported on this platform.",
            ));
        }
        if !spec.accepts(&request.args) {
            return Err(Outcome::error(
                "bad_request",
                format!(
                    "Invalid arguments for {}; nothing was done.",
                    request.action
                ),
            ));
        }
        Ok(remote)
    }

    fn remote_view_policy(
        &self,
        host: usize,
        pending: &Pending,
        field_focused: bool,
        navigation: bool,
    ) -> Result<(), Outcome> {
        let request = &pending.request;
        let selecting = request.action == actions::SELECT_SESSION;
        let model = &self.hosts[host].model;
        let refused = if self.panel.is_some() {
            Some("A dialog or popup is open")
        } else if field_focused {
            Some("A text field has focus")
        } else if self.bindings.sequence.depth > 0 {
            Some("A key sequence is pending")
        } else if !selecting && self.active != host {
            Some("This host is not on screen")
        } else if request.session_id.as_ref().is_some_and(|id| {
            if selecting {
                request.args["session_id"].as_str() != Some(id.as_str())
            } else {
                model.selected.as_ref() != Some(id)
            }
        }) {
            Some("The requested session is not on screen")
        } else if request
            .block_id
            .as_deref()
            .is_some_and(|id| model.focused() != Some(id))
        {
            Some("The requested pane is not focused")
        } else if navigation && self.last_keypress.is_some_and(|at| at.elapsed() < TYPING) {
            Some("The person is typing; try again after a pause")
        } else if self.navigation.pending.is_some() || self.remote_navigation.is_some() {
            Some("Another navigation is still in progress")
        } else {
            None
        };
        if let Some(reason) = refused {
            return Err(Outcome::error(
                "refused",
                format!("{reason}; nothing was done."),
            ));
        }
        if !self.hosts[host].model.connected || pending.received.elapsed() >= MAX_WAIT {
            return Err(Outcome::error(
                "internal",
                "Rex Rune did not act in time or the host disconnected; nothing was done.",
            ));
        }
        if selecting {
            self.session_visit(host, &request.args)?;
            return Ok(());
        }
        if request.action != "client.sidebar.toggle" && self.model().window().is_none() {
            return Err(Outcome::error(
                "internal",
                "No tab is on screen; nothing was done.",
            ));
        }
        if request.action == "client.tab.goto"
            && actions::tab_index(
                &request.args,
                self.model().view().map_or(0, |v| v.windows.len()),
            )
            .is_none()
        {
            return Err(Outcome::error(
                "bad_request",
                "That tab index is out of range; nothing was done.",
            ));
        }
        if request.action == "pane.scroll" && self.active_terminal().is_none() {
            return Err(Outcome::error(
                "internal",
                "No terminal is on screen; nothing was done.",
            ));
        }
        Ok(())
    }

    pub(super) fn remote_perform(&mut self, host: usize, pending: Pending, tx: &mut Tx) {
        // A sync wake may outlive its socket. Do not execute or answer it on the replacement.
        if pending.epoch != self.hosts[host].model.connection_epoch {
            return;
        }
        let navigation = match self.remote_gate(host, &pending) {
            Err(outcome) => {
                self.remote_reply(host, pending, outcome);
                return;
            }
            Ok(Remote::TabState) => {
                self.remote_mute(host, pending, tx);
                return;
            }
            Ok(Remote::OpenUrl) => {
                let outcome = self.remote_open_url(host, &pending);
                self.remote_reply(host, pending, outcome);
                return;
            }
            Ok(Remote::View { navigation }) => navigation,
            Ok(Remote::Never(_)) => unreachable!("remote_gate refused this action"),
        };
        // Rune supplies Tx focus for input handlers, but not AppHandle::update.
        // Remote requests arrive through the latter, so inspect mounted search editors too.
        let field_focused = tx
            .focused()
            .is_some_and(|key| key != super::input::TERMINAL_FOCUS)
            || self.model().window().is_some_and(|window| {
                rex_rune::layout::placements(window, None)
                    .0
                    .iter()
                    .any(|p| {
                        self.terminals
                            .get(&self.term_key(&p.block))
                            .and_then(|t| t.search.as_ref())
                            .is_some_and(|edit| edit.focused)
                    })
            });
        let outcome = match self.remote_view_policy(host, &pending, field_focused, navigation) {
            Err(outcome) => outcome,
            Ok(()) => {
                if pending.request.action == actions::SELECT_SESSION {
                    let visit = self
                        .session_visit(host, &pending.request.args)
                        .expect("validated above");
                    if let Some(id) = self.navigate_remote(visit, tx) {
                        self.remote_navigation = Some(Navigation {
                            host: self.hosts[host].id,
                            pending,
                            id,
                            deadline: Instant::now() + MAX_WAIT,
                        });
                        return;
                    }
                    self.remote_reply(
                        host,
                        pending,
                        Outcome::error("internal", "Navigation could not start."),
                    );
                    return;
                }
                if actions::run(self, &pending.request.action, &pending.request.args, tx) {
                    Outcome::Performed
                } else {
                    Outcome::error("internal", "The action could not run; nothing was done.")
                }
            }
        };
        self.remote_reply(host, pending, outcome);
    }

    fn remote_open_url(&mut self, host: usize, pending: &Pending) -> Outcome {
        use super::platform::open;

        let input = pending.request.args["url"]
            .as_str()
            .expect("validated URL argument");
        let Some(url) = web_url(input) else {
            return Outcome::error(
                "refused",
                "Only well-formed absolute HTTP or HTTPS URLs without credentials, up to 8192 bytes, can be opened.",
            );
        };
        let Some(rate) = self.hosts[host].url_opens.after_open(Instant::now()) else {
            return Outcome::error(
                "refused",
                "This host has reached the limit of five link open attempts in 30 seconds. Try again shortly.",
            );
        };
        #[cfg(test)]
        let launch = self.url_opener_result.map_or_else(
            || {
                self.opened_links.push(url.into());
                Ok(())
            },
            |result| result(),
        );
        #[cfg(not(test))]
        let launch = open::launch_url(&url);
        let outcome = match launch {
            Ok(()) => Outcome::Performed,
            Err(open::LaunchUrlError::Busy) => {
                return Outcome::error(
                    "refused",
                    "Too many desktop URL openers are still running. Wait for one to finish.",
                );
            }
            Err(open::LaunchUrlError::Io(error)) => Outcome::error(
                "internal",
                format!("Could not start the desktop URL opener: {error}"),
            ),
        };
        self.hosts[host].url_opens = rate;
        outcome
    }

    fn remote_mute(&mut self, host: usize, pending: Pending, tx: &mut Tx) {
        match self.resolve_remote_mute(host, &pending) {
            Ok(MuteTarget::Ready(target)) => self.apply_remote_mute(host, pending, target),
            Ok(MuteTarget::FetchSession(session)) => {
                self.next_fetch_id += 1;
                let fetch_id = self.next_fetch_id;
                let deadline = pending.received + MAX_WAIT;
                let epoch = pending.epoch;
                self.send(
                    host,
                    HostCommand::FetchView {
                        id: fetch_id,
                        epoch,
                        deadline,
                        session: session.clone(),
                    },
                );
                self.remote_mutes.push(PendingMute {
                    host: self.hosts[host].id,
                    pending,
                    fetch_id,
                    session,
                    deadline,
                });
                tx.wake_after(deadline.saturating_duration_since(Instant::now()));
            }
            Err(outcome) => self.remote_reply(host, pending, outcome),
        }
    }

    pub(super) fn poll_remote_mutes(&mut self, now: Instant) -> bool {
        let mut completions = HashMap::new();
        for host in &mut self.hosts {
            if !host.model.view_fetches.is_empty() {
                for (id, outcome) in std::mem::take(&mut host.model.view_fetches) {
                    completions.insert((host.id, id), outcome);
                }
            }
        }
        if self.remote_mutes.is_empty() {
            return false;
        }
        let mutes = std::mem::take(&mut self.remote_mutes);
        let mut changed = false;
        for mute in mutes {
            let Some(host) = self.host_index(mute.host) else {
                changed = true;
                continue;
            };
            let model = &self.hosts[host].model;
            if !model.connected || model.connection_epoch != mute.pending.epoch {
                changed = true;
                continue;
            }
            if !self.settings.hosts[host].remote_control {
                changed = true;
                self.remote_reply(host, mute.pending, Outcome::error("refused", REMOTE_OFF));
                continue;
            }
            let view_loaded = model.views.contains_key(&mute.session);
            let fetch_done = completions.get(&(mute.host, mute.fetch_id)).copied();
            if view_loaded || fetch_done.is_some() {
                changed = true;
                if view_loaded {
                    match self.resolve_remote_mute(host, &mute.pending) {
                        Ok(MuteTarget::Ready(target)) => {
                            self.apply_remote_mute(host, mute.pending, target);
                        }
                        Ok(MuteTarget::FetchSession(_)) => {
                            self.remote_reply(
                                host,
                                mute.pending,
                                Outcome::error(
                                    "internal",
                                    "Could not load the session view; nothing was done.",
                                ),
                            );
                        }
                        Err(outcome) => self.remote_reply(host, mute.pending, outcome),
                    }
                } else if fetch_done == Some(ViewFetchOutcome::NotFound)
                    || !self.hosts[host]
                        .model
                        .sessions
                        .iter()
                        .any(|s| s.session_id == mute.session)
                {
                    self.remote_reply(
                        host,
                        mute.pending,
                        Outcome::error("not_found", "That session does not exist on this host."),
                    );
                } else {
                    self.remote_reply(
                        host,
                        mute.pending,
                        Outcome::error(
                            "internal",
                            "Could not load the session view; nothing was done.",
                        ),
                    );
                }
            } else if now >= mute.deadline {
                changed = true;
                self.remote_reply(
                    host,
                    mute.pending,
                    Outcome::error(
                        "internal",
                        "Rex Rune did not load the session view in time; nothing was done.",
                    ),
                );
            } else {
                self.remote_mutes.push(mute);
            }
        }
        changed
    }

    pub(super) fn next_remote_mute_deadline(&self, now: Instant) -> Option<Duration> {
        self.remote_mutes
            .iter()
            .map(|m| m.deadline.saturating_duration_since(now))
            .min()
    }

    pub(super) fn session_visit(
        &self,
        host: usize,
        args: &serde_json::Value,
    ) -> Result<Visit, Outcome> {
        let model = &self.hosts[host].model;
        let session = args["session_id"].as_str().unwrap_or_default();
        let window = args["window_id"].as_str();
        if !model.sessions.iter().any(|s| s.session_id == session) {
            return Err(Outcome::error(
                "not_found",
                "That session does not exist on this host.",
            ));
        }
        // For an uncached session the server checks window membership during focus;
        // attachment fills the cache so a failed acknowledgement can name not_found.
        if let (Some(window), Some(view)) = (window, model.views.get(session))
            && !view
                .windows
                .iter()
                .any(|w| w.window_id.as_deref() == Some(window))
        {
            return Err(Outcome::error(
                "not_found",
                "That tab does not exist in the requested session.",
            ));
        }
        Ok(Visit {
            host: self.hosts[host].id,
            session: session.into(),
            window: window.map(str::to_owned),
        })
    }

    /// Success means the worker acknowledged navigation and the target is showing.
    /// A disconnect abandons the call: its id must never reach a replacement socket.
    pub(super) fn poll_remote_navigation(&mut self, now: Instant) -> bool {
        let Some(navigation) = self.remote_navigation.take() else {
            return false;
        };
        let Some(host) = self.host_index(navigation.host) else {
            return true;
        };
        let model = &self.hosts[host].model;
        if !model.connected || model.connection_epoch != navigation.pending.epoch {
            return true;
        }
        let result = model
            .navigation_result
            .filter(|(id, _)| *id == navigation.id);
        let outcome = if let Some((_, success)) = result {
            let args = &navigation.pending.request.args;
            let showing = self.active == host
                && model.selected.as_deref() == args["session_id"].as_str()
                && args["window_id"].as_str().is_none_or(|id| {
                    model.window().and_then(|w| w.window_id.as_deref()) == Some(id)
                });
            if success && showing {
                Some(Outcome::Performed)
            } else if let Err(error) = self.session_visit(host, args) {
                Some(error)
            } else {
                Some(Outcome::error(
                    "internal",
                    "Navigation failed or the view changed before it completed.",
                ))
            }
        } else if now >= navigation.deadline {
            Some(Outcome::error(
                "internal",
                "Rex Rune did not finish navigation in five seconds.",
            ))
        } else if self
            .navigation
            .pending
            .as_ref()
            .is_none_or(|p| p.id != navigation.id)
        {
            Some(Outcome::error("internal", "Navigation was interrupted."))
        } else {
            None
        };
        if let Some(outcome) = outcome {
            self.remote_reply(host, navigation.pending, outcome);
            true
        } else {
            self.remote_navigation = Some(navigation);
            false
        }
    }

    pub(super) fn remote_reply(&mut self, host: usize, pending: Pending, outcome: Outcome) {
        let notice = (outcome == Outcome::Performed).then(|| {
            format!(
                "{}: {} performed {}",
                self.settings.hosts[host].label, pending.request.requester, pending.request.action
            )
        });
        self.remote_reply_with_notice(host, pending, outcome, notice);
    }

    fn remote_reply_with_notice(
        &mut self,
        host: usize,
        pending: Pending,
        outcome: Outcome,
        notice: Option<String>,
    ) {
        log::info!(
            "Remote control on {}: {} requested {}: {:?}",
            self.settings.hosts[host].label,
            pending.request.requester,
            pending.request.action,
            outcome
        );
        if let Some(text) = notice {
            self.inform(text);
        }
        self.send(
            host,
            HostCommand::PerformReply {
                epoch: pending.epoch,
                call_id: pending.request.call_id,
                outcome,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Instant, MAX_URL_BYTES, UrlOpenRate, web_url};

    #[test]
    fn accepts_absolute_http_and_https_urls() {
        for url in [
            "https://example.com/",
            "HTTPS://example.com",
            "http://127.0.0.1:3000/?name=some%20text&redirect=%2F#page",
            "http://[::1]:3000/",
            "https://bücher.example/é",
        ] {
            assert!(web_url(url).is_some(), "{url}");
        }
        let base = "https://example.com/";
        let limit = format!("{base}{}", "x".repeat(MAX_URL_BYTES - base.len()));
        assert_eq!(web_url(&limit).unwrap().as_str(), limit);
        assert!(web_url(&format!("{limit}x")).is_none());
        let expands = format!("{base}{}", "é".repeat(1400));
        assert!(expands.len() < MAX_URL_BYTES);
        assert!(web_url(&expands).is_none());
    }

    #[test]
    fn remote_url_rejects_oversized_input_even_when_the_normalized_url_is_short() {
        let input = format!("https://example.com/{}done", "./".repeat(MAX_URL_BYTES / 2));
        assert!(input.len() > MAX_URL_BYTES);
        assert_eq!(
            url::Url::parse(&input).unwrap().as_str(),
            "https://example.com/done"
        );
        assert!(web_url(&input).is_none(), "the raw byte cap must apply");
    }

    #[test]
    fn rejects_non_web_urls_and_syntax_that_needs_repair() {
        for url in [
            "",
            "/etc/passwd",
            "//example.com/",
            "-https://example.com/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/plain,hello",
            "custom://example.com/",
            "https:example.com",
            "https:/example.com",
            "https:///example.com",
            "https://",
            "https://example.com:99999/",
            "https://[::1",
            "https://user:password@example.com/",
            "https://@example.com/",
            " https://example.com/",
            "https://example.com/ ",
            "https://exa\tmple.com/",
            "https://example.com/\n",
            "https://example.com/\0",
            "https://example.com/\u{0085}",
            "https://example.com/?q=one two",
            "https://example.com/\\path",
            "https://example.com/%oops",
        ] {
            assert!(web_url(url).is_none(), "{url:?}");
        }
    }

    #[test]
    fn normalizes_before_opening_without_double_encoding() {
        for (input, expected) in [
            ("HTTPS://EXAMPLE.COM", "https://example.com/"),
            (
                "HTTPS://bücher.example/é",
                "https://xn--bcher-kva.example/%C3%A9",
            ),
            (
                "HTTPS://example.com/%2F?q=some%20text",
                "https://example.com/%2F?q=some%20text",
            ),
        ] {
            assert_eq!(web_url(input).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn rejects_literal_unicode_format_characters_in_hosts_and_paths() {
        for c in ['\u{202e}', '\u{200b}', '\u{feff}'] {
            assert!(web_url(&format!("https://exam{c}ple.com/")).is_none());
            assert!(web_url(&format!("https://example.com/a{c}b")).is_none());
        }
    }

    #[test]
    fn per_host_rate_allows_five_opens_in_a_rolling_thirty_seconds() {
        let now = Instant::now();
        let mut rate = UrlOpenRate::default();
        for second in 0..5 {
            rate = rate.after_open(now + Duration::from_secs(second)).unwrap();
        }
        assert!(
            rate.after_open(now + Duration::from_millis(29999))
                .is_none()
        );
        assert!(
            UrlOpenRate::default().after_open(now).is_some(),
            "another host has its own budget"
        );
        let later = now + Duration::from_secs(30);
        let rate = rate.after_open(later).unwrap();
        assert!(
            rate.after_open(later).is_none(),
            "only the oldest open expired"
        );
        assert!(rate.after_open(later + Duration::from_secs(1)).is_some());
    }
}
