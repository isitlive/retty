//! Entering a machine changes the view, never the number of terminals.
use super::*;

#[test]
fn home_is_not_a_terminal_and_only_explicit_creation_opens_one() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.);
    let original = rt.state.focused_id().unwrap();
    let before = rt.state.session(original).unwrap().input_version();
    let initial = rt.state.config.pages.len();
    rt.state.connect_machine("local");
    rt.frame(0.4);
    assert!(rt.find("machine-home").is_some());
    assert!(rt.find("add-terminal").is_none());
    assert_eq!(rt.state.focused_id(), None);
    type_text(&mut rt, "must-not-reach-pty");
    rt.frame(0.1);
    assert_eq!(rt.state.session(original).unwrap().input_version(), before);
    assert_eq!(rt.state.config.pages.len(), initial);
    assert_eq!(rt.state.sessions.len(), 1);
    rt.key(Key::Escape.into());
    rt.frame(0.3);
    assert_eq!(rt.state.focused_id(), Some(original));
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.4);
    rt.frame(0.4);
    let (x, y) = rt.find("switch-item-0").unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.3);
    assert_eq!(rt.state.machine_home.as_deref(), Some("local"));
    assert_eq!(rt.state.sessions.len(), 1);
    press_button(&mut rt, &format!("home-session-{original}"));
    rt.frame(0.3);
    assert_eq!(rt.state.focused_id(), Some(original));
    rt.state.connect_machine("local");
    rt.frame(0.4);
    press_button(&mut rt, "home-new-terminal");
    rt.frame(0.3);
    assert_eq!(rt.state.sessions.len(), 2);
    assert_ne!(rt.state.focused_id(), Some(original));
    assert_eq!(rt.state.config.pages.len(), initial);
    assert!(rt.state.config.active_page().is_root());
}

#[test]
fn workspace_is_defined_before_its_first_terminal() {
    let mut rt = runtime(state_with_terminal());
    let before = rt.state.config.pages.len();
    rt.state.connect_machine("local");
    rt.frame(0.);
    rt.frame(0.3);
    press_button(&mut rt, "home-new-workspace");
    rt.frame(0.3);
    assert!(!rt.state.save_page_form());
    rt.state.dismiss_panel();
    assert_eq!(rt.state.config.pages.len(), before);
    assert_eq!(rt.state.sessions.len(), 1);
    rt.state.create_workspace();
    rt.state.form_field(0).text = "Build".into();
    rt.state.form_field(1).text = std::env::temp_dir().display().to_string();
    assert!(rt.state.save_page_form());
    assert_eq!(rt.state.config.active_page().name, "Build");
    assert_eq!(rt.state.config.active_page().cwd, std::env::temp_dir());
    assert!(rt.state.machine_home.is_none());
    assert_eq!(rt.state.sessions.len(), 1);
    let page = rt.state.active_page_id();
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.3);
    assert!(
        rt.find(&format!("overview-page-{page}")).is_some(),
        "empty workspace must stay visible on Control Mode overview graph"
    );
    press_button(&mut rt, &format!("overview-title-{page}"));
    rt.frame(0.4);
    assert_eq!(
        rt.state.sessions.len(),
        1,
        "revisiting an empty workspace is navigation"
    );
    press_button(&mut rt, "empty-new-terminal");
    rt.frame(0.2);
    assert_eq!(rt.state.sessions.len(), 2);
    assert_eq!(
        rt.state.focused_session().unwrap().page_id,
        rt.state.active_page_id()
    );
}

#[test]
fn browsing_an_offline_destination_never_allocates_a_default_workspace() {
    let mut s = state_with_terminal();
    let mut host = config::Machine::ssh("Lab", "lab.example.test");
    host.remote_daemon = false;
    let id = host.id.clone();
    s.config.upsert_machine(host);
    let old = s.active_page_id();
    for _ in 0..3 {
        s.connect_machine(&id);
        assert!(s.current_view().is_none());
        assert!(s.visible_ids().is_empty());
        assert_eq!(s.current_machine_id(), id);
        assert_eq!(s.config.pages_of(&id).count(), 0);
        assert_eq!(s.active_page_id(), old);
        assert_eq!(s.sessions.len(), 1);
    }
}

#[cfg(unix)]
#[test]
fn control_mode_machine_card_exposes_three_state_network_details_and_flat_files() {
    let mut state = state_with_terminal();
    let original = state.focused_id();
    let mut remote = config::Machine::ssh("Lab with a very long server name", "lab.invalid");
    remote.remote_daemon = true;
    remote.share_network = true;
    remote.network_share_mode = config::NetworkShareMode::Auto;
    let id = remote.id.clone();
    state.config.upsert_machine(remote);
    state.hosts.preview_connected(&id);
    let endpoint = state
        .machine_endpoint(state.config.machine(&id).unwrap())
        .unwrap();
    state.probes.insert_for_test(
        endpoint,
        latency::Service::Tunnel,
        vec![latency::Observation {
            at: std::time::Instant::now(),
            reading: latency::Reading::Timed(Duration::from_millis(76)),
        }],
    );
    let mut rt = runtime(state);
    rt.frame(0.);
    for (width, height) in [(1280., 630.), (820., 630.), (520., 360.)] {
        rt.set_viewport((width, height), 1.);
        rt.update(|s, _| s.open_switcher());
        rt.frame(0.3);
        rt.frame(0.3);
        if width < 580. {
            let target_key = format!("overview-machine-{id}");
            rt.update(|_, tx| tx.scroll_into_view(target_key.clone()));
            rt.frame(0.2);
        }

        // Read-only latency on machine card must never navigate or open details on click.
        let lat_key = format!("overview-machine-latency-{id}");
        let lat_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(lat_key.as_str()))
            .expect("machine latency readout rendered");
        assert_ne!(lat_el.role, "button");
        assert!(!lat_el.focusable);
        let (lx, ly) = rt.find(&lat_key).unwrap();
        rt.pointer_move(lx, ly);
        rt.pointer_down(lx, ly);
        rt.pointer_up(lx, ly);
        rt.frame(0.2);
        assert!(!rt.state.connections_open());

        // First-level 3-state network mode switch downgrades Auto -> Env -> Off -> Auto in 1 click.
        press_button(&mut rt, &format!("overview-net-{id}-env"));
        rt.frame(0.2);
        let m = rt.state.config.machine(&id).unwrap();
        assert!(m.share_network && m.network_share_mode == config::NetworkShareMode::Env);
        press_button(&mut rt, &format!("overview-net-{id}-off"));
        rt.frame(0.2);
        assert!(!rt.state.config.machine(&id).unwrap().share_network);
        press_button(&mut rt, &format!("overview-net-{id}-auto"));
        rt.frame(0.2);
        let m = rt.state.config.machine(&id).unwrap();
        assert!(m.share_network && m.network_share_mode == config::NetworkShareMode::Auto);

        // Clicking [Forwards/Details] docks the machine detail panel inside Control Mode.
        let details_key = format!("overview-machine-details-{id}");
        if width < 580. {
            rt.update(|_, tx| tx.scroll_into_view(details_key.clone()));
            rt.frame(0.2);
        }
        press_button(&mut rt, &details_key);
        rt.frame(0.3);
        assert!(rt.state.connections_open());
        assert!(rt.find("overview-machine-detail").is_some());
        assert!(rt.find("detail-net-off").is_some());
        assert!(rt.find("detail-net-env").is_some());
        assert!(rt.find("detail-net-auto").is_some());
        assert!(rt.find("tools-disconnect").is_some());
        assert!(rt.find("latency-history").is_some());
        assert_eq!(rt.state.inspected_machine(), Some(id.as_str()));

        // Top-level Control Mode tabs switch cleanly between Files, Activity, Graph, and Settings.
        press_button(&mut rt, "control-tab-inbox");
        rt.frame(0.3);
        assert!(rt.state.inbox_open());
        assert!(rt.find("inbox-source-strip").is_some());
        assert!(rt.find("inbox-mode-history").is_some());
        assert!(rt.find(&format!("inbox-browse-{id}")).is_some());
        press_button(&mut rt, &format!("inbox-browse-{id}"));
        rt.frame(0.3);
        assert!(rt.find("remote-upload").is_some());
        assert_eq!(rt.state.inbox.browser.as_ref().unwrap().host, id);

        press_button(&mut rt, "control-tab-notifications");
        rt.frame(0.3);
        assert!(rt.state.notifications_open());

        press_button(&mut rt, "control-tab-graph");
        rt.frame(0.3);
        assert!(rt.state.overview_graph_open());

        let more_key = format!("overview-machine-more-{id}");
        if width < 580. {
            rt.update(|_, tx| tx.scroll_into_view(more_key.clone()));
            rt.frame(0.2);
        }
        press_button(&mut rt, &more_key);
        rt.frame(0.3);
        assert!(rt.find(&format!("machine-settings-{id}")).is_some());
        assert!(rt.find(&format!("machine-tools-{id}")).is_some());
        rt.key(Key::Escape.into());
        rt.frame(0.2);
        assert!(rt.state.overview_graph_open());

        press_button(&mut rt, "close-panel");
        rt.frame(0.3);
        assert!(matches!(rt.state.panel, app::Panel::None));
        assert_eq!(rt.state.focused_id(), original);
        assert!(rt.state.machine_home.is_none());
        assert_eq!(rt.state.sessions.len(), 1);
    }
}

#[cfg(unix)]
#[test]
fn live_status_links_to_the_exact_tab_and_is_not_counted_again_in_history() {
    use crate::core::notify::{AlertItem, AlertKind};
    let mut s = state_with_terminal();
    let origin = s.focused_id().unwrap();
    let page = s.active_page_id();
    let waiting = s.next_id;
    s.next_id += 1;
    let preview = terminal::TerminalSession::preview(
        waiting,
        page.clone(),
        "review",
        "~",
        b"\x1b]7501;state=blocked:kind=question\x07",
    );
    s.sessions.push(preview);
    s.pages.get_mut(&page).unwrap().tabs.push(waiting);
    let mut rt = runtime(s);
    rt.frame(0.);
    rt.update(|s, _| s.open_notifications());
    rt.frame(0.1);
    rt.frame(0.2);
    let row = format!("notify-live-{waiting}");
    assert_eq!(
        rt.state.unrecorded_attention().collect::<Vec<_>>(),
        vec![(waiting, AlertKind::Blocked)]
    );
    press_button(&mut rt, &row);
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(waiting));
    assert!(!rt.state.notifications_open());
    rt.update(|s, _| {
        s.activate_terminal(origin);
        let alert = AlertItem {
            id: 51,
            session_id: waiting,
            page_id: page.clone(),
            machine_name: "Local".into(),
            tab_title: "review".into(),
            kind: AlertKind::Blocked,
            created_at: 0.,
            expires_at: 15.,
        };
        s.notify_center
            .record_alerts(&[alert], std::time::Instant::now());
        s.open_notifications();
    });
    rt.frame(0.3);
    assert_eq!(rt.state.unrecorded_attention().count(), 0);
    assert!(rt.find(&row).is_none() && rt.find("notify-item-51").is_some());
}

#[test]
fn empty_workspace_survives_relaunch_until_a_terminal_is_requested() {
    let dir = tempfile::tempdir().unwrap();
    local_config()
        .save(&dir.path().join("config.json"))
        .unwrap();
    let open = || AppState::open(dir.path().into(), || Ok(None));
    let mut first = open();
    assert_eq!(first.sessions.len(), 1, "a first local launch has a shell");
    first.connect_machine("local");
    first.create_workspace();
    first.form_field(0).text = "Build".into();
    first.form_field(1).text = dir.path().display().to_string();
    assert!(first.save_page_form());
    let id = first.active_page_id();
    drop(first);

    let second = open();
    assert_eq!(second.active_page_id(), id);
    assert!(second.sessions.is_empty());
    drop(second);
    let mut third = open();
    assert_eq!(third.active_page_id(), id);
    assert!(third.sessions.is_empty());
    third.add_terminal();
    assert_eq!(third.sessions.len(), 1);
    assert_eq!(third.focused_session().unwrap().page_id, id);
    drop(third);
    let fourth = open();
    assert_eq!(fourth.sessions.len(), 1);
    assert_eq!(fourth.focused_session().unwrap().page_id, id);
}

#[test]
fn new_workspace_accepts_the_name_immediately_and_enter_leaves_it_empty() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.);
    let original = rt.state.focused_id().unwrap();
    let before = rt.state.session(original).unwrap().input_version();
    rt.state.connect_machine("local");
    rt.frame(0.3);
    press_button(&mut rt, "home-new-workspace");
    rt.frame(0.4);
    rt.frame(0.7);
    assert_eq!(focused_key(&rt).as_deref(), Some("form-field-0"));
    type_text(&mut rt, "alpha");
    rt.key(Key::Enter.into());
    rt.frame(1.);
    assert_eq!(rt.state.config.active_page().name, "alpha");
    assert_eq!(rt.state.sessions.len(), 1);
    assert_eq!(rt.state.session(original).unwrap().input_version(), before);
    assert!(rt.find("empty-new-terminal").is_some());
}
