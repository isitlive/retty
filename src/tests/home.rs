//! Entering a machine changes the view, never the number of terminals.
use super::*;

#[test]
fn connecting_machine_from_control_mode_preserves_work_mode_focus_and_never_spawns_terminals() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.);
    let original = rt.state.focused_id().unwrap();
    let original_page = rt.state.active_page_id();
    let before = rt.state.session(original).unwrap().input_version();
    let initial = rt.state.config.pages.len();

    rt.state.connect_machine("local");
    rt.frame(0.4);
    assert!(rt.state.overview_graph_open());
    assert!(rt.state.machine_home.is_none());
    assert_eq!(rt.state.active_page_id(), original_page);
    assert_eq!(rt.state.focused_id(), Some(original));
    type_text(&mut rt, "must-not-reach-pty");
    rt.frame(0.1);
    assert_eq!(rt.state.session(original).unwrap().input_version(), before);
    assert_eq!(rt.state.config.pages.len(), initial);
    assert_eq!(rt.state.sessions.len(), 1);

    // Clicking the local machine card does NOT open right-side control card or leave Control Mode.
    let (x, y) = rt.find("switch-item-0").unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.3);
    assert!(rt.state.overview_graph_open());
    assert!(rt.state.inspected_machine().is_none());
    assert!(rt.find("overview-machine-detail").is_none());

    // Leaving Control Mode via Escape returns cleanly to exact prior Work Mode focus.
    rt.key(Key::Escape.into());
    rt.frame(0.3);
    assert!(matches!(rt.state.panel, app::Panel::None));
    assert_eq!(rt.state.active_page_id(), original_page);
    assert_eq!(rt.state.focused_id(), Some(original));
    assert_eq!(rt.state.sessions.len(), 1);
}

#[test]
fn workspace_is_defined_before_its_first_terminal() {
    let mut rt = runtime(state_with_terminal());
    let before = rt.state.config.pages.len();
    let origin_page = rt.state.active_page_id();
    let origin_focus = rt.state.focused_id();

    rt.state.open_switcher();
    rt.frame(0.2);
    rt.state.create_workspace_on("local");
    rt.frame(0.3);
    assert!(rt.state.in_control_mode());
    assert!(matches!(
        rt.state.control_modal,
        Some(app::ControlModal::Page(_))
    ));
    assert!(!rt.state.save_page_form());
    rt.state.dismiss_panel();
    assert!(rt.state.overview_graph_open());
    assert!(rt.state.control_modal.is_none());
    assert_eq!(rt.state.config.pages.len(), before);
    assert_eq!(rt.state.sessions.len(), 1);

    rt.state.create_workspace_on("local");
    rt.state.form_field(0).text = "Build".into();
    rt.state.form_field(1).text = std::env::temp_dir().display().to_string();
    assert!(rt.state.save_page_form());
    assert!(rt.state.overview_graph_open());
    assert!(rt.state.control_modal.is_none());
    assert_eq!(
        rt.state.active_page_id(),
        origin_page,
        "saving a new workspace in Control Mode must not steal Work Mode focus"
    );
    assert_eq!(rt.state.focused_id(), origin_focus);
    assert_eq!(rt.state.sessions.len(), 1);
    let page = rt
        .state
        .config
        .pages
        .iter()
        .find(|p| p.name == "Build")
        .unwrap()
        .id
        .clone();
    assert_eq!(
        rt.state.config.page(&page).unwrap().cwd,
        std::env::temp_dir()
    );
    rt.frame(0.3);
    assert!(
        rt.find(&format!("overview-page-{page}")).is_some(),
        "empty workspace must stay visible on Control Mode overview graph"
    );
    assert!(
        rt.find(&format!("overview-empty-add-term-{page}"))
            .is_some(),
        "empty workspace must expose a dashed + New terminal guide node in Column 3"
    );
    press_button(&mut rt, &format!("overview-title-{page}"));
    rt.frame(0.4);
    assert!(matches!(rt.state.panel, app::Panel::None));
    assert_eq!(rt.state.active_page_id(), page);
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
    let old_focus = s.focused_id();
    for _ in 0..3 {
        s.connect_machine(&id);
        assert!(s.overview_graph_open());
        assert!(s.opened_machines.contains(&id));
        assert!(s.machine_home.is_none());
        assert_eq!(s.config.pages_of(&id).count(), 0);
        assert_eq!(s.active_page_id(), old);
        assert_eq!(s.focused_id(), old_focus);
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
        .connection_endpoint(state.config.machine(&id).unwrap())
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

        // Read-only latency on minimalist machine card is non-interactive text; clicking the card opens right-side control card.
        let lat_key = format!("overview-machine-latency-{id}");
        let lat_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(lat_key.as_str()))
            .expect("machine latency readout rendered");
        assert_ne!(lat_el.role, "button");
        assert!(!lat_el.focusable);

        press_button(&mut rt, &format!("overview-machine-card-{id}"));
        rt.frame(0.3);
        assert!(rt.state.connections_open());
        assert!(rt.find("overview-machine-detail").is_some());
        assert!(rt.find("detail-net-off").is_some());
        assert!(rt.find("detail-net-env").is_some());
        assert!(rt.find("detail-net-auto").is_some());
        assert!(rt.find("tools-disconnect").is_some());
        assert!(rt.find("latency-history").is_some());
        assert_eq!(rt.state.inspected_machine(), Some(id.as_str()));

        // 3-state network mode segmented control in right-side card switches Auto -> Env -> Off -> Auto in 1 click.
        press_button(&mut rt, "detail-net-env");
        rt.frame(0.2);
        let m = rt.state.config.machine(&id).unwrap();
        assert!(m.share_network && m.network_share_mode == config::NetworkShareMode::Env);
        press_button(&mut rt, "detail-net-off");
        rt.frame(0.2);
        assert!(!rt.state.config.machine(&id).unwrap().share_network);
        press_button(&mut rt, "detail-net-auto");
        rt.frame(0.2);
        let m = rt.state.config.machine(&id).unwrap();
        assert!(m.share_network && m.network_share_mode == config::NetworkShareMode::Auto);

        // Top-level 3-Tab Control Mode switches cleanly between Files, Settings, and Overview.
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

        press_button(&mut rt, "control-tab-settings");
        rt.frame(0.3);
        assert!(matches!(rt.state.panel, app::Panel::Settings(_)));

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
fn live_status_surfaces_in_overview_and_jumps_to_exact_tab() {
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
    assert_eq!(rt.state.notification_bell_count(), 1);
    rt.update(|s, _| s.open_attention_in_overview());
    rt.frame(0.2);
    assert!(rt.state.overview_graph_open());
    assert!(
        rt.find(&format!("overview-term-signal-{waiting}"))
            .is_some()
    );
    assert!(rt.state.jump_next_attention());
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(waiting));
    assert!(matches!(rt.state.panel, app::Panel::None));
    rt.update(|s, _| s.activate_terminal(origin));
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(origin));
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
    let before_page = first.active_page_id();
    first.create_workspace_on("local");
    first.form_field(0).text = "Build".into();
    first.form_field(1).text = dir.path().display().to_string();
    assert!(first.save_page_form());
    assert_eq!(
        first.active_page_id(),
        before_page,
        "creating a workspace in Control Mode preserves Work Mode active_page_id"
    );
    let id = first
        .config
        .pages
        .iter()
        .find(|p| p.name == "Build")
        .unwrap()
        .id
        .clone();
    first.close_panel();
    first.select_page(&id);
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
    let origin_page = rt.state.active_page_id();
    let before = rt.state.session(original).unwrap().input_version();
    rt.state.open_switcher();
    rt.frame(0.3);
    rt.state.create_workspace_on("local");
    rt.frame(0.4);
    rt.frame(0.7);
    assert_eq!(focused_key(&rt).as_deref(), Some("form-field-0"));
    type_text(&mut rt, "alpha");
    rt.key(Key::Enter.into());
    rt.frame(1.);
    assert!(rt.state.overview_graph_open());
    assert!(rt.state.control_modal.is_none());
    assert_eq!(rt.state.active_page_id(), origin_page);
    assert_eq!(rt.state.sessions.len(), 1);
    assert_eq!(rt.state.session(original).unwrap().input_version(), before);
    let alpha_id = rt
        .state
        .config
        .pages
        .iter()
        .find(|p| p.name == "alpha")
        .expect("alpha workspace saved")
        .id
        .clone();
    assert!(
        rt.find(&format!("overview-empty-add-term-{alpha_id}"))
            .is_some()
    );
}
