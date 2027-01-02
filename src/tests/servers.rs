//! Settings and import are local operations. Neither starts a terminal or logs in.
use super::*;
use crate::app::Panel;
use crate::manage::ServerBrowser;
use rune::TextEdit;

fn directory(count: usize) -> Runtime<AppState> {
    let mut config = local_config();
    for i in 1..=count {
        let mut m =
            config::Machine::ssh(&format!("Cluster {i:03}"), &format!("build-{i:03}.invalid"));
        m.id = format!("node-{i}");
        m.user = Some("deploy".into());
        if i == count {
            m.ssh_alias = Some("final-alias".into());
            m.identity_file = Some(std::env::temp_dir().join("private-key-name"));
            let mut route = config::Route::new("backup", "overseas.invalid");
            route.port = Some(2222);
            m.routes.push(route);
        }
        config.upsert_machine(m);
    }
    let mut s = AppState::with_config(config);
    s.open_servers_settings();
    let mut rt = runtime(s);
    rt.frame(0.);
    rt.frame(0.3);
    rt
}

#[track_caller]
fn browser(rt: &Runtime<AppState>) -> &ServerBrowser {
    let Panel::Settings(f) = &rt.state.panel else {
        panic!("settings closed")
    };
    &f.servers
}

#[test]
fn server_search_keyboard_reveals_the_selected_row_and_never_saves_a_sibling() {
    let small = directory(8);
    assert!(small.find("server-search").is_none());
    let mut rt = directory(500);
    assert!(rt.find("server-search").is_some());
    let mounted = rt
        .elements()
        .iter()
        .filter(|e| {
            e.key
                .as_deref()
                .is_some_and(|key| key.starts_with("server-settings-"))
        })
        .count();
    assert!((1..60).contains(&mounted), "{mounted} rows mounted");
    assert_eq!(browser(&rt).selected(), Some("node-1"));
    rt.update(|s, _| *s.server_field(0) = TextEdit::new("Draft one"));
    rt.frame(0.2);
    assert!(rt.find("server-save").is_some());
    rt.key(KeyEvent {
        key: Key::Command('f'),
        mods: rune::Mods::CMD,
    });
    rt.frame(0.2);
    assert_eq!(focused_key(&rt).as_deref(), Some("server-search"));
    type_text(&mut rt, "FINAL-alias 2222");
    rt.frame(0.3);
    assert_eq!(browser(&rt).matches(&rt.state.config).len(), 1);
    assert_eq!(
        browser(&rt).result_address(rt.state.config.machine("node-500").unwrap()),
        "deploy@overseas.invalid:2222"
    );
    assert_eq!(browser(&rt).selected(), Some("node-1"));
    assert!(rt.find("reveal-server").is_some());
    rt.key(Key::Enter.into());
    rt.frame(0.3);
    assert_eq!(browser(&rt).selected(), Some("node-500"));
    assert_eq!(focused_key(&rt).as_deref(), Some("server-name"));
    rt.key(Key::Escape.into());
    rt.frame(0.3);
    rt.frame(0.2);
    assert!(browser(&rt).query.text.is_empty());
    let (_, y) = rt
        .find("server-settings-node-500")
        .expect("returning to 500 results must reveal the same row");
    assert!(y > 150. && y < 680., "y={y}");
    assert!(browser(&rt).drafts.contains_key("node-1"));
    rt.update(|s, _| *s.server_field(0) = TextEdit::new("New last"));
    rt.frame(0.2);
    press_button(&mut rt, "server-save");
    rt.frame(0.2);
    assert_eq!(
        rt.state.config.machine("node-500").unwrap().name,
        "New last"
    );
    assert_eq!(
        rt.state.config.machine("node-1").unwrap().name,
        "Cluster 001"
    );
    rt.update(|s, _| s.select_server("node-1"));
    rt.frame(0.3);
    assert_eq!(rt.state.server_field(0).text, "Draft one");
    assert!(rt.state.sessions.is_empty());
    for m in rt.state.config.machines.iter().skip(1) {
        let endpoint = latency::Endpoint::machine(m).unwrap();
        assert!(rt.state.probes.get(&endpoint).is_none());
    }
}

#[test]
fn large_offline_lists_render_visible_rows_and_use_the_same_search_as_settings() {
    let mut rt = directory(500);
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.4);
    press_button(&mut rt, "saved-machines-toggle");
    rt.frame(0.4);
    rt.frame(0.4);
    let mounted = |rt: &Runtime<AppState>, prefix: &str| {
        rt.elements()
            .iter()
            .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with(prefix)))
            .count()
    };
    assert!((1..60).contains(&mounted(&rt, "saved-machine-node-")));
    rt.update(|_, tx| {
        tx.scroll_center_unless_visible_in_instant("offline-rows", "saved-machine-node-500")
    });
    rt.frame(0.4);
    rt.frame(0.4);
    assert!(rt.find("saved-machine-node-500").is_some());
    assert_eq!(
        rt.state
            .connection_options("Final-alias 2222")
            .next()
            .unwrap()
            .id,
        "node-500"
    );
    assert_eq!(rt.state.connection_options("private-key-name").count(), 0);
    rt.update(|s, _| s.open_connection_picker());
    rt.frame(0.4);
    rt.frame(0.4);
    assert!((1..60).contains(&mounted(&rt, "switch-item-")));
    type_text(&mut rt, "final-alias 2222");
    rt.frame(0.4);
    assert!(rt.find("switch-item-0").is_some() && rt.find("switch-item-1").is_none());
    assert!(rt.state.sessions.is_empty());
}

#[test]
fn narrow_directory_and_query_exclude_credentials_and_open_the_right_machine() {
    let mut rt = directory(100);
    rt.set_viewport((520., 360.), 1.);
    rt.frame(0.4);
    press_button(&mut rt, "pick-server");
    rt.frame(0.4);
    for (q, count) in [
        ("private-key-name", 0),
        ("backup", 1),
        ("deploy overseas.invalid", 1),
        ("build-09", 10),
    ] {
        rt.update(|s, _| *s.server_query() = TextEdit::new(q));
        rt.frame(0.2);
        assert_eq!(browser(&rt).matches(&rt.state.config).len(), count, "{q}");
        assert_eq!(browser(&rt).selected(), Some("node-1"));
    }
    press_button(&mut rt, "server-search");
    rt.frame(0.2);
    assert_eq!(focused_key(&rt).as_deref(), Some("server-search"));
    rt.key(Key::Down.into());
    rt.frame(0.2);
    assert_eq!(browser(&rt).cursor, 1, "after rendering");
    rt.key(Key::Enter.into());
    rt.frame(0.3);
    assert_eq!(browser(&rt).selected(), Some("node-91"));
    assert!(rt.find("pick-server").is_some());
    assert!(rt.find("server-search").is_none());
    assert!(rt.state.sessions.is_empty());
}

#[test]
fn import_preview_edit_key_choice_and_filtered_entries_are_opt_in() {
    let mut rt = directory(0);
    rt.update(|s,_|{
        let mut form=import::ImportForm{
            input:TextEdit::new("Host dev\n HostName dev.invalid\n IdentityFile ~/.ssh/host-key\n User ubuntu\n Port 44\nHost gh\n HostName github.com\nHost gitlab-runner\n HostName runner.invalid\n IdentityFile ~/.ssh/runner\n"),
            ..Default::default()
        };
        form.parse(&s.config);
        s.control_modal = Some(app::ControlModal::Import(Box::new(form)));
    });
    rt.frame(0.3);
    assert!(rt.find("import-host-1").is_none());
    assert!(rt.find("import-host-2").is_some());
    rt.set_viewport((520., 360.), 1.);
    rt.frame(0.4);
    rt.frame(0.4);
    let (first, _) = rt.presented("import-host-0").unwrap();
    let (save, _) = rt.presented("form-save").unwrap();
    assert!(first[1] + first[3] <= save[1], "{first:?} {save:?}");
    for selected in [false, true] {
        press_button(&mut rt, "import-host-0");
        rt.frame(0.3);
        assert!(
            matches!(&rt.state.control_modal, Some(app::ControlModal::Import(f)) if f.rows[0].selected==selected)
        );
    }
    rt.set_viewport((1280., 800.), 1.);
    rt.frame(0.4);
    rt.frame(0.4);
    press_button(&mut rt, "import-filtered");
    rt.frame(0.2);
    press_button(&mut rt, "import-host-1");
    rt.frame(0.2);
    assert!(
        matches!(&rt.state.control_modal, Some(app::ControlModal::Import(f)) if f.rows[1].selected)
    );
    press_button(&mut rt, "import-filtered");
    rt.frame(0.2);
    press_button(&mut rt, "import-key-0");
    rt.frame(0.2);
    press_button(&mut rt, "import-key-0-1");
    rt.frame(0.2);
    rt.update(|s, _| {
        if let Some(app::ControlModal::Import(f)) = &mut s.control_modal {
            f.rows[0].user = TextEdit::new("-bad");
        }
    });
    press_button(&mut rt, "form-save");
    rt.frame(0.2);
    assert_eq!(
        rt.state.config.machines.len(),
        1,
        "no partial import on invalid user"
    );
    rt.update(|s, _| {
        if let Some(app::ControlModal::Import(f)) = &mut s.control_modal {
            f.rows[0].user = TextEdit::new("deploy");
            f.rows[2].address = TextEdit::new("bad address");
        }
    });
    press_button(&mut rt, "form-save");
    rt.frame(0.2);
    assert_eq!(rt.state.config.machines.len(), 1, "no partial import");
    rt.update(|s, _| {
        if let Some(app::ControlModal::Import(f)) = &mut s.control_modal {
            f.rows[2].address = TextEdit::new("ci.invalid");
        }
    });
    press_button(&mut rt, "form-save");
    rt.frame(0.3);
    let machines = &rt.state.config.machines;
    assert_eq!(machines.len(), 3);
    assert_eq!(browser(&rt).selected(), Some(machines[1].id.as_str()));
    assert_eq!(
        machines[1].identity_file,
        Some(config::home_dir().join(".ssh/host-key"))
    );
    assert_eq!(machines[1].ssh_alias.as_deref(), Some("dev"));
    assert_eq!(machines[1].user.as_deref(), Some("deploy"));
    assert_eq!(machines[1].port, Some(44));
    assert_eq!(machines[2].host.as_deref(), Some("ci.invalid"));
    assert!(machines[2].identity_file.is_none());
    assert_eq!(machines[2].identity_hints.len(), 1);
    assert!(rt.state.sessions.is_empty());
}

#[test]
fn import_preview_edits_ports_and_warns_on_unresolved_bare_alias() {
    let mut rt = directory(0);
    rt.update(|s, _| {
        let mut form = import::ImportForm {
            input: TextEdit::new(
                "Host node-a\n  HostName 198.51.100.10\n  Port 11510\nHost typo-host\n  HsotName 198.51.100.20\n  Port 11520\n",
            ),
            ..Default::default()
        };
        form.parse(&s.config);
        s.control_modal = Some(app::ControlModal::Import(Box::new(form)));
    });
    rt.frame(0.3);
    assert!(rt.find("import-port-0").is_some());
    assert!(rt.find("import-port-1").is_some());
    // Unresolved bare alias renders a warning caption and starts unchecked.
    assert!(matches!(
        &rt.state.control_modal,
        Some(app::ControlModal::Import(f))
            if f.rows[0].selected && !f.rows[1].selected && f.rows[1].unresolved_host
    ));
    assert!(
        rt.elements().iter().any(|el| {
            el.text
                .as_deref()
                .is_some_and(|t| t == tr!("import.missingHostName"))
        }),
        "expected unresolved HostName warning in import preview"
    );
    // Invalid port blocks save without partial import.
    rt.update(|s, _| {
        if let Some(app::ControlModal::Import(f)) = &mut s.control_modal {
            f.rows[0].port = TextEdit::new("0");
        }
    });
    press_button(&mut rt, "form-save");
    rt.frame(0.2);
    assert_eq!(
        rt.state.config.machines.len(),
        1,
        "invalid port must not import"
    );
    // Fixing port and editing typo-host's address clears the warning and saves both.
    rt.update(|s, _| {
        if let Some(app::ControlModal::Import(f)) = &mut s.control_modal {
            f.rows[0].port = TextEdit::new("11511");
            f.rows[1].address = TextEdit::new("198.51.100.20");
            f.rows[1].selected = true;
        }
    });
    rt.frame(0.2);
    assert!(
        !rt.elements().iter().any(|el| {
            el.text
                .as_deref()
                .is_some_and(|t| t == tr!("import.missingHostName"))
        }),
        "editing address away from bare alias must clear warning"
    );
    press_button(&mut rt, "form-save");
    rt.frame(0.3);
    assert_eq!(rt.state.config.machines.len(), 3);
    assert_eq!(
        rt.state.config.machines[1].host.as_deref(),
        Some("198.51.100.10")
    );
    assert_eq!(rt.state.config.machines[1].port, Some(11511));
    assert_eq!(
        rt.state.config.machines[2].host.as_deref(),
        Some("198.51.100.20")
    );
    assert_eq!(rt.state.config.machines[2].port, Some(11520));
}

#[test]
fn unsaved_server_drafts_survive_tabs_and_require_explicit_discard() {
    let mut rt = directory(9);
    rt.update(|s, _| {
        *s.server_field(0) = TextEdit::new("Not saved");
        s.select_server("node-2");
    });
    rt.frame(0.2);
    press_button(&mut rt, "about-tab");
    rt.frame(0.3);
    assert!(rt.find("about-repository").is_some());
    press_button(&mut rt, "close-panel");
    rt.frame(0.3);
    assert!(rt.find("remove-prompt").is_some());
    rt.key(Key::Escape.into());
    rt.frame(0.3);
    assert_eq!(browser(&rt).drafts.len(), 1);
    press_button(&mut rt, "servers-tab");
    rt.frame(0.3);
    press_button(&mut rt, "server-settings-node-1");
    rt.frame(0.3);
    assert_eq!(rt.state.server_field(0).text, "Not saved");
    assert!(rt.find("connect-server-node-1").is_none());
    press_button(&mut rt, "close-panel");
    rt.frame(0.3);
    press_button(&mut rt, "confirm-remove");
    rt.frame(0.3);
    assert!(matches!(rt.state.panel, Panel::None));
    assert_eq!(
        rt.state.config.machine("node-1").unwrap().name,
        "Cluster 001"
    );
    assert!(rt.state.sessions.is_empty());
}

#[test]
fn switching_control_mode_tab_with_unsaved_server_drafts_prompts_and_honors_choice() {
    let mut rt = directory(3);
    rt.update(|s, _| {
        *s.server_field(0) = TextEdit::new("Edited draft");
    });
    rt.frame(0.2);

    // Switching from Settings to Control Mode -> Graph pauses on discard confirmation.
    press_button(&mut rt, "control-tab-graph");
    rt.frame(0.3);
    assert!(rt.find("remove-prompt").is_some());
    assert!(matches!(rt.state.panel, Panel::Settings(_)));

    // Canceling keeps the draft and stays in Settings.
    rt.key(Key::Escape.into());
    rt.frame(0.3);
    assert!(rt.find("remove-prompt").is_none());
    assert!(matches!(rt.state.panel, Panel::Settings(_)));
    assert_eq!(rt.state.server_field(0).text, "Edited draft");

    // Confirming discards the draft and lands cleanly on Control Mode -> Graph.
    press_button(&mut rt, "control-tab-graph");
    rt.frame(0.3);
    press_button(&mut rt, "confirm-remove");
    rt.frame(0.3);
    assert!(rt.state.overview_graph_open());
    assert_eq!(
        rt.state.config.machine("node-1").unwrap().name,
        "Cluster 001"
    );
}

#[cfg(unix)]
#[test]
fn launching_after_bulk_import_does_not_start_ssh_discovery_for_unused_aliases() {
    let mut cfg = local_config();
    for i in 0..500 {
        let name = format!("build-{i}");
        let mut machine = config::Machine::ssh(&name, "build.invalid");
        machine.ssh_alias = Some(name);
        machine.remote_daemon = true;
        cfg.upsert_machine(machine);
    }
    let mut state = AppState::with_config(cfg);
    state.discover_remote_daemons();
    assert!(
        state
            .config
            .machines
            .iter()
            .all(|machine| state.hosts.network(&machine.id).is_none())
    );
    assert!(state.sessions.is_empty());
}

#[test]
fn quick_address_supplies_editable_defaults_without_masking_a_channel_override() {
    use crate::manage::RouteField;

    let mut s = AppState::with_config(local_config());
    s.open_machine_form(None);
    s.form_field(1).text = "alice@primary.invalid:2222".into();
    assert!(s.save_machine_form());
    let server = s.config.machines.iter().find(|m| !m.is_local()).unwrap();
    let id = server.id.clone();
    assert_eq!(server.user.as_deref(), Some("alice"));
    assert_eq!(server.port, Some(2222));

    s.edit_server(&id);
    s.add_machine_route();
    s.route_field(1, RouteField::HostOrServer).text = "other@backup.invalid:2223".into();
    assert!(s.save_machine_form());
    s.server_field(2).text = "bob".into();
    s.server_field(3).text = "2022".into();
    assert!(s.save_machine_form());

    let routes = s.config.machine(&id).unwrap().all_routes();
    assert_eq!(routes[0].destination(), "bob@primary.invalid");
    assert_eq!(routes[0].port, Some(2022));
    assert_eq!(routes[1].destination(), "other@backup.invalid");
    assert_eq!(routes[1].port, Some(2223));
    assert!(s.sessions.is_empty());
}

#[test]
fn server_editor_live_ssh_preview_maps_tokens_and_invalidates_stale_test_state() {
    let mut rt = directory(2);
    assert!(rt.find("server-ssh-preview").is_some());
    assert!(rt.find("server-ssh-preview-copy").is_some());
    assert!(rt.find("server-test-connection").is_some());

    // Clicking the username token focuses the top username field (`server-user`).
    press_button(&mut rt, "ssh-preview-part-0");
    rt.frame(0.2);
    assert_eq!(focused_key(&rt).as_deref(), Some("server-user"));

    // Invalid draft fails fast on test without launching any terminal session,
    // turning the server's test status to Failed and updating the left dot.
    rt.update(|s, _| *s.server_field(2) = TextEdit::new("-bad"));
    rt.frame(0.2);
    press_button(&mut rt, "server-test-connection");
    rt.frame(0.2);
    assert!(matches!(
        browser(&rt).active_test_state(&rt.state.config, "node-1"),
        Some(crate::ssh_config::ConnectionTestState::Failed { .. })
    ));
    assert!(rt.find("server-test-status").is_some());

    // Editing the username clears the stale test state automatically.
    rt.update(|s, _| *s.server_field(2) = TextEdit::new("deploy"));
    rt.frame(0.2);
    assert!(
        browser(&rt)
            .active_test_state(&rt.state.config, "node-1")
            .is_none()
    );
    assert!(rt.find("server-test-status").is_none());

    // A matching Passed result shows on the status strip and left indicator.
    let fp = browser(&rt)
        .current_test_fingerprint(&rt.state.config, "node-1")
        .unwrap();
    rt.update(|s, _| {
        if let Panel::Settings(f) = &mut s.panel {
            f.servers.test_results.insert(
                "node-1".into(),
                crate::ssh_config::ConnectionTestState::Passed {
                    elapsed_ms: 18,
                    fingerprint: fp,
                },
            );
        }
    });
    rt.frame(0.2);
    assert!(matches!(
        browser(&rt).active_test_state(&rt.state.config, "node-1"),
        Some(crate::ssh_config::ConnectionTestState::Passed { elapsed_ms: 18, .. })
    ));
    assert!(rt.find("server-test-status").is_some());
    assert!(rt.state.sessions.is_empty());
}

#[test]
fn add_server_can_opt_in_to_sync_ssh_config_and_deduplicate_on_reimport() {
    let dir = tempfile::tempdir().unwrap();
    let existing = "Host other\n    HostName 192.0.2.99\n    User root\n";
    std::fs::write(dir.path().join("config"), existing).unwrap();

    let mut s = AppState::with_config(local_config());
    s.ssh_config_dir_override = Some(dir.path().to_path_buf());
    s.open_machine_form(None);
    s.form_field(0).text = "gpu-lab".into();
    s.form_field(1).text = "ubuntu@192.0.2.40:2222".into();
    s.toggle_sync_ssh_config();
    assert!(s.active_machine_form().unwrap().sync_ssh_config);
    assert!(!s.active_machine_form().unwrap().ssh_config_exists);
    assert!(s.save_machine_form());

    let written = std::fs::read_to_string(dir.path().join("config")).unwrap();
    assert!(written.contains("Host other\n    HostName 192.0.2.99\n    User root"));
    assert!(
        written.contains("Host gpu-lab\n    HostName 192.0.2.40\n    User ubuntu\n    Port 2222")
    );

    // Updating the same server with sync enabled detects overwrite and replaces Host gpu-lab.
    let id = s
        .config
        .machines
        .iter()
        .find(|m| !m.is_local())
        .unwrap()
        .id
        .clone();
    s.edit_server(&id);
    s.server_field(2).text = "deploy".into();
    s.toggle_sync_ssh_config();
    assert!(s.active_machine_form().unwrap().ssh_config_exists);
    assert!(s.save_machine_form());

    let updated = std::fs::read_to_string(dir.path().join("config")).unwrap();
    assert!(
        updated.contains("Host gpu-lab\n    HostName 192.0.2.40\n    User deploy\n    Port 2222")
    );
    assert!(!updated.contains("User ubuntu"));

    // Re-importing the updated ~/.ssh/config recognizes `gpu-lab` as already saved, leaving only `other`.
    let mut import_form = import::ImportForm {
        input: TextEdit::new(updated),
        ..Default::default()
    };
    import_form.parse(&s.config);
    assert_eq!(import_form.rows.len(), 1);
    assert_eq!(import_form.rows[0].machine.name, "other");
    assert_eq!(import_form.rows[0].machine.user.as_deref(), Some("root"));
}

#[test]
fn stale_connection_test_callbacks_are_discarded_by_probe_id_fence() {
    let mut rt = directory(1);
    let fp = browser(&rt)
        .current_test_fingerprint(&rt.state.config, "node-1")
        .unwrap();
    rt.update(|s, _| {
        if let Panel::Settings(f) = &mut s.panel {
            f.servers.test_results.insert(
                "node-1".into(),
                crate::ssh_config::ConnectionTestState::Testing {
                    probe_id: 2,
                    fingerprint: fp.clone(),
                },
            );
            f.servers
                .enqueue_test_done_for_test(crate::ssh_config::ConnectionTestDone {
                    machine_id: "node-1".into(),
                    probe_id: 1,
                    fingerprint: fp.clone(),
                    result: Err("stale failure".into()),
                });
        }
    });
    rt.frame(0.1);
    assert!(matches!(
        browser(&rt).active_test_state(&rt.state.config, "node-1"),
        Some(crate::ssh_config::ConnectionTestState::Testing { probe_id: 2, .. })
    ));

    rt.update(|s, _| {
        if let Panel::Settings(f) = &mut s.panel {
            f.servers
                .enqueue_test_done_for_test(crate::ssh_config::ConnectionTestDone {
                    machine_id: "node-1".into(),
                    probe_id: 2,
                    fingerprint: fp.clone(),
                    result: Ok(24),
                });
        }
    });
    rt.frame(0.1);
    assert!(matches!(
        browser(&rt).active_test_state(&rt.state.config, "node-1"),
        Some(crate::ssh_config::ConnectionTestState::Passed { elapsed_ms: 24, .. })
    ));
}

#[test]
fn add_server_modal_renders_live_preview_and_ssh_config_sync_block() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = directory(0);
    rt.update(|s, _| {
        s.ssh_config_dir_override = Some(dir.path().to_path_buf());
        s.open_machine_form(None);
        s.form_field(0).text = "devbox".into();
        s.form_field(1).text = "alice@192.0.2.50:2222".into();
    });
    rt.frame(0.3);
    assert!(rt.find("server-ssh-preview").is_some());
    assert!(rt.find("form-sync-ssh-config").is_some());
    assert!(rt.find("ssh-config-sync-preview").is_none());

    press_button(&mut rt, "form-sync-ssh-config");
    rt.frame(0.3);
    assert!(rt.find("ssh-config-sync-preview").is_some());
    assert!(rt.state.sessions.is_empty());
}
