//! Workspace Blackboard tab inside the Overview right-side Workspace Inspector.
//!
//! Pure UI projection: reads `AppState::board_ui` and dispatches all daemon operations
//! through `AppState` methods in `src/board.rs` (zero direct I/O or daemon Client calls).

use super::*;

#[cfg(unix)]
use retty_daemon::{BoardControlAction, BoardLifecycle, BoardMessageView, BoardSnapshot};

#[cfg(unix)]
use crate::board::{BOARD_PAGE_SIZE, BoardSection};
#[cfg(unix)]
use retty_daemon::{BoardActivity, BoardMemberStatus};

#[cfg(unix)]
struct RosterEntry {
    handle: String,
    online: bool,
    waiting: bool,
    status: Option<BoardMemberStatus>,
    recent: Option<String>,
}

#[cfg(unix)]
fn collect_board_roster(state: &AppState, snap: &BoardSnapshot) -> Vec<RosterEntry> {
    let mut seen = std::collections::HashSet::new();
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
                .find(|m| !m.to.is_empty() && m.session_id.as_deref() == Some(id))
                .map(|m| format!("#{} {}", m.seq, m.summary))
        });
        out.push(RosterEntry {
            handle: member.handle.clone(),
            online: member.online,
            waiting: member.waiting,
            status: member.status.clone(),
            recent,
        });
    }
    for handle in state.workspace_terminal_handles(&state.board_ui.page_id, &snap.members) {
        if seen.insert(handle.to_ascii_lowercase()) {
            out.push(RosterEntry {
                handle,
                online: false,
                waiting: false,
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
fn roster_card(ui: &Ui, state: &AppState, roster: &[RosterEntry]) -> El {
    let mut list = col().key("board-roster").w_full().gap(7.);
    if roster.is_empty() {
        return list.child(hint(ui, tr!(ui, "board.noMembers")));
    }
    for member in roster {
        let handle = member.handle.clone();
        let filter = handle.clone();
        let targeted = composer_targets_handle(&state.board_ui.composer_to.text, &handle);
        let (activity, tone) = match member.status.as_ref().map(|s| s.state) {
            Some(BoardActivity::Working) => (tr!(ui, "board.workWorking"), ui.accent),
            Some(BoardActivity::Review) => (tr!(ui, "board.workReview"), ui.accent),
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
            format!("@{handle}  ·  {agent}")
        };
        let mut top = row()
            .w_full()
            .center_y()
            .gap(6.)
            .child(dot(if member.online { ui.online } else { ui.muted }).shrink_by(0.))
            .child(
                text(title.clone())
                    .key(format!("board-agent-{handle}"))
                    .font(label_font(13., 620.))
                    .color(ui.foreground)
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade()
                    .help(title.clone()),
            )
            .child(
                text(activity)
                    .key(format!("board-activity-{handle}"))
                    .font(label_font(11.5, 580.))
                    .color(tone)
                    .nowrap(),
            );
        if member.waiting {
            top = top.child(
                text(presence)
                    .key(format!("board-listening-{handle}"))
                    .font(label_font(11., 500.))
                    .color(ui.muted)
                    .nowrap(),
            );
        }
        let action = tr!(ui, "board.addressMember", name = &handle);
        let history = tr!(ui, "board.byMember", name = &handle);
        let allow_send = state
            .board_ui
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.lifecycle != BoardLifecycle::Done);
        let mut actions = row()
            .w_full()
            .center_y()
            .gap(6.)
            .child(
                small_action_button(
                    ui,
                    format!("board-filter-{handle}"),
                    tr!(ui, "board.related"),
                    &FIND,
                    false,
                    move |s, _| s.board_filter_member(&filter),
                )
                .help(history),
            )
            .child(el().grow(1.));
        if allow_send {
            actions = actions.child(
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
        list = list.child(
            col()
                .key(format!("board-roster-card-{}", member.handle))
                .w_full()
                .gap(7.)
                .px(10.)
                .py(10.)
                .radius(8.)
                .fill(if targeted {
                    ui.accent.alpha(0.08)
                } else {
                    ui.foreground.alpha(0.035)
                })
                .label(format!("{title} · {presence} · {activity} · {task}"))
                .child(top)
                .child(
                    text(task)
                        .key(format!("board-task-{}", member.handle))
                        .font(label_font(12.5, 480.))
                        .color(if member.status.is_some() {
                            ui.body
                        } else {
                            ui.muted
                        })
                        .w_full()
                        .wrap_anywhere(),
                )
                .child(actions),
        );
    }
    list.child(hint(ui, tr!(ui, "board.reportHint"))).child(
        text("retty board status --agent NAME --task TASK")
            .font(label_font(11.5, 500.).mono())
            .color(ui.muted)
            .w_full()
            .wrap_anywhere(),
    )
}

#[cfg(unix)]
fn hint(ui: &Ui, label: &str) -> El {
    text(label.to_owned())
        .font(label_font(12., 480.))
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
        .h(22.)
        .px(8.)
        .gap(5.)
        .center_y()
        .radius(11.)
        .fill(color.alpha(0.14))
        .shrink_by(0.)
        .child(dot(color).shrink_by(0.))
        .child(
            text(label)
                .font(label_font(11.5, 620.))
                .color(color)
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
    let fg = if danger { ui.danger } else { ui.muted };
    button(ui, row())
        .key(key.into())
        .role("button")
        .label(label)
        .h(26.)
        .px(8.)
        .gap(4.)
        .center_y()
        .radius(6.)
        .shrink_by(0.)
        .fill(ui.foreground.alpha(0.04))
        .hover(if danger {
            ui.danger.alpha(0.14)
        } else {
            ui.foreground.alpha(0.09)
        })
        .on_press(on_press)
        .child(symbol(icon, 12.5, fg).shrink_by(0.))
        .child(
            text(label.to_owned())
                .font(label_font(11.5, 560.))
                .color(fg)
                .nowrap(),
        )
}

#[cfg(unix)]
fn task_strip(ui: &Ui, state: &AppState, snap: &BoardSnapshot) -> El {
    let board = &state.board_ui;
    let title = if board.task_draft.is_some() {
        tr!(ui, "board.taskDraft")
    } else if let Some(task) = &snap.task {
        task.body
            .lines()
            .map(|line| line.trim().trim_start_matches(['#', '*', '-', ' ']))
            .find(|line| !line.is_empty())
            .unwrap_or(tr!(ui, "board.task"))
    } else {
        tr!(ui, "board.newTask")
    };
    let mut open = button(ui, row())
        .key("board-task-preview")
        .role("button")
        .label(title.to_owned())
        .help(tr!(ui, "board.openTask"))
        .h(27.)
        .min_w(0.)
        .grow(1.)
        .center_y()
        .gap(6.)
        .radius(5.)
        .hover(ui.foreground.alpha(0.05))
        .on_press(|s: &mut AppState, tx: &mut Tx| s.board_open_task(tx))
        .child(symbol(&PIN, 13., ui.accent).shrink_by(0.));
    if snap.task.is_some() && board.task_draft.is_none() {
        open = open.child(
            text(tr!(ui, "board.task"))
                .font(label_font(12., 630.))
                .color(ui.accent)
                .nowrap(),
        );
    }
    row()
        .key("board-task-strip")
        .w_full()
        .h(34.)
        .shrink_by(0.)
        .px(12.)
        .center_y()
        .gap(6.)
        .border_sides([0., 0., 1., 0.], ui.hairline)
        .child(
            open.child(
                text(title.to_owned())
                    .font(label_font(12., 540.))
                    .color(ui.body)
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade(),
            )
            .child(symbol(&RIGHT, 12., ui.muted).shrink_by(0.)),
        )
        .child(lifecycle_badge(ui, snap.lifecycle))
}

#[cfg(unix)]
fn task_detail(ui: &Ui, state: &AppState, snap: &BoardSnapshot, read_only: bool) -> El {
    let Some(task) = &snap.task else {
        return col()
            .key("board-task-empty")
            .w_full()
            .gap(10.)
            .child(hint(ui, tr!(ui, "board.taskRemoved")))
            .child(small_action_button(
                ui,
                "board-new-task",
                tr!(ui, "board.newTask"),
                &PLUS,
                false,
                |s, tx| s.board_open_task(tx),
            ));
    };
    let mut header = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(
            symbol(
                if task.locked { &SHIELD_CHECK } else { &PIN },
                14.,
                ui.accent,
            )
            .shrink_by(0.),
        )
        .child(
            text(tr!(ui, "board.task"))
                .font(label_font(13., 650.))
                .color(ui.foreground)
                .nowrap(),
        )
        .child(
            text(format!("r{} · @{}", task.rev, task.updated_by))
                .font(label_font(11.5, 480.))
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
            small_action_button(
                ui,
                "board-task-edit",
                tr!(ui, "board.editTask"),
                &EDIT,
                false,
                |s, tx| {
                    s.board_edit_task();
                    tx.focus("board-task-body", false);
                },
            )
            .disabled(state.board_ui.busy),
        );
    }
    let mut card = col()
        .key("board-task-card")
        .w_full()
        .gap(10.)
        .px(10.)
        .py(10.)
        .fill(ui.foreground.alpha(0.035))
        .radius(8.)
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

/// A field with a fixed height needs its own scroll viewport. Otherwise
/// multiline text paints outside the field over the controls beneath it.
#[cfg(unix)]
fn board_text_area(ui: &Ui, key: &'static str, height: f32, field: El) -> El {
    col()
        .key(key)
        .h(height)
        .min_w(0.)
        .shrink_by(0.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .clip_rounded(6.)
        .scroll(rune::ScrollSpec::default())
        .child(
            field
                .w_full()
                .min_h(height - 2.)
                .shrink_by(0.)
                .px(9.)
                .py(6.)
                .color(ui.foreground)
                .wrap_anywhere()
                .reveal_caret_on_focus(true)
                .return_inserts_newline(true),
        )
}

#[cfg(unix)]
fn task_editor(
    ui: &Ui,
    state: &AppState,
    draft: &crate::board::BoardTaskDraft,
    snap: &BoardSnapshot,
    roster: &[RosterEntry],
) -> (El, El) {
    let compact = ui.panel.height < 535.;
    let dispatch = !draft.to.text.trim().is_empty();
    let stale = draft.epoch != snap.epoch
        || snap.task.as_ref().map_or(0, |task| task.rev) != draft.expect_rev;
    let locked_edit = snap
        .task
        .as_ref()
        .is_some_and(|t| t.locked && draft.locked && t.body != draft.body.text.trim());
    let mut editor = col()
        .key("board-task-editor")
        .w_full()
        .gap(if compact { 4. } else { 8. })
        .child(
            row()
                .key("board-task-heading")
                .w_full()
                .center_y()
                .gap(6.)
                .child(symbol(&PIN, 14., ui.accent).shrink_by(0.))
                .child(
                    text(tr!(ui, "board.task"))
                        .font(label_font(13., 640.))
                        .color(ui.foreground)
                        .grow(1.),
                )
                .child(
                    button(ui, row())
                        .key("board-task-lock")
                        .role("checkbox")
                        .checked(draft.locked)
                        .label(tr!(ui, "board.taskLock"))
                        .h(26.)
                        .px(8.)
                        .gap(5.)
                        .center_y()
                        .radius(6.)
                        .fill(if draft.locked {
                            ui.accent.alpha(0.14)
                        } else {
                            ui.foreground.alpha(0.04)
                        })
                        .on_press(|s: &mut AppState| {
                            if let Some(d) = s.board_ui.task_draft.as_mut() {
                                d.locked = !d.locked;
                            }
                        })
                        .child(symbol(
                            &SHIELD_CHECK,
                            12.5,
                            if draft.locked { ui.accent } else { ui.muted },
                        ))
                        .child(
                            text(tr!(ui, "board.taskLock"))
                                .font(label_font(11.5, 560.))
                                .color(if draft.locked { ui.accent } else { ui.muted })
                                .nowrap(),
                        ),
                ),
        )
        .child(
            board_text_area(
                ui,
                "board-task-body-scroll",
                if compact {
                    61.
                } else {
                    (ui.panel.height - 490.).clamp(136., 320.)
                },
                text_input(&draft.body, label_font(12.5, 460.))
                    .key("board-task-body")
                    .label(tr!(ui, "board.taskBody"))
                    .placeholder(tr!(ui, "board.taskPrompt"), ui.muted)
                    .on_edit(|s: &mut AppState| s.board_task_body_field()),
            )
            .w_full(),
        )
        .child(
            row()
                .key("board-task-target-row")
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text(tr!(ui, "board.taskTo"))
                        .font(label_font(12., 610.))
                        .color(ui.foreground)
                        .nowrap(),
                )
                .child(
                    text_input(&draft.to, label_font(12.5, 500.))
                        .key("board-task-to")
                        .label(tr!(ui, "board.taskTo"))
                        .placeholder(tr!(ui, "board.taskToHint"), ui.muted)
                        .single_line()
                        .min_w(0.)
                        .grow(1.)
                        .h(30.)
                        .px(9.)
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
            .px(12.)
            .py(if compact { 5. } else { 9. })
            .shrink_by(0.)
            .border_sides([1., 0., 0., 0.], ui.hairline)
            .center_y()
            .gap(6.)
            .child(el().grow(1.))
            .child(
                text_button(
                    ui,
                    "board-task-cancel",
                    tr!(ui, "form.cancel"),
                    false,
                    |s, _| s.board_cancel_task_edit(),
                )
                .h(28.)
                .px(10.)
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
                .h(28.)
                .px(12.)
                .disabled(
                    stale
                        || locked_edit
                        || draft.body.text.trim().is_empty()
                        || state.board_ui.busy
                        || (dispatch && snap.lifecycle == BoardLifecycle::Done),
                ),
            ),
    )
}

#[cfg(unix)]
fn setup(ui: &Ui) -> El {
    let prompt = tr!(
        ui,
        "board.setupPrompt",
        command = r#""${RETTY_CLI:-retty}" skill"#
    );
    let copy = prompt.to_owned();
    col()
        .key("board-setup")
        .w_full()
        .gap(10.)
        .child(
            text(tr!(ui, "board.setupTitle"))
                .font(label_font(14., 650.))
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
            .h(30.)
            .px(12.),
        )
        .child(
            text(prompt.to_owned())
                .key("board-standby-prompt")
                .font(label_font(12.5, 470.))
                .w_full()
                .px(10.)
                .py(9.)
                .radius(7.)
                .fill(ui.foreground.alpha(0.045))
                .color(ui.body)
                .wrap_anywhere(),
        )
        .child(hint(ui, tr!(ui, "board.setupDispatch")))
}

#[cfg(unix)]
fn message_card(
    ui: &Ui,
    msg: &BoardMessageView,
    expanded: bool,
    read_only: bool,
    unread: bool,
) -> El {
    let seq = msg.seq;
    let byline = if msg.to.is_empty() {
        format!("@{}", msg.from)
    } else {
        format!("@{} → {}", msg.from, recipient_label(ui, &msg.to.join(",")))
    };
    let marker = if unread {
        row()
            .size(12.5, 12.5)
            .center()
            .child(dot(ui.accent))
            .key(format!("board-unread-{seq}"))
            .label(tr!(ui, "board.unread"))
    } else {
        symbol(if expanded { &DOWN } else { &RIGHT }, 12.5, ui.muted)
    };
    let mut meta = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(marker.shrink_by(0.))
        .child(
            text(format!("#{seq}"))
                .font(label_font(11.5, 640.).mono())
                .color(ui.accent)
                .nowrap(),
        )
        .child(
            text(&byline)
                .font(label_font(12., 580.))
                .color(ui.foreground)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );
    if msg.from.eq_ignore_ascii_case("human") && !msg.read_by.is_empty() {
        let label = if msg.to.len() == 1 && !msg.to[0].eq_ignore_ascii_case("all") {
            tr!(ui, "board.read").to_owned()
        } else {
            tr!(ui, "board.readCount", count = msg.read_by.len())
        };
        meta = meta.child(
            text(label)
                .key(format!("board-read-{seq}"))
                .font(label_font(11., 520.))
                .color(ui.muted)
                .nowrap(),
        );
    }
    if let Some(reply) = msg.reply_to {
        meta = meta.child(
            text(format!("↳ #{reply}"))
                .font(label_font(11., 520.).mono())
                .color(ui.muted)
                .nowrap(),
        );
    }

    let summary_el = if expanded {
        text(msg.summary.clone())
            .font(label_font(12.5, 580.))
            .color(ui.foreground)
            .w_full()
            .wrap_anywhere()
    } else {
        text(msg.summary.clone())
            .font(label_font(12.5, if unread { 580. } else { 480. }))
            .color(if unread { ui.foreground } else { ui.body })
            .w_full()
            .min_w(0.)
            .truncate_fade()
    };

    let mut header = button(ui, col())
        .key(format!("board-msg-toggle-{seq}"))
        .role("button")
        .label(format!("#{seq} {} {}", msg.from, msg.summary))
        .w_full()
        .px(9.)
        .py(9.)
        .gap(4.)
        .radius(8.)
        .fill(rune::Color::TRANSPARENT)
        .hover(ui.foreground.alpha(0.04))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.board_toggle_message(seq);
            tx.scroll_into_view(format!("board-msg-toggle-{seq}"));
        })
        .child(meta);
    if !expanded || msg.body.as_deref().is_none_or(|b| b.trim() != msg.summary) {
        header = header.child(summary_el);
    }

    let mut card = col()
        .key(format!("board-msg-card-{seq}"))
        .w_full()
        .radius(8.)
        .fill(if expanded {
            ui.foreground.alpha(0.045)
        } else {
            ui.foreground.alpha(0.022)
        })
        .border(
            1.,
            if expanded {
                ui.accent.alpha(0.32)
            } else {
                ui.hairline
            },
        )
        .child(header);

    if expanded {
        let mut detail = col()
            .key(format!("board-msg-detail-{seq}"))
            .w_full()
            .px(10.)
            .pb(9.)
            .pt(6.)
            .gap(8.)
            .border_sides([1., 0., 0., 0.], ui.hairline);

        // Receipts can arrive between pointer down and pointer up. Keep this
        // row a single line even with a large audience, so actions never move.
        let mut info = row().w_full().h(17.).center_y().gap(8.);
        if let Some(stamp) = i64::try_from(msg.ts)
            .ok()
            .and_then(chrono::DateTime::from_timestamp_millis)
        {
            info = info.child(
                text(
                    stamp
                        .with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string(),
                )
                .font(label_font(11.5, 480.))
                .color(ui.muted)
                .nowrap()
                .shrink_by(0.),
            );
        }
        if !msg.read_by.is_empty() {
            let names = msg
                .read_by
                .iter()
                .map(|r| format!("@{r}"))
                .collect::<Vec<_>>()
                .join(", ");
            let readers = tr!(ui, "board.readBy", names = names);
            info = info.child(
                text(readers.clone())
                    .key(format!("board-readers-{seq}"))
                    .font(label_font(11.5, 480.))
                    .color(ui.muted)
                    .grow(1.)
                    .min_w(0.)
                    .truncate_fade()
                    .help(readers),
            );
        }
        detail = detail.child(info);
        let references = msg
            .reply_to
            .into_iter()
            .map(|n| format!("#{n}"))
            .chain(msg.refs.iter().cloned());
        for (index, reference) in references.enumerate() {
            let target = reference
                .strip_prefix('#')
                .and_then(|s| s.parse::<u64>().ok());
            let action = if let Some(n) = target {
                tr!(ui, "board.refJump", seq = n)
            } else {
                tr!(ui, "board.refCopy").to_owned()
            };
            let payload = reference.clone();
            detail = detail.child(
                button(ui, row())
                    .key(format!("board-ref-{seq}-{index}"))
                    .role("button")
                    .label(format!("{action} · {reference}"))
                    .help(action)
                    .w_full()
                    .center_y()
                    .gap(6.)
                    .py(4.)
                    .radius(5.)
                    .hover(ui.foreground.alpha(0.06))
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(n) = target {
                            s.board_jump_to(n, tx);
                        } else {
                            tx.copy(payload.clone());
                            s.acknowledge(tr!("board.refCopied"));
                        }
                    })
                    .child(
                        symbol(
                            if target.is_some() { &LINK } else { &DOCUMENT },
                            13.,
                            ui.accent,
                        )
                        .shrink_by(0.),
                    )
                    .child(
                        text(reference)
                            .font(label_font(11.8, 500.).mono())
                            .color(ui.accent)
                            .grow(1.)
                            .min_w(0.)
                            .wrap_anywhere(),
                    )
                    .child(
                        symbol(if target.is_some() { &RIGHT } else { &COPY }, 12., ui.muted)
                            .shrink_by(0.),
                    ),
            );
        }
        if let Some(body) = msg.body.as_deref()
            && !body.trim().is_empty()
        {
            detail = detail.child(super::markdown::render_markdown(
                ui,
                &format!("msg-{seq}"),
                body,
            ));
        }

        let from_reply = msg.from.clone();
        let copy_payload = match msg.body.as_deref().filter(|b| !b.trim().is_empty()) {
            Some(body) if body.trim() != msg.summary => {
                format!("#{seq} [{byline}] {}\n\n{body}", msg.summary)
            }
            _ => format!("#{seq} [{byline}] {}", msg.summary),
        };
        let mut actions = row().w_full().center_y().flex_wrap().gap(6.);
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
        if !read_only {
            actions = actions.child(el().grow(1.)).child(small_action_button(
                ui,
                format!("board-msg-delete-{seq}"),
                tr!(ui, "form.delete"),
                &TRASH,
                true,
                move |s, _| s.board_delete_message(seq),
            ));
        }
        detail = detail.child(actions);
        card = card.child(detail);
    }

    card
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
        .px(8.)
        .py(6.)
        .gap(4.)
        .center_y()
        .radius(8.)
        .fill(ui.foreground.alpha(0.025))
        .border(1., ui.hairline)
        .child(
            button(ui, row())
                .key(format!("board-archive-open-{archive_id}"))
                .role("button")
                .label(archive_id.to_owned())
                .min_w(0.)
                .grow(1.)
                .h(26.)
                .px(4.)
                .gap(6.)
                .center_y()
                .radius(6.)
                .fill(rune::Color::TRANSPARENT)
                .hover(ui.foreground.alpha(0.05))
                .on_press(move |s: &mut AppState| s.board_open_archive(id_open.clone()))
                .child(symbol(&ARCHIVE, 13., ui.accent).shrink_by(0.))
                .child(
                    text(archive_id.to_owned())
                        .font(label_font(11.8, 540.).mono())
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
        tr!(ui, "board.chooseRecipient").to_owned()
    } else if handles.iter().any(|h| h.eq_ignore_ascii_case("all")) {
        tr!(ui, "board.everyone").to_owned()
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
        .w_full()
        .flex_wrap()
        .gap(6.);
    for handle in std::iter::once("all").chain(roster.iter().map(|m| m.handle.as_str())) {
        let active = composer_targets_handle(selected, handle);
        let label = recipient_label(ui, handle);
        let target = handle.to_owned();
        chips = chips.child(
            button(ui, row())
                .key(if assigning {
                    format!("board-assignee-{handle}")
                } else {
                    format!("board-to-chip-{handle}")
                })
                .role("button")
                .label(label.clone())
                .checked(active)
                .h(26.)
                .px(8.)
                .center()
                .radius(6.)
                .shrink_by(0.)
                .fill(if active {
                    ui.accent.alpha(0.15)
                } else {
                    ui.foreground.alpha(0.04)
                })
                .hover(ui.foreground.alpha(0.08))
                .on_press(move |s: &mut AppState| {
                    if assigning {
                        s.board_choose_assignee(&target)
                    } else {
                        s.board_set_recipient(&target)
                    }
                })
                .child(
                    text(label)
                        .font(label_font(12., 550.))
                        .color(if active { ui.accent } else { ui.body })
                        .nowrap(),
                ),
        );
    }
    chips
}

#[cfg(unix)]
fn composer_settings(ui: &Ui, state: &AppState, roster: &[RosterEntry]) -> El {
    let board = &state.board_ui;
    let chips = recipient_chips(ui, &board.composer_to.text, roster, false);
    col()
        .key("board-compose-settings")
        .w_full()
        .gap(8.)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(tr!(ui, "board.toLabel"))
                        .font(label_font(12., 610.))
                        .color(ui.foreground)
                        .grow(1.),
                )
                .child(small_action_button(
                    ui,
                    "board-compose-done",
                    tr!(ui, "board.backToMessages"),
                    &CHECK,
                    false,
                    |s, tx| {
                        s.board_select_section(BoardSection::Discussion);
                        tx.focus("board-composer-body", false);
                    },
                )),
        )
        .child(chips)
        .child(
            text_input(&board.composer_to, label_font(12.5, 500.).mono())
                .key("board-composer-to")
                .label(tr!(ui, "board.toLabel"))
                .placeholder(tr!(ui, "board.toHint"), ui.muted)
                .single_line()
                .w_full()
                .h(30.)
                .px(8.)
                .py(4.)
                .radius(6.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| s.board_composer_to_field()),
        )
        .child(hint(ui, tr!(ui, "board.visibilityHint")))
        .child(
            text(tr!(ui, "board.refsLabel"))
                .font(label_font(12., 610.))
                .color(ui.foreground)
                .pt(4.),
        )
        .child(
            board_text_area(
                ui,
                "board-refs-scroll",
                56.,
                text_input(&board.composer_refs, label_font(12., 480.).mono())
                    .key("board-composer-refs")
                    .label(tr!(ui, "board.refsLabel"))
                    .placeholder(tr!(ui, "board.refsHint"), ui.muted)
                    .on_edit(|s: &mut AppState| s.board_composer_refs_field()),
            )
            .w_full(),
        )
}

#[cfg(unix)]
fn composer_footer(ui: &Ui, state: &AppState) -> El {
    let board = &state.board_ui;
    let compact = ui.panel.height < 535.;
    let options = board.section == BoardSection::Compose;
    let to = recipient_label(ui, &board.composer_to.text);
    let settings = button(ui, row())
        .key("board-compose-options")
        .role("button")
        .checked(options)
        .label(format!("{} {to}", tr!(ui, "board.toLabel")))
        .help(tr!(ui, "board.composeOptions"))
        .min_w(0.)
        .h(24.)
        .center_y()
        .gap(4.)
        .px(5.)
        .radius(6.)
        .fill(ui.accent.alpha(0.10))
        .hover(ui.accent.alpha(0.16))
        .on_press(move |s: &mut AppState| {
            s.board_select_section(if options {
                BoardSection::Discussion
            } else {
                BoardSection::Compose
            })
        })
        .child(
            text(to)
                .font(label_font(12., 580.))
                .color(ui.accent)
                .min_w(0.)
                .truncate_fade(),
        )
        .child(symbol(if options { &DOWN } else { &UP }, 12., ui.accent).shrink_by(0.));
    let mut top = row().w_full().center_y().gap(6.).child(settings);
    if let Some(seq) = board.reply_to {
        top = top.child(
            row()
                .key("board-reply-banner")
                .center_y()
                .gap(3.)
                .child(
                    text(tr!(ui, "board.replyingTo", seq = seq))
                        .font(label_font(11.5, 550.))
                        .color(ui.body)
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
    let ref_count = board
        .composer_refs
        .text
        .lines()
        .filter(|s| !s.trim().is_empty())
        .count();
    if ref_count > 0 {
        top = top.child(
            text(ref_count.to_string())
                .font(label_font(11.5, 600.))
                .color(ui.accent)
                .nowrap(),
        );
    }
    top = top.child(glyph_button(
        ui,
        "board-add-ref",
        tr!(ui, "board.refsLabel"),
        &DOCUMENT,
        |s, tx| {
            s.board_select_section(BoardSection::Compose);
            tx.focus("board-composer-refs", false);
            tx.scroll_into_view("board-composer-refs");
        },
    ));
    let input = board_text_area(
        ui,
        "board-body-scroll",
        if compact { 34. } else { 52. },
        text_input(&board.composer_body, label_font(13., 460.))
            .key("board-composer-body")
            .label(tr!(ui, "board.composerPlaceholder"))
            .placeholder(tr!(ui, "board.composerPlaceholder"), ui.muted)
            .on_edit(|s: &mut AppState| s.board_composer_body_field()),
    )
    .grow(1.)
    .shrink_by(1.);
    let send = text_button(
        ui,
        "board-composer-send",
        tr!(ui, "board.send"),
        true,
        |s, _| s.board_post_message(),
    )
    .h(32.)
    .px(11.)
    .disabled(board.busy || board.loading || board.composer_body.text.trim().is_empty());
    col()
        .key("board-composer")
        .w_full()
        .shrink_by(0.)
        .px(12.)
        .py(if compact { 4. } else { 8. })
        .gap(if compact { 3. } else { 6. })
        .border_sides([1., 0., 0., 0.], ui.hairline)
        .child(top)
        .child(
            row()
                .w_full()
                .gap(7.)
                .child(input)
                .child(col().shrink_by(0.).justify_end().child(send)),
        )
}

#[cfg(unix)]
fn board_toolbar(ui: &Ui, state: &AppState, members: usize) -> El {
    let board = &state.board_ui;
    let mut bar = row()
        .key("board-status-bar")
        .w_full()
        .h(40.)
        .shrink_by(0.)
        .px(10.)
        .gap(3.)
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
                    .font(label_font(12., 610.))
                    .color(ui.accent)
                    .nowrap(),
            )
            .child(
                text(archive.clone())
                    .font(label_font(11.5, 500.).mono())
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
    for (key, section, label) in [
        (
            "board-section-discussion",
            BoardSection::Discussion,
            tr!(ui, "board.discussion").to_owned(),
        ),
        (
            "board-section-inbox",
            BoardSection::Inbox,
            match board.snapshot.as_ref().and_then(|s| s.human_unread) {
                Some(n) if n > 0 => format!(
                    "{} {}",
                    tr!(ui, "board.inbox"),
                    super::chrome::badge_count_text(n)
                ),
                _ => tr!(ui, "board.inbox").to_owned(),
            },
        ),
        (
            "board-section-members",
            BoardSection::Members,
            format!("{} {members}", tr!(ui, "board.members")),
        ),
        (
            "board-section-setup",
            BoardSection::Setup,
            tr!(ui, "board.setup").to_owned(),
        ),
    ] {
        let active = section == board.section
            || (section == BoardSection::Discussion && board.section == BoardSection::Task);
        bar = bar.child(
            button(ui, row())
                .key(key)
                .role("tab")
                .label(label.clone())
                .checked(active)
                .h(27.)
                .px(7.)
                .min_w(0.)
                .center()
                .radius(6.)
                .fill(if active {
                    ui.accent.alpha(0.14)
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(ui.foreground.alpha(0.06))
                .on_press(move |s: &mut AppState| s.board_select_section(section))
                .child(
                    text(label)
                        .font(label_font(12., if active { 630. } else { 520. }))
                        .color(if active { ui.accent } else { ui.body })
                        .min_w(0.)
                        .truncate_fade(),
                ),
        );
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
                &MORE,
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
fn management(ui: &Ui, snap: &BoardSnapshot) -> El {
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
    let mut group = col()
        .w_full()
        .gap(12.)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text(tr!(ui, "board.manage"))
                        .font(label_font(13., 640.))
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
    if !snap.archives.is_empty() {
        let mut archives = col().key("board-archives-section").w_full().gap(6.).child(
            text(tr!(
                ui,
                "board.archivesHeading",
                count = snap.archives.len()
            ))
            .font(label_font(12., 610.))
            .color(ui.muted),
        );
        for archive in &snap.archives {
            archives = archives.child(archive_row(ui, archive));
        }
        group = group.child(archives);
    }
    group
}

#[cfg(unix)]
fn feed(ui: &Ui, state: &AppState, snap: &BoardSnapshot, archived: bool) -> El {
    let board = &state.board_ui;
    let inbox = board.section == BoardSection::Inbox;
    let mut list = col().key("board-messages-section").w_full().gap(6.);
    if !archived && (board.participant.is_some() || inbox) {
        let mut intro = row()
            .key("board-messages-header")
            .w_full()
            .center_y()
            .gap(7.);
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
            intro = intro.child(hint(ui, tr!(ui, "board.inboxHint")).min_w(0.).grow(1.));
        }
        list = list.child(intro.child(lifecycle_badge(ui, snap.lifecycle)));
    }
    // Filter the full index before paging. The retained anchor is a post
    // number, so incoming messages do not move a reader on an older page.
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
            .rev()
            .filter(|m| {
                (!inbox || m.in_inbox("human"))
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
    let start = board
        .through
        .map_or(0, |seq| messages.partition_point(|m| m.seq > seq));
    if start != 0 {
        let newer = (start > BOARD_PAGE_SIZE).then(|| messages[start - BOARD_PAGE_SIZE].seq);
        list = list.child(small_action_button(
            ui,
            "board-newer",
            tr!(ui, "board.loadNewer"),
            &UP,
            false,
            move |s, tx| {
                s.board_page_through(newer);
                tx.scroll_into_view("board-messages-section");
            },
        ));
    }
    for msg in messages.iter().skip(start).take(BOARD_PAGE_SIZE) {
        list = list.child(message_card(
            ui,
            msg,
            board.expanded_messages.contains(&msg.seq),
            archived || snap.lifecycle == BoardLifecycle::Done,
            !archived && snap.human_unread.is_some() && msg.unread_for("human"),
        ));
    }
    let older = messages
        .get(start + BOARD_PAGE_SIZE)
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
                &DOWN,
                false,
                move |s, tx| {
                    s.board_page_through(Some(older));
                    tx.scroll_into_view("board-newer");
                },
            )
            .disabled(board.loading || board.busy),
        );
    } else if messages.is_empty() {
        let empty = if inbox {
            tr!(ui, "board.emptyInbox")
        } else if board.participant.is_some() || archived {
            tr!(ui, "board.emptyFilter")
        } else {
            tr!(ui, "board.emptyMessages")
        };
        list = list.child(hint(ui, empty).key("board-empty-messages").py(12.));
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
                .px(10.)
                .py(9.)
                .gap(7.)
                .radius(8.)
                .fill(ui.accent.alpha(0.08))
                .border(1., ui.accent.alpha(0.32))
                .child(
                    text(tr!(ui, "board.archiveReadOnlyHint"))
                        .font(label_font(11.8, 500.))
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
                .px(10.)
                .py(10.)
                .gap(8.)
                .radius(8.)
                .fill(ui.accent.alpha(0.07))
                .border(1., ui.accent.alpha(0.38))
                .child(
                    text(tr!(ui, "board.archiveConfirm"))
                        .font(label_font(12., 580.))
                        .color(ui.foreground)
                        .w_full()
                        .wrap_anywhere(),
                )
                .child(
                    text_input(&board.archive_label, label_font(12.2, 500.).mono())
                        .key("board-archive-label")
                        .label(tr!(ui, "board.archiveLabelPlaceholder"))
                        .placeholder(tr!(ui, "board.archiveLabelPlaceholder"), ui.muted)
                        .single_line()
                        .w_full()
                        .h(30.)
                        .px(9.)
                        .py(4.)
                        .radius(6.)
                        .fill(ui.field_bg)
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
                                .h(26.)
                                .px(8.)
                                .gap(5.)
                                .center_y()
                                .radius(6.)
                                .fill(if board.archive_keep_locked {
                                    ui.accent.alpha(0.16)
                                } else {
                                    ui.foreground.alpha(0.04)
                                })
                                .on_press(|s: &mut AppState| s.board_toggle_archive_keep_locked())
                                .child(symbol(
                                    &SHIELD_CHECK,
                                    12.5,
                                    if board.archive_keep_locked {
                                        ui.accent
                                    } else {
                                        ui.muted
                                    },
                                ))
                                .child(
                                    text(tr!(ui, "board.keepLocked"))
                                        .font(label_font(11.5, 560.))
                                        .color(if board.archive_keep_locked {
                                            ui.accent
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
                            .h(26.)
                            .px(8.),
                        )
                        .child(
                            text_button(
                                ui,
                                "board-archive-confirm-btn",
                                tr!(ui, "board.archiveAndReset"),
                                true,
                                |s, _| s.board_confirm_archive(),
                            )
                            .h(26.)
                            .px(10.),
                        ),
                ),
        );
    }

    if board.confirm_clear && !read_only {
        scroll = scroll.child(
            row()
                .key("board-clear-confirm")
                .w_full()
                .px(10.)
                .py(10.)
                .gap(8.)
                .center_y()
                .radius(8.)
                .fill(ui.danger.alpha(0.10))
                .border(1., ui.danger.alpha(0.38))
                .child(
                    text(tr!(ui, "board.clearConfirm"))
                        .font(label_font(12., 540.))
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
                    .h(26.)
                    .px(8.),
                )
                .child(
                    button(ui, row())
                        .key("board-clear-confirm-btn")
                        .role("button")
                        .label(tr!(ui, "board.clear"))
                        .h(26.)
                        .px(10.)
                        .center()
                        .radius(6.)
                        .fill(ui.danger)
                        .on_press(|s: &mut AppState| s.board_confirm_clear())
                        .child(
                            text(tr!(ui, "board.clear"))
                                .font(label_font(11.5, 620.))
                                .color(rune::Color::WHITE)
                                .nowrap(),
                        ),
                ),
        );
    }

    scroll
}

pub(super) fn workspace_board_view(ui: &Ui, state: &AppState) -> El {
    #[cfg(not(unix))]
    {
        let _ = state;
        col()
            .key("workspace-board-unsupported")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .px(18.)
            .py(18.)
            .child(
                text(tr!(ui, "board.unixOnly"))
                    .font(label_font(12.5, 480.))
                    .color(ui.muted)
                    .w_full()
                    .wrap_anywhere(),
            )
    }

    #[cfg(unix)]
    {
        let board = &state.board_ui;
        let read_only = board.viewing_archive.is_some();
        let roster = board
            .snapshot
            .as_ref()
            .filter(|_| !read_only)
            .map(|snap| collect_board_roster(state, snap))
            .unwrap_or_default();
        let mut root = col().key("workspace-board-tab").w_full().min_h(0.).grow(1.);
        let mut scroll = col()
            .key(format!(
                "workspace-board-scroll-{:?}-{}",
                board.section,
                board.viewing_archive.as_deref().unwrap_or("live")
            ))
            .scroll(rune::ScrollSpec::default())
            .min_h(0.)
            .grow(1.)
            .w_full()
            .px(12.)
            .py(if ui.panel.height < 535. { 5. } else { 9. })
            .gap(8.);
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
        let Some(snap) = &board.snapshot else {
            return root
                .child(
                    row()
                        .w_full()
                        .shrink_by(0.)
                        .px(12.)
                        .h(40.)
                        .center_y()
                        .child(
                            text(if board.loading {
                                tr!(ui, "board.loading")
                            } else {
                                tr!(ui, "board.tabTitle")
                            })
                            .font(label_font(12., 540.))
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
                .child(scroll);
        };
        root = root.child(board_toolbar(ui, state, roster.len()));
        let mut task_footer = None;
        if let Some(warn) = &snap.round_warning {
            scroll = scroll.child(
                row()
                    .key("board-round-warning")
                    .w_full()
                    .gap(6.)
                    .center_y()
                    .child(symbol(&ALERT, 14., ui.warning).shrink_by(0.))
                    .child(
                        text(warn.clone())
                            .font(label_font(12., 500.))
                            .color(ui.warning)
                            .grow(1.)
                            .min_w(0.)
                            .truncate_fade()
                            .help(warn.clone()),
                    ),
            );
        }
        if read_only {
            scroll = confirmations(ui, state, scroll);
            if snap.task.is_some() {
                scroll = scroll.child(task_detail(ui, state, snap, true));
            }
            scroll = scroll.child(feed(ui, state, snap, true));
        } else {
            scroll = match board.section {
                BoardSection::Discussion | BoardSection::Inbox => {
                    if board.section == BoardSection::Discussion && board.participant.is_none() {
                        root = root.child(task_strip(ui, state, snap));
                    }
                    scroll.child(feed(ui, state, snap, false))
                }
                BoardSection::Members => scroll.child(roster_card(ui, state, &roster)),
                BoardSection::Task => {
                    if let Some(draft) = &board.task_draft {
                        let (form, actions) = task_editor(ui, state, draft, snap, &roster);
                        task_footer = Some(actions);
                        scroll.child(form)
                    } else {
                        scroll = scroll.child(
                            row()
                                .w_full()
                                .center_y()
                                .child(small_action_button(
                                    ui,
                                    "board-task-back",
                                    tr!(ui, "board.backToMessages"),
                                    &BACK,
                                    false,
                                    |s, _| s.board_select_section(BoardSection::Discussion),
                                ))
                                .child(el().grow(1.))
                                .child(lifecycle_badge(ui, snap.lifecycle)),
                        );
                        scroll.child(task_detail(ui, state, snap, false))
                    }
                }
                BoardSection::Setup => scroll.child(setup(ui)),
                BoardSection::Manage => {
                    confirmations(ui, state, scroll).child(management(ui, snap))
                }
                BoardSection::Compose => scroll.child(composer_settings(ui, state, &roster)),
            };
        }
        root = root.child(scroll);
        if let Some(actions) = task_footer {
            root = root.child(actions);
        }
        if !read_only
            && matches!(
                board.section,
                BoardSection::Discussion | BoardSection::Inbox | BoardSection::Compose
            )
            && snap.lifecycle != BoardLifecycle::Done
        {
            root = root.child(composer_footer(ui, state));
        }
        root
    }
}
