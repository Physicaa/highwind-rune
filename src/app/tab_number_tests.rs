//! Tab numbers (#227): a local, default-off position before each tab's icons, in the toolbar
//! and in sidebar tab rows. Nothing here reaches a terminal or the server.
use super::pane_verb_tests::{Camera, framed_terminal, rect};
use super::tab_icon_tests::{element, settle};
use super::*;
use crate::app::panel::SettingsSection;

fn numbers(rt: &mut Runtime<Workspace>, on: bool) {
    rt.update(|s, _| {
        s.settings.interface.tab_numbers = on;
        s.reveal_tab_again = true;
    });
    settle(rt);
}

/// Ten more tabs after the fixture's two, so the session's numbers reach two digits.
fn twelve_tabs(ws: &mut Workspace) {
    let view = ws.hosts[0].model.views.get_mut("s").unwrap();
    let template = view.windows[0].clone();
    for i in 3..=12 {
        let mut tab = template.clone();
        tab.window_id = Some(format!("tab-{i}"));
        tab.label = Some(format!("project-{i}"));
        view.windows.push(tab);
    }
}

fn tab_ids(ws: &Workspace) -> Vec<String> {
    ws.hosts[0].model.views["s"]
        .windows
        .iter()
        .filter_map(|w| w.window_id.clone())
        .collect()
}

/// The keys of a tab's number, first icon and name where `sidebar` lists the tabs.
fn keys(sidebar: bool, id: &str) -> [String; 4] {
    if sidebar {
        [
            format!("sidebar-tab:0:s:{id}"),
            format!("sidebar-tab-number:0:s:{id}"),
            format!("sidebar-tab-icon:0:s:{id}"),
            format!("sidebar-tab-name:0:s:{id}"),
        ]
    } else {
        [
            format!("tab:{id}"),
            format!("tab-number:{id}"),
            format!("tab-icon:{id}"),
            format!("tab-name:{id}"),
        ]
    }
}

fn chrome(rt: &Runtime<Workspace>) -> Vec<[f32; 4]> {
    ["identity", "commands", "new-tab", "settings", "close-app"]
        .map(|key| rect(rt, key))
        .to_vec()
}

#[test]
fn numbers_are_off_by_default_and_move_nothing_but_the_tabs_own_content() {
    let _families = rune::text::with_families("Inter", "Inter");
    for size in [(1024., 700.), (640., 480.)] {
        for sidebar in [false, true] {
            let (mut ws, host) = tabbed_workspace("split");
            assert!(!ws.settings.interface.tab_numbers);
            let (sender, sent) = flume::unbounded();
            framed_terminal(&mut ws, "block:b", &sender, b"unchanged");
            framed_terminal(&mut ws, "block:c", &sender, b"unchanged");
            // Both an owned pane and a peer-owned pane keep exactly the same grid.
            ws.terminals[&ws.term_key("block:b")]
                .connection
                .model
                .lock()
                .unwrap()
                .owner = true;
            if sidebar {
                ws.set_vertical_tabs(true);
            }
            let mut rt = runtime_at(ws, size);
            settle(&mut rt);
            let tabs = ["single", "split"].map(|id| keys(sidebar, id));
            let geometry = |rt: &Runtime<Workspace>| {
                (
                    [
                        rect(rt, "pane:block:b"),
                        rect(rt, "pane:block:c"),
                        rect(rt, "grid:block:b"),
                        rect(rt, "grid:block:c"),
                    ],
                    rt.state.area,
                    chrome(rt),
                )
            };
            let pills = |rt: &Runtime<Workspace>| {
                tabs.iter()
                    .flat_map(|[tab, _, icon, name]| {
                        [rect(rt, tab), rect(rt, icon), rect(rt, name)]
                    })
                    .collect::<Vec<_>>()
            };
            for [_, number, ..] in &tabs {
                assert!(
                    !has(&rt, number),
                    "{size:?} sidebar={sidebar}: off by default"
                );
            }
            let (still, resting) = (geometry(&rt), pills(&rt));
            host.try_iter().for_each(drop);
            sent.try_iter().for_each(drop);

            numbers(&mut rt, true);
            for (position, [tab, number, icon, name]) in tabs.iter().enumerate() {
                let (tab, n) = (rect(&rt, tab), element(&rt, number));
                assert_eq!(n.text.as_deref(), Some((position + 1).to_string().as_str()));
                // Inside its tab, before the icons, which stay before the name.
                assert!(tab[0] < n.rect[0], "{size:?} sidebar={sidebar}");
                assert!(n.rect[0] + n.rect[2] <= rect(&rt, icon)[0]);
                assert!(rect(&rt, icon)[0] < rect(&rt, name)[0]);
                assert!(rect(&rt, name)[0] + rect(&rt, name)[2] <= tab[0] + tab[2]);
                // The row's height and place on its axis are the tab's as before.
                let before = resting[position * 3];
                assert_eq!([tab[1], tab[3]], [before[1], before[3]]);
                if sidebar {
                    assert_eq!(tab, before, "a sidebar row keeps its whole rect");
                }
            }
            assert_eq!(geometry(&rt), still, "{size:?} sidebar={sidebar}");
            assert!(
                host.is_empty() && sent.is_empty() && rt.state.claimed.is_empty(),
                "a local preference: nothing for the host, the terminals or ownership"
            );

            numbers(&mut rt, false);
            assert_eq!(pills(&rt), resting, "off restores every tab exactly");
            assert_eq!(geometry(&rt), still);
            std::fs::remove_file(&rt.state.settings_path).ok();
        }
    }
}

#[test]
fn a_tabs_number_is_the_index_go_to_tab_takes_past_nine_and_in_both_places() {
    let _families = rune::text::with_families("Inter", "Inter");
    for sidebar in [false, true] {
        let (mut ws, host) = tabbed_workspace("single");
        twelve_tabs(&mut ws);
        ws.settings.interface.tab_numbers = true;
        if sidebar {
            ws.set_vertical_tabs(true);
        }
        let mut rt = runtime_at(ws, (1024., 700.));
        settle(&mut rt);
        let ids = tab_ids(&rt.state);
        assert_eq!(ids.len(), 12);
        let shown = |rt: &Runtime<Workspace>, id: &str| -> i64 {
            element(rt, &keys(sidebar, id)[1])
                .text
                .unwrap()
                .parse()
                .unwrap()
        };
        for (position, id) in ids.iter().enumerate() {
            assert_eq!(shown(&rt, id), position as i64 + 1);
        }
        // Not the same list read twice: ask the action for each number on screen and see
        // which tab Rex is asked for.
        for id in [&ids[0], &ids[1], &ids[8], &ids[9], &ids[11]] {
            host.try_iter().for_each(drop);
            let index = shown(&rt, id);
            rt.update(|s, tx| {
                assert!(crate::app::actions::run(
                    s,
                    "client.tab.goto",
                    &serde_json::json!({"index": index}),
                    tx
                ));
            });
            let asked = host
                .try_iter()
                .find_map(|c| match c {
                    HostCommand::Navigate { window, .. } => window,
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Go to tab {index} asked for nothing"));
            assert_eq!(&asked, id, "sidebar={sidebar}: number {index}");
        }
        // Every digit fits the room a number is given, in the column and in a fill floor.
        for (position, id) in ids.iter().enumerate() {
            let digits = if position < 9 { 1 } else { 2 };
            let drawn = rect(&rt, &keys(sidebar, id)[1])[2];
            assert!(
                drawn <= crate::app::tabs::number_width(digits),
                "{}: {drawn} pt",
                position + 1
            );
        }
        if sidebar {
            // One column: every number ends at the same x, so 9 and 10 leave their
            // icons and names on one line.
            let column = |part: usize, edge: bool| {
                ids.iter()
                    .map(|id| {
                        let r = rect(&rt, &keys(true, id)[part]);
                        if edge { r[0] + r[2] } else { r[0] }
                    })
                    .collect::<Vec<_>>()
            };
            for (part, edge) in [(1, true), (2, false), (3, false)] {
                let xs = column(part, edge);
                assert!(
                    xs.iter().all(|x| (x - xs[0]).abs() < 0.01),
                    "part {part}: {xs:?}"
                );
            }
        }
        // A tab that moves takes the number of its new place, as Go to tab would.
        rt.update(|s, _| {
            s.hosts[0]
                .model
                .views
                .get_mut("s")
                .unwrap()
                .windows
                .swap(0, 11)
        });
        settle(&mut rt);
        assert_eq!(shown(&rt, &ids[11]), 1);
        assert_eq!(shown(&rt, &ids[0]), 12);
        std::fs::remove_file(&rt.state.settings_path).ok();
    }
}

#[test]
fn fill_mode_floors_keep_a_whole_number_and_the_names_forty_points() {
    let _families = rune::text::with_families("Inter", "Inter");
    for size in [(1024., 700.), (640., 480.)] {
        let (mut ws, host) = tabbed_workspace("single");
        twelve_tabs(&mut ws);
        ws.settings.interface.tabs_fill_available_space = true;
        let (sender, sent) = flume::unbounded();
        framed_terminal(&mut ws, "block:a", &sender, b"no keys");
        let mut rt = runtime_at(ws, size);
        settle(&mut rt);
        // Twelve tabs overflow both sizes, so every pill is at its floor.
        assert!(has(&rt, "previous-tabs") && has(&rt, "next-tabs"));
        assert_eq!(rect(&rt, "tab:tab-12")[2], 96.);
        let (pane, grid, drag) = (
            rect(&rt, "pane:block:a"),
            rect(&rt, "grid:block:a"),
            rect(&rt, "title-drag"),
        );
        host.try_iter().for_each(drop);
        sent.try_iter().for_each(drop);

        numbers(&mut rt, true);
        for id in ["single", "tab-9", "tab-12"] {
            let [tab, number, icon, name] = keys(false, id).map(|key| rect(&rt, &key));
            // 28 pt of padding, the two-digit number and its gap, one icon and its gap,
            // and 40 pt of name.
            assert_eq!(tab[2], 28. + 15. + 8. + 23. + 40., "{size:?} {id}");
            if id != "single" {
                // A name longer than its 40 pt is cut to them, never below.
                assert!(name[2] >= 40. - 0.5, "{size:?} {id}: {name:?}");
            }
            assert!(tab[0] < number[0] && number[0] + number[2] <= icon[0]);
            assert!(name[0] + name[2] <= tab[0] + tab[2]);
        }
        assert_eq!(rect(&rt, "pane:block:a"), pane);
        assert_eq!(rect(&rt, "grid:block:a"), grid);
        assert_eq!(rect(&rt, "title-drag"), drag);
        assert!(has(&rt, "previous-tabs") && has(&rt, "next-tabs"));
        assert!(host.is_empty() && sent.is_empty() && rt.state.claimed.is_empty());

        numbers(&mut rt, false);
        assert_eq!(rect(&rt, "tab:tab-12")[2], 96.);
        std::fs::remove_file(&rt.state.settings_path).ok();
    }
}

#[test]
fn the_number_tabs_switch_is_searchable_saved_only_when_on_and_local_at_both_sizes() {
    let _families = rune::text::with_families("Inter", "Inter");
    for size in [(1024., 700.), (640., 480.)] {
        let (mut ws, host) = tabbed_workspace("split");
        ws.perform(Intent::Settings, &mut rune::Tx::default());
        let mut rt = runtime_at(ws, size);
        rt.update(|s, _| {
            s.settings_nav.search.text = "Number tabs".into();
            s.settings_search_changed();
        });
        let hit = &rt.state.settings_nav.hits()[0];
        assert_eq!(hit.label, "Number tabs");
        assert_eq!(hit.page, SettingsSection::Interface);
        rt.update(|s, tx| {
            s.settings_nav.search.text.clear();
            s.settings_search_changed();
            tx.scroll_center("tab-numbers");
        });
        settle(&mut rt);
        assert_eq!(
            element(&rt, "tab-numbers").rect,
            element(&rt, "tab-numbers").visible
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Each tab's position, as Go to tab counts it."))
        );
        host.try_iter().for_each(drop);
        for on in [true, false, true] {
            click(&mut rt, "tab-numbers");
            settle(&mut rt);
            assert_eq!(rt.state.settings.interface.tab_numbers, on);
            assert_eq!(
                has(&rt, "tab-number:split"),
                on,
                "{size:?}: live behind Settings"
            );
            let disk: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&rt.state.settings_path).unwrap()).unwrap();
            assert_eq!(
                disk["interface"]
                    .get("tab_numbers")
                    .and_then(|v| v.as_bool()),
                on.then_some(true),
                "only a changed choice is written"
            );
        }
        assert!(relaunch(&rt.state).settings.interface.tab_numbers);
        assert!(host.is_empty() && rt.state.claimed.is_empty());
        std::fs::remove_file(&rt.state.settings_path).ok();
    }
}

/// Run individually with REX_TEST_SNAP_DIR; real fonts must not leak into parallel tests.
/// REX_M28_MINIMUM=1 selects 640×480 instead of 1024×700.
#[test]
fn tab_numbers_draw() {
    let Some(mut camera) = Camera::new() else {
        return;
    };
    let fonts = crate::app::fonts::load("IBM Plex Mono", &[]);
    let _families = rune::text::with_families("Inter", "IBM Plex Mono");
    let (mut ws, _host) = tabbed_workspace("split");
    let (sender, _sent) = flume::unbounded();
    framed_terminal(
        &mut ws,
        "block:b",
        &sender,
        b"$ cargo test\r\nAll tests passed.",
    );
    framed_terminal(
        &mut ws,
        "block:c",
        &sender,
        b"$ tail -f server.log\r\nListening on private socket",
    );
    let size = if std::env::var_os("REX_M28_MINIMUM").is_some() {
        (640., 480.)
    } else {
        (1024., 700.)
    };
    let mut rt = Runtime::with_text(
        ws,
        view,
        size,
        Env::new(true, 1.),
        rune::text::TextSystem::new(fonts.files, fonts.families),
    );
    rt.on_key = Some(crate::app::input::on_key);
    settle(&mut rt);
    camera.snap(&mut rt, "numbers-off");
    numbers(&mut rt, true);
    camera.snap(&mut rt, "numbers-toolbar");
    rt.update(|s, _| twelve_tabs(s));
    settle(&mut rt);
    camera.snap(&mut rt, "numbers-toolbar-twelve");
    rt.update(|s, _| {
        s.settings.interface.tabs_fill_available_space = true;
        s.settings.interface.tab_icon_count = 0;
        s.reveal_tab_again = true;
    });
    settle(&mut rt);
    camera.snap(&mut rt, "numbers-toolbar-fill-no-icons");
    rt.update(|s, _| {
        s.settings.interface.tabs_fill_available_space = false;
        s.settings.interface.tab_icon_count = 1;
        s.set_vertical_tabs(true);
    });
    settle(&mut rt);
    camera.snap(&mut rt, "numbers-sidebar-twelve");
    rt.update(|s, tx| {
        s.set_vertical_tabs(false);
        s.perform(Intent::Sidebar, tx);
        s.perform(Intent::Settings, tx);
        tx.scroll_center("tab-numbers");
    });
    settle(&mut rt);
    camera.snap(&mut rt, "numbers-settings");
    std::fs::remove_file(&rt.state.settings_path).ok();
}
