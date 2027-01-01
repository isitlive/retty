//! Real Rune layout with the window-control bounds that AppKit reports, in points.

use super::*;

fn check_controls(rt: &Runtime<AppState>, width: f32, leading: f32, trailing: f32) {
    for el in rt.elements() {
        let [x, y, w, h] = el.visible;
        if el.opacity <= 0.01
            || w <= 0.0
            || h <= 0.0
            || (el.text.is_none() && !matches!(el.role, "button" | "textbox" | "icon" | "tab"))
        {
            continue;
        }
        if y < 34.0 && y + h > 12.0 {
            assert!(
                x >= leading && x + w <= width - trailing + 0.5,
                "{} {:?} in window controls ({leading}, {trailing}) at {width}",
                el.path,
                el.visible
            );
        }
    }
}

#[test]
fn native_controls_clear_tabs_and_panels_at_both_scales() {
    let mut rt = runtime(state_with_terminal());
    let lights = ui::CHROME.traffic_light_rects().unwrap();
    let inset = ui::CHROME.titlebar_inset();
    let mut time = 0.0;
    for (width, height, scale) in [(1280.0, 800.0, 2.0), (520.0, 360.0, 1.0)] {
        rt.set_viewport((width, height), scale);
        rt.set_titlebar_inset(inset);
        let scenes: &[&str] = if cfg!(unix) {
            &[
                "work", "tools", "overview", "settings", "machine", "import", "inbox",
            ]
        } else {
            &["work", "tools", "overview", "settings", "machine", "import"]
        };
        for &scene in scenes {
            rt.update(|s, _| {
                s.close_panel();
                s.warn("Notice");
                if let Some((_, init)) = SCENES.iter().find(|(name, _)| *name == scene) {
                    init(s)
                }
            });
            for _ in 0..24 {
                time += 1.0 / 60.0;
                rt.frame(time);
                check_controls(&rt, width, inset + 4.0, 0.0);
            }
            if scene == "work" {
                let (_, y) = rt.find("quick-switch").unwrap();
                assert!((y - (lights[0][1] + lights[0][3] / 2.0)).abs() <= 1.0);
                assert!(rt.find("sidebar").is_none());
                assert!(rt.find("open-notifications").is_none());
                assert!(rt.find("expand-sidebar").is_none());
                assert!(rt.find("collapse-sidebar").is_none());
            } else {
                assert!(rt.find("close-panel").unwrap().0 < width);
            }
        }
    }
}

#[test]
fn closing_an_inactive_tab_from_the_right_keeps_focus_and_enables_consecutive_close() {
    let mut state = state_with_terminal();
    let first = state.focused_id().unwrap();
    state.add_terminal();
    let second = state.focused_id().unwrap();
    state.add_terminal();
    let current = state.focused_id().unwrap();
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.frame(0.6);
    let key = format!("close-tab-{first}");
    let (tab, _) = rt.presented(&format!("terminal-tab-{first}")).unwrap();
    let (leading, _) = rt.presented(&format!("tab-leading-{first}")).unwrap();
    let (close, _) = rt.presented(&key).unwrap();
    assert!(
        close[0] + close[2] <= tab[0] + tab[2] && tab[0] + tab[2] - close[0] - close[2] <= 10.0,
        "expected close button anchored to right edge: tab={tab:?} close={close:?}"
    );
    assert!(
        close[0] > leading[0] + leading[2],
        "status must remain visible beside a separate close target: leading={leading:?} close={close:?}"
    );
    assert!(rt.presented(&format!("tab-divider-{second}")).is_none());
    let first_close_x = close[0];
    press_button(&mut rt, &key);
    rt.frame(1.2);
    if rt.state.closing.is_some() {
        assert_eq!(rt.state.focused_id(), Some(current));
        rt.state.confirm_removal();
        rt.frame(0.2);
    }
    assert!(rt.state.session(first).is_none());
    assert_eq!(rt.state.focused_id(), Some(current));
    assert!(rt.state.tab_drag.is_none());

    // After closing tab #1, tab #2 slides into the exact same right-edge close coordinate.
    rt.frame(0.6);
    let (second_close, _) = rt.presented(&format!("close-tab-{second}")).unwrap();
    assert!(
        (second_close[0] - first_close_x).abs() <= 1.0,
        "expected consecutive close target at same x: first={first_close_x} second={second_close:?}"
    );
}

#[test]
fn horizontal_tabs_render_as_lightweight_cards_with_focus_highlight_and_relaxed_width() {
    let mut state = state_with_terminal();
    let first = state.focused_id().unwrap();
    let page = state.config.active_page_id.clone();
    state
        .pages
        .get_mut(&page)
        .unwrap()
        .tab_meta
        .entry(first)
        .or_default()
        .title = Some("agy · chinese-visual-phonetics".into());
    state.add_terminal();
    let second = state.focused_id().unwrap();
    state.add_terminal();
    let third = state.focused_id().unwrap();
    state.activate_terminal(first);
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.frame(0.6);

    let (first_rect, _) = rt.presented(&format!("terminal-tab-{first}")).unwrap();
    assert!(
        first_rect[2] > 194.0 && first_rect[2] <= 261.0,
        "long tab title should expand past old 194px cap up to 260px: {first_rect:?}"
    );
    // Horizontal tabs are separated as lightweight cards (no floating vertical dividers).
    assert!(rt.presented(&format!("tab-divider-{first}")).is_none());
    assert!(rt.presented(&format!("tab-divider-{second}")).is_none());
    assert!(rt.presented(&format!("tab-divider-{third}")).is_none());
    assert!(rt.presented(&format!("tab-active-bg-{first}")).is_some());
    assert!(rt.presented(&format!("tab-active-bar-{first}")).is_some());
    assert!(rt.presented(&format!("tab-active-bg-{second}")).is_none());
}

#[cfg(unix)]
#[test]
fn work_mode_card_geometry_and_readonly_machine_status_stay_pure() {
    let mut cfg = local_config();
    let mut remote = config::Machine::ssh("GPU", "gpu.example.invalid");
    remote.share_network = true;
    let host = remote.id.clone();
    let page = config::WorkPage::new("train", &remote);
    let page_id = page.id.clone();
    cfg.active_page_id = page_id.clone();
    cfg.upsert_machine(remote);
    cfg.pages.push(page);
    let mut state = AppState::with_config(cfg);
    let s1 =
        terminal::TerminalSession::pending(1, page_id.clone(), "/tmp".into(), "ssh".into(), None);
    state.sessions.push(s1);
    state.next_id = 2;
    let view = state.pages.entry(page_id).or_default();
    view.tabs = vec![1];
    view.active = Some(1);
    state.hosts.preview_connected(&host);
    state.hosts.set_shared_port_for_test(&host, 21000, true);
    let ep = state
        .machine_endpoint(state.config.machine(&host).unwrap())
        .unwrap();
    state.probes.insert_for_test(
        ep,
        latency::Service::Tunnel,
        vec![latency::Observation {
            at: std::time::Instant::now(),
            reading: latency::Reading::Timed(Duration::from_millis(12)),
        }],
    );

    let mut rt = runtime(state);
    rt.set_viewport((1024.0, 640.0), 1.0);
    rt.frame(0.0);
    rt.frame(0.3);

    // Work Mode has no sidebar, no bell, no 560x580 modal; terminal sits in a padded card.
    assert!(rt.find("sidebar").is_none());
    assert!(rt.find("open-notifications").is_none());
    assert!(rt.find("drawer").is_none());
    assert!(rt.find("quick-switch").is_some());
    let (card, _) = rt.presented("surface-1").expect("card surface rendered");
    assert!(card[0] >= 7.5 && card[0] + card[2] <= 1024.0 - 7.5);

    // Work-mode machine status pill is strictly read-only and non-clickable.
    let status_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("work-machine-status"))
        .expect("read-only machine status telemetry rendered");
    assert_ne!(status_el.role, "button");
    assert!(!status_el.focusable);
    assert!(rt.find("work-status-net-mode").is_some());
    assert!(rt.find("work-status-latency").is_some());
    let (sx, sy) = rt.find("work-machine-status").unwrap();
    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.2);
    assert!(
        matches!(rt.state.panel, app::Panel::None),
        "clicking read-only work-mode status must never open Control Mode"
    );
}

#[cfg(unix)]
#[test]
fn terminal_cursor_glides_with_spring_and_respects_reduce_motion() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    rt.frame(0.1);
    rt.frame(0.1);
    let before = rt
        .presented("terminal-cursor-0")
        .expect("animated cursor")
        .0;
    let session = rt.state.focused_session().unwrap();
    session.send("printf '1234567890'\r");
    assert!(wait(&mut rt, |s| screen(s).contains("1234567890")));
    let mut saw_in_flight = false;
    let mut settled = before;
    for _ in 0..18 {
        rt.frame(1.0 / 60.0);
        if let Some((rect, _)) = rt.presented("terminal-cursor-0") {
            settled = rect;
            let dx = (rect[0] - before[0]).abs();
            let dy = (rect[1] - before[1]).abs();
            if (dx > 2.0 && dx < 60.0) || (dy > 2.0 && dy < 20.0) {
                saw_in_flight = true;
            }
        }
    }
    assert!(
        (settled[0] - before[0]).abs() > 1.0
            || (settled[1] - before[1]).abs() > 1.0
            || saw_in_flight,
        "expected cursor to move from {before:?}, settled={settled:?}"
    );

    // Under reduce_motion, the live block cursor layer is disabled and bell pulses stay suppressed.
    rt.update(|s, _| s.config.reduce_motion = true);
    rt.frame(0.1);
    assert!(rt.presented("terminal-cursor-0").is_none());
}

#[cfg(unix)]
#[test]
fn focused_terminal_bell_triggers_inner_pulse_and_tab_switch_flies_pill() {
    let mut rt = runtime(state_with_terminal());
    let first = rt.state.focused_id().unwrap();
    rt.state.add_terminal();
    let second = rt.state.focused_id().unwrap();
    rt.frame(0.0);
    rt.frame(0.4);
    assert!(rt.presented(&format!("tab-active-bg-{second}")).is_some());

    // Switching tabs triggers Rune's matched-flight transition for the active tab pill.
    press_button(&mut rt, &format!("terminal-tab-{first}"));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.focused_id(), Some(first));
    assert!(rt.presented(&format!("tab-active-bg-{first}")).is_some());

    // Sending BEL to the focused terminal triggers the inner bell glow pulse and expires cleanly.
    rt.state.focused_session().unwrap().send("printf '\\007'\r");
    assert!(wait(&mut rt, |s| !s.bell_flash.is_empty()));
    let bells = rt.state.bell_flash[&first].0;
    let key = format!("bell-pulse-{first}-{bells}");
    rt.frame(1.0 / 60.0);
    let (pulse, _) = rt.presented(&key).expect("bell pulse overlay drawn");
    let (pane, _) = rt.presented(app::PRIMARY_PANE).unwrap();
    assert!(
        pulse[0] >= pane[0] - 0.5
            && pulse[1] >= pane[1] - 0.5
            && pulse[0] + pulse[2] <= pane[0] + pane[2] + 0.5
            && pulse[1] + pulse[3] <= pane[1] + pane[3] + 0.5,
        "bell pulse must stay strictly inside terminal pane: pulse={pulse:?} pane={pane:?}"
    );
    rt.frame(0.6);
    assert!(rt.state.bell_flash.is_empty());
}

#[test]
fn tooltip_governance_rules_hold_across_work_and_control_views() {
    use crate::i18n::Language;

    let mut rt = runtime(state_with_terminal());
    rt.set_viewport((1280.0, 820.0), 2.0);
    rt.update(|s, _| {
        // The multi-host desktop fixture is Unix-only. Set the language
        // independently so a Windows runner never inherits its system locale.
        s.config.appearance.language = Language::Chinese;
        #[cfg(unix)]
        SCENES
            .iter()
            .find(|(name, _)| *name == "desktop-zh")
            .expect("Chinese desktop scene")
            .1(s);
    });
    rt.frame(0.0);
    rt.frame(0.1);

    // 1. Work Mode shortcut-backed icon buttons display dynamic shortcut with double-space grammar.
    let add_help = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some("add-terminal"))
        .and_then(|el| el.help)
        .expect("add-terminal should have a tooltip");
    assert!(
        add_help.contains("  "),
        "add-terminal tooltip should include dynamic shortcut: {add_help:?}"
    );
    assert!(!add_help.ends_with('\n') && !add_help.contains("Esc  Esc"));

    // 2. Wide Control Mode tabs and expanded left rails must NOT echo their full visible labels.
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.2);
    let elements = rt.elements();
    for tab_key in [
        "control-tab-graph",
        #[cfg(unix)]
        "control-tab-inbox",
        "control-tab-settings",
    ] {
        let el = elements
            .iter()
            .find(|el| el.key.as_deref() == Some(tab_key))
            .unwrap_or_else(|| panic!("missing {tab_key}"));
        assert!(
            el.help.is_none(),
            "wide control tab {tab_key} must not attach echo tooltip: {:?}",
            el.help
        );
    }
    let close_help = elements
        .iter()
        .find(|el| el.key.as_deref() == Some("close-panel"))
        .and_then(|el| el.help.as_deref())
        .expect("close-panel tooltip");
    assert_eq!(close_help, "返回终端  Esc");
    assert!(!close_help.contains("(Esc)"));

    rt.update(|s, _| s.config.appearance.language = Language::English);
    rt.frame(0.2);
    let english_help = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some("close-panel"))
        .and_then(|el| el.help)
        .expect("English close-panel tooltip");
    assert_eq!(english_help, "Back to terminal  Esc");

    // 3. No element across Overview / Settings → Help / Permissions may have trailing newlines or double Esc.
    for scene in [
        #[cfg(unix)]
        "overview-zh",
        #[cfg(not(unix))]
        "overview",
        "help-zh",
        "permissions-zh",
        #[cfg(unix)]
        "inbox",
    ] {
        rt.update(|s, _| {
            s.close_panel();
            s.config.appearance.language = Language::Chinese;
            SCENES
                .iter()
                .find(|(name, _)| *name == scene)
                .unwrap_or_else(|| panic!("missing scene {scene}"))
                .1(s);
        });
        rt.frame(0.3);
        let elements = rt.elements();
        for el in &elements {
            if let Some(help) = el.help.as_deref() {
                assert!(
                    !help.ends_with('\n') && !help.starts_with('\n'),
                    "scene={scene} key={:?} has stray newline in tooltip: {help:?}",
                    el.key
                );
                assert!(
                    !help.contains("Esc  Esc") && !help.contains("(Esc)"),
                    "scene={scene} key={:?} has malformed Esc shortcut: {help:?}",
                    el.key
                );
            }
        }
        if scene == "help-zh" {
            assert!(
                elements
                    .iter()
                    .any(|el| el.key.as_deref() == Some("help-card-principles")),
                "Settings → Help must render the color & tooltip design principles card"
            );
            for key in [
                "appearance-tab",
                "servers-tab",
                "shortcuts-tab",
                "help-tab",
                "about-tab",
            ] {
                let nav = elements
                    .iter()
                    .find(|el| el.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing {key}"));
                assert!(
                    nav.help.is_none(),
                    "expanded settings nav {key} must not echo label: {:?}",
                    nav.help
                );
            }
        }
    }
}

#[test]
fn vertical_tabs_two_card_layout_clears_traffic_lights_and_places_status_below_overview() {
    let mut cfg = local_config();
    let mut remote = config::Machine::ssh("prod-gpu", "prod-gpu.invalid");
    remote.share_network = false;
    let host = remote.id.clone();
    let page = config::WorkPage::new("eval", &remote);
    let page_id = page.id.clone();
    cfg.active_page_id = page_id.clone();
    cfg.upsert_machine(remote);
    cfg.pages.push(page);
    let mut state = AppState::with_config(cfg);
    state.config.reduce_motion = true;
    let mut s1 =
        terminal::TerminalSession::pending(1, page_id.clone(), "/tmp".into(), "ssh".into(), None);
    // A dormant session has no probe target without a Unix daemon socket.
    s1.disconnect(terminal::SessionStatus::Connecting("connecting".into()));
    let s2 =
        terminal::TerminalSession::pending(2, page_id.clone(), "/tmp".into(), "ssh".into(), None);
    state.sessions.push(s1);
    state.sessions.push(s2);
    state.next_id = 3;
    let view = state.pages.entry(page_id).or_default();
    view.tabs = vec![1, 2];
    view.active = Some(1);
    #[cfg(unix)]
    state.hosts.preview_connected(&host);
    let endpoint = state
        .connection_endpoint(state.config.machine(&host).unwrap())
        .unwrap();
    state.probes.insert_for_test(
        endpoint,
        latency::Service::Ssh,
        vec![latency::Observation {
            at: std::time::Instant::now(),
            reading: latency::Reading::Timed(Duration::from_millis(12)),
        }],
    );

    let mut rt = runtime(state);
    let lights = ui::CHROME.traffic_light_rects().unwrap();
    let inset = ui::CHROME.titlebar_inset();
    rt.set_viewport((1280.0, 800.0), 2.0);
    rt.set_titlebar_inset(inset);
    rt.frame(0.1);

    // Switch to Vertical Tabs from General Settings.
    rt.update(|s, _| s.open_settings());
    rt.frame(0.2);
    rt.update(|_, tx| tx.scroll_into_view("setting-tab-layout-vertical"));
    rt.frame(0.1);
    press_button(&mut rt, "setting-tab-layout-vertical");
    rt.frame(0.1);
    assert_eq!(
        rt.state.config.tab_bar_layout,
        config::TabBarLayout::Vertical
    );
    rt.update(|s, _| s.close_panel());

    for (width, height, scale) in [(1280.0, 800.0, 2.0), (520.0, 360.0, 1.0)] {
        rt.set_viewport((width, height), scale);
        rt.set_titlebar_inset(inset);
        rt.frame(0.3);
        check_controls(&rt, width, inset + 4.0, 0.0);

        let (rail, _) = rt.presented("vertical-tab-rail").unwrap();
        let (divider, _) = rt.presented("vertical-tab-divider").unwrap();
        let (stage, _) = rt.presented("work-stage").unwrap();
        assert!(
            (rail[1] - stage[1]).abs() <= 1.0 && (rail[3] - stage[3]).abs() <= 1.0,
            "left rail and terminal card must form two equal-height cards: rail={rail:?} stage={stage:?}"
        );
        assert!(
            rail[0] + rail[2] <= divider[0] + 0.5 && divider[0] + divider[2] <= stage[0] + 0.5,
            "divider must sit cleanly between rail and stage: rail={rail:?} div={divider:?} stage={stage:?}"
        );

        assert!(
            rt.find("vertical-rail-toggle").is_none(),
            "vertical sidebar collapse toggle should be absent"
        );

        let (qs_rect, _) = rt.presented("quick-switch").unwrap();
        assert!(
            qs_rect[1] >= lights[0][1] + lights[0][3] && qs_rect[2] >= rail[2] - 20.0,
            "full-width workspace switcher must sit cleanly below traffic lights without squeezing: qs={qs_rect:?} rail={rail:?}"
        );

        let (status, _) = rt.presented("work-machine-status").unwrap();
        let (net_chip, _) = rt.presented("work-status-net-chip").unwrap();
        let (lat_chip, _) = rt.presented("work-status-latency-chip").unwrap();
        assert_eq!(
            rt.elements()
                .iter()
                .find(|el| el.key.as_deref() == Some("work-status-latency"))
                .and_then(|el| el.text.as_deref()),
            Some("12 ms")
        );
        let (tab1, _) = rt.presented("terminal-tab-1").unwrap();
        let (tab2, _) = rt.presented("terminal-tab-2").unwrap();
        assert!(
            status[0] > inset
                && (status[1] + status[3] / 2.0 - (lights[0][1] + lights[0][3] / 2.0)).abs() <= 2.0
                && qs_rect[1] >= status[1] + status[3] - 0.5
                && tab1[1] >= qs_rect[1] + qs_rect[3] - 0.5
                && tab2[1] > tab1[1],
            "macOS vertical stack order must be traffic lights + telemetry -> full-width workspace -> two-line cards: status={status:?} qs={qs_rect:?} tab1={tab1:?} tab2={tab2:?}"
        );
        assert!(
            tab1[3] >= 48.0 && rt.presented("tab-sub-1").is_some(),
            "Scheme A vertical terminal cards must render comfortable two-line height: tab1={tab1:?}"
        );
        assert!(
            (net_chip[1] - lat_chip[1]).abs() <= 2.0 && net_chip[0] < lat_chip[0],
            "proxy status and latency sit on the same row: net={net_chip:?} lat={lat_chip:?}"
        );

        let issues = super::layout_audit::layout_violations(&rt.elements(), (width, height));
        assert!(
            issues.is_empty(),
            "vertical tabs layout audit failed at ({width}x{height}):\n{}",
            issues.join("\n")
        );
    }
}

#[test]
fn vertical_tab_divider_resizes_clamps_both_bounds_with_red_limit_and_reorders_tabs() {
    let mut state = state_with_terminal();
    state.config.reduce_motion = true;
    state.config.tab_bar_layout = config::TabBarLayout::Vertical;
    let first = state.focused_id().unwrap();
    state.add_terminal();
    let second = state.focused_id().unwrap();

    let mut rt = runtime(state);
    let inset = ui::CHROME.titlebar_inset();
    rt.set_viewport((1280.0, 800.0), 1.0);
    rt.set_titlebar_inset(inset);
    rt.frame(0.2);

    let (initial_rail, _) = rt.presented("vertical-tab-rail").unwrap();
    let (div_x, div_y) = rt.find("vertical-tab-divider").unwrap();

    // Drag mid-seam divider slightly right -> expands smoothly within bounds without red stop.
    rt.pointer_move(div_x, div_y);
    rt.pointer_down(div_x, div_y);
    rt.pointer_move(div_x + 40.0, div_y);
    rt.frame(0.25);
    assert!(!rt.state.vertical_tab_at_limit);
    let (mid_rail, _) = rt.presented("vertical-tab-rail").unwrap();
    assert!(
        mid_rail[2] > initial_rail[2] + 30.0,
        "rail should grow on drag: before={initial_rail:?} mid={mid_rail:?}"
    );

    // Drag far right past hard maximum -> clamps at max width and activates red limit flag.
    rt.pointer_move(div_x + 400.0, div_y);
    rt.frame(0.3);
    assert!(
        rt.state.vertical_tab_at_limit,
        "dragging past max right limit must trigger red limit feedback"
    );
    let (clamped_rail, _) = rt.presented("vertical-tab-rail").unwrap();
    assert!(
        (clamped_rail[2] - config::MAX_VERTICAL_TAB_WIDTH).abs() <= 1.0,
        "rail must clamp strictly at MAX_VERTICAL_TAB_WIDTH: {clamped_rail:?}"
    );

    // Drag far left past hard minimum -> clamps at MIN_VERTICAL_TAB_WIDTH and activates red limit flag.
    rt.pointer_move(div_x - 400.0, div_y);
    rt.frame(0.32);
    assert!(
        rt.state.vertical_tab_at_limit,
        "dragging past min left limit must trigger red limit feedback"
    );
    let (min_rail, _) = rt.presented("vertical-tab-rail").unwrap();
    assert!(
        (min_rail[2] - config::MIN_VERTICAL_TAB_WIDTH).abs() <= 1.0,
        "rail must clamp strictly at MIN_VERTICAL_TAB_WIDTH: {min_rail:?}"
    );

    // Release clears limit highlight cleanly.
    rt.pointer_up(div_x - 400.0, div_y);
    rt.frame(0.35);
    assert!(!rt.state.vertical_tab_at_limit);
    assert!(rt.state.vertical_tab_drag.is_none());

    // Clicking a tab card switches focus cleanly.
    press_button(&mut rt, &format!("terminal-tab-{first}"));
    rt.frame(0.45);
    assert_eq!(rt.state.focused_id(), Some(first));

    // Reorder tabs vertically by dragging downward.
    let (t1_x, t1_y) = rt.find(&format!("terminal-tab-{first}")).unwrap();
    let (_, t2_y) = rt.find(&format!("terminal-tab-{second}")).unwrap();
    assert!(t1_y < t2_y);
    rt.pointer_move(t1_x, t1_y);
    rt.pointer_down(t1_x, t1_y);
    rt.pointer_move(t1_x, t1_y + 42.0);
    rt.frame(0.55);
    rt.pointer_up(t1_x, t1_y + 42.0);
    rt.frame(0.6);
    assert_eq!(
        rt.state.current_view().unwrap().tabs,
        vec![second, first],
        "vertical drag should reorder tabs cleanly"
    );

    // Switch back to Horizontal Tabs from General Settings and verify top bar returns.
    rt.update(|s, _| s.open_settings());
    rt.frame(0.65);
    rt.update(|_, tx| tx.scroll_into_view("setting-tab-layout-horizontal"));
    rt.frame(0.7);
    press_button(&mut rt, "setting-tab-layout-horizontal");
    rt.frame(0.75);
    rt.update(|s, _| s.close_panel());
    rt.frame(0.8);
    assert_eq!(
        rt.state.config.tab_bar_layout,
        config::TabBarLayout::Horizontal
    );
    assert!(rt.find("vertical-tab-rail").is_none());
    assert!(rt.find("terminal-tabs").is_some());
}

#[test]
fn vertical_tab_bounds_respects_min_max_and_window_protection() {
    assert_eq!(config::DEFAULT_VERTICAL_TAB_WIDTH, 240.0);
    assert_eq!(config::MIN_VERTICAL_TAB_WIDTH, 200.0);
    assert_eq!(config::MAX_VERTICAL_TAB_WIDTH, 360.0);

    // Wide desktop windows unlock the full 200..360 pt Scheme A range.
    assert_eq!(AppState::vertical_tab_bounds(1600.0, 78.0), (200.0, 360.0));
    assert_eq!(AppState::vertical_tab_bounds(1280.0, 78.0), (200.0, 360.0));
    assert_eq!(AppState::vertical_tab_bounds(1280.0, 0.0), (200.0, 360.0));

    // Half-screen windows proportionally cap max width at 42% while keeping >=360pt for terminal.
    let (min_half, max_half) = AppState::vertical_tab_bounds(720.0, 78.0);
    assert_eq!(min_half, 200.0);
    assert!((max_half - 720.0 * 0.42).abs() <= 0.5);
    assert!(720.0 - max_half >= 360.0);

    // Compact windows clamp max smoothly while keeping min readable.
    let (min_compact, max_compact) = AppState::vertical_tab_bounds(600.0, 78.0);
    assert_eq!(min_compact, 200.0);
    assert_eq!(max_compact, 240.0);

    // Very narrow windows yield below 200pt gracefully instead of crushing the terminal.
    let (min_narrow, max_narrow) = AppState::vertical_tab_bounds(440.0, 78.0);
    assert!((166.0..200.0).contains(&min_narrow));
    assert_eq!(min_narrow, max_narrow);
}

#[cfg(unix)]
#[test]
fn vertical_tabs_scheme_a_aligns_vertical_spine_splits_agent_titles_and_supports_linux_header() {
    let mut cfg = local_config();
    let mut remote = config::Machine::ssh("forgets", "forgets.invalid");
    remote.share_network = false;
    let host = remote.id.clone();
    let page = config::WorkPage::new("software", &remote);
    let page_id = page.id.clone();
    cfg.active_page_id = page_id.clone();
    cfg.tab_bar_layout = config::TabBarLayout::Vertical;
    cfg.upsert_machine(remote);
    cfg.pages.push(page);

    let mut state = AppState::with_config(cfg);
    state.config.reduce_motion = true;
    let s1 = terminal::TerminalSession::preview(
        1,
        page_id.clone(),
        "zsh",
        "/home/hw/retty",
        b"\x1b]0;Antigravity CLI \xc2\xb7 Design multi-agent\x07",
    );
    let s2 = terminal::TerminalSession::preview(
        2,
        page_id.clone(),
        "zsh",
        "/home/hw/pkuhelper",
        // First \x07 terminates OSC 0; second \x07 is an explicit BEL that drives tab-bell-2.
        b"\x1b]0;Antigravity\x07\x07",
    );
    let s3 = terminal::TerminalSession::preview(
        3,
        page_id.clone(),
        "/bin/zsh",
        "/home/hw/projects/demo",
        b"",
    );
    state.sessions.extend([s1, s2, s3]);
    state.next_id = 4;
    let view = state.pages.entry(page_id).or_default();
    view.tabs = vec![1, 2, 3];
    view.active = Some(1);
    view.tab_meta.entry(1).or_default().handle = Some("term01".into());
    view.tab_meta.entry(2).or_default().handle = Some("term02".into());
    state.hosts.preview_connected(&host);
    let endpoint = state
        .connection_endpoint(state.config.machine(&host).unwrap())
        .unwrap();
    state.probes.insert_for_test(
        endpoint,
        latency::Service::Ssh,
        vec![latency::Observation {
            at: std::time::Instant::now(),
            reading: latency::Reading::Timed(Duration::from_millis(49)),
        }],
    );

    let mut rt = runtime(state);
    let inset = ui::CHROME.titlebar_inset();
    rt.set_viewport((1280.0, 800.0), 2.0);
    rt.set_chrome_insets(rune::ChromeInsets::new(inset, 0.0, 0.0));
    rt.set_titlebar_inset(inset);
    rt.frame(0.2);

    // 1. Verify smart two-line copy splits repeated "Antigravity · " prefix cleanly.
    let elems = rt.elements();
    let text_of = |key: &str| {
        elems
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.text.as_deref())
    };
    assert_eq!(text_of("tab-label-1"), Some("retty"));
    assert_eq!(text_of("tab-sub-1"), Some("Design multi-agent"));
    // Full raw OSC program title remains intact in the tab hover tooltip.
    let tab1_help = elems
        .iter()
        .find(|e| e.key.as_deref() == Some("tab-label-1"))
        .and_then(|e| e.help.as_deref())
        .unwrap_or("");
    assert!(
        tab1_help.contains("Antigravity CLI · Design multi-agent"),
        "full program title must stay in hover tooltip: {tab1_help:?}"
    );
    assert_eq!(text_of("tab-label-2"), Some("pkuhelper"));
    assert_eq!(text_of("tab-sub-2"), Some("Antigravity"));
    assert_eq!(text_of("tab-label-3"), Some("demo"));
    assert_eq!(text_of("tab-sub-3"), Some("zsh · ~/projects/demo"));

    // Ordinary non-Agent tabs keep clean cards with no right-edge `@handle` pill (still in tooltip).
    assert!(rt.find("tab-handle-1").is_none());
    assert!(rt.presented("close-tab-1").is_some());
    assert!(tab1_help.contains("(@term01)"));
    // Bell on inactive tab 2 surfaces via the left bell icon without duplicating "终端响铃 · " on line 2.
    assert!(rt.presented("tab-bell-2").is_some());

    // 2. Verify workspace switcher and two-line terminal cards share one calm vertical text spine.
    let (ctx_label, _) = rt.presented("work-context-label").unwrap();
    let (tab1_label, _) = rt.presented("tab-label-1").unwrap();
    let (tab1_sub, _) = rt.presented("tab-sub-1").unwrap();
    assert!(
        (ctx_label[0] - tab1_label[0]).abs() <= 1.0 && (tab1_label[0] - tab1_sub[0]).abs() <= 1.0,
        "sidebar sections must share one vertical text spine: ctx={ctx_label:?} title={tab1_label:?} sub={tab1_sub:?}"
    );

    // 3. Verify window dragging works across the macOS header strip (both open gap AND directly on
    //    the passive proxy/latency chips) as well as the blank sidebar area below tabs without
    //    stealing clicks/drags from interactive controls.
    let (header, _) = rt.presented("vertical-rail-header").unwrap();
    let header_gap_x = inset + 12.0;
    let header_gap_y = header[1] + header[3] / 2.0;
    rt.pointer_move(header_gap_x, header_gap_y);
    rt.pointer_down(header_gap_x, header_gap_y);
    rt.pointer_move(header_gap_x + 16.0, header_gap_y + 4.0);
    assert_eq!(
        rt.take_titlebar_action(),
        Some(rune::TitlebarAction::Drag),
        "dragging open strip beside macOS traffic lights must drag the window"
    );
    rt.pointer_up(header_gap_x + 16.0, header_gap_y + 4.0);

    let (net_chip, _) = rt.presented("work-status-net-chip").unwrap();
    let net_x = net_chip[0] + net_chip[2] * 0.5;
    let net_y = net_chip[1] + net_chip[3] * 0.5;
    rt.pointer_move(net_x, net_y);
    rt.pointer_down(net_x, net_y);
    rt.pointer_move(net_x + 16.0, net_y + 4.0);
    assert_eq!(
        rt.take_titlebar_action(),
        Some(rune::TitlebarAction::Drag),
        "dragging directly on passive proxy chip in macOS top strip must also drag the window"
    );
    rt.pointer_up(net_x + 16.0, net_y + 4.0);

    let (lat_chip, _) = rt.presented("work-status-latency-chip").unwrap();
    let lat_x = lat_chip[0] + lat_chip[2] * 0.5;
    let lat_y = lat_chip[1] + lat_chip[3] * 0.5;
    rt.pointer_move(lat_x, lat_y);
    rt.pointer_down(lat_x, lat_y);
    rt.pointer_move(lat_x + 16.0, lat_y + 4.0);
    assert_eq!(
        rt.take_titlebar_action(),
        Some(rune::TitlebarAction::Drag),
        "dragging directly on passive latency chip in macOS top strip must also drag the window"
    );
    rt.pointer_up(lat_x + 16.0, lat_y + 4.0);

    let (rail, _) = rt.presented("vertical-tab-rail").unwrap();
    let (tab3, _) = rt.presented("terminal-tab-3").unwrap();
    let blank_x = rail[0] + rail[2] * 0.5;
    let blank_y = tab3[1] + tab3[3] + 80.0;
    rt.pointer_move(blank_x, blank_y);
    rt.pointer_down(blank_x, blank_y);
    rt.pointer_move(blank_x + 16.0, blank_y + 6.0);
    assert_eq!(
        rt.take_titlebar_action(),
        Some(rune::TitlebarAction::Drag),
        "dragging empty lower area of the vertical sidebar must drag the window"
    );
    rt.pointer_up(blank_x + 16.0, blank_y + 6.0);

    // AppKit takes over dragging on mouse-down. Linux waits for movement.
    // Neither press in a stationary double-click may request titlebar zoom.
    for elapsed in [0.55, 0.05] {
        rt.frame(elapsed);
        rt.pointer_down(blank_x, blank_y);
        assert_eq!(
            rt.take_titlebar_action(),
            cfg!(target_os = "macos").then_some(rune::TitlebarAction::Drag),
            "double-clicking empty sidebar body must not trigger titlebar zoom"
        );
        rt.pointer_up(blank_x, blank_y);
        assert_eq!(rt.take_titlebar_action(), None);
    }

    // Interactive children (tab cards) still keep their own presses without starting window drag.
    let (tab2_x, tab2_y) = rt.find("terminal-tab-2").unwrap();
    rt.pointer_move(tab2_x, tab2_y);
    rt.pointer_down(tab2_x, tab2_y);
    rt.pointer_up(tab2_x, tab2_y);
    rt.frame(0.65);
    assert_eq!(rt.take_titlebar_action(), None);
    assert_eq!(rt.state.focused_id(), Some(2));

    // 4. Verify Linux/Windows (no left traffic lights: inset = 0.0) renders full-width workspace
    //    switcher at the top, followed by aligned proxy/latency telemetry on the vertical spine.
    rt.set_viewport((1280.0, 800.0), 1.0);
    // Rune tracks the host's native controls separately from the titlebar fallback.
    rt.set_chrome_insets(rune::ChromeInsets::default());
    rt.set_titlebar_inset(0.0);
    rt.frame(0.7);
    assert!(rt.find("vertical-rail-toggle").is_none());
    let (rail_linux, _) = rt.presented("vertical-tab-rail").unwrap();
    let (qs_linux, _) = rt.presented("quick-switch").unwrap();
    let (ctx_linux, _) = rt.presented("work-context-label").unwrap();
    let (net_linux, _) = rt.presented("work-status-net-label").unwrap();
    let (tab1_linux, _) = rt.presented("tab-label-1").unwrap();
    assert!(
        net_linux[1] >= qs_linux[1] + qs_linux[3] && tab1_linux[1] >= net_linux[1] + net_linux[3],
        "telemetry sits between the workspace switcher and the first tab"
    );
    assert!(
        (qs_linux[1] - (rail_linux[1] + 8.0)).abs() <= 2.0 && qs_linux[2] >= rail_linux[2] - 20.0,
        "without traffic lights, full-width workspace switcher sits directly at top of card: rail={rail_linux:?} qs={qs_linux:?}"
    );
    assert!(
        (ctx_linux[0] - net_linux[0]).abs() <= 1.0 && (ctx_linux[0] - tab1_linux[0]).abs() <= 1.0,
        "Linux vertical sidebar aligns workspace, proxy status, and tabs on one vertical spine: ctx={ctx_linux:?} net={net_linux:?} tab={tab1_linux:?}"
    );
    let issues = super::layout_audit::layout_violations(&rt.elements(), (1280.0, 800.0));
    assert!(
        issues.is_empty(),
        "Linux vertical tabs layout audit failed:\n{}",
        issues.join("\n")
    );
}

#[test]
fn vertical_cards_focus_highlight_switch_flash_and_action_toasts() {
    let mut cfg = local_config();
    cfg.tab_bar_layout = config::TabBarLayout::Vertical;
    let mut state = AppState::with_config(cfg);
    state.add_terminal();
    let first = state.focused_id().unwrap();
    state.add_terminal();
    let second = state.focused_id().unwrap();
    // Cold startup / add_terminal must not leave a stale switch flash on the second tab.
    state.switch_flash = None;
    let mut rt = runtime(state);
    rt.set_viewport((1280.0, 800.0), 2.0);
    rt.set_titlebar_inset(ui::CHROME.titlebar_inset());
    rt.frame(0.1);

    // 1. Active vertical tab renders distinct focus highlight card + left accent bar.
    assert!(rt.presented(&format!("tab-active-bg-{second}")).is_some());
    assert!(rt.presented(&format!("tab-active-bar-{second}")).is_some());
    assert!(rt.presented(&format!("tab-active-bg-{first}")).is_none());

    // 2. Switching to another terminal triggers a perimeter flash strictly inside the target card,
    //    then expires automatically after its deadline.
    press_button(&mut rt, &format!("terminal-tab-{first}"));
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(first));
    let (flash_id, flash_seq, _) = rt
        .state
        .switch_flash
        .expect("switch flash armed on tab switch");
    assert_eq!(flash_id, first);
    let (surface, _) = rt.presented(&format!("surface-{first}")).unwrap();
    let (pulse, _) = rt
        .presented(&format!("pane-switch-pulse-{first}-{flash_seq}"))
        .expect("perimeter flash must render on newly focused terminal");
    assert!(
        (pulse[0] - surface[0]).abs() <= 1.0
            && (pulse[1] - surface[1]).abs() <= 1.0
            && (pulse[2] - surface[2]).abs() <= 1.0
            && (pulse[3] - surface[3]).abs() <= 1.0,
        "perimeter flash must align with surface card: surface={surface:?} pulse={pulse:?}"
    );
    assert!(rt.presented(&format!("tab-active-bg-{first}")).is_some());
    assert!(rt.presented(&format!("tab-active-bar-{first}")).is_some());

    // Flash clears cleanly once its crisp ~300ms duration elapses.
    rt.frame(0.45);
    assert!(rt.state.switch_flash.is_none());
    assert!(
        rt.presented(&format!("pane-switch-pulse-{first}-{flash_seq}"))
            .is_none()
    );

    // 3. Regaining OS window focus (Cmd+Tab) must NOT trigger a jarring full-pane switch flash,
    //    while still recording focus regain for clipboard debounce.
    let now = rt.state.last_clock;
    rt.state.on_window_focus_changed(false, now);
    rt.state.on_window_focus_changed(true, now + 0.05);
    rt.frame(0.05);
    assert!(rt.state.switch_flash.is_none());

    // Reduced motion keeps a brief calm static edge cue (~200ms) without sequence animation.
    rt.state.config.reduce_motion = true;
    press_button(&mut rt, &format!("terminal-tab-{second}"));
    rt.frame(0.05);
    let rm_seq = rt
        .state
        .switch_flash
        .map(|(_, seq, _)| seq)
        .expect("switch flash should still cue under reduced motion");
    assert!(
        rt.presented(&format!("pane-switch-pulse-{second}-{rm_seq}"))
            .is_some()
    );
    rt.frame(0.25);
    assert!(rt.state.switch_flash.is_none());
    rt.state.config.reduce_motion = false;
    press_button(&mut rt, &format!("terminal-tab-{first}"));
    rt.frame(0.45);

    // 4. External clipboard change (e.g. text_input Cmd+C or local pbcopy) shows Copied toast
    //    only while window is focused and outside focus-regain / self-copy debounce windows.
    let base = rt.state.last_clock;
    rt.state.notice = None;
    rt.state.on_window_focus_changed(false, base);
    rt.state.handle_clipboard_change(base + 0.1);
    assert!(
        rt.state.notice.is_none(),
        "background clipboard changes must be ignored while unfocused"
    );
    rt.state.on_window_focus_changed(true, base + 0.2);
    rt.state.handle_clipboard_change(base + 0.35);
    assert!(
        rt.state.notice.is_none(),
        "clipboard changes immediately after regaining focus must be ignored"
    );
    rt.state.handle_clipboard_change(base + 1.0);
    rt.frame(0.05);
    let lang = rt.state.config.appearance.language.messages();
    assert_eq!(
        rt.state.notice.as_deref(),
        Some(tr!(@get lang, "terminal.copied"))
    );

    // Vertical-mode toast anchors inside the right-hand terminal stage rather than straddling the rail.
    let (rail, _) = rt.presented("vertical-tab-rail").unwrap();
    let (stage, _) = rt.presented("work-stage").unwrap();
    let (notice_rect, _) = rt.presented("notice").unwrap();
    let notice_center_x = notice_rect[0] + notice_rect[2] * 0.5;
    let stage_center_x = stage[0] + stage[2] * 0.5;
    assert!(
        notice_rect[0] >= rail[0] + rail[2],
        "vertical-mode toast must not overlap sidebar: rail={rail:?} notice={notice_rect:?}"
    );
    assert!(
        (notice_center_x - stage_center_x).abs() <= 4.0,
        "vertical-mode toast must center over terminal stage: stage={stage:?} notice={notice_rect:?}"
    );

    // Specific Retty copy toast is not clobbered by the trailing OS clipboard notification.
    let copy_at = rt.state.last_clock;
    rt.state.acknowledge(tr!(@get lang, "logs.copiedReport"));
    rt.state.handle_clipboard_change(copy_at + 0.15);
    assert_eq!(
        rt.state.notice.as_deref(),
        Some(tr!(@get lang, "logs.copiedReport"))
    );

    // 5. Key terminal actions emit crisp toasts and increment notice_seq.
    let seq_before = rt.state.notice_seq;
    rt.state.clear_history();
    assert_eq!(
        rt.state.notice.as_deref(),
        Some(tr!(@get lang, "terminal.cleared"))
    );
    assert!(rt.state.notice_seq > seq_before);

    rt.state.select_all();
    assert_eq!(
        rt.state.notice.as_deref(),
        Some(tr!(@get lang, "terminal.selectedAll"))
    );

    rt.state.zoom(1.0);
    assert!(
        rt.state.notice.as_deref().is_some_and(|m| m.contains("pt")),
        "zoom must announce new font size: {:?}",
        rt.state.notice
    );
    rt.state.zoom(0.0);
    assert!(
        rt.state.notice.as_deref().is_some_and(|m| m.contains("pt")),
        "zoom reset must announce default font size: {:?}",
        rt.state.notice
    );

    rt.state.toggle_terminal_pin(first);
    assert_eq!(
        rt.state.notice.as_deref(),
        Some(tr!(@get lang, "terminal.pinned"))
    );
    rt.state.toggle_terminal_pin(first);
    assert_eq!(
        rt.state.notice.as_deref(),
        Some(tr!(@get lang, "terminal.unpinned"))
    );

    rt.state
        .paste_clipboard(first, &rune::ClipboardContent::new("hello world"));
    assert_eq!(
        rt.state.notice.as_deref(),
        Some(tr!(@get lang, "terminal.pasted"))
    );

    // Layout audit clean with toast + focus highlight + vertical cards active across sizes.
    for vp in [(1280.0, 800.0), (520.0, 360.0)] {
        rt.set_viewport(vp, 1.0);
        rt.frame(3.4);
        let issues = super::layout_audit::layout_violations(&rt.elements(), vp);
        assert!(
            issues.is_empty(),
            "vertical cards + toast layout audit failed at {vp:?}:\n{}",
            issues.join("\n")
        );
    }
}
