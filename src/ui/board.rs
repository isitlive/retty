//! Unified Workspace Blackboard view inside Control Mode.
//!
//! Pure UI projection: reads `AppState::board_ui` and dispatches all daemon operations
//! through `AppState` methods in `src/board.rs` (zero direct I/O or daemon Client calls).
//!
//! Visually unified with Retty's native Control Mode pages (`Files` / `Settings`):
//! - Wide viewports (`>= 760px`): Retty's Finder-style left navigation rail (`All posts`,
//!   `For me`, `Pinned task`, `Members`, `Agent setup`, `Manage board`) paired with a calm,
//!   centered (`max_width = 780px`) single-column chat timeline and vertically resizable composer.
//! - Narrow viewports (`< 760px`): collapses the left rail into a compact top tab strip.
//! - Strictly single-modality (text + references only; no image insertion or rendering) with
//!   explicit two-mode Markdown editing (`Edit` | `Preview`) for both composer and pinned task.

use super::*;

#[cfg(unix)]
use std::collections::{HashMap, HashSet};

#[cfg(unix)]
use retty_daemon::{BoardControlAction, BoardLifecycle, BoardMessageView, BoardSnapshot};

#[cfg(unix)]
use crate::board::{BOARD_PAGE_SIZE, BoardSection};
#[cfg(unix)]
use retty_daemon::{BoardActivity, BoardMemberStatus};

#[cfg(unix)]
const NAV_RAIL_MIN_WIDTH: f32 = 760.;
#[cfg(unix)]
const NAV_RAIL_WIDTH: f32 = 188.;
#[cfg(unix)]
const CHAT_MAX_WIDTH: f32 = 780.;

#[cfg(unix)]
struct RosterEntry {
    handle: String,
    session_id: Option<String>,
    online: bool,
    waiting: bool,
    cwd: Option<String>,
    scope: Option<String>,
    branch: Option<String>,
    status: Option<BoardMemberStatus>,
    recent: Option<String>,
}

#[cfg(unix)]
fn short_member_cwd(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_owned();
    }
    let home = crate::config::home_dir();
    if let Ok(rel) = std::path::Path::new(trimmed).strip_prefix(&home) {
        let rel_str = rel.to_string_lossy();
        if rel_str.is_empty() {
            return "~".to_owned();
        }
        return format!("~/{rel_str}");
    }
    for prefix in ["/home/", "/Users/"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return match rest.split_once('/') {
                Some((user, tail)) if !user.is_empty() && !tail.is_empty() => format!("~/{tail}"),
                Some((user, _)) if !user.is_empty() => "~".to_owned(),
                None if !rest.is_empty() => "~".to_owned(),
                _ => trimmed.to_owned(),
            };
        }
    }
    let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 2 {
        trimmed.to_owned()
    } else {
        format!("…/{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    }
}

#[cfg(unix)]
fn collect_board_roster(state: &AppState, snap: &BoardSnapshot) -> Vec<RosterEntry> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for member in &snap.members {
        if member.handle == "*" || !seen.insert(member.handle.to_ascii_lowercase()) {
            continue;
        }
        // Never assign someone else's work to a newly reused handle. A recent
        // message is a labeled fallback, never an inferred task or activity.
        let recent = member.session_id.as_deref().and_then(|id| {
            snap.messages
                .iter()
                .rev()
                .find(|m| !m.is_system_event() && m.session_id.as_deref() == Some(id))
                .map(|m| format!("#{} {}", m.seq, m.summary))
        });
        out.push(RosterEntry {
            handle: member.handle.clone(),
            session_id: member.session_id.clone(),
            online: member.online,
            waiting: member.waiting,
            cwd: member.cwd.clone(),
            scope: member.scope.clone(),
            branch: member.branch.clone(),
            status: member.status.clone(),
            recent,
        });
    }
    for handle in state.workspace_terminal_handles(&state.board_ui.page_id, &snap.members) {
        if seen.insert(handle.to_ascii_lowercase()) {
            out.push(RosterEntry {
                handle,
                session_id: None,
                online: false,
                waiting: false,
                cwd: None,
                scope: None,
                branch: None,
                status: None,
                recent: None,
            });
        }
    }
    // Listener reconnects should not shuffle targets under the pointer.
    out.sort_by(|a, b| a.handle.cmp(&b.handle));
    out
}

#[cfg(unix)]
fn composer_targets_handle(composer_to: &str, target: &str) -> bool {
    composer_to
        .split(',')
        .any(|name| retty_daemon::normalize_handle_token(name).is_ok_and(|name| name == target))
}

#[cfg(unix)]
fn standby_prompt_text(ui: &Ui) -> String {
    tr!(
        ui,
        "board.setupPrompt",
        command = r#""${RETTY_CLI:-retty}" skill"#
    )
}

#[cfg(unix)]
fn hint(ui: &Ui, label: &str) -> El {
    text(label.to_owned())
        .font(label_font(12.5, 480.))
        .color(ui.muted)
        .w_full()
        .wrap_anywhere()
}

#[cfg(unix)]
fn lifecycle_badge(ui: &Ui, lifecycle: BoardLifecycle) -> El {
    let (label, color) = match lifecycle {
        BoardLifecycle::Active => (tr!(ui, "board.statusActive"), ui.online),
        BoardLifecycle::Paused => (tr!(ui, "board.statusPaused"), ui.warning),
        BoardLifecycle::Done => (tr!(ui, "board.statusDone"), ui.muted),
    };
    row()
        .key("board-lifecycle-badge")
        .h(24.)
        .px(8.)
        .gap(5.)
        .center_y()
        .radius(6.)
        .fill(ui.foreground.alpha(0.04))
        .shrink_by(0.)
        .child(dot(color).shrink_by(0.))
        .child(
            text(label)
                .font(label_font(12., 560.))
                .color(ui.body)
                .nowrap(),
        )
}

#[cfg(unix)]
fn small_action_button(
    ui: &Ui,
    key: impl Into<String>,
    label: &str,
    icon: &'static rune::Icon,
    danger: bool,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    button(ui, row())
        .key(key.into())
        .role("button")
        .label(label)
        .h(26.)
        .px(8.)
        .gap(5.)
        .center_y()
        .radius(6.)
        .shrink_by(0.)
        .fill(rune::Color::TRANSPARENT)
        .hover(if danger {
            ui.danger.alpha(0.14)
        } else {
            ui.foreground.alpha(0.08)
        })
        .on_press(on_press)
        .child(
            symbol(
                icon,
                12.5,
                if danger {
                    ui.danger.alpha(0.75)
                } else {
                    ui.muted
                },
            )
            .shrink_by(0.),
        )
        .child(
            text(label.to_owned())
                .font(label_font(12., 530.))
                .color(if danger {
                    ui.danger.alpha(0.85)
                } else {
                    ui.body
                })
                .nowrap(),
        )
}

/// Crisp monochrome primary action (e.g. manual "Mark read") matching Retty's calm slate palette.
#[cfg(unix)]
fn primary_ack_button(
    ui: &Ui,
    key: impl Into<String>,
    label: &str,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    button(ui, row())
        .key(key.into())
        .role("button")
        .label(label)
        .h(27.)
        .px(10.)
        .gap(5.)
        .center_y()
        .radius(6.)
        .shrink_by(0.)
        .fill(ui.foreground)
        .hover(ui.foreground.alpha(0.88))
        .on_press(on_press)
        .child(symbol(&CHECK_CHECK, 13., ui.bg).shrink_by(0.))
        .child(
            text(label.to_owned())
                .font(label_font(12., 640.))
                .color(ui.bg)
                .nowrap(),
        )
}

/// Clean two-mode segmented switch (`Edit` | `Preview`) for raw Markdown editing.
#[cfg(unix)]
fn markdown_mode_switch(
    ui: &Ui,
    preview: bool,
    edit_key: &'static str,
    preview_key: &'static str,
    on_select: fn(&mut AppState, bool),
) -> El {
    let tab = |key: &'static str, label: &'static str, target_preview: bool| {
        let active = preview == target_preview;
        button(ui, row())
            .key(key)
            .role("tab")
            .checked(active)
            .label(label)
            .h(24.)
            .px(9.)
            .center()
            .radius(5.)
            .shrink_by(0.)
            .fill(if active {
                ui.raised
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(ui.foreground.alpha(0.06))
            .on_press(move |s: &mut AppState| on_select(s, target_preview))
            .child(
                text(label)
                    .font(label_font(12., if active { 620. } else { 500. }))
                    .color(if active { ui.foreground } else { ui.muted })
                    .nowrap(),
            )
    };
    row()
        .h(26.)
        .px(2.)
        .gap(2.)
        .center_y()
        .radius(7.)
        .fill(ui.panel_bg)
        .border(1., ui.hairline)
        .shrink_by(0.)
        .child(tab(edit_key, tr!(ui, "board.editorEdit"), false))
        .child(tab(preview_key, tr!(ui, "board.editorPreview"), true))
}

#[cfg(unix)]
pub(crate) fn board_composer_bounds(container_height: f32) -> (f32, f32) {
    if container_height < 340. {
        let max_h = (container_height - 190.).clamp(40., 60.);
        return (36., max_h);
    }
    let min_h: f32 = 72.;
    let max_h: f32 = (container_height - 220.).clamp(min_h, 560.);
    (min_h, max_h)
}

#[cfg(unix)]
fn centered_margin(main_width: f32) -> f32 {
    let min_pad = if main_width < 560. { 14. } else { 24. };
    ((main_width - CHAT_MAX_WIDTH) * 0.5).max(min_pad)
}

#[cfg(unix)]
fn roster_card(ui: &Ui, state: &AppState, roster: &[RosterEntry]) -> El {
    let mut list = col().key("board-roster").w_full().gap(8.);
    if roster.is_empty() {
        let prompt = standby_prompt_text(ui);
        return list
            .child(hint(ui, tr!(ui, "board.noMembers")))
            .child(hint(ui, tr!(ui, "board.setupHelp")))
            .child(
                text_button(
                    ui,
                    "board-copy-standby",
                    tr!(ui, "board.copyStandby"),
                    true,
                    move |s, tx| {
                        tx.copy(prompt.clone());
                        s.acknowledge(tr!("board.copiedStandby"));
                    },
                )
                .h(30.)
                .px(12.),
            );
    }
    for member in roster {
        let handle = member.handle.clone();
        let filter = handle.clone();
        let targeted = composer_targets_handle(&state.board_ui.composer_to.text, &handle);
        let (activity, tone) = match member.status.as_ref().map(|s| s.state) {
            Some(BoardActivity::Working) => (tr!(ui, "board.workWorking"), ui.foreground),
            Some(BoardActivity::Review) => (tr!(ui, "board.workReview"), ui.foreground),
            Some(BoardActivity::Blocked) => (tr!(ui, "board.workBlocked"), ui.warning),
            Some(BoardActivity::Done) => (tr!(ui, "board.workDone"), ui.online),
            Some(BoardActivity::Idle) => (tr!(ui, "board.workIdle"), ui.muted),
            None => (tr!(ui, "board.noReport"), ui.muted),
        };
        let agent = member.status.as_ref().map_or("", |s| s.agent.as_str());
        let task = match (&member.status, &member.recent) {
            (Some(report), _) => report.task.clone(),
            (None, Some(recent)) => tr!(ui, "board.recent", message = recent),
            _ => tr!(ui, "board.noTask").to_owned(),
        };
        let presence = if member.waiting {
            tr!(ui, "board.rosterWaiting")
        } else if member.online {
            tr!(ui, "board.online")
        } else {
            tr!(ui, "board.unverified")
        };
        let title = if agent.is_empty() {
            format!("@{handle}")
        } else {
            format!("@{handle} · {agent}")
        };
        let allow_send = state
            .board_ui
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.lifecycle != BoardLifecycle::Done);
        let action = tr!(ui, "board.addressMember", name = &handle);
        let history = tr!(ui, "board.byMember", name = &handle);

        let mut header_row = row()
            .w_full()
            .center_y()
            .gap(8.)
            .child(
                text(title.clone())
                    .key(format!("board-agent-{handle}"))
                    .font(label_font(13.5, 620.))
                    .color(ui.foreground)
                    .min_w(0.)
                    .shrink()
                    .truncate_fade()
                    .help(title.clone()),
            )
            .child(dot(if member.online { ui.online } else { ui.muted }).shrink_by(0.))
            .child(
                text(activity)
                    .key(format!("board-activity-{handle}"))
                    .font(label_font(12., 540.))
                    .color(tone)
                    .nowrap(),
            );
        if member.waiting {
            header_row = header_row.child(
                text(presence)
                    .key(format!("board-listening-{handle}"))
                    .font(label_font(11.8, 480.))
                    .color(ui.online)
                    .nowrap(),
            );
        }
        header_row = header_row.child(el().grow(1.));
        if member.online {
            let focus_sid = member.session_id.clone();
            let focus_handle = handle.clone();
            let focus_help = tr!(ui, "board.focusTerminalHelp", name = &handle);
            header_row = header_row.child(
                small_action_button(
                    ui,
                    format!("board-focus-member-{handle}"),
                    tr!(ui, "board.focusTerminal"),
                    &PROMPT,
                    false,
                    move |s, _| {
                        s.board_focus_member_terminal(focus_sid.as_deref(), &focus_handle);
                    },
                )
                .help(focus_help.clone())
                .label(focus_help),
            );
        }
        header_row = header_row.child(
            small_action_button(
                ui,
                format!("board-filter-{handle}"),
                tr!(ui, "board.related"),
                &FIND,
                false,
                move |s, _| s.board_filter_member(&filter),
            )
            .help(history),
        );
        if allow_send {
            header_row = header_row.child(
                small_action_button(
                    ui,
                    format!("board-roster-member-{handle}"),
                    tr!(ui, "board.address"),
                    &AT_SIGN,
                    false,
                    move |s, tx| {
                        s.board_select_section(BoardSection::Discussion);
                        s.board_set_recipient(&handle);
                        tx.focus("board-composer-body", false);
                    },
                )
                .help(action.clone())
                .label(action),
            );
        }

        let context_pills = {
            let mut pills = row().w_full().flex_wrap().center_y().gap(6.);
            let mut has_any = false;
            if let Some(scope) = member
                .scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                has_any = true;
                pills = pills.child(
                    row()
                        .key(format!("board-scope-{}", member.handle))
                        .h(20.)
                        .px(6.)
                        .center_y()
                        .radius(5.)
                        .fill(ui.accent.alpha(if ui.dark { 0.14 } else { 0.10 }))
                        .border(1., ui.accent.alpha(if ui.dark { 0.28 } else { 0.22 }))
                        .help(scope.to_owned())
                        .child(
                            text(scope.to_owned())
                                .font(label_font(11.2, 540.).mono())
                                .color(ui.foreground)
                                .max_w(240.)
                                .truncate_middle(),
                        ),
                );
            }
            if let Some(branch) = member
                .branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                has_any = true;
                pills = pills.child(
                    row()
                        .key(format!("board-branch-{}", member.handle))
                        .h(20.)
                        .px(6.)
                        .gap(4.)
                        .center_y()
                        .radius(5.)
                        .fill(ui.foreground.alpha(0.055))
                        .border(1., ui.hairline)
                        .help(branch.to_owned())
                        .child(symbol(&CHANNELS, 11., ui.muted).shrink_by(0.))
                        .child(
                            text(branch.to_owned())
                                .font(label_font(11.2, 520.).mono())
                                .color(ui.body)
                                .max_w(160.)
                                .truncate_fade(),
                        ),
                );
            }
            if let Some(cwd) = member
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                has_any = true;
                let short = short_member_cwd(cwd);
                pills = pills.child(
                    row()
                        .key(format!("board-cwd-{}", member.handle))
                        .h(20.)
                        .px(6.)
                        .gap(4.)
                        .center_y()
                        .radius(5.)
                        .fill(ui.foreground.alpha(0.04))
                        .border(1., ui.hairline)
                        .help(cwd.to_owned())
                        .child(symbol(&FOLDER_OPEN, 11., ui.muted).shrink_by(0.))
                        .child(
                            text(short)
                                .font(label_font(11.2, 500.).mono())
                                .color(ui.muted)
                                .max_w(220.)
                                .truncate_middle(),
                        ),
                );
            }
            has_any.then_some(pills)
        };

        let mut member_body = col().min_w(0.).grow(1.).gap(4.).child(header_row).child(
            text(task.clone())
                .key(format!("board-task-{}", member.handle))
                .font(label_font(13., 460.))
                .color(if member.status.is_some() {
                    ui.body
                } else {
                    ui.muted
                })
                .w_full()
                .wrap_anywhere(),
        );
        if let Some(pills) = context_pills {
            member_body = member_body.child(pills);
        }

        list = list.child(
            row()
                .key(format!("board-roster-card-{}", member.handle))
                .w_full()
                .gap(12.)
                .px(12.)
                .py(11.)
                .radius(8.)
                .fill(if targeted { ui.raised } else { ui.field_bg })
                .border(1., if targeted { ui.border } else { ui.hairline })
                .label(format!("{title} · {presence} · {activity} · {task}"))
                .child(super::avatar::pixel_avatar(ui, &member.handle, 30., 8.))
                .child(member_body),
        );
    }
    list.child(hint(ui, tr!(ui, "board.reportHint"))).child(
        text("retty board status --agent NAME --task TASK")
            .font(label_font(12., 500.).mono())
            .color(ui.muted)
            .w_full()
            .wrap_anywhere(),
    )
}

#[cfg(unix)]
fn task_detail(ui: &Ui, state: &AppState, snap: &BoardSnapshot, read_only: bool) -> El {
    let Some(task) = &snap.task else {
        return col()
            .key("board-task-empty")
            .w_full()
            .gap(10.)
            .child(hint(ui, tr!(ui, "board.taskRemoved")))
            .children((!read_only).then(|| {
                small_action_button(
                    ui,
                    "board-new-task",
                    tr!(ui, "board.newTask"),
                    &PLUS,
                    false,
                    |s, tx| s.board_open_task(tx),
                )
            }));
    };
    let mut header = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(
            symbol(
                if task.locked { &SHIELD_CHECK } else { &PIN },
                15.,
                ui.foreground,
            )
            .shrink_by(0.),
        )
        .child(
            text(tr!(ui, "board.task"))
                .font(label_font(15., 640.))
                .color(ui.foreground)
                .nowrap(),
        )
        .child(
            text(format!("r{} · @{}", task.rev, task.updated_by))
                .font(label_font(12., 480.).mono())
                .color(ui.muted)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );
    if !read_only {
        let rev = task.rev;
        if !task.locked {
            header = header.child(
                glyph_button(
                    ui,
                    "board-task-remove",
                    tr!(ui, "board.removeTask"),
                    &TRASH,
                    move |s, _| s.board_ui.remove_task_rev = Some(rev),
                )
                .disabled(state.board_ui.busy),
            );
        }
        header = header.child(
            text_button(
                ui,
                "board-task-edit",
                tr!(ui, "board.editTask"),
                true,
                |s, tx| {
                    s.board_edit_task();
                    tx.focus("board-task-body", false);
                },
            )
            .h(28.)
            .px(12.)
            .disabled(state.board_ui.busy),
        );
    }
    let mut card = col()
        .key("board-task-card")
        .w_full()
        .gap(12.)
        .px(16.)
        .py(15.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .radius(10.)
        .child(header);
    if !read_only && state.board_ui.remove_task_rev == Some(task.rev) {
        card = card
            .child(hint(ui, tr!(ui, "board.confirmRemoveTask")))
            .child(
                row()
                    .w_full()
                    .gap(6.)
                    .child(el().grow(1.))
                    .child(text_button(
                        ui,
                        "board-task-keep",
                        tr!(ui, "form.cancel"),
                        false,
                        |s, _| s.board_ui.remove_task_rev = None,
                    ))
                    .child(small_action_button(
                        ui,
                        "board-task-confirm-remove",
                        tr!(ui, "board.removeTask"),
                        &TRASH,
                        true,
                        |s, _| s.board_remove_task(),
                    )),
            );
    }
    card.child(super::markdown::render_markdown(
        ui,
        "board-task",
        &task.body,
    ))
}

#[cfg(unix)]
fn board_text_area(ui: &Ui, key: &'static str, height: f32, dragging: bool, field: El) -> El {
    let mut area = col()
        .key(key)
        .h(height)
        .min_w(0.)
        .shrink_by(0.)
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .hover_border(ui.faint)
        .scroll(rune::ScrollSpec::default())
        .child(
            field
                .w_full()
                .min_h((height - 2.).max(24.))
                .shrink_by(0.)
                .px(13.)
                .py(10.)
                .color(ui.foreground)
                .wrap_anywhere()
                .reveal_caret_on_focus(true)
                .return_inserts_newline(true),
        );
    if dragging {
        area = area.motion(Spring::NONE);
    }
    area
}

#[cfg(unix)]
fn board_inline_text_area(
    ui: &Ui,
    key: &'static str,
    height: f32,
    dragging: bool,
    field: El,
) -> El {
    let mut area = col()
        .key(key)
        .h(height)
        .w_full()
        .min_w(0.)
        .shrink_by(0.)
        .scroll(rune::ScrollSpec::default())
        .child(
            field
                .w_full()
                .min_h((height - 2.).max(24.))
                .shrink_by(0.)
                .px(14.)
                .py(6.)
                .color(ui.foreground)
                .wrap_anywhere()
                .reveal_caret_on_focus(true)
                .return_inserts_newline(true),
        );
    if dragging {
        area = area.motion(Spring::NONE);
    }
    area
}

#[cfg(unix)]
fn markdown_preview_box(ui: &Ui, key: &'static str, height: f32, source: &str) -> El {
    let trimmed = source.trim();
    let content = if trimmed.is_empty() {
        hint(ui, tr!(ui, "board.editorPreviewEmpty"))
    } else {
        super::markdown::render_markdown(ui, key, trimmed)
    };
    col()
        .key(key)
        .h(height)
        .w_full()
        .min_w(0.)
        .shrink_by(0.)
        .px(13.)
        .py(10.)
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .scroll(rune::ScrollSpec::default())
        .child(content)
}

#[cfg(unix)]
fn board_inline_preview_box(ui: &Ui, key: &'static str, height: f32, source: &str) -> El {
    let trimmed = source.trim();
    let content = if trimmed.is_empty() {
        hint(ui, tr!(ui, "board.editorPreviewEmpty"))
    } else {
        super::markdown::render_markdown(ui, key, trimmed)
    };
    col()
        .key(key)
        .h(height)
        .w_full()
        .min_w(0.)
        .shrink_by(0.)
        .px(14.)
        .py(6.)
        .scroll(rune::ScrollSpec::default())
        .child(content)
}

#[cfg(unix)]
fn task_editor(
    ui: &Ui,
    state: &AppState,
    draft: &crate::board::BoardTaskDraft,
    snap: &BoardSnapshot,
    roster: &[RosterEntry],
    pad_x: f32,
    container_height: f32,
) -> (El, El) {
    let compact = container_height < 360.;
    let preview = state.board_ui.task_preview;
    let dispatch = !draft.to.text.trim().is_empty();
    let stale = draft.epoch != snap.epoch
        || snap.task.as_ref().map_or(0, |task| task.rev) != draft.expect_rev;
    let locked_edit = snap
        .task
        .as_ref()
        .is_some_and(|t| t.locked && draft.locked && t.body != draft.body.text.trim());
    let editor_h = if compact {
        76.
    } else {
        (container_height - 310.).clamp(150., 420.)
    };

    let body_el = if preview {
        markdown_preview_box(ui, "board-task-preview-pane", editor_h, &draft.body.text)
    } else {
        board_text_area(
            ui,
            "board-task-body-scroll",
            editor_h,
            false,
            text_input(&draft.body, label_font(13.8, 460.).mono())
                .key("board-task-body")
                .label(tr!(ui, "board.taskBody"))
                .placeholder(tr!(ui, "board.taskPrompt"), ui.muted)
                .on_edit(|s: &mut AppState| s.board_task_body_field()),
        )
        .w_full()
    };

    let mut editor = col()
        .key("board-task-editor")
        .w_full()
        .gap(if compact { 6. } else { 10. })
        .child(
            row()
                .key("board-task-heading")
                .w_full()
                .center_y()
                .gap(8.)
                .child(symbol(&PIN, 14.5, ui.foreground).shrink_by(0.))
                .child(
                    text(tr!(ui, "board.task"))
                        .font(label_font(14.5, 640.))
                        .color(ui.foreground)
                        .grow(1.),
                )
                .child(markdown_mode_switch(
                    ui,
                    preview,
                    "board-task-mode-edit",
                    "board-task-mode-preview",
                    AppState::board_toggle_task_preview,
                ))
                .child(
                    button(ui, row())
                        .key("board-task-lock")
                        .role("checkbox")
                        .checked(draft.locked)
                        .label(tr!(ui, "board.taskLock"))
                        .h(28.)
                        .px(9.)
                        .gap(5.)
                        .center_y()
                        .radius(6.)
                        .fill(if draft.locked {
                            ui.raised
                        } else {
                            ui.foreground.alpha(0.04)
                        })
                        .border(1., if draft.locked { ui.border } else { ui.hairline })
                        .on_press(|s: &mut AppState| {
                            if let Some(d) = s.board_ui.task_draft.as_mut() {
                                d.locked = !d.locked;
                            }
                        })
                        .child(symbol(
                            &SHIELD_CHECK,
                            13.,
                            if draft.locked {
                                ui.foreground
                            } else {
                                ui.muted
                            },
                        ))
                        .child(
                            text(tr!(ui, "board.taskLock"))
                                .font(label_font(12., 560.))
                                .color(if draft.locked {
                                    ui.foreground
                                } else {
                                    ui.muted
                                })
                                .nowrap(),
                        ),
                ),
        )
        .child(body_el)
        .child(
            row()
                .key("board-task-target-row")
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text(tr!(ui, "board.taskTo"))
                        .font(label_font(12.5, 600.))
                        .color(ui.foreground)
                        .nowrap(),
                )
                .child(
                    text_input(&draft.to, label_font(13., 500.))
                        .key("board-task-to")
                        .label(tr!(ui, "board.taskTo"))
                        .placeholder(tr!(ui, "board.taskToHint"), ui.muted)
                        .single_line()
                        .min_w(0.)
                        .grow(1.)
                        .h(32.)
                        .px(10.)
                        .py(4.)
                        .radius(6.)
                        .fill(ui.field_bg)
                        .border(1., ui.border)
                        .color(ui.foreground)
                        .on_edit(|s: &mut AppState| s.board_task_to_field()),
                ),
        );
    if !roster.is_empty() {
        editor = editor.child(recipient_chips(ui, &draft.to.text, roster, true));
    }
    if stale {
        let copy = draft.body.text.clone();
        editor = editor
            .child(hint(ui, tr!(ui, "board.taskConflict")).key("board-task-hint"))
            .child(
                row()
                    .key("board-task-conflict-actions")
                    .w_full()
                    .flex_wrap()
                    .gap(6.)
                    .child(small_action_button(
                        ui,
                        "board-task-copy-draft",
                        tr!(ui, "board.copyDraft"),
                        &COPY,
                        false,
                        move |s, tx| {
                            tx.copy(copy.clone());
                            s.acknowledge(tr!("board.copied"));
                        },
                    ))
                    .child(small_action_button(
                        ui,
                        "board-task-reload",
                        tr!(ui, "board.reloadTask"),
                        &REFRESH,
                        false,
                        |s, _| s.board_edit_task(),
                    )),
            );
    } else if locked_edit {
        editor = editor.child(hint(ui, tr!(ui, "board.taskUnlockHint")).key("board-task-hint"));
    } else {
        editor = editor.child(hint(ui, tr!(ui, "board.taskToHelp")).key("board-task-hint"));
    }
    (
        editor,
        row()
            .key("board-task-actions")
            .w_full()
            .px(pad_x)
            .py(if compact { 6. } else { 10. })
            .shrink_by(0.)
            .border_sides([1., 0., 0., 0.], ui.hairline)
            .center_y()
            .gap(8.)
            .child(el().grow(1.))
            .child(
                text_button(
                    ui,
                    "board-task-cancel",
                    tr!(ui, "form.cancel"),
                    false,
                    |s, _| s.board_cancel_task_edit(),
                )
                .h(30.)
                .px(12.)
                .disabled(state.board_ui.busy),
            )
            .child(
                text_button(
                    ui,
                    "board-task-save",
                    if dispatch {
                        tr!(ui, "board.taskSend")
                    } else {
                        tr!(ui, "form.save")
                    },
                    true,
                    |s, _| s.board_save_task(),
                )
                .h(30.)
                .px(14.)
                .disabled(
                    stale
                        || locked_edit
                        || draft.body.text.trim().is_empty()
                        || state.board_ui.busy
                        || snap.lifecycle == BoardLifecycle::Done,
                ),
            ),
    )
}

#[cfg(unix)]
fn setup(ui: &Ui) -> El {
    let prompt = standby_prompt_text(ui);
    let copy = prompt.clone();
    col()
        .key("board-setup")
        .w_full()
        .gap(12.)
        .child(
            text(tr!(ui, "board.setupTitle"))
                .font(label_font(15., 640.))
                .color(ui.foreground)
                .w_full()
                .wrap_anywhere(),
        )
        .child(hint(ui, tr!(ui, "board.setupHelp")))
        .child(
            text_button(
                ui,
                "board-copy-standby",
                tr!(ui, "board.copyStandby"),
                true,
                move |s, tx| {
                    tx.copy(copy.clone());
                    s.acknowledge(tr!("board.copiedStandby"));
                },
            )
            .h(32.)
            .px(14.),
        )
        .child(
            text(prompt)
                .key("board-standby-prompt")
                .font(label_font(13., 470.))
                .w_full()
                .px(12.)
                .py(11.)
                .radius(8.)
                .fill(ui.field_bg)
                .border(1., ui.hairline)
                .color(ui.body)
                .wrap_anywhere(),
        )
        .child(hint(ui, tr!(ui, "board.setupDispatch")))
}

#[cfg(unix)]
fn normalize_summary_match(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = false;
    for ch in text.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else if !matches!(ch, '*' | '_' | '`') {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim_end().to_owned()
}

/// True when `summary` is an auto-derived preview (exact or truncated with `...`/`…`,
/// or a `Task · ...` dispatch prefix) of `body` rather than an independent summary line.
#[cfg(unix)]
fn summary_redundant_with_body(body: &str, summary: &str) -> bool {
    let raw_summary = summary.trim();
    if raw_summary.is_empty() {
        return true;
    }
    let Some(first_line) = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.trim_start_matches(['#', '-', '*', '>', ' ']).trim())
    else {
        return false;
    };
    let clean_first = normalize_summary_match(first_line);
    if clean_first.is_empty() {
        return false;
    }

    let candidate = raw_summary
        .strip_prefix("Task · ")
        .or_else(|| raw_summary.strip_prefix("Task ·"))
        .unwrap_or(raw_summary)
        .trim();
    let (core, truncated) = if let Some(s) = candidate.strip_suffix("...") {
        (s.trim_end(), true)
    } else if let Some(s) = candidate.strip_suffix('…') {
        (s.trim_end(), true)
    } else {
        (candidate, false)
    };
    let clean_core = normalize_summary_match(core);
    if clean_core.is_empty() {
        return true;
    }
    if clean_first == clean_core || clean_first.starts_with(&clean_core) {
        return true;
    }
    if truncated {
        let clean_body = normalize_summary_match(body);
        if clean_body.starts_with(&clean_core) {
            return true;
        }
    }
    false
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn message_row(
    ui: &Ui,
    state: &AppState,
    msg: &BoardMessageView,
    by_seq: &HashMap<u64, &BoardMessageView>,
    backlinks: &[u64],
    is_first: bool,
    is_last: bool,
    expanded: bool,
    read_only: bool,
    unread: bool,
) -> El {
    let seq = msg.seq;
    let is_human_author = msg.from.eq_ignore_ascii_case("human");
    let mentions_human = msg.in_inbox("human");
    let author = if is_human_author {
        tr!(ui, "board.you").to_owned()
    } else {
        format!("@{}", msg.from)
    };
    let to_text = if msg.to.is_empty() {
        String::new()
    } else {
        format!("→ {}", recipient_label(ui, &msg.to.join(",")))
    };
    let byline = if to_text.is_empty() {
        author.clone()
    } else {
        format!("{author} {to_text}")
    };
    let timestamp = i64::try_from(msg.ts)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|stamp| {
            stamp
                .with_timezone(&chrono::Local)
                .format("%H:%M")
                .to_string()
        });
    let full_timestamp = i64::try_from(msg.ts)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|stamp| {
            stamp
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        });

    // Leading prominent `#seq` badge before author -> recipient.
    let mut meta = row()
        .w_full()
        .center_y()
        .gap(7.)
        .child(
            row()
                .h(20.)
                .px(6.)
                .center()
                .radius(5.)
                .shrink_by(0.)
                .fill(if unread {
                    ui.raised
                } else {
                    ui.foreground.alpha(0.055)
                })
                .border(1., if unread { ui.border } else { ui.hairline })
                .child(
                    text(format!("#{seq}"))
                        .font(label_font(11.8, 640.).mono())
                        .color(if unread { ui.foreground } else { ui.body })
                        .nowrap(),
                ),
        )
        .child(
            text(author)
                .font(label_font(13.5, 640.))
                .color(ui.foreground)
                .nowrap(),
        );
    if !to_text.is_empty() {
        meta = meta.child(
            text(to_text)
                .font(label_font(12.8, if mentions_human { 580. } else { 480. }))
                .color(if mentions_human {
                    ui.foreground.alpha(0.88)
                } else {
                    ui.muted
                })
                .min_w(0.)
                .shrink()
                .truncate_fade(),
        );
    }
    meta = meta.child(el().grow(1.));

    // Strictly ONLY explicit @human messages show human unread / ✓✓ read state;
    // human-authored posts with explicit recipients show ✓ (sent) or ✓✓ (read by recipient).
    if unread {
        meta = meta.child(
            row()
                .key(format!("board-unread-{seq}"))
                .center_y()
                .gap(5.)
                .shrink_by(0.)
                .label(tr!(ui, "board.unread"))
                .child(dot(ui.accent).shrink_by(0.))
                .child(
                    text(tr!(ui, "board.unread"))
                        .font(label_font(11.8, 600.))
                        .color(ui.foreground)
                        .nowrap(),
                ),
        );
    } else if !read_only && (mentions_human || (is_human_author && !msg.read_by.is_empty())) {
        let read_tip = if mentions_human {
            tr!(ui, "board.readByYou").to_owned()
        } else {
            let names = msg
                .read_by
                .iter()
                .map(|r| format!("@{r}"))
                .collect::<Vec<_>>()
                .join(", ");
            tr!(ui, "board.readBy", names = &names)
        };
        meta = meta.child(
            row()
                .key(format!("board-read-{seq}"))
                .center_y()
                .shrink_by(0.)
                .label(read_tip.clone())
                .help(read_tip)
                .child(symbol(&CHECK_CHECK, 14.5, ui.online.alpha(0.85)).shrink_by(0.)),
        );
    } else if !read_only && is_human_author && !msg.to.is_empty() && !msg.is_system_event() {
        meta = meta.child(
            row()
                .key(format!("board-sent-{seq}"))
                .center_y()
                .shrink_by(0.)
                .label(tr!(ui, "board.sentStatus"))
                .help(tr!(ui, "board.sentStatus"))
                .child(symbol(&CHECK, 13.5, ui.faint).shrink_by(0.)),
        );
    }
    if let Some(ts) = timestamp {
        let mut ts_el = text(ts)
            .font(label_font(11.8, 480.).mono())
            .color(ui.faint)
            .nowrap()
            .shrink_by(0.);
        if let Some(full) = full_timestamp.as_ref() {
            ts_el = ts_el.help(full.clone());
        }
        meta = meta.child(ts_el);
    }

    let body_trimmed = msg.body.as_deref().map(str::trim).filter(|b| !b.is_empty());
    let summary_is_distinct =
        body_trimmed.is_none_or(|b| !summary_redundant_with_body(b, &msg.summary));

    let mut header = button(ui, col())
        .key(format!("board-msg-toggle-{seq}"))
        .role("button")
        .label(format!("#{seq} {} {}", msg.from, msg.summary))
        .w_full()
        .py(2.)
        .gap(5.)
        .radius(6.)
        .fill(rune::Color::TRANSPARENT)
        .hover(ui.foreground.alpha(0.03))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.board_toggle_message(seq);
            tx.scroll_into_view(format!("board-msg-toggle-{seq}"));
        })
        .child(meta);
    if !expanded {
        let mut summary_row = row().w_full().center_y().gap(8.).child(
            text(msg.summary.clone())
                .font(label_font(13.5, 470.))
                .color(ui.muted)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );
        if body_trimmed.is_some() {
            summary_row = summary_row.child(
                text(tr!(ui, "board.expandPost"))
                    .font(label_font(12., 540.))
                    .color(ui.body)
                    .nowrap()
                    .shrink_by(0.),
            );
        }
        header = header.child(summary_row);
    }

    // Separate `#seq` post references (shown right above body with author + snippet!)
    // from file/task references (shown cleanly below body).
    let mut seq_refs: Vec<(usize, u64)> = Vec::new();
    let mut file_refs: Vec<(usize, String)> = Vec::new();
    let mut seen_seq = HashSet::new();
    let mut ref_idx = 0usize;
    if let Some(reply_seq) = msg.reply_to
        && seen_seq.insert(reply_seq)
    {
        seq_refs.push((ref_idx, reply_seq));
        ref_idx += 1;
    }
    for reference in &msg.refs {
        if let Some(target_seq) = reference
            .strip_prefix('#')
            .and_then(|s| s.parse::<u64>().ok())
        {
            if seen_seq.insert(target_seq) {
                seq_refs.push((ref_idx, target_seq));
                ref_idx += 1;
            }
        } else {
            file_refs.push((ref_idx, reference.clone()));
            ref_idx += 1;
        }
    }

    let mut content = col().min_w(0.).grow(1.).py(11.).gap(6.).child(header);

    // Direct `#seq` quote bar right above the body so who points to whom is unmistakable!
    if !seq_refs.is_empty() {
        let mut quotes = col().w_full().gap(4.);
        for (index, target_seq) in seq_refs {
            let (target_author, snippet) = match by_seq.get(&target_seq) {
                Some(target) => {
                    let who = if target.from.eq_ignore_ascii_case("human") {
                        tr!(ui, "board.you").to_owned()
                    } else {
                        format!("@{}", target.from)
                    };
                    (who, target.summary.clone())
                }
                None => (String::new(), tr!(ui, "board.refDeleted").to_owned()),
            };
            let action = tr!(ui, "board.refJump", seq = target_seq);
            let mut quote_btn = button(ui, row())
                .key(format!("board-ref-{seq}-{index}"))
                .role("button")
                .label(format!("{action} · #{target_seq} {snippet}"))
                .help(action)
                .w_full()
                .h(26.)
                .px(8.)
                .center_y()
                .gap(6.)
                .radius(6.)
                .fill(ui.foreground.alpha(0.032))
                .border(1., ui.hairline)
                .hover(ui.foreground.alpha(0.065))
                .on_press(move |s: &mut AppState, tx: &mut Tx| s.board_jump_to(target_seq, tx))
                .child(
                    text("↩")
                        .font(label_font(12., 500.))
                        .color(ui.faint)
                        .nowrap(),
                )
                .child(
                    text(format!("#{target_seq}"))
                        .font(label_font(12., 620.).mono())
                        .color(ui.body)
                        .nowrap(),
                );
            if !target_author.is_empty() {
                quote_btn = quote_btn.child(
                    text(target_author)
                        .font(label_font(12., 540.))
                        .color(ui.muted)
                        .nowrap(),
                );
            }
            quote_btn = quote_btn.child(
                text(snippet)
                    .font(label_font(12., 450.))
                    .color(ui.faint)
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade(),
            );
            quotes = quotes.child(quote_btn);
        }
        content = content.child(quotes);
    }

    if !expanded && !read_only && unread {
        let pending = state.board_ui.pending_acks.contains(&seq);
        content = content.child(
            row().w_full().center_y().gap(6.).child(
                primary_ack_button(
                    ui,
                    format!("board-msg-ack-{seq}"),
                    tr!(ui, "board.markRead"),
                    move |s, _| s.board_ack_message(seq),
                )
                .disabled(pending),
            ),
        );
    }

    if expanded {
        let mut detail = col()
            .key(format!("board-msg-detail-{seq}"))
            .w_full()
            .gap(8.);

        if summary_is_distinct {
            detail = detail.child(
                text(msg.summary.clone())
                    .font(label_font(13.8, 480.))
                    .color(ui.foreground)
                    .w_full()
                    .wrap_anywhere(),
            );
        }

        if let Some(body) = body_trimmed {
            detail = detail.child(super::markdown::render_markdown(
                ui,
                &format!("msg-{seq}"),
                body,
            ));
        }

        if !file_refs.is_empty() {
            let mut ref_row = row().w_full().flex_wrap().gap(6.);
            for (index, reference) in file_refs {
                let action = tr!(ui, "board.refCopy").to_owned();
                let payload = reference.clone();
                ref_row = ref_row.child(
                    button(ui, row())
                        .key(format!("board-ref-{seq}-{index}"))
                        .role("button")
                        .label(format!("{action} · {reference}"))
                        .help(action)
                        .h(24.)
                        .px(8.)
                        .center_y()
                        .gap(5.)
                        .radius(5.)
                        .fill(ui.foreground.alpha(0.04))
                        .border(1., ui.hairline)
                        .hover(ui.foreground.alpha(0.085))
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            tx.copy(payload.clone());
                            s.acknowledge(tr!("board.refCopied"));
                        })
                        .child(symbol(&DOCUMENT, 12., ui.muted).shrink_by(0.))
                        .child(
                            text(reference)
                                .font(label_font(12., 500.).mono())
                                .color(ui.body)
                                .nowrap(),
                        ),
                );
            }
            detail = detail.child(ref_row);
        }

        let from_reply = msg.from.clone();
        let copy_payload = match body_trimmed {
            Some(body) if summary_is_distinct => {
                format!("#{seq} [{byline}] {}\n\n{body}", msg.summary)
            }
            Some(body) => format!("#{seq} [{byline}]\n\n{body}"),
            None => format!("#{seq} [{byline}] {}", msg.summary),
        };

        // Fixed-height single-line action & receipt bar. Keep stable actions (`Reply`, `Copy`)
        // left-anchored before dynamic `Mark read` / receipts so live receipt updates never
        // shift a button under a pressed pointer.
        let mut actions = row().w_full().h(28.).center_y().gap(6.);
        if !read_only {
            actions = actions.child(small_action_button(
                ui,
                format!("board-msg-reply-{seq}"),
                tr!(ui, "board.reply"),
                &SEND,
                false,
                move |s, tx| {
                    s.board_reply_to(seq, &from_reply);
                    tx.focus("board-composer-body", false);
                },
            ));
        }
        actions = actions.child(small_action_button(
            ui,
            format!("board-msg-copy-{seq}"),
            tr!(ui, "board.copyMessage"),
            &COPY,
            false,
            move |s, tx| {
                tx.copy(copy_payload.clone());
                s.acknowledge(tr!("board.copied"));
            },
        ));
        if !read_only && unread {
            let pending = state.board_ui.pending_acks.contains(&seq);
            actions = actions.child(
                primary_ack_button(
                    ui,
                    format!("board-msg-ack-{seq}"),
                    tr!(ui, "board.markRead"),
                    move |s, _| s.board_ack_message(seq),
                )
                .disabled(pending),
            );
        }

        // Inline single/double-check receipts in the middle flexible slot.
        if !msg.read_by.is_empty() {
            let names = msg
                .read_by
                .iter()
                .map(|r| {
                    if r.eq_ignore_ascii_case("human") {
                        tr!(ui, "board.you").to_owned()
                    } else {
                        format!("@{r}")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let tip = tr!(ui, "board.readBy", names = &names);
            let tick_color = if is_human_author {
                ui.online.alpha(0.85)
            } else {
                ui.faint
            };
            actions = actions.child(
                row()
                    .key(format!("board-readers-{seq}"))
                    .center_y()
                    .gap(4.)
                    .px(4.)
                    .grow(1.)
                    .min_w(0.)
                    .help(tip)
                    .child(symbol(&CHECK_CHECK, 13.5, tick_color).shrink_by(0.))
                    .child(
                        text(names)
                            .font(label_font(12., 480.))
                            .color(ui.faint)
                            .min_w(0.)
                            .grow(1.)
                            .truncate_fade(),
                    ),
            );
        } else if is_human_author && !msg.to.is_empty() && !msg.is_system_event() {
            actions = actions.child(
                row()
                    .key(format!("board-sent-status-{seq}"))
                    .center_y()
                    .gap(4.)
                    .px(4.)
                    .grow(1.)
                    .min_w(0.)
                    .child(symbol(&CHECK, 13., ui.faint).shrink_by(0.))
                    .child(
                        text(tr!(ui, "board.sentStatus"))
                            .font(label_font(12., 460.))
                            .color(ui.faint)
                            .nowrap(),
                    ),
            );
        } else {
            actions = actions.child(el().key(format!("board-actions-spacer-{seq}")).grow(1.));
        }

        if !backlinks.is_empty() {
            let mut bl = row()
                .key(format!("board-backlinks-{seq}"))
                .center_y()
                .gap(3.)
                .shrink_by(0.)
                .child(
                    text(format!("↳ {}", tr!(ui, "board.citedBy")))
                        .font(label_font(11.8, 460.))
                        .color(ui.faint)
                        .nowrap(),
                );
            for &citing in backlinks.iter().take(4) {
                bl = bl.child(
                    button(ui, row())
                        .key(format!("board-backlink-{seq}-{citing}"))
                        .role("button")
                        .label(tr!(ui, "board.refJump", seq = citing))
                        .h(20.)
                        .px(4.)
                        .center()
                        .radius(4.)
                        .hover(ui.foreground.alpha(0.08))
                        .on_press(move |s: &mut AppState, tx: &mut Tx| s.board_jump_to(citing, tx))
                        .child(
                            text(format!("#{citing}"))
                                .font(label_font(11.8, 560.).mono())
                                .color(ui.muted)
                                .nowrap(),
                        ),
                );
            }
            actions = actions.child(bl);
        }

        if !read_only {
            actions = actions.child(small_action_button(
                ui,
                format!("board-msg-delete-{seq}"),
                tr!(ui, "form.delete"),
                &TRASH,
                true,
                move |s, _| s.board_delete_message(seq),
            ));
        }

        detail = detail.child(actions);
        content = content.child(detail);
    }

    // Quiet vertical timeline rail connecting crafted 5x5 dual-tone pixel avatars.
    let mut rail = col().w(30.).shrink_by(0.);
    rail = rail.child(
        row()
            .w_full()
            .h(12.)
            .center()
            .child(el().w(1.).h_full().fill(if is_first {
                rune::Color::TRANSPARENT
            } else {
                ui.hairline
            })),
    );
    rail = rail.child(super::avatar::pixel_avatar(ui, &msg.from, 30., 8.));
    rail = rail.child(
        row()
            .w_full()
            .min_h(10.)
            .grow(1.)
            .center()
            .child(el().w(1.).h_full().fill(if is_last {
                rune::Color::TRANSPARENT
            } else {
                ui.hairline
            })),
    );

    // Unread explicit @human gets a calm neutral elevated surface (NO purple left stripe).
    let card_fill = if unread {
        ui.field_bg
    } else {
        rune::Color::TRANSPARENT
    };
    let card_border = if unread {
        ui.border
    } else {
        rune::Color::TRANSPARENT
    };

    row()
        .key(format!("board-msg-card-{seq}"))
        .w_full()
        .px(12.)
        .gap(12.)
        .radius(10.)
        .fill(card_fill)
        .border(1., card_border)
        .hover(if unread {
            ui.field_bg
        } else {
            ui.foreground.alpha(0.025)
        })
        .child(rail)
        .child(content)
}

#[cfg(unix)]
fn open_export_dialog(s: &mut AppState, tx: &mut Tx, archive: Option<String>) {
    let default_name = s.board_export_filename(archive.as_deref());
    let opts = rune::FileDialogOptions {
        title: tr!("board.exportDialogTitle").into(),
        file_name: Some(default_name),
        ..Default::default()
    };
    tx.save_file(opts, move |s: &mut AppState, result, _| match result {
        Ok(Some(target)) => s.board_export_markdown(target, archive.clone()),
        Ok(None) => {}
        Err(e) => s.warn(tr!("file.dialogError", error = format_args!("{e:?}"))),
    });
}

#[cfg(unix)]
fn archive_row(ui: &Ui, archive_id: &str) -> El {
    let id_open = archive_id.to_owned();
    let id_copy = archive_id.to_owned();
    let id_export = archive_id.to_owned();
    let id_delete = archive_id.to_owned();
    row()
        .key(format!("board-archive-row-{archive_id}"))
        .w_full()
        .px(10.)
        .py(7.)
        .gap(5.)
        .center_y()
        .radius(8.)
        .fill(ui.field_bg)
        .border(1., ui.hairline)
        .child(
            button(ui, row())
                .key(format!("board-archive-open-{archive_id}"))
                .role("button")
                .label(archive_id.to_owned())
                .min_w(0.)
                .grow(1.)
                .h(28.)
                .px(4.)
                .gap(6.)
                .center_y()
                .radius(6.)
                .fill(rune::Color::TRANSPARENT)
                .hover(ui.foreground.alpha(0.05))
                .on_press(move |s: &mut AppState| s.board_open_archive(id_open.clone()))
                .child(symbol(&ARCHIVE, 13.5, ui.muted).shrink_by(0.))
                .child(
                    text(archive_id.to_owned())
                        .font(label_font(12.2, 540.).mono())
                        .color(ui.foreground)
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                ),
        )
        .child(glyph_button(
            ui,
            format!("board-archive-copy-{archive_id}"),
            tr!(ui, "board.copyMarkdown"),
            &COPY,
            move |s, _| s.board_copy_markdown(Some(id_copy.clone())),
        ))
        .child(glyph_button(
            ui,
            format!("board-archive-export-{archive_id}"),
            tr!(ui, "board.exportMarkdown"),
            &IMPORT,
            move |s, tx| open_export_dialog(s, tx, Some(id_export.clone())),
        ))
        .child(glyph_button(
            ui,
            format!("board-archive-delete-{archive_id}"),
            tr!(ui, "form.delete"),
            &TRASH,
            move |s, _| s.board_delete_archive(id_delete.clone()),
        ))
}

#[cfg(unix)]
fn recipient_label(ui: &Ui, value: &str) -> String {
    let handles = value
        .split(',')
        .map(|s| s.trim().trim_start_matches('@'))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    if handles.is_empty() {
        tr!(ui, "board.notifyNobody").to_owned()
    } else if handles.iter().any(|h| h.eq_ignore_ascii_case("all")) {
        if handles.iter().any(|h| h.eq_ignore_ascii_case("human")) {
            format!("{}, @human", tr!(ui, "board.everyone"))
        } else {
            tr!(ui, "board.everyone").to_owned()
        }
    } else {
        format!("@{}", handles.join(", @"))
    }
}

#[cfg(unix)]
fn recipient_chips(ui: &Ui, selected: &str, roster: &[RosterEntry], assigning: bool) -> El {
    let mut chips = row()
        .key(if assigning {
            "board-assignees"
        } else {
            "board-to-chips"
        })
        .min_w(0.)
        .flex_wrap()
        .gap(5.);
    let choices = (!assigning)
        .then_some("")
        .into_iter()
        .chain(std::iter::once("all"))
        .chain(roster.iter().map(|m| m.handle.as_str()));
    for handle in choices {
        let active = if handle.is_empty() {
            selected.trim().is_empty()
        } else {
            composer_targets_handle(selected, handle)
        };
        let label = recipient_label(ui, handle);
        let target = handle.to_owned();
        chips = chips.child(
            button(ui, row())
                .key(if assigning {
                    format!("board-assignee-{handle}")
                } else if handle.is_empty() {
                    "board-notify-nobody".to_owned()
                } else {
                    format!("board-to-chip-{handle}")
                })
                .role("button")
                .label(label.clone())
                .checked(active)
                .h(25.)
                .px(9.)
                .center()
                .radius(7.)
                .shrink_by(0.)
                .fill(if active {
                    ui.raised
                } else {
                    rune::Color::TRANSPARENT
                })
                .border(
                    1.,
                    if active {
                        ui.border
                    } else {
                        rune::Color::TRANSPARENT
                    },
                )
                .hover(ui.foreground.alpha(0.08))
                .on_press(move |s: &mut AppState| {
                    if assigning {
                        s.board_choose_assignee(&target)
                    } else {
                        s.board_toggle_recipient(&target)
                    }
                })
                .child(
                    text(label)
                        .font(label_font(12., if active { 600. } else { 500. }))
                        .color(if active { ui.foreground } else { ui.muted })
                        .nowrap(),
                ),
        );
    }
    chips
}

#[cfg(unix)]
fn composer_resize_handle(ui: &Ui, state: &AppState, compact: bool) -> El {
    let dragging = state.board_ui.composer_drag.is_some();
    let at_limit = dragging && state.board_ui.composer_at_limit;
    let grip = if at_limit {
        el().key("board-composer-resize-grip")
            .w(52.)
            .h(3.5)
            .radius(2.)
            .fill(ui.danger)
    } else if dragging {
        el().key("board-composer-resize-grip")
            .w(56.)
            .h(3.5)
            .radius(2.)
            .fill(ui.foreground.alpha(0.48))
    } else {
        el().key("board-composer-resize-grip")
            .w(38.)
            .h(3.)
            .radius(2.)
            .fill(ui.foreground.alpha(0.18))
    };

    let mut track = el()
        .key("board-composer-resize")
        .motion(Spring::NONE)
        .w_full()
        .h(if compact { 10. } else { 12. })
        .shrink_by(0.)
        .center()
        .radius(6.)
        .cursor(rune::Cursor::ResizeRow)
        .preserve_focus_on_press(true)
        .help(tr!(ui, "board.composerResize"))
        .on_drag(|s: &mut AppState, drag: &mut Drag, _: &mut Tx| {
            let [_, wy] = drag.window_point();
            let container_h = s.board_ui.board_panel_height.max(240.0);
            let (min_h, max_h) = board_composer_bounds(container_h);
            match drag.phase {
                Phase::Down => {
                    let current = s.board_ui.composer_height.clamp(min_h, max_h);
                    s.board_ui.composer_drag = Some((wy, current));
                    s.board_ui.composer_at_limit = false;
                }
                Phase::Move => {
                    if let Some((start_y, start_h)) = s.board_ui.composer_drag {
                        let raw = start_h + (start_y - wy);
                        let clamped = raw.clamp(min_h, max_h);
                        s.board_ui.composer_at_limit = raw < min_h - 1.0 || raw > max_h + 1.0;
                        s.board_ui.composer_height = clamped;
                    }
                }
                Phase::Up => {
                    if !drag.cancelled() && drag.clicks >= 2 && drag.dy.abs() < 4.0 {
                        s.board_ui.composer_height = crate::board::DEFAULT_COMPOSER_HEIGHT;
                    }
                    s.board_ui.composer_drag = None;
                    s.board_ui.composer_at_limit = false;
                }
            }
        });
    if at_limit {
        track = track.fill(ui.danger.alpha(0.08));
    } else if dragging {
        track = track.fill(ui.foreground.alpha(0.04));
    } else {
        track = track.hover(ui.foreground.alpha(0.035));
    }
    track.child(grip)
}

#[cfg(unix)]
fn composer_footer(
    ui: &Ui,
    state: &AppState,
    roster: &[RosterEntry],
    column_width: f32,
    container_height: f32,
) -> El {
    let board = &state.board_ui;
    let compact = container_height < 340.;
    let dragging = board.composer_drag.is_some();
    let preview = board.composer_preview;
    let (min_h, max_h) = board_composer_bounds(container_height);
    let input_h = board.composer_height.clamp(min_h, max_h);
    let pad_x = centered_margin(column_width);
    let extras_open = board.compose_extras_open;
    let to = recipient_label(ui, &board.composer_to.text);
    let ref_count = board
        .composer_refs
        .text
        .lines()
        .filter(|s| !s.trim().is_empty())
        .count();

    let mut top = row()
        .w_full()
        .px(if compact { 10. } else { 13. })
        .pt(if compact { 5. } else { 9. })
        .pb(if compact { 2. } else { 4. })
        .center_y()
        .flex_wrap()
        .gap(6.);
    if compact {
        top = top.child(
            button(ui, row())
                .key("board-compose-options")
                .role("button")
                .checked(extras_open)
                .label(format!("{} {to}", tr!(ui, "board.toLabel")))
                .help(tr!(ui, "board.composeOptions"))
                .min_w(0.)
                .h(24.)
                .center_y()
                .gap(4.)
                .px(7.)
                .radius(7.)
                .fill(ui.raised)
                .hover(ui.foreground.alpha(0.10))
                .on_press(|s: &mut AppState| s.board_toggle_compose_extras())
                .child(
                    text(to.clone())
                        .font(label_font(12., 580.))
                        .color(ui.foreground)
                        .min_w(0.)
                        .truncate_fade(),
                )
                .child(symbol(if extras_open { &DOWN } else { &UP }, 12., ui.muted).shrink_by(0.)),
        );
    } else {
        top = top
            .child(
                text(tr!(ui, "board.toLabel"))
                    .font(label_font(12., 540.))
                    .color(ui.muted)
                    .nowrap(),
            )
            .child(recipient_chips(ui, &board.composer_to.text, roster, false));
    }
    if let Some(seq) = board.reply_to {
        top = top.child(
            row()
                .key("board-reply-banner")
                .h(25.)
                .px(8.)
                .center_y()
                .gap(3.)
                .radius(7.)
                .fill(ui.raised)
                .border(1., ui.hairline)
                .child(
                    text(tr!(ui, "board.replyingTo", seq = seq))
                        .font(label_font(12., 560.))
                        .color(ui.foreground)
                        .nowrap(),
                )
                .child(glyph_button(
                    ui,
                    "board-reply-clear",
                    tr!(ui, "form.cancel"),
                    &CLOSE,
                    |s, _| s.board_clear_reply(),
                )),
        );
    }
    top = top.child(el().grow(1.));
    if !compact {
        top = top.child(markdown_mode_switch(
            ui,
            preview,
            "board-composer-mode-edit",
            "board-composer-mode-preview",
            AppState::board_toggle_composer_preview,
        ));
    } else {
        if ref_count > 0 {
            top = top.child(
                text(ref_count.to_string())
                    .font(label_font(12., 620.).mono())
                    .color(ui.foreground)
                    .nowrap(),
            );
        }
        top = top.child(glyph_button(
            ui,
            "board-add-ref",
            tr!(ui, "board.refsLabel"),
            &DOCUMENT,
            |s, tx| {
                s.board_ui.compose_extras_open = true;
                tx.focus("board-composer-refs", false);
            },
        ));
    }

    let extras = extras_open.then(|| {
        let mut box_el = col()
            .key("board-compose-settings")
            .w_full()
            .gap(6.)
            .px(10.)
            .py(8.)
            .radius(9.)
            .fill(ui.panel_bg)
            .border(1., ui.hairline);
        if compact {
            box_el = box_el.child(recipient_chips(ui, &board.composer_to.text, roster, false));
        }
        box_el
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(
                        text(tr!(ui, "board.toLabel"))
                            .font(label_font(12., 580.))
                            .color(ui.muted)
                            .nowrap(),
                    )
                    .child(
                        text_input(&board.composer_to, label_font(12.5, 500.).mono())
                            .key("board-composer-to")
                            .label(tr!(ui, "board.toLabel"))
                            .placeholder(tr!(ui, "board.toHint"), ui.muted)
                            .single_line()
                            .min_w(0.)
                            .grow(1.)
                            .h(28.)
                            .px(9.)
                            .py(3.)
                            .radius(7.)
                            .fill(ui.field_bg)
                            .border(1., ui.border)
                            .color(ui.foreground)
                            .on_edit(|s: &mut AppState| s.board_composer_to_field()),
                    ),
            )
            .child(
                board_text_area(
                    ui,
                    "board-refs-scroll",
                    52.,
                    false,
                    text_input(&board.composer_refs, label_font(12.5, 480.).mono())
                        .key("board-composer-refs")
                        .label(tr!(ui, "board.refsLabel"))
                        .placeholder(tr!(ui, "board.refsHint"), ui.muted)
                        .on_edit(|s: &mut AppState| s.board_composer_refs_field()),
                )
                .w_full(),
            )
    });

    let input = if preview && !compact {
        board_inline_preview_box(
            ui,
            "board-composer-preview",
            input_h,
            &board.composer_body.text,
        )
    } else {
        board_inline_text_area(
            ui,
            "board-body-scroll",
            input_h,
            dragging,
            text_input(
                &board.composer_body,
                label_font(if compact { 13. } else { 14. }, 460.),
            )
            .key("board-composer-body")
            .label(tr!(ui, "board.composerPlaceholder"))
            .placeholder(tr!(ui, "board.composerPlaceholder"), ui.muted)
            .on_edit(|s: &mut AppState| s.board_composer_body_field())
            .on_submit(|s: &mut AppState, _: &mut Tx| s.board_post_message()),
        )
    };
    let send = text_button(
        ui,
        "board-composer-send",
        tr!(ui, "board.send"),
        true,
        |s, _| s.board_post_message(),
    )
    .h(30.)
    .px(if compact { 12. } else { 16. })
    .radius(8.)
    .disabled(board.busy || board.loading || board.composer_body.text.trim().is_empty());

    let card_radius = if compact { 10. } else { 14. };
    let mut card = col()
        .key("board-composer-card")
        .w_full()
        .radius(card_radius)
        .clip_rounded(card_radius)
        .fill(ui.field_bg)
        .border(1., if dragging { ui.faint } else { ui.border })
        .hover_border(ui.faint)
        .child(top);
    if let Some(panel) = extras {
        card = card.child(
            col()
                .w_full()
                .px(if compact { 8. } else { 11. })
                .pb(4.)
                .child(panel),
        );
    }
    if compact {
        card = card.child(
            row()
                .w_full()
                .pr(8.)
                .pb(6.)
                .gap(6.)
                .child(input.grow(1.).shrink_by(1.))
                .child(col().shrink_by(0.).justify_end().child(send)),
        );
    } else {
        let mut actions = row()
            .w_full()
            .px(11.)
            .pt(5.)
            .pb(9.)
            .center_y()
            .gap(6.)
            .border_sides([1., 0., 0., 0.], ui.hairline.alpha(0.65))
            .child(
                glyph_button(
                    ui,
                    "board-compose-options",
                    tr!(ui, "board.composeOptions"),
                    &SLIDERS,
                    |s, _| s.board_toggle_compose_extras(),
                )
                .checked(extras_open),
            )
            .child(glyph_button(
                ui,
                "board-add-ref",
                tr!(ui, "board.refsLabel"),
                &DOCUMENT,
                |s, tx| {
                    s.board_ui.compose_extras_open = true;
                    tx.focus("board-composer-refs", false);
                },
            ));
        if ref_count > 0 {
            actions = actions.child(
                row()
                    .h(20.)
                    .px(6.)
                    .center()
                    .radius(6.)
                    .fill(ui.raised)
                    .child(
                        text(ref_count.to_string())
                            .font(label_font(11.5, 620.).mono())
                            .color(ui.foreground)
                            .nowrap(),
                    ),
            );
        }
        if column_width >= 400. {
            let shortcut_hint = if cfg!(target_os = "macos") {
                tr!(ui, "board.composerHintMac")
            } else {
                tr!(ui, "board.composerHint")
            };
            actions = actions.child(
                text(shortcut_hint)
                    .font(label_font(11.8, 450.))
                    .color(ui.faint)
                    .pl(4.)
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade(),
            );
        } else {
            actions = actions.child(el().grow(1.));
        }
        actions = actions.child(send);
        card = card.child(input).child(actions);
    }

    let mut composer = col()
        .key("board-composer")
        .w_full()
        .px(pad_x)
        .pt(2.)
        .pb(if compact { 6. } else { 14. })
        .gap(2.)
        .shrink_by(0.)
        .child(composer_resize_handle(ui, state, compact))
        .child(card);
    if dragging {
        composer = composer.motion(Spring::NONE);
    }
    composer
}

/// Finder-style Level-2 left navigation rail matching `Files` (`src/ui/inbox.rs`)
/// and `Settings`, giving every Blackboard capability a clear icon + explicit label.
#[cfg(unix)]
fn board_nav_rail(ui: &Ui, state: &AppState, snap: &BoardSnapshot, members: usize) -> El {
    let board = &state.board_ui;
    let inbox_unread = snap.human_unread.filter(|&n| n > 0);
    let task_rev = snap.task.as_ref().map(|t| format!("r{}", t.rev));

    let nav_item = |key: &'static str,
                    section: BoardSection,
                    icon: &'static rune::Icon,
                    label: String,
                    badge: Option<String>,
                    accent_badge: bool| {
        let active = board.section == section;
        let mut item = button(ui, row())
            .key(key)
            .role("tab")
            .checked(active)
            .label(label.clone())
            .w_full()
            .h(34.)
            .px(10.)
            .gap(9.)
            .center_y()
            .radius(7.)
            .fill(rune::Color::TRANSPARENT)
            .hover(ui.foreground.alpha(0.055))
            .on_press(move |s: &mut AppState| s.board_select_section(section));
        if active {
            let mut pill = col()
                .key(format!("{key}-pill"))
                .inert()
                .absolute(0., 0.)
                .w_full()
                .h_full()
                .radius(7.)
                .fill(ui.foreground.alpha(0.09));
            if !ui.reduce_motion {
                pill = pill
                    .matched("board-nav-pill")
                    .matched_in_place()
                    .matched_motion(Spring::snappy(0.22, 0.05));
            }
            item = item.child(pill);
        }
        item = item
            .child(
                symbol(
                    icon,
                    icon_size::CONTROL,
                    if active { ui.foreground } else { ui.muted },
                )
                .shrink_by(0.),
            )
            .child(
                text(label)
                    .font(label_font(13., if active { 620. } else { 510. }))
                    .color(if active { ui.foreground } else { ui.muted })
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade(),
            );
        if let Some(text_badge) = badge {
            item = item.child(
                row()
                    .center_y()
                    .gap(4.)
                    .shrink_by(0.)
                    .children(accent_badge.then(|| dot(ui.accent).shrink_by(0.)))
                    .child(
                        text(text_badge)
                            .font(label_font(11.5, if accent_badge { 640. } else { 500. }).mono())
                            .color(if accent_badge {
                                ui.foreground
                            } else {
                                ui.faint
                            })
                            .nowrap(),
                    ),
            );
        }
        item
    };

    let section_header = |label: &'static str| {
        row()
            .w_full()
            .h(22.)
            .px(10.)
            .center_y()
            .child(text(label).font(label_font(11., 600.)).color(ui.faint))
    };

    let mut rail = col()
        .key("board-nav-rail")
        .w(NAV_RAIL_WIDTH)
        .h_full()
        .min_h(0.)
        .shrink_by(0.)
        .px(10.)
        .py(12.)
        .gap(3.)
        .border_sides([0., 1., 0., 0.], ui.hairline)
        .child(section_header(tr!(ui, "board.allSection")))
        .child(nav_item(
            "board-section-discussion",
            BoardSection::Discussion,
            &MESSAGE_SQUARE,
            tr!(ui, "board.discussion").to_owned(),
            None,
            false,
        ))
        .child(nav_item(
            "board-section-inbox",
            BoardSection::Inbox,
            &BELL,
            tr!(ui, "board.inbox").to_owned(),
            inbox_unread.map(super::chrome::badge_count_text),
            true,
        ))
        .child(el().w_full().h(1.).my(6.).fill(ui.hairline))
        .child(section_header(tr!(ui, "board.workspaceSection")))
        .child(nav_item(
            "board-section-task",
            BoardSection::Task,
            &PIN,
            tr!(ui, "board.task").to_owned(),
            task_rev,
            false,
        ))
        .child(nav_item(
            "board-section-members",
            BoardSection::Members,
            &USERS,
            tr!(ui, "board.members").to_owned(),
            Some(members.to_string()),
            false,
        ))
        .child(nav_item(
            "board-section-setup",
            BoardSection::Setup,
            &PROMPT,
            tr!(ui, "board.setup").to_owned(),
            None,
            false,
        ))
        .child(nav_item(
            "board-more",
            BoardSection::Manage,
            &SLIDERS,
            tr!(ui, "board.manage").to_owned(),
            None,
            false,
        ))
        .child(el().grow(1.))
        .child(el().w_full().h(1.).my(4.).fill(ui.hairline))
        .child(
            row()
                .w_full()
                .px(4.)
                .center_y()
                .gap(6.)
                .child(lifecycle_badge(ui, snap.lifecycle))
                .child(el().grow(1.))
                .child(
                    glyph_button(
                        ui,
                        "board-refresh",
                        tr!(ui, "board.refresh"),
                        &REFRESH,
                        |s, _| s.refresh_workspace_board(),
                    )
                    .disabled(board.busy || board.loading),
                ),
        );

    if let Some(name) = &board.participant {
        rail = rail.child(
            small_action_button(
                ui,
                "board-member-clear",
                &tr!(ui, "board.byMember", name = name),
                &CLOSE,
                false,
                |s, _| s.board_select_section(BoardSection::Discussion),
            )
            .w_full(),
        );
    }

    rail.mount_whole().transition(Transition::none())
}

/// Compact top tab strip used on narrow viewports (`< 760px`) or archive preview mode.
#[cfg(unix)]
fn board_compact_toolbar(
    ui: &Ui,
    state: &AppState,
    snap: &BoardSnapshot,
    members: usize,
    pad_x: f32,
) -> El {
    let board = &state.board_ui;
    let mut bar = row()
        .key("board-status-bar")
        .w_full()
        .h(42.)
        .shrink_by(0.)
        .px((pad_x - 2.).max(8.))
        .gap(4.)
        .center_y()
        .border_sides([0., 0., 1., 0.], ui.hairline);
    if let Some(archive) = &board.viewing_archive {
        let copy = archive.clone();
        let save = archive.clone();
        return bar
            .child(glyph_button(
                ui,
                "board-archive-back",
                tr!(ui, "board.backToLive"),
                &BACK,
                |s, _| s.board_close_archive(),
            ))
            .child(
                text(tr!(ui, "board.archivePreviewBadge"))
                    .font(label_font(12.5, 620.))
                    .color(ui.foreground)
                    .nowrap(),
            )
            .child(
                text(archive.clone())
                    .font(label_font(12., 500.).mono())
                    .color(ui.muted)
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade(),
            )
            .child(glyph_button(
                ui,
                "board-export-copy",
                tr!(ui, "board.copyMarkdown"),
                &COPY,
                move |s, _| s.board_copy_markdown(Some(copy.clone())),
            ))
            .child(glyph_button(
                ui,
                "board-export-save",
                tr!(ui, "board.exportMarkdown"),
                &IMPORT,
                move |s, tx| open_export_dialog(s, tx, Some(save.clone())),
            ));
    }

    let inbox_unread = snap.human_unread.filter(|&n| n > 0);
    let tabs = [
        (
            "board-section-discussion",
            BoardSection::Discussion,
            tr!(ui, "board.discussion").to_owned(),
            None,
        ),
        (
            "board-section-inbox",
            BoardSection::Inbox,
            tr!(ui, "board.inbox").to_owned(),
            inbox_unread,
        ),
        (
            "board-section-task",
            BoardSection::Task,
            tr!(ui, "board.task").to_owned(),
            None,
        ),
        (
            "board-section-members",
            BoardSection::Members,
            format!("{} {members}", tr!(ui, "board.members")),
            None,
        ),
        (
            "board-section-setup",
            BoardSection::Setup,
            tr!(ui, "board.setup").to_owned(),
            None,
        ),
    ];
    for (key, section, label, badge) in tabs {
        let active = section == board.section;
        let mut tab_el = button(ui, row())
            .key(key)
            .role("tab")
            .label(label.clone())
            .checked(active)
            .h(28.)
            .px(8.)
            .gap(5.)
            .min_w(0.)
            .center()
            .radius(6.)
            .fill(if active {
                ui.raised
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(ui.foreground.alpha(0.06))
            .on_press(move |s: &mut AppState| s.board_select_section(section))
            .child(
                text(label)
                    .font(label_font(12.2, if active { 620. } else { 510. }))
                    .color(if active { ui.foreground } else { ui.muted })
                    .min_w(0.)
                    .truncate_fade(),
            );
        if let Some(n) = badge {
            tab_el = tab_el.child(dot(ui.accent).shrink_by(0.)).child(
                text(super::chrome::badge_count_text(n))
                    .font(label_font(11.5, 640.).mono())
                    .color(ui.foreground)
                    .nowrap(),
            );
        }
        bar = bar.child(tab_el);
    }

    let managing = board.section == BoardSection::Manage;
    bar.child(el().grow(1.))
        .child(
            glyph_button(
                ui,
                "board-refresh",
                tr!(ui, "board.refresh"),
                &REFRESH,
                |s, _| s.refresh_workspace_board(),
            )
            .disabled(board.busy || board.loading),
        )
        .child(
            glyph_button(
                ui,
                "board-more",
                tr!(ui, "board.manage"),
                &SLIDERS,
                move |s, _| {
                    s.board_select_section(if managing {
                        BoardSection::Discussion
                    } else {
                        BoardSection::Manage
                    })
                },
            )
            .checked(managing),
        )
}

#[cfg(unix)]
fn management(ui: &Ui, state: &AppState, snap: &BoardSnapshot) -> El {
    let mut actions = row().w_full().center_y().flex_wrap().gap(6.);
    actions = if snap.lifecycle == BoardLifecycle::Active {
        actions.child(small_action_button(
            ui,
            "board-pause",
            tr!(ui, "board.pause"),
            &PAUSE,
            false,
            |s, _| s.board_control_action(BoardControlAction::Pause),
        ))
    } else {
        actions.child(small_action_button(
            ui,
            "board-resume",
            tr!(ui, "board.resume"),
            &PLAY,
            false,
            |s, _| s.board_control_action(BoardControlAction::Resume),
        ))
    };
    if snap.lifecycle != BoardLifecycle::Done {
        actions = actions.child(small_action_button(
            ui,
            "board-done",
            tr!(ui, "board.markDone"),
            &CHECK_CIRCLE,
            false,
            |s, _| s.board_control_action(BoardControlAction::Done),
        ));
    }
    let page_id = state.board_ui.page_id.clone();
    let mut group = col()
        .w_full()
        .gap(14.)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text(tr!(ui, "board.manage"))
                        .font(label_font(15., 640.))
                        .color(ui.foreground)
                        .grow(1.),
                )
                .child(lifecycle_badge(ui, snap.lifecycle)),
        )
        .child(actions)
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(6.)
                .child(small_action_button(
                    ui,
                    "board-copy-md",
                    tr!(ui, "board.copyMarkdown"),
                    &COPY,
                    false,
                    |s, _| s.board_copy_markdown(None),
                ))
                .child(small_action_button(
                    ui,
                    "board-export-save",
                    tr!(ui, "board.exportMarkdown"),
                    &IMPORT,
                    false,
                    |s, tx| open_export_dialog(s, tx, None),
                )),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(6.)
                .child(small_action_button(
                    ui,
                    "board-archive",
                    tr!(ui, "board.archive"),
                    &ARCHIVE,
                    false,
                    |s, tx| {
                        s.board_request_archive();
                        tx.scroll_into_view("board-archive-confirm");
                    },
                ))
                .child(small_action_button(
                    ui,
                    "board-clear",
                    tr!(ui, "board.clear"),
                    &TRASH,
                    true,
                    |s, tx| {
                        s.board_request_clear();
                        tx.scroll_into_view("board-clear-confirm");
                    },
                )),
        );
    if !page_id.is_empty() {
        group = group
            .child(el().w_full().h(1.).fill(ui.hairline))
            .child(small_action_button(
                ui,
                "board-disable-workspace",
                tr!(ui, "board.disableBoard"),
                &CLOSE,
                false,
                move |s, _| {
                    s.set_workspace_blackboard_enabled(&page_id, false);
                    s.acknowledge(tr!("board.disableBoardDone"));
                },
            ));
    }
    if !snap.archives.is_empty() {
        let mut archives = col().key("board-archives-section").w_full().gap(6.).child(
            text(tr!(
                ui,
                "board.archivesHeading",
                count = snap.archives.len()
            ))
            .font(label_font(12.5, 610.))
            .color(ui.muted),
        );
        for archive in &snap.archives {
            archives = archives.child(archive_row(ui, archive));
        }
        group = group.child(archives);
    }
    group
}

/// Sticky non-scrolling bar pinned above the message feed for `For me` (`Pending | All @me`
/// + one-click `Mark all read`) and member-filtered discussions.
#[cfg(unix)]
fn feed_header(ui: &Ui, state: &AppState, snap: &BoardSnapshot, pad_x: f32) -> Option<El> {
    let board = &state.board_ui;
    let inbox = board.section == BoardSection::Inbox;
    let filtered_member = board.section == BoardSection::Discussion && board.participant.is_some();
    if !inbox && !filtered_member {
        return None;
    }
    let read_only = snap.lifecycle == BoardLifecycle::Done;
    let unread_loaded = snap
        .messages
        .iter()
        .filter(|m| m.unread_for("human"))
        .count();
    let total_mentions = snap.messages.iter().filter(|m| m.in_inbox("human")).count();

    let mut intro = row()
        .key("board-messages-header")
        .w_full()
        .px(pad_x)
        .pt(10.)
        .pb(8.)
        .center_y()
        .gap(8.)
        .shrink_by(0.)
        .border_sides([0., 0., 1., 0.], ui.hairline.alpha(0.6));
    if let Some(name) = &board.participant {
        intro = intro
            .child(small_action_button(
                ui,
                "board-member-clear",
                &tr!(ui, "board.byMember", name = name),
                &CLOSE,
                false,
                |s, _| s.board_select_section(BoardSection::Discussion),
            ))
            .child(el().grow(1.));
    } else {
        let filter_tab = |key: &'static str, label: String, show_all: bool| {
            let active = board.inbox_show_all == show_all;
            button(ui, row())
                .key(key)
                .role("tab")
                .checked(active)
                .label(label.clone())
                .h(26.)
                .px(10.)
                .center()
                .radius(6.)
                .shrink_by(0.)
                .fill(if active {
                    ui.raised
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(ui.foreground.alpha(0.06))
                .on_press(move |s: &mut AppState| s.board_set_inbox_show_all(show_all))
                .child(
                    text(label)
                        .font(label_font(12., if active { 620. } else { 500. }))
                        .color(if active { ui.foreground } else { ui.muted })
                        .nowrap(),
                )
        };
        let pending_count = snap.human_unread.unwrap_or(unread_loaded);
        let pending_label = if pending_count > 0 {
            format!("{} {pending_count}", tr!(ui, "board.inboxPending"))
        } else {
            tr!(ui, "board.inboxPending").to_owned()
        };
        let all_label = if total_mentions > 0 {
            format!("{} {total_mentions}", tr!(ui, "board.inboxAllMentions"))
        } else {
            tr!(ui, "board.inboxAllMentions").to_owned()
        };
        intro = intro
            .child(
                row()
                    .key("board-inbox-filter")
                    .h(30.)
                    .px(2.)
                    .gap(2.)
                    .center_y()
                    .radius(8.)
                    .fill(ui.field_bg)
                    .border(1., ui.hairline)
                    .shrink_by(0.)
                    .child(filter_tab(
                        "board-inbox-filter-unread",
                        pending_label,
                        false,
                    ))
                    .child(filter_tab("board-inbox-filter-all", all_label, true)),
            )
            .child(el().grow(1.));
        if !read_only && unread_loaded > 0 {
            let any_pending = snap
                .messages
                .iter()
                .any(|m| m.unread_for("human") && board.pending_acks.contains(&m.seq));
            intro = intro.child(
                small_action_button(
                    ui,
                    "board-inbox-ack-all",
                    tr!(ui, "board.markAllRead"),
                    &CHECK_CHECK,
                    false,
                    |s, _| s.board_ack_all_inbox(),
                )
                .disabled(any_pending),
            );
        }
    }
    Some(intro)
}

#[cfg(unix)]
fn feed(ui: &Ui, state: &AppState, snap: &BoardSnapshot, archived: bool) -> El {
    let board = &state.board_ui;
    let inbox = board.section == BoardSection::Inbox;
    let total_mentions = snap.messages.iter().filter(|m| m.in_inbox("human")).count();
    let mut list = col().key("board-messages-section").w_full().gap(2.);

    // Lookup map for direct `#seq` reference quote previews and reverse backlinks.
    let by_seq: HashMap<u64, &BoardMessageView> =
        snap.messages.iter().map(|m| (m.seq, m)).collect();
    let mut cited_by: HashMap<u64, Vec<u64>> = HashMap::new();
    for m in &snap.messages {
        let mut targets = Vec::new();
        if let Some(r) = m.reply_to {
            targets.push(r);
        }
        for r in &m.refs {
            if let Some(n) = r.strip_prefix('#').and_then(|s| s.parse::<u64>().ok())
                && !targets.contains(&n)
            {
                targets.push(n);
            }
        }
        for target in targets {
            cited_by.entry(target).or_default().push(m.seq);
        }
    }

    let participant = board.participant.as_ref().and_then(|name| {
        snap.members
            .iter()
            .find(|m| m.handle.eq_ignore_ascii_case(name))?
            .session_id
            .as_deref()
    });
    let messages: Vec<_> =
        snap.messages
            .iter()
            .filter(|m| {
                let matches_inbox = if !inbox {
                    true
                } else if board.inbox_show_all {
                    m.in_inbox("human")
                } else {
                    m.in_inbox("human")
                        && (m.unread_for("human") || board.inbox_session_acked.contains(&m.seq))
                };
                matches_inbox
                    && board.participant.as_ref().is_none_or(|name| {
                        let from = match (participant, m.session_id.as_deref()) {
                            (Some(id), Some(author)) => id == author,
                            _ => m.from.eq_ignore_ascii_case(name),
                        };
                        from || m.to.iter().any(|h| {
                            match (participant, m.recipient_sessions.get(h)) {
                                (Some(id), Some(target)) => id == target.to_string(),
                                _ => h.eq_ignore_ascii_case(name),
                            }
                        })
                    })
            })
            .collect();

    let end = board.through.map_or(messages.len(), |seq| {
        messages.partition_point(|m| m.seq <= seq)
    });
    let start = end.saturating_sub(BOARD_PAGE_SIZE);

    let older = start
        .checked_sub(1)
        .and_then(|idx| messages.get(idx))
        .map(|m| m.seq)
        .or_else(|| {
            if !archived && snap.total_messages > snap.messages.len() {
                snap.messages.first().map(|m| m.seq.saturating_sub(1))
            } else {
                None
            }
        });
    if let Some(older) = older {
        list = list.child(
            small_action_button(
                ui,
                "board-earlier",
                if board.loading {
                    tr!(ui, "board.loading")
                } else {
                    tr!(ui, "board.loadEarlier")
                },
                &UP,
                false,
                move |s, tx| {
                    s.board_page_through(Some(older));
                    tx.scroll_into_view("board-messages-section");
                },
            )
            .disabled(board.loading || board.busy),
        );
    }

    let page_slice = &messages[start..end];
    let slice_len = page_slice.len();
    for (idx, msg) in page_slice.iter().enumerate() {
        let unread = !archived && snap.human_unread.is_some() && msg.unread_for("human");
        let expanded = state.board_message_expanded(msg, unread);
        let backlinks = cited_by.get(&msg.seq).map(Vec::as_slice).unwrap_or(&[]);
        list = list.child(message_row(
            ui,
            state,
            msg,
            &by_seq,
            backlinks,
            idx == 0,
            idx + 1 == slice_len,
            expanded,
            archived || snap.lifecycle == BoardLifecycle::Done,
            unread,
        ));
    }

    if end < messages.len() {
        let remaining = messages.len() - end;
        let newer = (remaining > BOARD_PAGE_SIZE).then(|| messages[end + BOARD_PAGE_SIZE - 1].seq);
        list = list.child(small_action_button(
            ui,
            "board-newer",
            tr!(ui, "board.loadNewer"),
            &DOWN,
            false,
            move |s, tx| {
                s.board_page_through(newer);
                tx.scroll_into_view("board-messages-section");
            },
        ));
    } else if messages.is_empty() {
        if inbox && !board.inbox_show_all {
            let mut empty_card = col()
                .key("board-empty-messages")
                .w_full()
                .px(16.)
                .py(22.)
                .gap(8.)
                .radius(10.)
                .fill(ui.field_bg)
                .border(1., ui.hairline)
                .child(
                    row()
                        .center_y()
                        .gap(7.)
                        .child(symbol(&CHECK_CHECK, 15., ui.online.alpha(0.85)).shrink_by(0.))
                        .child(
                            text(tr!(ui, "board.inboxCaughtUp"))
                                .font(label_font(13.5, 620.))
                                .color(ui.foreground)
                                .nowrap(),
                        ),
                )
                .child(hint(ui, tr!(ui, "board.inboxCaughtUpHint")));
            if total_mentions > 0 {
                empty_card = empty_card.child(row().pt(2.).child(small_action_button(
                    ui,
                    "board-inbox-view-all",
                    &format!(
                        "{} ({total_mentions})",
                        tr!(ui, "board.inboxViewAllMentions")
                    ),
                    &MESSAGE_SQUARE,
                    false,
                    |s, _| s.board_set_inbox_show_all(true),
                )));
            }
            list = list.child(empty_card);
        } else {
            let empty = if inbox {
                tr!(ui, "board.emptyInbox")
            } else if board.participant.is_some() || archived {
                tr!(ui, "board.emptyFilter")
            } else {
                tr!(ui, "board.emptyMessages")
            };
            list = list.child(hint(ui, empty).key("board-empty-messages").py(18.));
        }
    }
    list
}

#[cfg(unix)]
fn confirmations(ui: &Ui, state: &AppState, mut scroll: El) -> El {
    let board = &state.board_ui;
    let read_only = board.viewing_archive.is_some();
    if read_only {
        scroll = scroll.child(
            col()
                .key("board-archive-banner")
                .w_full()
                .px(12.)
                .py(10.)
                .gap(7.)
                .radius(8.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .child(
                    text(tr!(ui, "board.archiveReadOnlyHint"))
                        .font(label_font(12.5, 500.))
                        .color(ui.foreground)
                        .w_full()
                        .wrap_anywhere(),
                ),
        );
    }

    if board.confirm_archive && !read_only {
        scroll = scroll.child(
            col()
                .key("board-archive-confirm")
                .w_full()
                .px(12.)
                .py(11.)
                .gap(8.)
                .radius(8.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .child(
                    text(tr!(ui, "board.archiveConfirm"))
                        .font(label_font(12.5, 580.))
                        .color(ui.foreground)
                        .w_full()
                        .wrap_anywhere(),
                )
                .child(
                    text_input(&board.archive_label, label_font(12.5, 500.).mono())
                        .key("board-archive-label")
                        .label(tr!(ui, "board.archiveLabelPlaceholder"))
                        .placeholder(tr!(ui, "board.archiveLabelPlaceholder"), ui.muted)
                        .single_line()
                        .w_full()
                        .h(32.)
                        .px(9.)
                        .py(4.)
                        .radius(6.)
                        .fill(ui.panel_bg)
                        .border(1., ui.border)
                        .color(ui.foreground)
                        .on_edit(|s: &mut AppState| s.board_archive_label_field()),
                )
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .flex_wrap()
                        .gap(6.)
                        .child(
                            button(ui, row())
                                .key("board-archive-keep-locked")
                                .role("checkbox")
                                .checked(board.archive_keep_locked)
                                .label(tr!(ui, "board.keepLocked"))
                                .h(28.)
                                .px(9.)
                                .gap(5.)
                                .center_y()
                                .radius(6.)
                                .fill(if board.archive_keep_locked {
                                    ui.raised
                                } else {
                                    ui.foreground.alpha(0.04)
                                })
                                .border(
                                    1.,
                                    if board.archive_keep_locked {
                                        ui.border
                                    } else {
                                        ui.hairline
                                    },
                                )
                                .on_press(|s: &mut AppState| s.board_toggle_archive_keep_locked())
                                .child(symbol(
                                    &SHIELD_CHECK,
                                    13.,
                                    if board.archive_keep_locked {
                                        ui.foreground
                                    } else {
                                        ui.muted
                                    },
                                ))
                                .child(
                                    text(tr!(ui, "board.keepLocked"))
                                        .font(label_font(12., 560.))
                                        .color(if board.archive_keep_locked {
                                            ui.foreground
                                        } else {
                                            ui.muted
                                        })
                                        .nowrap(),
                                ),
                        )
                        .child(el().grow(1.))
                        .child(
                            text_button(
                                ui,
                                "board-archive-cancel",
                                tr!(ui, "form.cancel"),
                                false,
                                |s, _| s.board_cancel_archive(),
                            )
                            .h(28.)
                            .px(10.),
                        )
                        .child(
                            text_button(
                                ui,
                                "board-archive-confirm-btn",
                                tr!(ui, "board.archiveAndReset"),
                                true,
                                |s, _| s.board_confirm_archive(),
                            )
                            .h(28.)
                            .px(12.),
                        ),
                ),
        );
    }

    if board.confirm_clear && !read_only {
        scroll = scroll.child(
            row()
                .key("board-clear-confirm")
                .w_full()
                .px(12.)
                .py(11.)
                .gap(8.)
                .center_y()
                .radius(8.)
                .fill(ui.danger.alpha(0.10))
                .border(1., ui.danger.alpha(0.38))
                .child(
                    text(tr!(ui, "board.clearConfirm"))
                        .font(label_font(12.5, 540.))
                        .color(ui.foreground)
                        .grow(1.)
                        .min_w(0.)
                        .wrap_anywhere(),
                )
                .child(
                    text_button(
                        ui,
                        "board-clear-cancel",
                        tr!(ui, "form.cancel"),
                        false,
                        |s, _| s.board_cancel_clear(),
                    )
                    .h(28.)
                    .px(10.),
                )
                .child(
                    button(ui, row())
                        .key("board-clear-confirm-btn")
                        .role("button")
                        .label(tr!(ui, "board.clear"))
                        .h(28.)
                        .px(12.)
                        .center()
                        .radius(6.)
                        .fill(ui.danger)
                        .on_press(|s: &mut AppState| s.board_confirm_clear())
                        .child(
                            text(tr!(ui, "board.clear"))
                                .font(label_font(12., 620.))
                                .color(rune::Color::WHITE)
                                .nowrap(),
                        ),
                ),
        );
    }

    scroll
}

pub(super) fn workspace_board_view(ui: &Ui, state: &AppState, panel_width: f32) -> El {
    #[cfg(not(unix))]
    {
        let _ = (state, panel_width);
        col()
            .key("workspace-board-unsupported")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .px(18.)
            .py(18.)
            .child(
                text(tr!(ui, "board.unixOnly"))
                    .font(label_font(13., 480.))
                    .color(ui.muted)
                    .w_full()
                    .wrap_anywhere(),
            )
    }

    #[cfg(unix)]
    {
        let board = &state.board_ui;
        let read_only = board.viewing_archive.is_some();
        let show_nav_rail = panel_width >= NAV_RAIL_MIN_WIDTH && !read_only;
        let main_width = if show_nav_rail {
            (panel_width - NAV_RAIL_WIDTH).max(320.)
        } else {
            panel_width
        };
        let pad_x = centered_margin(main_width);
        let container_height = if board.board_panel_height > 1.0 {
            board.board_panel_height
        } else {
            (ui.panel.height - 120.0).max(200.0)
        };
        let roster = board
            .snapshot
            .as_ref()
            .filter(|_| !read_only)
            .map(|snap| collect_board_roster(state, snap))
            .unwrap_or_default();

        let root = col()
            .key("workspace-board-tab")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .on_layout(|s: &mut AppState, r| {
                s.board_ui.board_panel_height = r[3];
            });

        let Some(snap) = &board.snapshot else {
            let mut empty_scroll = col()
                .key("workspace-board-scroll-loading")
                .scroll(rune::ScrollSpec::default())
                .min_h(0.)
                .grow(1.)
                .w_full()
                .px(pad_x)
                .py(12.)
                .gap(10.);
            if board.retry_at.is_some() {
                empty_scroll = empty_scroll
                    .child(hint(ui, tr!(ui, "board.reconnecting")).key("board-reconnecting"));
            }
            if let Some(err) = &board.error {
                empty_scroll = empty_scroll.child(super::error_strip::inline(
                    ui,
                    "board-error",
                    err,
                    Some("board-error-copy".into()),
                ));
            }
            return root
                .child(
                    row()
                        .w_full()
                        .shrink_by(0.)
                        .px(pad_x)
                        .h(42.)
                        .center_y()
                        .child(
                            text(if board.loading {
                                tr!(ui, "board.loading")
                            } else {
                                tr!(ui, "board.tabTitle")
                            })
                            .font(label_font(13., 540.))
                            .color(ui.muted)
                            .grow(1.),
                        )
                        .child(glyph_button(
                            ui,
                            "board-refresh",
                            tr!(ui, "board.refresh"),
                            &REFRESH,
                            |s, _| s.refresh_workspace_board(),
                        )),
                )
                .child(empty_scroll);
        };

        let is_live_feed = !read_only
            && matches!(
                board.section,
                BoardSection::Discussion | BoardSection::Inbox
            );
        let scroll_spec = if is_live_feed && board.through.is_none() {
            rune::ScrollSpec::stick_bottom()
        } else {
            rune::ScrollSpec::default()
        };

        let mut main_col = col().key("board-main-column").min_w(0.).min_h(0.).grow(1.);
        if !read_only && let Some(header) = feed_header(ui, state, snap, pad_x) {
            main_col = main_col.child(header);
        }
        let mut scroll = col()
            .key(format!(
                "workspace-board-scroll-{:?}-{}",
                board.section,
                board.viewing_archive.as_deref().unwrap_or("live")
            ))
            .scroll(scroll_spec)
            .min_h(0.)
            .grow(1.)
            .w_full()
            .px(pad_x)
            .py(if container_height < 340. { 6. } else { 14. })
            .gap(10.);
        if board.retry_at.is_some() {
            scroll =
                scroll.child(hint(ui, tr!(ui, "board.reconnecting")).key("board-reconnecting"));
        }
        if let Some(err) = &board.error {
            scroll = scroll.child(super::error_strip::inline(
                ui,
                "board-error",
                err,
                Some("board-error-copy".into()),
            ));
        }

        let mut task_footer = None;
        if read_only {
            scroll = confirmations(ui, state, scroll);
            if snap.task.is_some() {
                scroll = scroll.child(task_detail(ui, state, snap, true));
            }
            scroll = scroll.child(feed(ui, state, snap, true));
        } else {
            scroll = match board.section {
                BoardSection::Discussion | BoardSection::Inbox => {
                    scroll.child(feed(ui, state, snap, false))
                }
                BoardSection::Members => scroll.child(roster_card(ui, state, &roster)),
                BoardSection::Task => {
                    if let Some(draft) = &board.task_draft {
                        let (form, actions) =
                            task_editor(ui, state, draft, snap, &roster, pad_x, container_height);
                        task_footer = Some(actions);
                        scroll.child(form)
                    } else {
                        scroll.child(task_detail(ui, state, snap, false))
                    }
                }
                BoardSection::Setup => scroll.child(setup(ui)),
                BoardSection::Manage => {
                    confirmations(ui, state, scroll).child(management(ui, state, snap))
                }
            };
        }

        main_col = main_col.child(scroll);
        if let Some(actions) = task_footer {
            main_col = main_col.child(actions);
        }
        if is_live_feed && snap.lifecycle != BoardLifecycle::Done {
            main_col = main_col.child(composer_footer(
                ui,
                state,
                &roster,
                main_width,
                container_height,
            ));
        }

        if show_nav_rail {
            root.child(
                row()
                    .key("board-two-column")
                    .w_full()
                    .min_h(0.)
                    .grow(1.)
                    .child(board_nav_rail(ui, state, snap, roster.len()))
                    .child(main_col),
            )
        } else {
            root.child(board_compact_toolbar(ui, state, snap, roster.len(), pad_x))
                .child(main_col)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::summary_redundant_with_body;

    #[test]
    fn truncated_and_derived_summaries_do_not_duplicate_body() {
        let long_zh = "我现在的问题是：你们现在的主线设计是什么样的？也就是说，你们的科学问题是什么？具体的实验方法又是什么？";
        let truncated_zh = "我现在的问题是：你们现在的主线设计是什么样的？也就是说，你们的科学问题是什么？具体的实验方...";
        assert!(summary_redundant_with_body(long_zh, truncated_zh));
        assert!(summary_redundant_with_body(
            "**结论**：已完成重构，详情如下\n- 项 1",
            "**结论**：已完成..."
        ));
        assert!(summary_redundant_with_body(
            "# 发布前体验验收\n- [x] 文件收发",
            "Task · 发布前体验验收"
        ));
        assert!(!summary_redundant_with_body(
            "### 核查结论\n- [x] 全部通过",
            "已完成窄窗布局核查，请确认是否按当前方案发布。"
        ));
    }
}
