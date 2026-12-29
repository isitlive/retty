//! Entering a machine changes the view, never the number of terminals.
use super::*;

#[test]
fn home_is_not_a_terminal_and_only_explicit_creation_opens_one() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.);
    let original = rt.state.focused_id().unwrap();
    let before = rt.state.session(original).unwrap().input_version();
    let initial = rt.state.config.pages.len();
    press_button(&mut rt, "machine-open-local");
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
    rt.update(|s, _| s.connect_machine("local"));
    rt.frame(0.3);
    press_button(&mut rt, &format!("page-{page}"));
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
fn machine_utilities_have_disjoint_actions_even_on_a_narrow_sidebar() {
    let mut state = state_with_terminal();
    let original = state.focused_id();
    let mut remote = config::Machine::ssh("Lab with a very long server name", "lab.invalid");
    remote.remote_daemon = true;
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
    for (width, height) in [(1280., 630.), (620., 630.), (520., 360.)] {
        rt.set_viewport((width, height), 1.);
        rt.frame(0.3);
        rt.frame(0.3);
        let files = format!("files-{id}");
        let latency = format!("latency-{id}");
        let (f, _) = rt.presented(&files).unwrap();
        let (l, _) = rt.presented(&latency).unwrap();
        assert!(
            f[0] + f[2] <= l[0] && l[0] + l[2] <= ui::sidebar_width(width),
            "{width} {f:?} {l:?}"
        );
        assert!(rt.find(&format!("menu-machine-{id}")).is_none());
        press_button(&mut rt, &latency);
        rt.frame(0.4);
        assert!(rt.state.connections_open());
        assert!(rt.find("toggle-share").is_some() && rt.find("tools-disconnect").is_some());
        assert!(rt.find("latency-history").is_some());
        assert!(rt.find("remote-upload").is_none());
        assert_eq!(rt.state.tools_machine.as_deref(), Some(id.as_str()));
        let (popup, _) = rt.presented("drawer").unwrap();
        assert!(popup[0] >= ui::sidebar_width(width), "{width} {popup:?}");
        // Clicking the dimmed sidebar dismisses the centered modal cleanly without punch-through.
        press_button(&mut rt, &files);
        rt.frame(0.4);
        assert!(!rt.state.tools_open);
        // Clicking the machine files icon now opens the centered modal on that machine's browser.
        press_button(&mut rt, &files);
        rt.frame(0.4);
        assert!(rt.state.inbox_open());
        assert!(rt.find("remote-upload").is_some());
        assert!(rt.find("tools-machine").is_none());
        assert!(rt.find("toggle-share").is_none());
        assert_eq!(rt.state.inbox.browser.as_ref().unwrap().host, id);
        let (popup, _) = rt.presented("drawer").unwrap();
        assert!(popup[0] >= ui::sidebar_width(width), "{width} {popup:?}");
        // Switching inside the unified centered modal works seamlessly via its top tab bar.
        press_button(&mut rt, "drawer-tab-notifications");
        rt.frame(0.4);
        assert!(rt.state.notifications_open());
        press_button(&mut rt, "drawer-tab-connections");
        rt.frame(0.4);
        assert!(rt.state.connections_open());
        press_button(&mut rt, "close-panel");
        rt.frame(0.4);
        assert!(!rt.state.tools_open);
        press_button(&mut rt, &files);
        rt.frame(0.4);
        press_button(&mut rt, "close-panel");
        rt.frame(0.4);
        assert!(!rt.state.tools_open);
        secondary_click(&mut rt, &format!("machine-open-{id}"));
        rt.frame(0.4);
        assert!(rt.find(&format!("machine-settings-{id}")).is_some());
        assert!(rt.find(&format!("machine-tools-{id}")).is_none());
        rt.key(Key::Escape.into());
        rt.frame(0.4);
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
    press_button(&mut rt, "open-notifications");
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
    press_button(&mut rt, "machine-open-local");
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
