//! Conditional close evidence is independent of Activity presentation and layout cutoffs.
use super::{HostModel, Shared, activity, session};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Source {
    Event,
    Reply,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdleProof {
    connection_epoch: u64,
    session: String,
    placement_generation: u64,
    seq: u64,
    source: Source,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ReadStamp(u64, u64);

#[derive(Clone, Debug, Eq, PartialEq)]
struct Placement {
    session: String,
    window: String,
    layer: Option<String>,
}

#[derive(Clone, Debug)]
struct Pane {
    placement: Placement,
    generation: u64,
    layout_seq: u64,
    process_seq: u64,
    activity_seq: u64,
    shell: Option<u64>,
    candidate: Option<(u64, Source)>,
    status_read: bool,
    status: Option<(u64, BTreeMap<String, bool>)>,
}

impl Pane {
    fn new(placement: Placement, generation: u64, layout_seq: u64) -> Self {
        Self {
            placement,
            generation,
            layout_seq,
            process_seq: 0,
            activity_seq: 0,
            shell: None,
            candidate: None,
            status_read: false,
            status: None,
        }
    }

    fn process(&mut self, seq: u64, source: Source, body: &Value) {
        let floor = self.process_seq.max(self.activity_seq);
        if seq < floor {
            return;
        }
        self.candidate = None;
        if seq <= floor {
            return;
        }
        self.process_seq = seq;
        if !body["last_exit"].is_null() {
            return;
        }
        let foreground = &body["foreground"];
        let child = &body["child"];
        let ancestors = match &body["ancestors"] {
            Value::Null => &[][..],
            Value::Array(ancestors) => ancestors.as_slice(),
            _ => return,
        };
        let login = ancestors.last().filter(|p| p["name"] == "login");
        if let Some(login) = login {
            let id = pid(login);
            if id.is_none()
                || ((source == Source::Reply || !child.is_null())
                    && (child["name"] != "login" || pid(child) != id))
            {
                return;
            }
        }
        let own = match (child, ancestors) {
            // A live observation at the prompt omits child and ancestry. Its PID
            // can match an established shell, but it cannot establish one.
            (Value::Null, []) if source == Source::Event => self.shell,
            (Value::Object(_), _) if child["name"] != "login" => shell_pid(child),
            (_, [.., shell, login]) if login["name"] == "login" => shell_pid(shell),
            (_, [login]) if login["name"] == "login" => shell_pid(foreground),
            (Value::Null, [.., own]) => shell_pid(own),
            _ => None,
        };
        let Some(pid) = own else { return };
        if self.shell.is_some_and(|established| established != pid) {
            return;
        }
        self.shell = Some(pid);
        let at_prompt =
            ancestors.is_empty() || matches!(ancestors, [login] if login["name"] == "login");
        if at_prompt && shell_pid(foreground) == Some(pid) {
            self.candidate = Some((seq, source));
        }
    }

    fn status_event(&mut self, seq: u64, name: &str, body: &Value) {
        if seq < self.activity_seq {
            return;
        }
        self.candidate = None;
        let previous = std::mem::replace(&mut self.activity_seq, seq);
        if let Some((cut, records)) = &mut self.status
            && seq >= *cut
        {
            let ok = seq > previous
                && seq > *cut
                && match name {
                    "program_status_changed" => record_id(body).is_some_and(|id| {
                        records.insert(id, veto(&body["record"]));
                        true
                    }),
                    _ => body["ids"].as_array().is_some_and(|ids| {
                        ids.iter().all(|id| {
                            id.as_str().is_some_and(|id| {
                                records.remove(id);
                                true
                            })
                        })
                    }),
                };
            if !ok {
                self.status = None;
            }
        }
    }
}

fn shell_pid(process: &Value) -> Option<u64> {
    let name = process["name"].as_str()?;
    if !process["script"].is_null() || !super::titles::is_shell(name) {
        return None;
    }
    pid(process)
}

fn pid(process: &Value) -> Option<u64> {
    process["pid"].as_u64().filter(|&pid| pid != 0)
}

fn record_id(body: &Value) -> Option<String> {
    match body.get("id") {
        None | Some(Value::Null) => Some(String::new()),
        Some(id) => id.as_str().map(str::to_owned),
    }
}

fn veto(record: &Value) -> bool {
    !matches!(record["state"].as_str(), Some("idle" | "done" | "error"))
}

pub(super) fn observe_event(shared: &Shared, event: &rexrs::Event) {
    let session = event
        .session_id
        .as_deref()
        .or_else(|| event.payload["session_id"].as_str());
    let block = event.payload["block_id"]
        .as_str()
        .filter(|id| !id.is_empty());
    match event.name.as_str() {
        "block_event"
            if matches!(
                event.payload["name"].as_str(),
                Some("process_changed" | "program_status_changed" | "program_status_removed")
            ) =>
        {
            shared.update(|m| {
                if let (Some(session), Some(block)) = (session, block) {
                    m.close_evidence
                        .event(session, block, event.seq, &event.payload);
                } else {
                    m.close_evidence.invalidate(session, block, event.seq);
                }
            })
        }
        "event_dropped" => shared.update(|m| {
            let session = session.filter(|id| m.sessions.iter().any(|s| s.session_id == *id));
            m.close_evidence.invalidate(session, block, event.seq);
            m.close_evidence.membership_changed(session, event.seq);
        }),
        "block_closed" | "session_destroyed" => shared.update(|m| {
            m.close_evidence.invalidate(session, block, event.seq);
            m.close_evidence.membership_changed(session, event.seq);
        }),
        "block_created" | "block_moved" | "window_created" | "window_closed"
        | "session_created" => shared.update(|m| {
            m.close_evidence.membership_changed(session, event.seq);
        }),
        "session_view_changed" => {
            shared.update(|m| {
                // A revision hides what changed. A newer inventory covers it, including
                // when the cached empty view has not caught up yet.
                m.close_evidence.membership_changed(session, event.seq);
                match (session, event.payload["revision"].as_u64()) {
                    (Some(session), Some(revision)) => {
                        if m.views
                            .get(session)
                            .is_none_or(|view| view.revision < revision)
                        {
                            m.close_evidence.view_pending(session, revision);
                        }
                    }
                    _ => m.close_evidence.invalidate(session, None, event.seq),
                }
            })
        }
        _ => {}
    }
}

#[derive(Clone, Debug, Default)]
pub struct Evidence {
    generation: u64,
    panes: HashMap<String, Pane>,
    pending: HashMap<String, u64>,
    membership: HashMap<String, u64>,
    unscoped_membership: u64,
}

impl Evidence {
    pub(super) fn layout(&mut self, views: &HashMap<String, session::ViewResponse>, seq: u64) {
        let mut placements = HashMap::new();
        let mut ambiguous = HashSet::new();
        for (session, view) in views {
            for window in &view.windows {
                for (index, layer) in window.layers.iter().enumerate() {
                    for block in &layer.blocks {
                        let Some(id) = block.block_id.as_deref().filter(|id| !id.is_empty()) else {
                            continue;
                        };
                        let placement = window
                            .window_id
                            .as_deref()
                            .filter(|id| !id.is_empty())
                            .filter(|_| {
                                layer.layer_id.as_ref().is_some_and(|id| !id.is_empty())
                                    || (index == 0 && layer.kind == "tiled")
                            })
                            .filter(|_| block.creator_name.as_deref() == Some(activity::TERMINAL))
                            .map(|window| Placement {
                                session: session.clone(),
                                window: window.into(),
                                layer: layer.layer_id.clone(),
                            });
                        if placements.insert(id, placement).is_some() {
                            ambiguous.insert(id);
                        }
                    }
                }
            }
        }
        self.panes.retain(|id, pane| {
            !ambiguous.contains(id.as_str())
                && placements.get(id.as_str()).and_then(Option::as_ref) == Some(&pane.placement)
        });
        for (id, placement) in placements {
            if !ambiguous.contains(id)
                && !self.panes.contains_key(id)
                && let Some(placement) = placement
            {
                self.generation += 1;
                self.panes
                    .insert(id.into(), Pane::new(placement, self.generation, seq));
            }
        }
    }

    pub(super) fn view(&mut self, session: &str, revision: u64) {
        if self
            .pending
            .get(session)
            .is_some_and(|&needed| revision >= needed)
        {
            self.pending.remove(session);
        }
    }

    pub(super) fn view_pending(&mut self, session: &str, revision: u64) {
        let pending = self.pending.entry(session.into()).or_default();
        *pending = revision.max(*pending);
    }

    pub(super) fn invalidate(&mut self, session: Option<&str>, block: Option<&str>, seq: u64) {
        for (id, pane) in &mut self.panes {
            if block.map_or_else(
                || session.is_none_or(|s| s == pane.placement.session),
                |b| b == id,
            ) {
                self.generation += 1;
                *pane = Pane::new(
                    pane.placement.clone(),
                    self.generation,
                    pane.layout_seq.max(seq),
                );
                pane.process_seq = seq;
            }
        }
    }

    pub(super) fn forget(&mut self, block: &str) {
        self.panes.remove(block);
    }

    pub(super) fn forget_session(&mut self, session: &str, seq: u64) {
        self.pending.remove(session);
        self.membership_changed(Some(session), seq);
    }

    fn membership_changed(&mut self, session: Option<&str>, seq: u64) {
        let floor = match session {
            Some(session) => self.membership.entry(session.into()).or_default(),
            None => &mut self.unscoped_membership,
        };
        *floor = (*floor).max(seq);
    }

    fn membership_cut(&self, session: &str) -> [u64; 2] {
        let scoped = self.membership.get(session).copied().unwrap_or_default();
        [self.unscoped_membership, scoped]
    }

    fn inventory_is_current(&self, session: &str, seq: u64) -> bool {
        seq >= self
            .unscoped_membership
            .max(self.membership.get(session).copied().unwrap_or_default())
    }

    fn event(&mut self, session: &str, block: &str, seq: u64, event: &Value) {
        if event["creator_name"]
            .as_str()
            .is_some_and(|name| name != activity::TERMINAL)
        {
            return;
        }
        let Some(pane) = self.panes.get_mut(block) else {
            return;
        };
        if seq <= pane.layout_seq {
            return;
        }
        if pane.placement.session != session || event["creator_name"] != activity::TERMINAL {
            // A report through a different session makes the cached placement suspect.
            self.invalidate(None, Some(block), seq);
            return;
        }
        match event["name"].as_str() {
            Some("process_changed") => pane.process(seq, Source::Event, &event["payload"]),
            Some(name @ ("program_status_changed" | "program_status_removed")) => {
                pane.status_event(seq, name, &event["payload"])
            }
            _ => {}
        }
    }
}

impl HostModel {
    pub(super) fn close_read_stamp(&self, session: &str, block: &str) -> Option<ReadStamp> {
        let pane = self.close_evidence.panes.get(block)?;
        (pane.placement.session == session)
            .then_some(ReadStamp(self.connection_epoch, pane.generation))
    }

    pub(super) fn close_read(
        &mut self,
        session: &str,
        block: &str,
        stamp: Option<ReadStamp>,
        method: &str,
        reply: Option<&rexrs::Reply<Value>>,
    ) {
        if stamp.is_none() || self.close_read_stamp(session, block) != stamp {
            return;
        }
        let pane = self
            .close_evidence
            .panes
            .get_mut(block)
            .expect("stamped pane");
        let reply = reply.filter(|r| r.seq != 0 && r.seq >= pane.layout_seq);
        match method {
            "process" => match reply {
                Some(reply) => pane.process(reply.seq, Source::Reply, &reply.value),
                None => pane.candidate = None,
            },
            "program_status" => {
                let first = !std::mem::replace(&mut pane.status_read, true);
                let status = reply
                    .filter(|r| r.seq > pane.activity_seq)
                    .and_then(status_baseline);
                // Only the first, complete baseline can finish a parallel process read.
                if !first || status.is_none() {
                    pane.candidate = None;
                }
                pane.status = status;
            }
            _ => {}
        }
    }

    pub fn idle_proof(&self, session: &str, block: &str) -> Option<IdleProof> {
        let pane = self.close_evidence.panes.get(block)?;
        let (seq, source) = pane.candidate?;
        let (_, records) = pane.status.as_ref()?;
        // Bootstrap can fill evidence before the connection is ready to send commands.
        (self.connected
            && pane.placement.session == session
            && !self.close_evidence.pending.contains_key(session)
            && !records.values().any(|&entry| entry))
        .then(|| IdleProof {
            connection_epoch: self.connection_epoch,
            session: session.into(),
            placement_generation: pane.generation,
            seq,
            source,
        })
    }
}

fn status_baseline(reply: &rexrs::Reply<Value>) -> Option<(u64, BTreeMap<String, bool>)> {
    let mut records = BTreeMap::new();
    for record in reply.value["records"].as_array()? {
        if !record.is_object() || records.insert(record_id(record)?, veto(record)).is_some() {
            return None;
        }
    }
    Some((reply.seq, records))
}

/// The captured close target. Bulk actions revalidate unsent targets before each RPC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Pane { window: String, block: String },
    OtherPanes { window: String, keep: String },
    Tab(String),
    OtherTabs { keep: String },
    Layer { window: String, layer: String },
    Session,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseKey {
    Tracked(u64),
    Empty(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseResult {
    pub key: CloseKey,
    /// On rejection, skip the requests already attempted, including an uncertain send.
    pub review_after: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Attempt {
    pub key: CloseKey,
    pub(super) deadline: Instant,
    pub(super) sent: usize,
    epoch: u64,
    session: String,
    target: Target,
    inventory_seq: Option<u64>,
    membership_cut: Option<[u64; 2]>,
    members: Vec<(String, Vec<String>)>,
    proofs: BTreeMap<String, IdleProof>,
}

impl Target {
    fn members(&self, view: &session::ViewResponse) -> Option<Vec<(String, Vec<String>)>> {
        let one = |id: &str| {
            view.windows
                .iter()
                .any(|w| w.window_id.as_deref() == Some(id))
        };
        if let Self::OtherTabs { keep } = self
            && !one(keep)
        {
            return None;
        }
        let mut members = Vec::new();
        let mut windows = HashSet::new();
        for window in &view.windows {
            let id = window.window_id.as_deref().filter(|id| !id.is_empty())?;
            if !windows.insert(id) {
                return None;
            }
            let take = match self {
                Self::Tab(tab) => id == tab,
                Self::OtherTabs { keep } => id != keep,
                Self::Pane { window, .. }
                | Self::OtherPanes { window, .. }
                | Self::Layer { window, .. } => id == window,
                Self::Session => true,
            };
            if !take {
                continue;
            }
            let mut blocks = Vec::new();
            let mut kept = 0;
            let mut layers = 0;
            for layer in &window.layers {
                if let Self::Layer { layer: target, .. } = self
                    && (layer.layer_id.as_ref() != Some(target) || layer.kind != "floating")
                {
                    continue;
                }
                layers += 1;
                for block in &layer.blocks {
                    let block = block.block_id.as_ref().filter(|s| !s.is_empty())?;
                    match self {
                        Self::Pane { block: target, .. } if block != target => continue,
                        Self::OtherPanes { keep, .. } if block == keep => {
                            kept += 1;
                            continue;
                        }
                        _ => blocks.push(block.clone()),
                    }
                }
            }
            if blocks.is_empty()
                || matches!(self, Self::OtherPanes { .. }) && kept != 1
                || matches!(self, Self::Layer { .. }) && layers != 1
            {
                return None;
            }
            members.push((id.to_owned(), blocks));
        }
        (!members.is_empty()).then_some(members)
    }
}

impl Attempt {
    pub(super) fn session(&self) -> &str {
        &self.session
    }
    pub fn capture(
        model: &HostModel,
        id: u64,
        session: &str,
        target: Target,
        inventory: Option<(&[String], u64)>,
    ) -> Option<Self> {
        let view = model.views.get(session)?;
        let members = target.members(view)?;
        let mut proofs = BTreeMap::new();
        for block in members.iter().flat_map(|(_, blocks)| blocks) {
            if proofs
                .insert(block.clone(), model.idle_proof(session, block)?)
                .is_some()
            {
                return None;
            }
        }
        let inventory_seq = if target == Target::Session {
            let (inventory, seq) = inventory?;
            let ids: HashSet<_> = inventory.iter().collect();
            if ids.len() != inventory.len()
                || ids.len() != proofs.len()
                || !proofs.keys().all(|id| ids.contains(id))
            {
                return None;
            }
            Some(seq)
        } else {
            None
        };
        let membership_cut = model.close_evidence.membership_cut(session);
        Some(Self {
            key: CloseKey::Tracked(id),
            deadline: Instant::now() + Duration::from_secs(3),
            sent: 0,
            epoch: model.connection_epoch,
            session: session.into(),
            target,
            inventory_seq,
            membership_cut: inventory_seq.is_none().then_some(membership_cut),
            members,
            proofs,
        })
    }

    pub(super) fn verified_empty(session: String, epoch: u64, seq: u64, deadline: Instant) -> Self {
        Self {
            key: CloseKey::Empty(session.clone()),
            deadline,
            sent: 0,
            epoch,
            session,
            target: Target::Session,
            inventory_seq: Some(seq),
            membership_cut: None,
            members: Vec::new(),
            proofs: BTreeMap::new(),
        }
    }

    pub(super) fn settle(&self, shared: &Shared, rejected: bool) {
        shared.update(|m| {
            m.conditional_close.push(CloseResult {
                key: self.key.clone(),
                review_after: rejected.then_some(self.sent),
            })
        });
    }

    pub(super) fn next_request(&self, model: &HostModel) -> Option<(&'static str, Value, bool)> {
        let empty = matches!(self.key, CloseKey::Empty(_));
        if model.connection_epoch != self.epoch
            || self
                .membership_cut
                .is_some_and(|cut| cut != model.close_evidence.membership_cut(&self.session))
            || self.inventory_seq.is_some_and(|seq| {
                !model
                    .close_evidence
                    .inventory_is_current(&self.session, seq)
            })
        {
            return None;
        }
        let view = model.views.get(&self.session)?;
        if empty {
            return view
                .windows
                .is_empty()
                .then(|| ("session.destroy", json!({"session_id": self.session}), true));
        }
        let members = self.target.members(view)?;
        self.request_for_remaining(model, members)
    }

    fn request_for_remaining(
        &self,
        model: &HostModel,
        mut members: Vec<(String, Vec<String>)>,
    ) -> Option<(&'static str, Value, bool)> {
        let mut expected = self.members.clone();
        match &self.target {
            Target::OtherTabs { .. } => {
                let sent = expected
                    .drain(..self.sent)
                    .map(|(tab, _)| tab)
                    .collect::<HashSet<_>>();
                members.retain(|(tab, _)| !sent.contains(tab));
            }
            Target::OtherPanes { .. } => {
                let sent = expected[0].1.drain(..self.sent).collect::<HashSet<_>>();
                members[0].1.retain(|block| !sent.contains(block));
            }
            _ => {}
        }
        if members != expected
            || expected.iter().flat_map(|(_, blocks)| blocks).any(|block| {
                model.idle_proof(&self.session, block).as_ref() != self.proofs.get(block)
            })
        {
            return None;
        }
        let session = &self.session;
        let (tab, blocks) = expected.first()?;
        Some(match &self.target {
            Target::Pane { .. } | Target::OtherPanes { .. } => (
                "block.close",
                json!({"session_id": session, "block_id": blocks.first()?}),
                blocks.len() == 1,
            ),
            Target::Tab(_) | Target::OtherTabs { .. } => (
                "session.close_window",
                json!({"session_id": session, "window_id": tab}),
                expected.len() == 1,
            ),
            Target::Layer { layer, .. } => (
                "session.close_layer",
                json!({"session_id": session, "layer_id": layer}),
                true,
            ),
            Target::Session => ("session.destroy", json!({"session_id": session}), true),
        })
    }
}
