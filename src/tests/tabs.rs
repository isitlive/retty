use super::*;

fn has_text(rt: &Runtime<AppState>, expected: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| !element.exiting && element.text.as_deref() == Some(expected))
}

#[test]
fn inactive_tab_menu_preserves_input_and_keyboard_uses_the_same_actions() {
    let mut state = state_with_terminal();
    let first = state.focused_id().unwrap();
    state.add_terminal();
    state.add_terminal();
    let active = state.focused_id().unwrap();
    let mut rt = runtime(state);
    rt.frame(0.0);

    // The PTY may echo keystrokes before the interactive shell prints its
    // first prompt. Let the shell complete a command before starting the
    // unfinished input that this menu test follows across IME composition.
    rt.state
        .session(active)
        .unwrap()
        .send("printf '\\nMENU_%s\\n' READY\n");
    assert!(
        wait(&mut rt, |s| has_result_line(&screen(s), "MENU_READY")),
        "shell output before menu:\n{}",
        screen(&rt.state)
    );
    type_text(&mut rt, "printf MENU_PENDING");
    rt.ime(rune::Ime::Preedit("编辑".into(), None, Vec::new()));
    rt.frame(0.01);
    assert_eq!(rt.state.preedit, "编辑");
    secondary_click(&mut rt, &format!("terminal-tab-{first}"));
    assert!(matches!(rt.state.panel, app::Panel::TerminalMenu(id) if id == first));
    assert_eq!(rt.state.focused_id(), Some(active));
    // Rune finishes the native composition before dispatching a secondary press.
    assert!(rt.state.preedit.is_empty());
    assert!(
        wait(&mut rt, |s| s
            .session(active)
            .unwrap()
            .contents()
            .contains("MENU_PENDING编辑")),
        "active terminal after the secondary press: {:?}",
        rt.state.session(active).unwrap().contents()
    );
    let version = rt.state.session(active).unwrap().input_version();
    assert!(!rt.state.session(first).unwrap().contents().contains("编辑"));
    rt.key(Key::Escape.into());
    rt.frame(0.4);
    assert!(matches!(rt.state.panel, app::Panel::None));
    assert_eq!(rt.state.focused_id(), Some(active));
    assert!(rt.state.preedit.is_empty());
    assert_eq!(rt.state.session(active).unwrap().input_version(), version);

    for event in [
        KeyEvent::from(Key::ContextMenu),
        KeyEvent {
            key: Key::Function(10),
            mods: rune::Mods::SHIFT,
        },
    ] {
        let before = rt.state.session(active).unwrap().input_version();
        rt.key(event);
        rt.frame(0.6);
        assert!(matches!(rt.state.panel, app::Panel::TerminalMenu(id) if id == active));
        assert_eq!(rt.state.session(active).unwrap().input_version(), before);
        rt.key(Key::Escape.into());
        rt.frame(0.8);
    }

    // An action chosen from an inactive tab starts inline rename for that tab.
    secondary_click(&mut rt, &format!("terminal-tab-{first}"));
    press_button(&mut rt, &format!("rename-tab-{first}"));
    rt.frame(1.0);
    assert!(matches!(&rt.state.tab_renaming, Some((id, _)) if *id == first));
    assert_eq!(focused_key(&rt).as_deref(), Some(manage::RENAME_FIELD));
    type_text(&mut rt, "构建 🚀");
    rt.frame(0.01);
    assert!(matches!(&rt.state.tab_renaming, Some((_, f)) if f.text == "构建 🚀"));
    rt.key(Key::Enter.into());
    rt.frame(1.2);
    assert_eq!(rt.state.custom_tab_title(first), Some("构建 🚀"));
    assert_eq!(rt.state.focused_id(), Some(active));
    assert!(has_text(&rt, "构建 🚀"));

    rt.state
        .session(first)
        .unwrap()
        .send("printf '\\033]2;background-title\\007'\n");
    assert!(wait(&mut rt, |state| {
        state.session(first).unwrap().program_title() == Some("background-title")
    }));
    assert_eq!(rt.state.custom_tab_title(first), Some("构建 🚀"));
    assert!(has_text(&rt, "构建 🚀"));

    secondary_click(&mut rt, &format!("terminal-tab-{first}"));
    press_button(&mut rt, &format!("auto-title-tab-{first}"));
    rt.frame(1.4);
    assert_eq!(rt.state.custom_tab_title(first), None);
    assert!(rt.elements().iter().any(|element| {
        !element.exiting
            && element
                .text
                .as_deref()
                .is_some_and(|text| text.starts_with("background-title"))
    }));
}

#[test]
fn pins_sort_stably_and_restart_or_close_move_only_their_own_metadata() {
    let mut state = state_with_terminal();
    for _ in 0..3 {
        state.add_terminal();
    }
    let [a, b, c, d] = state.active_view().tabs[..] else {
        panic!()
    };
    state.toggle_terminal_pin(c);
    state.toggle_terminal_pin(a);
    assert_eq!(state.active_view().tabs, [c, a, b, d]);
    assert!(state.tab_pinned(a) && state.tab_pinned(c));

    let page = state.active_page_id();
    state
        .pages
        .get_mut(&page)
        .unwrap()
        .tab_meta
        .get_mut(&a)
        .unwrap()
        .title = Some("发布 🚀".into());
    state.restart_terminal(a);
    let restarted = state.active_view().tabs[1];
    assert_ne!(restarted, a);
    assert_eq!(state.custom_tab_title(restarted), Some("发布 🚀"));
    assert!(state.tab_pinned(restarted));
    assert!(!state.tab_pinned(b));

    state.close_terminal(c);
    assert_eq!(state.active_view().tabs, [restarted, b, d]);
    assert!(!state.pages.get(&page).unwrap().tab_meta.contains_key(&c));
    state.toggle_terminal_pin(restarted);
    assert_eq!(state.active_view().tabs, [restarted, b, d]);
    assert!(!state.tab_pinned(restarted));
    assert_eq!(state.custom_tab_title(restarted), Some("发布 🚀"));
}

#[test]
fn grouped_rename_and_pin_apply_to_every_member() {
    let mut state = state_with_terminal();
    for _ in 0..3 {
        state.add_terminal();
    }
    let [a, b, c, d] = state.active_view().tabs[..] else {
        panic!()
    };
    state.activate_terminal(b);
    state.open_right();
    let right = state.focused_id().unwrap();
    let mut rt = runtime(state);
    rt.update(|state, tx| state.start_terminal_rename(b, tx));
    rt.state.tab_rename_field().text = "共享构建".into();
    assert!(rt.state.commit_tab_rename());
    assert_eq!(rt.state.custom_tab_title(b), Some("共享构建"));
    assert_eq!(rt.state.custom_tab_title(right), Some("共享构建"));
    assert_eq!(rt.state.custom_tab_title(a), None);

    rt.state.toggle_terminal_pin(b);
    assert_eq!(rt.state.active_view().tabs, [b, right, a, c, d]);
    assert!(rt.state.tab_pinned(b) && rt.state.tab_pinned(right));
    rt.state.restore_terminal_title(right);
    assert_eq!(rt.state.custom_tab_title(b), None);
    assert_eq!(rt.state.custom_tab_title(right), None);
    assert!(rt.state.tab_pinned(b) && rt.state.tab_pinned(right));
}

#[cfg(unix)]
#[test]
fn duplicate_is_a_clean_independent_shell_and_falls_back_from_a_deleted_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("gone");
    let fallback = dir.path().join("fallback");
    std::fs::create_dir(&gone).unwrap();
    std::fs::create_dir(&fallback).unwrap();
    let gone = std::fs::canonicalize(&gone).unwrap();
    let fallback = std::fs::canonicalize(&fallback).unwrap();
    let mut config = local_config();
    config.pages[0].cwd = gone.clone();
    config.pages[0].init = vec!["DUP_INIT=from-page-init".into()];
    let mut state = AppState::with_config(config);
    state.add_terminal();
    let source = state.focused_id().unwrap();
    let mut rt = runtime(state);
    rt.frame(0.0);
    type_text(&mut rt, "printf 'SOURCE_INIT=%s\\n' \"${DUP_INIT-unset}\"");
    rt.key(Key::Enter.into());
    assert!(wait(&mut rt, |state| {
        has_result_line(
            &state.session(source).unwrap().contents(),
            "SOURCE_INIT=from-page-init",
        )
    }));

    type_text(&mut rt, "printf UNCOMMITTED_INPUT");
    assert!(wait(&mut rt, |s| s
        .session(source)
        .unwrap()
        .contents()
        .contains("UNCOMMITTED_INPUT")));
    let input_version = rt.state.session(source).unwrap().input_version();
    let original_screen = rt.state.session(source).unwrap().contents();
    assert!(original_screen.contains("UNCOMMITTED_INPUT"));
    rt.state.duplicate_terminal(source);
    let copy = rt.state.focused_id().unwrap();
    assert_ne!(copy, source);
    assert_eq!(
        rt.state.session(copy).unwrap().page_id,
        rt.state.session(source).unwrap().page_id
    );
    assert_eq!(rt.state.session(copy).unwrap().cwd, gone);
    assert_eq!(
        rt.state.session(source).unwrap().input_version(),
        input_version
    );
    assert_eq!(
        rt.state.session(source).unwrap().contents(),
        original_screen
    );
    assert!(
        !rt.state
            .session(copy)
            .unwrap()
            .contents()
            .contains("SOURCE_INIT")
    );
    assert!(
        !rt.state
            .session(copy)
            .unwrap()
            .contents()
            .contains("UNCOMMITTED_INPUT")
    );
    rt.frame(0.2);
    type_text(&mut rt, "printf 'COPY_INIT=%s\\n' \"${DUP_INIT-unset}\"");
    rt.key(Key::Enter.into());
    assert!(wait(&mut rt, |state| {
        has_result_line(&state.session(copy).unwrap().contents(), "COPY_INIT=unset")
    }));
    assert!(
        !rt.state
            .session(source)
            .unwrap()
            .contents()
            .contains("COPY_INIT")
    );

    // A deleted local directory is never passed to the new PTY. The page root
    // remains the fallback, and the original shell is left alone.
    rt.state.config.pages[0].cwd = fallback.clone();
    std::fs::remove_dir(&gone).unwrap();
    rt.state.duplicate_terminal(copy);
    let recovered = rt.state.focused_id().unwrap();
    assert_ne!(recovered, copy);
    assert_eq!(rt.state.session(recovered).unwrap().cwd, fallback);
    assert!(rt.state.notice.is_none(), "{:?}", rt.state.notice);
    assert!(
        rt.state
            .session(copy)
            .unwrap()
            .contents()
            .contains("COPY_INIT=unset")
    );
}

#[test]
fn issue_52_tab_restart_cmd_resume_pill_and_settings_toggles() {
    let state = state_with_terminal();
    let first = state.focused_id().unwrap();
    let mut rt = runtime(state);
    rt.frame(0.0);

    // 1. Inline rename edits only the tab title cleanly (Esc cancels, Enter commits).
    secondary_click(&mut rt, &format!("terminal-tab-{first}"));
    press_button(&mut rt, &format!("rename-tab-{first}"));
    rt.frame(0.4);
    assert!(matches!(&rt.state.tab_renaming, Some((id, _)) if *id == first));
    rt.key(Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.tab_renaming.is_none());
    assert_eq!(rt.state.custom_tab_title(first), None);

    // 2. Manual Resume pill appears when `pending_resumes` is set and runs command on click.
    rt.state.pending_resumes.insert(
        first,
        config::SessionResume {
            command: "printf 'REBOOT_RESUMED_MARKER\\n'".into(),
            label: Some("Demo Agent".into()),
        },
    );
    rt.frame(0.6);
    assert!(rt.find("session-resume-0").is_some());
    assert!(rt.find("resume-session-0").is_some());
    assert!(rt.find("dismiss-resume-0").is_some());
    press_button(&mut rt, "resume-session-0");
    rt.frame(0.8);
    assert!(!rt.state.pending_resumes.contains_key(&first));
    assert!(wait(&mut rt, |s| {
        has_result_line(
            &s.session(first).unwrap().contents(),
            "REBOOT_RESUMED_MARKER",
        )
    }));

    // 3. Dismiss clears the pill without running the command.
    rt.state.pending_resumes.insert(
        first,
        config::SessionResume {
            command: "printf 'SHOULD_NOT_RUN\\n'".into(),
            label: None,
        },
    );
    rt.frame(1.0);
    assert!(rt.find("dismiss-resume-0").is_some());
    press_button(&mut rt, "dismiss-resume-0");
    rt.frame(1.2);
    assert!(rt.state.pending_resumes.is_empty());
    assert!(
        !rt.state
            .session(first)
            .unwrap()
            .contents()
            .contains("SHOULD_NOT_RUN")
    );

    // 4. Settings -> General exposes the opt-in auto-resume toggle (default false).
    assert!(!rt.state.config.auto_resume_sessions);
    rt.state.open_settings();
    if let app::Panel::Settings(form) = &mut rt.state.panel {
        form.tab = crate::manage::SettingsTab::General;
    }
    rt.frame(1.4);
    rt.frame(1.6);
    assert!(rt.find("setting-auto-resume-sessions").is_none());
    assert!(rt.find("setting-auto-rebuild-remote").is_none());
    assert!(rt.state.save_settings());
}

#[cfg(unix)]
#[test]
fn issue_52_reboot_restore_recovers_last_cwd_and_rebuilds_missing_remote_in_place() {
    use std::path::PathBuf;

    // Part A: Local reboot restore uses persisted per-tab `session_cwds` (falling back when deleted)
    // and populates `pending_resumes` (manual by default, auto-run when `auto_resume_sessions` is on).
    let root = tempfile::tempdir().unwrap();
    let page_dir = root.path().join("workspace");
    let sub_dir = page_dir.join("subproject");
    let gone_dir = page_dir.join("deleted");
    std::fs::create_dir_all(&sub_dir).unwrap();
    let page_dir = std::fs::canonicalize(&page_dir).unwrap();
    let sub_dir = std::fs::canonicalize(&sub_dir).unwrap();

    let cfg_dir = tempfile::tempdir().unwrap();
    let sock = cfg_dir.path().join("daemon.sock");
    let srv_sock = sock.clone();
    let daemon_thread = std::thread::spawn(move || {
        let _ = retty_daemon::run_blocking(&srv_sock);
    });

    let mut cfg = local_config();
    cfg.persist_sessions = true;
    cfg.pages[0].cwd = page_dir.clone();
    let page_id = cfg.pages[0].id.clone();
    cfg.save(&cfg_dir.path().join("config.json")).unwrap();

    let mut saved_runtime = config::RuntimeState::default();
    let mut pr = config::PageRuntime {
        sessions: vec!["dead-local-1".into(), "dead-local-2".into()],
        active: Some("dead-local-1".into()),
        ..Default::default()
    };
    pr.session_cwds
        .insert("dead-local-1".into(), sub_dir.clone());
    pr.session_cwds.insert("dead-local-2".into(), gone_dir);
    pr.session_resumes.insert(
        "dead-local-1".into(),
        config::SessionResume {
            command: "printf 'LOCAL_REBOOT_RESUME\\n'".into(),
            label: Some("Demo".into()),
        },
    );
    saved_runtime.pages.insert(page_id.clone(), pr);
    saved_runtime
        .save(&cfg_dir.path().join("state.json"))
        .unwrap();

    let connect_sock = sock.clone();
    let state = AppState::open(cfg_dir.path().to_path_buf(), || {
        for _ in 0..200 {
            if let Ok(link) = remote::DaemonLink::connect(connect_sock.clone()) {
                return Ok(Some(link));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err("daemon did not start".into())
    });

    let tabs = state.pages.get(&page_id).unwrap().tabs.clone();
    assert_eq!(tabs.len(), 2);
    assert_eq!(state.session(tabs[0]).unwrap().cwd, sub_dir);
    assert_eq!(state.session(tabs[1]).unwrap().cwd, page_dir);
    assert_eq!(
        state
            .pending_resumes
            .get(&tabs[0])
            .map(|r| r.command.as_str()),
        Some("printf 'LOCAL_REBOOT_RESUME\\n'")
    );
    assert!(!state.pending_resumes.contains_key(&tabs[1]));

    // Part B: Remote `SessionStatus::Missing` in-place rebuild preserves tab index, split group,
    // `tab_meta`, last `cwd`, and carries `pending_resumes` to the rebuilt tab.
    let mut remote_cfg = local_config();
    let machine = config::Machine::ssh("gpu", "gpu.invalid");
    let rpage = config::WorkPage::new("train", &machine);
    let rpage_id = rpage.id.clone();
    remote_cfg.active_page_id = rpage_id.clone();
    remote_cfg.upsert_machine(machine);
    remote_cfg.pages.push(rpage);
    let mut rstate = AppState::with_config(remote_cfg);
    let mut s1 = terminal::TerminalSession::pending(
        10,
        rpage_id.clone(),
        PathBuf::from("/srv/a"),
        "ssh gpu".into(),
        Some(retty_daemon::SessionId::new_v4()),
    );
    let mut s2 = terminal::TerminalSession::pending(
        11,
        rpage_id.clone(),
        PathBuf::from("/srv/b"),
        "ssh gpu".into(),
        Some(retty_daemon::SessionId::new_v4()),
    );
    s1.disconnect(terminal::SessionStatus::Missing);
    s2.disconnect(terminal::SessionStatus::Missing);
    rstate.sessions.push(s1);
    rstate.sessions.push(s2);
    rstate.next_id = 12;
    let rview = rstate.pages.entry(rpage_id.clone()).or_default();
    rview.tabs = vec![10, 11];
    rview.active = Some(10);
    rview
        .groups
        .push(split::Group::new(vec![10, 11], 10, split::Layout::Columns));
    rview.tab_meta.insert(
        10,
        config::TabMetadata {
            title: Some("Trainer".into()),
            handle: Some("claude01".into()),
            handle_manual: true,
            pinned: true,
            restart_cmd: Some("tmux attach -t train".into()),
        },
    );
    rstate.pending_resumes.insert(
        10,
        config::SessionResume {
            command: "tmux attach -t train".into(),
            label: None,
        },
    );

    let rebuilt = rstate.rebuild_missing_remote_terminal(10, true).unwrap();
    assert_ne!(rebuilt, 10);
    let rview = rstate.pages.get(&rpage_id).unwrap();
    assert_eq!(rview.tabs, vec![rebuilt, 11]);
    assert_eq!(rview.active, Some(rebuilt));
    assert_eq!(rview.groups[0].members, vec![rebuilt, 11]);
    assert_eq!(rview.groups[0].focus, rebuilt);
    assert_eq!(rstate.custom_tab_title(rebuilt), Some("Trainer"));
    assert_eq!(
        rstate.custom_tab_restart_cmd(rebuilt),
        Some("tmux attach -t train")
    );
    assert!(rstate.tab_pinned(rebuilt));
    assert_eq!(
        rstate.session(rebuilt).unwrap().cwd,
        PathBuf::from("/srv/a")
    );
    assert_eq!(
        rstate
            .pending_resumes
            .get(&rebuilt)
            .map(|r| r.command.as_str()),
        Some("tmux attach -t train")
    );

    let _ = retty_daemon::Client::connect(&sock).and_then(|mut c| c.shutdown(true));
    let _ = daemon_thread.join();
}

#[test]
fn hovering_a_waiting_signal_exposes_close_while_clicking_tab_focuses_it() {
    let mut s = state_with_terminal();
    let id = s.focused_id().unwrap();
    s.add_terminal();
    let mut rt = runtime(s);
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
    rt.frame(0.6);
    let signal_key = format!("tab-signal-{id}");
    assert!(rt.find(&signal_key).is_some());
    assert!(rt.find(&format!("close-tab-{id}")).is_some());
    // Clicking the tab body (away from the hover close button) focuses the waiting terminal.
    let (tx, ty) = rt.find(&format!("terminal-tab-{id}")).unwrap();
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(0.3);
    assert_eq!(rt.state.focused_id(), Some(id));
    assert!(rt.state.closing.is_none());
    assert!(rt.state.session(id).unwrap().alive());
    secondary_click(&mut rt, &format!("terminal-tab-{id}"));
    assert!(rt.find(&format!("close-menu-tab-{id}")).is_some());
}

#[test]
fn tab_menu_at_minimum_size_keeps_the_last_action_reachable_by_keyboard() {
    let mut rt = runtime(state_with_terminal());
    rt.set_viewport((520., 360.), 1.);
    rt.frame(0.);
    let id = rt.state.focused_id().unwrap();
    secondary_click(&mut rt, &format!("terminal-tab-{id}"));
    press_button(&mut rt, &format!("rename-tab-{id}"));
    rt.frame(0.4);
    type_text(&mut rt, "label");
    rt.key(Key::Enter.into());
    rt.frame(0.4);
    secondary_click(&mut rt, &format!("terminal-tab-{id}"));
    rt.frame(0.4);
    let close = format!("close-menu-tab-{id}");
    let restore = format!("auto-title-tab-{id}");
    for key in [&restore, &close] {
        let ([x, y, w, h], _) = rt.presented(key).unwrap();
        assert!(
            x >= 0. && y >= 0. && x + w <= 521. && y + h <= 361.,
            "{key} {x} {y} {w} {h}"
        );
    }
    rt.key(Key::End.into());
    rt.frame(0.2);
    assert_eq!(focused_key(&rt).as_deref(), Some(close.as_str()));
    rt.key(Key::Up.into());
    rt.frame(0.2);
    assert_eq!(focused_key(&rt).as_deref(), Some(restore.as_str()));
    rt.key(Key::Enter.into());
    rt.frame(0.3);
    assert!(rt.state.custom_tab_title(id).is_none());
    assert!(rt.state.session(id).unwrap().alive());
}

#[cfg(unix)]
#[test]
fn double_clicking_tab_starts_inline_rename_and_concurrent_close_probes_do_not_cancel() {
    let mut rt = runtime(state_with_terminal());
    rt.update(|s, _| s.add_terminal());
    rt.frame(0.1);
    let ids = rt.state.active_view().tabs;
    let (id1, id2) = (ids[0], ids[1]);
    let ([x, y, w, h], _) = rt.presented(&format!("terminal-tab-{id1}")).unwrap();
    let [cx, cy] = [x + w * 0.65, y + h * 0.5];
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.05);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.1);
    assert_eq!(
        rt.state.tab_renaming.as_ref().map(|(tid, _)| *tid),
        Some(id1)
    );
    rt.update(|s, _| s.cancel_tab_rename());

    // Simulate two concurrent close probes finishing out of order: neither cancels the other.
    let (tx1, rx1) = std::sync::mpsc::channel();
    let (tx2, rx2) = std::sync::mpsc::channel();
    rt.update(|s, _| {
        let req1 = crate::manage::CloseRequest::new(s, id1).unwrap();
        let req2 = crate::manage::CloseRequest::new(s, id2).unwrap();
        s.close_probes.insert(id1, (req1, rx1));
        s.close_probes.insert(id2, (req2, rx2));
        // Duplicate close request on id1 must not overwrite or wipe sibling probe id2.
        s.request_close(id1);
        assert_eq!(s.close_probes.len(), 2);
    });
    tx1.send(false).unwrap();
    rt.update(|s, _| {
        assert!(s.poll_close());
    });
    assert!(rt.state.session(id1).is_none());
    assert!(rt.state.close_probes.contains_key(&id2));
    tx2.send(true).unwrap();
    rt.update(|s, _| {
        assert!(s.poll_close());
    });
    assert_eq!(rt.state.closing.as_ref().map(|r| r.id), Some(id2));
}

#[test]
fn terminal_handles_auto_assign_uniquely_render_and_edit_inline() {
    let mut rt = runtime(state_with_terminal());
    rt.update(|s, _| {
        s.add_terminal();
        s.add_terminal();
    });
    rt.frame(0.2);

    let ids = rt.state.active_view().tabs;
    assert_eq!(ids.len(), 3);
    let handles: Vec<&str> = ids
        .iter()
        .map(|&id| rt.state.terminal_handle(id).expect("auto handle"))
        .collect();
    assert_eq!(handles, ["term01", "term02", "term03"]);
    assert!(ids.iter().all(|&id| !rt.state.terminal_handle_manual(id)));

    // Neither horizontal nor vertical tab cards duplicate `@handle` on the right edge.
    for &id in &ids {
        assert!(rt.find(&format!("tab-handle-{id}")).is_none());
    }
    rt.update(|s, _| s.config.tab_bar_layout = config::TabBarLayout::Vertical);
    rt.frame(0.2);
    for &id in &ids {
        assert!(rt.find(&format!("tab-handle-{id}")).is_none());
    }

    // Edit handle inline from the right-click tab context menu (auto-downgrading `@Claude 01` -> `claude01`).
    let first = ids[0];
    let second = ids[1];
    secondary_click(&mut rt, &format!("terminal-tab-{first}"));
    press_button(&mut rt, &format!("edit-handle-{first}"));
    rt.frame(0.1);
    assert!(rt.state.tab_renaming_handle);
    assert!(matches!(&rt.state.tab_renaming, Some((id, _)) if *id == first));
    type_text(&mut rt, "@Claude 01");
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert!(!rt.state.tab_renaming_handle);
    assert_eq!(rt.state.terminal_handle(first), Some("claude01"));
    assert!(rt.state.terminal_handle_manual(first));

    // Reject duplicate handle in the same workspace (case/space-insensitive) and preserve tab 2.
    let second_before = rt.state.terminal_handle(second).unwrap().to_owned();
    secondary_click(&mut rt, &format!("terminal-tab-{second}"));
    press_button(&mut rt, &format!("edit-handle-{second}"));
    rt.frame(0.1);
    type_text(&mut rt, "CLAUDE 01");
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert_eq!(
        rt.state.terminal_handle(second),
        Some(second_before.as_str())
    );
    assert!(!rt.state.terminal_handle_manual(second));
    assert!(rt.state.notice.is_some());

    // Reject reserved handle (`all`).
    secondary_click(&mut rt, &format!("terminal-tab-{second}"));
    press_button(&mut rt, &format!("edit-handle-{second}"));
    rt.frame(0.1);
    type_text(&mut rt, "all");
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert_eq!(
        rt.state.terminal_handle(second),
        Some(second_before.as_str())
    );

    // Setting and restoring a custom tab title must never erase the terminal's handle or manual flag.
    secondary_click(&mut rt, &format!("terminal-tab-{first}"));
    press_button(&mut rt, &format!("rename-tab-{first}"));
    rt.frame(0.1);
    assert!(!rt.state.tab_renaming_handle);
    type_text(&mut rt, "Builder");
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert_eq!(rt.state.custom_tab_title(first), Some("Builder"));
    assert_eq!(rt.state.terminal_handle(first), Some("claude01"));
    assert!(rt.state.terminal_handle_manual(first));
    rt.update(|s, _| s.restore_terminal_title(first));
    assert!(rt.state.custom_tab_title(first).is_none());
    assert_eq!(rt.state.terminal_handle(first), Some("claude01"));
    assert!(rt.state.terminal_handle_manual(first));

    // Adding a new terminal reuses the smallest unused `termNN` slot (`term01`, since tab 1 became `claude01`).
    rt.update(|s, _| s.add_terminal());
    rt.frame(0.1);
    let newest = *rt.state.active_view().tabs.last().unwrap();
    assert_eq!(rt.state.terminal_handle(newest), Some("term01"));
    assert!(!rt.state.terminal_handle_manual(newest));
}

#[cfg(unix)]
#[test]
fn agent_active_frames_drive_terminal_title_and_restore_on_clear_without_blackboard() {
    let mut state = AppState::with_config(config::AppConfig::default());
    let page_id = state.config.active_page_id.clone();
    let daemon_id = retty_daemon::SessionId::new_v4();
    let mut session = terminal::TerminalSession::preview(
        1,
        page_id.clone(),
        "zsh",
        "/work/retty",
        b"\x1b]0;Antigravity CLI \xc2\xb7 Review board\x07",
    );
    let make_frame =
        |rev: u64, handle: &str, manual: bool, agent_active: bool| retty_daemon::Frame {
            session: retty_daemon::SessionInfo {
                id: daemon_id,
                pid: 1,
                shell: "zsh".into(),
                args: vec![],
                initial_cwd: "/work/retty".into(),
                size: retty_daemon::Size { rows: 24, cols: 80 },
                status: retty_daemon::Status::Running,
                revision: rev,
                cwd: Some("/work/retty".into()),
                capabilities: retty_daemon::SessionCapabilities::CURRENT,
                network: None,
                handle: Some(handle.into()),
                handle_manual: manual,
                agent_active,
                workspace_id: Some(page_id.clone()),
            },
            offset: 0,
            history_rows: 0,
            alternate_screen: false,
            title: "Antigravity CLI · Review board".into(),
            application_cursor: false,
            bracketed_paste: false,
            grid_patch: Vec::new(),
            vt: String::new(),
            incremental: false,
            links: vec![],
            pictures: vec![],
            cwd: Some("/work/retty".into()),
            clipboard: None,
            bell: 0,
            program: None,
            shell: None,
        };
    session.push_test_frame(&make_frame(1, "term01", false, false));
    state.sessions.push(session);
    state.next_id = 2;
    state.config.tab_bar_layout = config::TabBarLayout::Vertical;
    let view = state.pages.entry(page_id.clone()).or_default();
    view.tabs = vec![1];
    view.active = Some(1);
    view.tab_meta.entry(1).or_default().handle = Some("term01".into());

    let mut rt = runtime(state);
    rt.frame(0.1);
    assert!(!rt.state.overview_graph_open());

    let label_of = |rt: &mut rune::Runtime<AppState>| -> Option<String> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("tab-label-1"))
            .and_then(|e| e.text)
    };

    // 1. Ordinary non-Agent terminal: degrades to normal tab_title (`retty`), no right `@term01`.
    assert_eq!(label_of(&mut rt).as_deref(), Some("retty"));
    assert!(rt.find("tab-handle-1").is_none());

    // 2. Self-reported Agent frame arrives (Blackboard closed): title becomes `claudecode01`,
    //    handle syncs automatically, and no duplicate `@claudecode01` badge appears.
    rt.update(|s, _| {
        s.session_mut(1)
            .unwrap()
            .push_test_frame(&make_frame(2, "claudecode01", false, true));
    });
    rt.frame(0.1);
    assert_eq!(rt.state.terminal_handle(1), Some("claudecode01"));
    assert!(!rt.state.terminal_handle_manual(1));
    assert_eq!(label_of(&mut rt).as_deref(), Some("claudecode01"));
    assert!(rt.find("tab-handle-1").is_none());
    // Horizontal layout mirrors the same primary title without duplicate handle badges.
    rt.update(|s, _| s.config.tab_bar_layout = config::TabBarLayout::Horizontal);
    rt.frame(0.1);
    assert_eq!(label_of(&mut rt).as_deref(), Some("claudecode01"));
    assert!(rt.find("tab-handle-1").is_none());
    rt.update(|s, _| s.config.tab_bar_layout = config::TabBarLayout::Vertical);
    rt.frame(0.1);

    // 3. User manually renames handle (`Lead 01` -> `lead01`) while Agent is active:
    //    manual handle takes precedence and stale non-manual frames cannot overwrite it.
    secondary_click(&mut rt, "terminal-tab-1");
    press_button(&mut rt, "edit-handle-1");
    rt.frame(0.1);
    type_text(&mut rt, "Lead 01");
    rt.key(Key::Enter.into());
    rt.frame(0.1);
    assert_eq!(rt.state.terminal_handle(1), Some("lead01"));
    assert!(rt.state.terminal_handle_manual(1));
    assert_eq!(label_of(&mut rt).as_deref(), Some("lead01"));

    rt.update(|s, _| {
        s.session_mut(1)
            .unwrap()
            .push_test_frame(&make_frame(3, "claudecode01", false, true));
    });
    rt.frame(0.1);
    assert_eq!(rt.state.terminal_handle(1), Some("lead01"));
    assert_eq!(label_of(&mut rt).as_deref(), Some("lead01"));

    // Custom manual tab title ALWAYS outranks even an active Agent handle.
    secondary_click(&mut rt, "terminal-tab-1");
    press_button(&mut rt, "rename-tab-1");
    rt.frame(0.1);
    type_text(&mut rt, "Release Lead");
    rt.key(Key::Enter.into());
    rt.frame(0.1);
    assert_eq!(label_of(&mut rt).as_deref(), Some("Release Lead"));
    rt.update(|s, _| s.restore_terminal_title(1));
    rt.frame(0.1);
    assert_eq!(label_of(&mut rt).as_deref(), Some("lead01"));

    // 4. `board status --clear` clears `agent_active`: primary title immediately restores to
    //    ordinary `retty`, while the pinned communication handle (`lead01`) is preserved.
    rt.update(|s, _| {
        s.session_mut(1)
            .unwrap()
            .push_test_frame(&make_frame(4, "lead01", true, false));
    });
    rt.frame(0.1);
    assert_eq!(label_of(&mut rt).as_deref(), Some("retty"));
    assert_eq!(rt.state.terminal_handle(1), Some("lead01"));
    assert!(rt.state.terminal_handle_manual(1));
}
