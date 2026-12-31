use super::*;

fn visible_rect(rt: &Runtime<AppState>, key: &str, min_opacity: f32) -> [f32; 4] {
    let item = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"));
    assert!(
        item.opacity >= min_opacity,
        "{key} briefly disappears at opacity {}",
        item.opacity
    );
    item.rect
}

#[cfg(unix)]
fn desktop() -> AppState {
    let mut state = AppState::with_config(local_config());
    SCENES
        .iter()
        .find(|(name, _)| *name == "desktop-zh")
        .unwrap()
        .1(&mut state);
    state
}

#[cfg(unix)]
#[test]
fn manual_navigation_and_notification_arrival_do_not_create_back_history() {
    let mut state = desktop();
    let tabs = state.active_view().tabs;
    assert!(!state.attention_candidates().is_empty());
    for id in [tabs[2], tabs[0], tabs[4], tabs[1]] {
        state.activate_terminal(id);
        assert!(!state.can_return_from_attention());
    }
    let mut rt = runtime(state);
    rt.frame(0.);
    assert!(rt.find("top-attention-return").is_none());
    press_button(&mut rt, &format!("terminal-tab-{}", tabs[0]));
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(tabs[0]));
    assert!(rt.find("top-attention-return").is_none());
    rt.update(|s, _| s.activate_notification(2));
    rt.frame(0.2);
    press_button(&mut rt, "top-attention-return");
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(tabs[0]));
    assert!(rt.find("top-attention-return").is_none());
}

#[cfg(unix)]
#[test]
fn only_notification_departures_are_remembered_between_manual_switches() {
    let mut state = desktop();
    let tabs = state.active_view().tabs;
    let (a, b, c) = (tabs[1], tabs[2], tabs[0]);
    assert!(state.jump_to_attention(b));
    state.activate_terminal(c);
    assert_eq!(state.attention_return_target().unwrap().id, a);
    state.activate_notification(2);
    assert_eq!(
        state.focused_id(),
        Some(state.notify_center.find(2).unwrap().session_id)
    );
    for interrupted in [c, a] {
        assert!(state.return_from_attention());
        assert_eq!(state.focused_id(), Some(interrupted));
    }
    assert!(!state.can_return_from_attention());
}

#[cfg(unix)]
#[test]
fn jumping_away_during_a_resize_releases_the_old_divider() {
    let mut rt = runtime(desktop());
    rt.frame(0.);
    let (x, y) = rt.find("divider").unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.frame(0.02);
    assert!(rt.state.tree_divider_start.is_some());
    rt.update(|s, _| s.activate_notification(2));
    rt.frame(0.02);
    assert!(rt.state.tree_divider_start.is_none());
    rt.cancel_pointer();
    rt.frame(0.02);
    assert!(rt.state.return_from_attention());
    rt.frame(0.2);
    assert!(rt.find("divider").is_some());
    assert!(rt.state.stuck_drag_state().is_none());
}

#[cfg(unix)]
#[test]
fn narrow_workspace_settings_keep_the_full_environment_label() {
    let mut state = desktop();
    state.config.appearance.language = i18n::Language::English;
    state.config.reduce_motion = true;
    let page = state.active_page_id();
    let mut rt = runtime(state);
    let size = (780., 560.);
    rt.set_viewport(size, 1.25);
    rt.update(|s, _| s.inspect_page_in_overview(&page));
    rt.frame(0.2);
    let elements = rt.elements();
    assert!(
        elements
            .iter()
            .any(|el| el.text.as_deref().is_some_and(|t| t.contains("KEY=VALUE")))
    );
    let issues = super::layout_audit::layout_violations(&elements, size);
    assert!(issues.is_empty(), "{}", issues.join("\n"));
}

#[cfg(unix)]
#[test]
fn hovering_back_highlights_only_the_next_live_pane_without_stealing_input() {
    let mut state = desktop();
    let tabs = state.active_view().tabs;
    let (a, b, c) = (tabs[5], tabs[4], tabs[3]);
    state.activate_terminal(a);
    assert!(state.jump_to_attention(b));
    assert!(state.jump_to_attention(c));
    let mut rt = runtime(state);
    rt.frame(0.);
    let focus = focused_key(&rt);
    let pane = visible_rect(&rt, &format!("surface-{b}"), 0.99);
    let back = "top-attention-return";
    let ring = |id| format!("return-highlight-{id}");
    assert!(rt.find(&ring(b)).is_none());
    let (x, y) = rt.find(back).unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.2);
    assert_eq!(visible_rect(&rt, &ring(b), 0.99), pane);
    assert_eq!(visible_rect(&rt, &format!("surface-{b}"), 0.99), pane);
    assert!(rt.find(&ring(a)).is_none() && rt.find(&ring(c)).is_none());
    assert_eq!(rt.state.focused_id(), Some(c));
    assert_eq!(focused_key(&rt), focus);
    assert!(rt.state.terminal_active());
    assert!(rt.find("attention-depth").is_none());
    assert!(rt.find("attention-path").is_none());
    rt.update(|s, _| s.window_focused = false);
    rt.frame(0.2);
    assert!(rt.find(&ring(b)).is_none());
    rt.update(|s, _| s.window_focused = true);
    rt.frame(0.2);
    assert_eq!(visible_rect(&rt, &ring(b), 0.99), pane);
    rt.pointer_move(50., 220.);
    rt.frame(0.2);
    assert!(rt.find(&ring(b)).is_none());
    assert_eq!(rt.state.focused_id(), Some(c));
    rt.pointer_move(x, y);
    rt.frame(0.2);
    rt.update(|s, _| s.close_terminal(b));
    rt.frame(0.2);
    assert!(rt.find(&ring(b)).is_none());
    assert_eq!(
        visible_rect(&rt, &ring(a), 0.99),
        visible_rect(&rt, &format!("surface-{a}"), 0.99)
    );
    assert_eq!(rt.state.focused_id(), Some(c));
    press_button(&mut rt, back);
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(a));
    assert_eq!(focused_key(&rt).as_deref(), Some(app::SECONDARY_PANE));
    assert!(rt.find(&ring(a)).is_none());
    assert!(rt.find(back).is_none());
    assert!(!rt.state.return_hovered);
}

#[cfg(unix)]
#[test]
fn back_hover_highlights_a_background_tab_but_never_switches_workspaces() {
    let mut state = desktop();
    state.config.reduce_motion = true;
    let tabs = state.active_view().tabs;
    let page = state.active_page_id();
    let a = state.focused_id().unwrap();
    assert!(state.jump_to_attention(tabs[4]));
    let mut rt = runtime(state);
    rt.frame(0.);
    let (x, y) = rt.find("top-attention-return").unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.2);
    assert_eq!(
        visible_rect(&rt, &format!("return-highlight-{a}"), 0.99),
        visible_rect(&rt, &format!("terminal-tab-{a}"), 0.99)
    );
    assert_eq!(rt.state.focused_id(), Some(tabs[4]));
    rt.update(|s, _| s.activate_notification(2));
    rt.frame(0.2);
    assert_ne!(rt.state.active_page_id(), page);
    let other = rt.state.focused_id();
    rt.pointer_move(x, y);
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), other);
    assert!(!rt.elements().iter().any(|e| {
        e.key
            .as_deref()
            .is_some_and(|k| k.starts_with("return-highlight-"))
    }));
    press_button(&mut rt, "top-attention-return");
    rt.frame(0.2);
    assert_eq!(rt.state.active_page_id(), page);
    assert_eq!(rt.state.focused_id(), Some(tabs[4]));
}

#[cfg(unix)]
#[test]
fn removing_a_revisited_pane_skips_every_occurrence_and_adjacent_duplicates() {
    let mut state = desktop();
    let tabs = state.active_view().tabs;
    let (a, b, c, d) = (tabs[1], tabs[2], tabs[4], tabs[5]);
    for id in [b, c, b, c, b, d] {
        assert!(state.jump_to_attention(id));
    }
    state.close_terminal(c);
    assert_eq!(state.attention_return_target().unwrap().id, b);
    assert!(state.return_from_attention());
    assert_eq!(state.focused_id(), Some(b));
    assert!(state.return_from_attention());
    assert_eq!(state.focused_id(), Some(a));
    assert!(!state.can_return_from_attention());
    for id in [b, d] {
        assert!(state.jump_to_attention(id));
    }
    state
        .session_mut(b)
        .unwrap()
        .disconnect(terminal::SessionStatus::Exited(Some(0)));
    assert_eq!(state.attention_return_target().unwrap().id, a);
    assert!(state.return_from_attention());
    assert_eq!(state.focused_id(), Some(a));
}

#[cfg(unix)]
#[test]
fn back_confirmation_pops_only_the_requested_step_once() {
    for close_while_waiting in [false, true] {
        let mut state = desktop();
        let tabs = state.active_view().tabs;
        let (a, b, c) = (tabs[1], tabs[2], tabs[4]);
        assert!(state.jump_to_attention(b));
        assert!(state.jump_to_attention(c));
        let mut rt = runtime(state);
        rt.frame(0.);
        rt.update(|s, _| s.open_servers_settings());
        rt.frame(0.2);
        rt.update(|s, _| {
            *s.server_field(0) = rune::TextEdit::new("Pending draft");
            assert!(!s.return_from_attention());
        });
        rt.frame(0.2);
        rt.key(Key::Escape.into());
        rt.frame(0.2);
        assert_eq!(rt.state.server_field(0).text, "Pending draft");
        assert_eq!(rt.state.focused_id(), Some(c));
        assert_eq!(rt.state.attention_return_target().unwrap().id, b);
        rt.update(|s, _| {
            assert!(!s.return_from_attention());
            if close_while_waiting {
                s.close_terminal(b);
            }
        });
        rt.frame(0.2);
        press_button(&mut rt, "confirm-remove");
        rt.frame(0.2);
        if close_while_waiting {
            assert_eq!(rt.state.focused_id(), Some(c));
            assert!(matches!(rt.state.panel, app::Panel::Settings(_)));
            rt.update(|s, _| s.close_panel());
        } else {
            assert_eq!(rt.state.focused_id(), Some(b));
        }
        assert_eq!(rt.state.attention_return_target().unwrap().id, a);
        assert!(rt.state.return_from_attention());
        assert_eq!(rt.state.focused_id(), Some(a));
        assert!(!rt.state.can_return_from_attention());
    }
}

#[cfg(unix)]
#[test]
fn explicit_return_skips_pending_alerts_and_retains_them_for_the_next_jump() {
    let mut state = desktop();
    let origin = state.focused_id().unwrap();
    assert!(state.attention_candidates().len() >= 2);
    assert!(state.jump_next_attention());
    let first = state.focused_id().unwrap();
    assert_ne!(first, origin);
    let mut rt = runtime(state);
    rt.set_viewport((520., 440.), 1.);
    rt.set_titlebar_inset(ui::CHROME.titlebar_inset());
    rt.frame(0.);
    assert!(!rt.state.attention_candidates().is_empty());
    press_button(&mut rt, "top-attention-return");
    rt.frame(1. / 60.);
    assert_eq!(rt.state.focused_id(), Some(origin));
    assert!(!rt.state.can_return_from_attention());
    assert!(rt.state.jump_next_attention());
}

#[cfg(unix)]
#[test]
fn returns_unwind_same_named_panes_in_order_even_after_reordering() {
    let mut state = desktop();
    let page = state.active_page_id();
    let tabs = state.active_view().tabs;
    let (sibling, origin) = (tabs[1], tabs[2]);
    let other = state.notify_center.find(2).unwrap().session_id;
    for id in [origin, sibling, other] {
        let owner = state.session(id).unwrap().page_id.clone();
        let view = state.pages.get_mut(&owner).unwrap();
        view.tab_meta.entry(id).or_default().title = Some("zsh".into());
    }
    state.activate_terminal(origin);
    let mut rt = runtime(state);
    rt.frame(0.);
    assert_eq!(rt.state.focused_slot(), 1);
    let label = format!("tab-label-{origin}");
    let caption = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&label))
        .unwrap();
    assert_eq!(caption.text.as_deref(), Some("zsh"));
    assert!(rt.find(&format!("tab-split-{origin}")).is_some());

    // Leave the right pane, swap the two leaves and follow another notification.
    assert!(rt.state.jump_to_attention(sibling));
    rt.state.move_split_member(origin, -1);
    assert_eq!(rt.state.visible_ids(), &[origin, sibling]);
    rt.update(|s, _| s.activate_notification(2));
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(other));
    assert_ne!(rt.state.active_page_id(), page);
    press_button(&mut rt, "top-attention-return");
    rt.frame(0.2);
    assert_eq!(rt.state.active_page_id(), page);
    assert_eq!(rt.state.focused_id(), Some(sibling));
    assert_eq!(rt.state.active_group().unwrap().focus, sibling);
    assert_eq!(rt.state.focused_slot(), 1);
    assert_eq!(focused_key(&rt).as_deref(), Some(app::SECONDARY_PANE));
    press_button(&mut rt, "top-attention-return");
    rt.frame(0.2);
    assert_eq!(rt.state.active_page_id(), page);
    assert_eq!(rt.state.focused_id(), Some(origin));
    assert_eq!(rt.state.active_group().unwrap().focus, origin);
    assert_eq!(rt.state.focused_slot(), 0);
    assert_eq!(focused_key(&rt).as_deref(), Some(app::PRIMARY_PANE));
    assert!(rt.find("top-attention-return").is_none());
}

#[cfg(unix)]
#[test]
fn repeated_interruptions_keep_real_revisits_but_not_same_pane_clicks() {
    let mut state = desktop();
    let a = state.focused_id().unwrap();
    let b = state.notify_center.find(2).unwrap().session_id;
    let c = state.notify_center.find(3).unwrap().session_id;
    for (notification, target) in [(2, b), (2, b), (3, c), (2, b)] {
        state.activate_notification(notification);
        assert_eq!(state.focused_id(), Some(target));
    }
    for expected in [c, b, a] {
        assert!(state.can_return_from_attention());
        assert!(state.return_from_attention());
        assert_eq!(state.focused_id(), Some(expected));
    }
    assert!(!state.can_return_from_attention());
    assert!(!state.return_from_attention());
    assert_eq!(state.focused_id(), Some(a));
}

#[cfg(unix)]
#[test]
fn closing_the_current_interruption_recovers_the_previous_task_not_its_neighbor() {
    let mut state = desktop();
    let tabs = state.active_view().tabs;
    let (a, b, c) = (tabs[5], tabs[4], tabs[3]);
    state.activate_terminal(a);
    assert!(state.jump_to_attention(b));
    assert!(state.jump_to_attention(c));
    // C is above A. Closing its leaf would normally move focus down to A.
    state.close_terminal(c);
    assert_eq!(state.focused_id(), Some(b));
    assert_eq!(state.attention_return_target().unwrap().id, a);
    state.close_terminal(b);
    assert_eq!(state.focused_id(), Some(a));
    assert!(!state.can_return_from_attention());
}

#[cfg(unix)]
#[test]
fn closing_a_manually_selected_tab_does_not_consume_an_interruption() {
    let mut state = desktop();
    let tabs = state.active_view().tabs;
    let (a, b, unrelated) = (tabs[1], tabs[4], tabs[5]);
    assert!(state.jump_to_attention(b));
    state.activate_terminal(unrelated);
    assert!(state.jump_to_attention(unrelated));
    state.close_terminal(unrelated);
    assert_eq!(state.focused_id(), Some(tabs[3]));
    assert_eq!(state.attention_return_target().unwrap().id, a);
    assert!(state.return_from_attention());
    assert_eq!(state.focused_id(), Some(a));
}

#[cfg(unix)]
#[test]
fn deep_returns_fit_the_smallest_window_without_sacrificing_the_origin() {
    let mut state = desktop();
    state.config.appearance.language = i18n::Language::English;
    state.config.reduce_motion = true;
    let tabs = state.active_view().tabs;
    let (a, b, c) = (tabs[1], tabs[2], tabs[4]);
    for n in 0..24 {
        assert!(state.jump_to_attention(if n % 2 == 0 { b } else { c }));
    }
    let mut rt = runtime(state);
    rt.set_viewport((520., 360.), 1.);
    rt.set_titlebar_inset(ui::CHROME.titlebar_inset());
    rt.frame(0.);
    let [x, y, w, h] = visible_rect(&rt, "top-attention-return", 0.99);
    assert!(x >= 0. && x + w <= 520. && y >= 0. && y + h <= ui::TITLEBAR_HEIGHT);
    for step in (0..24).rev() {
        press_button(&mut rt, "top-attention-return");
        rt.frame(0.05);
        assert_eq!(
            rt.state.focused_id(),
            Some(if step == 0 {
                a
            } else if step % 2 == 1 {
                b
            } else {
                c
            })
        );
    }
    assert!(rt.find("top-attention-return").is_none());
}

#[cfg(unix)]
#[test]
fn closing_an_interrupted_pane_only_removes_its_own_returns() {
    for removed in 0..3 {
        let mut state = desktop();
        let tabs = state.active_view().tabs;
        let (a, b, c, d) = (tabs[1], tabs[2], tabs[4], tabs[5]);
        for target in [b, c, d] {
            assert!(state.jump_to_attention(target));
        }
        let closed = [a, b, c][removed];
        state.close_terminal(closed);
        assert_eq!(state.focused_id(), Some(d));
        for expected in [c, b, a].into_iter().filter(|&id| id != closed) {
            assert!(state.return_from_attention());
            assert_eq!(state.focused_id(), Some(expected));
        }
        assert!(!state.can_return_from_attention());
    }
}

#[cfg(unix)]
#[test]
fn closing_the_origin_never_redirects_return_to_a_namesake() {
    let mut state = desktop();
    let page = state.active_page_id();
    let tabs = state.active_view().tabs;
    let (origin, sibling, target) = (tabs[1], tabs[2], tabs[5]);
    let view = state.pages.get_mut(&page).unwrap();
    for id in [origin, sibling] {
        view.tab_meta.entry(id).or_default().title = Some("zsh".into());
    }
    assert_eq!(state.focused_id(), Some(origin));
    assert!(state.jump_to_attention(target));
    assert!(state.can_return_from_attention());
    state.close_terminal(origin);
    assert!(
        state
            .session(sibling)
            .is_some_and(terminal::TerminalSession::alive)
    );
    assert!(!state.can_return_from_attention());
    assert!(!state.return_from_attention());
    assert_eq!(state.focused_id(), Some(target));
    let mut rt = runtime(state);
    rt.frame(0.);
    assert!(rt.find("top-attention-return").is_none());
}

#[test]
fn control_mount_preserves_context_and_never_exposes_terminal_text() {
    for reduced in [false, true] {
        let mut state = state_with_terminal();
        state.config.reduce_motion = reduced;
        let sid = state.focused_id().unwrap();
        let mut rt = runtime(state);
        rt.set_titlebar_inset(ui::CHROME.titlebar_inset());
        rt.frame(0.);
        let context = visible_rect(&rt, "work-context-label", 0.99);
        press_button(&mut rt, "quick-switch");
        rt.frame(1. / 120.);
        for key in ["overlay", "dialog", "quick-switcher", "panel-heading"] {
            visible_rect(&rt, key, 0.99);
        }
        let back = visible_rect(&rt, "control-return-label", 0.99);
        assert_eq!(&context[..2], &back[..2]);
        let readable = if reduced { 0.99 } else { 0.6 };
        visible_rect(&rt, &format!("overview-terminal-{sid}"), readable);
        let graph = visible_rect(&rt, "overview-primary-card", 0.99);
        // Switch faster than either entrance can finish.
        press_button(&mut rt, "control-tab-settings");
        rt.frame(1. / 120.);
        let rail = visible_rect(&rt, "settings-tabs", 0.99);
        let settings = visible_rect(&rt, "control-primary-card", 0.99);
        assert!(settings[0] >= rail[0] + rail[2]);
        assert!((settings[0] + settings[2] - graph[0] - graph[2]).abs() < 1.);
        press_button(&mut rt, "control-tab-graph");
        rt.frame(1. / 120.);
        assert_eq!(graph, visible_rect(&rt, "overview-primary-card", 0.99));
        visible_rect(&rt, &format!("overview-terminal-{sid}"), readable);
        press_button(&mut rt, "close-panel");
        rt.frame(1. / 120.);
        assert_eq!(rt.state.focused_id(), Some(sid));
        assert!(rt.find("dialog").is_none());
        assert_eq!(context, visible_rect(&rt, "work-context-label", 0.99));
    }
}

#[cfg(unix)]
#[test]
fn group_label_and_both_click_paths_resolve_the_same_waiting_pane() {
    let mut rt = runtime(desktop());
    let tabs = rt.state.active_view().tabs.clone();
    let (build, deploy) = (tabs[4], tabs[5]);
    rt.frame(0.);
    let key = format!("terminal-tab-{build}");
    let label = format!("tab-label-{build}");
    let caption = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&label))
        .unwrap();
    assert!(
        caption
            .text
            .as_deref()
            .is_some_and(|t| t.contains("deploy"))
    );
    assert!(
        caption
            .help
            .as_deref()
            .is_some_and(|t| t.contains("deploy · 等待确认或输入"))
    );
    press_button(&mut rt, &key);
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(deploy));
    assert!(rt.find("top-attention-return").is_none());
    rt.update(|s, _| s.activate_terminal(tabs[0]));
    rt.frame(0.2);
    let (x, y) = rt.find(&format!("terminal-tab-{deploy}")).unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x + 2., y);
    rt.pointer_up(x + 2., y);
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(deploy));
    assert!(rt.find("top-attention-return").is_none());
}

#[cfg(unix)]
#[test]
fn hud_overflow_reveals_the_hidden_session_and_keeps_it_unread() {
    use crate::core::notify::{NotifyEvent, SessionActivity, SessionSignalSnapshot};
    let mut state = state_with_terminal();
    let origin = state.focused_id();
    let page = state.active_page_id();
    let first = state.next_id;
    state.config.notify_sound = false;
    state.config.notify_delay_secs = 0;
    state.sync_notify_policy();
    for i in 0..4 {
        let id = state.next_id;
        state.next_id += 1;
        state.sessions.push(terminal::TerminalSession::preview(
            id,
            page.clone(),
            "test",
            "~",
            b"",
        ));
        state.pages.get_mut(&page).unwrap().tabs.push(id);
        let now = 1. + i as f64;
        let activity = if i == 0 {
            SessionActivity::Error
        } else {
            SessionActivity::Blocked
        };
        for activity in [SessionActivity::Working, activity] {
            let event = NotifyEvent::SessionObserved(SessionSignalSnapshot {
                session_id: id,
                page_id: page.clone(),
                machine_name: "local".into(),
                tab_title: format!("task-{id}"),
                activity,
                bell_count: 0,
            });
            let effects = state.notify_core.step(event, now);
            state.apply_notify_effects_for_test(effects);
        }
        let effects = state.notify_core.step(NotifyEvent::Tick, now + 1.);
        state.apply_notify_effects_for_test(effects);
    }
    let visible = state.notify_core.active_alerts();
    assert_eq!(visible.len(), 3);
    assert_eq!(state.notify_center.hidden_unread_count(visible), 1);
    assert_ne!(state.attention_candidates()[0].2, first);
    state.open_attention_in_overview();
    assert!(matches!(state.overview_select_hint,
        Some(app::OverviewFocusHint::Session(id)) if id == first));
    assert_eq!(state.focused_id(), origin);
    assert_eq!(state.notify_center.unread_count(), 4);
    assert!(state.jump_to_attention(first));
    assert_eq!(state.focused_id(), Some(first));
    assert_eq!(state.notify_center.unread_count(), 3);
}

#[cfg(unix)]
#[test]
fn stale_notification_cannot_close_settings_or_replace_the_return_target() {
    let mut state = desktop();
    assert!(state.jump_next_attention());
    let target = state.notify_center.find(3).unwrap();
    let (page, id) = (target.page_id.clone(), target.session_id);
    state
        .pages
        .get_mut(&page)
        .unwrap()
        .tabs
        .retain(|&t| t != id);
    let origin = state.attention_return_target().unwrap().id;
    let focus = state.focused_id();
    state.open_servers_settings();
    state.activate_notification(3);
    assert!(matches!(state.panel, app::Panel::Settings(_)));
    assert_eq!(state.attention_return_target().unwrap().id, origin);
    assert_eq!(state.focused_id(), focus);
    assert!(state.notify_center.find(3).unwrap().unread);
}

#[cfg(unix)]
#[test]
fn notification_navigation_waits_for_server_draft_confirmation() {
    let mut rt = runtime(desktop());
    rt.frame(0.);
    let id = 2;
    let target = rt.state.notify_center.find(id).unwrap().session_id;
    let from = rt.state.focused_id();
    rt.update(|s, _| s.open_servers_settings());
    rt.frame(0.2);
    rt.update(|s, _| {
        *s.server_field(0) = rune::TextEdit::new("Uncommitted draft");
        s.activate_notification(id);
    });
    rt.frame(0.2);
    assert!(rt.find("remove-prompt").is_some());
    assert_eq!(rt.state.focused_id(), from);
    assert!(rt.state.notify_center.find(id).unwrap().unread);
    rt.key(Key::Escape.into());
    rt.frame(0.2);
    assert_eq!(rt.state.server_field(0).text, "Uncommitted draft");
    rt.update(|s, _| s.activate_notification(id));
    rt.frame(0.2);
    press_button(&mut rt, "confirm-remove");
    rt.frame(0.2);
    assert_eq!(rt.state.focused_id(), Some(target));
    assert!(!rt.state.notify_center.find(id).unwrap().unread);
    assert!(rt.state.return_from_attention());
    assert_eq!(rt.state.focused_id(), from);
}

#[cfg(unix)]
#[test]
fn a_covered_terminal_is_only_marked_read_when_work_is_visible_again() {
    use crate::core::notify::AlertKind;
    let mut state = desktop();
    let error = state.active_view().tabs[4];
    state.activate_terminal(error);
    state.open_settings();
    let mut rt = runtime(state);
    rt.frame(0.);
    let alert = |rt: &Runtime<AppState>| rt.state.terminal_alert(rt.state.session(error).unwrap());
    assert_eq!(alert(&rt), Some(AlertKind::Error));
    assert!(rt.find("control-graph-attention").is_some());
    rt.update(|s, _| s.close_panel());
    rt.frame(0.3);
    assert_eq!(alert(&rt), None);
    rt.update(|s, _| s.activate_terminal(s.active_view().tabs[0]));
    rt.frame(0.2);
    assert!(
        !rt.state
            .attention_candidates()
            .iter()
            .any(|(_, _, id)| *id == error)
    );
}

#[cfg(unix)]
#[test]
fn a_late_active_terminal_is_revealed_in_list_and_graph_without_moving_work_focus() {
    for width in [520., 1000.] {
        let mut state = desktop();
        let alert = state.notify_center.find(3).unwrap();
        let (page, id) = (alert.page_id.clone(), alert.session_id);
        state.config.active_page_id = page;
        state.activate_terminal(id);
        let mut rt = runtime(state);
        rt.set_viewport((width, 410.), 1.);
        rt.frame(0.);
        press_button(&mut rt, "quick-switch");
        for _ in 0..40 {
            rt.frame(1. / 60.);
        }
        let visible = visible_rect(&rt, "quick-list", 0.99);
        let selected = visible_rect(&rt, &format!("overview-terminal-{id}"), 0.99);
        assert!(
            selected[1] + 1. >= visible[1]
                && selected[1] + selected[3] <= visible[1] + visible[3] + 1.,
            "{width} {selected:?} {visible:?}"
        );
        rt.key(Key::Escape.into());
        rt.frame(0.2);
        assert_eq!(rt.state.focused_id(), Some(id));
    }
}
