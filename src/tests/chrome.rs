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
fn inactive_tabs_show_subtle_dividers_and_relax_title_width() {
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
    assert!(rt.presented(&format!("tab-divider-{first}")).is_none());
    assert!(rt.presented(&format!("tab-divider-{second}")).is_some());
    assert!(rt.presented(&format!("tab-divider-{third}")).is_some());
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
    let s1 =
        terminal::TerminalSession::pending(1, page_id.clone(), "/tmp".into(), "ssh".into(), None);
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

        let (qs_x, qs_y) = rt.find("quick-switch").unwrap();
        assert!(
            qs_x > inset && (qs_y - (lights[0][1] + lights[0][3] / 2.0)).abs() <= 1.5,
            "overview button must align with traffic lights on the right: qs=({qs_x},{qs_y}) inset={inset}"
        );

        let (status, _) = rt.presented("work-machine-status").unwrap();
        let (net_chip, _) = rt.presented("work-status-net-chip").unwrap();
        let (lat_chip, _) = rt.presented("work-status-latency-chip").unwrap();
        let (tab1, _) = rt.presented("terminal-tab-1").unwrap();
        let (tab2, _) = rt.presented("terminal-tab-2").unwrap();
        assert!(
            status[1] >= qs_y && tab1[1] >= status[1] + status[3] - 0.5 && tab2[1] > tab1[1],
            "vertical stack order must be overview -> proxy/latency -> vertical tabs: qs_y={qs_y} status={status:?} tab1={tab1:?} tab2={tab2:?}"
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
fn vertical_tab_divider_resizes_clamps_with_red_limit_and_collapses_to_status_rail() {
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

    // Release clears limit highlight cleanly.
    rt.pointer_up(div_x + 400.0, div_y);
    rt.frame(0.35);
    assert!(!rt.state.vertical_tab_at_limit);
    assert!(rt.state.vertical_tab_drag.is_none());

    // Collapse to status-icon rail and verify traffic-light clearance + status icon presence.
    press_button(&mut rt, "vertical-rail-toggle");
    rt.frame(0.4);
    assert!(rt.state.config.vertical_tab_collapsed);
    check_controls(&rt, 1280.0, inset + 4.0, 0.0);
    let (collapsed_rail, _) = rt.presented("vertical-tab-rail").unwrap();
    assert!(
        collapsed_rail[2] < 100.0,
        "collapsed rail should shrink to compact icon rail: {collapsed_rail:?}"
    );
    assert!(rt.find(&format!("tab-label-{first}")).is_none());
    assert!(rt.find(&format!("tab-leading-{first}")).is_some());
    assert!(rt.find(&format!("tab-leading-{second}")).is_some());

    // Clicking the status icon in collapsed rail switches focus cleanly.
    press_button(&mut rt, &format!("terminal-tab-{first}"));
    rt.frame(0.45);
    assert_eq!(rt.state.focused_id(), Some(first));

    // Expand back and reorder tabs vertically by dragging downward.
    press_button(&mut rt, "vertical-rail-toggle");
    rt.frame(0.5);
    assert!(!rt.state.config.vertical_tab_collapsed);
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
