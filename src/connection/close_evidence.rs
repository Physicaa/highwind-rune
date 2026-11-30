//! Conditional close evidence is independent of Activity presentation and layout cutoffs.
use super::{HostModel, Shared, activity, session};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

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
                if let Some(session) = session {
                    m.close_evidence.event(session, event.seq, &event.payload);
                } else {
                    m.close_evidence.invalidate(None, block, event.seq);
                }
            })
        }
        "event_dropped" => shared.update(|m| {
            let session = session.filter(|id| m.sessions.iter().any(|s| s.session_id == *id));
            m.close_evidence.invalidate(session, block, event.seq);
        }),
        "block_closed" | "session_destroyed" => shared.update(|m| {
            m.close_evidence.invalidate(session, block, event.seq);
        }),
        "session_view_changed" => {
            shared.update(|m| match (session, event.payload["revision"].as_u64()) {
                (Some(session), Some(revision)) => {
                    if m.views
                        .get(session)
                        .is_none_or(|view| view.revision < revision)
                    {
                        m.close_evidence.view_pending(session, revision);
                    }
                }
                _ => m.close_evidence.invalidate(session, None, event.seq),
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
                pane.activity_seq = seq;
            }
        }
    }

    pub(super) fn forget(&mut self, block: &str) {
        self.panes.remove(block);
    }

    pub(super) fn forget_session(&mut self, session: &str) {
        self.pending.remove(session);
        self.panes.retain(|_, p| p.placement.session != session);
    }

    pub(super) fn event(&mut self, session: &str, seq: u64, event: &Value) {
        if event["creator_name"] != activity::TERMINAL {
            return;
        }
        if let Some(pane) = event["block_id"]
            .as_str()
            .and_then(|id| self.panes.get_mut(id))
            && pane.placement.session == session
            && seq > pane.layout_seq
        {
            match event["name"].as_str() {
                Some("process_changed") => pane.process(seq, Source::Event, &event["payload"]),
                Some(name @ ("program_status_changed" | "program_status_removed")) => {
                    pane.status_event(seq, name, &event["payload"])
                }
                _ => {}
            }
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
                    .filter(|r| r.seq >= pane.activity_seq)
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

/// The captured close target. Bulk actions revalidate the whole affected set before the first RPC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Pane { window: String, block: String },
    OtherPanes { window: String, keep: String },
    Tab(String),
    OtherTabs { keep: String },
    Layer { window: String, layer: String },
    Session,
}

#[derive(Clone, Debug)]
pub struct Attempt {
    pub id: u64,
    epoch: u64,
    session: String,
    target: Target,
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
        inventory: Option<&[String]>,
    ) -> Option<Self> {
        if !model.connected || model.close_evidence.pending.contains_key(session) {
            return None;
        }
        let view = model.views.get(session)?;
        if target == Target::Session && inventory == Some(&[]) && view.windows.is_empty() {
            return Some(Self {
                id,
                epoch: model.connection_epoch,
                session: session.into(),
                target,
                members: Vec::new(),
                proofs: BTreeMap::new(),
            });
        }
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
        if matches!(target, Target::Session) {
            let inventory = inventory?;
            let ids: HashSet<_> = inventory.iter().collect();
            if ids.len() != inventory.len()
                || ids.len() != proofs.len()
                || !proofs.keys().all(|id| ids.contains(id))
            {
                return None;
            }
        }
        Some(Self {
            id,
            epoch: model.connection_epoch,
            session: session.into(),
            target,
            members,
            proofs,
        })
    }

    pub(super) fn requests(&self, model: &HostModel) -> Option<Vec<(&'static str, Value)>> {
        if !model.connected
            || model.connection_epoch != self.epoch
            || model.close_evidence.pending.contains_key(&self.session)
        {
            return None;
        }
        let view = model.views.get(&self.session)?;
        let members = if self.target == Target::Session && view.windows.is_empty() {
            Vec::new()
        } else {
            self.target.members(view)?
        };
        if members != self.members
            || self.proofs.iter().any(|(block, proof)| {
                model.idle_proof(&self.session, block).as_ref() != Some(proof)
            })
        {
            return None;
        }
        let session = &self.session;
        Some(match &self.target {
            Target::Pane { .. } | Target::OtherPanes { .. } => members
                .iter()
                .flat_map(|(_, blocks)| blocks)
                .map(|block| {
                    (
                        "block.close",
                        json!({"session_id": session, "block_id": block}),
                    )
                })
                .collect(),
            Target::Tab(_) | Target::OtherTabs { .. } => members
                .iter()
                .map(|(tab, _)| {
                    (
                        "session.close_window",
                        json!({"session_id": session, "window_id": tab}),
                    )
                })
                .collect(),
            Target::Layer { layer, .. } => vec![(
                "session.close_layer",
                json!({"session_id": session, "layer_id": layer}),
            )],
            Target::Session => vec![("session.destroy", json!({"session_id": session}))],
        })
    }
}
