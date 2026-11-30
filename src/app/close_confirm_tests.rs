use super::*;
use crate::app::{panel::PanelKind, tabs::TabAction};
use rex_rune::{connection::actions::Queued, settings::interface::CloseConfirm};
use serde_json::{Value, json};

fn tab(id: &str, blocks: &[&str]) -> Value {
    let blocks: Vec<Value> = blocks.iter().map(|b| json!({"block_id": b})).collect();
    json!({
        "window_id": id, "label": id, "focused_block_id": blocks[0]["block_id"],
        "layers": [{"kind": "tiled", "blocks": blocks}]
    })
}

fn two_tabs() -> (Workspace, flume::Receiver<HostCommand>) {
    let mut ws = workspace();
    let rx = capture_host(&mut ws, 0);
    let model = &mut ws.hosts[0].model;
    model.connected = true;
    model.sessions = vec![session("s")];
    model.selected = Some("s".into());
    model.views.insert(
        "s".into(),
        serde_json::from_value(json!({
            "revision": 1, "session_id": "s", "active_window_id": "a",
            "windows": [tab("a", &["block:a1", "block:a2"]), tab("b", &["block:b1"])]
        }))
        .unwrap(),
    );
    (ws, rx)
}

#[test]
fn direct_and_ambiguous_closes_follow_the_preference() {
    for (mode, asks) in [
        (CloseConfirm::Always, true),
        (CloseConfirm::AskIfRunning, true),
        (CloseConfirm::Never, false),
    ] {
        let (mut ws, rx) = two_tabs();
        assert_eq!(ws.settings.interface.close_confirm, CloseConfirm::Always);
        ws.settings.interface.close_confirm = mode;
        let mut tx = rune::Tx::default();
        ws.perform(
            Intent::Window(ws.current_tab("b").unwrap(), TabAction::Close),
            &mut tx,
        );
        assert_eq!(ws.panel.is_some(), asks);
        if asks {
            assert!(matches!(&ws.panel.as_ref().unwrap().kind,
                PanelKind::Confirm { method, payload, .. }
                    if method == "session.close_window" && payload["window_id"] == "b"));
            assert!(rx.is_empty());
            ws.cancel_panel(&mut tx);
        } else {
            assert_eq!(
                requests(&rx),
                [(
                    "session.close_window".into(),
                    "s".into(),
                    json!({"session_id":"s","window_id":"b"})
                )]
            );
        }

        ws.perform(Intent::CloseWindow("uncached".into()), &mut tx);
        assert!(matches!(&ws.panel.as_ref().unwrap().kind,
            PanelKind::Confirm { method, payload, .. }
                if method == "session.close_window" && payload == &json!({"window_id":"uncached"})));
        assert!(rx.is_empty());
        ws.cancel_panel(&mut tx);

        ws.hosts[0].model.views.get_mut("s").unwrap().windows[0].focused_block_id = None;
        let mut rt = runtime(ws);
        ctrl_shift(&mut rt, 'w');
        assert!(rt.state.panel.is_some());
        assert!(rx.is_empty());
    }
}

#[test]
fn a_title_or_display_process_cannot_authorize_a_close() {
    let (mut ws, rx) = two_tabs();
    ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;
    let shell = json!({"pid":1,"name":"zsh"});
    ws.hosts[0].model.apply_block_event(
        "s",
        "block:b1".into(),
        rex_rune::connection::activity::parse_process(&json!({"child":shell,"foreground":shell})),
    );
    ws.perform(
        Intent::Window(ws.current_tab("b").unwrap(), TabAction::Close),
        &mut rune::Tx::default(),
    );
    assert!(ws.panel.is_some());
    assert!(rx.is_empty());
}

#[test]
fn a_close_returned_after_focus_moves_requires_confirmation_under_never() {
    for (action, method, field, target) in [
        ("client.close", "block.close", "block_id", json!("block:a2")),
        ("pane.close", "block.close", "block_id", json!("block:a2")),
        (
            "pane.close_others",
            "block.close",
            "block_ids",
            json!(["block:a1"]),
        ),
        (
            "client.tab.close",
            "session.close_window",
            "window_id",
            json!("a"),
        ),
        (
            "client.tab.close_others",
            "session.close_window",
            "window_ids",
            json!(["b"]),
        ),
        (
            "pane.close_layer",
            "session.close_layer",
            "layer_id",
            json!("floating"),
        ),
    ] {
        let (mut ws, rx) = two_tabs();
        ws.settings.interface.close_confirm = CloseConfirm::Never;
        assert_eq!(ws.focused_block().as_deref(), Some("block:a1"));
        let mut next = ws.hosts[0].model.clone();
        next.protocol.api_revision = Some(27);
        let window = &mut next.views.get_mut("s").unwrap().windows[0];
        let block = window.layers[0].blocks.pop().unwrap();
        window.layers.push(
            serde_json::from_value(json!({
                "layer_id": "floating", "kind": "floating", "blocks": [block],
            }))
            .unwrap(),
        );
        window.focused_block_id = Some("block:a2".into());
        next.client_actions.push(Queued {
            session: Some("s".into()),
            block: Some("block:a1".into()),
            generation: ws.keymap_generation,
            action: rexrs::api::client::ClientAction {
                action: action.into(),
                args: None,
            },
        });
        *ws.hosts[0].connection.model.lock().unwrap() = next;
        let mut tx = rune::Tx::default();
        ws.sync(0, &mut tx);
        assert_eq!(ws.focused_block().as_deref(), Some("block:a2"));
        assert!(
            matches!(&ws.panel.as_ref().unwrap().kind,
            PanelKind::Confirm { method: actual, payload, .. }
                if actual == method && payload[field] == target),
            "{action}"
        );
        assert!(
            rx.try_iter().all(|command| !matches!(
                command,
                HostCommand::Close { .. } | HostCommand::ConditionalClose(_)
            )),
            "{action}"
        );
        ws.cancel_panel(&mut tx);
        ws.perform(Intent::ClientAction("client.close", Value::Null), &mut tx);
        assert!(ws.panel.is_none());
        assert_eq!(
            requests(&rx),
            [(
                "block.close".into(),
                "s".into(),
                json!({"session_id":"s", "block_id":"block:a2"})
            )]
        );
    }
}

/// This mock feeds the real host worker, so the workspace sees proofs from the normal
/// process/status reads and every action must send its own real RPC.
async fn proven_workspace(
    busy_after_first: bool,
) -> (
    Workspace,
    flume::Receiver<Value>,
    tokio::task::JoinHandle<()>,
) {
    use futures_util::{SinkExt, StreamExt};
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::{Message, handshake::server::Response};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (wire, rpc) = flume::unbounded();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let handshake = |_: &_, mut response: Response| {
            response
                .headers_mut()
                .insert("Sec-WebSocket-Protocol", "rex.control.v1".parse().unwrap());
            Ok(response)
        };
        let mut socket = tokio_tungstenite::accept_hdr_async(tcp, handshake)
            .await
            .unwrap();
        let terminal = |id| json!({"block_id":id,"creator_name":"com.superlogical.terminal"});
        let blocks = ["block:a", "block:float", "block:b", "block:c"];
        let view = json!({
            "session_id":"s","revision":1,"active_window_id":"a",
            "windows":[
                {"window_id":"a","focused_block_id":"block:float","layers":[
                    {"kind":"tiled","layout":{"block_id":"block:a"},"blocks":[terminal("block:a")]},
                    {"kind":"floating","layer_id":"float","layout":{"block_id":"block:float"},"blocks":[terminal("block:float")]}
                ]},
                {"window_id":"b","layers":[{"kind":"tiled","blocks":[terminal("block:b")]}]},
                {"window_id":"c","layers":[{"kind":"tiled","blocks":[terminal("block:c")]}]}
            ]
        });
        let session = json!({"session_id":"s","label":"Close fixture"});
        let shell = json!({"name":"zsh","pid":5});
        while let Some(Ok(Message::Text(text))) = socket.next().await {
            let req: Value = serde_json::from_str(&text).unwrap();
            let method = req["method"].as_str().unwrap_or_default();
            let payload = match method {
                "" if req["type"] == "hello" => {
                    socket
                        .send(Message::Text(
                            json!({
                                "type":"welcome","protocol":"rex.control.v1","api_revision":27,
                                "limits":{"max_message_bytes":65536},
                                "client":{"id":"client:test","reconnect_token":"test-token"}
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                    continue;
                }
                "session.bootstrap" => json!({
                    "client_id":"client:test","server_status":rexrs::api::session::ServerStatus::default(),
                    "attach_all":{"sessions":[session]},
                    "selected_session":{"session":session,"view":view}
                }),
                "session.attach" => json!({"client_id":"client:test","view":view}),
                "session.list_blocks" => json!({"blocks":blocks.map(|id| json!({
                    "block_id":id,"placement":"placed","label":"terminal"
                }))}),
                "com.superlogical.terminal.program_status" => json!({"records":[]}),
                "com.superlogical.terminal.process" => json!({"child":shell,"foreground":shell}),
                "block.close"
                | "session.close_window"
                | "session.close_layer"
                | "session.destroy"
                | "test.fence" => {
                    wire.send(req.clone()).unwrap();
                    if busy_after_first
                        && method == "session.close_window"
                        && req["payload"]["window_id"] == "b"
                    {
                        let event = json!({"type":"event","seq":5,"payload":{"type":"session_event","payload":{
                            "session_id":"s","event":{"type":"block_event","payload":{
                                "block_id":"block:c","creator_name":"com.superlogical.terminal",
                                "name":"program_status_changed","payload":{"id":"job","record":{"state":"working"}}
                            }}
                        }}});
                        socket
                            .send(Message::Text(event.to_string().into()))
                            .await
                            .unwrap();
                    }
                    json!({})
                }
                _ => json!({}),
            };
            let seq = if method == "session.bootstrap" { 1 } else { 3 };
            socket
                .send(Message::Text(
                    json!({"type":"response","id":req["id"],"seq":seq,"payload":payload})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
        }
    });
    let mut ws = workspace();
    ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;
    ws.hosts[0].connection = HostConnection::spawn(endpoint, None, None, None, false, None);
    let ready = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let host = &ws.hosts[0].connection;
            if ["block:a", "block:float", "block:b", "block:c"]
                .iter()
                .all(|id| host.model.lock().unwrap().idle_proof("s", id).is_some())
            {
                break;
            }
            host.wake.recv_async().await.unwrap();
        }
    })
    .await;
    assert!(
        ready.is_ok(),
        "workspace receives proofs: {}",
        ws.hosts[0].connection.model.lock().unwrap().status
    );
    ws.sync(0, &mut rune::Tx::default());
    (ws, rpc, server)
}

async fn next_close_rpc(rpc: &flume::Receiver<Value>) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(3), rpc.recv_async())
        .await
        .expect("close RPC before timeout")
        .expect("mock control socket open")
}

#[tokio::test]
async fn real_workspace_actions_silently_send_only_their_proven_targets() {
    for (action, method, field, ids) in [
        (
            "pane.close",
            "block.close",
            "block_id",
            &["block:float"][..],
        ),
        (
            "client.tab.close",
            "session.close_window",
            "window_id",
            &["a"][..],
        ),
        (
            "pane.close_layer",
            "session.close_layer",
            "layer_id",
            &["float"][..],
        ),
        (
            "pane.close_others",
            "block.close",
            "block_id",
            &["block:a"][..],
        ),
        (
            "client.tab.close_others",
            "session.close_window",
            "window_id",
            &["b", "c"][..],
        ),
        ("session", "session.destroy", "session_id", &["s"][..]),
    ] {
        let (mut ws, rpc, server) = proven_workspace(false).await;
        let mut tx = rune::Tx::default();
        if action == "session" {
            ws.close_session_on_screen(&mut tx);
            let host = &ws.hosts[0].connection;
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while host.model.lock().unwrap().session_close_checks.is_empty() {
                    host.wake.recv_async().await.unwrap();
                }
            })
            .await
            .expect("session inventory arrives");
            ws.sync(0, &mut tx);
        } else {
            ws.perform(Intent::ClientAction(action.into(), Value::Null), &mut tx);
        }
        assert!(ws.panel.is_none(), "{action} should close without asking");
        for id in ids {
            let wire = next_close_rpc(&rpc).await;
            assert_eq!(wire["method"], method, "{action}");
            let mut payload = json!({"session_id":"s", field: id});
            if action != "pane.close_layer" {
                payload["undoable"] = json!(true)
            }
            assert_eq!(wire["payload"], payload);
        }
        ws.request("test.fence", json!({}));
        assert_eq!(next_close_rpc(&rpc).await["method"], "test.fence");
        drop(ws);
        server.abort();
    }
}

#[tokio::test]
async fn bulk_rejection_offers_only_the_unsent_tab() {
    let (mut ws, rpc, server) = proven_workspace(true).await;
    let mut tx = rune::Tx::default();
    ws.perform(
        Intent::ClientAction("client.tab.close_others".into(), Value::Null),
        &mut tx,
    );
    assert_eq!(next_close_rpc(&rpc).await["payload"]["window_id"], "b");
    ws.request("test.fence", json!({}));
    assert_eq!(next_close_rpc(&rpc).await["method"], "test.fence");
    ws.sync(0, &mut tx);
    assert!(matches!(
        &ws.panel.as_ref().expect("captured confirmation").kind,
        PanelKind::Confirm { method, payload, .. }
            if method == "session.close_window" && payload["window_ids"] == json!(["c"])
    ));
    ws.submit(&mut tx);
    assert_eq!(next_close_rpc(&rpc).await["payload"]["window_id"], "c");
    ws.request("test.fence", json!({}));
    assert_eq!(next_close_rpc(&rpc).await["method"], "test.fence");
    drop(ws);
    server.abort();
}

#[tokio::test]
async fn session_inventory_keeps_the_effective_mode_at_request_time() {
    let (mut ws, rpc, server) = proven_workspace(false).await;
    // The UI starts the check for a session that looked empty. The worker's
    // snapshot already contains idle panes by the time the inventory returns.
    ws.hosts[0]
        .model
        .views
        .get_mut("s")
        .unwrap()
        .windows
        .clear();
    let mut tx = rune::Tx::default();
    ws.with_close_confirmation(|ws| ws.close_session_on_screen(&mut tx));
    let host = &ws.hosts[0].connection;
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while host.model.lock().unwrap().session_close_checks.is_empty() {
            host.wake.recv_async().await.unwrap();
        }
    })
    .await
    .expect("session inventory arrives");
    ws.sync(0, &mut tx);
    assert!(
        matches!(&ws.panel.as_ref().expect("forced confirmation").kind,
        PanelKind::Confirm { method, .. } if method == "session.destroy")
    );
    ws.request("test.fence", json!({}));
    assert_eq!(next_close_rpc(&rpc).await["method"], "test.fence");
    drop(ws);
    server.abort();
}
