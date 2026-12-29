use super::*;

/// One label per session across tabs, pane headers and the split picker.
/// Manual names win; automatic duplicates gain only the shortest useful path.
pub(super) fn titles(state: &AppState) -> std::collections::HashMap<usize, String> {
    if state.machine_home.is_some() {
        return Default::default();
    }
    page_titles(state, &state.config.active_page_id)
}

pub(super) fn page_titles(
    state: &AppState,
    page_id: &str,
) -> std::collections::HashMap<usize, String> {
    use std::hash::{Hash as _, Hasher as _};
    let tab_meta = state.pages.get(page_id).map(|view| &view.tab_meta);
    let hash_custom = |sid: usize| -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        tab_meta
            .and_then(|m| m.get(&sid))
            .and_then(|meta| meta.title.as_deref())
            .hash(&mut h);
        h.finish()
    };
    {
        let cache = state.tab_title_cache.borrow();
        if cache.page_id == *page_id {
            let mut count = 0usize;
            let mut matched = true;
            for session in state.sessions.iter().filter(|s| s.page_id == *page_id) {
                let entry_key = (
                    session.id,
                    session.tab_title_revision(),
                    hash_custom(session.id),
                );
                if cache.key.get(count) != Some(&entry_key) {
                    matched = false;
                    break;
                }
                count += 1;
            }
            if matched && count == cache.key.len() {
                return cache.titles.clone();
            }
        }
    }
    let home = crate::config::home_dir();
    let mut key = Vec::new();
    let mut entries = Vec::new();
    for session in state.sessions.iter().filter(|s| s.page_id == *page_id) {
        let custom = tab_meta
            .and_then(|m| m.get(&session.id))
            .and_then(|meta| meta.title.as_deref());
        key.push((
            session.id,
            session.tab_title_revision(),
            hash_custom(session.id),
        ));
        entries.push(crate::tab_title::entry(
            session.id,
            crate::tab_title::TitleInput {
                shell: &session.shell_name,
                program: session.program_title(),
                cwd: session.display_cwd(),
                home: &home,
            },
            custom,
        ));
    }
    let built = crate::tab_title::titles(&entries);
    let mut cache = state.tab_title_cache.borrow_mut();
    page_id.clone_into(&mut cache.page_id);
    cache.key = key;
    cache.titles = built.clone();
    built
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SignalBadge {
    Working,
    #[cfg_attr(not(unix), allow(dead_code))]
    Done,
    Error,
    #[cfg_attr(not(unix), allow(dead_code))]
    Blocked,
}

pub(crate) fn signal_badge_for(
    state: &AppState,
    ids: impl Iterator<Item = usize>,
) -> Option<SignalBadge> {
    signal_target(state, ids).map(|(badge, _)| badge)
}

fn signal_target(
    state: &AppState,
    ids: impl Iterator<Item = usize>,
) -> Option<(SignalBadge, usize)> {
    ids.filter_map(|id| {
        let mut best: Option<SignalBadge> = None;
        #[cfg(unix)]
        if let Some((seq, status)) = state.session(id)?.program_signal() {
            use retty_daemon::program::State;
            let seen = state.signals_seen.get(&id) == Some(&seq);
            let badge = match status {
                State::Done if seen => None,
                State::Error if seen => None,
                State::Working => Some(SignalBadge::Working),
                State::Done => Some(SignalBadge::Done),
                State::Error => Some(SignalBadge::Error),
                State::Blocked => Some(SignalBadge::Blocked),
            };
            best = best.max(badge);
        }
        if state.focused_id() != Some(id)
            && state
                .notify_core
                .active_alerts()
                .iter()
                .any(|a| a.session_id == id && a.kind == crate::core::notify::AlertKind::Error)
        {
            best = best.max(Some(SignalBadge::Error));
        }
        best.map(|badge| (badge, id))
    })
    .max_by_key(|(badge, _)| *badge)
}

fn signal_visuals(
    ui: &Ui,
    status: SignalBadge,
) -> (&'static rune::Icon, rune::Color, &'static str) {
    match status {
        SignalBadge::Blocked => (&CIRCLE_HELP, ui.warning, tr!(ui, "program.blocked")),
        SignalBadge::Error => (&ALERT, ui.danger, tr!(ui, "program.error")),
        SignalBadge::Done => (&CHECK_CIRCLE, ui.online, tr!(ui, "program.done")),
        SignalBadge::Working => (&ACTIVITY, working_color(ui), tr!(ui, "program.working")),
    }
}

// One small cue per destination, including grouped tabs. The program chooses
// its state, but all icon shapes and wording are owned by the desktop.
pub(super) fn signal(
    ui: &Ui,
    state: &AppState,
    ids: impl Iterator<Item = usize>,
    key: String,
) -> Option<El> {
    let status = signal_badge_for(state, ids)?;
    Some(signal_icon(ui, status, key))
}

pub(super) fn idle_icon(ui: &Ui, key: String) -> El {
    idle_icon_sized(ui, key, 14.)
}

pub(super) fn idle_icon_sized(ui: &Ui, key: String, size: f32) -> El {
    let compact = size <= 14.5;
    let diameter = if compact { 10. } else { (size * 0.86).round() };
    let stroke = if compact {
        1.0
    } else {
        (size * 1.65 / 24.).clamp(1.25, 1.8)
    };
    let alpha = if compact { 0.78 } else { 0.88 };
    row()
        .key(key)
        .size(size, size)
        .center()
        .label(tr!(ui, "switch.treeIdle"))
        .help(tr!(ui, "switch.treeIdle"))
        .child(
            el().size(diameter, diameter)
                .radius(diameter * 0.5)
                .border(stroke, ui.faint.alpha(alpha)),
        )
}

pub(super) fn signal_icon(ui: &Ui, status: SignalBadge, key: String) -> El {
    let (icon, color, label) = signal_visuals(ui, status);
    let mark = match status {
        SignalBadge::Blocked if !ui.reduce_motion => {
            row()
                .size(14., 14.)
                .center()
                .child(el().size(8., 8.).radius(4.).fill(color).cycle(rune::Cycle {
                    period: 2.8,
                    ..BREATHE_CYCLE
                }))
        }
        SignalBadge::Working if !ui.reduce_motion => working_indicator(ui, 15.),
        _ => symbol(icon, 13., color),
    };
    mark.key(key).label(label).help(label)
}

pub(super) fn signal_icon_sized(ui: &Ui, status: SignalBadge, key: String, size: f32) -> El {
    let (icon, color, label) = signal_visuals(ui, status);
    let inner = match status {
        SignalBadge::Blocked if !ui.reduce_motion => {
            let dot = (size * 0.54).round().max(8.);
            el().size(dot, dot)
                .radius(dot * 0.5)
                .fill(color)
                .cycle(rune::Cycle {
                    period: 2.8,
                    ..BREATHE_CYCLE
                })
        }
        SignalBadge::Working if !ui.reduce_motion => working_indicator(ui, size),
        _ => symbol(icon, size, color),
    };
    row()
        .key(key)
        .size(size, size)
        .center()
        .label(label)
        .help(label)
        .child(inner)
}

pub(super) fn program_icon(label: &str, grouped: bool) -> &'static rune::Icon {
    if grouped {
        &SPLIT
    } else if label
        .split(" · ")
        .next()
        .is_some_and(|name| name.ends_with("top"))
    {
        &ACTIVITY
    } else if label
        .split(" · ")
        .next()
        .is_some_and(|name| name.ends_with(".py"))
    {
        &FILE_CODE
    } else {
        &PROMPT
    }
}

fn tab(ui: &Ui, state: &AppState, id: usize, max_w: f32) -> Option<El> {
    let view = state.current_view()?;
    let session = state.session(id)?;
    let group = view.group_of(id);
    let members = group.map_or(std::slice::from_ref(&id), |g| g.members.as_slice());
    let grouped = group.is_some();
    let active = state.focused_id() == Some(id);
    let label = ui.titles.get(&members[0])?.clone();
    let help = members
        .iter()
        .filter_map(|id| {
            let session = state.session(*id)?;
            let title = ui.titles.get(id)?;
            let full = crate::tab_title::full_title(crate::tab_title::TitleInput {
                shell: &session.shell_name,
                program: session.program_title(),
                cwd: session.display_cwd(),
                home: &crate::config::home_dir(),
            });
            Some(format!("{title}\n{full}"))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let menu_only = grouped || state.tab_group_pinned(id);
    let program_icon = program_icon(&label, grouped);
    let signal = signal_target(state, members.iter().copied());
    let bell = members
        .iter()
        .copied()
        .find(|&member| state.tab_has_bell(member));
    let ended = !session.alive()
        && !matches!(
            session.status(),
            crate::terminal::SessionStatus::Connecting(_)
        );
    let indicator = if let Some((status, member)) = signal {
        Some((signal_icon(ui, status, format!("tab-signal-{id}")), member))
    } else if let Some(member) = bell {
        let mut dot = dot(ui.accent).key(format!("tab-bell-{id}"));
        if !ui.reduce_motion {
            dot = dot.cycle(BREATHE_CYCLE);
        }
        Some((dot, member))
    } else if ended {
        Some((
            symbol(&UNPLUG, 14., ui.faint).key(format!("tab-status-{id}")),
            id,
        ))
    } else if matches!(
        session.status(),
        crate::terminal::SessionStatus::Connecting(_)
    ) {
        Some((
            spinner(ui, 14., ui.accent).key(format!("tab-status-{id}")),
            id,
        ))
    } else {
        None
    };
    let options = tr!(ui, "terminal.options");
    let activate_id = indicator.as_ref().map_or(id, |(_, target)| *target);
    let resting_icon = if let Some((indicator, _)) = indicator {
        indicator
    } else {
        let color = if grouped {
            ui.accent
        } else if active {
            ui.body
        } else {
            ui.faint
        };
        symbol(program_icon, 14.5, color)
    };
    let leading = row()
        .key(format!("tab-leading-{id}"))
        .size(20., 22.)
        .shrink_by(0.)
        .center();
    let leading_slot = if active && !menu_only {
        button(ui, leading)
            .key(format!("tab-options-{id}"))
            .radius(5.)
            .role("button")
            .label(options)
            .help(options)
            .hover_group()
            .on_press(move |s: &mut AppState| s.open_terminal_menu(id))
            .child(resting_icon.group_opacity(1., 0.))
            .child(
                symbol(&MORE, 15., ui.foreground)
                    .absolute(2.5, 3.5)
                    .group_opacity(0., 1.),
            )
    } else {
        leading.inert().child(resting_icon)
    };
    let trailing = button(ui, row())
        .size(18., 20.)
        .shrink_by(0.)
        .center()
        .radius(5.)
        .role("button")
        .group_opacity(0., 1.);
    let trailing = if menu_only {
        trailing
            .key(format!("tab-options-{id}"))
            .label(options)
            .help(options)
            .on_press(move |s: &mut AppState| s.open_terminal_menu(id))
            .child(symbol(&MORE, 14., ui.muted))
    } else {
        let close = tr!(ui, "terminal.close");
        trailing
            .key(format!("close-tab-{id}"))
            .label(close)
            .help(close)
            .on_press(move |s: &mut AppState| s.request_close(id))
            .child(symbol(&CLOSE, 13., ui.muted))
    };
    let mut tab = row()
        .key(format!("terminal-tab-{id}"))
        .role("tab")
        .label(help.clone())
        .h(30.)
        .min_w(74.)
        .max_w(max_w)
        .pl(10.)
        .pr(2.)
        .gap(4.)
        .center_y()
        .radius(7.)
        .hover_group()
        .hover(ui.foreground.alpha(0.055))
        .cursor(rune::Cursor::Pointer)
        .fill(rune::Color::TRANSPARENT)
        .opacity(
            if state
                .tab_drag
                .as_ref()
                .is_some_and(|d| d.terminal == id && !d.reordered && d.dy > TAB_DROP_DISTANCE)
            {
                0.55
            } else {
                1.
            },
        )
        .on_press(move |s: &mut AppState| s.activate_terminal(activate_id))
        .on_double_press(move |s: &mut AppState, tx: &mut Tx| s.start_terminal_rename(id, tx))
        .on_secondary_press(move |s: &mut AppState, _, _| s.open_terminal_menu(id))
        .on_middle_press(move |s: &mut AppState| {
            if !menu_only {
                s.request_close(id)
            }
        })
        .on_drag(move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
            const TAB_REORDER_STEP: f32 = 56.;
            let [window_x, _] = drag.window_point();
            match drag.phase {
                Phase::Down => {
                    s.tab_drag = Some(TabDrag {
                        terminal: id,
                        anchor_x: window_x,
                        window_x,
                        dy: 0.,
                        reordered: false,
                    });
                }
                Phase::Move => {
                    let mut step = 0isize;
                    if let Some(d) = s.tab_drag.as_mut() {
                        d.window_x = window_x;
                        d.dy = drag.dy;
                        if d.dy.abs() <= TAB_DROP_DISTANCE {
                            let dx = window_x - d.anchor_x;
                            if dx >= TAB_REORDER_STEP {
                                step = 1;
                            } else if dx <= -TAB_REORDER_STEP {
                                step = -1;
                            }
                        }
                    }
                    if step != 0
                        && s.move_tab_unit(id, step)
                        && let Some(d) = s.tab_drag.as_mut()
                    {
                        d.anchor_x = window_x;
                        d.reordered = true;
                    }
                }
                Phase::Up => {
                    let dropped = s.tab_drag.take();
                    if drag.cancelled() {
                        return;
                    }
                    if dropped.as_ref().is_some_and(|d| d.reordered) {
                        tx.animated();
                        s.activate_terminal(id);
                        s.save();
                    } else if dropped.is_some_and(|d| d.dy > TAB_DROP_DISTANCE) {
                        s.drop_tab(id, window_x)
                    } else if drag.dx.abs() < 4. && drag.dy.abs() < 4. {
                        tx.animated();
                        s.activate_terminal(id)
                    }
                }
            }
        });
    if active {
        let mut active_bg = col()
            .key(format!("tab-active-bg-{id}"))
            .inert()
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .radius(7.)
            .fill(ui.foreground.alpha(0.09));
        if !ui.reduce_motion {
            active_bg = active_bg
                .matched("active-tab-pill")
                .matched_in_place()
                .matched_motion(Spring::snappy(0.24, 0.04));
        }
        tab = tab.child(active_bg);
    }
    if let Some((renaming_id, field)) = &state.tab_renaming
        && *renaming_id == id
    {
        return Some(
            row()
                .key(format!("terminal-tab-{id}"))
                .role("tab")
                .h(32.)
                .min_w(112.)
                .max_w(max_w)
                .px(6.)
                .center_y()
                .radius(7.)
                .fill(ui.raised)
                .child(
                    text_input(field, field_font())
                        .key(RENAME_FIELD)
                        .label(tr!(ui, "terminal.rename"))
                        .single_line()
                        .grow(1.)
                        .h(24.)
                        .px(6.)
                        .py(2.)
                        .radius(5.)
                        .fill(ui.field_bg)
                        .border(1., ui.accent)
                        .color(ui.foreground)
                        .on_edit(|s: &mut AppState| s.tab_rename_field())
                        .on_submit(|s: &mut AppState, _: &mut Tx| {
                            s.commit_tab_rename();
                        })
                        .on_escape(|s: &mut AppState, _: &mut Tx| s.cancel_tab_rename()),
                ),
        );
    }
    let mut title = text(label.clone())
        .key(format!("tab-label-{id}"))
        .help(help)
        .shrink()
        .min_w(0.)
        .truncate_fade()
        .font(label_font(13., 570.))
        .color(if active { ui.foreground } else { ui.muted });
    if let Some(sep) = label.find(" · ") {
        let sep_end = sep + " · ".len();
        if sep > 0 && sep_end < label.len() {
            title = title.spans([
                rune::Span::new(0, sep).color(if active { ui.muted } else { ui.faint }),
                rune::Span::new(sep, sep_end).color(ui.faint),
            ]);
        }
    }
    tab = tab.child(leading_slot).child(title);
    if state.tab_group_pinned(id) {
        let pinned = tr!(ui, "tools.isPinned");
        tab = tab.child(
            symbol(&PIN, 11.5, ui.accent)
                .key(format!("tab-pin-{id}"))
                .label(pinned)
                .help(pinned),
        );
    }
    if grouped {
        tab = tab.child(
            row()
                .key(format!("tab-split-{id}"))
                .center()
                .h(16.)
                .min_w(16.)
                .px(3.)
                .radius(4.)
                .fill(ui.foreground.alpha(0.09))
                .child(
                    text(members.len().to_string())
                        .font(label_font(10.5, 550.))
                        .color(ui.muted),
                ),
        );
    }
    let scratch_unread = state.scratchpad_unread_for_tab(id);
    // The active session already shows its unread count in the mode switch.
    if scratch_unread > 0 && (!active || grouped) {
        tab = tab.child(
            row()
                .key(format!("tab-scratchpad-unread-{id}"))
                .inert()
                .min_w(16.)
                .h(16.)
                .px(4.)
                .center()
                .radius(5.)
                .fill(ui.accent.alpha(0.18))
                .child(
                    text(scratch_unread.to_string())
                        .font(label_font(10., 700.))
                        .color(ui.accent),
                ),
        );
    }
    tab = tab.child(trailing);
    Some(tab)
}

fn menu_item(
    ui: &Ui,
    id: usize,
    key: String,
    title: &'static str,
    icon: &'static rune::Icon,
    action: impl Fn(&mut AppState, usize, &mut Tx) + 'static,
) -> El {
    button(ui, row())
        .key(key)
        .role("menuitem")
        .label(title)
        .focusable(true)
        .focus_ring(1., -1., ui.accent)
        .shrink_by(0.)
        .h(if ui.panel.height < 436. { 27. } else { 34. })
        .px(9.)
        .w_full()
        .radius(6.)
        .gap(10.)
        .center_y()
        .on_press(move |state: &mut AppState, tx: &mut Tx| {
            state.close_panel();
            action(state, id, tx);
        })
        .child(symbol(icon, 16., ui.muted))
        .child(text(title).font(field_font()).color(ui.foreground))
}

/// Mouse and keyboard context-menu entry points both resolve to this one target.
/// Actions keep their captured id even when the source tab was inactive.
pub(super) fn menu(ui: &Ui, state: &AppState) -> Option<El> {
    let Panel::TerminalMenu(id) = &state.panel else {
        return None;
    };
    let id = *id;
    state.session(id)?;
    if !state
        .current_view()
        .is_some_and(|view| view.tabs.contains(&id))
    {
        return None;
    }
    let grouped = state
        .current_view()
        .and_then(|view| view.group_of(id))
        .is_some();
    let mut menu = col()
        .key("tab-context-menu")
        .role("menu")
        .focus_group()
        .focus_group_axis(rune::FocusGroupAxis::Vertical)
        .focus_group_wrap(true)
        .on_focus_group_move(|_: &mut AppState, item, tx| {
            if let Some(key) = item.key {
                tx.scroll_into_view(key);
            }
        })
        .max_h((ui.panel.height - TITLEBAR_HEIGHT - 12.).max(44.))
        .scroll(rune::ScrollSpec::default())
        .scroll_fade(rune::ScrollFade::feather(8.))
        .w(224.)
        .px(5.)
        .py(5.)
        .gap(if ui.panel.height < 436. { 1. } else { 2. })
        .anchored_fit(
            format!("terminal-tab-{id}"),
            rune::Side::Bottom,
            rune::Align::Start,
            4.,
        )
        .modal(true, |state: &mut AppState| state.close_panel())
        .child(menu_item(
            ui,
            id,
            "find".into(),
            tr!(ui, "search.title"),
            &FIND,
            |s, id, tx| {
                s.activate_terminal(id);
                if s.scratchpad_open() {
                    s.close_scratchpad();
                }
                s.open_search(tx);
            },
        ))
        .child(menu_item(
            ui,
            id,
            "tab-menu-split-right".into(),
            tr!(ui, "split.right"),
            &SPLIT,
            |s, id, _| {
                s.activate_terminal(id);
                s.split_right();
            },
        ))
        .child(menu_item(
            ui,
            id,
            "tab-menu-split-down".into(),
            tr!(ui, "split.down"),
            &SPLIT,
            |s, id, _| {
                s.activate_terminal(id);
                s.split_down();
            },
        ))
        .child(menu_item(
            ui,
            id,
            format!("rename-tab-{id}"),
            tr!(ui, "terminal.rename"),
            &EDIT,
            |state, id, tx| state.start_terminal_rename(id, tx),
        ))
        .child(menu_item(
            ui,
            id,
            format!("duplicate-tab-{id}"),
            tr!(ui, "terminal.duplicate"),
            &COPY,
            |state, id, _| state.duplicate_terminal(id),
        ));
    if let Some(cwd) = state.session_cwd_differs_from_page(id) {
        menu = menu.child(
            menu_item(
                ui,
                id,
                format!("set-workspace-cwd-{id}"),
                tr!(ui, "workspace.setCwdHere"),
                &FOLDER_OPEN,
                |state, id, _| state.set_page_cwd_from_session(id),
            )
            .help(cwd.display().to_string()),
        );
    }
    menu = menu.child(menu_item(
        ui,
        id,
        format!("pin-tab-{id}"),
        if state.tab_group_pinned(id) {
            tr!(ui, "terminal.unpin")
        } else {
            tr!(ui, "terminal.pin")
        },
        &PIN,
        |state, id, _| state.toggle_terminal_pin(id),
    ));
    if state.canvas_available(id) {
        menu = menu.child(menu_item(
            ui,
            id,
            "tab-canvas".into(),
            tr!(ui, "canvas.title"),
            &DOCUMENT,
            |s, id, _| {
                s.activate_terminal(id);
                s.toggle_scratchpad()
            },
        ));
    }
    if state.custom_tab_title(id).is_some() {
        menu = menu.child(menu_item(
            ui,
            id,
            format!("auto-title-tab-{id}"),
            tr!(ui, "terminal.autoTitle"),
            &RESTORE_TAB,
            |state, id, _| state.restore_terminal_title(id),
        ));
    }
    menu = menu.child(menu_item(
        ui,
        id,
        format!("close-menu-tab-{id}"),
        if grouped {
            tr!(ui, "split.keep")
        } else {
            tr!(ui, "terminal.close")
        },
        if grouped { &SPLIT } else { &CLOSE },
        move |state, id, _| {
            if grouped {
                state.dissolve(id);
            } else {
                state.request_close(id);
            }
        },
    ));
    Some(present_solid(state, floating(ui, menu, 11.), 0., -3.))
}

pub(super) fn tab_bar(
    ui: &Ui,
    state: &AppState,
    sidebar: bool,
    chrome: rune::ChromeInsets,
    width: f32,
) -> El {
    let mut bar = row()
        .key("terminal-tabs")
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .window_drag()
        .preserve_focus_on_press(true)
        .pl(8. + chrome.leading)
        .pr(9. + chrome.trailing)
        .center_y()
        .gap(5.)
        .fill(c(ui.terminal.background));
    if !sidebar {
        bar = bar.child(glyph_button(
            ui,
            "expand-sidebar",
            tr!(ui, "sidebar.expand"),
            &SIDE,
            |s, _| {
                s.sidebar_open = true;
                s.save()
            },
        ));
        let active_machine_id = state.current_machine_id();
        bar = bar.children(tools::network_badges(ui, state, active_machine_id, false));
    }
    if state.machine_home.is_some() {
        if state
            .pages
            .get(&state.config.active_page_id)
            .and_then(|v| v.active)
            .is_some()
        {
            bar = bar.child(glyph_button(
                ui,
                "home-back",
                tr!(ui, "home.back"),
                &BACK,
                |s, _| s.leave_machine_home(),
            ));
        }
        bar = bar.child(
            text(tr!(ui, "home.caption"))
                .font(label_font(12.5, 600.))
                .color(ui.body)
                .min_w(0.)
                .truncate_fade(),
        );
    }
    let mut strip = row()
        .key("tab-strip")
        .scroll_x()
        .scroll_fade(rune::ScrollFade::feather(18.0))
        .min_w(0.)
        .shrink()
        .h(36.)
        .gap(2.)
        .center_y();
    let tab_max_w = (width - chrome.leading - chrome.trailing - 130.).clamp(108., 232.);
    if let Some(view) = state.current_view() {
        let units = view.units();
        let focused = state.focused_id();
        for (idx, id) in units.iter().copied().enumerate() {
            if let Some(item) = tab(ui, state, id, tab_max_w) {
                strip = strip.child(item);
                let current_active = focused == Some(id);
                let next_active = units
                    .get(idx + 1)
                    .is_some_and(|&next| focused == Some(next));
                if !current_active && !next_active {
                    strip = strip.child(
                        el().key(format!("tab-divider-{id}"))
                            .inert()
                            .w(1.)
                            .h(14.)
                            .radius(0.5)
                            .fill(ui.foreground.alpha(0.09)),
                    );
                }
            }
        }
    }
    bar = bar
        .child(strip)
        .children(state.machine_home.is_none().then(|| {
            glyph_button(
                ui,
                "add-terminal",
                tr!(ui, "terminal.add"),
                &PLUS,
                |s, _| s.add_terminal(),
            )
        }))
        .child(el().grow(1.));
    #[cfg(unix)]
    if let Some(session) = state.focused_session() {
        if state.is_uploading(session.id) {
            let id = session.id;
            let cancelling = state.is_cancelling_upload(id);
            let help = if cancelling {
                tr!(ui, "upload.cancelling")
            } else {
                tr!(ui, "paste.uploading")
            };
            let mut progress = row()
                .key("paste-progress")
                .gap(4.)
                .center_y()
                .help(help)
                .child(spinner(ui, 14., ui.accent));
            if !cancelling {
                progress = progress.child(
                    glyph_button(
                        ui,
                        "cancel-upload",
                        tr!(ui, "upload.cancel"),
                        &CLOSE,
                        move |s, _| s.cancel_upload(id),
                    )
                    .size(22., 22.),
                );
            }
            bar = bar.child(progress);
        }
        if state.has_deferred_paste(session.id) {
            let id = session.id;
            let insert_label = tr!(ui, "paste.insert");
            bar = bar.child(
                button(ui, row())
                    .key("insert-path")
                    .role("button")
                    .label(insert_label)
                    .help(insert_label)
                    .h(26.)
                    .px(8.)
                    .gap(4.)
                    .center_y()
                    .radius(6.)
                    .fill(ui.accent.alpha(0.14))
                    .on_press(move |s: &mut AppState| s.take_deferred_paste(id))
                    .child(symbol(&SEND, 12., ui.accent))
                    .child(
                        text(insert_label)
                            .font(label_font(12., 600.))
                            .color(ui.accent)
                            .nowrap(),
                    ),
            );
        }
    }
    #[cfg(unix)]
    if let Some(sum) = state.inbox.active_transfer_summary() {
        let arrow = if sum.downloading > 0 {
            "↓"
        } else if sum.uploading > 0 {
            "↑"
        } else {
            "↓"
        };
        let active_count = sum.downloading + sum.uploading + sum.staging;
        let ratio = if sum.total_bytes > 0 {
            (sum.done_bytes as f32 / sum.total_bytes as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let label = if sum.total_bytes > 0 {
            let pct = (sum.done_bytes.saturating_mul(100) / sum.total_bytes.max(1)).min(100);
            let mut text_val = if active_count > 1 {
                format!("{arrow} {active_count} · {pct}%")
            } else {
                format!("{arrow} {pct}%")
            };
            if sum.speed > 0 {
                text_val.push_str(&format!(" · {}/s", super::inbox::size(sum.speed)));
            }
            text_val
        } else {
            format!("{arrow} {}", tr!(ui, "inbox.transferPreparing"))
        };
        let open_sent = sum.uploading > 0 && sum.downloading == 0 && sum.staging == 0;
        let mut pill = col()
            .key("top-transfer-progress")
            .role("button")
            .label(label.clone())
            .help(label.clone())
            .h(26.)
            .px(8.)
            .radius(6.)
            .fill(ui.raised)
            .border(1., ui.border)
            .center_y()
            .gap(2.)
            .child(
                text(label)
                    .font(label_font(12., 500.).mono())
                    .color(ui.foreground)
                    .nowrap(),
            );
        if sum.total_bytes > 0 {
            pill = pill.child(
                row()
                    .w_full()
                    .h(2.)
                    .radius(1.)
                    .fill(ui.hairline)
                    .child(el().flex_basis(0.).grow(ratio).h_full().fill(ui.accent))
                    .child(el().flex_basis(0.).grow(1.0 - ratio)),
            );
        }
        bar = bar.child(button(ui, pill).on_press(move |s: &mut AppState| {
            s.open_inbox();
            if open_sent {
                s.inbox.select(crate::inbox::Filter::Sent);
            } else {
                s.inbox.select(crate::inbox::Filter::All);
            }
        }));
    }
    if let Some(update) = state.updater.available() {
        let label = format!("v{}", update.version);
        let hint = tr!(ui, "update.badge", version = update.version);
        bar = bar.child(
            button(ui, row())
                .key("update-available")
                .role("button")
                .label(hint.clone())
                .help(hint)
                .h(26.)
                .px(8.)
                .gap(5.)
                .center_y()
                .radius(7.)
                .fill(ui.accent.alpha(0.14))
                .on_press(|s: &mut AppState| s.open_update_settings())
                .child(symbol(&IMPORT, 13., ui.accent))
                .child(text(label).font(label_font(12., 600.)).color(ui.accent)),
        );
    }
    let avail_w = width - chrome.leading - chrome.trailing;
    if avail_w > 480. && state.can_return_from_attention() {
        let label = tr!(ui, "notify.returnPrevious");
        bar = bar.child(
            button(ui, row())
                .key("top-attention-return")
                .role("button")
                .label(label)
                .help(tr!(ui, "notify.returnPreviousHelp"))
                .h(26.)
                .px(8.)
                .gap(4.)
                .center_y()
                .radius(7.)
                .fill(ui.raised)
                .border(1., ui.border)
                .on_press(|s: &mut AppState| {
                    s.jump_next_attention();
                })
                .child(symbol(&BACK, 13., ui.body))
                .child(
                    text(label)
                        .font(label_font(12., 600.))
                        .color(ui.body)
                        .nowrap(),
                ),
        );
    }
    if state.scratchpad_open()
        || state.scratchpad_dock_visible()
        || state
            .focused_id()
            .is_some_and(|id| state.scratchpad_unread_for_tab(id) > 0)
    {
        bar = bar.child(canvas_toggle_button(ui, state));
    }
    bar.child(notifications_button(ui, state))
}

fn canvas_toggle_button(ui: &Ui, state: &AppState) -> El {
    let active = state.scratchpad_open() || state.scratchpad_dock_visible();
    let unread = state
        .focused_id()
        .map_or(0, |id| state.scratchpad_unread_for_tab(id));
    let badge = (unread > 0).then(|| {
        row()
            .key("canvas-unread-count")
            .inert()
            .min_w(16.)
            .px(4.)
            .h(16.)
            .center()
            .radius(5.5)
            .fill(ui.accent.alpha(0.18))
            .child(
                text(unread.to_string())
                    .font(label_font(10., 700.))
                    .color(ui.accent),
            )
    });
    let name = tr!(ui, "canvas.title");
    let label = if unread > 0 {
        format!("{name} · {unread}")
    } else {
        name.to_owned()
    };
    let shortcut = state.shortcut_label(crate::shortcuts::ShortcutAction::ToggleScratchpad);
    let help = format!("{} ({shortcut})", tr!(ui, "canvas.open"));
    let ink = if active || unread > 0 {
        ui.accent
    } else {
        ui.body
    };
    button(ui, row())
        .key("toggle-canvas")
        .role("button")
        .label(label)
        .help(help)
        .h(30.)
        .min_w(30.)
        .px(if unread > 0 { 6. } else { 0. })
        .gap(4.)
        .center()
        .radius(7.)
        .fill(if active {
            ui.selected_bg
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(|s: &mut AppState| s.toggle_scratchpad())
        .child(symbol(&DOCUMENT, 17., ink))
        .children(badge)
}

fn notifications_button(ui: &Ui, state: &AppState) -> El {
    let count = state.notification_bell_count();
    let name = tr!(ui, "notify.title");
    let shortcut = state.shortcut_label(crate::shortcuts::ShortcutAction::OpenNotifications);
    let active = state.notifications_open();
    button(ui, row())
        .key("open-notifications")
        .modal_exempt(state.notifications_open())
        .role("button")
        .checked(active)
        .label(if count > 0 {
            format!("{name} · {count}")
        } else {
            name.to_owned()
        })
        .help(format!("{name}  {shortcut}"))
        .size(32., 30.)
        .center()
        .radius(7.)
        .fill(if active {
            ui.selected_bg
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(|s: &mut AppState| {
            if s.notifications_open() {
                s.close_drawer()
            } else {
                s.open_notifications()
            }
        })
        .child(symbol(&BELL, 18., if active { ui.accent } else { ui.body }))
        .children((count > 0).then(|| {
            row()
                .key("unread-count")
                .inert()
                .absolute(17., 0.)
                .min_w(14.)
                .px(3.)
                .h(14.)
                .center()
                .radius(7.)
                .fill(ui.accent)
                .child(
                    text(if count > 99 {
                        "99+".to_owned()
                    } else {
                        count.to_string()
                    })
                    .font(label_font(9.5, 700.))
                    .color(ui.accent_text),
                )
        }))
}

pub(super) fn link_preview(ui: &Ui, state: &AppState) -> Option<El> {
    let preview = state.link_preview()?;
    let max_w = (state.main_width - 24.).clamp(96., 420.);
    let bottom = (ui.panel.height - TITLEBAR_HEIGHT - 34.).max(8.);
    Some(
        row()
            .key("link-preview-pill")
            .inert()
            .absolute(12., bottom)
            .h(26.)
            .max_w(max_w)
            .px(9.)
            .center_y()
            .radius(7.)
            .fill(ui.raised.alpha(if ui.dark { 0.94 } else { 0.96 }))
            .border(1., ui.foreground.alpha(0.1))
            .box_shadow(rune::Shadow {
                y: 2.,
                blur: 8.,
                color: c(0x050615).alpha(0.16),
                ..Default::default()
            })
            .child(
                text(preview.to_owned())
                    .key("link-preview")
                    .min_w(0.)
                    .shrink()
                    .truncate_fade()
                    .font(label_font(12., 500.).mono())
                    .color(ui.muted),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_badges_have_clear_precedence_and_distinct_visuals() {
        assert!(SignalBadge::Blocked > SignalBadge::Error);
        assert!(SignalBadge::Error > SignalBadge::Done);
        assert!(SignalBadge::Done > SignalBadge::Working);

        let state = AppState::with_config(crate::config::AppConfig::default());
        let panel = PanelLayout {
            chrome: rune::ChromeInsets::default(),
            width: 1280.0,
            height: 800.0,
            short: false,
        };
        for dark in [true, false] {
            let ui = Ui::new(&state, dark, panel);
            let (blk_icon, blk_color, blk_label) = signal_visuals(&ui, SignalBadge::Blocked);
            let (err_icon, err_color, err_label) = signal_visuals(&ui, SignalBadge::Error);
            let (done_icon, done_color, done_label) = signal_visuals(&ui, SignalBadge::Done);

            assert_eq!(blk_icon.name, CIRCLE_HELP.name);
            assert_eq!(err_icon.name, ALERT.name);
            assert_eq!(done_icon.name, CHECK_CIRCLE.name);

            assert_eq!(blk_color, ui.warning);
            assert_eq!(err_color, ui.danger);
            assert_eq!(done_color, ui.online);
            assert_ne!(blk_color, err_color);

            assert_ne!(blk_label, err_label);
            assert_ne!(err_label, done_label);
        }
    }

    #[cfg(unix)]
    #[test]
    fn stale_proxy_does_not_emit_tab_signal_badge() {
        use crate::config::NetworkShareMode;
        use crate::core::notify::{NotifyEvent, SessionActivity, SessionSignalSnapshot};
        use crate::network_state::{
            CachedTerminalNet, HelperDeployStatus, TerminalNetCapability, TerminalNetDriver,
            TerminalNetHealth, TerminalNetRequested, TerminalNetworkInfo,
        };

        let mut cfg = crate::config::AppConfig::default();
        let mut machine = crate::config::Machine::ssh("gpu-box", "gpu-box.invalid");
        machine.share_network = true;
        machine.network_share_mode = NetworkShareMode::Auto;
        let host = machine.id.clone();
        let page = crate::config::WorkPage::new("work", &machine);
        let page_id = page.id.clone();
        cfg.active_page_id = page_id.clone();
        cfg.upsert_machine(machine);
        cfg.pages.push(page);

        let mut state = AppState::with_config(cfg);
        let s1 = crate::terminal::TerminalSession::pending(
            1,
            page_id.clone(),
            "/tmp".into(),
            "ssh".into(),
            None,
        );
        let s2 = crate::terminal::TerminalSession::pending(
            2,
            page_id.clone(),
            "/tmp".into(),
            "ssh".into(),
            None,
        );
        state.sessions.push(s1);
        state.sessions.push(s2);
        let view = state.pages.entry(page_id.clone()).or_default();
        view.tabs = vec![1, 2];
        view.active = Some(1);

        // Background tab 2 has stale upstream proxy -> no tab signal badge clutter.
        state.net_ui.session_meta.insert(
            2,
            CachedTerminalNet {
                info: TerminalNetworkInfo {
                    requested: TerminalNetRequested::EnvOnly,
                    actual_driver: TerminalNetDriver::Env,
                    health: TerminalNetHealth::Working,
                    capability: TerminalNetCapability::DualStack,
                    reason: None,
                    upstream_port: Some(21000),
                    upstream_generation: 1,
                    cgroup_id: None,
                },
                helper_generation: 0,
            },
        );
        state.net_ui.helper.entry(host).or_default().status = HelperDeployStatus::Missing;
        assert_eq!(signal_badge_for(&state, [2].into_iter()), None);

        // Real program Error alert still surfaces cleanly on the background tab.
        state.notify_core.step(
            NotifyEvent::FocusChanged {
                window_focused: true,
                focused_session: Some(1),
            },
            1.0,
        );
        state.notify_core.step(
            NotifyEvent::SessionObserved(SessionSignalSnapshot {
                session_id: 2,
                page_id: page_id.to_owned(),
                machine_name: "gpu-box".into(),
                tab_title: "ssh".into(),
                activity: SessionActivity::Working,
                bell_count: 0,
            }),
            1.5,
        );
        state.notify_core.step(
            NotifyEvent::SessionObserved(SessionSignalSnapshot {
                session_id: 2,
                page_id,
                machine_name: "gpu-box".into(),
                tab_title: "ssh".into(),
                activity: SessionActivity::Error,
                bell_count: 0,
            }),
            2.0,
        );
        state.notify_core.step(NotifyEvent::Tick, 3.5);
        assert_eq!(
            signal_badge_for(&state, [2].into_iter()),
            Some(SignalBadge::Error)
        );
    }
}
