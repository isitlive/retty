use super::*;

/// One label per session across tabs, pane headers and the split picker.
/// Manual names win; automatic duplicates gain only the shortest useful path.
pub(super) fn titles(state: &AppState) -> std::collections::HashMap<usize, String> {
    if state.machine_home.is_some() {
        return Default::default();
    }
    page_titles(state, &state.config.active_page_id)
}

pub(super) fn dedup_remote_program<'a>(
    program: Option<&'a str>,
    machine: Option<&crate::config::Machine>,
) -> Option<&'a str> {
    let raw = program?.trim();
    if raw.is_empty() {
        return None;
    }
    let Some(machine) = machine else {
        return Some(raw);
    };
    if machine.is_local() {
        return Some(raw);
    }
    let name = machine.name.trim();
    let host = machine.host.as_deref().map(str::trim).unwrap_or("");
    let alias = machine.ssh_alias.as_deref().map(str::trim).unwrap_or("");
    let matches_host_token = |token: &str| {
        let t = token.trim();
        if t.is_empty() {
            return false;
        }
        let host_part = t.rsplit_once('@').map_or(t, |(_, h)| h);
        (!name.is_empty() && (t.eq_ignore_ascii_case(name) || host_part.eq_ignore_ascii_case(name)))
            || (!host.is_empty()
                && (t.eq_ignore_ascii_case(host) || host_part.eq_ignore_ascii_case(host)))
            || (!alias.is_empty()
                && (t.eq_ignore_ascii_case(alias) || host_part.eq_ignore_ascii_case(alias)))
    };

    // Strip redundant `ssh <host>` titles when the breadcrumb already names that machine.
    if let Some(rest) = raw
        .strip_prefix("ssh ")
        .or_else(|| raw.strip_prefix("SSH "))
        && matches_host_token(rest.split_whitespace().next().unwrap_or(""))
    {
        return None;
    }
    // Strip redundant `<user>@<host>: <cwd/cmd>` prefix.
    if let Some((prefix, tail)) = raw.split_once(':')
        && matches_host_token(prefix)
    {
        let tail = tail.trim();
        return (!tail.is_empty()).then_some(tail);
    }
    // Exact host/machine name repetition -> fall back cleanly to shell/cwd.
    if matches_host_token(raw) {
        return None;
    }
    Some(raw)
}

/// At-a-glance Board Mode linkage status shown on each Terminal Tab when Board Mode is enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) enum BoardLinkageStatus {
    /// Actively parked on `retty board wait` (`member.waiting == true`).
    Listening,
    /// Actively working on a task (`activity == Working | Review` or terminal working signal).
    Working,
    /// Blocked or needing attention (`activity == Blocked` or terminal blocked/error while not waiting).
    Attention,
    /// Offline or not listening on the workspace board.
    Offline,
}

#[cfg(unix)]
pub(crate) fn derive_board_linkage_status(
    member: Option<&retty_daemon::BoardMember>,
    terminal_alert: Option<crate::core::notify::AlertKind>,
    session_activity: crate::core::notify::SessionActivity,
    session_alive: bool,
) -> BoardLinkageStatus {
    use crate::core::notify::{AlertKind, SessionActivity};
    use retty_daemon::BoardActivity;

    if !session_alive {
        return BoardLinkageStatus::Offline;
    }
    if member.is_some_and(|m| m.waiting) {
        return BoardLinkageStatus::Listening;
    }
    let board_activity = member.and_then(|m| m.status.as_ref()).map(|s| s.state);
    if board_activity == Some(BoardActivity::Blocked)
        || matches!(terminal_alert, Some(AlertKind::Blocked | AlertKind::Error))
    {
        return BoardLinkageStatus::Attention;
    }
    if matches!(
        board_activity,
        Some(BoardActivity::Working | BoardActivity::Review)
    ) || session_activity == SessionActivity::Working
    {
        return BoardLinkageStatus::Working;
    }
    BoardLinkageStatus::Offline
}

#[cfg(unix)]
fn session_board_linkage(state: &AppState, page_id: &str, members: &[usize]) -> BoardLinkageStatus {
    let mut best = BoardLinkageStatus::Offline;
    let rank = |s: BoardLinkageStatus| match s {
        BoardLinkageStatus::Attention => 3,
        BoardLinkageStatus::Listening => 2,
        BoardLinkageStatus::Working => 1,
        BoardLinkageStatus::Offline => 0,
    };
    for &sid in members {
        let Some(session) = state.session(sid) else {
            continue;
        };
        let member = state.board_member_for_session(page_id, session);
        let status = derive_board_linkage_status(
            member,
            state.terminal_alert(session),
            state.session_activity(sid),
            session.alive(),
        );
        if rank(status) > rank(best) {
            best = status;
        }
    }
    best
}

fn board_linkage_visuals(ui: &Ui, status: BoardLinkageStatus) -> (rune::Color, &'static str) {
    match status {
        BoardLinkageStatus::Listening => (ui.online, tr!(ui, "board.linkageListening")),
        BoardLinkageStatus::Working => (working_color(ui), tr!(ui, "board.linkageWorking")),
        BoardLinkageStatus::Attention => (ui.warning, tr!(ui, "board.linkageAttention")),
        BoardLinkageStatus::Offline => (ui.faint.alpha(0.65), tr!(ui, "board.linkageOffline")),
    }
}

#[cfg(unix)]
fn board_linkage_dot(ui: &Ui, status: BoardLinkageStatus, key: String) -> El {
    let (color, label) = board_linkage_visuals(ui, status);
    let diameter = match status {
        BoardLinkageStatus::Offline => 7.0,
        _ => 8.0,
    };
    let mut circle = el()
        .size(diameter, diameter)
        .radius(diameter * 0.5)
        .fill(color);
    if matches!(
        status,
        BoardLinkageStatus::Listening | BoardLinkageStatus::Attention
    ) {
        circle = circle.box_shadow(rune::Shadow {
            blur: 5.,
            color: color.alpha(0.45),
            ..Default::default()
        });
    }
    row()
        .key(key)
        .size(icon_size::INLINE, icon_size::INLINE)
        .center()
        .label(label)
        .help(label)
        .child(circle)
}

pub(crate) fn resolved_board_handle<'a>(
    state: &'a AppState,
    page_id: &str,
    session: &'a crate::terminal::TerminalSession,
) -> Option<&'a str> {
    #[cfg(unix)]
    if let Some(member) = state.board_member_for_session(page_id, session)
        && !member.handle.trim().is_empty()
    {
        return Some(member.handle.as_str());
    }
    if let Some(handle) = session
        .daemon_handle()
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        return Some(handle);
    }
    state
        .pages
        .get(page_id)
        .and_then(|v| v.tab_meta.get(&session.id))
        .and_then(|m| m.handle.as_deref())
        .map(str::trim)
        .filter(|h| !h.is_empty())
}

pub(crate) fn page_titles(
    state: &AppState,
    page_id: &str,
) -> std::collections::HashMap<usize, String> {
    use std::hash::{Hash as _, Hasher as _};
    let board_enabled = state.workspace_blackboard_enabled(page_id);
    let remote_machine = state
        .config
        .page(page_id)
        .and_then(|p| state.config.machine(&p.machine_id))
        .filter(|m| !m.is_local());
    let machine_hash = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        board_enabled.hash(&mut h);
        if let Some(m) = remote_machine {
            m.name.hash(&mut h);
            m.host.hash(&mut h);
            m.ssh_alias.hash(&mut h);
        }
        h.finish()
    };
    let tab_meta = state.pages.get(page_id).map(|view| &view.tab_meta);
    let effective_title = |session: &crate::terminal::TerminalSession| -> Option<String> {
        let meta = tab_meta.and_then(|m| m.get(&session.id));
        if board_enabled {
            // In Board Mode, show the terminal's `@handle` instead of shared workspace `cwd`,
            // falling back to custom tab title or automatic short title only if handle is unknown.
            if let Some(handle) = resolved_board_handle(state, page_id, session) {
                return Some(format!("@{handle}"));
            }
            if let Some(custom) = meta.and_then(|m| m.title.as_deref()) {
                return Some(custom.to_owned());
            }
            return None;
        }
        // Priority 1: explicit user custom tab title always wins.
        if let Some(custom) = meta.and_then(|m| m.title.as_deref()) {
            return Some(custom.to_owned());
        }
        // Priority 2: active self-reported Agent uses its numbered handle directly as tab title.
        if session.agent_active() {
            return meta
                .and_then(|m| m.handle.as_deref())
                .or_else(|| session.daemon_handle())
                .map(str::to_owned);
        }
        // Priority 3: ordinary non-Agent terminal falls back to automatic `tab_title` rules.
        None
    };
    let hash_custom = |session: &crate::terminal::TerminalSession| -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        machine_hash.hash(&mut h);
        session.agent_active().hash(&mut h);
        effective_title(session).hash(&mut h);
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
                    hash_custom(session),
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
        let custom = effective_title(session);
        let program = if custom.is_some() {
            session.program_title()
        } else {
            dedup_remote_program(session.program_title(), remote_machine)
        };
        key.push((
            session.id,
            session.tab_title_revision(),
            hash_custom(session),
        ));
        entries.push(crate::tab_title::entry(
            session.id,
            crate::tab_title::TitleInput {
                shell: &session.shell_name,
                program,
                cwd: session.display_cwd(),
                home: &home,
            },
            custom.as_deref(),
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
    Bell,
    Done,
    Error,
    Blocked,
}

impl SignalBadge {
    pub(super) fn for_session(
        state: &AppState,
        session: &crate::terminal::TerminalSession,
    ) -> Option<Self> {
        use crate::core::notify::{AlertKind, SessionActivity};
        use crate::terminal::SessionStatus;
        if matches!(
            session.status(),
            SessionStatus::Lost(_) | SessionStatus::Exited(_) | SessionStatus::Missing
        ) {
            return None;
        }
        match state.terminal_alert(session) {
            Some(AlertKind::Blocked) => Some(Self::Blocked),
            Some(AlertKind::Error) => Some(Self::Error),
            Some(AlertKind::Done) => Some(Self::Done),
            Some(AlertKind::Bell) => Some(Self::Bell),
            None if state.session_activity(session.id) == SessionActivity::Working => {
                Some(Self::Working)
            }
            None => None,
        }
    }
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
    ids.filter_map(|id| Some((SignalBadge::for_session(state, state.session(id)?)?, id)))
        .max_by_key(|(badge, _)| *badge)
}

pub(super) fn signal_visuals(
    ui: &Ui,
    status: SignalBadge,
) -> (&'static rune::Icon, rune::Color, &'static str) {
    use crate::core::notify::AlertKind;
    match status {
        SignalBadge::Blocked => ui.alert_visual(AlertKind::Blocked),
        SignalBadge::Error => ui.alert_visual(AlertKind::Error),
        SignalBadge::Done => ui.alert_visual(AlertKind::Done),
        SignalBadge::Bell => ui.alert_visual(AlertKind::Bell),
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
    idle_icon_sized(ui, key, icon_size::INLINE)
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
    signal_icon_sized(ui, status, key, icon_size::INLINE)
}

pub(super) fn signal_icon_sized(ui: &Ui, status: SignalBadge, key: String, size: f32) -> El {
    let (icon, color, label) = signal_visuals(ui, status);
    let inner = match status {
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

fn tab_tooltip_for_members(
    ui: &Ui,
    state: &AppState,
    #[cfg_attr(not(unix), allow(unused_variables))] page_id: &str,
    members: &[usize],
    signal: Option<(SignalBadge, usize)>,
    board_mode: bool,
) -> String {
    let home = crate::config::home_dir();
    members
        .iter()
        .filter_map(|id| {
            let session = state.session(*id)?;
            let title = ui.titles.get(id)?;
            let full = crate::tab_title::full_title(crate::tab_title::TitleInput {
                shell: &session.shell_name,
                program: session.program_title(),
                cwd: session.display_cwd(),
                home: &home,
            });
            if board_mode {
                let mut lines = Vec::new();
                #[cfg(unix)]
                let member = state.board_member_for_session(page_id, session);
                #[cfg(unix)]
                let linkage = derive_board_linkage_status(
                    member,
                    state.terminal_alert(session),
                    state.session_activity(*id),
                    session.alive(),
                );
                #[cfg(not(unix))]
                let linkage = BoardLinkageStatus::Offline;
                let (_, linkage_label) = board_linkage_visuals(ui, linkage);
                lines.push(format!("{title} · {linkage_label}"));
                #[cfg(unix)]
                if let Some(m) = member {
                    let mut meta_parts = Vec::new();
                    if let Some(scope) = m.scope.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    {
                        meta_parts.push(scope.to_owned());
                    }
                    if let Some(branch) =
                        m.branch.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    {
                        meta_parts.push(branch.to_owned());
                    }
                    if !meta_parts.is_empty() {
                        lines.push(meta_parts.join(" · "));
                    }
                    if let Some(cwd) = m.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        lines.push(cwd.to_owned());
                    } else {
                        lines.push(full);
                    }
                } else {
                    lines.push(full);
                }
                #[cfg(not(unix))]
                lines.push(full);
                return Some(lines.join("\n"));
            }
            let handle_suffix = state
                .terminal_handle(*id)
                .map(|h| format!(" (@{h})"))
                .unwrap_or_default();
            let name = match signal.filter(|(_, target)| target == id) {
                Some((badge, _)) => {
                    format!("{title}{handle_suffix} · {}", signal_visuals(ui, badge).2)
                }
                None => format!("{title}{handle_suffix}"),
            };
            Some(format!("{name}\n{full}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn tab(ui: &Ui, state: &AppState, id: usize, max_w: f32) -> Option<El> {
    let view = state.current_view()?;
    let session = state.session(id)?;
    let page_id = state.config.active_page_id.as_str();
    let board_mode = state.workspace_blackboard_enabled(page_id);
    let group = view.group_of(id);
    let members = group.map_or(std::slice::from_ref(&id), |g| g.members.as_slice());
    let grouped = group.is_some();
    let active = !state.viewing_board() && state.focused_id() == Some(id);
    let signal = signal_target(state, members.iter().copied());
    // A running sibling must not steal the last focused pane. An actual
    // notification targets the same member named on the tab and in its help.
    let activate_id = signal
        .filter(|(badge, _)| *badge != SignalBadge::Working)
        .map_or(id, |(_, target)| target);
    let first_name = ui.titles.get(&members[0])?.clone();
    let label = if grouped && members.len() >= 2 {
        let second = if activate_id == members[0] {
            members[1]
        } else {
            activate_id
        };
        let second_name = ui.titles.get(&second).cloned().unwrap_or_default();
        // Renaming a group gives its panes one shared title. The split badge
        // already shows how many panes there are, even when their names match.
        if second_name.is_empty() || second_name == first_name {
            first_name.clone()
        } else {
            format!("{first_name} · {second_name}")
        }
    } else {
        first_name.clone()
    };
    let help = tab_tooltip_for_members(ui, state, page_id, members, signal, board_mode);
    let menu_only = grouped || state.tab_group_pinned(id);
    let program_icon = program_icon(&label, grouped);
    let ended = matches!(
        session.status(),
        crate::terminal::SessionStatus::Lost(_)
            | crate::terminal::SessionStatus::Exited(_)
            | crate::terminal::SessionStatus::Missing
    );
    #[cfg(unix)]
    let board_indicator = board_mode.then(|| {
        let linkage = session_board_linkage(state, page_id, members);
        board_linkage_dot(ui, linkage, format!("tab-board-status-{id}"))
    });
    #[cfg(not(unix))]
    let board_indicator: Option<El> = None;
    let indicator = if let Some(board_dot) = board_indicator {
        Some(board_dot)
    } else if let Some((status, _)) = signal {
        let prefix = if status == SignalBadge::Bell {
            "tab-bell"
        } else {
            "tab-signal"
        };
        Some(signal_icon(ui, status, format!("{prefix}-{id}")))
    } else if ended {
        Some(
            symbol(&UNPLUG, icon_size::INLINE, ui.muted)
                .key(format!("tab-status-{id}"))
                .label(tr!(ui, "switch.treeExited"))
                .help(tr!(ui, "switch.treeExited")),
        )
    } else if matches!(
        session.status(),
        crate::terminal::SessionStatus::Connecting(_)
    ) {
        Some(
            symbol(&PLUG, icon_size::INLINE, ui.accent)
                .key(format!("tab-status-{id}"))
                .label(tr!(ui, "switch.treeConnecting"))
                .help(tr!(ui, "switch.treeConnecting")),
        )
    } else {
        None
    };
    let options = tr!(ui, "terminal.options");
    let resting_icon = if let Some(indicator) = indicator {
        indicator
    } else {
        let color = if grouped || active {
            ui.accent
        } else {
            ui.faint
        };
        symbol(program_icon, icon_size::INLINE, color)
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
            .help(tooltip::action_for(
                close,
                state,
                crate::shortcuts::ShortcutAction::CloseTerminal,
            ))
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
        .pr(4.)
        .gap(4.)
        .center_y()
        .radius(8.)
        .hover_group()
        .hover(if active {
            ui.accent.alpha(0.06)
        } else {
            ui.foreground.alpha(0.07)
        })
        .cursor(rune::Cursor::Pointer)
        .fill(if active {
            rune::Color::TRANSPARENT
        } else {
            ui.foreground.alpha(0.032)
        })
        .opacity(
            if state.tab_drag.as_ref().is_some_and(|d| {
                d.terminal == id && !d.reordered && d.split_pull() > TAB_DROP_DISTANCE
            }) {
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
            let [window_x, window_y] = drag.window_point();
            match drag.phase {
                Phase::Down => {
                    s.tab_drag = Some(TabDrag {
                        terminal: id,
                        anchor: window_x,
                        window_x,
                        window_y,
                        dx: 0.,
                        dy: 0.,
                        vertical: false,
                        reordered: false,
                    });
                }
                Phase::Move => {
                    let mut step = 0isize;
                    if let Some(d) = s.tab_drag.as_mut() {
                        d.window_x = window_x;
                        d.window_y = window_y;
                        d.dx = drag.dx;
                        d.dy = drag.dy;
                        if d.dy.abs() <= TAB_DROP_DISTANCE {
                            let dx = window_x - d.anchor;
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
                        d.anchor = window_x;
                        d.reordered = true;
                    }
                }
                Phase::Up => {
                    let drop_target = s.active_split_drop_target().map(|(_, t, _)| t);
                    let dropped = s.tab_drag.take();
                    if drag.cancelled() {
                        return;
                    }
                    if dropped.as_ref().is_some_and(|d| d.reordered) {
                        tx.animated();
                        s.activate_terminal(id);
                        s.save();
                    } else if let Some(target) = drop_target {
                        tx.animated();
                        s.apply_split_drop(id, target);
                    } else if drag.dx.abs() < 4. && drag.dy.abs() < 4. {
                        tx.animated();
                        s.activate_terminal(activate_id)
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
            .radius(8.)
            .fill(ui.accent.alpha(0.16))
            .border(1.25, ui.accent.alpha(0.62))
            .box_shadow(rune::Shadow {
                y: 1.5,
                blur: 8.,
                color: ui.accent.alpha(0.18),
                ..Default::default()
            })
            .child(
                el().key(format!("tab-active-bar-{id}"))
                    .inert()
                    .absolute(3., 8.)
                    .size(2.5, 14.)
                    .radius(1.25)
                    .fill(ui.accent),
            );
        if !ui.reduce_motion {
            active_bg = active_bg
                .matched("active-tab-pill")
                .matched_in_place()
                .matched_motion(Spring::snappy(0.24, 0.04));
        }
        tab = tab.child(active_bg);
    } else {
        tab = tab.border(1., ui.foreground.alpha(0.075));
    }
    if let Some((renaming_id, field)) = &state.tab_renaming
        && *renaming_id == id
    {
        let editing_handle = state.tab_renaming_handle;
        let mut input = text_input(
            field,
            if editing_handle {
                label_font(12.5, 520.).mono()
            } else {
                field_font()
            },
        )
        .key(RENAME_FIELD)
        .label(if editing_handle {
            tr!(ui, "terminal.handleEdit")
        } else {
            tr!(ui, "terminal.rename")
        })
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
        .on_escape(|s: &mut AppState, _: &mut Tx| s.cancel_tab_rename());
        if editing_handle {
            input = input.placeholder(tr!(ui, "terminal.handleHint"), ui.muted);
        }
        let mut editor = row()
            .key(format!("terminal-tab-{id}"))
            .role("tab")
            .h(32.)
            .min_w(112.)
            .max_w(max_w)
            .px(6.)
            .gap(4.)
            .center_y()
            .radius(7.)
            .fill(ui.raised);
        if editing_handle {
            editor = editor.child(
                text("@")
                    .font(label_font(12.5, 640.).mono())
                    .color(ui.accent)
                    .shrink_by(0.),
            );
        }
        return Some(editor.child(input));
    }
    let mut title = text(label.clone())
        .key(format!("tab-label-{id}"))
        .help(help)
        .shrink()
        .min_w(0.)
        .truncate_fade()
        .font(label_font(13., 570.))
        .color(if active { ui.foreground } else { ui.muted });
    if grouped {
        if let Some(sep) = label.find(" · ") {
            let sep_end = sep + " · ".len();
            title = title.spans([rune::Span::new(sep, sep_end).color(ui.faint)]);
        }
    } else if let Some(sep) = label.find(" · ") {
        let sep_end = sep + " · ".len();
        if sep > 0 && sep_end < label.len() {
            title = title.spans([
                rune::Span::new(0, sep).color(if active { ui.muted } else { ui.faint }),
                rune::Span::new(sep, sep_end).color(ui.faint),
            ]);
        }
    }
    tab = tab.child(leading_slot).child(title);
    let stale_proxy_reason: Option<String> = members.iter().find_map(|&member| {
        let resolved = state.terminal_network_state(member);
        resolved.is_stale_proxy().then(|| {
            resolved
                .reason
                .clone()
                .unwrap_or_else(|| tr!(ui, "netState.staleUpstream").to_owned())
        })
    });
    if let Some(reason) = stale_proxy_reason {
        let help_text = tr!(ui, "tabs.staleProxyHelp", reason = reason);
        tab = tab.child(
            row()
                .key(format!("tab-stale-proxy-{id}"))
                .shrink_by(0.)
                .h(18.)
                .px(4.5)
                .gap(3.)
                .center()
                .radius(4.5)
                .fill(ui.danger.alpha(if ui.dark { 0.16 } else { 0.12 }))
                .border(1., ui.danger.alpha(if ui.dark { 0.36 } else { 0.30 }))
                .label(tr!(ui, "tabs.staleProxy"))
                .help(help_text)
                .child(ProxyIcon::Stale.render(ui, icon_size::BADGE)),
        );
    }
    if state.tab_group_pinned(id) {
        let pinned = tr!(ui, "tools.isPinned");
        tab = tab.child(
            symbol(&PIN, icon_size::BADGE, ui.accent)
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
                .h(18.)
                .min_w(18.)
                .px(4.)
                .radius(4.)
                .fill(ui.foreground.alpha(0.09))
                .child(
                    text(members.len().to_string())
                        .font(label_font(12., 550.).mono())
                        .color(ui.muted),
                ),
        );
    }
    tab = tab.child(trailing);
    if let Some(target) = ui.return_highlight
        && members.contains(&target)
        && !state.visible_ids().contains(&target)
    {
        tab = tab.child(return_highlight(ui, target, 7.));
    }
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
    let vertical_tabs = state.tab_bar_layout() == crate::config::TabBarLayout::Vertical;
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
            if vertical_tabs {
                rune::Side::Right
            } else {
                rune::Side::Bottom
            },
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
            &SPLIT_ROWS,
            |s, id, _| {
                s.activate_terminal(id);
                s.split_down();
            },
        ))
        .child(menu_item(
            ui,
            id,
            "tab-menu-split-compose".into(),
            if grouped {
                tr!(ui, "split.edit")
            } else {
                tr!(ui, "split.create")
            },
            &GRID,
            |s, id, _| {
                s.activate_terminal(id);
                s.open_split_composer();
            },
        ))
        .child(menu_item(
            ui,
            id,
            format!("rename-tab-{id}"),
            tr!(ui, "terminal.rename"),
            &EDIT,
            |state, id, tx| state.start_terminal_rename(id, tx),
        ));
    if !grouped {
        let mut handle_item = menu_item(
            ui,
            id,
            format!("edit-handle-{id}"),
            tr!(ui, "terminal.handleEdit"),
            &AT_SIGN,
            |state, id, tx| state.start_terminal_handle_edit(id, tx),
        );
        if let Some(handle) = state.terminal_handle(id) {
            handle_item = handle_item.child(
                text(format!("@{handle}"))
                    .font(label_font(11.5, 500.).mono())
                    .color(ui.muted)
                    .nowrap(),
            );
        }
        menu = menu.child(handle_item);
    }
    menu = menu.child(menu_item(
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
    if state.custom_tab_title(id).is_some() {
        menu = menu.child(menu_item(
            ui,
            id,
            format!("auto-title-tab-{id}"),
            tr!(ui, "terminal.autoTitle"),
            &ROTATE_CCW,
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

fn preset_wireframe(
    preset: crate::split::SplitPreset,
    pane_count: usize,
    fill: rune::Color,
    border: rune::Color,
) -> El {
    let cell = || {
        el().flex_basis(0.)
            .grow(1.)
            .min_w(0.)
            .min_h(0.)
            .radius(2.)
            .fill(fill)
            .border(1., border)
    };
    let box_frame = row().size(30., 20.).gap(2.).shrink_by(0.);
    match preset {
        crate::split::SplitPreset::Columns => {
            let n = pane_count.clamp(2, 3);
            let mut r = box_frame;
            for _ in 0..n {
                r = r.child(cell().h_full());
            }
            r
        }
        crate::split::SplitPreset::Rows => col()
            .size(30., 20.)
            .gap(2.)
            .shrink_by(0.)
            .child(cell().w_full())
            .child(cell().w_full()),
        crate::split::SplitPreset::LeftMain => box_frame.child(cell().h_full()).child(
            col()
                .flex_basis(0.)
                .grow(1.)
                .h_full()
                .gap(2.)
                .child(cell().w_full())
                .child(cell().w_full()),
        ),
        crate::split::SplitPreset::RightMain => box_frame
            .child(
                col()
                    .flex_basis(0.)
                    .grow(1.)
                    .h_full()
                    .gap(2.)
                    .child(cell().w_full())
                    .child(cell().w_full()),
            )
            .child(cell().h_full()),
        crate::split::SplitPreset::TopMain => col()
            .size(30., 20.)
            .gap(2.)
            .shrink_by(0.)
            .child(cell().w_full())
            .child(
                row()
                    .flex_basis(0.)
                    .grow(1.)
                    .w_full()
                    .gap(2.)
                    .child(cell().h_full())
                    .child(cell().h_full()),
            ),
        crate::split::SplitPreset::BottomMain => col()
            .size(30., 20.)
            .gap(2.)
            .shrink_by(0.)
            .child(
                row()
                    .flex_basis(0.)
                    .grow(1.)
                    .w_full()
                    .gap(2.)
                    .child(cell().h_full())
                    .child(cell().h_full()),
            )
            .child(cell().w_full()),
        crate::split::SplitPreset::Grid => box_frame
            .child(
                col()
                    .flex_basis(0.)
                    .grow(1.)
                    .h_full()
                    .gap(2.)
                    .child(cell().w_full())
                    .child(cell().w_full()),
            )
            .child(
                col()
                    .flex_basis(0.)
                    .grow(1.)
                    .h_full()
                    .gap(2.)
                    .child(cell().w_full())
                    .child(cell().w_full()),
            ),
    }
}

/// Anchored top-bar popover for composing multi-page splits within a Workspace, picking
/// graphical BSP layout presets (`左大右二` / `左二右大` / `上二下大` / `上大下二` / `横向并排` / `田字平铺`),
/// reordering named terminals, equalizing proportions, or ungrouping.
pub(super) fn split_composer(ui: &Ui, state: &AppState) -> Option<El> {
    if !matches!(state.panel, Panel::SplitComposer) {
        return None;
    }
    let view = state.current_view()?;
    let active_group = view.active_group();
    let active_group_index = active_group.and_then(|ag| {
        view.groups
            .iter()
            .position(|g| g.members == ag.members && g.focus == ag.focus)
    });
    let focused = view.active;
    let names = titles(state);
    let member_ids: Vec<usize> = match active_group {
        Some(g) => g.members.clone(),
        None => focused.into_iter().collect(),
    };
    let is_grouped = active_group.is_some();
    let active_preset = active_group
        .and_then(|g| g.resolved_tree())
        .and_then(|t| t.matching_preset());

    let title_str = if is_grouped {
        tr!(ui, "split.edit")
    } else {
        tr!(ui, "split.create")
    };
    let count_badge = tr!(ui, "split.selected", count = member_ids.len());

    let header = row()
        .w_full()
        .px(12.)
        .pt(10.)
        .pb(8.)
        .center_y()
        .gap(7.)
        .border_sides([0., 0., 1., 0.], ui.hairline)
        .child(symbol(&SPLIT, 15., ui.accent).shrink_by(0.))
        .child(
            text(title_str)
                .font(label_font(13.5, 650.))
                .color(ui.foreground)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        )
        .child(
            row()
                .h(20.)
                .px(7.)
                .center()
                .radius(10.)
                .fill(if is_grouped {
                    ui.accent.alpha(if ui.dark { 0.16 } else { 0.12 })
                } else {
                    ui.foreground.alpha(0.06)
                })
                .child(
                    text(count_badge)
                        .font(label_font(11.5, 580.))
                        .color(if is_grouped { ui.accent } else { ui.muted })
                        .nowrap(),
                ),
        )
        .child(close_button(ui, "split-composer-close", |s, _| s.close_panel()).size(24., 24.));

    // Multi-page split switcher inside this Workspace (pure view layer, zero nested workspaces).
    let mut pages_strip = row()
        .key("split-pages-strip")
        .w_full()
        .flex_wrap()
        .gap(5.)
        .center_y();
    for (idx, group) in view.groups.iter().enumerate() {
        let selected = active_group_index == Some(idx);
        let page_title = tr!(ui, "split.pageLabel", index = idx + 1);
        let mut pill = button(ui, row())
            .key(format!("split-page-{idx}"))
            .role("tab")
            .checked(selected)
            .label(format!("{page_title} ({})", group.members.len()))
            .h(26.)
            .px(8.)
            .gap(5.)
            .center_y()
            .radius(6.)
            .fill(if selected {
                ui.accent.alpha(if ui.dark { 0.18 } else { 0.13 })
            } else {
                ui.field_bg
            })
            .on_press(move |s: &mut AppState| s.focus_split_group(idx))
            .child(
                text(page_title)
                    .font(label_font(11.5, if selected { 620. } else { 520. }))
                    .color(if selected { ui.accent } else { ui.body })
                    .nowrap(),
            )
            .child(
                text(group.members.len().to_string())
                    .font(label_font(11., 600.).mono())
                    .color(if selected { ui.accent } else { ui.muted })
                    .nowrap(),
            );
        if selected {
            pill = pill.border(1., ui.accent.alpha(0.36));
        } else {
            pill = pill.border(1., ui.hairline);
        }
        pages_strip = pages_strip.child(pill);
    }
    pages_strip = pages_strip.child(
        button(ui, row())
            .key("split-composer-new-page")
            .role("button")
            .label(tr!(ui, "split.newPage"))
            .h(26.)
            .px(8.)
            .gap(4.)
            .center_y()
            .radius(6.)
            .border(1., ui.hairline)
            .on_press(|s: &mut AppState| s.create_split_page())
            .child(symbol(&PLUS, 12., ui.accent).shrink_by(0.))
            .child(
                text(tr!(ui, "split.newPage"))
                    .font(label_font(11.5, 580.))
                    .color(ui.accent)
                    .nowrap(),
            ),
    );
    let pages_section = col()
        .w_full()
        .px(12.)
        .pt(10.)
        .gap(6.)
        .child(
            text(tr!(ui, "split.pagesTitle"))
                .font(label_font(12., 580.))
                .color(ui.muted),
        )
        .child(pages_strip);

    // Visual miniature layout presets adapted to the active page's terminal count.
    let presets = crate::split::SplitPreset::for_count(member_ids.len());
    let mut preset_row = row()
        .key("split-layout-group")
        .role("radiogroup")
        .label(tr!(ui, "split.layoutTitle"))
        .w_full()
        .flex_wrap()
        .gap(6.);
    for &preset in presets {
        let (suffix, label) = match preset {
            crate::split::SplitPreset::Columns => ("columns", tr!(ui, "split.presetColumns")),
            crate::split::SplitPreset::Rows => ("rows", tr!(ui, "split.presetRows")),
            crate::split::SplitPreset::LeftMain => ("left-main", tr!(ui, "split.presetLeftMain")),
            crate::split::SplitPreset::RightMain => {
                ("right-main", tr!(ui, "split.presetRightMain"))
            }
            crate::split::SplitPreset::TopMain => ("top-main", tr!(ui, "split.presetTopMain")),
            crate::split::SplitPreset::BottomMain => {
                ("bottom-main", tr!(ui, "split.presetBottomMain"))
            }
            crate::split::SplitPreset::Grid => ("grid", tr!(ui, "split.presetGrid")),
        };
        let selected = is_grouped && active_preset == Some(preset);
        let box_fill = if selected {
            ui.accent.alpha(if ui.dark { 0.28 } else { 0.20 })
        } else {
            ui.foreground.alpha(if ui.dark { 0.08 } else { 0.06 })
        };
        let box_border = if selected {
            ui.accent.alpha(0.75)
        } else {
            ui.foreground.alpha(if ui.dark { 0.22 } else { 0.18 })
        };
        let mut opt = button(ui, col())
            .key(format!("split-layout-{suffix}"))
            .role("radio")
            .checked(selected)
            .disabled(!is_grouped)
            .opacity(if is_grouped { 1. } else { 0.52 })
            .label(label)
            .min_w(58.)
            .px(7.)
            .py(6.)
            .gap(5.)
            .center()
            .radius(7.)
            .fill(if selected {
                ui.accent.alpha(if ui.dark { 0.12 } else { 0.09 })
            } else {
                ui.field_bg
            })
            .on_press(move |s: &mut AppState| s.apply_split_preset(preset))
            .child(preset_wireframe(
                preset,
                member_ids.len().max(2),
                box_fill,
                box_border,
            ))
            .child(
                text(label)
                    .font(label_font(11., if selected { 620. } else { 520. }))
                    .color(if selected { ui.foreground } else { ui.muted })
                    .nowrap(),
            );
        if selected {
            opt = opt.border(1., ui.accent.alpha(0.42));
        } else {
            opt = opt.border(1., ui.hairline);
        }
        preset_row = preset_row.child(opt);
    }

    let layout_section = col()
        .w_full()
        .px(12.)
        .pt(10.)
        .gap(6.)
        .child(
            text(tr!(ui, "split.layoutTitle"))
                .font(label_font(12., 580.))
                .color(ui.muted),
        )
        .child(preset_row);

    // Build ordered member rows first, followed by standalone or other-page tabs.
    let mut ordered_tabs: Vec<(usize, Option<usize>)> = member_ids
        .iter()
        .enumerate()
        .map(|(pos, &id)| (id, Some(pos)))
        .collect();
    for &tab_id in &view.tabs {
        if !member_ids.contains(&tab_id) {
            ordered_tabs.push((tab_id, None));
        }
    }

    let member_count = member_ids.len();
    let mut members_list = col()
        .key("split-composer-members")
        .w_full()
        .max_h(230.)
        .scroll(rune::ScrollSpec::default())
        .gap(3.);

    for (tab_id, pos_opt) in ordered_tabs {
        let checked = pos_opt.is_some();
        let is_anchor_only = !is_grouped && focused == Some(tab_id);
        let other_page_idx = if checked {
            None
        } else {
            view.groups.iter().position(|g| g.members.contains(&tab_id))
        };
        let label = names
            .get(&tab_id)
            .cloned()
            .unwrap_or_else(|| format!("Terminal {tab_id}"));
        let sig = signal_badge_for(state, std::iter::once(tab_id));
        let mut item_row = row()
            .key(format!("split-member-{tab_id}"))
            .w_full()
            .h(34.)
            .px(8.)
            .gap(8.)
            .center_y()
            .radius(7.)
            .fill(if checked {
                ui.accent.alpha(if ui.dark { 0.08 } else { 0.06 })
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(ui.foreground.alpha(0.05));

        let checkbox = button(ui, row())
            .key(format!("split-member-toggle-{tab_id}"))
            .role("checkbox")
            .checked(checked)
            .disabled(is_anchor_only)
            .opacity(if is_anchor_only { 0.72 } else { 1. })
            .label(label.clone())
            .grow(1.)
            .min_w(0.)
            .h_full()
            .gap(8.)
            .center_y()
            .on_press(move |s: &mut AppState| s.toggle_split_member(tab_id))
            .child(
                row()
                    .size(17., 17.)
                    .shrink_by(0.)
                    .center()
                    .radius(4.5)
                    .border(1., if checked { ui.accent } else { ui.border })
                    .fill(if checked {
                        ui.accent.alpha(0.18)
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .children(checked.then(|| symbol(&CHECK, 11., ui.accent))),
            )
            .children(pos_opt.map(|pos| {
                row()
                    .size(18., 18.)
                    .shrink_by(0.)
                    .center()
                    .radius(4.)
                    .fill(ui.foreground.alpha(0.08))
                    .child(
                        text(format!("{}", pos + 1))
                            .font(label_font(11., 640.).mono())
                            .color(ui.body),
                    )
            }))
            .children(
                sig.map(|status| signal_icon(ui, status, format!("split-member-sig-{tab_id}"))),
            )
            .child(
                text(label)
                    .font(label_font(12.5, if checked { 600. } else { 500. }))
                    .color(if checked { ui.foreground } else { ui.body })
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade(),
            )
            .children(other_page_idx.map(|page_idx| {
                row()
                    .h(18.)
                    .px(5.)
                    .shrink_by(0.)
                    .center()
                    .radius(4.)
                    .fill(ui.foreground.alpha(0.06))
                    .child(
                        text(tr!(ui, "split.pageLabel", index = page_idx + 1))
                            .font(label_font(10.5, 520.))
                            .color(ui.muted)
                            .nowrap(),
                    )
            }));
        item_row = item_row.child(checkbox);

        if let Some(pos) = pos_opt
            && is_grouped
        {
            let can_up = pos > 0;
            let can_down = pos + 1 < member_count;
            item_row = item_row.child(
                row()
                    .shrink_by(0.)
                    .center_y()
                    .gap(2.)
                    .child(
                        glyph_button(
                            ui,
                            format!("split-member-up-{tab_id}"),
                            tr!(ui, "split.moveUp"),
                            &UP,
                            move |s, _| s.move_split_member(tab_id, -1),
                        )
                        .size(22., 22.)
                        .disabled(!can_up)
                        .opacity(if can_up { 1. } else { 0.32 }),
                    )
                    .child(
                        glyph_button(
                            ui,
                            format!("split-member-down-{tab_id}"),
                            tr!(ui, "split.moveDown"),
                            &DOWN,
                            move |s, _| s.move_split_member(tab_id, 1),
                        )
                        .size(22., 22.)
                        .disabled(!can_down)
                        .opacity(if can_down { 1. } else { 0.32 }),
                    ),
            );
        }

        members_list = members_list.child(item_row);
    }

    // Quick button to spawn a brand-new terminal directly into the split.
    members_list = members_list.child(
        button(ui, row())
            .key("split-composer-spawn")
            .role("button")
            .label(tr!(ui, "split.add"))
            .w_full()
            .h(32.)
            .px(8.)
            .gap(8.)
            .center_y()
            .radius(7.)
            .on_press(|s: &mut AppState| {
                s.split_right();
                s.open_split_composer();
            })
            .child(symbol(&PLUS, 14., ui.accent).shrink_by(0.))
            .child(
                text(tr!(ui, "split.add"))
                    .font(label_font(12., 580.))
                    .color(ui.accent),
            ),
    );

    let members_section = col()
        .w_full()
        .px(12.)
        .pt(10.)
        .pb(10.)
        .gap(6.)
        .child(
            text(tr!(ui, "split.membersTitle"))
                .font(label_font(12., 580.))
                .color(ui.muted),
        )
        .child(members_list);

    let footer = if is_grouped {
        let focus_id = active_group.map(|g| g.focus).or(focused).unwrap_or(0);
        row()
            .w_full()
            .px(12.)
            .py(9.)
            .gap(8.)
            .center_y()
            .border_sides([1., 0., 0., 0.], ui.hairline)
            .child(
                text_button(
                    ui,
                    "split-composer-equalize",
                    tr!(ui, "split.equalize"),
                    false,
                    |s, _| s.equalize_split(),
                )
                .h(28.)
                .px(10.),
            )
            .child(el().grow(1.))
            .child(
                text_button(
                    ui,
                    "split-composer-ungroup",
                    tr!(ui, "split.ungroup"),
                    false,
                    move |s, _| s.dissolve(focus_id),
                )
                .h(28.)
                .px(10.),
            )
    } else {
        row()
            .w_full()
            .px(12.)
            .py(9.)
            .border_sides([1., 0., 0., 0.], ui.hairline)
            .child(
                text(tr!(ui, "split.composerHint"))
                    .font(label_font(11.5, 480.))
                    .color(ui.muted)
                    .w_full()
                    .wrap_anywhere(),
            )
    };

    let vertical_tabs = state.tab_bar_layout() == crate::config::TabBarLayout::Vertical;
    let popover = col()
        .key("split-composer")
        .role("dialog")
        .label(title_str)
        .w(356.)
        .max_h((ui.panel.height - TITLEBAR_HEIGHT - 16.).max(220.))
        .anchored_fit(
            "split-composer-toggle",
            if vertical_tabs {
                rune::Side::Right
            } else {
                rune::Side::Bottom
            },
            if vertical_tabs {
                rune::Align::End
            } else {
                rune::Align::Start
            },
            6.,
        )
        .modal(true, |s: &mut AppState| s.close_panel())
        .on_key(|s: &mut AppState, e: &KeyEvent, _: &mut Tx| {
            if e.key == rune::Key::Escape {
                s.close_panel();
                return true;
            }
            false
        })
        .child(header)
        .child(pages_section)
        .child(layout_section)
        .child(members_section)
        .child(footer);

    Some(present_solid(state, floating(ui, popover, 12.), 0., -4.))
}

struct WorkMachineTelemetry {
    proxy: ProxyIcon,
    proxy_label: &'static str,
    proxy_help: String,
    rtt: String,
    rtt_color: rune::Color,
    rtt_help: String,
}

fn work_machine_telemetry(ui: &Ui, state: &AppState) -> Option<WorkMachineTelemetry> {
    let host = state.current_machine_id();
    let machine = state.config.machine(host)?;
    if machine.is_local() {
        return None;
    }
    // A preference for new shells cannot tell us how the focused one was started.
    let focused = state
        .focused_id()
        .map(|id| state.terminal_network_state(id));
    let proxy = focused.as_ref().map_or_else(
        || ProxyIcon::preference(machine),
        |r| ProxyIcon::from_badge(r.badge_kind()),
    );
    let port = focused.as_ref().and_then(|r| r.upstream_port);
    let reason = focused.as_ref().and_then(|r| r.reason.as_deref());
    let proxy_label = proxy.label(ui);
    let proxy_help = tooltip::proxy(ui, proxy, port, reason);

    let endpoint = state.connection_endpoint(machine);
    use crate::latency::Reading;
    let snapshot = endpoint.as_ref().and_then(|ep| state.probes.snapshot(ep));
    let (rtt, rtt_color, tier_desc) = match snapshot.as_ref().map(|s| s.reading) {
        Some(Reading::Timed(d)) => (
            latency_duration(d),
            terminal_latency_color(ui, d),
            Some(terminal_latency_tier_desc(ui, d)),
        ),
        Some(Reading::TimedOut) => (tr!(ui, "latency.timeout").to_owned(), ui.danger, None),
        Some(Reading::Unreachable) => (tr!(ui, "latency.unreachable").to_owned(), ui.danger, None),
        _ => ("…".to_owned(), ui.muted, None),
    };

    let mut latency_lines = Vec::new();
    #[cfg(unix)]
    if machine.all_routes().len() > 1 {
        let active_id = state.hosts.route_id(host);
        if let Some(rl) = machine
            .all_routes()
            .into_iter()
            .find(|r| active_id.as_deref() == Some(r.id.as_str()))
            .map(|r| r.display_label(ui.messages))
            .filter(|l| !l.trim().is_empty())
        {
            latency_lines.push(format!("{}: {rl}", tr!(ui, "tools.routes")));
        }
    }
    if let Some(tier) = tier_desc {
        latency_lines.push(format!("{}: {rtt} · {tier}", tr!(ui, "latency.title")));
    } else {
        latency_lines.push(format!("{}: {rtt}", tr!(ui, "latency.title")));
    }
    if let Some(snap) = snapshot {
        if let Some(jitter) = snap.statistics.jitter {
            latency_lines.push(format!(
                "{}: {}",
                tr!(ui, "latency.jitter"),
                latency_duration(jitter)
            ));
        }
        if snap.statistics.sample_count > 0 {
            let rate = snap
                .statistics
                .timeout_rate
                .map_or(0., |r| (r * 100.).round());
            latency_lines.push(format!(
                "{}: {}% ({}/{})",
                tr!(ui, "latency.timeoutRate"),
                rate,
                snap.statistics.timeout_count,
                snap.statistics.sample_count
            ));
        }
    }

    Some(WorkMachineTelemetry {
        proxy,
        proxy_label,
        proxy_help,
        rtt,
        rtt_color,
        rtt_help: latency_lines.join("\n"),
    })
}

/// Passive, non-clickable telemetry for the active machine in Work Mode.
/// Outbound proxy mode and numeric link latency are presented as two separate,
/// cleanly legible chips without channel names or redundant signal bars.
fn work_machine_status(ui: &Ui, state: &AppState, avail_w: f32) -> Option<El> {
    if avail_w < 540. {
        return None;
    }
    let tel = work_machine_telemetry(ui, state)?;
    let mut badge = row()
        .key("work-status-net-chip")
        .shrink_by(0.)
        .h(24.)
        .px(5.)
        .gap(5.)
        .center_y()
        .radius(6.)
        .label(tel.proxy_label)
        .help(tel.proxy_help)
        .hover(ui.foreground.alpha(0.055))
        .child(
            tel.proxy
                .render(ui, icon_size::CONTROL)
                .key("work-status-net-mode")
                .shrink_by(0.),
        )
        .child(
            text(tel.proxy_label)
                .key("work-status-net-label")
                .font(label_font(12., 560.))
                .color(if tel.proxy.is_error() {
                    ui.danger
                } else {
                    ui.body
                })
                .nowrap(),
        );
    if tel.proxy.is_error() {
        badge = badge
            .fill(ui.danger.alpha(if ui.dark { 0.16 } else { 0.12 }))
            .border(1., ui.danger.alpha(0.36));
    }
    let telemetry = row()
        .key("work-machine-status")
        .shrink_by(0.)
        .h(30.)
        .gap(4.)
        .center_y()
        .child(badge)
        .child(
            row()
                .key("work-status-latency-chip")
                .shrink_by(0.)
                .h(24.)
                .px(6.)
                .center_y()
                .radius(6.)
                .hover(ui.foreground.alpha(0.055))
                .help(tel.rtt_help)
                .child(
                    text(tel.rtt)
                        .key("work-status-latency")
                        .font(label_font(12., 620.).mono())
                        .color(tel.rtt_color)
                        .nowrap(),
                ),
        );

    Some(telemetry)
}

fn vertical_work_machine_status(ui: &Ui, state: &AppState, inline_header: bool) -> Option<El> {
    let tel = work_machine_telemetry(ui, state)?;

    if inline_header {
        let mut badge = row()
            .key("work-status-net-chip")
            .min_w(0.)
            .shrink()
            .h(22.)
            .px(5.)
            .gap(4.)
            .center_y()
            .radius(5.)
            .window_drag()
            .preserve_focus_on_press(true)
            .label(tel.proxy_label)
            .help(tel.proxy_help)
            .hover(ui.foreground.alpha(0.055))
            .child(
                tel.proxy
                    .render(ui, 13.5)
                    .key("work-status-net-mode")
                    .shrink_by(0.),
            )
            .child(
                text(tel.proxy_label)
                    .key("work-status-net-label")
                    .font(label_font(11.5, 540.))
                    .color(if tel.proxy.is_error() {
                        ui.danger
                    } else {
                        ui.muted
                    })
                    .min_w(0.)
                    .shrink()
                    .truncate_fade(),
            );
        if tel.proxy.is_error() {
            badge = badge
                .fill(ui.danger.alpha(if ui.dark { 0.16 } else { 0.12 }))
                .border(1., ui.danger.alpha(0.36));
        }
        return Some(
            row()
                .key("work-machine-status")
                .min_w(0.)
                .shrink()
                .h(24.)
                .gap(2.)
                .center_y()
                .window_drag()
                .preserve_focus_on_press(true)
                .child(badge)
                .child(
                    row()
                        .key("work-status-latency-chip")
                        .shrink_by(0.)
                        .h(22.)
                        .px(5.)
                        .center_y()
                        .radius(5.)
                        .window_drag()
                        .preserve_focus_on_press(true)
                        .hover(ui.foreground.alpha(0.055))
                        .help(tel.rtt_help)
                        .child(
                            text(tel.rtt)
                                .key("work-status-latency")
                                .font(label_font(11.5, 600.).mono())
                                .color(tel.rtt_color)
                                .nowrap(),
                        ),
                ),
        );
    }

    let mut badge = row()
        .key("work-status-net-chip")
        .min_w(0.)
        .shrink()
        .h(24.)
        .pl(9.)
        .pr(8.)
        .gap(8.)
        .center_y()
        .radius(6.)
        .window_drag_only()
        .preserve_focus_on_press(true)
        .label(tel.proxy_label)
        .help(tel.proxy_help)
        .hover(ui.foreground.alpha(0.055))
        .child(
            row().size(20., 20.).shrink_by(0.).center().child(
                tel.proxy
                    .render(ui, icon_size::INLINE)
                    .key("work-status-net-mode")
                    .shrink_by(0.),
            ),
        )
        .child(
            text(tel.proxy_label)
                .key("work-status-net-label")
                .font(label_font(11.5, 540.))
                .color(if tel.proxy.is_error() {
                    ui.danger
                } else {
                    ui.muted
                })
                .min_w(0.)
                .shrink()
                .truncate_fade(),
        );
    if tel.proxy.is_error() {
        badge = badge
            .fill(ui.danger.alpha(if ui.dark { 0.16 } else { 0.12 }))
            .border(1., ui.danger.alpha(0.36));
    }
    Some(
        row()
            .key("work-machine-status")
            .w_full()
            .h(26.)
            .px(8.)
            .gap(4.)
            .center_y()
            .shrink_by(0.)
            .window_drag_only()
            .preserve_focus_on_press(true)
            .child(badge)
            .child(el().grow(1.))
            .child(
                row()
                    .key("work-status-latency-chip")
                    .shrink_by(0.)
                    .h(22.)
                    .px(8.)
                    .center_y()
                    .radius(6.)
                    .window_drag_only()
                    .preserve_focus_on_press(true)
                    .hover(ui.foreground.alpha(0.055))
                    .help(tel.rtt_help)
                    .child(
                        text(tel.rtt)
                            .key("work-status-latency")
                            .font(label_font(11.5, 600.).mono())
                            .color(tel.rtt_color)
                            .nowrap(),
                    ),
            ),
    )
}

fn vertical_short_cwd(
    path: &std::path::Path,
    local_home: &std::path::Path,
    is_local: bool,
) -> String {
    if path == std::path::Path::new("~") || (is_local && path == local_home) {
        return "~".to_owned();
    }
    if is_local && let Ok(rel) = path.strip_prefix(local_home) {
        let s = rel.to_string_lossy();
        return if s.is_empty() {
            "~".to_owned()
        } else {
            format!("~/{s}")
        };
    }
    let raw = path.to_string_lossy();
    if !is_local {
        for prefix in ["/home/", "/Users/"] {
            if let Some(rest) = raw.strip_prefix(prefix) {
                return match rest.split_once('/') {
                    Some((user, tail)) if !user.is_empty() && !tail.is_empty() => {
                        format!("~/{tail}")
                    }
                    Some((user, _)) if !user.is_empty() => "~".to_owned(),
                    None if !rest.is_empty() => "~".to_owned(),
                    _ => raw.into_owned(),
                };
            }
        }
    }
    raw.into_owned()
}

/// Collapses generic `<Tool Name> · <Task Topic>` raw program titles so line 2 surfaces
/// the distinguishing task topic instead of repeating the same leading CLI tool name across
/// every card. Full raw program titles remain intact in hover tooltips.
fn compact_program_subtitle(raw: &str, primary_title: &str) -> String {
    if let Some((head, tail)) = raw.split_once(" · ") {
        let head = head.trim();
        let tail = tail.trim();
        if !head.is_empty() && !tail.is_empty() {
            if tail.eq_ignore_ascii_case(primary_title) {
                return head.to_owned();
            }
            if !tail.starts_with('/') && !tail.starts_with("~/") {
                return tail.to_owned();
            }
        }
    }
    raw.to_owned()
}

/// Splits a vertical terminal card into a crisp primary headline (distinguishing project/tab
/// name) and a rich secondary subtitle (program/task context or cwd) so repeated program
/// prefixes like `Antigravity · ` never crowd out the session identifier.
fn vertical_tab_copy(
    ui: &Ui,
    state: &AppState,
    session: &crate::terminal::TerminalSession,
    id: usize,
    members: &[usize],
    first_name: &str,
    grouped: bool,
) -> (String, String) {
    if grouped && members.len() >= 2 {
        let (first_prog, primary) = match first_name.split_once(" · ") {
            Some((prog, dir)) if !prog.is_empty() && !dir.is_empty() => {
                (Some(prog), dir.to_owned())
            }
            _ => (None, first_name.to_owned()),
        };
        let rest_raw: Vec<&str> = members[1..]
            .iter()
            .filter_map(|mid| ui.titles.get(mid).map(String::as_str))
            .filter(|t| !t.is_empty())
            .collect();
        let same_dir = !rest_raw.is_empty()
            && rest_raw
                .iter()
                .all(|t| t.split_once(" · ").is_some_and(|(_, dir)| dir == primary));
        let mut parts: Vec<String> = Vec::new();
        if same_dir && let Some(prog) = first_prog {
            parts.push(prog.to_owned());
        }
        for title in rest_raw {
            let part = match title.split_once(" · ") {
                Some((prog, dir)) if dir == primary => prog,
                Some((_, dir)) => dir,
                None => title,
            };
            if !part.is_empty() {
                parts.push(part.to_owned());
            }
        }
        let subtitle = if parts.is_empty() {
            tr!(ui, "split.selected", count = members.len())
        } else {
            parts.join(" · ")
        };
        return (primary, subtitle);
    }

    let machine = state.config.machine(state.current_machine_id());
    let is_local = machine.is_none_or(|m| m.is_local());
    let home = crate::config::home_dir();
    let rich_program = dedup_remote_program(session.program_title(), machine)
        .map(|raw| {
            crate::tab_title::strip_decorative_prefix(raw)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|s| {
            !s.is_empty() && !crate::tab_title::looks_like_context(s, session.display_cwd(), &home)
        });
    let short_cwd = vertical_short_cwd(session.display_cwd(), &home, is_local);
    let shell_base = std::path::Path::new(
        session
            .shell_name
            .split_whitespace()
            .next()
            .unwrap_or(&session.shell_name),
    )
    .file_name()
    .and_then(|n| n.to_str())
    .unwrap_or(&session.shell_name);

    let page_id = state.config.active_page_id.as_str();
    if state.workspace_blackboard_enabled(page_id) {
        #[cfg(unix)]
        if let Some(member) = state.board_member_for_session(page_id, session) {
            let linkage = derive_board_linkage_status(
                Some(member),
                state.terminal_alert(session),
                state.session_activity(id),
                session.alive(),
            );
            let (_, linkage_label) = board_linkage_visuals(ui, linkage);
            let detail = member
                .status
                .as_ref()
                .map(|s| s.task.as_str())
                .or(member.scope.as_deref())
                .or(member.branch.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let subtitle = match detail {
                Some(text) => format!("{linkage_label} · {text}"),
                None => linkage_label.to_owned(),
            };
            return (first_name.to_owned(), subtitle);
        }
        #[cfg(unix)]
        {
            let linkage = derive_board_linkage_status(
                None,
                state.terminal_alert(session),
                state.session_activity(id),
                session.alive(),
            );
            let (_, linkage_label) = board_linkage_visuals(ui, linkage);
            return (first_name.to_owned(), linkage_label.to_owned());
        }
    }

    if state.custom_tab_title(id).is_some()
        || (session.agent_active()
            && (state.terminal_handle(id).is_some() || session.daemon_handle().is_some()))
    {
        let subtitle = rich_program
            .map(|p| compact_program_subtitle(&p, first_name))
            .filter(|p| !p.eq_ignore_ascii_case(first_name))
            .unwrap_or_else(|| {
                if short_cwd != first_name {
                    short_cwd
                } else {
                    shell_base.to_owned()
                }
            });
        return (first_name.to_owned(), subtitle);
    }

    if let Some((prog, dir)) = first_name.split_once(" · ")
        && !prog.is_empty()
        && !dir.is_empty()
    {
        let subtitle = rich_program
            .map(|p| compact_program_subtitle(&p, dir))
            .filter(|p| !p.eq_ignore_ascii_case(dir))
            .unwrap_or_else(|| {
                if prog.eq_ignore_ascii_case(shell_base) && short_cwd != dir && short_cwd != "~" {
                    format!("{prog} · {short_cwd}")
                } else {
                    prog.to_owned()
                }
            });
        return (dir.to_owned(), subtitle);
    }

    let subtitle = rich_program
        .map(|p| compact_program_subtitle(&p, first_name))
        .filter(|p| !p.eq_ignore_ascii_case(first_name))
        .unwrap_or_else(|| {
            if short_cwd != first_name {
                short_cwd
            } else {
                shell_base.to_owned()
            }
        });
    (first_name.to_owned(), subtitle)
}

fn vertical_tab(ui: &Ui, state: &AppState, id: usize) -> Option<El> {
    let view = state.current_view()?;
    let session = state.session(id)?;
    let page_id = state.config.active_page_id.as_str();
    let board_mode = state.workspace_blackboard_enabled(page_id);
    let group = view.group_of(id);
    let members = group.map_or(std::slice::from_ref(&id), |g| g.members.as_slice());
    let grouped = group.is_some();
    let active = !state.viewing_board() && state.focused_id() == Some(id);
    let signal = signal_target(state, members.iter().copied());
    let activate_id = signal
        .filter(|(badge, _)| *badge != SignalBadge::Working)
        .map_or(id, |(_, target)| target);
    let first_name = ui.titles.get(&members[0])?.clone();
    let label = if grouped && members.len() >= 2 {
        let second = if activate_id == members[0] {
            members[1]
        } else {
            activate_id
        };
        let second_name = ui.titles.get(&second).cloned().unwrap_or_default();
        if second_name.is_empty() || second_name == first_name {
            first_name.clone()
        } else {
            format!("{first_name} · {second_name}")
        }
    } else {
        first_name.clone()
    };
    let help = tab_tooltip_for_members(ui, state, page_id, members, signal, board_mode);
    let menu_only = grouped || state.tab_group_pinned(id);
    let ended = matches!(
        session.status(),
        crate::terminal::SessionStatus::Lost(_)
            | crate::terminal::SessionStatus::Exited(_)
            | crate::terminal::SessionStatus::Missing
    );
    #[cfg(unix)]
    let board_indicator = board_mode.then(|| {
        let linkage = session_board_linkage(state, page_id, members);
        board_linkage_dot(ui, linkage, format!("tab-board-status-{id}"))
    });
    #[cfg(not(unix))]
    let board_indicator: Option<El> = None;
    let indicator = if let Some(board_dot) = board_indicator {
        Some(board_dot)
    } else if let Some((status, _)) = signal {
        let prefix = if status == SignalBadge::Bell {
            "tab-bell"
        } else {
            "tab-signal"
        };
        Some(signal_icon(ui, status, format!("{prefix}-{id}")))
    } else if ended {
        Some(
            symbol(&UNPLUG, icon_size::INLINE, ui.muted)
                .key(format!("tab-status-{id}"))
                .label(tr!(ui, "switch.treeExited"))
                .help(tr!(ui, "switch.treeExited")),
        )
    } else if matches!(
        session.status(),
        crate::terminal::SessionStatus::Connecting(_)
    ) {
        Some(
            symbol(&PLUG, icon_size::INLINE, ui.accent)
                .key(format!("tab-status-{id}"))
                .label(tr!(ui, "switch.treeConnecting"))
                .help(tr!(ui, "switch.treeConnecting")),
        )
    } else {
        None
    };

    let drag_handler = move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
        const TAB_REORDER_STEP: f32 = 36.;
        let [window_x, window_y] = drag.window_point();
        match drag.phase {
            Phase::Down => {
                s.tab_drag = Some(TabDrag {
                    terminal: id,
                    anchor: window_y,
                    window_x,
                    window_y,
                    dx: 0.,
                    dy: 0.,
                    vertical: true,
                    reordered: false,
                });
            }
            Phase::Move => {
                let mut step = 0isize;
                if let Some(d) = s.tab_drag.as_mut() {
                    d.window_x = window_x;
                    d.window_y = window_y;
                    d.dx = drag.dx;
                    d.dy = drag.dy;
                    if d.dx.abs() <= TAB_DROP_DISTANCE {
                        let dy = window_y - d.anchor;
                        if dy >= TAB_REORDER_STEP {
                            step = 1;
                        } else if dy <= -TAB_REORDER_STEP {
                            step = -1;
                        }
                    }
                }
                if step != 0
                    && s.move_tab_unit(id, step)
                    && let Some(d) = s.tab_drag.as_mut()
                {
                    d.anchor = window_y;
                    d.reordered = true;
                }
            }
            Phase::Up => {
                let drop_target = s.active_split_drop_target().map(|(_, t, _)| t);
                let dropped = s.tab_drag.take();
                if drag.cancelled() {
                    return;
                }
                if dropped.as_ref().is_some_and(|d| d.reordered) {
                    tx.animated();
                    s.activate_terminal(id);
                    s.save();
                } else if let Some(target) = drop_target {
                    tx.animated();
                    s.apply_split_drop(id, target);
                } else if drag.dx.abs() < 4. && drag.dy.abs() < 4. {
                    tx.animated();
                    s.activate_terminal(activate_id);
                }
            }
        }
    };

    let dragging_to_split = state
        .tab_drag
        .as_ref()
        .is_some_and(|d| d.terminal == id && !d.reordered && d.split_pull() > TAB_DROP_DISTANCE);

    if let Some((renaming_id, field)) = &state.tab_renaming
        && *renaming_id == id
    {
        let editing_handle = state.tab_renaming_handle;
        let mut input = text_input(
            field,
            if editing_handle {
                label_font(12.5, 520.).mono()
            } else {
                field_font()
            },
        )
        .key(RENAME_FIELD)
        .label(if editing_handle {
            tr!(ui, "terminal.handleEdit")
        } else {
            tr!(ui, "terminal.rename")
        })
        .single_line()
        .grow(1.)
        .h(28.)
        .px(8.)
        .py(3.)
        .radius(6.)
        .fill(ui.field_bg)
        .border(1., ui.accent)
        .color(ui.foreground)
        .on_edit(|s: &mut AppState| s.tab_rename_field())
        .on_submit(|s: &mut AppState, _: &mut Tx| {
            s.commit_tab_rename();
        })
        .on_escape(|s: &mut AppState, _: &mut Tx| s.cancel_tab_rename());
        if editing_handle {
            input = input.placeholder(tr!(ui, "terminal.handleHint"), ui.muted);
        }
        let mut editor = row()
            .key(format!("terminal-tab-{id}"))
            .role("tab")
            .w_full()
            .h(52.)
            .px(8.)
            .gap(5.)
            .center_y()
            .radius(9.)
            .fill(ui.raised)
            .border(1., ui.accent.alpha(if ui.dark { 0.55 } else { 0.48 }));
        if editing_handle {
            editor = editor.child(
                text("@")
                    .font(label_font(13., 640.).mono())
                    .color(ui.accent)
                    .shrink_by(0.),
            );
        }
        return Some(editor.child(input));
    }

    let program_glyph = program_icon(&label, grouped);
    let resting_icon = if let Some(ind) = indicator {
        ind
    } else {
        let color = if grouped || active {
            ui.accent
        } else {
            ui.muted
        };
        symbol(program_glyph, 15., color)
    };
    let options = tr!(ui, "terminal.options");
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
        .size(18., 18.)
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
            .child(symbol(&MORE, 13., ui.muted))
    } else {
        let close = tr!(ui, "terminal.close");
        trailing
            .key(format!("close-tab-{id}"))
            .label(close)
            .help(tooltip::action_for(
                close,
                state,
                crate::shortcuts::ShortcutAction::CloseTerminal,
            ))
            .on_press(move |s: &mut AppState| s.request_close(id))
            .child(symbol(&CLOSE, 12.5, ui.muted))
    };

    let (primary_title, raw_subtitle) =
        vertical_tab_copy(ui, state, session, id, members, &first_name, grouped);
    // Left icons already communicate Bell, Done, and Working unambiguously; only prepend a
    // line-2 status word for actionable/connection states or when no subtitle text exists.
    let status_prefix: Option<(&str, rune::Color)> = if let Some((badge, _)) = signal {
        match badge {
            SignalBadge::Blocked => Some((signal_visuals(ui, badge).2, ui.warning)),
            SignalBadge::Error => Some((signal_visuals(ui, badge).2, ui.danger)),
            SignalBadge::Done if raw_subtitle.is_empty() => {
                Some((signal_visuals(ui, badge).2, ui.online))
            }
            SignalBadge::Bell if raw_subtitle.is_empty() => {
                Some((signal_visuals(ui, badge).2, ui.accent))
            }
            SignalBadge::Done | SignalBadge::Bell | SignalBadge::Working => None,
        }
    } else if ended {
        Some((tr!(ui, "switch.treeExited"), ui.muted))
    } else if matches!(
        session.status(),
        crate::terminal::SessionStatus::Connecting(_)
    ) {
        Some((tr!(ui, "switch.treeConnecting"), ui.accent))
    } else {
        None
    };

    let mut row_el = row()
        .key(format!("terminal-tab-{id}"))
        .role("tab")
        .label(help.clone())
        .w_full()
        .h(52.)
        .pl(9.)
        .pr(8.)
        .py(7.)
        .gap(8.)
        .center_y()
        .radius(9.)
        .hover_group()
        .hover(if active {
            ui.accent.alpha(if ui.dark { 0.06 } else { 0.045 })
        } else {
            ui.foreground.alpha(if ui.dark { 0.07 } else { 0.058 })
        })
        .cursor(rune::Cursor::Pointer)
        .fill(if active {
            rune::Color::TRANSPARENT
        } else {
            ui.foreground.alpha(if ui.dark { 0.032 } else { 0.028 })
        })
        .opacity(if dragging_to_split { 0.55 } else { 1. })
        .on_press(move |s: &mut AppState| s.activate_terminal(activate_id))
        .on_double_press(move |s: &mut AppState, tx: &mut Tx| s.start_terminal_rename(id, tx))
        .on_secondary_press(move |s: &mut AppState, _, _| s.open_terminal_menu(id))
        .on_middle_press(move |s: &mut AppState| {
            if !menu_only {
                s.request_close(id)
            }
        })
        .on_drag(drag_handler);

    if active {
        let mut active_bg = col()
            .key(format!("tab-active-bg-{id}"))
            .inert()
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .radius(9.)
            .fill(ui.accent.alpha(if ui.dark { 0.16 } else { 0.11 }))
            .border(1.25, ui.accent.alpha(if ui.dark { 0.64 } else { 0.56 }))
            .box_shadow(rune::Shadow {
                y: 2.,
                blur: 10.,
                color: ui.accent.alpha(if ui.dark { 0.20 } else { 0.13 }),
                ..Default::default()
            })
            .child(
                el().key(format!("tab-active-bar-{id}"))
                    .inert()
                    .absolute(2.5, 13.)
                    .size(2.5, 26.)
                    .radius(1.5)
                    .fill(ui.accent),
            );
        if !ui.reduce_motion {
            active_bg = active_bg
                .matched("active-tab-pill")
                .matched_in_place()
                .matched_motion(Spring::snappy(0.24, 0.04));
        }
        row_el = row_el.child(active_bg);
    } else {
        row_el = row_el.border(1., ui.foreground.alpha(if ui.dark { 0.075 } else { 0.085 }));
    }

    let title_el = text(primary_title)
        .key(format!("tab-label-{id}"))
        .help(help.clone())
        .min_w(0.)
        .grow(1.)
        .truncate_fade()
        .font(label_font(13., if active { 640. } else { 530. }))
        .color(if active {
            ui.foreground
        } else {
            ui.body.alpha(0.88)
        });

    let mut top_row = row()
        .w_full()
        .min_w(0.)
        .h(18.)
        .gap(4.)
        .center_y()
        .child(title_el);

    let stale_proxy_reason: Option<String> = members.iter().find_map(|&member| {
        let resolved = state.terminal_network_state(member);
        resolved.is_stale_proxy().then(|| {
            resolved
                .reason
                .clone()
                .unwrap_or_else(|| tr!(ui, "netState.staleUpstream").to_owned())
        })
    });
    if let Some(reason) = stale_proxy_reason {
        let help_text = tr!(ui, "tabs.staleProxyHelp", reason = reason);
        top_row = top_row.child(
            row()
                .key(format!("tab-stale-proxy-{id}"))
                .shrink_by(0.)
                .h(17.)
                .px(4.)
                .center()
                .radius(4.5)
                .fill(ui.danger.alpha(if ui.dark { 0.16 } else { 0.12 }))
                .border(1., ui.danger.alpha(if ui.dark { 0.36 } else { 0.30 }))
                .label(tr!(ui, "tabs.staleProxy"))
                .help(help_text)
                .child(ProxyIcon::Stale.render(ui, icon_size::BADGE)),
        );
    }
    if state.tab_group_pinned(id) {
        let pinned = tr!(ui, "tools.isPinned");
        top_row = top_row.child(
            symbol(&PIN, icon_size::BADGE, ui.accent)
                .key(format!("tab-pin-{id}"))
                .label(pinned)
                .help(pinned),
        );
    }
    if grouped {
        top_row = top_row.child(
            row()
                .key(format!("tab-split-{id}"))
                .shrink_by(0.)
                .center()
                .h(17.)
                .min_w(17.)
                .px(4.)
                .radius(4.)
                .fill(ui.foreground.alpha(0.09))
                .child(
                    text(members.len().to_string())
                        .font(label_font(11., 560.).mono())
                        .color(ui.muted),
                ),
        );
    }
    top_row = top_row.child(trailing);

    let sub_el = if let Some((status_text, status_color)) = status_prefix {
        let combined = if raw_subtitle.is_empty() {
            status_text.to_owned()
        } else {
            format!("{status_text} · {raw_subtitle}")
        };
        let status_len = status_text.len();
        let mut sub = text(combined)
            .key(format!("tab-sub-{id}"))
            .w_full()
            .min_w(0.)
            .truncate_fade()
            .font(label_font(11.5, 470.))
            .color(ui.faint);
        if status_len > 0 {
            sub = sub.spans([rune::Span::new(0, status_len).color(status_color)]);
        }
        sub
    } else {
        text(raw_subtitle)
            .key(format!("tab-sub-{id}"))
            .w_full()
            .min_w(0.)
            .truncate_fade()
            .font(label_font(11.5, 470.))
            .color(if active {
                ui.body.alpha(0.84)
            } else {
                ui.faint
            })
    };

    let body_col = col()
        .min_w(0.)
        .grow(1.)
        .gap(2.)
        .child(top_row)
        .child(sub_el);

    row_el = row_el.child(leading_slot).child(body_col);
    if let Some(target) = ui.return_highlight
        && members.contains(&target)
        && !state.visible_ids().contains(&target)
    {
        row_el = row_el.child(return_highlight(ui, target, 9.));
    }
    Some(row_el)
}

fn pinned_board_tab(ui: &Ui, state: &AppState) -> Option<El> {
    if state.machine_home.is_some() {
        return None;
    }
    let page_id = state.config.active_page_id.as_str();
    if !state.workspace_blackboard_enabled(page_id) {
        return None;
    }
    let active = state.viewing_board();
    #[cfg(unix)]
    let (unread, unpicked, lifecycle) = (
        state.board_unread_for_page(page_id),
        state.board_unpicked_for_page(page_id),
        state.board_lifecycle_for_page(page_id),
    );
    #[cfg(not(unix))]
    let (unread, unpicked) = (0usize, 0usize);

    let title = tr!(ui, "board.pinnedTabLabel");
    let mut help_lines = vec![tr!(ui, "board.pinnedTabHelp").to_owned()];
    #[cfg(unix)]
    match lifecycle {
        retty_daemon::BoardLifecycle::Paused => {
            help_lines.push(tr!(ui, "board.statusPaused").to_owned());
        }
        retty_daemon::BoardLifecycle::Done => {
            help_lines.push(tr!(ui, "board.statusDone").to_owned());
        }
        retty_daemon::BoardLifecycle::Active => {}
    }
    if unread > 0 {
        help_lines.push(tr!(ui, "control.attnBoardUnread", count = unread));
    }
    if unpicked > 0 {
        help_lines.push(tr!(ui, "board.unpickedHint", count = unpicked));
    }
    let help = help_lines.join("\n");

    let mut tab = row()
        .key("pinned-board-tab")
        .role("tab")
        .checked(active)
        .label(help.clone())
        .help(help)
        .h(30.)
        .px(10.)
        .gap(6.)
        .center_y()
        .shrink_by(0.)
        .radius(8.)
        .cursor(rune::Cursor::Pointer)
        .hover(if active {
            ui.accent.alpha(0.06)
        } else {
            ui.foreground.alpha(0.07)
        })
        .fill(if active {
            rune::Color::TRANSPARENT
        } else {
            ui.foreground.alpha(0.032)
        })
        .on_press(|s: &mut AppState| s.open_board_tab());

    if active {
        let mut active_bg = col()
            .key("pinned-board-active-bg")
            .inert()
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .radius(8.)
            .fill(ui.accent.alpha(0.16))
            .border(1.25, ui.accent.alpha(0.62))
            .box_shadow(rune::Shadow {
                y: 1.5,
                blur: 8.,
                color: ui.accent.alpha(0.18),
                ..Default::default()
            })
            .child(
                el().key("pinned-board-active-bar")
                    .inert()
                    .absolute(3., 8.)
                    .size(2.5, 14.)
                    .radius(1.25)
                    .fill(ui.accent),
            );
        if !ui.reduce_motion {
            active_bg = active_bg
                .matched("active-tab-pill")
                .matched_in_place()
                .matched_motion(Spring::snappy(0.24, 0.04));
        }
        tab = tab.child(active_bg);
    } else {
        tab = tab.border(1., ui.foreground.alpha(0.075));
    }

    tab = tab
        .child(
            symbol(
                &MESSAGE_SQUARE,
                icon_size::INLINE,
                if active || unread > 0 {
                    ui.accent
                } else {
                    ui.muted
                },
            )
            .shrink_by(0.),
        )
        .child(
            text(title)
                .font(label_font(13., if active { 620. } else { 570. }))
                .color(if active { ui.foreground } else { ui.muted })
                .nowrap(),
        );

    #[cfg(unix)]
    match lifecycle {
        retty_daemon::BoardLifecycle::Paused => {
            tab = tab.child(
                row()
                    .key("pinned-board-lifecycle")
                    .h(17.)
                    .px(5.)
                    .center()
                    .radius(4.5)
                    .shrink_by(0.)
                    .fill(ui.warning.alpha(if ui.dark { 0.16 } else { 0.12 }))
                    .child(
                        text(tr!(ui, "board.statusPaused"))
                            .font(label_font(10.5, 600.))
                            .color(ui.warning)
                            .nowrap(),
                    ),
            );
        }
        retty_daemon::BoardLifecycle::Done => {
            tab = tab.child(
                row()
                    .key("pinned-board-lifecycle")
                    .h(17.)
                    .px(5.)
                    .center()
                    .radius(4.5)
                    .shrink_by(0.)
                    .fill(ui.foreground.alpha(0.07))
                    .child(
                        text(tr!(ui, "board.statusDone"))
                            .font(label_font(10.5, 580.))
                            .color(ui.muted)
                            .nowrap(),
                    ),
            );
        }
        retty_daemon::BoardLifecycle::Active => {}
    }

    if unread > 0 {
        tab = tab.child(
            row()
                .key("pinned-board-unread")
                .h(18.)
                .min_w(18.)
                .px(5.)
                .center()
                .radius(9.)
                .shrink_by(0.)
                .fill(ui.accent)
                .child(
                    text(chrome::badge_count_text(unread))
                        .font(label_font(10.8, 680.).mono())
                        .color(ui.accent_text)
                        .nowrap(),
                ),
        );
    }
    if unpicked > 0 {
        tab = tab.child(
            el().key("pinned-board-unpicked")
                .size(7., 7.)
                .radius(3.5)
                .shrink_by(0.)
                .fill(ui.warning)
                .help(tr!(ui, "board.unpickedHint", count = unpicked)),
        );
    }
    Some(tab)
}

fn vertical_pinned_board_tab(ui: &Ui, state: &AppState) -> Option<El> {
    if state.machine_home.is_some() {
        return None;
    }
    let page_id = state.config.active_page_id.as_str();
    if !state.workspace_blackboard_enabled(page_id) {
        return None;
    }
    let active = state.viewing_board();
    #[cfg(unix)]
    let (unread, unpicked, lifecycle) = (
        state.board_unread_for_page(page_id),
        state.board_unpicked_for_page(page_id),
        state.board_lifecycle_for_page(page_id),
    );
    #[cfg(not(unix))]
    let (unread, unpicked) = (0usize, 0usize);

    let title = tr!(ui, "board.pinnedTabLabel");
    let help = tr!(ui, "board.pinnedTabHelp");

    let mut row_el = row()
        .key("pinned-board-tab")
        .role("tab")
        .checked(active)
        .label(help)
        .help(help)
        .w_full()
        .h(40.)
        .pl(9.)
        .pr(9.)
        .gap(8.)
        .center_y()
        .shrink_by(0.)
        .radius(9.)
        .cursor(rune::Cursor::Pointer)
        .hover(if active {
            ui.accent.alpha(if ui.dark { 0.06 } else { 0.045 })
        } else {
            ui.foreground.alpha(if ui.dark { 0.07 } else { 0.058 })
        })
        .fill(if active {
            rune::Color::TRANSPARENT
        } else {
            ui.foreground.alpha(if ui.dark { 0.032 } else { 0.028 })
        })
        .on_press(|s: &mut AppState| s.open_board_tab());

    if active {
        let mut active_bg = col()
            .key("pinned-board-active-bg")
            .inert()
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .radius(9.)
            .fill(ui.accent.alpha(if ui.dark { 0.16 } else { 0.11 }))
            .border(1.25, ui.accent.alpha(if ui.dark { 0.64 } else { 0.56 }))
            .box_shadow(rune::Shadow {
                y: 2.,
                blur: 10.,
                color: ui.accent.alpha(if ui.dark { 0.20 } else { 0.13 }),
                ..Default::default()
            })
            .child(
                el().key("pinned-board-active-bar")
                    .inert()
                    .absolute(2.5, 9.)
                    .size(2.5, 22.)
                    .radius(1.5)
                    .fill(ui.accent),
            );
        if !ui.reduce_motion {
            active_bg = active_bg
                .matched("active-tab-pill")
                .matched_in_place()
                .matched_motion(Spring::snappy(0.24, 0.04));
        }
        row_el = row_el.child(active_bg);
    } else {
        row_el = row_el.border(1., ui.foreground.alpha(if ui.dark { 0.075 } else { 0.085 }));
    }

    row_el = row_el
        .child(row().size(20., 22.).shrink_by(0.).center().child(symbol(
            &MESSAGE_SQUARE,
            15.,
            if active || unread > 0 {
                ui.accent
            } else {
                ui.muted
            },
        )))
        .child(
            text(title)
                .font(label_font(13., if active { 640. } else { 540. }))
                .color(if active {
                    ui.foreground
                } else {
                    ui.body.alpha(0.88)
                })
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );

    #[cfg(unix)]
    match lifecycle {
        retty_daemon::BoardLifecycle::Paused => {
            row_el = row_el.child(
                row()
                    .key("pinned-board-lifecycle")
                    .h(17.)
                    .px(5.)
                    .center()
                    .radius(4.5)
                    .shrink_by(0.)
                    .fill(ui.warning.alpha(if ui.dark { 0.16 } else { 0.12 }))
                    .child(
                        text(tr!(ui, "board.statusPaused"))
                            .font(label_font(10.5, 600.))
                            .color(ui.warning)
                            .nowrap(),
                    ),
            );
        }
        retty_daemon::BoardLifecycle::Done => {
            row_el = row_el.child(
                row()
                    .key("pinned-board-lifecycle")
                    .h(17.)
                    .px(5.)
                    .center()
                    .radius(4.5)
                    .shrink_by(0.)
                    .fill(ui.foreground.alpha(0.07))
                    .child(
                        text(tr!(ui, "board.statusDone"))
                            .font(label_font(10.5, 580.))
                            .color(ui.muted)
                            .nowrap(),
                    ),
            );
        }
        retty_daemon::BoardLifecycle::Active => {}
    }

    if unread > 0 {
        row_el = row_el.child(
            row()
                .key("pinned-board-unread")
                .h(18.)
                .min_w(18.)
                .px(5.)
                .center()
                .radius(9.)
                .shrink_by(0.)
                .fill(ui.accent)
                .child(
                    text(chrome::badge_count_text(unread))
                        .font(label_font(10.8, 680.).mono())
                        .color(ui.accent_text)
                        .nowrap(),
                ),
        );
    }
    if unpicked > 0 {
        row_el = row_el.child(
            el().key("pinned-board-unpicked")
                .size(7., 7.)
                .radius(3.5)
                .shrink_by(0.)
                .fill(ui.warning)
                .help(tr!(ui, "board.unpickedHint", count = unpicked)),
        );
    }
    Some(row_el)
}

/// Left sidebar card for Vertical Tabs mode (forming a two-card shell with the terminal card).
pub(super) fn vertical_tab_rail(ui: &Ui, state: &AppState, rail_w: f32) -> El {
    let chrome = ui.panel.chrome;

    let mut card = col()
        .key("vertical-tab-rail")
        .w(rail_w)
        .h_full()
        .shrink_by(0.)
        .radius(CARD_RADIUS)
        .fill(ui.panel_bg)
        .border(1., card_border_color(ui))
        .window_drag_only()
        .preserve_focus_on_press(true);

    if chrome.leading > 0.0 {
        // Row 1 (macOS): traffic-light clearance + right-aligned passive telemetry (`直连 16 ms`
        // for remotes, subtle `本机` label for local). Everything right of the traffic lights is
        // `.window_drag()` so dragging moves the window and double-click zooms/minimizes.
        let leading_pad = (chrome.leading - CARD_PAD_X + 6.0).max(10.0);
        let top_right_info = vertical_work_machine_status(ui, state, true).or_else(|| {
            let local = tr!(ui, "machine.local");
            let page = state.config.active_page().display_name(ui.messages);
            (state.machine_home.is_none() && page != local).then(|| {
                row()
                    .key("work-local-status")
                    .shrink_by(0.)
                    .h(22.)
                    .px(6.)
                    .center_y()
                    .window_drag()
                    .preserve_focus_on_press(true)
                    .child(
                        text(local)
                            .key("work-local-label")
                            .font(label_font(11.5, 520.))
                            .color(ui.faint)
                            .nowrap(),
                    )
            })
        });
        card = card
            .child(
                row()
                    .key("vertical-rail-header")
                    .w_full()
                    .h(34.)
                    .pl(leading_pad)
                    .pr(8.)
                    .gap(4.)
                    .center_y()
                    .shrink_by(0.)
                    .window_drag()
                    .preserve_focus_on_press(true)
                    .child(
                        el().grow(1.)
                            .min_w(0.)
                            .h_full()
                            .window_drag()
                            .preserve_focus_on_press(true),
                    )
                    .children(top_right_info),
            )
            // Row 2: workspace switcher and global file notifications below the traffic lights.
            .child(
                row()
                    .key("vertical-rail-context-wrap")
                    .w_full()
                    .px(8.)
                    .pb(4.)
                    .shrink_by(0.)
                    .child(chrome::vertical_context_controls(
                        ui,
                        state,
                        (rail_w - 16.).max(0.),
                    )),
            );
    } else {
        // Linux / Windows: no left traffic lights, so workspace switcher sits at the top and
        // remote proxy/latency telemetry follows right beneath on the unified vertical spine.
        card = card
            .child(
                row()
                    .key("vertical-rail-header")
                    .w_full()
                    .pt(8.)
                    .pb(4.)
                    .px(8.)
                    .center_y()
                    .shrink_by(0.)
                    .window_drag()
                    .preserve_focus_on_press(true)
                    .child(chrome::vertical_context_controls(
                        ui,
                        state,
                        (rail_w - 16.).max(0.),
                    )),
            )
            .children(vertical_work_machine_status(ui, state, false));
    }
    card = card
        // Subtle inset separator instead of wall-to-wall borders.
        .child(
            row()
                .key("vertical-rail-top-sep")
                .w_full()
                .h(1.)
                .mt(4.)
                .px(12.)
                .shrink_by(0.)
                .child(el().grow(1.).h(1.).fill(ui.foreground.alpha(0.055))),
        );

    if state.machine_home.is_some() {
        let mut home_row = row()
            .w_full()
            .h(30.)
            .px(8.)
            .gap(6.)
            .center_y()
            .shrink_by(0.)
            .border_sides([0., 0., 1., 0.], ui.hairline);
        if state
            .pages
            .get(&state.config.active_page_id)
            .and_then(|v| v.active)
            .is_some()
        {
            home_row = home_row.child(
                glyph_button(ui, "home-back", tr!(ui, "home.back"), &BACK, |s, _| {
                    s.leave_machine_home()
                })
                .size(24., 24.),
            );
        }
        home_row = home_row.child(
            text(tr!(ui, "home.caption"))
                .font(label_font(12., 600.))
                .color(ui.body)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );
        card = card.child(home_row);
    }

    // Section 3: Vertical scrollable two-line terminal cards (pinned Board Tab at index 0 when enabled).
    let mut strip = col()
        .key("tab-strip")
        .scroll(rune::ScrollSpec::default())
        .scroll_fade(rune::ScrollFade::feather(12.0))
        .w_full()
        .min_h(0.)
        .grow(1.)
        .px(8.)
        .py(8.)
        .gap(6.);
    if let Some(board_tab) = vertical_pinned_board_tab(ui, state) {
        strip = strip
            .child(board_tab)
            .child(el().w_full().h(1.).fill(ui.foreground.alpha(0.06)));
    }
    if let Some(view) = state.current_view() {
        for id in view.units() {
            if let Some(item) = vertical_tab(ui, state, id) {
                strip = strip.child(item);
            }
        }
    }
    card = card.child(strip);

    // Section 4: Footer (transient upload/update/return cues + New Terminal & Split actions).
    let mut footer = col()
        .key("vertical-rail-footer")
        .w_full()
        .px(8.)
        .pt(6.)
        .pb(8.)
        .gap(6.)
        .shrink_by(0.);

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
                .w_full()
                .center()
                .gap(4.)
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
            footer = footer.child(progress);
        }
        if state.has_deferred_paste(session.id) {
            let id = session.id;
            let insert_label = tr!(ui, "paste.insert");
            footer = footer.child(
                button(ui, row())
                    .key("insert-path")
                    .role("button")
                    .label(insert_label)
                    .w_full()
                    .h(26.)
                    .px(8.)
                    .gap(5.)
                    .center()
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

    if let Some(update) = state.updater.available() {
        let label = format!("v{}", update.version);
        let hint = tr!(ui, "update.badge", version = update.version);
        let btn = button(ui, row())
            .key("update-available")
            .role("button")
            .label(hint.clone())
            .help(hint)
            .w_full()
            .h(26.)
            .px(8.)
            .gap(5.)
            .center()
            .radius(6.)
            .fill(ui.accent.alpha(0.14))
            .on_press(|s: &mut AppState| s.open_update_settings())
            .child(symbol(&IMPORT, 13., ui.accent))
            .child(
                text(label)
                    .font(label_font(12., 600.))
                    .color(ui.accent)
                    .nowrap(),
            );
        footer = footer.child(btn);
    }

    if state.can_return_from_attention() {
        let label = tr!(ui, "notify.returnPrevious");
        let ret = button(ui, row())
            .key("top-attention-return")
            .role("button")
            .label(tr!(ui, "notify.returnPreviousHelp"))
            .on_hover_change(|s: &mut AppState, inside, _: &mut Tx| s.return_hovered = inside)
            .w_full()
            .h(30.)
            .pl(9.)
            .pr(10.)
            .gap(8.)
            .center_y()
            .radius(8.)
            .fill(ui.foreground.alpha(if ui.dark { 0.065 } else { 0.05 }))
            .hover(ui.foreground.alpha(if ui.dark { 0.11 } else { 0.085 }))
            .on_press(|s: &mut AppState| {
                s.return_from_attention();
            })
            .child(row().size(20., 20.).shrink_by(0.).center().child(symbol(
                &BACK,
                icon_size::INLINE,
                ui.body,
            )))
            .child(
                text(label)
                    .font(label_font(12.2, 580.))
                    .color(ui.body)
                    .nowrap(),
            );
        footer = footer.child(ret);
    }

    if state.machine_home.is_none() {
        let add_label = tr!(ui, "terminal.add");
        let add_help = tooltip::action_for(
            add_label,
            state,
            crate::shortcuts::ShortcutAction::AddTerminal,
        );
        let grouped = state.active_group().is_some();
        let composer_open = matches!(state.panel, Panel::SplitComposer);
        let split_label = if grouped {
            tr!(ui, "split.edit")
        } else {
            tr!(ui, "split.create")
        };
        let split_btn = button(ui, row())
            .key("split-composer-toggle")
            .role("button")
            .checked(composer_open)
            .label(split_label)
            .help(tooltip::action_detail(
                split_label,
                tr!(ui, "tooltip.splitDetail"),
            ))
            .size(32., 32.)
            .center()
            .radius(8.)
            .shrink_by(0.)
            .fill(if composer_open || grouped {
                ui.accent.alpha(if ui.dark { 0.16 } else { 0.12 })
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(ui.foreground.alpha(0.06))
            .on_press(|s: &mut AppState| s.toggle_split_composer())
            .child(symbol(
                &SPLIT,
                15.,
                if composer_open || grouped {
                    ui.accent
                } else {
                    ui.muted
                },
            ));

        footer = footer.child(
            row()
                .w_full()
                .gap(6.)
                .center_y()
                .child(
                    button(ui, row())
                        .key("add-terminal")
                        .role("button")
                        .label(add_label)
                        .help(add_help)
                        .h(32.)
                        .min_w(0.)
                        .grow(1.)
                        .pl(9.)
                        .pr(10.)
                        .gap(8.)
                        .center_y()
                        .radius(8.)
                        .hover(ui.foreground.alpha(0.06))
                        .on_press(|s: &mut AppState| s.add_terminal())
                        .child(
                            row()
                                .size(20., 20.)
                                .shrink_by(0.)
                                .center()
                                .child(symbol(&PLUS, 14., ui.body).shrink_by(0.)),
                        )
                        .child(
                            text(add_label)
                                .font(label_font(12.5, 560.))
                                .color(ui.body)
                                .min_w(0.)
                                .grow(1.)
                                .truncate_fade(),
                        ),
                )
                .child(split_btn),
        );
    }

    card.child(footer)
}

/// Resizable mid-seam divider between the left vertical tab card and the right terminal card.
/// Highlights bright red (`ui.danger`) when dragged past the hard min or max width bounds.
pub(super) fn vertical_tab_divider(ui: &Ui, state: &AppState) -> El {
    let dragging = state.vertical_tab_drag.is_some();
    let at_limit = dragging && state.vertical_tab_at_limit;
    let window_w = ui.panel.width;
    let chrome_leading = ui.panel.chrome.leading;
    let line = if at_limit {
        el().key("vertical-tab-divider-line")
            .w(2.5)
            .h_full()
            .radius(1.25)
            .fill(ui.danger)
            .box_shadow(rune::Shadow {
                blur: 8.0,
                color: ui.danger.alpha(0.55),
                ..Default::default()
            })
    } else if dragging {
        el().key("vertical-tab-divider-line")
            .w(2.)
            .h_full()
            .radius(1.)
            .fill(ui.accent)
    } else {
        el().key("vertical-tab-divider-line")
            .w(2.)
            .h(36.)
            .radius(1.)
            .fill(ui.foreground.alpha(0.0))
    };

    let mut track = row()
        .key("vertical-tab-divider")
        .role("separator")
        .w(DOCK_GAP)
        .h_full()
        .shrink_by(0.)
        .center()
        .radius(4.)
        .cursor(rune::Cursor::ResizeColumn)
        .preserve_focus_on_press(true)
        .help(tr!(ui, "split.resize"))
        .on_drag(move |s: &mut AppState, drag: &mut Drag, _: &mut Tx| {
            let [wx, _] = drag.window_point();
            let (min_w, max_w) = AppState::vertical_tab_bounds(window_w, chrome_leading);
            match drag.phase {
                Phase::Down => {
                    let start_w = s.config.vertical_tab_width.clamp(min_w, max_w);
                    s.vertical_tab_drag = Some((wx, start_w));
                    s.vertical_tab_at_limit = false;
                }
                Phase::Move => {
                    if let Some((start_x, start_w)) = s.vertical_tab_drag {
                        let raw_w = start_w + (wx - start_x);
                        s.config.vertical_tab_width = raw_w.clamp(min_w, max_w);
                        s.vertical_tab_at_limit = raw_w < min_w - 1.0 || raw_w > max_w + 1.0;
                    }
                }
                Phase::Up => {
                    let was_dragging = s.vertical_tab_drag.take().is_some();
                    s.vertical_tab_at_limit = false;
                    if was_dragging {
                        s.save();
                    }
                }
            }
        });
    if at_limit {
        track = track.fill(ui.danger.alpha(0.14));
    } else if dragging {
        track = track.fill(ui.accent.alpha(0.10));
    } else {
        track = track
            .hover(ui.accent.alpha(0.14))
            .press(ui.accent.alpha(0.22));
    }
    track.child(line)
}

pub(super) fn tab_bar(ui: &Ui, state: &AppState) -> El {
    let avail_w = chrome::available_width(ui);
    let mut bar = chrome::title_bar(ui, state, chrome::Bar::Work);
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
        .gap(5.)
        .center_y();
    let tab_max_w = (avail_w - 220.).clamp(96., 224.);
    if let Some(board_tab) = pinned_board_tab(ui, state) {
        strip = strip.child(board_tab).child(
            el().inert()
                .shrink_by(0.)
                .w(1.)
                .h(14.)
                .mx(2.)
                .fill(ui.border),
        );
    }
    if let Some(view) = state.current_view() {
        for id in view.units() {
            if let Some(item) = tab(ui, state, id, tab_max_w) {
                strip = strip.child(item);
            }
        }
    }
    bar = bar
        .child(strip)
        .children(state.machine_home.is_none().then(|| {
            let add_label = tr!(ui, "terminal.add");
            glyph_button_tip(
                ui,
                "add-terminal",
                add_label,
                tooltip::action_for(
                    add_label,
                    state,
                    crate::shortcuts::ShortcutAction::AddTerminal,
                ),
                &PLUS,
                |s, _| s.add_terminal(),
            )
        }))
        .children(state.machine_home.is_none().then(|| {
            let grouped = state.active_group().is_some();
            let composer_open = matches!(state.panel, Panel::SplitComposer);
            let label = if grouped {
                tr!(ui, "split.edit")
            } else {
                tr!(ui, "split.create")
            };
            button(ui, row())
                .key("split-composer-toggle")
                .role("button")
                .checked(composer_open)
                .label(label)
                .help(tooltip::action_detail(
                    label,
                    tr!(ui, "tooltip.splitDetail"),
                ))
                .size(28., 28.)
                .center()
                .radius(6.)
                .fill(if composer_open || grouped {
                    ui.accent.alpha(if ui.dark { 0.16 } else { 0.12 })
                } else {
                    rune::Color::TRANSPARENT
                })
                .on_press(|s: &mut AppState| s.toggle_split_composer())
                .child(symbol(
                    &SPLIT,
                    15.,
                    if composer_open || grouped {
                        ui.accent
                    } else {
                        ui.muted
                    },
                ))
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
    bar = bar.children(work_machine_status(ui, state, avail_w));
    if state.can_return_from_attention() {
        let label = tr!(ui, "notify.returnPrevious");
        bar = bar.child(
            button(ui, row())
                .key("top-attention-return")
                .role("button")
                .label(tr!(ui, "notify.returnPreviousHelp"))
                .on_hover_change(|s: &mut AppState, inside, _: &mut Tx| s.return_hovered = inside)
                .h(28.)
                .shrink_by(0.)
                .px(8.)
                .gap(4.)
                .center_y()
                .radius(7.)
                .fill(ui.raised)
                .border(1., ui.border)
                .on_press(|s: &mut AppState| {
                    s.return_from_attention();
                })
                .child(symbol(&BACK, icon_size::INLINE, ui.body))
                .children((avail_w > 480.).then(|| {
                    text(label)
                        .font(label_font(12., 600.))
                        .color(ui.body)
                        .nowrap()
                })),
        );
    }
    bar
}

pub(super) fn link_preview(ui: &Ui, state: &AppState, stage_height: f32) -> Option<El> {
    let preview = state.link_preview()?;
    let max_w = (state.main_width - 24.).clamp(96., 420.);
    let bottom = (stage_height - 34.).max(8.);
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
        assert!(SignalBadge::Done > SignalBadge::Bell);
        assert!(SignalBadge::Bell > SignalBadge::Working);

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
            let (bell_icon, bell_color, bell_label) = signal_visuals(&ui, SignalBadge::Bell);

            assert_eq!(blk_icon.name, CIRCLE_HELP.name);
            assert_eq!(err_icon.name, ALERT.name);
            assert_eq!(done_icon.name, CHECK_CIRCLE.name);
            assert_eq!(bell_icon.name, BELL.name);
            assert_eq!(bell_color, ui.accent);
            assert_ne!(bell_label, blk_label);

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
        use crate::core::notify::{NotifyEvent, SessionActivity, SessionSignalSnapshot};
        use crate::network_state::{
            CachedTerminalNet, TerminalNetCapability, TerminalNetDriver, TerminalNetHealth,
            TerminalNetRequested, TerminalNetworkInfo,
        };

        let mut cfg = crate::config::AppConfig::default();
        let mut machine = crate::config::Machine::ssh("gpu-box", "gpu-box.invalid");
        machine.share_network = true;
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
                },
            },
        );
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

        // Stale proxy still renders an explicit dedicated `tab-stale-proxy-2` badge on the tab.
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1280.0, 800.0),
            rune::Env {
                system_dark: true,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        assert!(
            rt.presented("tab-stale-proxy-2").is_some(),
            "stale proxy session must display explicit tab-stale-proxy badge"
        );
        assert!(
            rt.presented("tab-stale-proxy-1").is_none(),
            "non-stale session must not show tab-stale-proxy badge"
        );
    }
}
