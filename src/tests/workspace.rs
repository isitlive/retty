use super::*;

#[cfg(unix)]
#[test]
fn split_is_a_group_that_returns_intact_after_switching_tabs() {
    let mut runtime = runtime(state_with_terminal());
    runtime.frame(0.0);
    let first = runtime.state.focused_id().unwrap();
    runtime.state.open_right();
    let right = runtime.state.focused_id().unwrap();
    assert_ne!(first, right);
    runtime.frame(0.1);
    assert!(runtime.find(app::SECONDARY_PANE).is_some());
    // Typing goes to the right pane once it has focus.
    type_text(&mut runtime, "echo RIGHT_$((3*3))");
    runtime.key(KeyEvent::from(Key::Enter));
    assert!(wait(&mut runtime, |state| {
        state
            .session(right)
            .is_some_and(|s| has_result_line(&s.contents(), "RIGHT_9"))
    }));
    // A new tab is independent. Returning to the group brings both shells back.
    runtime.state.add_terminal();
    let third = runtime.state.focused_id().unwrap();
    runtime.frame(0.2);
    assert_eq!(runtime.state.visible_ids(), &[third]);
    runtime.state.activate_terminal(first);
    assert_eq!(runtime.state.visible_ids(), &[first, right]);
    // Closing the right terminal collapses the split.
    runtime.state.close_terminal(right);
    assert_eq!(runtime.state.visible_ids(), &[first]);
    assert_eq!(runtime.state.active_view().tabs, vec![first, third]);
}

#[test]
fn work_pages_keep_their_own_terminals() {
    let mut state = state_with_terminal();
    let first_page = state.active_page_id();
    let first_terminal = state.focused_id();
    state.new_page("local");
    let second_page = state.active_page_id();
    assert_ne!(first_page, second_page);
    assert_eq!(state.terminal_count(&second_page), 1);
    assert_ne!(state.focused_id(), first_terminal);
    state.select_page(&first_page);
    assert_eq!(state.focused_id(), first_terminal);
    state.remove_page(&second_page);
    assert!(state.config.page(&second_page).is_none());
    assert_eq!(state.sessions.len(), 1);
}

#[test]
fn cell_width_is_measured_from_the_monospace_font() {
    let mut runtime = runtime(state_with_terminal());
    runtime.frame(0.0);
    runtime.frame(0.1);
    let width = runtime.state.cell_width;
    eprintln!("measured cell width: {width}");
    assert!((5.0..12.0).contains(&width), "cell width {width}");
    let (rows, cols) = runtime.state.grid[0];
    assert!(rows > 20 && cols > 80, "grid {rows}x{cols}");
    // The grid follows the measured advance: the columns fill the pane without overflowing.
    let available = runtime.presented(app::PRIMARY_PANE).unwrap().0[2];
    let used = f32::from(cols) * width;
    assert!(
        used <= available && used + width > available,
        "{cols} cols of {width} in {available}"
    );
    assert_eq!(
        runtime.state.focused_session().unwrap().size(),
        (rows, cols)
    );
}

#[test]
fn zoom_changes_font_and_grid() {
    let mut runtime = runtime(state_with_terminal());
    runtime.frame(0.0);
    runtime.frame(0.1);
    let (rows, cols) = runtime.state.grid[0];
    runtime.key(KeyEvent::from(Key::Command('=')));
    runtime.key(KeyEvent::from(Key::Command('=')));
    runtime.frame(0.2);
    runtime.frame(0.3);
    assert_eq!(runtime.state.font_size(), config::DEFAULT_FONT_SIZE + 2.0);
    let (zoomed_rows, zoomed_cols) = runtime.state.grid[0];
    assert!(
        zoomed_rows < rows && zoomed_cols < cols,
        "{rows}x{cols} -> {zoomed_rows}x{zoomed_cols}"
    );
    assert_eq!(
        runtime.state.focused_session().unwrap().size(),
        (zoomed_rows, zoomed_cols)
    );
    runtime.key(KeyEvent::from(Key::Command('0')));
    runtime.frame(0.4);
    assert_eq!(runtime.state.font_size(), config::DEFAULT_FONT_SIZE);
}

#[test]
fn pages_rename_in_inspector_and_tabs_drop_onto_the_right_pane() {
    let mut runtime = runtime(state_with_terminal());
    runtime.frame(0.0);
    runtime.state.new_page("local");
    runtime.frame(0.01);
    let page = runtime.state.active_page_id();
    runtime.update(|s, _| s.open_switcher());
    runtime.frame(0.2);
    press_button(&mut runtime, &format!("overview-title-{page}"));
    runtime.frame(0.2);
    assert_eq!(runtime.state.inspected_page(), Some(page.as_str()));
    assert_eq!(focused_key(&runtime).as_deref(), Some("form-field-0"));
    type_text(&mut runtime, "Build");
    runtime.key(KeyEvent::from(Key::Enter));
    runtime.frame(0.3);
    assert_eq!(runtime.state.config.page(&page).unwrap().name, "Build");
    runtime.update(|s, _| s.close_panel());
    runtime.frame(0.2);

    // Drag the second tab down onto the right half.
    runtime.state.add_terminal();
    let (first, second) = {
        let tabs = runtime.state.active_view().tabs;
        (tabs[0], tabs[1])
    };
    runtime.frame(0.4);
    let (tx, ty) = runtime.find(&format!("terminal-tab-{second}")).unwrap();
    runtime.pointer_down(tx, ty);
    runtime.pointer_move(tx + 300.0, ty + 100.0);
    runtime.pointer_move(1200.0, 400.0);
    runtime.frame(0.5);
    assert!(
        runtime.find("notice").is_some(),
        "drop hint shows while dragging"
    );
    runtime.pointer_up(1200.0, 400.0);
    runtime.frame(0.6);
    assert_eq!(runtime.state.visible_ids(), &[first, second]);
}

#[cfg(unix)]
#[test]
fn settings_focus_stays_in_the_form_then_returns_to_the_shell() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    press_button(&mut rt, "quick-switch");
    rt.frame(0.2);
    press_button(&mut rt, "control-tab-settings");
    rt.frame(0.4);
    press_button(&mut rt, "servers-tab");
    rt.frame(0.9);
    press_button(&mut rt, "add-machine");
    rt.frame(0.2);
    rt.frame(0.2);
    type_text(&mut rt, "build.example");
    rt.frame(0.2);
    assert_eq!(rt.state.form_field(1).text, "build.example");
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.4);
    assert!(
        matches!(&rt.state.panel,app::Panel::Settings(f) if f.tab==manage::SettingsTab::Servers)
    );
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.9);
    assert!(matches!(rt.state.panel, app::Panel::None));
    press_button(&mut rt, "quick-switch");
    rt.frame(0.2);
    press_button(&mut rt, "control-tab-settings");
    rt.frame(0.2);
    type_text(&mut rt, "16");
    rt.frame(0.2);
    assert_eq!(rt.state.form_field(0).text, "16");
    press_button(&mut rt, "setting-motion");
    rt.frame(0.2);
    press_button(&mut rt, "general-tab");
    rt.frame(0.8);
    assert!(rt.find("setting-clipboard").is_some());
    press_button(&mut rt, "close-panel");
    rt.frame(0.2);
    rt.frame(0.2);
    assert!(rt.state.config.reduce_motion);
    assert_eq!(rt.state.font_size(), 16.0);
    type_text(&mut rt, "echo FOCUS_$((10+6))");
    rt.key(KeyEvent::from(Key::Enter));
    assert!(
        wait(&mut rt, |s| has_result_line(&screen(s), "FOCUS_16")),
        "{}",
        screen(&rt.state)
    );
    assert!(!screen(&rt.state).contains("build.example"));
}

#[test]
fn narrow_settings_and_import_are_reachable_and_isolated() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    press_button(&mut rt, "quick-switch");
    rt.frame(0.3);
    press_button(&mut rt, "control-tab-settings");
    rt.frame(0.7);
    assert!(rt.find("general-tab").is_some());
    assert!(rt.find(app::PRIMARY_PANE).is_some());
    let n = rt.state.sessions.len();
    rt.key(KeyEvent {
        key: Key::Command('t'),
        mods: rune::Mods::CMD,
    });
    assert_eq!(
        rt.state.sessions.len(),
        n,
        "no hidden terminal shortcuts while editing"
    );
    rt.state.form_field(0).text = "33".into();
    assert!(!rt.state.save_settings());
    rt.state.form_field(0).text = "15".into();
    rt.set_viewport((520.0, 360.0), 1.0);
    rt.frame(1.7);
    rt.frame(2.5);
    let (x, y) = rt.find("close-panel").unwrap();
    assert!(x < 520.0 && y < 360.0, "finish clipped: {x},{y}");
    press_button(&mut rt, "close-panel");
    rt.frame(3.3);
    assert_eq!(rt.state.config.font_size, 15.0);
    assert!(rt.find(app::PRIMARY_PANE).is_some());
    let active = rt.state.focused_id();
    let mut form = import::ImportForm {
        input: rune::TextEdit::new("one\nuser@two:2222\none\n-o\n"),
        ..Default::default()
    };
    form.parse(&rt.state.config);
    assert_eq!(form.rows.len(), 2);
    form.rows[0].selected = false;
    rt.update(|s, _| {
        s.ensure_control_surface();
        s.control_modal = Some(app::ControlModal::Import(Box::new(form)));
    });
    rt.frame(4.1);
    rt.frame(5.1);
    press_button(&mut rt, "form-save");
    rt.frame(5.8);
    assert_eq!(rt.state.config.machines.len(), 2);
    let machine = &rt.state.config.machines[1];
    assert_eq!(machine.destination().as_deref(), Some("user@two"));
    assert_eq!(machine.port, Some(2222));
    assert_eq!(rt.state.config.pages_of(&machine.id).count(), 0);
    assert_eq!(rt.state.focused_id(), active);
    assert_eq!(rt.state.sessions.len(), 1, "import never logs in");
}

#[test]
fn divider_resizes_both_grids_and_stays_usable_at_extremes() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    rt.state.open_right();
    rt.frame(0.4);
    rt.frame(1.0);
    let cols = rt.state.grid[0].1;
    drag_divider(&mut rt, 130.0);
    rt.frame(1.5);
    rt.frame(2.0);
    let split = rt
        .state
        .active_group()
        .unwrap()
        .sizes
        .weight(split::Axis::Columns, 0)
        / 20;
    assert!((58..=63).contains(&split), "split={split}");
    assert!(rt.state.grid[0].1 > cols + 8, "{:?}", rt.state.grid);
    assert!(rt.state.grid[1].1 < cols - 8);
    drag_divider(&mut rt, -720.0);
    rt.frame(2.5);
    assert_eq!(
        rt.state
            .active_group()
            .unwrap()
            .sizes
            .weight(split::Axis::Columns, 0),
        600
    );
    rt.frame(3.0);
    press_button(&mut rt, "divider");
    press_button(&mut rt, "divider");
    rt.frame(3.5);
    rt.frame(4.0);
    assert_eq!(
        rt.state.active_group().unwrap().sizes,
        split::Sizes::default()
    );
    assert!(rt.state.grid[0].1.abs_diff(rt.state.grid[1].1) <= 1);
}

#[test]
fn narrow_split_keeps_keyboard_focus_and_restores_hidden_tab() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    rt.state.open_right();
    let right = rt.state.focused_id().unwrap();
    rt.frame(0.5);
    rt.set_viewport((400.0, 500.0), 1.0);
    rt.frame(1.0);
    rt.frame(1.6);
    assert_eq!(rt.state.visible_ids(), &[right]);
    rt.state.focus_slot(0);
    assert_eq!(rt.state.focused_id(), Some(right));
    rt.state.add_terminal();
    rt.state.activate_index(0);
    assert_eq!(rt.state.focused_id(), Some(right));
    rt.set_viewport((1300.0, 700.0), 1.0);
    rt.frame(2.5);
    rt.frame(3.1);
    assert_eq!(rt.state.visible_ids().get(1), Some(&right));
}

#[test]
fn import_filter_selects_only_matches_across_pages_without_connecting() {
    let mut rt = runtime(state_with_terminal());
    let original = rt.state.focused_id();
    let n = import::PAGE_SIZE + 3;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config"),
        (0..n)
            .map(|i| format!("Host build-{i}\n"))
            .collect::<String>()
            + "Host GPU-1 GPU-2\n",
    )
    .unwrap();
    let mut form = import::ImportForm::default();
    form.load(dir.path().into(), rt.state.wake.clone());
    rt.state.ensure_control_surface();
    rt.state.control_modal = Some(app::ControlModal::Import(Box::new(form)));
    assert!(wait(
        &mut rt,
        |s| matches!(&s.control_modal, Some(app::ControlModal::Import(f)) if f.rows.len() == n+2)
    ));
    rt.frame(0.5);
    rt.frame(0.5);
    assert!(rt.find("import-more").is_some());
    rt.key(KeyEvent {
        key: Key::Command('f'),
        mods: rune::Mods::CMD,
    });
    rt.frame(0.5);
    type_text(&mut rt, "gpu");
    rt.frame(0.5);
    rt.frame(0.5);
    assert!(rt.find("import-more").is_none());
    assert!(rt.find("import-host-0").is_none());
    assert!(rt.find(&format!("import-host-{n}")).is_some());
    press_button(&mut rt, "import-all");
    rt.frame(0.5);
    press_button(&mut rt, "form-save");
    rt.frame(0.5);
    assert_eq!(rt.state.focused_id(), original);
    assert_eq!(rt.state.sessions.len(), 1);
    assert_eq!(rt.state.config.machines.len(), 3);
    assert_eq!(rt.state.config.machines[1].name, "GPU-1");
    assert_eq!(rt.state.config.machines[2].name, "GPU-2");
}

#[test]
fn a_single_tab_stays_compact_and_new_tabs_scroll_into_view() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    rt.frame(0.5);
    let id = rt.state.focused_id().unwrap();
    let (rect, _) = rt.presented(&format!("terminal-tab-{id}")).unwrap();
    assert!(rect[2] <= 262.0, "lone tab stretched to {rect:?}");
    rt.set_viewport((620.0, 400.0), 1.0);
    for _ in 0..8 {
        rt.state.add_terminal();
        rt.frame(0.2);
    }
    rt.frame(0.5);
    rt.frame(0.5);
    let last = rt.state.focused_id().unwrap();
    let (center, _) = rt.find(&format!("terminal-tab-{last}")).unwrap();
    let (close, _) = rt.find(&format!("close-tab-{last}")).unwrap();
    let (plus, _) = rt.find("add-terminal").unwrap();
    assert!(
        0.0 < center && center < close && close < plus && plus < 620.0,
        "newest tab {center} close {close} plus {plus}"
    );
}

#[cfg(unix)]
#[test]
fn late_osc_title_growth_on_earlier_tab_keeps_focused_tab_in_view() {
    let mut rt = runtime(state_with_terminal());
    rt.set_viewport((620.0, 400.0), 1.0);
    rt.frame(0.0);
    rt.frame(0.5);
    let first = rt.state.focused_id().unwrap();
    for _ in 0..8 {
        rt.state.add_terminal();
        rt.frame(0.2);
    }
    rt.frame(0.5);
    let last = rt.state.focused_id().unwrap();
    // Simulate an earlier tab emitting a long OSC 0 title after the newest tab
    // has already been scrolled into view.
    let session = rt
        .state
        .sessions
        .iter_mut()
        .find(|s| s.id == first)
        .unwrap();
    session.send(b"printf '\\033]0;very-long-program-title-that-widens-first-tab\\007'\r");
    assert!(
        wait(&mut rt, |s| {
            s.session(first)
                .and_then(|s| s.program_title())
                .is_some_and(|t| t.contains("very-long-program-title"))
        }),
        "earlier tab never received OSC 0 title"
    );
    rt.frame(0.5);
    let (center, _) = rt.find(&format!("terminal-tab-{last}")).unwrap();
    let (close, _) = rt.find(&format!("close-tab-{last}")).unwrap();
    let (plus, _) = rt.find("add-terminal").unwrap();
    assert!(
        0.0 < center && center < close && close < plus && plus < 620.0,
        "focused tab pushed out of strip: center {center} close {close} plus {plus}"
    );
}

#[test]
fn disconnected_hosts_stay_hidden_and_connect_from_settings() {
    let mut config = local_config();
    let mut local = config.pages[0].clone();
    local.name = "Build reports".into();
    local.id = "reports".into();
    config.pages.push(local);
    let mut machine = config::Machine::ssh("Studio GPU", "studio.invalid");
    machine.user = Some("research".into());
    let machine_id = machine.id.clone();
    let remote = config::WorkPage::new("Model training", &machine);
    let machine_key = format!("machine-{machine_id}");
    let page_key = format!("page-{}", remote.id);
    let remote_page_key = format!("overview-page-{}", remote.id);
    config.upsert_machine(machine);
    config.pages.push(remote);
    let mut state = AppState::with_config(config);
    state.add_terminal();
    let first = state.focused_id().unwrap();
    let mut rt = runtime(state);
    rt.frame(0.);
    rt.frame(0.5);
    assert!(rt.find(&machine_key).is_none());
    assert!(rt.find("toggle-inactive").is_none());
    assert!(rt.find(&page_key).is_none());
    press_button(&mut rt, "quick-switch");
    rt.frame(0.6);
    assert!(rt.find("overview-connect-machine").is_some());
    assert!(rt.find(&format!("overview-machine-{machine_id}")).is_none());
    assert!(rt.find(&remote_page_key).is_none());
    press_button(&mut rt, "overview-connect-machine");
    rt.frame(0.8);
    assert!(rt.find("switch-item-0").is_some());
    assert!(rt.find("add-machine").is_none());
    assert!(rt.find("import-machines").is_none());
    assert_eq!(rt.state.sessions.len(), 1);
    press_button(&mut rt, "manage-servers");
    rt.frame(0.95);
    assert!(rt.find("add-machine").is_some());
    assert!(rt.find("import-machines").is_some());
    assert!(rt.find(&format!("server-settings-{machine_id}")).is_some());
    assert!(
        rt.find(&format!("connect-server-{machine_id}")).is_none(),
        "Settings -> Servers is a pure server archive with no duplicate runtime connect button"
    );
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.);
    rt.frame(1.3);
    assert!(rt.find(&machine_key).is_none());

    press_button(&mut rt, "quick-switch");
    rt.frame(1.4);
    rt.frame(2.);
    assert!(rt.find("quick-query").is_none());
    assert!(rt.find(&format!("overview-machine-{machine_id}")).is_none());
    assert!(rt.find(&remote_page_key).is_none());
    type_text(&mut rt, "gpu model research@studio.invalid");
    rt.frame(2.4);
    rt.key(Key::Escape.into());
    rt.frame(2.8);
    assert_eq!(rt.state.sessions.len(), 1);
    assert_eq!(rt.state.focused_id(), Some(first));
    assert!(!screen(&rt.state).contains("gpu model research@studio.invalid"));

    rt.update(|s, _| s.open_connection_picker());
    rt.frame(3.);
    type_text(&mut rt, "gpu");
    rt.frame(3.4);
    assert!(rt.find("switch-item-0").is_some());
    assert!(rt.find("switch-item-1").is_some()); // Direct SSH omnibox action for "gpu"
    rt.key(Key::Escape.into());
    rt.frame(3.8);
    assert_eq!(rt.state.sessions.len(), 1);
    assert!(!screen(&rt.state).contains("gpu"));
}

#[test]
fn overview_tree_shows_local_and_connected_machines_with_network_controls_and_no_forward_url_clutter()
 {
    use crate::network_state::{
        CachedTerminalNet, TerminalNetCapability, TerminalNetDriver, TerminalNetHealth,
        TerminalNetRequested, TerminalNetworkInfo,
    };
    use crate::terminal::{SessionStatus, TerminalSession};

    let mut cfg = local_config();
    let offline = config::Machine::ssh("OfflineGPU", "ops@offline.example.invalid");
    let offline_id = offline.id.clone();
    let offline_page = config::WorkPage::new("IdlePage", &offline);
    cfg.upsert_machine(offline);
    cfg.pages.push(offline_page);

    let mut prod = config::Machine::ssh("Prod", "ops@prod.example.invalid");
    prod.proxy_jump = Some("bastion.example.invalid".into());
    let prod_id = prod.id.clone();
    let prod_page = config::WorkPage::new("Service", &prod);
    let prod_page_id = prod_page.id.clone();
    cfg.upsert_machine(prod);
    cfg.pages.push(prod_page);

    let mut state = AppState::with_config(cfg);
    let sid = state.next_id;
    state.next_id += 1;
    let mut term = TerminalSession::pending(
        sid,
        prod_page_id.clone(),
        std::path::PathBuf::from("/srv/app"),
        "ops@prod.example.invalid".into(),
        None,
    );
    term.disconnect(SessionStatus::Connecting("connecting".into()));
    state.sessions.push(term);
    state
        .pages
        .entry(prod_page_id.clone())
        .or_default()
        .tabs
        .push(sid);
    state.net_ui.session_meta.insert(
        sid,
        CachedTerminalNet {
            info: TerminalNetworkInfo {
                requested: TerminalNetRequested::EnvOnly,
                actual_driver: TerminalNetDriver::Env,
                health: TerminalNetHealth::Working,
                capability: TerminalNetCapability::DualStack,
                reason: None,
                upstream_port: Some(18432),
                upstream_generation: 1,
            },
        },
    );

    state.net_ui.forward_remote = rune::TextEdit::new("127.0.0.1:8080");
    state.net_ui.forward_local = rune::TextEdit::new("");
    assert!(state.submit_manual_forward(&prod_id));
    let fwd_id = state.forwards.list()[0].id;
    let local_port = state.forwards.list()[0].local_port;
    let expected_url = format!("http://127.0.0.1:{local_port}/");

    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.state.open_switcher();
    rt.frame(0.2);

    // Local machine (even with 0 terminals) and active remote machine appear on the graph;
    // offline remote stays collapsed in the offline shelf until connected.
    assert!(rt.find("overview-machine-local").is_some());
    assert!(rt.find(&format!("overview-machine-{offline_id}")).is_none());
    assert!(rt.find("saved-machines-toggle").is_some());
    assert!(rt.find(&format!("overview-machine-{prod_id}")).is_some());
    assert!(rt.find(&format!("overview-page-{prod_page_id}")).is_some());
    assert!(rt.find(&format!("overview-terminal-{sid}")).is_some());
    assert!(rt.find("overview-status-strip").is_none());
    assert!(rt.find("overview-footer").is_none());
    assert!(rt.find("control-tab-notifications").is_none());
    // Remote machine card is minimalist read-only; clicking opens right-side control card with network toggle + session summary.
    assert!(rt.find(&format!("overview-net-{prod_id}-off")).is_none());
    rt.update(|s, _| s.inspect_machine_in_overview(&prod_id));
    rt.frame(0.2);
    #[cfg(unix)]
    {
        assert!(rt.find("detail-net-share").is_some());
        assert!(rt.find("tools-remote-hosting").is_some());
    }
    rt.update(|s, _| s.clear_inspected_machine());
    rt.frame(0.2);
    assert!(rt.find(&format!("overview-forward-{fwd_id}")).is_none());
    let overlay_rect = rt.presented("overlay").unwrap().0;
    let dialog_rect = rt.presented("dialog").unwrap().0;
    assert!(
        (dialog_rect[0] - overlay_rect[0]).abs() < 1.0
            && (dialog_rect[2] - overlay_rect[2]).abs() < 1.0
            && (dialog_rect[3] - overlay_rect[3]).abs() < 1.0,
        "overview overlay must cover the full window: overlay={overlay_rect:?} dialog={dialog_rect:?}"
    );

    let elements = rt.elements();
    let overview_root = elements
        .iter()
        .position(|e| e.key.as_deref() == Some("quick-switcher"))
        .unwrap();
    let mut in_overview = vec![false; elements.len()];
    in_overview[overview_root] = true;
    for idx in 0..elements.len() {
        let mut cur = elements[idx].parent;
        while let Some(p) = cur {
            if in_overview[p] {
                in_overview[idx] = true;
                break;
            }
            cur = elements[p].parent;
        }
    }
    let texts: Vec<&str> = elements
        .iter()
        .enumerate()
        .filter(|(idx, e)| in_overview[*idx] && !e.exiting)
        .filter_map(|(_, e)| e.text.as_deref())
        .collect();
    let msgs = rt.state.appearance().language.messages();
    let jump_label = tr!(@get msgs, "servers.routeKindJump");
    let connecting_label = tr!(@get msgs, "switch.treeConnecting");
    let signal_key = format!("overview-term-signal-{sid}");
    let signal_el = elements
        .iter()
        .enumerate()
        .find(|(idx, e)| in_overview[*idx] && !e.exiting && e.key.as_deref() == Some(&signal_key))
        .map(|(_, e)| e)
        .expect("terminal status icon must render inside overview");
    assert_eq!(
        signal_el.label.as_deref(),
        Some(connecting_label),
        "terminal status icon should carry the Connecting accessibility label"
    );
    assert!(
        !texts.contains(&expected_url.as_str()),
        "shared forward URL must not clutter overview: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("127.0.0.1:8080")),
        "forward target must not clutter overview: {texts:?}"
    );
    assert!(
        !texts.contains(&jump_label),
        "route badge must not clutter overview: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("18432")),
        "terminal upstream port must not clutter overview: {texts:?}"
    );
    rt.state.forwards.shutdown();
}

#[test]
fn settings_servers_topology_shows_configured_servers_route_counts_and_relay_structure() {
    use crate::config::{Machine, RelayRoute, Route, RoutePolicy};

    let mut cfg = local_config();
    let mut multi = Machine::ssh("Cluster", "10.0.0.10");
    multi.route_policy = RoutePolicy::Priority;
    let mut jump_route = Route::new("公网跳板", "203.0.113.9");
    jump_route.proxy_jump = Some("bastion.example.invalid".into());
    multi.routes.push(jump_route);
    let multi_id = multi.id.clone();
    let multi_routes = multi.all_routes();

    let jump_host = Machine::ssh("Bastion", "bastion.example.invalid");
    let jump_id = jump_host.id.clone();

    let mut relay_target = Machine::ssh("Intranet", "192.168.10.20");
    relay_target.unified_routes = true;
    relay_target.routes.push(Route {
        id: "r-relay".into(),
        label: "中继通道".into(),
        host: "192.168.10.20".into(),
        user: None,
        port: None,
        identity_file: None,
        proxy_jump: None,
        relay: Some(RelayRoute {
            jump_machine_id: Some(jump_id.clone()),
            server: "bastion.example.invalid:7443".into(),
            node: "node-a".into(),
            token: "tok-123".into(),
        }),
    });
    let relay_id = relay_target.id.clone();

    cfg.upsert_machine(multi);
    cfg.upsert_machine(jump_host);
    cfg.upsert_machine(relay_target);

    let mut state = AppState::with_config(cfg);
    state.add_terminal();
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.state.open_servers_settings();
    rt.frame(0.2);

    assert!(rt.find("servers-topology-diagram").is_none());
    press_button(&mut rt, "servers-topology");
    rt.frame(0.33);
    assert!(rt.find("servers-topology-diagram").is_some());
    assert!(rt.find("servers-topology-metrics").is_none());

    assert!(rt.find("servers-topology-canvas").is_some());
    let local_rect = rt.presented("topo-node-local").unwrap().0;
    let jump_rect = rt.presented(&format!("topo-node-{jump_id}")).unwrap().0;
    let relay_rect = rt.presented(&format!("topo-node-{relay_id}")).unwrap().0;
    let multi_rect = rt.presented(&format!("topo-node-{multi_id}")).unwrap().0;
    assert!(
        local_rect[0] + local_rect[2] < jump_rect[0] && jump_rect[0] + jump_rect[2] < relay_rect[0],
        "expected non-overlapping relay hop ordering: local={local_rect:?} jump={jump_rect:?} relay={relay_rect:?}"
    );
    let local_cy = local_rect[1] + local_rect[3] * 0.5;
    let children_mid = (multi_rect[1].min(jump_rect[1])
        + (multi_rect[1] + multi_rect[3]).max(jump_rect[1] + jump_rect[3]))
        * 0.5;
    assert!(
        (local_cy - children_mid).abs() < 1.0,
        "expected local node vertically centered against roots: local_cy={local_cy} children_mid={children_mid}"
    );

    // The graph is an optional view. Selecting a node opens its channels, without connecting.
    press_button(&mut rt, &format!("topo-node-{multi_id}"));
    rt.frame(0.3);
    assert!(
        rt.find(&format!("server-routes-count-{multi_id}"))
            .is_some()
    );
    for route in &multi_routes {
        assert!(
            rt.find(&format!("server-route-{multi_id}-{}", route.id))
                .is_some()
        );
    }
    press_button(&mut rt, &format!("server-settings-{relay_id}"));
    rt.frame(0.35);
    assert!(
        rt.state
            .panel
            .machine_form()
            .unwrap()
            .routes
            .iter()
            .any(|r| r.id == "r-relay" && r.is_relay)
    );
    assert!(rt.find("route-row-0").is_some());
    press_button(&mut rt, &format!("server-settings-{multi_id}"));
    rt.frame(0.3);
    press_button(&mut rt, "server-advanced");
    rt.frame(0.35);
    press_button(&mut rt, "route-policy-fastest");
    rt.frame(0.3);
    rt.update(|_, tx| tx.scroll_into_view("server-save"));
    rt.frame(0.5);
    press_button(&mut rt, "server-save");
    rt.frame(0.45);
    assert_eq!(
        rt.state.config.machine(&multi_id).unwrap().route_policy,
        RoutePolicy::Fastest
    );
}

#[cfg(unix)]
#[test]
fn program_reports_surface_only_on_their_own_tab_page_or_collapsed_machine() {
    let mut rt = runtime(state_with_terminal());
    rt.state.new_page("local");
    let page = rt.state.active_page_id();
    let id = rt.state.focused_id().unwrap();
    rt.state.add_terminal();
    rt.frame(0.);
    rt.state
        .session(id)
        .unwrap()
        .send("printf '\\033]7501;state=blocked:kind=question\\007'\r");
    assert!(wait(&mut rt, |s| s
        .session(id)
        .unwrap()
        .program_signal()
        .is_some()));
    rt.frame(1.);
    assert!(rt.find(&format!("tab-signal-{id}")).is_some());
    assert!(rt.find("notice").is_none());
    rt.key(Key::Command('k').into());
    rt.frame(0.25);
    rt.frame(0.4);
    assert!(rt.find(&format!("overview-signal-{page}")).is_some());
    rt.state
        .session(id)
        .unwrap()
        .send("printf '\\033]7501;state=clear\\007'\r");
    assert!(wait(&mut rt, |s| s
        .session(id)
        .unwrap()
        .program_signal()
        .is_none()));
    rt.frame(3.4);
    assert!(rt.find("notice").is_none());
}

#[test]
fn overview_delete_confirms_the_chosen_page_without_switching_to_it() {
    let mut state = state_with_terminal();
    state.new_page("local");
    let target = state.active_page_id();
    let target_tab = state.focused_id().unwrap();
    state.new_page("local");
    let active = state.active_page_id();
    let active_tab = state.focused_id().unwrap();
    let mut rt = runtime(state);
    rt.frame(0.);
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.4);
    for cancel in [true, false] {
        press_button(&mut rt, &format!("overview-title-{target}"));
        rt.frame(0.4);
        assert_eq!(rt.state.inspected_page(), Some(target.as_str()));
        press_button(&mut rt, "form-delete");
        rt.frame(0.4);
        rt.frame(0.4);
        assert!(rt.find("remove-prompt").is_some());
        assert_eq!(focused_key(&rt).as_deref(), Some("confirm-cancel"));
        assert_eq!(rt.state.active_page_id(), active);
        assert!(rt.state.session(target_tab).is_some());
        if cancel {
            rt.key(Key::Escape.into());
        } else {
            press_button(&mut rt, "confirm-remove");
        }
        rt.frame(0.4);
        assert!(rt.state.overview_graph_open());
        assert_eq!(rt.state.config.page(&target).is_some(), cancel);
        assert_eq!(rt.state.session(target_tab).is_some(), cancel);
        assert_eq!(rt.state.active_page_id(), active);
        assert_eq!(rt.state.focused_id(), Some(active_tab));
    }
}

#[test]
fn removal_prompt_keeps_the_draft_and_requires_a_separate_action() {
    let mut state = state_with_terminal();
    let local = state.config.active_page().machine_id.clone();
    state.new_page(&local);
    let page = state.active_page_id();
    state.open_page_settings(&page);
    state.form_field(0).text = "unsaved".into();
    let mut rt = runtime(state);
    rt.set_viewport((520., 360.), 1.);
    rt.frame(0.);
    rt.frame(0.4);
    rt.update(|state, _| {
        let field = state.form_field(0);
        field.anchor = 2;
        field.focus = 7;
    });
    rt.frame(0.5);
    press_button(&mut rt, "form-delete");
    rt.frame(0.6);
    rt.frame(0.9);
    assert!(rt.find("remove-prompt").is_some());
    // Dual-plane isolation keeps the underlying form mounted & inert behind the confirmation prompt.
    assert!(
        rt.elements()
            .iter()
            .find(|e| e.key.as_deref() == Some("form-delete") && !e.exiting)
            .is_none_or(|e| e.inert),
        "form-delete must be inert behind remove-prompt"
    );
    assert!(rt.find("confirm-remove").is_some());
    assert_eq!(focused_key(&rt).as_deref(), Some("confirm-cancel"));
    rt.key(Key::Enter.into());
    rt.key(KeyEvent {
        key: Key::Command('s'),
        mods: rune::Mods::CMD,
    });
    rt.frame(1.0);
    assert!(rt.state.confirm_delete.is_some());
    assert_ne!(rt.state.config.page(&page).unwrap().name, "unsaved");
    rt.key(Key::Escape.into());
    rt.frame(1.1);
    rt.frame(1.4);
    assert!(rt.state.confirm_delete.is_none());
    assert_eq!(rt.state.form_field(0).text, "unsaved");
    assert_eq!(rt.state.form_field(0).anchor, 2);
    assert_eq!(rt.state.form_field(0).focus, 7);
    assert_eq!(focused_key(&rt).as_deref(), Some("form-field-0"));
    press_button(&mut rt, "form-delete");
    rt.frame(1.6);
    rt.frame(1.9);
    rt.key(Key::Tab.into());
    rt.frame(2.0);
    assert_eq!(focused_key(&rt).as_deref(), Some("confirm-remove"));
    rt.key(Key::Enter.into());
    rt.frame(2.1);
    assert!(rt.state.config.page(&page).is_none());
    assert!(
        rt.state.overview_graph_open() && rt.state.control_modal.is_none(),
        "confirming page deletion stays inside Control Mode Overview"
    );
}

#[test]
fn removal_prompt_stays_bounded_in_light_dark_and_narrow_windows() {
    for accent in [
        crate::appearance::Accent::Violet,
        crate::appearance::Accent::Teal,
    ] {
        let mut state = state_with_terminal();
        state.config.appearance.accent = accent;
        let local = state.config.active_page().machine_id.clone();
        state.new_page(&local);
        let page = state.active_page_id();
        state.open_page_settings(&page);
        let mut rt = runtime(state);
        rt.set_viewport((520., 360.), 1.);
        rt.frame(0.);
        rt.frame(0.4);
        press_button(&mut rt, "form-delete");
        rt.frame(0.8);
        rt.frame(1.1);
        let (rect, _) = rt.presented("remove-prompt").unwrap();
        assert!(rect[0] >= 0. && rect[1] >= 0., "{accent:?}: {rect:?}");
        assert!(rect[0] + rect[2] <= 520. && rect[1] + rect[3] <= 360.);
        assert_eq!(focused_key(&rt).as_deref(), Some("confirm-cancel"));
        assert!(rt.find("confirm-remove").is_some());
        rt.key(Key::Escape.into());
        rt.frame(1.5);
        assert!(rt.state.config.page(&page).is_some());
    }
}

#[cfg(unix)]
#[test]
fn latency_preview_follows_the_draft_and_picker_without_starting_a_shell() {
    use crate::latency::{Endpoint, Reading};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.);
    assert!(rt.find("status-bar").is_none());
    assert!(rt.find("tools-latency").is_none());
    rt.state.open_machine_form(None);
    rt.state.form_field(1).text = format!("ssh -p {port} demo@127.0.0.1");
    let key = Endpoint::Ssh("demo@127.0.0.1".into(), Some(port));
    assert!(wait(&mut rt, |s| matches!(
        s.probes.get(&key),
        Some(Reading::Timed(_))
    )));
    assert!(rt.find("machine-latency").is_some());
    rt.update(|s, _| s.form_field(3).text = "0".into());
    rt.frame(2.);
    assert!(rt.find("machine-latency").is_none());
    rt.state.form_field(3).text.clear();
    assert!(rt.state.save_machine_form());
    rt.update(|s, _| s.open_connection_picker());
    rt.frame(2.1);
    rt.frame(2.6);
    assert!(rt.find("switch-latency-0").is_some());
    assert_eq!(rt.state.sessions.len(), 1);
    assert!(rt.state.focused_session().is_some_and(|s| !s.is_remote()));
}

#[test]
fn update_badge_opens_behavior_settings_and_persists_auto_check_toggle() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.);
    assert!(rt.find("update-available").is_none());

    rt.state.updater.status = crate::update::Status::Available(crate::update::AvailableUpdate {
        version: crate::update::Version::parse("0.2.0").unwrap(),
        tag: "v0.2.0".into(),
        html_url: "https://github.com/isitlive/retty/releases/tag/v0.2.0".into(),
        notes: "Auto-update support".into(),
        asset: Some(crate::update::ReleaseAsset {
            name: "retty-linux-x86_64.tar.gz".into(),
            download_url:
                "https://github.com/isitlive/retty/releases/download/v0.2.0/retty-linux-x86_64.tar.gz"
                    .into(),
            checksum_url:
                "https://github.com/isitlive/retty/releases/download/v0.2.0/retty-linux-x86_64.tar.gz.sha256"
                    .into(),
            size: 1024,
        }),
        install_mode: crate::update::InstallMode::UnixPortable {
            dir: std::path::PathBuf::from("/tmp/retty"),
        },
    });
    rt.frame(0.5);
    assert!(rt.find("update-available").is_some());

    press_button(&mut rt, "update-available");
    rt.frame(1.0);
    assert!(matches!(
        &rt.state.panel,
        app::Panel::Settings(form) if form.tab == crate::manage::SettingsTab::General
    ));
    assert!(rt.find("update-card").is_some());
    assert!(rt.find("update-install").is_some());
    assert!(rt.find("update-release-page").is_some());
    assert!(rt.state.config.auto_check_updates);

    rt.update(|_, tx| tx.scroll_into_view("setting-updates"));
    rt.frame(1.2);
    press_button(&mut rt, "setting-updates");
    rt.frame(1.4);
    assert!(rt.state.save_settings());
    assert!(!rt.state.config.auto_check_updates);
}

#[test]
fn multi_route_editor_and_tools_drawer_manage_routes_and_policy() {
    use crate::config::{Machine, RoutePolicy, WorkPage};
    use crate::manage::RouteField;

    let mut cfg = local_config();
    let mut machine = Machine::ssh("GPU", "10.0.0.10");
    machine.user = Some("dev".into());
    let host_id = machine.id.clone();
    let page = WorkPage::new("训练", &machine);
    #[cfg(unix)]
    let page_id = page.id.clone();
    cfg.upsert_machine(machine);
    cfg.pages.push(page);

    let mut state = AppState::with_config(cfg);
    state.add_terminal();
    // Simulate a dormant remote tab on this machine: organizing equal channels
    // must NOT be blocked by form.inUse on hosted daemon machines.
    #[cfg(unix)]
    {
        let mut remote_tab = terminal::TerminalSession::pending(
            state.next_id,
            page_id.clone(),
            std::path::PathBuf::from("~"),
            "dev@10.0.0.10".into(),
            None,
        );
        remote_tab.hosted_remote = true;
        remote_tab.disconnect(terminal::SessionStatus::Dormant);
        state.sessions.push(remote_tab);
        state.next_id += 1;
    }

    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.state.open_machine_form(Some(&host_id));
    rt.frame(0.2);
    assert!(rt.find("machine-routes").is_some());
    assert!(rt.find("add-route").is_some());
    // Original first channel is already in the equal channel list and cannot be removed alone.
    assert!(rt.find("route-row-0").is_some());
    assert!(rt.find("route-remove-0").is_none());

    // Name the original first channel ("内网") and add two peer channels ("Tailscale", "公网" with ProxyJump).
    rt.state.route_field(0, RouteField::Label).text = "内网".into();
    press_button(&mut rt, "add-route");
    rt.frame(0.3);
    press_button(&mut rt, "add-route");
    rt.frame(0.4);
    assert!(rt.find("route-policy-fastest").is_some());
    assert!(rt.find("route-down-0").is_some());
    assert!(rt.find("route-remove-0").is_some());
    press_button(&mut rt, "route-policy-fastest");
    rt.frame(0.45);

    rt.state.route_field(1, RouteField::Label).text = "Tailscale".into();
    rt.state.route_field(1, RouteField::HostOrServer).text = "100.88.1.5".into();
    rt.state.route_field(1, RouteField::PortOrNode).text = "2222".into();
    rt.state.route_field(2, RouteField::Label).text = "公网跳板".into();
    rt.state.route_field(2, RouteField::HostOrServer).text = "ops@203.0.113.9".into();
    rt.state.route_field(2, RouteField::JumpOrToken).text = "bastion.example.com".into();

    // Move channel 2 ("公网跳板") all the way above channel 0 ("内网"): no primary hierarchy!
    let (px, py) = rt.find("panel").unwrap();
    rt.wheel_event(rune::WheelEvent::new(0.0, -240.0).at(px, py));
    rt.frame(0.48);
    assert!(rt.find("route-up-2").is_some());
    press_button(&mut rt, "route-up-2");
    rt.frame(0.5);
    rt.wheel_event(rune::WheelEvent::new(0.0, 240.0).at(px, py));
    rt.frame(0.52);
    press_button(&mut rt, "route-up-1");
    rt.frame(0.6);
    assert!(rt.state.save_machine_form());

    let saved = rt.state.config.machine(&host_id).unwrap().clone();
    assert!(saved.unified_routes);
    assert_eq!(saved.route_policy, RoutePolicy::Fastest);
    assert_eq!(saved.routes.len(), 3);
    assert_eq!(saved.routes[0].label, "公网跳板");
    assert_eq!(saved.routes[0].host, "203.0.113.9");
    assert_eq!(saved.routes[0].user.as_deref(), Some("ops"));
    assert_eq!(
        saved.routes[0].proxy_jump.as_deref(),
        Some("bastion.example.com")
    );
    assert_eq!(saved.routes[1].label, "内网");
    assert_eq!(saved.routes[1].host, "10.0.0.10");
    assert_eq!(saved.routes[2].label, "Tailscale");
    assert_eq!(saved.routes[2].host, "100.88.1.5");
    assert_eq!(saved.routes[2].port, Some(2222));

    // Reopening the machine form surfaces the per-channel user@host and proxy_jump cleanly.
    rt.state.open_machine_form(Some(&host_id));
    rt.frame(0.7);
    assert_eq!(rt.state.route_field(0, RouteField::Label).text, "公网跳板");
    assert_eq!(
        rt.state.route_field(0, RouteField::HostOrServer).text,
        "ops@203.0.113.9"
    );
    assert_eq!(
        rt.state.route_field(0, RouteField::JumpOrToken).text,
        "bastion.example.com"
    );
    rt.state.dismiss_panel();
    rt.frame(0.8);

    // Open the docked details panel for this multi-channel machine and toggle route policy live.
    rt.update(|s, _| {
        s.inspect_machine_in_overview(&host_id);
    });
    rt.frame(1.0);
    rt.frame(1.2);
    assert!(rt.find("tools-routes").is_some());
    for route in &saved.routes {
        assert!(rt.find(&format!("tools-route-{}", route.id)).is_some());
    }
    assert!(rt.find("tools-route-policy").is_some());

    press_button(&mut rt, "tools-route-policy");
    rt.frame(1.4);
    assert_eq!(
        rt.state.config.machine(&host_id).unwrap().route_policy,
        RoutePolicy::Priority
    );
}

#[test]
fn relay_route_editor_copies_agent_command_and_probes_live_relay_rtt() {
    use crate::config::{Machine, WorkPage};
    use crate::latency::{Endpoint, Reading};
    use crate::manage::RouteField;
    use retty_net::relay::{AgentConfig, RelayAgent, RelayServer, generate_token};

    let token = generate_token();
    let server = RelayServer::start("127.0.0.1:0", token.clone()).unwrap();
    let relay_addr = server.local_addr().to_string();
    let mut agent = RelayAgent::start(AgentConfig::new(
        relay_addr.clone(),
        "office-gpu".into(),
        token.clone(),
        "127.0.0.1:1".into(),
    ))
    .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !agent.is_connected() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(agent.is_connected());

    let mut cfg = local_config();
    let machine = Machine::ssh("Office GPU", "10.0.0.5");
    let host_id = machine.id.clone();
    let page = WorkPage::new("工作区", &machine);
    cfg.upsert_machine(machine);
    cfg.pages.push(page);

    let mut state = AppState::with_config(cfg);
    state.add_terminal();
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.state.open_machine_form(Some(&host_id));
    rt.frame(0.2);
    assert!(rt.find("add-relay-route").is_some());

    press_button(&mut rt, "add-relay-route");
    rt.frame(0.3);
    let (px, py) = rt.find("panel").unwrap();
    rt.wheel_event(rune::WheelEvent::new(0.0, -320.0).at(px, py));
    rt.frame(0.35);

    rt.state.route_field(1, RouteField::Label).text = "镜面中继".into();
    rt.state.route_field(1, RouteField::HostOrServer).text = relay_addr.clone();
    rt.state.route_field(1, RouteField::PortOrNode).text = "office-gpu".into();
    rt.state.route_field(1, RouteField::JumpOrToken).text = token.clone();
    rt.frame(0.4);

    // Clicking copy-relay-cmd-1 copies the one-line intranet agent command.
    press_button(&mut rt, "copy-relay-cmd-1");
    rt.frame(0.45);
    assert!(rt.state.notice.is_some());
    assert!(rt.state.save_machine_form());

    let saved = rt.state.config.machine(&host_id).unwrap().clone();
    assert_eq!(saved.routes.len(), 2);
    let relay_route_id = saved.routes[1].id.clone();
    let saved_relay = saved.routes[1].relay.as_ref().unwrap();
    assert_eq!(saved_relay.server, relay_addr);
    assert_eq!(saved_relay.node, "office-gpu");
    assert_eq!(saved_relay.token, token);

    // Docked details panel probes the relay route end-to-end and shows live RTT.
    rt.update(|s, _| {
        s.inspect_machine_in_overview(&host_id);
    });
    let endpoint = Endpoint::Relay {
        server: relay_addr,
        node: "office-gpu".into(),
        token,
    };
    assert!(wait(&mut rt, |s| matches!(
        s.probes.get(&endpoint),
        Some(Reading::Timed(_))
    )));
    assert!(rt.find(&format!("tools-route-{relay_route_id}")).is_some());
    // Simplified tools drawer omits the verbose legacy telemetry table.
    assert!(rt.find("latency-details").is_none());
    agent.stop();
}

#[test]
fn jump_relay_route_picks_existing_machine_and_shares_token() {
    use crate::config::{Machine, WorkPage};

    let mut cfg = local_config();
    let vps = Machine::ssh("forgets", "203.0.113.10");
    let vps_id = vps.id.clone();
    let gpu = Machine::ssh("office-gpu", "192.168.1.50");
    let gpu_id = gpu.id.clone();
    cfg.upsert_machine(vps);
    cfg.pages.push(WorkPage::default_for(&cfg.machines[1]));
    cfg.upsert_machine(gpu);
    cfg.pages.push(WorkPage::default_for(&cfg.machines[2]));

    let mut state = AppState::with_config(cfg);
    state.add_terminal();
    let mut rt = runtime(state);
    rt.frame(0.0);

    // Open office-gpu settings and click "添加中继通道".
    rt.state.open_machine_form(Some(&gpu_id));
    rt.frame(0.2);
    press_button(&mut rt, "add-relay-route");
    rt.frame(0.3);
    let (px, py) = rt.find("panel").unwrap();
    rt.wheel_event(rune::WheelEvent::new(0.0, -320.0).at(px, py));
    rt.frame(0.35);

    // Automatically picked `forgets` as the Jump Server (channel 1) while still nameable.
    assert!(rt.find("route-jump-1").is_some());
    assert!(rt.find("gen-relay-token-1").is_none());
    rt.state.route_field(1, manage::RouteField::Label).text = "公司跳板".into();

    // Saving persists both equal channels and stores the shared token on the jump machine.
    assert!(rt.state.save_machine_form());
    let saved_gpu = rt.state.config.machine(&gpu_id).unwrap();
    assert_eq!(saved_gpu.routes.len(), 2);
    assert_eq!(saved_gpu.routes[1].label, "公司跳板");
    let relay = saved_gpu.routes[1].relay.as_ref().unwrap();
    assert_eq!(relay.jump_machine_id.as_deref(), Some(vps_id.as_str()));
    assert_eq!(relay.server, "203.0.113.10:7443");
    assert_eq!(relay.node, "office-gpu");
    let saved_vps = rt.state.config.machine(&vps_id).unwrap();
    assert_eq!(saved_vps.relay_token.as_deref(), Some(relay.token.as_str()));

    // Cycling jump selector switches cleanly to custom mode and back.
    rt.state.open_machine_form(Some(&gpu_id));
    rt.frame(0.3);
    rt.frame(0.3);
    assert!(rt.find("route-jump-1").is_some());
    press_button(&mut rt, "route-jump-1");
    rt.frame(0.2);
    assert!(rt.find("gen-relay-token-1").is_some());
    press_button(&mut rt, "route-jump-1");
    rt.frame(0.2);
    assert!(rt.find("gen-relay-token-1").is_none());
}

#[test]
fn notification_center_archives_bursts_jumps_to_session_and_clears() {
    use crate::core::notify::{NotifyEvent, SessionActivity, SessionSignalSnapshot};

    let mut state = state_with_terminal();
    let first = state.focused_id().unwrap();
    // A blocked tab in another workspace belongs on the Overview switch.
    state.new_page("local");
    let second = state.focused_id().unwrap();
    let page_id = state.active_page_id();
    let first_page = state.session(first).unwrap().page_id.clone();
    state.select_page(&first_page);
    for sid in [901, 902, 903, 904] {
        state.sessions.push(terminal::TerminalSession::pending(
            sid,
            page_id.clone(),
            "/tmp".into(),
            "sh".into(),
            None,
        ));
    }

    let mut rt = runtime(state);
    rt.frame(0.0);

    // Fire 5 alerts across distinct sessions (beyond HUD's 3-card limit).
    for (idx, sid) in [second, 901, 902, 903, 904].into_iter().enumerate() {
        let base = SessionSignalSnapshot {
            session_id: sid,
            page_id: page_id.clone(),
            machine_name: "gpu-box".into(),
            tab_title: format!("worker-{idx}\n/home/hw/work"),
            activity: SessionActivity::Working,
            bell_count: 0,
        };
        let fx0 = rt
            .state
            .notify_core
            .step(NotifyEvent::SessionObserved(base.clone()), 1.0 + idx as f64);
        rt.state.apply_notify_effects_for_test(fx0);
        let fx1 = rt.state.notify_core.step(
            NotifyEvent::SessionObserved(SessionSignalSnapshot {
                activity: if idx == 0 {
                    SessionActivity::Blocked
                } else {
                    SessionActivity::Done
                },
                ..base
            }),
            2.0 + idx as f64,
        );
        rt.state.apply_notify_effects_for_test(fx1);
    }
    // Advance virtual clock past Herdr settle delay (1s urgent / 5s Done).
    let fx_tick = rt.state.notify_core.step(NotifyEvent::Tick, 12.0);
    rt.state.apply_notify_effects_for_test(fx_tick);

    // Active HUD caps at 3 cards, but NotificationCenter retains all 5 alerts cleanly.
    assert_eq!(rt.state.notify_core.active_alerts().len(), 3);
    assert_eq!(rt.state.notify_center.records().len(), 5);
    assert_eq!(rt.state.notify_center.unread_count(), 5);
    assert!(
        rt.state
            .notify_center
            .records()
            .iter()
            .all(|r| !r.tab_title.contains('\n'))
    );

    rt.frame(10.0);
    // Work Mode top bar removes the bell button and the ambiguous numeric badge;
    // actionable background alerts surface as a restrained semantic dot on the mode switch.
    assert!(rt.find("toggle-tools").is_none());
    assert!(rt.find("open-notifications").is_none());
    assert!(rt.find("top-attention-jump").is_none());
    assert!(rt.find("quick-switch").is_some());
    assert!(rt.find("unread-count").is_none());
    assert!(rt.find("control-attention-dot").is_some());

    #[cfg(unix)]
    {
        rt.state
            .session(second)
            .unwrap()
            .send(b"printf '\\007'\r".to_vec());
        assert!(wait(&mut rt, |s| {
            s.session(second).is_some_and(|sess| sess.bell_count() > 0)
        }));
        rt.frame(0.1);
        assert!(rt.find("top-attention-jump").is_none());
        assert!(rt.find("control-attention-dot").is_some());

        rt.set_viewport((560.0, 600.0), 1.0);
        rt.frame(0.1);
        assert!(rt.find("top-attention-jump").is_none());
        assert!(rt.find("control-attention-dot").is_some());
        rt.set_viewport((1280.0, 800.0), 1.0);
        rt.frame(0.1);
    }

    press_button(&mut rt, "quick-switch");
    rt.frame(10.1);
    assert!(rt.find("control-tab-graph").is_some());
    assert!(rt.find("control-tab-notifications").is_none());
    #[cfg(unix)]
    assert!(rt.find("control-tab-inbox").is_some());
    assert!(rt.find("control-tab-settings").is_some());
    assert!(rt.state.overview_graph_open());

    // Switching peer tabs stays in the unified 3-Tab full-screen Control Mode.
    press_button(&mut rt, "control-tab-settings");
    rt.frame(10.2);
    assert!(matches!(rt.state.panel, app::Panel::Settings(_)));
    press_button(&mut rt, "control-tab-graph");
    rt.frame(10.3);
    assert!(rt.state.overview_graph_open());

    // Activating the archived notification for `second` focuses that session, marks it read, and leaves Control Mode.
    let second_record_id = rt
        .state
        .notify_center
        .records()
        .iter()
        .find(|r| r.session_id == second)
        .unwrap()
        .id;
    rt.update(|s, _| s.activate_notification(second_record_id));
    rt.frame(10.6);
    assert_eq!(rt.state.focused_id(), Some(second));
    assert!(matches!(rt.state.panel, app::Panel::None));
    assert_eq!(rt.state.notify_center.unread_count(), 4);

    // Dismissing remaining archived alerts cleanly clears unread counts.
    rt.state.notify_center.mark_all_read();
    assert_eq!(rt.state.notify_center.unread_count(), 0);
    assert_eq!(rt.state.notify_center.records().len(), 5);
    rt.state.notify_center.clear();
    assert!(rt.state.notify_center.records().is_empty());
}

#[cfg(unix)]
#[test]
fn notification_badge_unifies_terminal_attention_and_file_transfers_without_deleting_files() {
    use crate::inbox::{Delivery, Dispatch, Entry, Phase, Record};
    use retty_daemon::{Transfer, TransferId};

    let mut state = state_with_terminal();
    let origin = state.focused_id().unwrap();
    let page = state.config.active_page_id.clone();

    let live_blocked = state.next_id;
    state.next_id += 1;
    let blocked_sess = terminal::TerminalSession::preview(
        live_blocked,
        page.clone(),
        "agent",
        "~",
        b"\x1b]7501;state=blocked:kind=question\x07",
    );
    state.sessions.push(blocked_sess);
    state.pages.get_mut(&page).unwrap().tabs.push(live_blocked);

    let archived_err = state.next_id;
    state.next_id += 1;
    let err_sess = terminal::TerminalSession::preview(
        archived_err,
        page.clone(),
        "build",
        "~",
        b"\x1b]7501;state=error\x07",
    );
    state.sessions.push(err_sess);
    state.pages.get_mut(&page).unwrap().tabs.push(archived_err);

    let received_id = TransferId::new_v4();
    let waiting_id = TransferId::new_v4();
    let failed_upload_id = TransferId::new_v4();
    state.inbox.entries.push(Entry {
        phase: Phase::Received,
        unread: true,
        record: Record {
            host: "local".into(),
            machine: "Build 01".into(),
            file: Transfer {
                id: received_id,
                name: "report.pdf".into(),
                bytes: 2048,
                sha256: "a".repeat(64),
                created_at: 1,
            },
            received_at: Some(1),
        },
    });
    state.inbox.entries.push(Entry {
        phase: Phase::Waiting,
        unread: false,
        record: Record {
            host: "host".into(),
            machine: "Build 01".into(),
            file: Transfer {
                id: waiting_id,
                name: "dataset.tar".into(),
                bytes: 500 * 1024 * 1024,
                sha256: "b".repeat(64),
                created_at: 2,
            },
            received_at: None,
        },
    });
    state.inbox.sent.push(Dispatch {
        id: failed_upload_id,
        name: "weights.bin".into(),
        machine: "Build 01".into(),
        status: Delivery::Failed("offline".into()),
        time: 2,
        host: "host".into(),
        bytes: 1024,
        source: None,
        cancel: None,
        speed: None,
    });
    state.activate_terminal(origin);

    let mut rt = runtime(state);
    rt.set_viewport((1280.0, 800.0), 2.0);
    rt.frame(0.1);
    // Same-workspace signals already have their own tab markers. Files get a separate button.
    assert_eq!(rt.state.notification_bell_count(), 5);
    assert!(rt.find("unread-count").is_none());
    assert!(rt.find("control-attention-dot").is_none());
    assert!(rt.find("work-inbox-badge").is_some());
    rt.update(|s, _| s.new_page("local"));
    rt.frame(0.4);
    assert!(rt.find("control-attention-dot").is_some());
    assert!(rt.find("work-inbox-badge").is_some());

    // Opening Control Mode -> Files shows clean top toolbar controls with zero layout violations.
    rt.update(|s, _| s.open_inbox());
    rt.frame(0.2);
    let elements = rt.elements();
    let issues = super::layout_audit::layout_violations(&elements, (1280.0, 800.0));
    assert!(
        issues.is_empty(),
        "layout audit failed:\n{}",
        issues.join("\n")
    );
    assert_eq!(rt.state.inbox.entries.len(), 2);
    assert_eq!(rt.state.inbox.sent.len(), 1);
}

#[test]
fn custom_shortcuts_record_validate_conflicts_apply_and_reset() {
    use crate::shortcuts::{KeyBinding, ShortcutAction, ShortcutKey};

    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);

    // Open Settings -> Shortcuts.
    rt.state.open_settings();
    rt.frame(0.2);
    press_button(&mut rt, "shortcuts-tab");
    rt.frame(0.3);

    // Scroll to QuickSwitch if needed and click its keybind button to start recording.
    if let Some((sx, sy)) = rt.find("settings-scroll-Shortcuts") {
        rt.wheel(sx, sy, -260.0);
        rt.frame(0.35);
    }
    assert!(rt.find("shortcut-bind-quick_switch").is_some());
    press_button(&mut rt, "shortcut-bind-quick_switch");
    rt.frame(0.4);

    // Bare character without modifier is rejected with an inline error.
    rt.key(KeyEvent::from(Key::Text("a".into())));
    rt.frame(0.45);
    if let app::Panel::Settings(form) = &rt.state.panel {
        assert_eq!(form.recording_shortcut, Some(ShortcutAction::QuickSwitch));
        assert!(form.shortcut_error.is_some());
    } else {
        panic!("expected settings panel");
    }

    // Bare Ctrl+C is rejected to protect terminal SIGINT.
    let ctrl_c = if cfg!(target_os = "macos") {
        KeyEvent {
            key: Key::Text("c".into()),
            mods: rune::Mods::CTRL,
        }
    } else {
        KeyEvent {
            key: Key::Command('c'),
            mods: rune::Mods::CTRL | rune::Mods::CMD,
        }
    };
    rt.key(ctrl_c);
    rt.frame(0.5);
    if let app::Panel::Settings(form) = &rt.state.panel {
        assert_eq!(form.recording_shortcut, Some(ShortcutAction::QuickSwitch));
        assert!(form.shortcut_error.is_some());
    }

    // Recording a conflicting chord (already used by CloseTerminal) is rejected.
    let close_default = ShortcutAction::CloseTerminal.default_binding();
    let conflict_mods = if cfg!(target_os = "macos") {
        rune::Mods::CMD
    } else {
        rune::Mods::CTRL | rune::Mods::CMD | rune::Mods::SHIFT
    };
    assert_eq!(close_default.key, ShortcutKey::Char('w'));
    rt.key(KeyEvent {
        key: Key::Command('w'),
        mods: conflict_mods,
    });
    rt.frame(0.55);
    if let app::Panel::Settings(form) = &rt.state.panel {
        assert_eq!(form.recording_shortcut, Some(ShortcutAction::QuickSwitch));
        assert!(form.shortcut_error.is_some());
    }

    // Escape cancels recording without closing Settings.
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.6);
    assert!(matches!(rt.state.panel, app::Panel::Settings(_)));
    if let app::Panel::Settings(form) = &rt.state.panel {
        assert!(form.recording_shortcut.is_none());
        assert!(form.shortcut_error.is_none());
    }

    // Record F2 for QuickSwitch and save Settings.
    press_button(&mut rt, "shortcut-bind-quick_switch");
    rt.frame(0.65);
    rt.key(KeyEvent::from(Key::Function(2)));
    rt.frame(0.7);
    if let app::Panel::Settings(form) = &rt.state.panel {
        assert!(form.recording_shortcut.is_none());
        assert_eq!(
            form.shortcuts.get(&ShortcutAction::QuickSwitch).copied(),
            Some(Some(KeyBinding::new(
                false,
                false,
                false,
                false,
                ShortcutKey::Function(2)
            )))
        );
    }
    assert!(rt.find("shortcut-reset-quick_switch").is_some());
    assert!(rt.state.save_settings());
    rt.frame(0.8);

    // Old default no longer toggles Control Mode; F2 now toggles Control Mode!
    assert!(matches!(rt.state.panel, app::Panel::None));
    rt.key(KeyEvent::from(Key::Command('k')));
    rt.frame(0.9);
    assert!(
        matches!(rt.state.panel, app::Panel::None),
        "old default must not trigger overridden shortcut"
    );

    rt.key(KeyEvent::from(Key::Function(2)));
    rt.frame(1.0);
    assert!(
        rt.state.overview_graph_open(),
        "custom F2 must open Control Mode"
    );

    rt.key(KeyEvent::from(Key::Function(2)));
    rt.frame(1.1);
    assert!(matches!(rt.state.panel, app::Panel::None));

    // Reset all shortcuts restores defaults cleanly.
    rt.state.open_settings();
    if let app::Panel::Settings(form) = &mut rt.state.panel {
        form.tab = manage::SettingsTab::Shortcuts;
    }
    rt.frame(0.4);
    rt.frame(0.4);
    press_button(&mut rt, "reset-shortcuts");
    rt.frame(0.2);
    assert!(rt.state.save_settings());
    rt.frame(1.3);
    assert!(rt.state.config.shortcuts.is_empty());

    rt.key(KeyEvent::from(Key::Command('k')));
    rt.frame(1.4);
    assert!(rt.state.overview_graph_open());
}

#[test]
fn unbind_default_shortcut_frees_chord_for_reassignment_and_blocks_conflicting_reset() {
    use crate::shortcuts::{ShortcutAction, effective_binding};

    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);

    // Open Settings -> Shortcuts.
    rt.state.open_settings();
    rt.frame(0.2);
    press_button(&mut rt, "shortcuts-tab");
    rt.frame(0.3);

    // Click Clear on CloseTerminal to unbind its default chord and free the slot.
    assert!(rt.find("shortcut-clear-close_terminal").is_some());
    press_button(&mut rt, "shortcut-clear-close_terminal");
    rt.frame(0.35);
    assert_eq!(
        effective_binding(&rt.state.config.shortcuts, ShortcutAction::CloseTerminal),
        None
    );
    assert!(rt.find("shortcut-clear-close_terminal").is_none());
    assert!(rt.find("shortcut-reset-close_terminal").is_some());

    // Scroll to QuickSwitch and bind CloseTerminal's freed default chord onto QuickSwitch.
    if let Some((sx, sy)) = rt.find("settings-scroll-Shortcuts") {
        rt.wheel(sx, sy, -260.0);
        rt.frame(0.4);
    }
    press_button(&mut rt, "shortcut-bind-quick_switch");
    rt.frame(0.45);
    let freed_mods = if cfg!(target_os = "macos") {
        rune::Mods::CMD
    } else {
        rune::Mods::CTRL | rune::Mods::CMD | rune::Mods::SHIFT
    };
    rt.key(KeyEvent {
        key: Key::Command('w'),
        mods: freed_mods,
    });
    rt.frame(0.5);
    assert_eq!(
        effective_binding(&rt.state.config.shortcuts, ShortcutAction::QuickSwitch),
        Some(ShortcutAction::CloseTerminal.default_binding())
    );

    // Pressing bare Backspace while recording also unbinds an action cleanly.
    press_button(&mut rt, "shortcut-bind-connect_machine");
    rt.frame(0.55);
    rt.key(KeyEvent::from(Key::Backspace));
    rt.frame(0.6);
    assert_eq!(
        effective_binding(&rt.state.config.shortcuts, ShortcutAction::ConnectMachine),
        None
    );

    // Trying to reset CloseTerminal while QuickSwitch owns its default chord reports a conflict.
    rt.update(|s, _| s.reset_shortcut(ShortcutAction::CloseTerminal));
    rt.frame(0.65);
    assert_eq!(
        effective_binding(&rt.state.config.shortcuts, ShortcutAction::CloseTerminal),
        None
    );
    if let app::Panel::Settings(form) = &rt.state.panel {
        assert!(form.shortcut_error.is_some());
    } else {
        panic!("expected settings panel");
    }

    // Close Settings: freed Cmd+W now toggles Control Mode instead of closing the terminal.
    rt.state.close_panel();
    rt.frame(0.7);
    assert_eq!(rt.state.sessions.len(), 1);
    rt.key(KeyEvent {
        key: Key::Command('w'),
        mods: freed_mods,
    });
    rt.frame(0.8);
    assert_eq!(rt.state.sessions.len(), 1);
    assert!(rt.state.overview_graph_open());

    // Reset all restores every shortcut cleanly.
    rt.state.open_settings();
    if let app::Panel::Settings(form) = &mut rt.state.panel {
        form.tab = manage::SettingsTab::Shortcuts;
    }
    rt.frame(0.9);
    press_button(&mut rt, "reset-shortcuts");
    rt.frame(1.0);
    assert!(rt.state.config.shortcuts.is_empty());
}

#[test]
fn terminal_context_menu_hides_unused_osc133_items_and_runs_core_actions() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    rt.frame(0.2);
    let first = rt.state.focused_id().unwrap();

    // Plain shell without OSC 133 markers: right-click shows standard actions and hides OSC 133 rows.
    let (x, y) = rt.find(app::PRIMARY_PANE).unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.4);
    assert!(rt.find("command-block-menu").is_some());
    assert!(rt.find("ctx-copy").is_some());
    assert!(rt.find("ctx-paste").is_some());
    assert!(rt.find("ctx-split-right").is_some());
    assert!(rt.find("ctx-split-down").is_some());
    // Context menu exposes Copy Screen, Find, and Clear.
    assert!(rt.find("ctx-copy-screen").is_some());
    assert!(rt.find("ctx-find").is_some());
    assert!(rt.find("ctx-clear").is_some());
    assert!(
        rt.find("command-previous").is_none(),
        "plain shell without OSC 133 must not show disabled command-block items"
    );

    // Split right directly from right-click menu.
    press_button(&mut rt, "ctx-split-right");
    rt.frame(0.5);
    assert!(matches!(rt.state.panel, app::Panel::None));
    assert_eq!(rt.state.visible_ids().len(), 2);
    assert_eq!(rt.state.visible_ids()[0], first);

    // Right-click again and open Find.
    let (x2, y2) = rt.find(app::PRIMARY_PANE).unwrap();
    rt.secondary_down(x2, y2);
    rt.secondary_up(x2, y2);
    rt.frame(0.7);
    press_button(&mut rt, "ctx-find");
    rt.frame(0.8);
    assert!(rt.state.search.is_some());
}

#[test]
fn next_attention_prioritizes_blocked_over_error_then_unwinds_each_interruption() {
    use crate::core::notify::{NotifyEvent, SessionActivity, SessionSignalSnapshot};

    let mut cfg = local_config();
    let local_machine = cfg.machines[0].clone();
    let p1_id = cfg.pages[0].id.clone();
    let p2 = config::WorkPage::new("Alerts Page", &local_machine);
    let p2_id = p2.id.clone();
    cfg.pages.push(p2);

    let mut state = AppState::with_config(cfg);
    state.add_terminal();
    let origin = state.focused_id().unwrap();
    state.add_terminal();
    let err_tab = state.focused_id().unwrap();
    state.select_page(&p2_id);
    state.add_terminal();
    let blocked_tab = state.focused_id().unwrap();
    state.select_page(&p1_id);
    state.activate_terminal(origin);

    let mut rt = runtime(state);
    rt.frame(0.0);

    // Seed Error on err_tab (page 1) and Blocked on blocked_tab (page 2).
    let observe = |rt: &mut Runtime<AppState>,
                   sid: usize,
                   pid: &str,
                   activity: SessionActivity,
                   clock: f64| {
        let fx = rt.state.notify_core.step(
            NotifyEvent::SessionObserved(SessionSignalSnapshot {
                session_id: sid,
                page_id: pid.to_owned(),
                machine_name: "Local".into(),
                tab_title: format!("tab-{sid}"),
                activity,
                bell_count: 0,
            }),
            clock,
        );
        rt.state.apply_notify_effects_for_test(fx);
    };
    observe(&mut rt, err_tab, &p1_id, SessionActivity::Working, 1.0);
    observe(&mut rt, err_tab, &p1_id, SessionActivity::Error, 2.0);
    observe(&mut rt, blocked_tab, &p2_id, SessionActivity::Working, 1.0);
    observe(&mut rt, blocked_tab, &p2_id, SessionActivity::Blocked, 3.0);
    // Advance past 1.0s urgent anti-jitter delay so both alerts fire.
    let fx_tick = rt.state.notify_core.step(NotifyEvent::Tick, 4.5);
    rt.state.apply_notify_effects_for_test(fx_tick);

    // First jump goes to Blocked (priority 0) even though Error was earlier.
    assert!(rt.state.jump_next_attention());
    assert_eq!(rt.state.active_page_id(), p2_id);
    assert_eq!(rt.state.focused_id(), Some(blocked_tab));

    // Dismissing blocked alert and jumping again visits Error (priority 1).
    let blocked_alert = rt
        .state
        .notify_core
        .active_alerts()
        .iter()
        .find(|a| a.session_id == blocked_tab)
        .map(|a| a.id);
    if let Some(aid) = blocked_alert {
        rt.state.dismiss_notification(aid);
    }
    assert!(rt.state.jump_next_attention());
    assert_eq!(rt.state.active_page_id(), p1_id);
    assert_eq!(rt.state.focused_id(), Some(err_tab));

    // With no remaining alerts the same shortcut unwinds one interruption per press.
    let err_alert = rt
        .state
        .notify_core
        .active_alerts()
        .iter()
        .find(|a| a.session_id == err_tab)
        .map(|a| a.id);
    if let Some(aid) = err_alert {
        rt.state.dismiss_notification(aid);
    }
    assert!(rt.state.jump_next_attention());
    assert_eq!(rt.state.active_page_id(), p2_id);
    assert_eq!(rt.state.focused_id(), Some(blocked_tab));
    assert!(rt.state.jump_next_attention());
    assert_eq!(rt.state.active_page_id(), p1_id);
    assert_eq!(rt.state.focused_id(), Some(origin));
    assert!(!rt.state.can_return_from_attention());

    // Trigger a real bell on unfocused `err_tab` (Unix) or synthetic Bell alert and click the top-bar pill.
    #[cfg(unix)]
    {
        rt.state
            .session(err_tab)
            .unwrap()
            .send(b"printf '\\007'\r".to_vec());
        assert!(wait(&mut rt, |s| {
            s.session(err_tab).is_some_and(|sess| sess.bell_count() > 0)
        }));
        rt.frame(0.2);
        rt.frame(0.2);
        assert!(rt.state.jump_next_attention());
        rt.frame(0.2);
        assert_eq!(rt.state.focused_id(), Some(err_tab));
        assert!(rt.find("top-attention-return").is_some());
        press_button(&mut rt, "top-attention-return");
        rt.frame(0.2);
        assert_eq!(rt.state.focused_id(), Some(origin));
        assert!(rt.find("top-attention-return").is_none());
    }
}

#[test]
fn manual_port_forward_form_creates_pinned_mapping_and_validates_errors() {
    let mut state = state_with_terminal();
    let remote = config::Machine::ssh("BuildBox", "ops@build.example.invalid");
    let remote_id = remote.id.clone();
    state.config.upsert_machine(remote);
    state.opened_machines.insert(remote_id.clone());
    let mut rt = runtime(state);
    rt.frame(0.0);

    rt.update(|s, _| s.open_switcher());
    rt.frame(0.2);
    // Local card is non-selectable; clicking remote machine opens right-side control card.
    rt.update(|s, _| s.inspect_machine_in_overview(&remote_id));
    rt.frame(0.2);
    assert!(rt.find("tools-add-forward-toggle").is_some());
    press_button(&mut rt, "tools-add-forward-toggle");
    rt.frame(0.3);
    assert!(rt.find("tools-add-forward-form").is_some());

    // Invalid target sets error without creating a mapping.
    rt.state.net_ui.forward_remote = rune::TextEdit::new("bad:target:abc");
    press_button(&mut rt, "tools-forward-submit");
    rt.frame(0.4);
    assert!(rt.find("tools-forward-error").is_some());
    assert!(rt.state.forwards.list().is_empty());

    // Valid target (using a free ephemeral port) creates a pinned mapping cleanly.
    rt.state.net_ui.forward_remote = rune::TextEdit::new("127.0.0.1:5432");
    rt.state.net_ui.forward_local = rune::TextEdit::new("");
    press_button(&mut rt, "tools-forward-submit");
    rt.frame(0.5);
    assert!(rt.state.net_ui.forward_error.is_none());
    assert!(!rt.state.net_ui.forward_form_open);
    let mappings = rt.state.forwards.list();
    assert_eq!(mappings.len(), 1);
    assert_eq!(mappings[0].remote_port, 5432);
    assert!(mappings[0].local_port > 0);
    assert!(mappings[0].pinned);
}

#[test]
fn add_server_save_and_connect_and_offline_sidebar() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);

    // 1. Add Server exposes both Save (secondary) and Save & Connect (primary).
    rt.state.open_machine_form(None);
    rt.state.form_field(1).text = "ops@gpu-a.invalid".into();
    rt.frame(0.2);
    assert!(rt.find("form-save").is_some());
    assert!(rt.find("form-save-connect").is_some());
    press_button(&mut rt, "form-save");
    rt.frame(0.2);
    let gpu_a = rt
        .state
        .config
        .machines
        .iter()
        .find(|m| m.host.as_deref() == Some("gpu-a.invalid"))
        .expect("gpu-a saved")
        .id
        .clone();
    assert_eq!(rt.state.config.active_page().machine_id, "local");

    // Offline server appears under the collapsible offline shelf in Control Mode (collapsed by default).
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.2);
    assert!(rt.find("saved-machines-toggle").is_some());
    assert!(rt.find(&format!("saved-machine-{gpu_a}")).is_none());
    press_button(&mut rt, "saved-machines-toggle");
    rt.frame(0.2);
    assert!(rt.find(&format!("saved-machine-{gpu_a}")).is_some());

    // 2. Save & Connect connects inside Control Mode Overview without creating a hidden workspace or stealing focus.
    let before_page = rt.state.active_page_id();
    let before_focus = rt.state.focused_id();
    rt.state.open_machine_form(None);
    rt.state.form_field(1).text = "ops@gpu-b.invalid".into();
    rt.frame(0.2);
    press_button(&mut rt, "form-save-connect");
    rt.frame(0.2);
    let gpu_b = rt
        .state
        .config
        .machines
        .iter()
        .find(|m| m.host.as_deref() == Some("gpu-b.invalid"))
        .expect("gpu-b saved")
        .id
        .clone();
    assert!(rt.state.overview_graph_open());
    assert!(rt.state.control_modal.is_none());
    assert!(rt.state.machine_home.is_none());
    assert!(rt.find(&format!("overview-machine-{gpu_b}")).is_some());
    assert_eq!(rt.state.config.pages_of(&gpu_b).count(), 1);
    assert_eq!(rt.state.active_page_id(), before_page);
    assert_eq!(rt.state.focused_id(), before_focus);
}

#[test]
fn horizontal_tab_drag_reorders_units_and_respects_pin_boundary() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    let t1 = rt.state.focused_id().unwrap();
    rt.state.add_terminal();
    let t2 = rt.state.focused_id().unwrap();
    rt.state.split_right();
    let t4 = rt.state.focused_id().unwrap();
    rt.state.add_terminal();
    let t3 = rt.state.focused_id().unwrap();
    rt.frame(0.2);
    assert_eq!(rt.state.active_view().units(), vec![t1, t4, t3]);

    // Moving the split group unit left swaps [t2, t4] before t1 without breaking the group.
    assert!(rt.state.move_tab_unit(t4, -1));
    assert_eq!(rt.state.active_view().units(), vec![t4, t1, t3]);
    assert_eq!(rt.state.active_view().tabs, vec![t2, t4, t1, t3]);

    // Pinning the split group locks the pinned/unpinned boundary.
    rt.state.toggle_terminal_pin(t4);
    assert!(!rt.state.move_tab_unit(t4, 1));
    assert!(!rt.state.move_tab_unit(t1, -1));

    // Horizontal pointer drag reorders unpinned t1 right past t3 without triggering split drop.
    rt.frame(0.2);
    let (x, y) = rt
        .find(&format!("terminal-tab-{t1}"))
        .expect("tab t1 visible");
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 70.0, y + 2.0);
    rt.frame(0.05);
    rt.pointer_up(x + 70.0, y + 2.0);
    rt.frame(0.1);
    assert_eq!(rt.state.active_view().units(), vec![t4, t3, t1]);
    assert_eq!(rt.state.active_view().groups.len(), 1);
}

#[test]
fn herdr_settle_delay_quiet_cancels_mid_task_turns_and_respects_scope() {
    use crate::core::notify::{
        AlertKind, NotifyEvent, NotifyScope, SessionActivity, SessionSignalSnapshot,
    };

    let mut state = state_with_terminal();
    let t1 = state.focused_id().unwrap();
    state.add_terminal();
    let t2 = state.focused_id().unwrap();
    state.add_terminal();
    let t3 = state.focused_id().unwrap();
    state.activate_terminal(t1);
    let page_id = state.active_page_id();

    let mut rt = runtime(state);
    rt.frame(0.0);

    let observe = |rt: &mut Runtime<AppState>,
                   sid: usize,
                   activity: SessionActivity,
                   bell_count: u64,
                   clock: f64| {
        let fx = rt.state.notify_core.step(
            NotifyEvent::SessionObserved(SessionSignalSnapshot {
                session_id: sid,
                page_id: page_id.clone(),
                machine_name: "Local".into(),
                tab_title: format!("tab-{sid}"),
                activity,
                bell_count,
            }),
            clock,
        );
        rt.state.apply_notify_effects_for_test(fx);
    };
    let tick = |rt: &mut Runtime<AppState>, clock: f64| {
        let fx = rt.state.notify_core.step(NotifyEvent::Tick, clock);
        rt.state.apply_notify_effects_for_test(fx);
    };

    // Mid-task Working -> Done -> Working inside 5s quiet delay cancels silently.
    observe(&mut rt, t2, SessionActivity::Working, 0, 1.0);
    observe(&mut rt, t2, SessionActivity::Done, 0, 2.0);
    tick(&mut rt, 4.0);
    observe(&mut rt, t2, SessionActivity::Working, 0, 4.5);
    tick(&mut rt, 10.0);
    assert!(rt.state.notify_core.active_alerts().is_empty());
    assert!(rt.state.notify_center.records().is_empty());

    // Staying Done past 5s fires exactly 1 alert, and a Bell in the same idle cycle is deduplicated.
    observe(&mut rt, t2, SessionActivity::Done, 0, 11.0);
    tick(&mut rt, 15.9);
    assert!(rt.state.notify_core.active_alerts().is_empty());
    tick(&mut rt, 16.0);
    assert_eq!(rt.state.notify_core.active_alerts().len(), 1);
    assert_eq!(
        rt.state.notify_core.active_alerts()[0].kind,
        AlertKind::Done
    );
    assert_eq!(rt.state.notify_center.records().len(), 1);

    observe(&mut rt, t2, SessionActivity::Done, 1, 17.0);
    tick(&mut rt, 23.0);
    assert_eq!(rt.state.notify_center.records().len(), 1);

    // ImportantOnly suppresses Done/Bell while still firing Blocked after 1s anti-jitter.
    rt.state.config.notify_scope = NotifyScope::ImportantOnly;
    rt.state.sync_notify_policy();
    observe(&mut rt, t3, SessionActivity::Working, 0, 24.0);
    observe(&mut rt, t3, SessionActivity::Done, 0, 25.0);
    tick(&mut rt, 31.0);
    assert_eq!(rt.state.notify_center.records().len(), 1);

    observe(&mut rt, t3, SessionActivity::Working, 0, 32.0);
    observe(&mut rt, t3, SessionActivity::Blocked, 0, 33.0);
    tick(&mut rt, 33.9);
    assert_eq!(rt.state.notify_center.records().len(), 1);
    tick(&mut rt, 34.1);
    assert_eq!(rt.state.notify_center.records().len(), 2);
    assert!(
        rt.state
            .notify_core
            .active_alerts()
            .iter()
            .any(|a| a.session_id == t3 && a.kind == AlertKind::Blocked)
    );
}

#[cfg(unix)]
#[test]
fn host_lifecycle_attach_detach_kill_silence_and_confirmation() {
    use crate::config::{Machine, WorkPage};
    use crate::core::host_lifecycle::{HostEvent, HostIdentity, HostPhase};
    use crate::core::notify::{NotifyEvent, SessionActivity, SessionSignalSnapshot};

    let mut cfg = local_config();
    let local_page_id = cfg.pages[0].id.clone();
    let machine = Machine::ssh("gpu-box", "ops@gpu-box.invalid");
    let host_id = machine.id.clone();
    let page = WorkPage::default_for(&machine);
    let page_id = page.id.clone();
    cfg.upsert_machine(machine);
    cfg.pages.push(page);

    let mut state = AppState::with_config(cfg);
    // Create the local fallback shell before switching active_page_id to the mock remote host,
    // so add_terminal() never launches a real SSH task to ops@gpu-box.invalid.
    state.add_terminal();
    state.config.active_page_id = page_id.clone();
    let remote_id = state.next_id;
    state.next_id += 1;
    let mut remote_tab = terminal::TerminalSession::pending(
        remote_id,
        page_id.clone(),
        std::path::PathBuf::from("~"),
        "ssh gpu-box".into(),
        None,
    );
    remote_tab.hosted_remote = true;
    remote_tab.disconnect(terminal::SessionStatus::Running);
    state.sessions.push(remote_tab);
    let view = state.pages.entry(page_id.clone()).or_default();
    view.tabs = vec![remote_id];
    view.active = Some(remote_id);
    state.apply_host_lifecycle(HostEvent::Attach {
        host: host_id.clone(),
        machine_name: "gpu-box".into(),
        identity: HostIdentity {
            socket: std::env::temp_dir()
                .join(format!("retty-test-gpu-{}.sock", std::process::id())),
            daemon_pid: Some(42),
            daemon_protocol: Some(retty_daemon::PROTOCOL_VERSION),
            daemon_build: Some("test".into()),
        },
    });
    assert_eq!(state.host_phase(&host_id), HostPhase::Attached);

    let mut rt = runtime(state);
    rt.frame(0.0);

    // 1. Overview remote machine inspector exposes pure runtime lifecycle actions (no duplicate archive gear).
    rt.update(|s, _| {
        s.inspect_machine_in_overview(&host_id);
    });
    rt.frame(0.2);
    assert!(rt.find("tools-machine").is_none());
    assert!(rt.find("tools-disconnect").is_some());
    assert!(rt.find("tools-kill-host").is_some());
    assert!(rt.find("host-connect").is_none());
    assert!(rt.find("host-kill").is_none());
    rt.update(|s, _| s.close_panel());
    rt.frame(0.5);
    rt.frame(0.5);

    //    Settings -> Servers is a pure server archive (phase badge shown; runtime detach/kill stay in Overview).
    rt.state.open_settings();
    if let app::Panel::Settings(form) = &mut rt.state.panel {
        form.tab = crate::manage::SettingsTab::General;
    }
    rt.frame(0.1);
    assert!(rt.find("settings-disconnect-mode").is_none());
    rt.update(|s, _| s.settings_tab(crate::manage::SettingsTab::Servers));
    rt.frame(0.15);
    rt.update(|_, tx| tx.scroll_into_view(format!("server-phase-{host_id}")));
    rt.frame(0.2);
    assert!(rt.find(&format!("server-phase-{host_id}")).is_some());
    assert!(rt.find(&format!("detach-server-{host_id}")).is_none());
    assert!(rt.find(&format!("kill-server-{host_id}")).is_none());
    rt.state.close_panel();

    // 2. Detach transitions Attached -> Detached, keeps remote tab Dormant, purges & silences
    //    notifications, and HostLifecycleCore emits reseed_notify=true on reattach.
    let observe = |rt: &mut Runtime<AppState>, activity: SessionActivity, bell: u64, t: f64| {
        let fx = rt.state.notify_core.step(
            NotifyEvent::SessionObserved(SessionSignalSnapshot {
                session_id: remote_id,
                page_id: page_id.clone(),
                machine_name: "gpu-box".into(),
                tab_title: "train".into(),
                activity,
                bell_count: bell,
            }),
            t,
        );
        rt.state.apply_notify_effects_for_test(fx);
    };
    rt.state.notify_core.step(
        NotifyEvent::FocusChanged {
            window_focused: false,
            focused_session: None,
        },
        0.5,
    );
    observe(&mut rt, SessionActivity::Working, 0, 1.0);
    observe(&mut rt, SessionActivity::Blocked, 0, 2.0);
    let fx_tick = rt.state.notify_core.step(NotifyEvent::Tick, 3.5);
    rt.state.apply_notify_effects_for_test(fx_tick);
    assert_eq!(rt.state.notify_core.active_alerts().len(), 1);
    assert_eq!(rt.state.notify_center.records().len(), 1);

    rt.state.detach_host(&host_id);
    rt.frame(0.2);
    assert_eq!(rt.state.host_phase(&host_id), HostPhase::Detached);
    assert!(matches!(
        rt.state.session(remote_id).unwrap().status(),
        terminal::SessionStatus::Dormant
    ));
    assert!(rt.state.notify_core.active_alerts().is_empty());
    assert!(!rt.state.notify_core.has_pending());
    assert!(rt.state.notify_center.records().is_empty());
    rt.frame(6.0);
    assert!(rt.state.notify_core.active_alerts().is_empty());
    assert!(rt.state.notify_center.records().is_empty());

    // Detached host stays visible on Overview with direct Reattach / Kill buttons inside its right-side card.
    rt.update(|s, _| {
        s.inspect_machine_in_overview(&host_id);
    });
    rt.frame(0.2);
    assert!(rt.find("tools-reattach").is_some());
    assert!(rt.find("tools-kill-host").is_some());
    press_button(&mut rt, "tools-kill-host");
    rt.frame(0.2);
    assert!(rt.find("remove-prompt").is_some());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.2);
    assert_eq!(rt.state.host_phase(&host_id), HostPhase::Detached);
    press_button(&mut rt, "detail-panel-close");
    rt.frame(0.4);
    assert!(rt.find("tools-kill-host").is_none());
    assert!(rt.find(&format!("overview-machine-{host_id}")).is_some());
    rt.state.close_panel();

    // Reattach from Detached via HostLifecycleCore automatically populates reattaching_notify_seed.
    if let Some(slot) = rt.state.session_mut(remote_id) {
        slot.disconnect(terminal::SessionStatus::Running);
    }
    rt.state.apply_host_lifecycle(HostEvent::Attach {
        host: host_id.clone(),
        machine_name: "gpu-box".into(),
        identity: HostIdentity {
            socket: std::env::temp_dir()
                .join(format!("retty-test-gpu-{}.sock", std::process::id())),
            daemon_pid: Some(42),
            daemon_protocol: Some(retty_daemon::PROTOCOL_VERSION),
            daemon_build: Some("test".into()),
        },
    });
    assert!(rt.state.reattaching_notify_seed.contains(&remote_id));
    rt.update(|s, tx| {
        let _ = s.poll_notifications(10.0, tx);
    });
    assert!(rt.state.notify_core.active_alerts().is_empty());
    assert!(rt.state.notify_center.records().is_empty());

    // Once first snapshot clears the seed gate, baseline is seeded silently with zero alerts.
    rt.state.reattaching_notify_seed.remove(&remote_id);
    observe(&mut rt, SessionActivity::Done, 3, 10.5);
    let fx_seed = rt.state.notify_core.step(NotifyEvent::Tick, 16.5);
    rt.state.apply_notify_effects_for_test(fx_seed);
    assert!(rt.state.notify_core.active_alerts().is_empty());
    assert!(rt.state.notify_center.records().is_empty());

    // 3. Kill from Attached via sidebar menu opens confirmation modal and clears back to Idle.
    rt.state.notify_core.step(
        NotifyEvent::FocusChanged {
            window_focused: false,
            focused_session: None,
        },
        16.8,
    );
    observe(&mut rt, SessionActivity::Working, 3, 17.0);
    observe(&mut rt, SessionActivity::Blocked, 3, 18.0);
    let fx_new = rt.state.notify_core.step(NotifyEvent::Tick, 19.5);
    rt.state.apply_notify_effects_for_test(fx_new);
    assert_eq!(rt.state.notify_core.active_alerts().len(), 1);

    rt.update(|s, _| s.inspect_machine_in_overview(&host_id));
    rt.frame(0.2);
    assert!(rt.find("tools-disconnect").is_some());
    assert!(rt.find("tools-kill-host").is_some());
    press_button(&mut rt, "tools-kill-host");
    rt.frame(0.2);
    assert!(rt.find("remove-prompt").is_some());
    assert!(rt.find("confirm-remove").is_some());

    // Escape cancels without removing the session.
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.2);
    assert!(rt.state.session(remote_id).is_some());
    assert!(rt.state.confirm_delete.is_none());

    // Confirm removes local tabs/sessions, purges notifications, returns to Idle, falls back to local.
    rt.update(|s, _| s.request_kill_host(&host_id));
    rt.frame(0.2);
    assert!(rt.state.confirm_delete.is_some());
    press_button(&mut rt, "confirm-remove");
    rt.frame(0.2);
    assert_eq!(rt.state.host_phase(&host_id), HostPhase::Idle);
    assert!(rt.state.session(remote_id).is_none());
    assert!(
        rt.state
            .pages
            .get(&page_id)
            .is_none_or(|v| v.tabs.is_empty())
    );
    assert!(rt.state.notify_core.active_alerts().is_empty());
    assert!(rt.state.notify_center.records().is_empty());
    assert_eq!(rt.state.active_page_id(), local_page_id);
    assert!(rt.state.focused_id().is_some());
}

#[cfg(unix)]
#[test]
fn add_terminal_inherits_cwd_when_workspace_uses_home_and_locks_after_set_root() {
    let dir = tempfile::tempdir().unwrap();
    let subdir = std::fs::canonicalize(dir.path()).unwrap().join("proj-a");
    let other_dir = std::fs::canonicalize(dir.path()).unwrap().join("proj-b");
    std::fs::create_dir_all(&subdir).unwrap();
    std::fs::create_dir_all(&other_dir).unwrap();

    let mut cfg = local_config();
    cfg.pages[0].cwd = config::home_dir();
    let mut rt = runtime(AppState::with_config(cfg));
    rt.update(|s, _| s.ensure_terminal());
    rt.frame(0.0);
    let t1 = rt.state.focused_id().unwrap();

    // Move t1 into proj-a; because workspace root is still home, + / add_terminal inherits proj-a.
    let cd_a = format!(
        "cd {}\r",
        retty_net::share::shell_quote(&subdir.to_string_lossy())
    );
    rt.state.session(t1).unwrap().send(cd_a);
    assert!(wait(&mut rt, |s| {
        s.session(t1)
            .and_then(|sess| sess.current_cwd())
            .is_some_and(|p| p == subdir)
    }));

    rt.update(|s, _| s.add_terminal());
    rt.frame(0.1);
    let t2 = rt.state.focused_id().unwrap();
    assert_eq!(rt.state.session(t2).unwrap().cwd, subdir);

    // Tab menu exposes one-click "Set current dir as workspace root" and locks page.cwd to proj-a.
    rt.update(|s, _| s.open_terminal_menu(t1));
    rt.frame(0.2);
    let set_key = format!("set-workspace-cwd-{t1}");
    assert!(rt.find(&set_key).is_some());
    press_button(&mut rt, &set_key);
    rt.frame(0.2);
    let page_id = rt.state.active_page_id();
    assert_eq!(rt.state.config.page(&page_id).unwrap().cwd, subdir);
    assert!(rt.state.notice.is_some());

    // After locking workspace root to proj-a, moving t1 into proj-b still spawns new tabs in proj-a.
    let cd_b = format!(
        "cd {}\r",
        retty_net::share::shell_quote(&other_dir.to_string_lossy())
    );
    rt.state.session(t1).unwrap().send(cd_b);
    assert!(wait(&mut rt, |s| {
        s.session(t1)
            .and_then(|sess| sess.current_cwd())
            .is_some_and(|p| p == other_dir)
    }));

    rt.update(|s, _| s.add_terminal());
    rt.frame(0.1);
    let t3 = rt.state.focused_id().unwrap();
    assert_eq!(rt.state.session(t3).unwrap().cwd, subdir);
}

#[test]
fn narrow_overview_lists_terminals_within_the_visible_width_and_preserves_navigation() {
    let mut state = state_with_terminal();
    let first = state.focused_id().unwrap();
    state.add_terminal();
    let active = state.focused_id().unwrap();
    let mut rt = runtime(state);
    rt.set_viewport((520., 360.), 1.);
    rt.frame(0.);
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.4);
    rt.frame(0.4);
    let ([left, top, width, height], _) = rt.presented("quick-list").unwrap();
    assert!(rt.find("overview-list").is_some());
    for id in [first, active] {
        let ([x, y, w, h], _) = rt
            .presented(&format!("overview-terminal-title-{id}"))
            .unwrap();
        assert!(
            x >= left && w > 140. && x + w <= left + width && y >= top && y + h <= top + height,
            "{x} {y} {w} {h}"
        );
    }
    rt.key(Key::Up.into());
    rt.frame(0.2);
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(first));
}

#[cfg(unix)]
#[test]
fn overview_rolls_up_mixed_states_remembers_last_child_and_autofits_large_forest() {
    use crate::core::notify::SessionActivity;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).unwrap();
    let mut cfg = local_config();
    cfg.pages[0].name = "Mixed".into();
    cfg.pages[0].cwd = root.clone();
    let page_id = cfg.pages[0].id.clone();

    let mut state = AppState::with_config(cfg);
    state.add_terminal();
    let t_blocked = state.focused_id().unwrap();
    state.add_terminal();
    let t_working = state.focused_id().unwrap();
    state.add_terminal();
    let t_idle = state.focused_id().unwrap();
    state.session_mut(t_blocked).unwrap().cwd = root.clone();
    state.session_mut(t_working).unwrap().cwd = sub;
    state.session_mut(t_idle).unwrap().cwd = root;
    state
        .session(t_blocked)
        .unwrap()
        .send("printf '\\033]9;4;4;0\\007'\r");
    state
        .session(t_working)
        .unwrap()
        .send("printf '\\033]9;4;1;50\\007'\r");
    state.activate_terminal(t_working);

    let mut rt = runtime(state);
    rt.set_viewport((1000., 640.), 1.);
    assert!(wait(&mut rt, |s| {
        s.session_activity(t_blocked) == SessionActivity::Blocked
            && s.session_activity(t_working) == SessionActivity::Working
    }));
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.2);

    // The Overview renders centered 1:1 forest without redundant top status strip or zoom bar,
    // rolls up all three states in workspace tooltip, highlights focus chain, and streams flow animation.
    assert!(rt.find("overview-status-strip").is_none());
    assert!(rt.find("overview-footer").is_none());
    assert!(rt.find("overview-tree-canvas").is_some());
    assert!(rt.find("overview-focus-chain-edges").is_some());
    assert!(rt.find("overview-flow-live").is_some());
    assert!(rt.find("overview-machine-bar-local").is_none());
    let signal_key = format!("overview-signal-{page_id}");
    let elements = rt.elements();
    let signal = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(signal_key.as_str()))
        .expect("workspace status icon must render");
    let help = signal.help.as_deref().unwrap_or("");
    let messages = rt.state.appearance().language.messages();
    let labels = [
        tr!(@get messages,"program.blocked"),
        tr!(@get messages,"program.working"),
        tr!(@get messages,"switch.treeIdle"),
    ];
    assert_eq!(help, labels.map(|name| format!("{name} 1")).join(" · "));
    // Single-line deduplication: matching cwd omits subtitle while subdir shows `./sub`.
    let working_rect = rt
        .presented(&format!("overview-terminal-{t_working}"))
        .unwrap()
        .0;
    let idle_rect = rt
        .presented(&format!("overview-terminal-{t_idle}"))
        .unwrap()
        .0;
    assert!(
        working_rect[3] > idle_rect[3],
        "subdir terminal should be 2-line while matching cwd collapses to 1-line: working={working_rect:?} idle={idle_rect:?}"
    );
    // Overview card status icons should be clearly legible (>= 18px) and vertically centered
    // within both 2-line terminal cards and workspace cards.
    let working_icon = rt
        .presented(&format!("overview-term-signal-{t_working}"))
        .unwrap()
        .0;
    let idle_icon = rt
        .presented(&format!("overview-term-signal-{t_idle}"))
        .unwrap()
        .0;
    let page_rect = rt.presented(&format!("overview-page-{page_id}")).unwrap().0;
    let page_icon = rt.presented(&signal_key).unwrap().0;
    assert!(
        working_icon[2] >= 18.0 && idle_icon[2] >= 18.0 && page_icon[2] >= 18.0,
        "overview card status icons must use unified legible size: working={working_icon:?} idle={idle_icon:?} page={page_icon:?}"
    );
    let working_cy = working_rect[1] + working_rect[3] * 0.5;
    let working_icon_cy = working_icon[1] + working_icon[3] * 0.5;
    assert!(
        (working_cy - working_icon_cy).abs() < 1.5,
        "2-line terminal status icon must be vertically centered in its card: card={working_rect:?} icon={working_icon:?}"
    );
    let page_cy = page_rect[1] + page_rect[3] * 0.5;
    let page_icon_cy = page_icon[1] + page_icon[3] * 0.5;
    assert!(
        (page_cy - page_icon_cy).abs() < 1.5,
        "workspace status icon must be vertically centered in its card: card={page_rect:?} icon={page_icon:?}"
    );

    // 2. Left/Right moves the unmistakable cursor rail across columns, remembers
    // last_child (`t_working`), and Enter opens it.
    assert!(
        rt.find(&format!("overview-selected-rail-term-{t_working}"))
            .is_some()
    );
    rt.key(Key::Left.into());
    rt.frame(0.1);
    assert!(
        rt.find(&format!("overview-selected-rail-page-{page_id}"))
            .is_some()
    );
    assert!(
        rt.find(&format!("overview-selected-rail-term-{t_working}"))
            .is_none()
    );
    rt.key(Key::Right.into());
    rt.frame(0.1);
    assert!(
        rt.find(&format!("overview-selected-rail-term-{t_working}"))
            .is_some()
    );
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(t_working));

    // 3. Large 24-terminal forest stays 1:1 crisp and scrolls naturally vertically inside Overview.
    for _ in 0..21 {
        rt.state.add_terminal();
    }
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.2);
    assert!(rt.find("overview-tree-canvas").is_some());
    assert!(rt.find("overview-footer").is_none());
    let (canvas_rect, _) = rt.presented("overview-tree-canvas").unwrap();
    let (stage_rect, _) = rt.presented("overview-graph-card").unwrap();
    assert!(
        canvas_rect[3] > stage_rect[3],
        "24-terminal 1:1 forest should grow vertically and scroll naturally: canvas={canvas_rect:?} card={stage_rect:?}"
    );
    assert!(
        canvas_rect[2] <= stage_rect[2] + 1.0,
        "1:1 forest width must fit cleanly inside graph card without horizontal overflow: canvas={canvas_rect:?} card={stage_rect:?}"
    );

    // 4. Keyboard Down scrolling into an off-screen non-last terminal stops clear of the 20pt fade.
    rt.key(Key::Home.into());
    for _ in 0..4 {
        rt.frame(0.2);
    }
    let vp_rect = rt.presented("quick-list").unwrap().0;
    let vp_bottom = vp_rect[1] + vp_rect[3];
    let home_idx = match &rt.state.panel {
        crate::app::Panel::Overview {
            selected: Some(idx),
            ..
        } => *idx,
        _ => panic!("overview must remain open"),
    };
    let home_rect = rt.presented(&format!("switch-item-{home_idx}")).unwrap().0;
    let mut same_col_items: Vec<(usize, [f32; 4])> = rt
        .elements()
        .into_iter()
        .filter_map(|el| {
            let idx = el
                .key
                .as_deref()?
                .strip_prefix("switch-item-")?
                .parse()
                .ok()?;
            ((el.rect[0] - home_rect[0]).abs() < 2.0).then_some((idx, el.rect))
        })
        .collect();
    same_col_items.sort_by(|a, b| a.1[1].total_cmp(&b.1[1]));
    let col_len = same_col_items.len();
    let (target_idx, before_rect) = same_col_items
        .into_iter()
        .enumerate()
        .find_map(|(pos, (idx, r))| {
            (pos + 1 < col_len && r[1] + r[3] > vp_bottom).then_some((idx, r))
        })
        .expect("expected an off-screen non-last overview item below the viewport");
    let mut reached = false;
    for _ in 0..30 {
        let cur = match &rt.state.panel {
            crate::app::Panel::Overview {
                selected: Some(idx),
                ..
            } => *idx,
            _ => panic!("overview must remain open"),
        };
        if cur == target_idx {
            reached = true;
            break;
        }
        rt.key(Key::Down.into());
        rt.frame(0.2);
    }
    assert!(
        reached,
        "expected Down navigation to reach off-screen item {target_idx}"
    );
    for _ in 0..4 {
        rt.frame(0.2);
    }
    let (after_rect, _) = rt.presented(&format!("switch-item-{target_idx}")).unwrap();
    assert!(
        after_rect[1] + after_rect[3] < before_rect[1] + before_rect[3],
        "expected viewport to scroll up to reveal item {target_idx}: before={before_rect:?} after={after_rect:?}"
    );
    assert!(
        after_rect[1] + after_rect[3] <= vp_bottom - 20.0 + 1.0,
        "revealed overview item must clear 20pt bottom fade: item={after_rect:?} vp={vp_rect:?}"
    );
}

#[test]
fn idle_drawers_do_not_report_changed_on_repeated_polls() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.1);
    rt.update(|s, _| s.open_inbox());
    rt.frame(1.5);
    rt.frame(1.5);
    rt.update(|s, tx| {
        assert!(!s.poll_tools_and_network(5.0, tx));
        assert!(!s.poll_tools_and_network(6.5, tx));
        s.inspect_machine_in_overview("local");
        // First tick at a 1s boundary with no host traffic still reports no visible change.
        assert!(!s.poll_tools_and_network(8.0, tx));
        assert!(!s.poll_tools_and_network(9.5, tx));
    });
}

#[test]
fn connect_machine_shortcut_toggles_picker_and_overview_supports_attention_tab_and_plus() {
    use crate::app::Panel;
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.1);
    let connect_binding = crate::shortcuts::ShortcutAction::ConnectMachine.default_binding();
    let connect_key = KeyEvent {
        key: match connect_binding.key {
            crate::shortcuts::ShortcutKey::Char(ch) => Key::Text(ch.to_string()),
            _ => unreachable!(),
        },
        mods: rune::Mods {
            cmd: connect_binding.primary && cfg!(target_os = "macos"),
            ctrl: connect_binding.ctrl || (connect_binding.primary && !cfg!(target_os = "macos")),
            alt: connect_binding.alt,
            shift: connect_binding.shift,
            logo: false,
        },
    };
    rt.key(connect_key.clone());
    rt.frame(0.1);
    assert!(matches!(
        rt.state.control_modal,
        Some(app::ControlModal::ConnectPicker { .. })
    ));
    assert!(rt.state.in_control_mode());
    rt.key(connect_key);
    rt.frame(0.1);
    assert!(rt.state.control_modal.is_none());
    assert!(rt.state.overview_graph_open());

    // Add a second terminal with an attention state so Tab jumps to it cleanly in Overview.
    rt.update(|s, _| {
        s.close_panel();
        let first = s.focused_id().unwrap();
        s.add_terminal();
        let second = s.focused_id().unwrap();
        s.activate_terminal(first);
        s.session_mut(second)
            .unwrap()
            .disconnect(terminal::SessionStatus::Exited(Some(1)));
    });
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.1);
    assert!(rt.find("overview-connect-machine").is_some());
    assert!(rt.find("overview-connect-machine-header").is_none());
    rt.key(Key::Tab.into());
    rt.frame(0.1);
    let after_tab = match &rt.state.panel {
        Panel::Overview { selected, .. } => *selected,
        _ => None,
    };
    assert!(after_tab.is_some());

    press_button(&mut rt, "overview-connect-machine");
    rt.frame(0.1);
    assert!(matches!(
        rt.state.control_modal,
        Some(app::ControlModal::ConnectPicker { .. })
    ));
}

#[test]
fn control_mode_and_settings_open_opaque_without_fade_in() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.1);

    rt.update(|s, _| s.open_settings());
    rt.frame(0.016);
    let settings = rt.elements();
    let dialog = settings
        .iter()
        .find(|e| e.key.as_deref() == Some("dialog") && !e.exiting)
        .expect("settings dialog must render");
    assert!(
        dialog.opacity > 0.99,
        "settings dialog must open opaque, got opacity={}",
        dialog.opacity
    );
    rt.update(|s, _| s.close_panel());
    rt.frame(0.25);

    rt.update(|s, _| s.toggle_tools());
    rt.frame(0.016);
    let tools = rt.elements();
    let overview_detail = tools
        .iter()
        .find(|e| e.key.as_deref() == Some("dialog") && !e.exiting)
        .expect("control mode detail must render");
    assert!(
        overview_detail.opacity > 0.99,
        "control mode detail must open opaque, got opacity={}",
        overview_detail.opacity
    );
    rt.update(|s, _| s.toggle_tools());
    rt.frame(0.25);

    rt.update(|s, _| s.open_switcher());
    rt.frame(0.016);
    let overview = rt.elements();
    let overview_dialog = overview
        .iter()
        .find(|e| e.key.as_deref() == Some("dialog") && !e.exiting)
        .expect("overview dialog must render");
    assert!(
        overview_dialog.opacity > 0.99,
        "overview dialog must open opaque, got opacity={}",
        overview_dialog.opacity
    );
    rt.update(|s, _| s.close_panel());
}

#[test]
fn permissions_onboarding_blocks_pty_persists_checked_version_and_roundtrips_from_settings() {
    use crate::core::permissions::{
        PermissionId, PermissionPlatform, PermissionStatus, ProbeOutcome, SilentProbeSnapshot,
    };

    let mut state = state_with_terminal();
    state.permissions = crate::permissions::PermissionsRuntime::new(
        PermissionPlatform::MacOs,
        env!("CARGO_PKG_VERSION"),
        None,
        state.wake.clone(),
    );
    let mut rt = runtime(state);
    rt.frame(0.0);

    // 1. Simulate fresh macOS startup probe reporting Full Disk Access not enabled.
    let probe_effects = rt.state.permissions.core.start_silent_probe();
    assert_eq!(probe_effects.len(), 1);
    let open_effects = rt.state.permissions.core.on_silent_probe_finished(
        rt.state.permissions.core.probe_id(),
        SilentProbeSnapshot {
            items: vec![(PermissionId::FullDiskAccess, ProbeOutcome::NeedsSettings)],
        },
    );
    rt.state.apply_permission_effects(open_effects);
    rt.frame(0.2);

    assert!(matches!(
        rt.state.panel,
        app::Panel::Permissions { onboarding: true }
    ));
    assert!(rt.state.has_blocking_overlay());
    assert!(rt.find("perm-card-full-disk-access").is_some());
    assert!(rt.find("perm-folders-list").is_some());
    assert!(rt.find("perm-card-local-network").is_some());
    assert!(rt.find("perm-primary-action").is_some());
    assert!(rt.find("perm-skip").is_some());

    // 2. Deferring onboarding records checked version and closes cleanly back to terminal.
    press_button(&mut rt, "perm-skip");
    rt.frame(0.2);
    assert!(matches!(rt.state.panel, app::Panel::None));
    assert_eq!(
        rt.state.config.permissions_checked_version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );

    // 3. Permissions live in the left Settings navigation on macOS (not buried in Appearance).
    rt.update(|s, _| s.open_settings());
    rt.frame(0.2);
    assert!(rt.find("open-permissions").is_none());
    assert!(rt.find("open-notify-settings").is_none());
    assert!(rt.find("permissions-tab").is_some());
    assert!(rt.find("general-tab").is_some());
    press_button(&mut rt, "permissions-tab");
    rt.frame(0.2);
    assert!(matches!(
        &rt.state.panel,
        app::Panel::Settings(form) if form.tab == crate::manage::SettingsTab::Permissions
    ));
    assert!(rt.find("perm-card-full-disk-access").is_some());
    assert!(rt.find("perm-folders-list").is_some());
    assert!(rt.find("perm-card-local-network").is_some());

    // 4. Granting Full Disk Access updates live state inside Settings -> Permissions cleanly,
    //    and calling open_permissions(false) from the menu jumps straight to Settings -> Permissions.
    rt.state
        .permissions
        .core
        .apply_preview_states(&[(PermissionId::FullDiskAccess, PermissionStatus::Granted)]);
    rt.frame(0.2);
    assert!(rt.state.permissions.core.is_ready());
    assert!(matches!(
        &rt.state.panel,
        app::Panel::Settings(form) if form.tab == crate::manage::SettingsTab::Permissions
    ));
    rt.update(|s, _| {
        s.close_panel();
        s.open_permissions(false);
    });
    rt.frame(0.2);
    assert!(matches!(
        &rt.state.panel,
        app::Panel::Settings(form) if form.tab == crate::manage::SettingsTab::Permissions
    ));

    // 5. On non-macOS platforms, the macOS-exclusive Permissions tab is hidden from Settings.
    #[cfg(not(target_os = "macos"))]
    {
        rt.state.permissions = crate::permissions::PermissionsRuntime::new(
            PermissionPlatform::Linux,
            env!("CARGO_PKG_VERSION"),
            None,
            rt.state.wake.clone(),
        );
        rt.update(|s, _| s.settings_tab(crate::manage::SettingsTab::Appearance));
        rt.frame(0.2);
        assert!(rt.find("permissions-tab").is_none());
    }
}

#[cfg(unix)]
#[test]
fn attention_hub_and_inbox_open_centered_chime_on_transfers() {
    let mut state = state_with_terminal();
    let remote = config::Machine::ssh("Build 01", "ops@build01.invalid");
    let remote_id = remote.id.clone();
    state.config.upsert_machine(remote);
    state.opened_machines.insert(remote_id.clone());
    let first = state.focused_id().unwrap();
    state.add_terminal();
    let _second = state.focused_id().unwrap();
    state.activate_terminal(first);
    let machine_id = state.current_machine_id().to_owned();
    state.inbox.entries.push(crate::inbox::Entry {
        phase: crate::inbox::Phase::Received,
        unread: true,
        record: crate::inbox::Record {
            host: machine_id.clone(),
            machine: "Local".into(),
            file: retty_daemon::Transfer {
                id: retty_daemon::TransferId::new_v4(),
                name: "summary.txt".into(),
                bytes: 512,
                sha256: "a".repeat(64),
                created_at: 1,
            },
            received_at: Some(1),
        },
    });

    let mut rt = runtime(state);
    rt.set_viewport((1280., 800.), 1.);
    rt.frame(0.0);

    // 1. Both local and remote machines open the equal-height right-side inspector card.
    rt.update(|s, _| s.inspect_machine_in_overview(&machine_id));
    rt.frame(0.2);
    assert!(rt.find("overview-machine-detail").is_some());
    assert!(rt.find("local-machine-body").is_some());
    rt.update(|s, _| s.inspect_machine_in_overview(&remote_id));
    rt.frame(0.3);
    rt.frame(0.8);
    assert!(rt.find("overview-machine-detail").is_some());
    assert!(rt.find("overview-detail-divider").is_some());
    let (overlay_rect, _) = rt.presented("dialog").unwrap();
    assert!(
        (overlay_rect[2] - 1280.0).abs() < 2.0,
        "Control Mode must span full window width: {overlay_rect:?}"
    );

    // 2. Switching directly to Control Mode -> Files works via the 3-Tab header.
    press_button(&mut rt, "control-tab-inbox");
    rt.frame(1.1);
    rt.frame(1.8);
    assert!(rt.state.inbox_open());
    assert!(rt.state.inspected_machine().is_none());
    assert!(rt.find("inbox-source-strip").is_some());

    // 3. Opening remote file browser inside Files works via top-level mode switcher and returns cleanly to history.
    press_button(&mut rt, "inbox-mode-browse");
    rt.frame(2.9);
    assert!(rt.find("inbox-browse-local").is_some());
    press_button(&mut rt, "inbox-browse-local");
    rt.frame(3.0);
    assert!(rt.state.inbox.fetch_open);
    press_button(&mut rt, "inbox-mode-history");
    rt.frame(3.05);
    assert!(!rt.state.inbox.fetch_open);

    // 4. Non-PTY attention chimes honor notify_sound and CHIME_MIN_GAP_SECS rate limiting.
    rt.state.config.notify_sound = true;
    rt.state
        .inbox
        .queue_chime(crate::core::notify::AlertKind::Done);
    let kind = rt.state.inbox.take_chime().expect("queued transfer chime");
    rt.state.play_attention_chime(kind, 10.0);
    assert_eq!(rt.state.last_aux_chime_at, Some(10.0));
    rt.state.play_attention_chime(kind, 10.2);
    assert_eq!(rt.state.last_aux_chime_at, Some(10.0));
    rt.state.play_attention_chime(kind, 11.0);
    assert_eq!(rt.state.last_aux_chime_at, Some(11.0));
}

#[test]
fn issue_88_dual_plane_isolation_focus_invariants_resizable_card_help_and_telemetry() {
    use crate::app::{ControlModal, Panel};
    use crate::manage::SettingsTab;

    let mut state = state_with_terminal();
    let origin_page = state.active_page_id();
    let origin_focus = state.focused_id().unwrap();

    let mut gpu = config::Machine::ssh("GPU-A", "ops@gpu-a.invalid");
    gpu.share_network = true;
    let gpu_id = gpu.id.clone();
    let mut cpu = config::Machine::ssh("CPU-B", "ops@cpu-b.invalid");
    cpu.share_network = false;
    let cpu_id = cpu.id.clone();
    state.config.upsert_machine(gpu);
    state.config.upsert_machine(cpu);
    state.opened_machines.insert(gpu_id.clone());
    state.opened_machines.insert(cpu_id.clone());

    let mut rt = runtime(state);
    rt.set_viewport((1280., 800.), 1.);
    rt.frame(0.1);

    // 1. Work Mode local machine with 0 forwards shows NO top-right telemetry box.
    assert!(rt.find("work-machine-status").is_none());

    // 2. Every management modal mounts strictly ABOVE the opaque Control Mode surface (`dialog`),
    //    never exposes the underlying terminal, stays in Control Mode on cancel/save, and preserves Work Mode focus.
    rt.update(|s, _| s.open_connection_picker());
    rt.frame(0.2);
    assert!(
        rt.find("dialog").is_some(),
        "Control Mode backdrop must stay opaque"
    );
    assert!(
        rt.find("modal-dialog").is_some(),
        "ConnectPicker must render as nested modal"
    );
    assert!(rt.find("connect-group-saved").is_some());
    assert!(rt.find("add-machine").is_none());
    type_text(&mut rt, "root@fresh.example");
    rt.frame(0.2);
    // Omnibox raw SSH row appears FIRST (`switch-item-0`).
    let first_item = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("switch-item-0"))
        .expect("Omnibox direct SSH option must be first");
    assert!(
        first_item
            .label
            .as_deref()
            .is_some_and(|l| l.contains("root@fresh.example")),
        "expected raw SSH option first, got {:?}",
        first_item.label
    );
    rt.key(Key::Escape.into());
    rt.frame(0.2);
    assert!(rt.state.control_modal.is_none());
    assert!(rt.state.overview_graph_open());

    // Creating a workspace immediately in place + editing it in right inspector + spawning a terminal via in-card `+`
    // stays in Overview and keeps Work Mode focus.
    rt.update(|s, _| s.create_workspace_on(&gpu_id));
    rt.frame(0.2);
    assert!(rt.find("dialog").is_some());
    assert!(rt.find("modal-dialog").is_none());
    let train_page_id = rt.state.config.pages_of(&gpu_id).last().unwrap().id.clone();
    press_button(&mut rt, &format!("overview-title-{train_page_id}"));
    rt.frame(0.2);
    assert_eq!(rt.state.inspected_page(), Some(train_page_id.as_str()));
    rt.state.form_field(0).text = "Train".into();
    assert!(rt.state.save_page_form());
    rt.frame(0.2);
    assert!(rt.state.overview_graph_open());
    assert!(rt.state.control_modal.is_none());
    assert_eq!(rt.state.active_page_id(), origin_page);
    assert_eq!(rt.state.focused_id(), Some(origin_focus));

    assert!(
        rt.find(&format!("overview-page-add-term-{train_page_id}"))
            .is_some()
    );
    press_button(&mut rt, &format!("overview-page-add-term-{train_page_id}"));
    rt.frame(0.2);
    assert!(rt.state.overview_graph_open());
    assert_eq!(rt.state.active_page_id(), origin_page);
    assert_eq!(rt.state.focused_id(), Some(origin_focus));

    // 3. Control Mode top bar is 44px with 3 unified pill tabs only (no bottom underline).
    let (heading_rect, _) = rt.presented("panel-heading").unwrap();
    assert!(
        (heading_rect[3] - 44.0).abs() < 0.5,
        "heading={heading_rect:?}"
    );
    assert!(rt.find("control-tab-graph").is_some());
    assert!(rt.find("control-tab-graph-pill").is_some());
    assert!(rt.find("control-tab-graph-line").is_none());
    assert!(rt.find("control-tab-settings").is_some());
    assert!(rt.find("control-tab-notifications").is_none());

    // 4. Both local & remote cards open equal-height resizable side card & switch in-place.
    rt.update(|s, _| s.inspect_machine_in_overview("local"));
    rt.frame(0.1);
    assert!(rt.find("overview-machine-detail").is_some());
    assert!(rt.find("local-machine-body").is_some());

    press_button(&mut rt, &format!("overview-machine-card-{gpu_id}"));
    rt.frame(0.2);
    assert_eq!(rt.state.inspected_machine(), Some(gpu_id.as_str()));
    let (graph_rect, _) = rt.presented("overview-graph-card").unwrap();
    let (detail_rect, _) = rt.presented("overview-machine-detail").unwrap();
    assert!(
        (graph_rect[3] - detail_rect[3]).abs() < 1.0,
        "graph and detail cards must be equal height: graph={graph_rect:?} detail={detail_rect:?}"
    );
    // Dragging the split divider resizes the right card live and remembers ratio.
    let ratio_before = rt.state.overview_detail_ratio;
    let (dx, dy) = rt.find("overview-detail-divider").unwrap();
    rt.pointer_move(dx, dy);
    rt.pointer_down(dx, dy);
    rt.pointer_move(dx - 80.0, dy);
    rt.pointer_up(dx - 80.0, dy);
    rt.frame(0.2);
    assert!(
        rt.state.overview_detail_ratio > ratio_before + 0.03,
        "dragging divider left should widen right detail card: before={ratio_before} after={}",
        rt.state.overview_detail_ratio
    );
    // Clicking another remote machine switches right card in-place.
    press_button(&mut rt, &format!("overview-machine-card-{cpu_id}"));
    rt.frame(0.2);
    assert_eq!(rt.state.inspected_machine(), Some(cpu_id.as_str()));
    // Clicking blank canvas collapses right card without closing Overview.
    let (bx, by) = rt.find("overview-canvas-backdrop").unwrap();
    rt.pointer_move(bx, by);
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.2);
    assert!(rt.state.inspected_machine().is_none());
    assert!(rt.state.overview_graph_open());

    // 5. Settings left vertical navigation card includes Help / User Guide with live icon legends and no online docs button.
    press_button(&mut rt, "control-tab-settings");
    rt.frame(0.5);
    rt.frame(0.9);
    assert!(rt.find("settings-tabs").is_some());
    press_button(&mut rt, "help-tab");
    rt.frame(1.2);
    assert!(matches!(
        &rt.state.panel,
        Panel::Settings(form) if form.tab == SettingsTab::Help
    ));
    assert!(rt.find("help-guide").is_some());
    assert!(rt.find("help-open-docs").is_none());
    assert!(rt.find("help-card-principles").is_some());
    assert!(rt.find("help-card-philosophy").is_some());
    assert!(rt.find("help-card-legend").is_some());
    assert!(rt.find("help-legend-working").is_some());
    assert!(rt.find("help-legend-idle").is_some());

    // 6. Leaving Control Mode without selecting any terminal returns to exact prior Work Mode focus.
    rt.key(Key::Escape.into());
    rt.frame(0.2);
    assert!(matches!(rt.state.panel, Panel::None));
    assert_eq!(rt.state.active_page_id(), origin_page);
    assert_eq!(rt.state.focused_id(), Some(origin_focus));

    // 7. Remote Work Mode top-right telemetry separates proxy chip and pure numeric latency chip (no channel name).
    rt.update(|s, _| {
        s.select_page(&train_page_id);
        #[cfg(unix)]
        {
            let sid = s.focused_id().unwrap();
            use crate::network_state::{
                CachedTerminalNet, TerminalNetCapability, TerminalNetDriver, TerminalNetHealth,
                TerminalNetRequested, TerminalNetworkInfo,
            };
            s.net_ui.session_meta.insert(
                sid,
                CachedTerminalNet {
                    info: TerminalNetworkInfo {
                        requested: TerminalNetRequested::EnvOnly,
                        actual_driver: TerminalNetDriver::Env,
                        health: TerminalNetHealth::Working,
                        capability: TerminalNetCapability::DualStack,
                        reason: None,
                        upstream_port: Some(19000),
                        upstream_generation: 1,
                    },
                },
            );
        }
    });
    rt.frame(0.2);
    assert!(rt.find("work-machine-status").is_some());
    assert!(rt.find("work-status-net-chip").is_some());
    assert!(rt.find("work-status-net-mode").is_some());
    assert!(rt.find("work-status-latency-chip").is_some());
    assert!(rt.find("work-status-latency").is_some());
    assert!(rt.find("work-status-route").is_none());
    // Ensure reduce_motion turns off Overview flow animation cleanly.
    rt.update(|s, _| {
        s.config.reduce_motion = true;
        s.open_switcher();
    });
    rt.frame(0.2);
    assert!(rt.find("overview-flow-live").is_none());
    let _ = ControlModal::ConnectPicker {
        query: Box::new(rune::TextEdit::default()),
        selected_for: String::new(),
        selected: 0,
    };
}

#[test]
fn overview_workspace_drag_reorders_without_inspector_arrow_buttons() {
    let mut cfg = local_config();
    let local = cfg.machines[0].clone();
    let alpha = crate::config::WorkPage::new("Alpha", &local);
    let beta = crate::config::WorkPage::new("Beta", &local);
    let alpha_id = alpha.id.clone();
    let beta_id = beta.id.clone();
    cfg.pages.push(alpha);
    cfg.pages.push(beta);

    let mut state = AppState::with_config(cfg);
    state.open_switcher();
    state.inspect_page_in_overview(&alpha_id);
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.frame(0.2);

    // Arrow reorder buttons are gone; normal workspaces hide Blackboard until opted in via toggle.
    assert!(rt.find("inspector-page-up").is_none());
    assert!(rt.find("inspector-page-down").is_none());
    assert!(rt.find("workspace-tab-board").is_none());
    assert!(
        rt.find(&format!("overview-page-board-{alpha_id}"))
            .is_none()
    );
    assert!(rt.find("workspace-blackboard-toggle").is_some());
    // Opting in enables the Overview quick-entry pill and the compact "Open Board Tab" jump
    // without embedding the full Blackboard UI inside Control Mode.
    press_button(&mut rt, "workspace-blackboard-toggle");
    rt.frame(0.2);
    assert!(rt.find("workspace-tab-board").is_none());
    assert!(rt.find("workspace-open-board-tab").is_some());
    assert!(
        rt.find(&format!("overview-page-board-{alpha_id}"))
            .is_some()
    );
    assert!(rt.find(&format!("overview-page-board-{beta_id}")).is_none());

    // Drag Alpha downward on the left Overview Graph to swap it below Beta.
    let order = |s: &AppState| -> Vec<String> {
        s.config
            .pages
            .iter()
            .filter(|p| !p.is_root())
            .map(|p| p.id.clone())
            .collect()
    };
    assert_eq!(order(&rt.state), vec![alpha_id.clone(), beta_id.clone()]);

    let (x, y) = rt.find(&format!("overview-page-card-{alpha_id}")).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_move(x, y + 60.0);
    rt.pointer_up(x, y + 60.0);
    rt.frame(0.2);
    assert_eq!(order(&rt.state), vec![beta_id, alpha_id]);
}

#[cfg(unix)]
#[test]
fn workspace_blackboard_tab_loads_expands_renders_markdown_posts_and_clears() {
    use retty_daemon::{BoardLifecycle, BoardPostRequest, BoardTaskOp, Client};

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    let srv_sock = sock.clone();
    let server = thread::spawn(move || {
        let _ = retty_daemon::run_blocking(&srv_sock);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while Client::connect(&sock).is_err() {
        assert!(std::time::Instant::now() < deadline, "daemon did not start");
        thread::sleep(Duration::from_millis(10));
    }

    let mut cfg = local_config();
    cfg.persist_sessions = true;
    cfg.save(&dir.path().join("config.json")).unwrap();
    let page_id = cfg.pages[0].id.clone();

    // Seed the task and a rich Markdown message from an agent.
    {
        let mut c = Client::connect(&sock).unwrap();
        c.board_task(
            page_id.clone(),
            BoardTaskOp {
                to: Vec::new(),
                remove: false,
                body: Some("# Ship Blackboard\n- [x] Engine\n- [ ] UI".into()),
                actor: "human".into(),
                session_id: None,
                expect_rev: None,
                lock: Some(true),
                force: false,
            },
        )
        .unwrap();
        c.board_post(
            page_id.clone(),
            BoardPostRequest {
                from: "codex".into(),
                session_id: None,
                to: vec!["claude".into()],
                reply_to: None,
                refs: vec!["daemon/src/board.rs:42".into()],
                summary: "Ready for cross-review".into(),
                body: "## Findings\n> Checked lock order\n```rust\nlet ok = true;\n```".into(),
            },
        )
        .unwrap();
    }

    let connect_sock = sock.clone();
    let state = AppState::open(dir.path().to_path_buf(), || {
        remote::DaemonLink::connect(connect_sock.clone()).map(Some)
    });
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.update(|s, _| s.inspect_page_in_overview(&page_id));
    rt.frame(0.2);

    // Control Mode only shows Settings + Board Mode toggle (never the full Blackboard UI)
    // and performs zero unsolicited per-board fetch while disabled.
    assert!(!rt.state.workspace_blackboard_enabled(&page_id));
    assert!(rt.find("workspace-tab-board").is_none());
    assert!(rt.find("workspace-board-tab").is_none());
    assert!(rt.state.board_ui.snapshot.is_none());

    // Enable Board Mode via the opt-in toggle in Control Mode, then jump straight to the
    // Work Mode pinned Board Tab and wait for the live snapshot.
    press_button(&mut rt, "workspace-blackboard-toggle");
    rt.frame(0.1);
    assert!(rt.state.workspace_blackboard_enabled(&page_id));
    assert!(rt.find("workspace-tab-board").is_none());
    press_button(&mut rt, "workspace-open-board-tab");
    assert!(wait(&mut rt, |s| s.board_ui.snapshot.is_some()));
    rt.frame(0.2);
    assert!(rt.state.viewing_board());
    assert!(!rt.state.in_control_mode());
    assert!(rt.find("pinned-board-tab").is_some());
    assert!(rt.find("board-lifecycle-badge").is_some());
    assert!(rt.find("board-nav-rail").is_some());
    press_button(&mut rt, "board-section-task");
    rt.frame(0.15);
    assert!(rt.find("board-task-card").is_some());
    press_button(&mut rt, "board-section-discussion");
    rt.frame(0.15);

    let msg_seq = rt
        .state
        .board_ui
        .snapshot
        .as_ref()
        .unwrap()
        .messages
        .iter()
        .find(|m| m.from == "codex")
        .unwrap()
        .seq;
    // Short Markdown posts render directly without requiring an extra click to expand.
    assert!(rt.find(&format!("board-msg-detail-{msg_seq}")).is_some());
    assert!(rt.find(&format!("msg-{msg_seq}-md")).is_some());
    // Clicking the card header toggles collapse and expand cleanly.
    press_button(&mut rt, &format!("board-msg-toggle-{msg_seq}"));
    rt.frame(0.2);
    assert!(rt.find(&format!("board-msg-detail-{msg_seq}")).is_none());
    press_button(&mut rt, &format!("board-msg-toggle-{msg_seq}"));
    rt.frame(0.2);
    assert!(rt.find(&format!("board-msg-detail-{msg_seq}")).is_some());

    // Reply as human via composer and verify persistence.
    press_button(&mut rt, &format!("board-msg-reply-{msg_seq}"));
    rt.frame(0.1);
    assert_eq!(rt.state.board_ui.reply_to, Some(msg_seq));
    rt.update(|s, _| {
        s.board_composer_body_field().text = "Looks good, proceeding.".into();
    });
    rt.frame(0.1);
    press_button(&mut rt, "board-composer-send");
    assert!(wait(&mut rt, |s| {
        s.board_ui.snapshot.as_ref().is_some_and(|snap| {
            snap.messages
                .iter()
                .any(|m| m.summary == "Looks good, proceeding.")
        })
    }));

    // Delete the original codex message cleanly.
    rt.frame(0.2);
    press_button(&mut rt, &format!("board-msg-delete-{msg_seq}"));
    assert!(wait(&mut rt, |s| {
        s.board_ui
            .snapshot
            .as_ref()
            .is_some_and(|snap| !snap.messages.iter().any(|m| m.seq == msg_seq))
    }));

    // Pause, then clear board via inline confirmation.
    rt.frame(0.2);
    assert!(rt.find("board-pause").is_none());
    press_button(&mut rt, "board-more");
    rt.frame(0.1);
    press_button(&mut rt, "board-pause");
    assert!(wait(&mut rt, |s| {
        s.board_ui
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.lifecycle == BoardLifecycle::Paused)
    }));

    rt.frame(0.2);
    press_button(&mut rt, "board-clear");
    rt.frame(0.1);
    press_button(&mut rt, "board-clear-confirm-btn");
    assert!(wait(&mut rt, |s| {
        s.board_ui
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.total_messages == 0 && snap.task.is_none())
    }));

    if let Ok(mut c) = Client::connect(&sock) {
        let _ = c.shutdown(true);
    }
    let _ = server.join();
}

#[cfg(unix)]
#[test]
fn workspace_blackboard_archive_preview_export_and_delete() {
    use retty_daemon::{BoardPostRequest, BoardTaskOp, Client};

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    let srv_sock = sock.clone();
    let server = thread::spawn(move || {
        let _ = retty_daemon::run_blocking(&srv_sock);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while Client::connect(&sock).is_err() {
        assert!(std::time::Instant::now() < deadline, "daemon did not start");
        thread::sleep(Duration::from_millis(10));
    }

    let mut cfg = local_config();
    cfg.persist_sessions = true;
    cfg.save(&dir.path().join("config.json")).unwrap();
    let page_id = cfg.pages[0].id.clone();
    {
        let mut c = Client::connect(&sock).unwrap();
        c.board_task(
            page_id.clone(),
            BoardTaskOp {
                to: Vec::new(),
                remove: false,
                body: Some("Keep locked workspace rules.".into()),
                actor: "human".into(),
                session_id: None,
                expect_rev: None,
                lock: Some(true),
                force: false,
            },
        )
        .unwrap();
        c.board_post(
            page_id.clone(),
            BoardPostRequest {
                from: "codex".into(),
                session_id: None,
                to: vec!["all".into()],
                reply_to: None,
                refs: vec!["src/board.rs:1".into()],
                summary: "Archive and export verified".into(),
                body: "Exported Markdown includes the task and timeline.".into(),
            },
        )
        .unwrap();
    }

    let connect_sock = sock.clone();
    let state = AppState::open(dir.path().to_path_buf(), || {
        remote::DaemonLink::connect(connect_sock.clone()).map(Some)
    });
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.update(|s, _| s.inspect_page_in_overview(&page_id));
    rt.frame(0.2);

    press_button(&mut rt, "workspace-blackboard-toggle");
    rt.frame(0.1);
    press_button(&mut rt, "workspace-open-board-tab");
    assert!(wait(&mut rt, |s| s.board_ui.snapshot.is_some()));
    rt.frame(0.2);

    // Archive with optional label + keep_locked enabled.
    assert!(rt.find("board-archive").is_none());
    press_button(&mut rt, "board-more");
    rt.frame(0.1);
    press_button(&mut rt, "board-archive");
    rt.frame(0.1);
    rt.update(|s, _| {
        s.board_archive_label_field().text = "sprint-a".into();
    });
    press_button(&mut rt, "board-archive-keep-locked");
    rt.frame(0.1);
    press_button(&mut rt, "board-archive-confirm-btn");
    assert!(wait(&mut rt, |s| {
        s.board_ui.snapshot.as_ref().is_some_and(|snap| {
            snap.total_messages == 0
                && snap.task.as_ref().is_some_and(|p| p.locked)
                && snap.archives.len() == 1
        })
    }));
    let archive_id = rt.state.board_ui.snapshot.as_ref().unwrap().archives[0].clone();
    assert!(archive_id.contains("sprint-a"));

    // Open archive read-only preview from the Archives list.
    rt.frame(0.2);
    press_button(&mut rt, &format!("board-archive-open-{archive_id}"));
    assert!(wait(&mut rt, |s| {
        s.board_ui.viewing_archive.as_deref() == Some(archive_id.as_str())
            && s.board_ui
                .snapshot
                .as_ref()
                .is_some_and(|snap| snap.total_messages >= 1)
    }));
    rt.frame(0.2);
    assert!(rt.find("board-archive-banner").is_some());
    assert!(!rt.state.board_ui.watching());
    assert!(rt.find("board-composer").is_none());

    // Export archived snapshot directly to a Markdown file.
    let export_path = dir.path().join("exported-board.md");
    let export_clone = export_path.clone();
    let arch_for_export = archive_id.clone();
    rt.update(|s, _| {
        s.board_export_markdown(export_clone.clone(), Some(arch_for_export.clone()));
    });
    assert!(wait(&mut rt, |_| export_path.exists()));
    let md = std::fs::read_to_string(&export_path).unwrap();
    assert!(md.contains("Archive and export verified"));
    assert!(md.contains("## Task"));
    assert!(md.contains("## Timeline"));
    assert!(!md.contains("## Decisions"));
    assert!(md.contains("Keep locked workspace rules."));

    // Return to live board and delete the archive cleanly.
    press_button(&mut rt, "board-archive-back");
    assert!(wait(&mut rt, |s| {
        s.board_ui.viewing_archive.is_none()
            && s.board_ui
                .snapshot
                .as_ref()
                .is_some_and(|snap| snap.archives.len() == 1)
    }));
    rt.frame(0.2);
    press_button(&mut rt, &format!("board-archive-delete-{archive_id}"));
    assert!(wait(&mut rt, |s| {
        s.board_ui
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.archives.is_empty())
    }));

    if let Ok(mut c) = Client::connect(&sock) {
        let _ = c.shutdown(true);
    }
    let _ = server.join();
}

#[cfg(unix)]
#[test]
fn workspace_blackboard_live_roster_and_recipient_chips() {
    use retty_daemon::{
        BoardControlAction, BoardControlOp, BoardPostRequest, Client, CreateSpec, Size,
    };

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    let srv_sock = sock.clone();
    let server = thread::spawn(move || {
        let _ = retty_daemon::run_blocking(&srv_sock);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while Client::connect(&sock).is_err() {
        assert!(std::time::Instant::now() < deadline, "daemon did not start");
        thread::sleep(Duration::from_millis(10));
    }

    let mut cfg = local_config();
    cfg.persist_sessions = true;
    cfg.save(&dir.path().join("config.json")).unwrap();
    let page_id = cfg.pages[0].id.clone();

    let (otter_id, _mochi_id) = {
        let mut c = Client::connect(&sock).unwrap();
        let make_spec = |handle: &str| CreateSpec {
            cwd: Some(dir.path().to_path_buf()),
            size: Size { rows: 24, cols: 80 },
            shell: Some("/bin/sh".into()),
            args: Vec::new(),
            env: vec![
                ("RETTY_WORKSPACE_ID".into(), page_id.clone()),
                ("RETTY_HANDLE".into(), handle.into()),
                ("RETTY_HANDLE_MANUAL".into(), "1".into()),
            ],
            scrollback: None,
        };
        let s1 = c.create(make_spec("otter")).unwrap();
        let s2 = c.create(make_spec("mochi")).unwrap();
        assert_eq!(s1.handle.as_deref(), Some("otter"));
        assert_eq!(s2.handle.as_deref(), Some("mochi"));

        // Posting to an unknown recipient returns unknown_recipients + live active_members.
        let posted = c
            .board_post(
                page_id.clone(),
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: Some(s1.id.to_string()),
                    to: vec!["nobody".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Check roster warning".into(),
                    body: "Hello".into(),
                },
            )
            .unwrap();
        assert_eq!(posted.unknown_recipients, vec!["nobody".to_owned()]);
        assert!(posted.active_members.contains(&"otter".to_owned()));
        assert!(posted.active_members.contains(&"mochi".to_owned()));
        (s1.id, s2.id)
    };

    let connect_sock = sock.clone();
    let state = AppState::open(dir.path().to_path_buf(), || {
        remote::DaemonLink::connect(connect_sock.clone()).map(Some)
    });
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.update(|s, _| s.inspect_page_in_overview(&page_id));
    rt.frame(0.2);

    press_button(&mut rt, "workspace-blackboard-toggle");
    rt.frame(0.1);
    press_button(&mut rt, "workspace-open-board-tab");
    assert!(wait(&mut rt, |s| s.board_ui.snapshot.is_some()));
    rt.frame(0.2);

    assert!(rt.state.board_ui.watching());
    assert!(rt.state.board_ui.composer_to.text.is_empty());
    assert!(rt.find("board-to-chips").is_some());
    assert!(rt.find("board-notify-nobody").is_some());
    press_button(&mut rt, "board-section-members");
    rt.frame(0.2);
    assert!(rt.find("board-roster").is_some());
    assert!(rt.find("board-roster-member-otter").is_some());
    assert!(rt.find("board-roster-member-mochi").is_some());

    let mut reporter = Client::connect(&sock).unwrap();
    reporter
        .board_status(
            page_id.clone(),
            otter_id,
            Some(retty_daemon::BoardMemberStatus {
                agent: "Review Agent".into(),
                task: "Check roster updates".into(),
                state: retty_daemon::BoardActivity::Review,
            }),
        )
        .unwrap();
    assert!(wait(&mut rt, |s| s.board_ui.snapshot.as_ref().is_some_and(
        |snap| snap.members.iter().any(|m| m
            .status
            .as_ref()
            .is_some_and(|r| r.task == "Check roster updates"))
    )));
    assert!(rt.find("board-task-otter").is_some());
    press_button(&mut rt, "board-roster-member-mochi");
    rt.frame(0.1);
    assert_eq!(rt.state.board_ui.composer_to.text, "mochi");
    assert!(rt.find("board-composer-body").is_some());
    assert!(rt.find("board-to-chip-all").is_some());
    assert!(rt.find("board-to-chip-mochi").is_some());
    assert!(rt.find("board-notify-nobody").is_some());
    // Multi-select chips preserve explicit silence and broadcast choices.
    press_button(&mut rt, "board-to-chip-otter");
    rt.frame(0.1);
    assert_eq!(rt.state.board_ui.composer_to.text, "mochi,otter");
    press_button(&mut rt, "board-to-chip-all");
    rt.frame(0.1);
    assert_eq!(rt.state.board_ui.composer_to.text, "all");
    press_button(&mut rt, "board-to-chip-all");
    rt.frame(0.1);
    assert!(rt.state.board_ui.composer_to.text.is_empty());
    press_button(&mut rt, "board-to-chip-all");
    rt.frame(0.1);
    assert_eq!(rt.state.board_ui.composer_to.text, "all");

    // Live SetHandle on daemon updates the session handle without restarting PTY.
    {
        let mut c = Client::connect(&sock).unwrap();
        c.board_control(
            page_id.clone(),
            BoardControlOp {
                action: BoardControlAction::SetHandle {
                    target_session_id: otter_id.to_string(),
                    handle: "nebula".into(),
                },
                actor: "human".into(),
                session_id: Some(otter_id.to_string()),
                reason: None,
            },
        )
        .unwrap();
        let list = c.list().unwrap();
        let renamed = list.iter().find(|s| s.id == otter_id).unwrap();
        assert_eq!(renamed.handle.as_deref(), Some("nebula"));
    }
    // No refresh click needed, and the recipient draft stays intact.
    assert!(wait(&mut rt, |s| {
        s.board_ui.snapshot.as_ref().is_some_and(|snap| {
            snap.members
                .iter()
                .any(|m| m.handle == "nebula" && m.status.is_some())
                && !snap.members.iter().any(|m| m.handle == "otter")
        })
    }));
    rt.frame(0.2);
    assert_eq!(rt.state.board_ui.composer_to.text, "all");
    press_button(&mut rt, "board-section-members");
    rt.frame(0.15);
    assert!(rt.find("board-roster-member-nebula").is_some());
    press_button(&mut rt, "board-refresh");
    assert!(wait(&mut rt, |s| s.board_ui.watching()));
    // Switching back to a Terminal Tab keeps the active workspace's board watch alive so
    // terminal tab `@handle` & linkage status dots update in real time without polling.
    let term_id = rt.state.current_view().unwrap().tabs[0];
    rt.update(|s, _| s.activate_terminal(term_id));
    rt.frame(0.2);
    assert!(!rt.state.viewing_board());
    assert!(rt.state.board_ui.watching());
    reporter
        .board_status(page_id.clone(), otter_id, None)
        .unwrap();
    assert!(wait(&mut rt, |s| s.board_ui.watching()
        && s.board_ui
            .snapshot
            .as_ref()
            .unwrap()
            .members
            .iter()
            .all(|m| m.status.is_none())));
    // Turning Board Mode OFF cancels the per-board watch cleanly.
    rt.update(|s, _| s.set_workspace_blackboard_enabled(&page_id, false));
    rt.frame(0.2);
    assert!(!rt.state.board_ui.watching());

    if let Ok(mut c) = Client::connect(&sock) {
        let _ = c.shutdown(true);
    }
    let _ = server.join();
}

#[test]
fn overview_drag_reorders_machines_workspaces_and_terminals_with_live_ghost() {
    let mut cfg = local_config();
    let local = cfg.machines[0].clone();
    let gpu_a = config::Machine::ssh("GPU-A", "gpu-a.example.invalid");
    let offline_mid = config::Machine::ssh("Offline-Mid", "offline.example.invalid");
    let gpu_b = config::Machine::ssh("GPU-B", "gpu-b.example.invalid");
    let gpu_a_id = gpu_a.id.clone();
    let offline_id = offline_mid.id.clone();
    let gpu_b_id = gpu_b.id.clone();
    cfg.upsert_machine(gpu_a);
    cfg.upsert_machine(offline_mid);
    cfg.upsert_machine(gpu_b);

    let alpha = config::WorkPage::new("Alpha", &local);
    let beta = config::WorkPage::new("Beta", &local);
    let alpha_id = alpha.id.clone();
    let beta_id = beta.id.clone();
    cfg.pages.push(alpha);
    cfg.pages.push(beta);

    let mut state = AppState::with_config(cfg);
    state.opened_machines.insert(gpu_a_id.clone());
    state.opened_machines.insert(gpu_b_id.clone());
    state.select_page(&alpha_id);
    state.add_terminal();
    let t1 = state.focused_id().unwrap();
    state.add_terminal();
    let t2 = state.focused_id().unwrap();
    state.add_terminal();
    let t3 = state.focused_id().unwrap();
    state.open_switcher();

    let mut rt = runtime(state);
    rt.set_viewport((1280.0, 820.0), 1.0);
    rt.frame(0.0);
    rt.frame(0.2);

    // 1. Drag GPU-B upward past GPU-A (skipping hidden Offline-Mid) and verify live ghost renders.
    let ([mx, my, mw, mh], _) = rt
        .presented(&format!("overview-machine-card-{gpu_b_id}"))
        .unwrap();
    let ([_ax, ay, _, ah], _) = rt
        .presented(&format!("overview-machine-card-{gpu_a_id}"))
        .unwrap();
    let start_x = mx + mw * 0.35;
    let start_y = my + mh * 0.5;
    let target_y = ay + ah * 0.5 - 24.0;
    rt.pointer_move(start_x, start_y);
    rt.pointer_down(start_x, start_y);
    rt.pointer_move(start_x, target_y);
    rt.frame(0.05);
    assert!(
        rt.find("overview-drag-ghost").is_some(),
        "actively dragging a machine card should render its landing ghost slot"
    );
    rt.pointer_up(start_x, target_y);
    rt.frame(0.2);
    assert!(rt.find("overview-drag-ghost").is_none());
    let visible_order: Vec<String> = rt
        .state
        .config
        .machines
        .iter()
        .filter(|m| m.id != offline_id)
        .map(|m| m.id.clone())
        .collect();
    let pos_a = visible_order.iter().position(|id| id == &gpu_a_id).unwrap();
    let pos_b = visible_order.iter().position(|id| id == &gpu_b_id).unwrap();
    assert!(
        pos_b < pos_a,
        "GPU-B should reorder above GPU-A: {visible_order:?}"
    );

    // 2. Drag terminal t3 upward past t2 and t1 inside Alpha workspace.
    let ([tx3, ty3, tw3, th3], _) = rt
        .presented(&format!("overview-terminal-card-{t3}"))
        .unwrap();
    let ([_, ty1, _, th1], _) = rt
        .presented(&format!("overview-terminal-card-{t1}"))
        .unwrap();
    let t_start_x = tx3 + tw3 * 0.35;
    let t_start_y = ty3 + th3 * 0.5;
    let t_target_y = ty1 + th1 * 0.5 - 12.0;
    rt.pointer_move(t_start_x, t_start_y);
    rt.pointer_down(t_start_x, t_start_y);
    rt.pointer_move(t_start_x, t_target_y);
    rt.frame(0.05);
    assert!(
        rt.find("overview-drag-ghost").is_some(),
        "actively dragging a terminal card should render its landing ghost slot"
    );
    rt.pointer_up(t_start_x, t_target_y);
    rt.frame(0.2);
    assert_eq!(
        rt.state.pages.get(&alpha_id).unwrap().tabs,
        vec![t3, t1, t2]
    );

    // 3. Drag variable-height Alpha (3 terminals) downward past single-row Beta without jitter,
    // then drag Alpha cleanly back above Beta.
    let ([ax, ay, aw, ah], _) = rt
        .presented(&format!("overview-page-card-{alpha_id}"))
        .unwrap();
    let ([_, by, _, bh], _) = rt
        .presented(&format!("overview-page-card-{beta_id}"))
        .unwrap();
    rt.pointer_move(ax + aw * 0.35, ay + ah * 0.5);
    rt.pointer_down(ax + aw * 0.35, ay + ah * 0.5);
    rt.pointer_move(ax + aw * 0.35, by + bh * 0.5 + 16.0);
    rt.frame(0.05);
    assert!(rt.find("overview-drag-ghost").is_some());
    rt.pointer_up(ax + aw * 0.35, by + bh * 0.5 + 16.0);
    rt.frame(0.25);
    let page_order = |s: &AppState| -> Vec<String> {
        s.config
            .pages
            .iter()
            .filter(|p| !p.is_root())
            .map(|p| p.id.clone())
            .collect()
    };
    assert_eq!(
        page_order(&rt.state),
        vec![beta_id.clone(), alpha_id.clone()]
    );

    // 4. Plain click (<4px drag) on a draggable terminal card still opens that terminal cleanly.
    let ([tx2, ty2, tw2, th2], _) = rt
        .presented(&format!("overview-terminal-card-{t2}"))
        .unwrap();
    rt.pointer_down(tx2 + tw2 * 0.35, ty2 + th2 * 0.5);
    rt.pointer_up(tx2 + tw2 * 0.35, ty2 + th2 * 0.5);
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(t2));
    assert!(!rt.state.in_control_mode());
}

#[cfg(unix)]
#[test]
fn unconnected_machine_on_overview_can_reconnect_or_disconnect_cleanly() {
    use crate::core::host_lifecycle::HostPhase;

    let mut cfg = local_config();
    let remote = config::Machine::ssh("Broken-Box", "broken.example.invalid");
    let host_id = remote.id.clone();
    cfg.upsert_machine(remote);

    let mut state = AppState::with_config(cfg);
    // Simulate a machine added to Overview whose SSH connection failed (stays Idle & offline).
    state.opened_machines.insert(host_id.clone());
    state
        .hosts
        .set_host_error_for_test(&host_id, "Connection refused");
    state.open_switcher();
    state.inspect_machine_in_overview(&host_id);

    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.frame(0.2);
    assert_eq!(rt.state.host_phase(&host_id), HostPhase::Idle);
    assert!(rt.find(&format!("overview-machine-{host_id}")).is_some());
    assert!(
        rt.find("tools-reattach").is_some(),
        "failed/unconnected remote machine should offer Reconnect"
    );
    assert!(
        rt.find("tools-disconnect").is_some(),
        "failed/unconnected remote machine should offer Disconnect to leave Overview"
    );

    // Clicking Disconnect clears opened state & error and removes the machine from Overview graph.
    press_button(&mut rt, "tools-disconnect");
    rt.frame(0.2);
    assert!(!rt.state.opened_machines.contains(&host_id));
    assert_eq!(rt.state.host_phase(&host_id), HostPhase::Idle);
    assert!(rt.state.hosts.last_host_error_for(&host_id).is_none());
    assert!(rt.find(&format!("overview-machine-{host_id}")).is_none());
    assert!(
        rt.state.config.machine(&host_id).is_some(),
        "disconnecting must keep the saved server entry intact"
    );
}
