//! Conditional closes over a private control WebSocket, including the actual destructive wire.
use super::*;
use close_evidence::{Attempt, Target};
use std::collections::BTreeMap;

const PANE: &str = "block:a";
const FLOAT: &str = "block:float";
const SECOND: &str = "block:b";
const THIRD_PANE: &str = "block:c";

fn block(id: &str) -> Value {
    json!({"block_id": id, "creator_name": activity::TERMINAL})
}

fn window(id: &str, pane: &str) -> Value {
    json!({"window_id":id,"layers":[{"kind":"tiled","blocks":[block(pane)]}]})
}

fn view(id: &str, revision: u64, windows: &[Value]) -> Value {
    json!({"session_id":id,"revision":revision,"windows":windows})
}

fn own_shell() -> Value {
    let p = json!({"name":"zsh","pid":41});
    json!({"child":p,"foreground":p})
}

fn clear() -> Value {
    json!({"records":[]})
}

fn busy(state: &str) -> Value {
    json!({"records":[{"id":"job","state":state}]})
}

fn pane() -> Target {
    Target::Pane {
        window: "a".into(),
        block: PANE.into(),
    }
}

struct Fixture {
    host: HostConnection,
    listener: TcpListener,
    wire: WebSocketStream<TcpStream>,
}

impl Fixture {
    async fn start(windows: &[Value], background: Option<&[Value]>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let host = HostConnection::spawn(endpoint, None, None, None, false, None);
        let wire = accept(&listener, "rex.control.v1").await;
        let mut fixture = Self {
            host,
            listener,
            wire,
        };
        fixture.bootstrap(SESSION, windows, background).await;
        fixture
    }

    async fn bootstrap(&mut self, selected: &str, windows: &[Value], background: Option<&[Value]>) {
        welcome(&mut self.wire, 27).await;
        let req = self.request("session.bootstrap").await;
        let other = if selected == SESSION { OTHER } else { SESSION };
        let mut payload = boot_with(if background.is_some() {
            std::slice::from_ref(&other)
        } else {
            &[]
        });
        if selected != SESSION {
            payload["attach_all"]["sessions"][0]["session_id"] = json!(selected);
            payload["selected_session"]["session"]["session_id"] = json!(selected);
        }
        payload["selected_session"]["view"] = view(selected, 1, windows);
        if let Some(windows) = background {
            payload["attached_sessions"] = json!([{
                "session":{"session_id":other,"label":"background"},
                "view":view(other, 1, windows)
            }]);
        }
        reply(&mut self.wire, &req, 1, payload).await;
        connected(&self.host).await;
    }

    async fn request(&mut self, method: &str) -> Value {
        let req = next(&mut self.wire).await;
        assert_eq!(req["method"], method, "{req}");
        req
    }

    async fn read_batch(
        &mut self,
        blocks: &[(&str, bool)],
    ) -> BTreeMap<(&'static str, String), Value> {
        let mut reads = BTreeMap::new();
        for &(pane, status) in blocks {
            for name in ["program_status", "title", "process"] {
                if name == "program_status" && !status {
                    continue;
                }
                let req = self
                    .request(&format!("{}.{name}", activity::TERMINAL))
                    .await;
                assert_eq!(req["payload"]["block_id"], pane);
                reads.insert((name, pane.into()), req);
            }
        }
        reads
    }

    async fn initial(&mut self, reports: &[(&str, Value)]) {
        self.batch_replies(reports).await;
        self.fence().await;
    }

    async fn batch_replies(&mut self, reports: &[(&str, Value)]) {
        let panes = reports
            .iter()
            .map(|(id, _)| (*id, true))
            .collect::<Vec<_>>();
        let mut reads = self.read_batch(&panes).await;
        for (id, status) in reports {
            for (method, seq, value) in [
                ("process", 3, own_shell()),
                ("title", 3, json!({})),
                ("program_status", 2, status.clone()),
            ] {
                reply(
                    &mut self.wire,
                    &reads.remove(&(method, (*id).into())).unwrap(),
                    seq,
                    value,
                )
                .await;
            }
        }
    }

    fn epoch(&self) -> u64 {
        self.host.model.lock().unwrap().connection_epoch
    }

    fn command(&self, command: HostCommand) {
        self.host.commands.send(command).unwrap();
    }

    fn enqueue(&self, method: &str, payload: Value) {
        self.command(HostCommand::Request {
            method: method.into(),
            payload,
        });
    }

    async fn fence(&mut self) {
        // The first reply makes the worker receive any preceding events from this socket.
        // The second request proves it has returned to dispatch after applying them.
        for _ in 0..2 {
            self.enqueue("test.fence", json!({}));
            let req = self.request("test.fence").await;
            reply(&mut self.wire, &req, 2, json!({})).await;
        }
    }

    async fn event(&mut self, session: Option<&str>, seq: u64, name: &str, payload: Value) {
        let event = json!({"type":name,"payload":payload});
        let payload = match session {
            Some(id) => json!({"type":"session_event","payload":{"session_id":id,"event":event}}),
            None => event,
        };
        send(
            &mut self.wire,
            json!({"type":"event","seq":seq,"payload":payload}),
        )
        .await;
    }

    async fn report(&mut self, session: &str, seq: u64, id: &str, name: &str, payload: Value) {
        self.event(
            Some(session),
            seq,
            "block_event",
            json!({
                "block_id":id,"creator_name":activity::TERMINAL,"name":name,"payload":payload
            }),
        )
        .await;
    }

    async fn shell(&mut self, session: &str, seq: u64, id: &str) {
        self.report(session, seq, id, "process_changed", own_shell())
            .await;
    }

    async fn status(&mut self, session: &str, seq: u64, state: &str) {
        self.report(
            session,
            seq,
            PANE,
            "program_status_changed",
            json!({
                "id":"job","record":{"state":state}
            }),
        )
        .await;
    }

    async fn removal(&mut self, seq: u64, id: &str) {
        self.report(
            SESSION,
            seq,
            PANE,
            "program_status_removed",
            json!({"ids":[id]}),
        )
        .await;
    }

    fn capture(
        &self,
        session: &str,
        target: Target,
        inventory: Option<&[String]>,
    ) -> Option<Attempt> {
        Attempt::capture(
            &self.host.model.lock().unwrap(),
            7,
            session,
            target,
            inventory,
        )
    }

    async fn asks(&mut self, session: &str, target: Target, inventory: Option<&[String]>) {
        self.fence().await;
        assert!(
            self.capture(session, target, inventory).is_none(),
            "close would skip confirmation"
        );
        // The next RPC was the fence, so nothing destructive was sent while deciding.
    }

    async fn revalidate(&mut self, attempt: Attempt, expected: bool) {
        self.command(HostCommand::ConditionalClose(Box::new(attempt)));
        until(&self.host, |m| m.conditional_close.is_some()).await;
        assert_eq!(
            self.host.model.lock().unwrap().conditional_close,
            Some((7, expected))
        );
        if !expected {
            self.fence().await;
        }
        self.host.model.lock().unwrap().conditional_close = None;
    }

    async fn view_reply(
        &mut self,
        method: &str,
        id: &str,
        seq: u64,
        revision: u64,
        windows: &[Value],
    ) {
        let req = self.request(method).await;
        assert_eq!(req["payload"]["session_id"], id);
        let current = view(id, revision, windows);
        let payload = if method == "session.attach" {
            json!({"client_id":"client:test","view":current})
        } else {
            current
        };
        reply(&mut self.wire, &req, seq, payload).await;
    }

    async fn closes(
        &mut self,
        target: Target,
        inventory: Option<&[String]>,
        methods: &[(&str, &str, &str)],
    ) {
        let attempt = self
            .capture(SESSION, target, inventory)
            .expect("all affected panes are proven");
        self.revalidate(attempt, true).await;
        for &(method, key, id) in methods {
            let req = self.request(method).await;
            let mut expected = json!({"session_id":SESSION});
            expected[key] = json!(id);
            if method != "session.close_layer" {
                expected["undoable"] = json!(true);
            }
            assert_eq!(req["payload"], expected);
            reply(&mut self.wire, &req, 60, json!({})).await;
        }
        let req = self.request("session.attach").await;
        let current =
            serde_json::to_value(&self.host.model.lock().unwrap().views[SESSION]).unwrap();
        reply(
            &mut self.wire,
            &req,
            61,
            json!({"client_id":"client:test","view":current}),
        )
        .await;
        self.fence().await;
    }

    async fn inventory(&mut self, blocks: Value) -> session_close::Blocks {
        self.command(HostCommand::CheckEmptySession {
            epoch: self.epoch(),
            session: SESSION.into(),
            deadline: Instant::now() + session_close::TIMEOUT,
        });
        let req = self.request("session.list_blocks").await;
        reply(&mut self.wire, &req, 55, json!({"blocks":blocks})).await;
        until(&self.host, |m| !m.session_close_checks.is_empty()).await;
        self.host
            .model
            .lock()
            .unwrap()
            .session_close_checks
            .pop()
            .unwrap()
            .blocks
    }
}

#[tokio::test]
async fn layout_overtake_and_sequence_ties_require_confirmation() {
    let windows = [window("a", PANE)];
    let mut f = Fixture::start(&windows, None).await;
    let reads = f.read_batch(&[(PANE, true)]).await;
    f.status(SESSION, 6, "working").await;
    reply(
        &mut f.wire,
        &reads[&("process", PANE.into())],
        5,
        own_shell(),
    )
    .await;
    reply(&mut f.wire, &reads[&("title", PANE.into())], 5, json!({})).await;
    reply(
        &mut f.wire,
        &reads[&("program_status", PANE.into())],
        2,
        clear(),
    )
    .await;
    f.asks(SESSION, pane(), None).await;
    f.removal(7, "job").await;
    f.shell(SESSION, 7, PANE).await;
    f.asks(SESSION, pane(), None).await;
    f.shell(SESSION, 8, PANE).await;
    f.fence().await;
    let attempt = f
        .capture(SESSION, pane(), None)
        .expect("a newer shell after removal");

    f.enqueue(
        "session.focus_window",
        json!({"session_id":SESSION,"window_id":"a"}),
    );
    let focus = f.request("session.focus_window").await;
    reply(&mut f.wire, &focus, 9, json!({})).await;
    let layout = f.request("session.attach").await;
    f.status(SESSION, 10, "working").await;
    reply(
        &mut f.wire,
        &layout,
        20,
        json!({"client_id":"client:test","view":view(SESSION, 2, &windows)}),
    )
    .await;
    f.revalidate(attempt, false).await;
    assert!(
        f.host
            .model
            .lock()
            .unwrap()
            .activity
            .get(PANE)
            .is_none_or(|records| records.is_empty()),
        "ordinary Activity still suppresses the overtaken event"
    );
    f.asks(SESSION, pane(), None).await;
}

#[tokio::test]
async fn reconnect_clears_identity_and_requires_a_fresh_clear_baseline() {
    for state in ["working", "blocked"] {
        let windows = [window("a", PANE)];
        let mut f = Fixture::start(&windows, None).await;
        f.initial(&[(PANE, clear())]).await;
        let attempt = f.capture(SESSION, pane(), None).unwrap();
        f.status(SESSION, 4, state).await;
        f.asks(SESSION, pane(), None).await;
        f.wire.close(None).await.unwrap();
        until(&f.host, |m| !m.connected).await;
        assert!(
            f.host
                .model
                .lock()
                .unwrap()
                .close_read_stamp(SESSION, PANE)
                .is_none()
        );
        f.command(HostCommand::Reconnect);
        f.wire = accept(&f.listener, "rex.control.v1").await;
        f.bootstrap(SESSION, &windows, None).await;
        let reads = f.read_batch(&[(PANE, true)]).await;
        reply(
            &mut f.wire,
            &reads[&("process", PANE.into())],
            3,
            own_shell(),
        )
        .await;
        assert!(
            f.capture(SESSION, pane(), None).is_none(),
            "baseline is still pending"
        );
        reply(&mut f.wire, &reads[&("title", PANE.into())], 3, json!({})).await;
        reply(
            &mut f.wire,
            &reads[&("program_status", PANE.into())],
            2,
            busy(state),
        )
        .await;
        f.asks(SESSION, pane(), None).await;
        f.revalidate(attempt, false).await;
        f.removal(4, "job").await;
        f.shell(SESSION, 5, PANE).await;
        f.fence().await;
        assert!(f.capture(SESSION, pane(), None).is_some());
    }
}

#[tokio::test]
async fn transfer_uses_only_destination_status_and_placement() {
    let windows = [window("a", PANE)];
    let mut f = Fixture::start(&windows, Some(&[])).await;
    f.initial(&[(PANE, busy("working"))]).await;
    let source_stamp = f
        .host
        .model
        .lock()
        .unwrap()
        .close_read_stamp(SESSION, PANE)
        .unwrap();
    f.command(HostCommand::LayoutDrop {
        epoch: f.epoch(),
        operation: LayoutDrop::TransferWindow(session::TransferWindow::new(SESSION, "a", OTHER)),
    });
    let transfer = f.request("session.transfer_window").await;
    reply(&mut f.wire, &transfer, 10, json!({})).await;
    f.view_reply("session.attach", SESSION, 11, 2, &[]).await;
    f.command(HostCommand::Select(OTHER.into()));
    f.view_reply("session.attach", OTHER, 12, 2, &windows).await;
    let mut status = None;
    loop {
        let req = next(&mut f.wire).await;
        match req["method"].as_str().unwrap() {
            "session.view" => reply(&mut f.wire, &req, 13, view(OTHER, 2, &windows)).await,
            "com.superlogical.terminal.program_status" => {
                assert_eq!(req["payload"]["session_id"], OTHER);
                assert!(status.replace(req).is_none());
            }
            "com.superlogical.terminal.title" => reply(&mut f.wire, &req, 14, json!({})).await,
            "com.superlogical.terminal.process" => {
                assert_eq!(req["payload"]["session_id"], OTHER);
                reply(&mut f.wire, &req, 14, own_shell()).await;
                break;
            }
            _ => panic!("unexpected request {req}"),
        }
    }
    let tab = Target::Tab("a".into());
    assert!(
        f.capture(OTHER, tab.clone(), None).is_none(),
        "destination status is pending"
    );
    let stamp = f
        .host
        .model
        .lock()
        .unwrap()
        .close_read_stamp(OTHER, PANE)
        .expect("destination generation");
    assert_ne!(
        stamp, source_stamp,
        "a transfer creates a new placement generation"
    );
    reply(&mut f.wire, &status.unwrap(), 14, busy("working")).await;
    f.asks(OTHER, tab.clone(), None).await;
    f.report(
        OTHER,
        15,
        PANE,
        "program_status_removed",
        json!({"ids":["job"]}),
    )
    .await;
    f.asks(OTHER, tab.clone(), None).await;
    f.shell(OTHER, 16, PANE).await;
    f.fence().await;
    assert!(f.capture(OTHER, tab, None).is_some());
}

#[tokio::test]
async fn destroyed_source_and_late_read_cannot_authorize_the_destination() {
    for list_removal in [false, true] {
        let stay = window("stay", SECOND);
        let moving = window("a", PANE);
        let mut f = Fixture::start(
            std::slice::from_ref(&stay),
            Some(std::slice::from_ref(&moving)),
        )
        .await;
        f.batch_replies(&[(SECOND, clear())]).await;
        let late = f.request("com.superlogical.terminal.program_status").await;
        assert_eq!(late["payload"]["session_id"], OTHER);
        f.status(OTHER, 4, "working").await;
        f.event(
            Some(SESSION),
            5,
            "session_view_changed",
            json!({"revision":2}),
        )
        .await;
        f.view_reply("session.attach", SESSION, 5, 2, &[stay, moving])
            .await;
        let reads = f.read_batch(&[(PANE, false)]).await;
        reply(
            &mut f.wire,
            &reads[&("process", PANE.into())],
            6,
            own_shell(),
        )
        .await;
        reply(&mut f.wire, &reads[&("title", PANE.into())], 6, json!({})).await;
        f.asks(SESSION, pane(), None).await;
        if list_removal {
            f.event(None, 7, "session_moved", json!({"session_id":SESSION}))
                .await;
            let list = f.request("session.attach_all").await;
            reply(
                &mut f.wire,
                &list,
                7,
                json!({"sessions":[{"session_id":SESSION,"label":"destination"}]}),
            )
            .await;
        } else {
            f.event(None, 7, "session_destroyed", json!({"session_id":OTHER}))
                .await;
        }
        until(&f.host, |m| !m.views.contains_key(OTHER)).await;
        reply(&mut f.wire, &late, 8, clear()).await;
        let reads = f.read_batch(&[(PANE, true)]).await;
        for (name, body) in [
            ("program_status", json!({})),
            ("title", json!({})),
            ("process", own_shell()),
        ] {
            reply(&mut f.wire, &reads[&(name, PANE.into())], 9, body).await;
        }
        f.asks(SESSION, pane(), None).await;
    }
}

#[tokio::test]
async fn partial_shells_wrong_record_removal_and_group_unknowns_ask() {
    let mut group = window("a", PANE);
    group["layers"][0]["blocks"]
        .as_array_mut()
        .unwrap()
        .push(block(SECOND));
    let mut f = Fixture::start(&[group], None).await;
    f.initial(&[(PANE, busy("blocked")), (SECOND, busy("unrecognized"))])
        .await;
    f.removal(4, "different-job").await;
    f.shell(SESSION, 5, PANE).await;
    f.asks(SESSION, pane(), None).await;
    f.removal(6, "job").await;
    f.asks(SESSION, pane(), None).await;
    f.shell(SESSION, 7, PANE).await;
    f.asks(SESSION, Target::Tab("a".into()), None).await;
    assert!(f.capture(SESSION, pane(), None).is_some());
    for (seq, report) in [
        (8, json!({"ancestors":[{"name":"zsh","pid":41}]})),
        (
            10,
            json!({"child":{"name":"zsh","pid":41},"foreground":{"name":"zsh","pid":42}}),
        ),
        (12, json!({"foreground":{"pid":41}})),
    ] {
        f.report(SESSION, seq, PANE, "process_changed", report)
            .await;
        f.asks(SESSION, pane(), None).await;
        f.shell(SESSION, seq + 1, PANE).await;
        f.fence().await;
        assert!(f.capture(SESSION, pane(), None).is_some());
    }
}

#[tokio::test]
async fn scoped_and_unscoped_drops_revoke_idle_and_reject_a_queued_close() {
    for (scope, block) in [
        (Some(SESSION), json!(PANE)),
        (Some(SESSION), Value::Null),
        (None, Value::Null),
    ] {
        let windows = [window("a", PANE)];
        let mut f = Fixture::start(&windows, None).await;
        f.initial(&[(PANE, clear())]).await;
        let attempt = f.capture(SESSION, pane(), None).unwrap();
        f.enqueue("test.hold", json!({}));
        let hold = f.request("test.hold").await;
        f.event(
            scope,
            8,
            "event_dropped",
            json!({"block_id":block,"event_type":"block_event"}),
        )
        .await;
        reply(&mut f.wire, &hold, 8, json!({})).await;
        if scope.is_some() {
            f.view_reply("session.attach", SESSION, 9, 1, &windows)
                .await;
            f.batch_replies(&[(PANE, json!({}))]).await;
        }
        f.revalidate(attempt, false).await;
        f.asks(SESSION, pane(), None).await;
    }
}

#[tokio::test]
async fn an_undone_close_with_the_same_id_requires_new_evidence() {
    let windows = [window("a", PANE)];
    let mut f = Fixture::start(&windows, None).await;
    f.initial(&[(PANE, clear())]).await;
    let original = f.capture(SESSION, pane(), None).unwrap();
    f.event(
        Some(SESSION),
        5,
        "session_view_changed",
        json!({"revision":2}),
    )
    .await;
    f.view_reply("session.attach", SESSION, 5, 2, &[]).await;
    f.fence().await;
    f.command(HostCommand::UndoClose { epoch: f.epoch() });
    let undo = f.request("client.undo_close").await;
    reply(&mut f.wire, &undo, 6, json!({"session_id":SESSION})).await;
    f.view_reply("session.view", SESSION, 6, 3, &windows).await;
    let reads = f.read_batch(&[(PANE, true)]).await;
    for (name, body) in [
        ("program_status", json!({})),
        ("title", json!({})),
        ("process", own_shell()),
    ] {
        reply(&mut f.wire, &reads[&(name, PANE.into())], 7, body).await;
    }
    f.revalidate(original, false).await;
    f.asks(SESSION, pane(), None).await;
}

#[tokio::test]
async fn pending_view_blocks_close_and_changed_membership_rejects_capture() {
    let mut group = window("a", PANE);
    let mut f = Fixture::start(&[group.clone()], None).await;
    f.initial(&[(PANE, clear())]).await;
    let tab = Target::Tab("a".into());
    let attempt = f.capture(SESSION, tab.clone(), None).unwrap();

    f.event(
        Some(SESSION),
        10,
        "session_view_changed",
        json!({"revision": 2}),
    )
    .await;
    let req = f.request("session.attach").await;
    assert!(
        f.capture(SESSION, tab.clone(), None).is_none(),
        "view refresh is pending"
    );
    reply(
        &mut f.wire,
        &req,
        10,
        json!({"client_id":"client:test","view":view(SESSION, 2, &[group.clone()])}),
    )
    .await;
    f.fence().await;
    assert!(
        f.capture(SESSION, tab.clone(), None).is_some(),
        "unchanged placement preserves proof"
    );

    group["layers"][0]["blocks"]
        .as_array_mut()
        .unwrap()
        .push(block(SECOND));
    f.event(
        Some(SESSION),
        11,
        "session_view_changed",
        json!({"revision": 3}),
    )
    .await;
    f.view_reply("session.attach", SESSION, 11, 3, &[group])
        .await;
    f.batch_replies(&[(SECOND, json!({}))]).await;
    f.revalidate(attempt, false).await;
    f.asks(SESSION, tab, None).await;
}

#[tokio::test]
async fn background_sweep_completes_a_current_shell_candidate_after_live_activity() {
    let windows = [window("a", PANE)];
    let mut f = Fixture::start(&[], Some(&windows)).await;
    let status = f.request("com.superlogical.terminal.program_status").await;
    assert_eq!(status["payload"]["session_id"], OTHER);
    f.status(OTHER, 4, "working").await;
    f.report(
        OTHER,
        5,
        PANE,
        "program_status_removed",
        json!({"ids":["job"]}),
    )
    .await;
    f.fence().await;
    f.command(HostCommand::Select(OTHER.into()));
    f.view_reply("session.view", OTHER, 6, 1, &windows).await;
    let reads = f.read_batch(&[(PANE, false)]).await;
    reply(&mut f.wire, &reads[&("title", PANE.into())], 7, json!({})).await;
    reply(
        &mut f.wire,
        &reads[&("process", PANE.into())],
        7,
        own_shell(),
    )
    .await;
    f.fence().await;
    assert!(f.capture(OTHER, pane(), None).is_none());
    reply(&mut f.wire, &status, 6, clear()).await;
    until(&f.host, |m| m.status_read.contains(PANE)).await;
    assert!(f.capture(OTHER, pane(), None).is_some());
}

#[tokio::test]
async fn clear_status_and_own_shell_close_exactly_the_captured_targets() {
    let mut group = window("a", PANE);
    group["layers"].as_array_mut().unwrap().push(json!({
        "kind":"floating","layer_id":"float","state":"minimized","blocks":[block(FLOAT)]
    }));
    let mut f = Fixture::start(&[group, window("z", THIRD_PANE), window("b", SECOND)], None).await;
    f.initial(&[
        (PANE, clear()),
        (FLOAT, clear()),
        (THIRD_PANE, clear()),
        (SECOND, clear()),
    ])
    .await;
    f.closes(pane(), None, &[("block.close", "block_id", PANE)])
        .await;

    f.status(SESSION, 9, "working").await;
    f.removal(10, "job").await;
    f.asks(SESSION, pane(), None).await;
    // A live prompt observation can confirm the PID learned from the original process query.
    f.report(
        SESSION,
        11,
        PANE,
        "process_changed",
        json!({"foreground":{"name":"zsh","pid":41}}),
    )
    .await;
    f.fence().await;
    f.closes(pane(), None, &[("block.close", "block_id", PANE)])
        .await;
    f.closes(
        Target::Tab("a".into()),
        None,
        &[("session.close_window", "window_id", "a")],
    )
    .await;
    f.closes(
        Target::Layer {
            window: "a".into(),
            layer: "float".into(),
        },
        None,
        &[("session.close_layer", "layer_id", "float")],
    )
    .await;
    f.status(SESSION, 12, "working").await;
    f.asks(SESSION, pane(), None).await;
    f.closes(
        Target::OtherTabs { keep: "a".into() },
        None,
        &[
            ("session.close_window", "window_id", "z"),
            ("session.close_window", "window_id", "b"),
        ],
    )
    .await;
    f.closes(
        Target::OtherPanes {
            window: "a".into(),
            keep: PANE.into(),
        },
        None,
        &[("block.close", "block_id", FLOAT)],
    )
    .await;

    f.removal(13, "job").await;
    f.shell(SESSION, 14, PANE).await;
    f.fence().await;
    let placed = |ids: &[&str]| {
        ids.iter()
            .map(|id| json!({"block_id":id,"placement":"placed","label":"shell"}))
            .collect::<Vec<_>>()
    };
    let detached = f
        .inventory(json!([{"block_id":PANE,"placement":"detached","label":"shell"}]))
        .await;
    assert_eq!(detached, session_close::Blocks::Present);
    f.asks(SESSION, Target::Session, None).await;
    for ids in [&[PANE, FLOAT][..], &[PANE, FLOAT, FLOAT][..]] {
        let session_close::Blocks::Placed(ids) = f.inventory(json!(placed(ids))).await else {
            panic!("placed inventory")
        };
        f.asks(SESSION, Target::Session, Some(&ids)).await;
    }
    let session_close::Blocks::Placed(ids) = f
        .inventory(json!(placed(&[PANE, FLOAT, SECOND, THIRD_PANE])))
        .await
    else {
        panic!("placed inventory")
    };
    f.closes(
        Target::Session,
        Some(&ids),
        &[("session.destroy", "session_id", SESSION)],
    )
    .await;

    let mut empty = Fixture::start(&[], None).await;
    assert_eq!(
        empty.inventory(json!([])).await,
        session_close::Blocks::Empty
    );
    empty
        .closes(
            Target::Session,
            Some(&[]),
            &[("session.destroy", "session_id", SESSION)],
        )
        .await;
}
