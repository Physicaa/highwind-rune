//! Settings → Interface → Ask before closing: which closes ask, and the "a program is
//! running" test they share.
use super::*;
use crate::app::{panel::PanelKind, tabs::TabAction};
use rex_rune::connection::{
    HumanClose,
    actions::Queued,
    activity::{BlockEvent, ProgramState, StatusRecord},
    session_close::{Blocks, Reply},
};
use rex_rune::settings::interface::CloseConfirm;
use serde_json::{Value, json};

fn tab(id: &str, blocks: &[&str]) -> Value {
    let blocks: Vec<Value> = blocks.iter().map(|b| json!({"block_id": b})).collect();
    json!({
        "window_id": id, "label": id, "focused_block_id": blocks[0]["block_id"],
        "layers": [{"kind": "tiled", "blocks": blocks}]
    })
}

/// Host 0 connected on session "s", showing tab "a" of two panes; tab "b" has one pane.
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
        .expect("a view"),
    );
    (ws, rx)
}

/// What a terminal reports: `shell` started by the terminal (pid 1), with `program` (pid 7)
/// in front when given.
pub(super) fn process(ws: &mut Workspace, block: &str, shell: &str, program: Option<&str>) {
    let root = json!({"pid": 1, "name": shell, "argv0": format!("-{shell}"),
        "cwd": "/home/u"});
    let body = match program {
        Some(name) => json!({"home": "/home/u", "ancestors": [root],
            "foreground": {"pid": 7, "name": name, "cwd": "/home/u/rex"}}),
        None => json!({"home": "/home/u", "child": root, "foreground": root}),
    };
    ws.hosts[0].model.apply_block_event(
        "s",
        block.into(),
        rex_rune::connection::activity::parse_process(&body),
    );
}

/// A prompt in every pane of both tabs: closing anything asks about nothing running.
fn all_at_prompts(ws: &mut Workspace) {
    for block in ["block:a1", "block:a2", "block:b1"] {
        process(ws, block, "zsh", None);
    }
}

fn close_tab(ws: &mut Workspace, window: &str) {
    let target = ws.current_tab(window).expect("a tab");
    ws.perform(
        Intent::Window(target, TabAction::Close),
        &mut rune::Tx::default(),
    );
}

#[test]
fn always_asks_about_an_idle_prompt_and_never_does_not() {
    let (mut ws, rx) = two_tabs();
    all_at_prompts(&mut ws);
    assert_eq!(ws.settings.interface.close_confirm, CloseConfirm::Always);
    close_tab(&mut ws, "b");
    assert!(matches!(
        ws.panel.as_ref().map(|p| &p.kind),
        Some(PanelKind::Confirm { .. })
    ));
    assert!(requests(&rx).is_empty(), "nothing closes before the answer");
    ws.cancel_panel(&mut rune::Tx::default());

    ws.settings.interface.close_confirm = CloseConfirm::Never;
    close_tab(&mut ws, "b");
    assert!(ws.panel.is_none(), "Never asks nothing");
    let sent = requests(&rx);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].0, "session.close_window");
    assert_eq!(sent[0].2["window_id"], "b");
}

#[test]
fn ask_if_running_closes_an_idle_tab_and_asks_about_a_busy_one() {
    let (mut ws, rx) = two_tabs();
    all_at_prompts(&mut ws);
    ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;

    // A shell at its prompt in both panes: nothing to lose, so it closes at once.
    close_tab(&mut ws, "a");
    assert!(ws.panel.is_none(), "an idle tab closes without a question");
    let sent = requests(&rx);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].2["window_id"], "a");

    // A program in front in either pane of the tab keeps the question.
    let (mut ws, rx) = two_tabs();
    all_at_prompts(&mut ws);
    ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;
    process(&mut ws, "block:a2", "zsh", Some("vim"));
    close_tab(&mut ws, "a");
    let panel = ws.panel.as_ref().expect("a confirmation");
    assert_eq!(panel.title, "Close a?");
    assert!(requests(&rx).is_empty());
}

#[test]
fn a_terminal_the_server_said_nothing_about_still_asks() {
    let (mut ws, _rx) = two_tabs();
    // Only tab "a" has reported its process; tab "b" was read for its layout alone.
    process(&mut ws, "block:a1", "zsh", None);
    process(&mut ws, "block:a2", "zsh", None);
    ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;
    close_tab(&mut ws, "b");
    assert!(
        ws.panel.is_some(),
        "an unknown pane could be running anything"
    );
}

#[test]
fn partial_process_reports_and_programs_are_not_idle_shells() {
    let (mut ws, _) = two_tabs();
    let model = &mut ws.hosts[0].model;
    let shell = json!({"pid": 1, "name": "bash"});
    let apply = |model: &mut rex_rune::connection::HostModel, payload: Value| {
        model.apply_block_event(
            "s",
            "block:a1".into(),
            rex_rune::connection::activity::parse_process(&payload),
        );
    };
    apply(model, json!({"foreground": shell}));
    assert!(
        !model.pane_is_idle("block:a1"),
        "own shell was never identified"
    );
    apply(model, json!({"child": shell, "foreground": shell}));
    assert!(model.pane_is_idle("block:a1"));
    for payload in [
        json!({"foreground": {"name": "bash"}, "ancestors": [shell]}),
        json!({"foreground": {"pid": 7}, "ancestors": [shell]}),
        json!({"foreground": {"pid": 7, "name": "bash"}, "ancestors": [shell]}),
        json!({"foreground": {"pid": 1, "name": "vim"}, "ancestors": [shell]}),
        json!({"foreground": {"pid": 3, "name": "claude"}}),
    ] {
        apply(model, payload);
        assert!(!model.pane_is_idle("block:a1"));
    }
    apply(
        model,
        json!({"foreground": {"pid": 7, "name": "vim"}, "ancestors": [shell]}),
    );
    apply(model, json!({"foreground": shell}));
    assert!(
        model.pane_is_idle("block:a1"),
        "return to a previously identified shell"
    );
    model.connected = false;
    assert!(
        !model.pane_is_idle("block:a1"),
        "offline cache is insufficient"
    );
}

#[test]
fn pane_and_session_closes_follow_the_same_setting() {
    for confirm in [
        CloseConfirm::Never,
        CloseConfirm::AskIfRunning,
        CloseConfirm::Always,
    ] {
        let (mut ws, rx) = two_tabs();
        all_at_prompts(&mut ws);
        ws.settings.interface.close_confirm = confirm;
        let asks_about_pane = confirm == CloseConfirm::Always;

        let target = ws.target("block:a1").expect("a pane");
        ws.perform(
            Intent::Pane(target, super::super::panel::PaneAction::Close),
            &mut rune::Tx::default(),
        );
        assert_eq!(
            ws.panel.is_some(),
            asks_about_pane,
            "{confirm:?}: a pane close"
        );
        if asks_about_pane {
            ws.cancel_panel(&mut rune::Tx::default());
        } else {
            assert!(matches!(rx.try_recv(),
                Ok(HostCommand::Close {kind: HumanClose::Pane, payload, ..})
                    if payload == json!({"session_id":"s", "block_id":"block:a1"})
            ));
        }

        ws.close_session_on_screen(&mut rune::Tx::default());
        match confirm {
            CloseConfirm::Always => assert!(ws.panel.is_some()),
            CloseConfirm::Never => {
                assert!(ws.panel.is_none());
                assert!(matches!(rx.try_recv(),
                    Ok(HostCommand::Close { kind: HumanClose::Session, payload, .. })
                        if payload == json!({"session_id":"s"})
                ));
            }
            CloseConfirm::AskIfRunning => expect_inventory(&ws, &rx),
        }
        assert!(rx.is_empty());
    }
}

fn expect_inventory(ws: &Workspace, rx: &flume::Receiver<HostCommand>) {
    assert!(ws.panel.is_none());
    assert!(matches!(rx.try_recv(),
        Ok(HostCommand::CheckEmptySession { session, .. }) if session == "s"
    ));
}

#[test]
fn conditional_session_close_requires_inventory_and_current_idle_shells() {
    for (blocks, becomes_busy, closes) in [
        (
            Blocks::Placed(vec![
                "block:a1".into(),
                "block:a2".into(),
                "block:b1".into(),
            ]),
            false,
            true,
        ),
        (
            Blocks::Placed(vec![
                "block:a1".into(),
                "block:a2".into(),
                "block:b1".into(),
            ]),
            true,
            false,
        ),
        (
            Blocks::Placed(vec!["block:a1".into(), "block:a2".into()]),
            false,
            false,
        ),
        (
            Blocks::Placed(vec![
                "block:a1".into(),
                "block:a2".into(),
                "block:a2".into(),
            ]),
            false,
            false,
        ),
        (Blocks::Present, false, false),
        (Blocks::Unknown, false, false),
    ] {
        let (mut ws, rx) = two_tabs();
        all_at_prompts(&mut ws);
        ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;
        ws.close_session_on_screen(&mut rune::Tx::default());
        expect_inventory(&ws, &rx);
        if becomes_busy {
            process(&mut ws, "block:b1", "zsh", Some("vim"));
        }
        let may_have_detached_panes = blocks == Blocks::Present;
        let mut next = ws.hosts[0].model.clone();
        next.session_close_checks.push(Reply {
            epoch: next.connection_epoch,
            session: "s".into(),
            blocks,
        });
        *ws.hosts[0].connection.model.lock().unwrap() = next;
        ws.sync(0, &mut rune::Tx::default());
        assert_eq!(ws.panel.is_none(), closes);
        if may_have_detached_panes {
            assert!(matches!(
                &ws.panel.as_ref().unwrap().kind,
                PanelKind::Confirm { description, .. }
                    if description.contains("including any running outside its tabs")
            ));
        }
        let closes_sent = rx
            .try_iter()
            .filter(|command| {
                matches!(
                    command,
                    HostCommand::Close {
                        kind: HumanClose::Session,
                        epoch: Some(_),
                        ..
                    }
                )
            })
            .count();
        assert_eq!(closes_sent, usize::from(closes));
    }
}

#[test]
fn a_tab_without_a_cached_view_asks_in_every_mode() {
    for mode in [
        CloseConfirm::Always,
        CloseConfirm::AskIfRunning,
        CloseConfirm::Never,
    ] {
        let (mut ws, rx) = two_tabs();
        ws.settings.interface.close_confirm = mode;
        ws.perform(
            Intent::CloseWindow("uncached".into()),
            &mut rune::Tx::default(),
        );
        assert!(matches!(
            &ws.panel.as_ref().unwrap().kind,
            PanelKind::Confirm { method, payload, .. }
                if method == "session.close_window" && payload == &json!({"window_id":"uncached"})
        ));
        assert!(rx.is_empty());
    }
}

#[test]
fn unknown_pane_in_a_partially_described_tab_still_asks() {
    let (mut ws, rx) = two_tabs();
    all_at_prompts(&mut ws);
    ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;
    ws.hosts[0].model.views.get_mut("s").unwrap().windows[0].layers[0].blocks[1].block_id = None;
    close_tab(&mut ws, "a");
    assert!(ws.panel.is_some());
    assert!(rx.is_empty());
}

#[test]
fn close_others_only_considers_and_sends_the_targets_that_would_close() {
    for (mode, busy, asks) in [
        (CloseConfirm::Always, false, true),
        (CloseConfirm::Never, true, false),
        (CloseConfirm::AskIfRunning, false, false),
        (CloseConfirm::AskIfRunning, true, true),
    ] {
        for (tabs, method, field, id, block) in [
            (false, "block.close", "block_id", "block:a2", "block:a2"),
            (true, "session.close_window", "window_id", "b", "block:b1"),
        ] {
            let (mut ws, rx) = two_tabs();
            all_at_prompts(&mut ws);
            process(&mut ws, "block:a1", "zsh", Some("vim"));
            if busy {
                process(&mut ws, block, "zsh", Some("npm"));
            }
            ws.settings.interface.close_confirm = mode;
            let mut tx = rune::Tx::default();
            if tabs {
                ws.perform(
                    Intent::Window(ws.current_tab("a").unwrap(), TabAction::CloseOthers),
                    &mut tx,
                );
            } else {
                ws.picker(false);
                ws.perform(
                    Intent::ClientAction("pane.close_others", Value::Null),
                    &mut tx,
                );
            }
            let sent = requests(&rx);
            if asks {
                assert!(
                    matches!(&ws.panel.as_ref().unwrap().kind,
                        PanelKind::Confirm { method: actual, .. } if actual == method),
                    "{mode:?} {method}"
                );
                assert!(sent.is_empty());
            } else {
                assert!(ws.panel.is_none(), "{mode:?} {method}");
                assert_eq!(
                    sent,
                    [(
                        method.into(),
                        "s".into(),
                        json!({"session_id":"s", field: id})
                    )]
                );
            }
        }
    }
}

#[test]
fn close_shortcut_uses_the_preference_only_for_an_unambiguous_target() {
    use CloseConfirm::{AskIfRunning, Never};
    let focused = Some("block:a1");
    let other_tab = Some("block:b1");
    for (tab, focus, mode, busy, asks) in [
        ("a", focused, Never, true, false),
        ("a", focused, AskIfRunning, false, false),
        ("a", focused, AskIfRunning, true, true),
        ("a", None, Never, false, true),
        ("a", None, AskIfRunning, false, true),
        ("a", other_tab, Never, true, true),
        ("b", other_tab, Never, true, false),
        ("b", other_tab, AskIfRunning, false, false),
    ] {
        let (method, field, id) = if tab == "a" && focus == focused {
            ("block.close", "block_id", "block:a1")
        } else {
            ("session.close_window", "window_id", tab)
        };
        let (mut ws, rx) = two_tabs();
        all_at_prompts(&mut ws);
        if busy {
            process(
                &mut ws,
                if tab == "a" { "block:a1" } else { "block:b1" },
                "zsh",
                Some("vim"),
            );
        }
        ws.settings.interface.close_confirm = mode;
        let view = ws.hosts[0].model.views.get_mut("s").unwrap();
        view.active_window_id = Some(tab.into());
        let window = view
            .windows
            .iter_mut()
            .find(|w| w.window_id.as_deref() == Some(tab))
            .unwrap();
        window.focused_block_id = focus.map(str::to_owned);
        let mut rt = runtime(ws);
        ctrl_shift(&mut rt, 'w');
        let sent = requests(&rx);
        if asks {
            assert!(matches!(&rt.state.panel.as_ref().unwrap().kind,
                PanelKind::Confirm { method: actual, payload, .. }
                    if actual == method && payload[field] == id));
            assert!(sent.is_empty());
        } else {
            assert!(rt.state.panel.is_none());
            assert_eq!(
                sent,
                [(
                    method.into(),
                    "s".into(),
                    json!({"session_id":"s", field: id})
                )]
            );
        }
    }
}

#[test]
fn a_suspended_job_without_live_activity_cannot_be_seen_at_the_shell() {
    let (mut ws, rx) = two_tabs();
    process(&mut ws, "block:b1", "zsh", Some("vim"));
    // After Ctrl-Z Rex reports the shell in front. Its process reports have no job table.
    process(&mut ws, "block:b1", "zsh", None);
    ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;
    close_tab(&mut ws, "b");
    assert!(ws.panel.is_none());
    assert_eq!(
        requests(&rx),
        [(
            "session.close_window".into(),
            "s".into(),
            json!({"session_id":"s", "window_id":"b"})
        )]
    );
}

#[test]
fn live_working_and_needs_you_reports_keep_the_prompt_at_a_shell() {
    for (state, live, asks) in [
        (ProgramState::Working, true, true),
        (ProgramState::Blocked, true, true),
        (ProgramState::Working, false, false),
        (ProgramState::Done, true, false),
    ] {
        let (mut ws, rx) = two_tabs();
        all_at_prompts(&mut ws);
        ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;
        ws.hosts[0].model.apply_block_event(
            "s",
            "block:b1".into(),
            BlockEvent::StatusChanged {
                id: "job".into(),
                record: StatusRecord {
                    live,
                    state,
                    ..Default::default()
                },
            },
        );
        close_tab(&mut ws, "b");
        assert_eq!(ws.panel.is_some(), asks, "{state:?} live={live}");
        assert_eq!(requests(&rx).len(), usize::from(!asks));
    }
}

#[test]
fn transferring_a_busy_tab_keeps_the_close_prompt_in_the_destination() {
    let (mut ws, rx) = two_tabs();
    ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;
    let block = "block:b1";
    let model = &mut ws.hosts[0].model;
    model.apply_block_event(
        "s",
        block.into(),
        BlockEvent::StatusChanged {
            id: "build".into(),
            record: StatusRecord {
                state: ProgramState::Working,
                live: true,
                ..Default::default()
            },
        },
    );
    let moved = model.views.get_mut("s").unwrap().windows.pop().unwrap();
    model.forget_block_layout(block);
    assert!(!model.activity.contains_key(block));
    model.sessions.push(session("destination"));
    model.selected = Some("destination".into());
    let view = model.views.entry("destination".into()).or_default();
    view.active_window_id = moved.window_id.clone();
    view.windows.push(moved);
    let shell = json!({"pid": 1, "name": "zsh"});
    model.apply_block_event(
        "destination",
        block.into(),
        rex_rune::connection::activity::parse_process(&json!({"child":shell,"foreground":shell})),
    );

    close_tab(&mut ws, "b");
    assert!(matches!(&ws.panel.as_ref().unwrap().kind,
        PanelKind::Confirm { method, payload, .. }
            if method == "session.close_window" && payload["window_id"] == "b"));
    assert!(rx.is_empty());
}

#[test]
fn busy_activity_overtaken_by_layout_keeps_asking_until_cleared() {
    for state in [ProgramState::Working, ProgramState::Blocked] {
        let (mut ws, rx) = two_tabs();
        all_at_prompts(&mut ws);
        ws.settings.interface.close_confirm = CloseConfirm::AskIfRunning;
        let block = "block:b1";
        let busy_event = BlockEvent::StatusChanged {
            id: "job".into(),
            record: StatusRecord {
                state,
                live: true,
                ..Default::default()
            },
        };
        let tx = &mut rune::Tx::default();
        let mut refreshed = ws.hosts[0].model.clone();
        refreshed.views.get_mut("s").unwrap().revision += 1;
        // The newer layout was applied before dispatching the queued activity event.
        refreshed.observe_layout_suppressed_event(block, &busy_event);
        *ws.hosts[0].connection.model.lock().unwrap() = refreshed;
        ws.sync(0, tx);
        process(&mut ws, block, "zsh", None);
        close_tab(&mut ws, "b");
        assert!(ws.panel.is_some());
        assert!(
            !rx.try_iter()
                .any(|command| matches!(command, HostCommand::Close { .. }))
        );
        ws.cancel_panel(tx);

        let model = &mut ws.hosts[0].model;
        for id in ["other-job", "job"] {
            model.apply_block_event(
                "s",
                block.into(),
                BlockEvent::StatusRemoved {
                    ids: vec![id.into()],
                },
            );
            assert_eq!(model.pane_is_idle(block), id == "job");
        }
        process(&mut ws, block, "zsh", None);
        close_tab(&mut ws, "b");
        assert!(ws.panel.is_none());
        assert_eq!(
            requests(&rx),
            [(
                "session.close_window".into(),
                "s".into(),
                json!({"session_id":"s", "window_id":"b"})
            )]
        );
    }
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
        assert!(requests(&rx).is_empty(), "{action}");

        ws.cancel_panel(&mut tx);
        ws.perform(Intent::ClientAction("client.close", Value::Null), &mut tx);
        assert!(ws.panel.is_none(), "direct input still honors Never");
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
