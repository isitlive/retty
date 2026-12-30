//! Exercise the same picker, gestures and shell input routes as a native window.
use super::*;
use crate::split::Layout;

fn tabs(n: usize) -> Runtime<AppState> {
    let mut state = state_with_terminal();
    for _ in 1..n {
        state.add_terminal();
    }
    let mut rt = runtime(state);
    rt.frame(0.);
    rt.frame(0.4);
    rt
}

fn tap(rt: &mut Runtime<AppState>, key: &str) {
    press_button(rt, key);
    rt.frame(0.5);
    rt.frame(1.);
}

fn split_menu(rt: &mut Runtime<AppState>) {
    let id = rt.state.focused_id().unwrap();
    assert!(rt.find("tab-menu-split-right").is_none());
    tap(rt, &format!("tab-options-{id}"));
    tap(rt, "tab-menu-split-right");
}

#[test]
fn direct_split_commands_create_columns_and_rows_without_modal() {
    let mut rt = tabs(1);
    let first = rt.state.focused_id().unwrap();
    rt.state.split_right();
    let second = rt.state.focused_id().unwrap();
    assert_eq!(rt.state.sessions.len(), 2);
    assert_eq!(rt.state.active_group().unwrap().layout, Layout::Columns);
    assert_eq!(rt.state.visible_ids(), &[first, second]);
    rt.state.dissolve(first);
    assert!(rt.state.active_group().is_none());
    rt.state.activate_terminal(first);
    rt.state.split_down();
    rt.frame(0.2);
    assert_eq!(rt.state.sessions.len(), 3);
    assert_eq!(rt.state.active_group().unwrap().layout, Layout::Rows);
    assert!(rt.find("divider-0-row-0").is_some());
}

#[cfg(unix)]
#[test]
fn three_shells_follow_direct_splits_resize_focus_zoom_and_return_to_tabs() {
    let mut rt = tabs(1);
    let a = rt.state.focused_id().unwrap();
    rt.key(Key::Command('d').into());
    rt.frame(0.6);
    let b = rt.state.focused_id().unwrap();
    rt.state.activate_terminal(a);
    rt.state.split_down();
    rt.frame(0.4);
    let c = rt.state.focused_id().unwrap();
    assert_eq!(rt.state.active_group().unwrap().layout, Layout::Grid);
    assert_eq!(rt.state.visible_ids(), &[a, c, b]);
    rt.state.activate_terminal(b);
    rt.frame(0.5);
    assert!(rt.find("divider-0-row-0").is_some() || rt.find("divider-1-row-0").is_some());
    rt.state.toggle_zoom(b);
    rt.frame(1.0);
    assert_eq!(rt.state.visible_ids(), &[b]);
    rt.state.toggle_zoom(b);
    rt.frame(1.2);
    assert_eq!(rt.state.visible_ids().len(), 3);
    type_text(&mut rt, "echo THIRD_$((7*3))");
    rt.key(Key::Enter.into());
    assert!(wait(&mut rt, |s| has_result_line(&screen(s), "THIRD_21")));
    assert!(rt.find(&format!("close-tab-{b}")).is_none());
    tap(&mut rt, &format!("tab-options-{b}"));
    tap(&mut rt, &format!("close-menu-tab-{b}"));
    assert!(rt.state.active_group().is_none());
    assert_eq!(rt.state.sessions.len(), 3);
}

#[test]
fn multiple_groups_can_be_dissolved_and_closed_without_stealing_members() {
    let mut rt = tabs(2);
    let [a, b] = rt.state.active_view().tabs[..] else {
        panic!()
    };
    rt.state.activate_terminal(a);
    rt.state.split_right();
    let a2 = rt.state.focused_id().unwrap();
    rt.state.activate_terminal(b);
    rt.state.split_down();
    let b2 = rt.state.focused_id().unwrap();
    assert_eq!(rt.state.visible_ids(), [b, b2]);
    rt.state.dissolve(b);
    assert_eq!(rt.state.visible_ids(), [b2]);
    rt.state.activate_terminal(a);
    assert_eq!(rt.state.visible_ids(), [a, a2]);
    rt.frame(1.);
    rt.key(Key::Command('w').into());
    rt.frame(1.5);
    if rt.state.closing.is_some() {
        rt.state.confirm_removal();
        rt.frame(0.2);
    }
    assert_eq!(rt.state.sessions.len(), 3);
}

#[test]
fn split_menu_creates_side_by_side_group_without_modal() {
    let mut rt = tabs(1);
    let first = rt.state.focused_id().unwrap();
    split_menu(&mut rt);
    let second = rt.state.focused_id().unwrap();
    assert_ne!(first, second);
    assert_eq!(rt.state.visible_ids(), &[first, second]);
    assert_eq!(rt.state.sessions.len(), 2);
}

#[test]
fn direct_split_right_down_and_pane_header_popout_close_preserve_siblings() {
    let mut rt = tabs(1);
    let first = rt.state.focused_id().unwrap();

    // 1-step Split Right creates Columns group directly and focuses new pane.
    rt.state.split_right();
    rt.frame(0.5);
    let second = rt.state.focused_id().unwrap();
    assert_ne!(first, second);
    assert_eq!(rt.state.visible_ids(), &[first, second]);
    assert_eq!(rt.state.active_group().unwrap().layout, Layout::Columns);
    assert!(rt.find(&format!("pane-unsplit-{second}")).is_some());
    assert!(rt.find(&format!("pane-close-{second}")).is_some());

    // Splitting down inside a Columns group upgrades to 3-pane Grid.
    rt.state.split_down();
    rt.frame(0.6);
    let third = rt.state.focused_id().unwrap();
    assert_eq!(rt.state.visible_ids(), &[first, second, third]);
    assert_eq!(rt.state.active_group().unwrap().layout, Layout::Grid);

    // Pop out middle pane (`second`) via pane header button without killing its PTY.
    tap(&mut rt, &format!("pane-unsplit-{second}"));
    assert_eq!(rt.state.visible_ids(), &[first, third]);
    assert!(rt.state.session(second).is_some());
    assert_eq!(rt.state.sessions.len(), 3);

    // Close `third` via pane header close button -> leaves `first` intact and dissolves 2-pane group.
    tap(&mut rt, &format!("pane-close-{third}"));
    if rt.state.closing.is_some() {
        rt.state.confirm_removal();
        rt.frame(0.2);
    }
    assert!(rt.state.session(third).is_none());
    assert!(rt.state.active_group().is_none());
    assert_eq!(rt.state.visible_ids(), &[first]);
    assert!(rt.state.session(second).is_some());

    // Direct Split Down from a standalone tab creates a Rows group.
    rt.state.split_down();
    rt.frame(0.8);
    let fourth = rt.state.focused_id().unwrap();
    assert_eq!(rt.state.visible_ids(), &[first, fourth]);
    assert_eq!(rt.state.active_group().unwrap().layout, Layout::Rows);
}

#[test]
fn bsp_composer_presets_multipage_splits_and_pane_header_drag() {
    use crate::split::SplitPreset;

    let mut rt = tabs(5);
    let all_tabs = rt.state.active_view().tabs.clone();
    let [a, b, c, d, e] = all_tabs[..] else {
        panic!("expected 5 tabs")
    };

    // Compose Page 1 with 3 named terminals [a, b, c] via SplitComposer.
    rt.update(|s, _| {
        s.activate_terminal(a);
        s.open_split_composer();
    });
    rt.frame(0.5);
    tap(&mut rt, &format!("split-member-toggle-{b}"));
    tap(&mut rt, &format!("split-member-toggle-{c}"));
    assert_eq!(rt.state.visible_ids(), &[a, b, c]);

    // All five 3-pane visual presets work 1-click from the composer.
    for (suffix, expected) in [
        ("left-main", SplitPreset::LeftMain),
        ("right-main", SplitPreset::RightMain),
        ("bottom-main", SplitPreset::BottomMain),
        ("top-main", SplitPreset::TopMain),
        ("columns", SplitPreset::Columns),
    ] {
        tap(&mut rt, &format!("split-layout-{suffix}"));
        let preset = rt
            .state
            .active_group()
            .and_then(|g| g.resolved_tree())
            .and_then(|t| t.matching_preset());
        assert_eq!(preset, Some(expected), "preset button {suffix} failed");
    }

    // Create a second split page in the SAME workspace using unassigned tabs [d, e].
    tap(&mut rt, "split-composer-new-page");
    assert_eq!(rt.state.active_view().groups.len(), 2);
    assert_eq!(rt.state.visible_ids(), &[d, e]);
    assert_eq!(rt.state.active_view().tabs.len(), 5);

    // Switch back to Split Page 1 (`LeftMain`) and test direct pane-header drag-drop:
    tap(&mut rt, "split-page-0");
    tap(&mut rt, "split-layout-left-main");
    rt.update(|s, _| s.close_panel());
    rt.frame(0.8);

    // 1. Drag `c` (bottom-right) pane header to bottom outer edge -> BottomMain (上二下大)!
    let (hx, hy) = rt.find(&format!("pane-heading-{c}")).unwrap();
    let drop_x = rt.state.main_origin[0] + rt.state.main_width * 0.5;
    let drop_y = rt.state.main_origin[1] + rt.state.main_height - 10.0;
    rt.pointer_down(hx, hy);
    rt.pointer_move(drop_x, drop_y);
    rt.frame(0.9);
    assert!(rt.find("tab-drop-overlay").is_some());
    rt.pointer_up(drop_x, drop_y);
    rt.frame(1.0);
    let after_outer = rt
        .state
        .active_group()
        .and_then(|g| g.resolved_tree())
        .and_then(|t| t.matching_preset());
    assert_eq!(after_outer, Some(SplitPreset::BottomMain));

    // 2. Drag `a` (top-left) pane header onto center of `b` (top-right) -> swaps in place!
    let (ahx, ahy) = rt.find(&format!("pane-heading-{a}")).unwrap();
    let b_center_x = rt.state.main_origin[0] + rt.state.main_width * 0.75;
    let b_center_y = rt.state.main_origin[1] + rt.state.main_height * 0.25;
    rt.pointer_down(ahx, ahy);
    rt.pointer_move(b_center_x, b_center_y);
    rt.frame(1.1);
    rt.pointer_up(b_center_x, b_center_y);
    rt.frame(1.2);
    assert_eq!(rt.state.visible_ids(), &[b, a, c]);
}
