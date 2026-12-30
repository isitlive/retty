use super::*;
use crate::app::Panel;
use crate::i18n::Language;
use crate::manage::SettingsTab;

fn assert_subtree_clean(rt: &mut Runtime<AppState>, vp: (f32, f32), root_key: &str, label: &str) {
    rt.set_viewport(vp, 1.0);
    for _ in 0..4 {
        rt.frame(0.1);
    }
    let elements = rt.elements();
    let issues = super::layout_audit::layout_violations(&elements, vp);
    assert!(
        issues.is_empty(),
        "layout audit failed for {label} at {vp:?}:\n{}",
        issues.join("\n")
    );
    let root_idx = elements
        .iter()
        .position(|e| e.key.as_deref() == Some(root_key))
        .unwrap_or_else(|| panic!("missing root {root_key} for {label} at {vp:?}"));
    for (idx, el) in elements.iter().enumerate() {
        let mut cur = Some(idx);
        let mut inside = false;
        while let Some(node) = cur {
            if node == root_idx {
                inside = true;
                break;
            }
            cur = elements.get(node).and_then(|n| n.parent);
        }
        if inside && el.role == "text" {
            assert!(
                !el.text_cut,
                "truncated text in {label} ({root_key}) at {vp:?}: {:?}",
                el.text
            );
        }
    }
}

#[test]
fn global_error_banner_shows_full_message_and_persists_across_acknowledge() {
    for lang in [Language::Chinese, Language::English] {
        for vp in [(520.0, 360.0), (820.0, 560.0), (1280.0, 800.0)] {
            let mut state = state_with_terminal();
            state.config.appearance.language = lang;
            state.config.reduce_motion = true;
            let long_msg = "line1: ssh handshake failed because upstream closed pipe after 120ms and peer timed out\nline2: daemon stderr: bind 127.0.0.1:8080 address already in use\nline3: inspect logs or retry";
            state.warn_for(None, "ssh", long_msg);

            let mut rt = runtime(state);
            assert_subtree_clean(&mut rt, vp, "notice", &format!("banner-{lang:?}"));

            let elements = rt.elements();
            let notice = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("notice"))
                .expect("notice present");
            // Must sit centered near the top of the screen, strictly below the titlebar/traffic-light band.
            assert!(
                notice.rect[1] >= 44.0 && notice.rect[1] <= 90.0,
                "notice not positioned below top bar at {vp:?}: {:?}",
                notice.rect
            );
            let center_x = notice.rect[0] + notice.rect[2] * 0.5;
            assert!(
                (center_x - vp.0 * 0.5).abs() <= 2.0,
                "notice not horizontally centered at {vp:?}: rect={:?}",
                notice.rect
            );
            let joined_text: String = elements
                .iter()
                .filter(|e| e.role == "text")
                .filter_map(|e| e.text.as_deref())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(joined_text.contains("line1: ssh handshake failed"));
            assert!(joined_text.contains("address already in use"));
            assert!(joined_text.contains("line3: inspect logs or retry"));
        }
    }

    let mut state = state_with_terminal();
    state.config.reduce_motion = true;
    state.warn_for(None, "ssh", "first failure\nsecond detail line");
    state.warn_for(None, "forward", "port 8080 refused connection");
    let mut rt = runtime(state);
    rt.set_viewport((1280.0, 800.0), 1.0);
    rt.frame(0.2);

    assert_eq!(rt.state.active_errors.len(), 2);
    assert!(rt.find("notice-more-errors").is_some());
    assert!(rt.find("notice-dismiss-all").is_some());

    // Copying sets an acknowledgment pill without wiping the persistent error banner.
    press_button(&mut rt, "notice-copy");
    rt.frame(0.1);
    assert_eq!(rt.state.active_errors.len(), 2);
    assert!(rt.state.notice.as_ref().is_some_and(|n| !n.warning));
    assert!(rt.find("notice-dismiss").is_some());

    // Dismissing the top error reveals the next error cleanly.
    press_button(&mut rt, "notice-dismiss");
    rt.frame(0.1);
    assert_eq!(rt.state.active_errors.len(), 1);
    assert_eq!(rt.state.active_errors[0].source, "ssh");

    // Clicking View logs jumps straight to Settings -> Logs without dropping remaining error.
    press_button(&mut rt, "notice-logs");
    rt.frame(0.1);
    assert!(matches!(
        &rt.state.panel,
        Panel::Settings(form) if form.tab == SettingsTab::Logs
    ));
    assert_eq!(rt.state.active_errors.len(), 1);
}

#[cfg(unix)]
#[test]
fn overview_displays_and_clears_host_and_share_errors() {
    for lang in [Language::Chinese, Language::English] {
        let mut cfg = local_config();
        let mut machine = config::Machine::ssh("build-box", "build.invalid");
        machine.share_network = true;
        let host = machine.id.clone();
        let page = config::WorkPage::new("work", &machine);
        cfg.active_page_id = page.id.clone();
        cfg.upsert_machine(machine);
        cfg.pages.push(page);

        let mut state = AppState::with_config(cfg);
        state.config.appearance.language = lang;
        state.config.reduce_motion = true;
        state.hosts.preview_connected(&host);
        state.hosts.set_host_error_for_test(
            &host,
            "daemon handshake timed out while verifying remote mux socket on port 22",
        );
        state.hosts.set_share_error_for_test(
            &host,
            "reverse SOCKS5 listener failed to bind 127.0.0.1:1080 on remote daemon",
        );
        state.warn_for(Some(&host), "share", "reverse listener failed");
        state.inspect_machine_in_overview(&host);

        let host_key = format!("host-error-{host}");
        let share_key = format!("share-error-{host}");
        let mut rt = runtime(state);
        for vp in [(520.0, 360.0), (820.0, 560.0), (1280.0, 800.0)] {
            assert_subtree_clean(&mut rt, vp, &host_key, &format!("host-err-{lang:?}"));
            assert_subtree_clean(&mut rt, vp, &share_key, &format!("share-err-{lang:?}"));
        }

        press_button(&mut rt, &format!("host-error-dismiss-{host}"));
        rt.frame(0.1);
        assert!(rt.state.hosts.last_host_error_for(&host).is_none());
        // Dismissing host error must NOT clobber unrelated share active errors!
        assert!(
            rt.state
                .active_errors
                .iter()
                .any(|e| e.host.as_deref() == Some(host.as_str()) && e.source == "share")
        );

        press_button(&mut rt, &format!("share-error-dismiss-{host}"));
        rt.frame(0.1);
        assert!(rt.state.hosts.last_share_error_for(&host).is_none());
        assert!(
            rt.state
                .active_errors
                .iter()
                .all(|e| !(e.host.as_deref() == Some(host.as_str()) && e.source == "share"))
        );
        // Dismissing the last error must never resurrect a fallback notice banner.
        assert!(rt.find("notice").is_none());
    }
}

#[test]
fn settings_form_error_and_logs_panel_audit_and_filter() {
    let _guard = crate::debug_log::test_lock();
    crate::debug_log::ensure_ring_sink();
    crate::debug_log::clear_ring();
    crate::debug_log::log(
        retty_net::diag::LogLevel::Info,
        "test.ui",
        "ordinary info trace",
    );
    crate::debug_log::log(
        retty_net::diag::LogLevel::Error,
        "test.ui",
        "connect failed sentinel-99 token=ultra-secret-password-999",
    );

    for lang in [Language::Chinese, Language::English] {
        let mut state = state_with_terminal();
        state.config.appearance.language = lang;
        state.config.reduce_motion = true;
        state.warn_for(None, "test", "persistent error visible inside logs tab");
        state.open_settings();
        if let Panel::Settings(form) = &mut state.panel {
            form.error = Some(
                "Invalid port idle timeout: expected an integer between 1 and 1440 minutes.".into(),
            );
        }

        let mut rt = runtime(state);
        for vp in [(520.0, 360.0), (820.0, 560.0), (1280.0, 800.0)] {
            assert_subtree_clean(&mut rt, vp, "field-error", &format!("field-err-{lang:?}"));
        }

        press_button(&mut rt, "logs-tab");
        rt.frame(0.1);
        // Floating global error banner stays hidden on Settings -> Logs so it never occludes inline errors.
        assert!(rt.find("notice").is_none());
        for vp in [(520.0, 360.0), (820.0, 560.0), (1280.0, 800.0)] {
            assert_subtree_clean(
                &mut rt,
                vp,
                "settings-logs-page",
                &format!("logs-page-{lang:?}"),
            );
        }
    }

    let mut state = state_with_terminal();
    state.config.reduce_motion = true;
    state.open_debug_logs();
    let mut rt = runtime(state);
    rt.set_viewport((1000.0, 700.0), 1.0);
    rt.frame(0.2);

    assert!(rt.find("setting-debug-log").is_some());
    assert!(rt.find("logs-copy-report").is_some());

    // Errors filter toggles visibility of info lines.
    press_button(&mut rt, "logs-filter-errors");
    rt.frame(0.1);
    rt.frame(0.2);
    assert!(rt.state.debug_log_errors_only);
    let filter_btn_selected = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("logs-filter-errors"))
        .map(|e| e.selected);
    let stale_info: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            e.role == "text"
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("ordinary info trace"))
        })
        .map(|e| format!("key={:?} rect={:?} text={:?}", e.key, e.rect, e.text))
        .collect();
    assert!(
        stale_info.is_empty(),
        "unexpected info entries after filtering: {stale_info:?} (errors_only={}, btn_selected={filter_btn_selected:?})",
        rt.state.debug_log_errors_only
    );
    let visible_texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| e.role == "text")
        .filter_map(|e| e.text)
        .collect();
    assert!(
        visible_texts
            .iter()
            .any(|t| t.contains("connect failed sentinel-99 token=••••••"))
    );
    assert!(
        !visible_texts
            .iter()
            .any(|t| t.contains("ultra-secret-password-999"))
    );

    // Diagnostic report export omits secrets and keeps structured sections.
    let report = crate::debug_log::format_diagnostic_report(&rt.state);
    assert!(report.contains("== Machines =="));
    assert!(report.contains("== Recent Log"));
    assert!(!report.contains("ultra-secret-password-999"));

    press_button(&mut rt, "logs-clear");
    rt.frame(0.1);
    let cleared_entries = crate::debug_log::snapshot();
    assert!(
        !cleared_entries.iter().any(|e| {
            e.message.contains("sentinel-99")
                || e.message.contains("benign info line")
                || e.message == tr!("logs.cleared")
        }),
        "clearing the in-memory ring buffer must evict prior entries without re-logging a notice: {cleared_entries:?}"
    );
}
