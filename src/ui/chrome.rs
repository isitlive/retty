//! One location and one hit target for crossing the Work / Control boundary.
use super::*;
use crate::app::OverviewTab;
use crate::shortcuts::ShortcutAction;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Bar {
    Work,
    Control,
}

pub(super) fn available_width(ui: &Ui) -> f32 {
    let chrome = ui.panel.chrome;
    (ui.panel.width - chrome.leading - chrome.trailing).max(0.)
}

/// The mark belongs to the icon, so a new event cannot push the tab strip under
/// the pointer. The full explanation belongs to the surrounding hit target.
pub(super) fn marked_icon(
    ui: &Ui,
    icon: &'static rune::Icon,
    color: rune::Color,
    marker: Option<(&'static str, rune::Color)>,
) -> El {
    let size = icon_size::CONTROL;
    row()
        .size(size, size)
        .shrink_by(0.)
        .center()
        .child(symbol(icon, size, color))
        .children(marker.map(|(key, ink)| {
            el().key(key)
                .inert()
                .absolute(size - 5.5, -2.5)
                .size(8., 8.)
                .radius(4.)
                .fill(ink)
                .border(1.25, ui.bg)
        }))
}

pub(super) fn terminal_mark(ui: &Ui) -> Option<rune::Color> {
    let counts = ui.attention?;
    // Match the order of Next Attention and the Overview workspace glyph.
    if counts.blocked > 0 {
        Some(ui.warning)
    } else {
        (counts.error > 0).then_some(ui.danger)
    }
}

#[cfg(unix)]
pub(super) fn file_mark(ui: &Ui) -> Option<rune::Color> {
    let counts = ui.attention?;
    if counts.failed_files > 0 {
        Some(ui.danger)
    } else if counts.pending_files > 0 {
        Some(ui.warning)
    } else {
        (counts.unread_files > 0).then_some(ui.accent)
    }
}

#[cfg(unix)]
pub(super) fn file_badge(ui: &Ui) -> Option<(usize, rune::Color)> {
    let counts = ui.attention?;
    let total = counts.file_badge_count();
    (total > 0).then(|| (total, file_mark(ui).unwrap_or(ui.accent)))
}

#[cfg(unix)]
pub(super) fn board_badge(ui: &Ui) -> Option<(usize, rune::Color)> {
    let counts = ui.attention?;
    let total = counts.board_badge_count();
    let tone = if counts.board_unread > 0 {
        ui.accent
    } else {
        ui.warning
    };
    (total > 0).then_some((total, tone))
}

pub(super) fn badge_count_text(count: usize) -> String {
    if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

#[cfg(unix)]
fn work_board_badge(ui: &Ui) -> Option<El> {
    let (count, tone) = board_badge(ui)?;
    let title = tr!(ui, "board.tabTitle");
    let counts = ui.attention?;
    let mut lines = Vec::new();
    if counts.board_unread > 0 {
        lines.push(tr!(
            ui,
            "control.attnBoardUnread",
            count = counts.board_unread
        ));
    }
    if counts.board_unpicked > 0 {
        lines.push(tr!(
            ui,
            "control.attnBoardUnpicked",
            count = counts.board_unpicked
        ));
    }
    let summary = lines.join("\n");
    Some(
        button(ui, row())
            .key("work-board-badge")
            .role("button")
            .label(tooltip::lines([title, summary.as_str()]))
            .help(tooltip::lines([title, summary.as_str()]))
            .shrink_by(0.)
            .h(28.)
            .px(7.)
            .gap(4.)
            .center_y()
            .radius(7.)
            .fill(tone.alpha(if ui.dark { 0.14 } else { 0.10 }))
            .hover(tone.alpha(if ui.dark { 0.22 } else { 0.17 }))
            .on_press(|s: &mut AppState| s.open_board_notifications())
            .child(symbol(&MESSAGE_SQUARE, 14., tone).shrink_by(0.))
            .child(
                text(badge_count_text(count))
                    .font(label_font(11.5, 650.).mono())
                    .color(tone)
                    .nowrap(),
            ),
    )
}

#[cfg(unix)]
fn work_inbox_badge(ui: &Ui, state: &AppState) -> Option<El> {
    let (count, tone) = file_badge(ui)?;
    let title = tr!(ui, "control.tabInbox");
    let summary = attention_summary(ui, false, true);
    Some(
        button(ui, row())
            .key("work-inbox-badge")
            .role("button")
            .label(tooltip::lines([title, summary.as_str()]))
            .help(tooltip::lines([
                tooltip::action_for(title, state, ShortcutAction::OpenInbox),
                summary,
            ]))
            .shrink_by(0.)
            .h(28.)
            .px(7.)
            .gap(4.)
            .center_y()
            .radius(7.)
            .fill(tone.alpha(if ui.dark { 0.14 } else { 0.10 }))
            .hover(tone.alpha(if ui.dark { 0.22 } else { 0.17 }))
            .on_press(|s: &mut AppState| s.open_file_notifications())
            .child(symbol(&INBOX, 14., tone).shrink_by(0.))
            .child(
                text(badge_count_text(count))
                    .font(label_font(11.5, 650.).mono())
                    .color(tone)
                    .nowrap(),
            ),
    )
}

pub(super) fn attention_summary(ui: &Ui, terminals: bool, files: bool) -> String {
    let Some(counts) = ui.attention else {
        return String::new();
    };
    let mut lines = Vec::new();
    if terminals && counts.blocked > 0 {
        lines.push(tr!(ui, "control.attnBlocked", count = counts.blocked));
    }
    if terminals && counts.error > 0 {
        lines.push(tr!(ui, "control.attnError", count = counts.error));
    }
    if files && counts.unread_files > 0 {
        lines.push(tr!(
            ui,
            "control.attnUnreadFiles",
            count = counts.unread_files
        ));
    }
    if files && counts.pending_files > 0 {
        lines.push(tr!(ui, "control.attnFiles", count = counts.pending_files));
    }
    if files && counts.failed_files > 0 {
        lines.push(tr!(
            ui,
            "control.attnFilesFailed",
            count = counts.failed_files
        ));
    }
    lines.join("\n")
}

/// Esc unwinds the innermost editor or selection first. Only advertise it on
/// the direct return button when both paths land on the same surface.
fn escape_returns_to_context(state: &AppState) -> bool {
    if state.control_modal.is_some()
        || state.confirming_removal()
        || state.renaming.is_some()
        || state.tab_renaming.is_some()
    {
        return false;
    }
    match &state.panel {
        Panel::Overview {
            tab: OverviewTab::Graph,
            inspector,
            ..
        } => inspector.is_none() && !state.net_ui.forward_form_open,
        #[cfg(unix)]
        Panel::Overview {
            tab: OverviewTab::Inbox,
            ..
        } => {
            let files = &state.inbox;
            files.actions.is_none()
                && files.send_draft.is_none()
                && !files.fetch_open
                && files.selected.is_empty()
                && !files.search_open
                && files.machine_filter.is_none()
        }
        Panel::Settings(form) => {
            form.recording_shortcut.is_none()
                && !(form.tab == crate::manage::SettingsTab::Servers
                    && (form.servers.topology
                        || form.servers.choosing
                        || !form.servers.query.text.is_empty()))
        }
        _ => false,
    }
}

fn context_button(ui: &Ui, state: &AppState, bar: Bar) -> El {
    let width = available_width(ui);
    let work = bar == Bar::Work;
    let show_escape = !work && escape_returns_to_context(state);
    let machine = state
        .config
        .machine(state.current_machine_id())
        .map(|m| m.display_name(ui.messages))
        .unwrap_or_else(|| tr!(ui, "machine.local"));
    let page = state.config.active_page().display_name(ui.messages);
    let back_to = match &state.panel {
        Panel::Settings(form) if !work => form.return_tab(),
        _ => None,
    };
    let (context, prefix) = match back_to {
        Some(OverviewTab::Graph) => (tr!(ui, "control.tabGraph").to_owned(), None),
        #[cfg(unix)]
        Some(OverviewTab::Inbox) => (tr!(ui, "control.tabInbox").to_owned(), None),
        None if state.machine_home.is_some() => (machine.to_owned(), None),
        None if width >= 720. => (format!("{machine} · {page}"), Some(machine.len())),
        None => (page.to_owned(), None),
    };
    let (key, title, icon, ink) = if work {
        ("quick-switch", tr!(ui, "control.tabGraph"), &GRID, ui.muted)
    } else {
        let key = if state.control_modal.is_some() {
            "control-close-panel-bg"
        } else {
            "close-panel"
        };
        let title = match back_to {
            Some(OverviewTab::Graph) => tr!(ui, "control.backToGraph"),
            #[cfg(unix)]
            Some(OverviewTab::Inbox) => tr!(ui, "control.backToFiles"),
            None if state.machine_home.is_some() => tr!(ui, "control.backToMachine"),
            None => tr!(ui, "form.close"),
        };
        (key, title, &BACK, ui.accent)
    };
    let mut label = format!("{title} · {context}");
    let (help, marker) = if work {
        let summary = attention_summary(ui, true, false);
        let mut lines = vec![tooltip::action_for(
            title,
            state,
            ShortcutAction::QuickSwitch,
        )];
        if !summary.is_empty() {
            label = tooltip::lines([label, summary.clone()]);
            lines.push(summary);
        }
        if terminal_mark(ui).is_some() {
            lines.push(tooltip::action_for(
                tr!(ui, "control.nextAttention"),
                state,
                ShortcutAction::NextAttention,
            ));
        }
        let marker = terminal_mark(ui).map(|tone| ("control-attention-dot", tone));
        (tooltip::lines(lines), marker)
    } else {
        if back_to.is_none()
            && let Some(name) = state.focused_id().and_then(|sid| ui.titles.get(&sid))
        {
            label.push_str(&format!(" · {name}"));
        }
        let help = if show_escape {
            tooltip::action_shortcut(title, "Esc")
        } else if back_to.is_none() {
            tooltip::action_for(title, state, ShortcutAction::QuickSwitch)
        } else {
            tooltip::action(title)
        };
        (help, None)
    };

    let mut action = button(ui, row())
        .key(key)
        .role("button")
        .label(label)
        .help(help)
        .h(30.)
        .px(8.)
        .gap(6.)
        .shrink_by(0.)
        .center_y()
        .radius(7.)
        .hover(ui.foreground.alpha(0.055))
        .on_press(move |s: &mut AppState| {
            if work {
                s.open_switcher();
            } else if matches!(s.panel, Panel::Settings(_)) {
                s.save_settings();
            } else {
                s.close_panel();
            }
        })
        .child(marked_icon(ui, icon, ink, marker));
    if width >= 384. {
        let mut name = text(context)
            .key(if work {
                "work-context-label"
            } else {
                "control-return-label"
            })
            .font(label_font(12.5, 590.))
            .color(ui.foreground)
            .max_w(if width >= 840. {
                172.
            } else if width >= 500. {
                104.
            } else {
                72.
            })
            .min_w(0.)
            .shrink()
            .truncate_middle();
        if let Some(end) = prefix {
            name = name.spans([
                rune::Span::new(0, end).color(ui.muted),
                rune::Span::new(end, end + " · ".len()).color(ui.faint),
            ]);
        }
        action = action.child(name);
    }
    if !work && width >= 700. {
        action = action.child(
            row()
                .key("control-return-esc")
                // Keeping its width prevents all peer tabs from shifting when
                // opening or closing an inspector.
                .opacity(if show_escape { 1. } else { 0. })
                .inert()
                .h(18.)
                .px(5.)
                .center()
                .shrink_by(0.)
                .radius(4.)
                .fill(ui.foreground.alpha(0.075))
                .child(
                    text("Esc")
                        .font(label_font(12., 550.).mono())
                        .color(ui.body)
                        .nowrap(),
                ),
        );
    }
    action
}

pub(super) fn vertical_context_controls(ui: &Ui, state: &AppState, avail_w: f32) -> El {
    let machine_entry = state.config.machine(state.current_machine_id());
    let is_local = machine_entry.is_none_or(|m| m.is_local());
    let machine = machine_entry
        .map(|m| m.display_name(ui.messages))
        .unwrap_or_else(|| tr!(ui, "machine.local"));
    let page = state.config.active_page().display_name(ui.messages);
    let context = if state.machine_home.is_some() {
        machine.to_owned()
    } else {
        page.to_owned()
    };
    let title = tr!(ui, "control.tabGraph");
    let summary = attention_summary(ui, true, false);
    let mut label = format!("{title} · {machine} · {page}");
    let mut lines = vec![
        tooltip::action_for(title, state, ShortcutAction::QuickSwitch),
        format!("{machine} · {page}"),
    ];
    if !summary.is_empty() {
        label = tooltip::lines([label, summary.clone()]);
        lines.push(summary);
    }
    if terminal_mark(ui).is_some() {
        lines.push(tooltip::action_for(
            tr!(ui, "control.nextAttention"),
            state,
            ShortcutAction::NextAttention,
        ));
    }
    let marker = terminal_mark(ui).map(|tone| ("control-attention-dot", tone));
    #[cfg(unix)]
    let files = work_inbox_badge(ui, state);
    #[cfg(not(unix))]
    let files: Option<El> = None;
    #[cfg(unix)]
    let board = work_board_badge(ui);
    #[cfg(not(unix))]
    let board: Option<El> = None;
    // Allow for the widest count (99+) before adding the secondary machine name.
    let avail_w =
        avail_w - if files.is_some() { 60. } else { 0. } - if board.is_some() { 60. } else { 0. };
    let show_machine_tag =
        !is_local && state.machine_home.is_none() && machine != page && avail_w >= 200.;
    let mut btn = button(ui, row())
        .key("quick-switch")
        .role("button")
        .label(label)
        .help(tooltip::lines(lines))
        .min_w(0.)
        .grow(1.)
        .h(36.)
        .pl(9.)
        .pr(10.)
        .gap(8.)
        .center_y()
        .radius(8.)
        .fill(ui.foreground.alpha(if ui.dark { 0.04 } else { 0.035 }))
        .border(1., ui.foreground.alpha(if ui.dark { 0.075 } else { 0.085 }))
        .hover(ui.foreground.alpha(if ui.dark { 0.08 } else { 0.065 }))
        .on_press(|s: &mut AppState| s.open_switcher())
        .child(
            row()
                .size(20., 20.)
                .shrink_by(0.)
                .center()
                .child(marked_icon(ui, &GRID, ui.muted, marker)),
        )
        .child(
            text(context)
                .key("work-context-label")
                .font(label_font(13.5, 630.))
                .color(ui.foreground)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );
    if show_machine_tag {
        btn = btn.child(
            text(machine)
                .font(label_font(11.5, 500.))
                .color(ui.faint)
                .max_w(72.)
                .shrink()
                .truncate_fade(),
        );
    }
    row()
        .grow(1.)
        .min_w(0.)
        .center_y()
        .gap(5.)
        .child(btn)
        .children(board)
        .children(files)
}

pub(super) fn title_bar(ui: &Ui, state: &AppState, bar: Bar) -> El {
    let chrome = ui.panel.chrome;
    let title = row()
        .key(if bar == Bar::Work {
            "terminal-tabs"
        } else {
            "panel-heading"
        })
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .mount_whole()
        .shrink_by(0.)
        .window_drag()
        .preserve_focus_on_press(true)
        .pl(14. + chrome.leading)
        .pr(10. + chrome.trailing)
        .center_y()
        .gap(5.)
        .fill(ui.bg)
        .child(context_button(ui, state, bar));
    #[cfg(unix)]
    let title = if bar == Bar::Work {
        title
            .children(work_board_badge(ui))
            .children(work_inbox_badge(ui, state))
    } else {
        title
    };
    title.child(
        el().inert()
            .shrink_by(0.)
            .w(1.)
            .h(14.)
            .mx(2.)
            .fill(ui.border),
    )
}
