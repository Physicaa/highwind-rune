//! Highwind: projects in the sidebar and the live Omarchy theme, headless.
use super::*;
use rex_rune::{
    chrome_theme::ResolvedTheme, highwind_projects::Registry, omarchy_theme::Colors,
    settings::ChromeTheme,
};
use serde_json::{Value, to_value};

const REGISTRY: &str = r#"{"version":1,"projects":[
    {"slug":"highwind","name":"Highwind","folder":"~/highwind","agent":"claude"},
    {"slug":"web","name":"Web","folder":"~/web","agent":"codex"},
    {"slug":"idle","name":"Idle","folder":"~/idle","agent":"pi"}
]}"#;

fn labelled(id: &str, label: &str) -> rexrs::api::session::Session {
    rexrs::api::session::Session {
        session_id: id.into(),
        label: label.into(),
    }
}

fn sidebar_with(registry: &str, sessions: Vec<rexrs::api::session::Session>) -> Workspace {
    let mut ws = workspace_hosts(2);
    ws.sidebar.toggle();
    ws.hosts[0].model.connected = true;
    ws.hosts[0].model.sessions = sessions;
    ws.projects = Registry::parse(registry).unwrap();
    ws
}

/// Sidebar keys from `prefix`, top to bottom.
fn keys(rt: &Runtime<Workspace>, prefixes: &[&str]) -> Vec<String> {
    let mut rows: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| Some((e.rect[1], e.key?)))
        .filter(|(_, key)| prefixes.iter().any(|p| key.starts_with(p)))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, key)| key).collect()
}

fn label_of(rt: &Runtime<Workspace>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
        .label
        .unwrap_or_default()
}

#[test]
fn local_sessions_group_under_their_highwind_project() {
    let ws = sidebar_with(
        REGISTRY,
        vec![
            labelled("a", "web · home page"),
            labelled("b", "scratch"),
            labelled("c", "highwind · fix login"),
            labelled("d", "highwind · docs"),
        ],
    );
    let mut rt = runtime(ws);
    rt.frame(1. / 60.);
    assert_eq!(
        keys(&rt, &["project:0:", "project-none:0", "session:0:"]),
        [
            "project:0:highwind",
            "session:0:c",
            "session:0:d",
            "project:0:web",
            "session:0:a",
            "project-none:0",
            "session:0:b",
        ],
        "registry order, server order within a project, the rest last"
    );
    assert!(!has(&rt, "project:0:idle"), "a project with no sessions");
    assert_eq!(label_of(&rt, "project:0:highwind"), "Highwind");
    assert_eq!(label_of(&rt, "project-none:0"), "Sin proyecto");
    assert_eq!(label_of(&rt, "session:0:c"), "fix login", "the title only");
    assert_eq!(label_of(&rt, "session:0:b"), "scratch");
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn grouped_rows_keep_their_session_actions() {
    let mut ws = sidebar_with(
        REGISTRY,
        vec![
            labelled("c", "highwind · fix login"),
            labelled("b", "scratch"),
        ],
    );
    let host = capture_host(&mut ws, 0);
    ws.hosts[0].model.connected = true;
    ws.hosts[0].model.sessions = vec![
        labelled("c", "highwind · fix login"),
        labelled("b", "scratch"),
    ];
    let mut rt = runtime(ws);
    rt.frame(1. / 60.);
    host.try_iter().count();

    click(&mut rt, "session:0:c");
    assert!(host.try_iter().count() > 0, "a click opens the session");

    secondary_click(&mut rt, "session:0:c");
    let panel = rt.state.panel.as_ref().expect("session menu");
    let target = panel.session.as_ref().expect("its session");
    assert_eq!((target.host, target.session.as_str()), (0, "c"));
    let rename = rt
        .state
        .entries()
        .iter()
        .position(|e| e.label == "Rename session…")
        .unwrap();
    click(&mut rt, &format!("entry:{rename}"));
    let panel = rt.state.panel.as_ref().expect("rename form");
    assert_eq!(
        panel.inputs[0].text, "highwind · fix login",
        "renaming edits the full label, prefix included"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn the_flat_list_stays_without_projects_or_matches_and_on_remote_hosts() {
    let sessions = || vec![labelled("a", "web · home page"), labelled("b", "scratch")];
    let flat = ["session:0:a", "session:0:b"];
    for registry in [
        r#"{"version":1,"projects":[]}"#,
        r#"{"version":1,"projects":[{"slug":"other","name":"Other"}]}"#,
    ] {
        let rt = runtime(sidebar_with(registry, sessions()));
        assert_eq!(keys(&rt, &["project", "session:0:"]), flat, "{registry}");
        assert_eq!(label_of(&rt, "session:0:a"), "web · home page");
        std::fs::remove_file(&rt.state.settings_path).ok();
    }

    let mut ws = sidebar_with(REGISTRY, sessions());
    ws.settings.hosts[0].endpoint = "ssh://far.example".into();
    let rt = runtime(ws);
    assert_eq!(
        keys(&rt, &["project", "session:0:"]),
        flat,
        "this machine's registry says nothing about another host"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_registry_change_regroups_the_sidebar() {
    let ws = sidebar_with(
        r#"{"version":1,"projects":[]}"#,
        vec![labelled("c", "web · x")],
    );
    let mut rt = runtime(ws);
    assert!(!has(&rt, "project:0:web"));
    let registry = Registry::parse(REGISTRY).unwrap();
    let mut changed = Vec::new();
    for _ in 0..2 {
        let registry = registry.clone();
        rt.update(|s, tx| changed.push(s.projects_changed(registry, tx)));
    }
    assert_eq!(changed, [true, false], "the second read changes nothing");
    rt.frame(1. / 60.);
    assert!(has(&rt, "project:0:web"));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

fn omarchy(text: &str) -> ResolvedTheme {
    Colors::parse(text).theme().unwrap()
}

fn theme_messages(rx: &flume::Receiver<HostCommand>) -> Vec<Value> {
    rx.try_iter()
        .filter_map(|command| match command {
            HostCommand::Theme(Some(args)) => Some(to_value(args).unwrap()),
            _ => None,
        })
        .collect()
}

#[test]
fn omarchy_switches_recolour_chrome_and_terminal_live() {
    let mut ws = workspace();
    let rx = capture_host(&mut ws, 0);
    ws.settings.chrome_theme = ChromeTheme::Omarchy;
    ws.settings.terminal_theme = TerminalThemeChoice::FollowChrome;
    let mut rt = runtime(ws);
    rx.try_iter().count();
    let mut tx = rune::Tx::default();

    let dark = omarchy(
        "mode = \"dark\"\nbackground = \"#1a1b26\"\nforeground = \"#a9b1d6\"\naccent = \"#7aa2f7\"\n",
    );
    assert!(rt.state.omarchy_changed(Some(dark.clone()), &mut tx));
    assert_eq!(rt.state.chrome.palette.ground, 0x1a1b26);
    assert_eq!(rt.state.term_theme.as_ref(), Some(&dark.terminal));
    let sent = theme_messages(&rx);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["background"], "#1a1b26");
    assert!(
        !rt.state.omarchy_changed(Some(dark), &mut tx),
        "the same theme again changes nothing"
    );
    assert!(theme_messages(&rx).is_empty());

    let light = omarchy(
        "mode = \"light\"\nbackground = \"#faf4ed\"\nforeground = \"#575279\"\naccent = \"#286983\"\n",
    );
    assert!(rt.state.omarchy_changed(Some(light), &mut tx));
    assert!(!rt.state.chrome.palette.dark);
    assert_eq!(rt.state.chrome.palette.ground, 0xfaf4ed);
    assert_eq!(theme_messages(&rx)[0]["scheme"], "light");
    assert_eq!(
        rt.state.settings.chrome_theme,
        ChromeTheme::Omarchy,
        "the choice itself never changes"
    );

    // Omarchy's theme went away: the saved choice resolves like a missing import.
    assert!(rt.state.omarchy_changed(None, &mut tx));
    assert_eq!(
        rt.state.chrome.palette.ground,
        rex_rune::terminal_theme::MIDNIGHT_BACKGROUND
    );
    assert_eq!(rt.state.settings.chrome_theme, ChromeTheme::Omarchy);
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn omarchy_leaves_other_chromes_alone_but_feeds_its_terminal_choice() {
    let mut ws = workspace();
    let rx = capture_host(&mut ws, 0);
    ws.settings.terminal_theme =
        TerminalThemeChoice::Named(rex_rune::omarchy_theme::TERMINAL_ID.into());
    let mut rt = runtime(ws);
    rx.try_iter().count();
    let ground = rt.state.chrome.palette.ground;
    let mut tx = rune::Tx::default();
    let theme = omarchy("background = \"#282828\"\nforeground = \"#ebdbb2\"\nred = \"#cc241d\"\n");
    assert!(rt.state.omarchy_changed(Some(theme.clone()), &mut tx));
    assert_eq!(rt.state.chrome.palette.ground, ground, "Midnight stays");
    assert_eq!(rt.state.term_theme.as_ref(), Some(&theme.terminal));
    assert_eq!(theme_messages(&rx)[0]["palette"][1], "1=#cc241d");
    assert_eq!(
        Workspace::theme_label(&rt.state.settings.terminal_theme),
        "Omarchy"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn pickers_offer_omarchy_once_it_has_a_theme() {
    let mut ws = workspace();
    let theme = omarchy("background = \"#1a1b26\"\nforeground = \"#a9b1d6\"\n");
    let mut tx = rune::Tx::default();
    ws.omarchy_changed(Some(theme), &mut tx);
    let mut rt = runtime(ws);
    rt.update(|s, tx| {
        s.perform(
            Intent::ChooseChromeSlot(crate::app::appearance::ChromeSlot::Manual),
            tx,
        )
    });
    let rows = rt.state.entries();
    let first = &rows[0];
    assert_eq!(
        (first.label.as_str(), &*first.group),
        ("Omarchy", "Omarchy")
    );
    rt.update(|s, tx| s.perform(rows[0].action.clone(), tx));
    assert_eq!(rt.state.settings.chrome_theme, ChromeTheme::Omarchy);
    assert_eq!(rt.state.chrome.palette.ground, 0x1a1b26);
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn apply_theme_uses_cached_omarchy_without_reading_home() {
    let mut ws = workspace();
    let choice = TerminalThemeChoice::Named(rex_rune::omarchy_theme::TERMINAL_ID.into());
    // Without a cached Omarchy theme, apply_theme fails cleanly rather than reading $HOME.
    assert!(ws.apply_theme(choice.clone()).is_err());

    let theme = omarchy("background = \"#1a1b26\"\nforeground = \"#a9b1d6\"\n");
    let mut tx = rune::Tx::default();
    ws.omarchy_changed(Some(theme.clone()), &mut tx);
    ws.apply_theme(choice).expect("resolves from cache");
    assert_eq!(ws.term_theme.as_ref(), Some(&theme.terminal));
    std::fs::remove_file(&ws.settings_path).ok();
}

#[test]
fn dragging_grouped_sessions_reorders_within_their_project_only() {
    // Interleaved server order: web ("a"), scratch ("b"), highwind ("c", "d").
    // On screen, highwind ("c", "d") renders ABOVE web ("a") and scratch ("b").
    let mut ws = sidebar_with(
        REGISTRY,
        vec![
            labelled("a", "web · home page"),
            labelled("b", "scratch"),
            labelled("c", "highwind · first"),
            labelled("d", "highwind · second"),
        ],
    );
    let host = capture_host(&mut ws, 0);
    ws.hosts[0].model.connected = true;
    ws.hosts[0].model.connection_epoch = 7;
    ws.hosts[0].model.protocol.api_revision = Some(22);
    ws.hosts[0].model.sessions = vec![
        labelled("a", "web · home page"),
        labelled("b", "scratch"),
        labelled("c", "highwind · first"),
        labelled("d", "highwind · second"),
    ];
    let mut rt = runtime(ws);
    for _ in 0..40 {
        rt.frame(1. / 60.);
    }
    host.try_iter().count();

    let rect = |rt: &Runtime<Workspace>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect
    };
    let at = |rt: &Runtime<Workspace>, key: &str, fx: f32, fy: f32| {
        let [x, y, w, h] = rect(rt, key);
        (x + w * fx, y + h * fy)
    };
    let move_drops = |rx: &flume::Receiver<HostCommand>| -> Vec<(String, Option<String>)> {
        rx.try_iter()
            .filter_map(|cmd| match cmd {
                HostCommand::LayoutDrop { operation, .. } => {
                    let (method, payload) = operation.wire();
                    assert_eq!(method, "session.move");
                    Some((
                        payload["session_id"].as_str().unwrap().to_owned(),
                        payload["before_session_id"].as_str().map(str::to_owned),
                    ))
                }
                _ => None,
            })
            .collect()
    };

    // 1. Drag "highwind · second" ("d") above "highwind · first" ("c").
    let from = at(&rt, "session:0:d", 0.5, 0.5);
    let to = at(&rt, "session:0:c", 0.5, 0.2);
    rt.pointer_move(from.0, from.1);
    rt.pointer_down(from.0, from.1);
    rt.frame(1. / 60.);
    rt.pointer_move(to.0, to.1);
    rt.frame(1. / 60.);
    assert!(
        has(&rt, "drag-insertion"),
        "insertion bar appears inside the project"
    );
    rt.pointer_up(to.0, to.1);
    rt.frame(1. / 60.);
    assert_eq!(
        move_drops(&host),
        vec![("d".into(), Some("c".into()))],
        "moves d before c in server order"
    );

    // 2. Drag "highwind · first" ("c") below "highwind · second" ("d").
    let from = at(&rt, "session:0:c", 0.5, 0.5);
    let to = at(&rt, "session:0:d", 0.5, 0.85);
    rt.pointer_move(from.0, from.1);
    rt.pointer_down(from.0, from.1);
    rt.frame(1. / 60.);
    rt.pointer_move(to.0, to.1);
    rt.frame(1. / 60.);
    assert!(
        has(&rt, "drag-insertion"),
        "insertion bar appears at end of project"
    );
    rt.pointer_up(to.0, to.1);
    rt.frame(1. / 60.);
    assert_eq!(
        move_drops(&host),
        vec![("c".into(), None)],
        "moves c after d within its project group"
    );

    // 3. Dragging "highwind · first" ("c") over another project ("web · home page", "a")
    // must not arm a drop bar or emit a cross-project session.move.
    let from = at(&rt, "session:0:c", 0.5, 0.5);
    let other = at(&rt, "session:0:a", 0.5, 0.5);
    rt.pointer_move(from.0, from.1);
    rt.pointer_down(from.0, from.1);
    rt.frame(1. / 60.);
    rt.pointer_move(other.0, other.1);
    rt.frame(1. / 60.);
    assert!(
        !has(&rt, "drag-insertion"),
        "no drop target outside own project"
    );
    rt.pointer_up(other.0, other.1);
    rt.frame(1. / 60.);
    assert!(move_drops(&host).is_empty());

    std::fs::remove_file(&rt.state.settings_path).ok();
}
