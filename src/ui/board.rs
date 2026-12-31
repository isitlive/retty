//! Workspace Blackboard tab inside the Overview right-side Workspace Inspector.
//!
//! Pure UI projection: reads `AppState::board_ui` and dispatches all daemon operations
//! through `AppState` methods in `src/board.rs` (zero direct I/O or daemon Client calls).

use super::*;

#[cfg(unix)]
use retty_daemon::{
    BoardControlAction, BoardLifecycle, BoardMessageView, BoardPin, BoardSnapshot, MessageKind,
};

#[cfg(unix)]
struct RosterEntry {
    handle: String,
    online: bool,
    waiting: bool,
}

#[cfg(unix)]
fn collect_board_roster(state: &AppState, snap: &BoardSnapshot) -> Vec<RosterEntry> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for member in &snap.members {
        if seen.insert(member.handle.to_ascii_lowercase()) {
            out.push(RosterEntry {
                handle: member.handle.clone(),
                online: member.online,
                waiting: member.waiting,
            });
        }
    }
    for handle in state.workspace_terminal_handles(&state.board_ui.page_id) {
        if seen.insert(handle.to_ascii_lowercase()) {
            out.push(RosterEntry {
                handle,
                online: true,
                waiting: false,
            });
        }
    }
    out
}

#[cfg(unix)]
fn composer_targets_handle(composer_to: &str, target: &str) -> bool {
    let trimmed = composer_to.trim();
    if target.eq_ignore_ascii_case("all") {
        return trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all");
    }
    trimmed
        .split(',')
        .map(|part| part.trim().trim_start_matches('@'))
        .any(|part| part.eq_ignore_ascii_case(target))
}

#[cfg(unix)]
fn roster_card(ui: &Ui, state: &AppState, roster: &[RosterEntry]) -> El {
    let composer_to = state.board_ui.composer_to.text.as_str();
    let mut chips = row().w_full().flex_wrap().gap(5.);
    for member in roster {
        let handle = member.handle.clone();
        let targeted = composer_targets_handle(composer_to, &handle);
        let status_color = if member.waiting {
            ui.accent
        } else if member.online {
            ui.online
        } else {
            ui.faint
        };
        let mut chip = button(ui, row())
            .key(format!("board-roster-member-{handle}"))
            .role("button")
            .label(format!("@{handle}"))
            .h(24.)
            .px(7.)
            .gap(5.)
            .center_y()
            .radius(6.)
            .shrink_by(0.)
            .fill(if targeted {
                ui.accent.alpha(0.16)
            } else {
                ui.foreground.alpha(0.04)
            })
            .border(
                1.,
                if targeted {
                    ui.accent.alpha(0.45)
                } else {
                    ui.hairline
                },
            )
            .hover(if targeted {
                ui.accent.alpha(0.22)
            } else {
                ui.foreground.alpha(0.08)
            })
            .on_press(move |s: &mut AppState| s.board_set_recipient(&handle))
            .child(dot(status_color).shrink_by(0.))
            .child(
                text(format!("@{}", member.handle))
                    .font(label_font(11.5, if targeted { 620. } else { 540. }).mono())
                    .color(if targeted { ui.accent } else { ui.foreground })
                    .nowrap(),
            );
        if member.waiting {
            chip = chip.child(
                text(tr!(ui, "board.rosterWaiting"))
                    .font(label_font(10.5, 560.))
                    .color(ui.accent)
                    .nowrap(),
            );
        }
        chips = chips.child(chip);
    }
    col()
        .key("board-roster")
        .w_full()
        .px(10.)
        .py(8.)
        .gap(6.)
        .radius(8.)
        .fill(ui.foreground.alpha(0.025))
        .border(1., ui.hairline)
        .child(
            text(tr!(ui, "board.rosterHeading", count = roster.len()))
                .font(label_font(11.5, 620.))
                .color(ui.muted),
        )
        .child(chips)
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
fn kind_pill(ui: &Ui, kind: MessageKind) -> El {
    let (label, color) = match kind {
        MessageKind::Handoff => (tr!(ui, "board.kindHandoff"), ui.accent),
        MessageKind::Review => (tr!(ui, "board.kindReview"), ui.warning),
        MessageKind::Question => (tr!(ui, "board.kindQuestion"), ui.warning),
        MessageKind::Decision => (tr!(ui, "board.kindDecision"), ui.online),
        MessageKind::Note => (tr!(ui, "board.kindNote"), ui.muted),
        MessageKind::System => (tr!(ui, "board.kindSystem"), ui.faint),
    };
    row()
        .h(18.)
        .px(6.)
        .center()
        .radius(5.)
        .fill(color.alpha(0.14))
        .shrink_by(0.)
        .child(
            text(label)
                .font(label_font(10.5, 620.))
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
fn pin_card(ui: &Ui, pin: &BoardPin, removable: bool, read_only: bool) -> El {
    let key_edit = pin.key.clone();
    let body_edit = pin.body.clone();
    let locked_edit = pin.locked;
    let rev_edit = pin.rev;
    let key_lock = pin.key.clone();
    let next_lock = !pin.locked;
    let key_rm = pin.key.clone();

    let lock_label = if pin.locked {
        tr!(ui, "board.unlock")
    } else {
        tr!(ui, "board.lock")
    };

    let mut header = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(
            symbol(
                if pin.locked { &SHIELD_CHECK } else { &PIN },
                13.,
                if pin.locked { ui.accent } else { ui.muted },
            )
            .shrink_by(0.),
        )
        .child(
            text(pin.key.clone())
                .font(label_font(12.5, 660.).mono())
                .color(ui.foreground)
                .nowrap(),
        )
        .child(
            text(format!("r{} · {}", pin.rev, pin.updated_by))
                .font(label_font(11., 480.))
                .color(ui.faint)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );
    if !read_only {
        header = header
            .child(glyph_button(
                ui,
                format!("board-pin-lock-{}", pin.key),
                lock_label,
                if pin.locked { &SHIELD_CHECK } else { &KEY },
                move |s, _| s.board_toggle_pin_lock(key_lock.clone(), next_lock),
            ))
            .child(glyph_button(
                ui,
                format!("board-pin-edit-{}", pin.key),
                tr!(ui, "board.edit"),
                &EDIT,
                move |s, _| s.board_start_pin_edit(&key_edit, &body_edit, locked_edit, rev_edit),
            ));
        if removable && !pin.locked {
            header = header.child(glyph_button(
                ui,
                format!("board-pin-rm-{}", pin.key),
                tr!(ui, "form.delete"),
                &TRASH,
                move |s, _| s.board_remove_pin(key_rm.clone()),
            ));
        }
    }

    let mut card = col()
        .key(format!("board-pin-card-{}", pin.key))
        .w_full()
        .px(10.)
        .py(10.)
        .gap(6.)
        .radius(8.)
        .fill(ui.foreground.alpha(0.03))
        .border(
            1.,
            if pin.locked {
                ui.accent.alpha(0.32)
            } else {
                ui.hairline
            },
        )
        .child(header);
    if pin.body.trim().is_empty() {
        card = card.child(
            text(tr!(ui, "board.emptyPin"))
                .font(label_font(12., 460.))
                .color(ui.faint),
        );
    } else {
        card = card.child(super::markdown::render_markdown(
            ui,
            &format!("pin-{}", pin.key),
            &pin.body,
        ));
    }
    card
}

#[cfg(unix)]
fn unset_anchor_row(ui: &Ui, key: &'static str, hint: &'static str) -> El {
    button(ui, row())
        .key(format!("board-set-anchor-{key}"))
        .role("button")
        .label(hint)
        .w_full()
        .h(34.)
        .px(10.)
        .gap(8.)
        .center_y()
        .radius(8.)
        .fill(ui.foreground.alpha(0.02))
        .border(1., ui.hairline)
        .hover(ui.foreground.alpha(0.06))
        .on_press(move |s: &mut AppState| s.board_start_pin_edit(key, "", false, 0))
        .child(symbol(&PLUS, 13.5, ui.accent).shrink_by(0.))
        .child(
            text(key)
                .font(label_font(12.5, 620.).mono())
                .color(ui.foreground)
                .nowrap(),
        )
        .child(
            text(hint)
                .font(label_font(12., 460.))
                .color(ui.muted)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        )
}

#[cfg(unix)]
fn pin_editor_card(ui: &Ui, draft: &crate::board::BoardPinDraft) -> El {
    let title = if draft.is_new {
        tr!(ui, "board.newPinTitle").to_owned()
    } else {
        tr!(ui, "board.editPinTitle", key = draft.key.text.as_str())
    };
    let mut card = col()
        .key("board-pin-editor")
        .w_full()
        .px(10.)
        .py(10.)
        .gap(8.)
        .radius(8.)
        .fill(ui.accent.alpha(0.06))
        .border(1., ui.accent.alpha(0.42))
        .child(
            text(title)
                .font(label_font(12.5, 640.))
                .color(ui.foreground),
        );
    if draft.is_new {
        card = card.child(
            text_input(&draft.key, label_font(12.5, 500.).mono())
                .key("board-pin-key-input")
                .label(tr!(ui, "board.pinKeyLabel"))
                .placeholder(tr!(ui, "board.pinKeyPlaceholder"), ui.muted)
                .single_line()
                .w_full()
                .h(32.)
                .px(9.)
                .py(5.)
                .radius(6.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| s.board_pin_key_field()),
        );
    }
    card = card
        .child(
            text_input(&draft.body, label_font(12.5, 460.))
                .key("board-pin-body-input")
                .label(tr!(ui, "board.pinBodyLabel"))
                .placeholder(tr!(ui, "board.pinBodyPlaceholder"), ui.muted)
                .w_full()
                .h(92.)
                .px(9.)
                .py(7.)
                .radius(6.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| s.board_pin_body_field()),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(6.)
                .child(
                    button(ui, row())
                        .key("board-pin-draft-lock")
                        .role("checkbox")
                        .checked(draft.locked)
                        .label(tr!(ui, "board.lockAnchor"))
                        .h(26.)
                        .px(8.)
                        .gap(5.)
                        .center_y()
                        .radius(6.)
                        .fill(if draft.locked {
                            ui.accent.alpha(0.16)
                        } else {
                            ui.foreground.alpha(0.04)
                        })
                        .on_press(|s: &mut AppState| s.board_toggle_pin_draft_lock())
                        .child(symbol(
                            &SHIELD_CHECK,
                            12.5,
                            if draft.locked { ui.accent } else { ui.muted },
                        ))
                        .child(
                            text(tr!(ui, "board.lockAnchor"))
                                .font(label_font(11.5, 560.))
                                .color(if draft.locked { ui.accent } else { ui.muted })
                                .nowrap(),
                        ),
                )
                .child(el().grow(1.))
                .child(
                    text_button(
                        ui,
                        "board-pin-cancel",
                        tr!(ui, "form.cancel"),
                        false,
                        |s, _| s.board_cancel_pin_edit(),
                    )
                    .h(28.)
                    .px(10.),
                )
                .child(
                    text_button(ui, "board-pin-save", tr!(ui, "form.save"), true, |s, _| {
                        s.board_save_pin_draft()
                    })
                    .h(28.)
                    .px(12.),
                ),
        );
    card
}

#[cfg(unix)]
fn message_card(ui: &Ui, msg: &BoardMessageView, expanded: bool, read_only: bool) -> El {
    let seq = msg.seq;
    let to_str = if msg.to.is_empty() {
        "-".to_owned()
    } else {
        msg.to.join(",")
    };
    let mut meta = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(symbol(if expanded { &DOWN } else { &RIGHT }, 12.5, ui.muted).shrink_by(0.))
        .child(
            text(format!("#{seq}"))
                .font(label_font(11.5, 640.).mono())
                .color(ui.accent)
                .nowrap(),
        )
        .child(
            text(format!("{} → {to_str}", msg.from))
                .font(label_font(12., 580.))
                .color(ui.foreground)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        )
        .child(kind_pill(ui, msg.kind));
    if let Some(reply) = msg.reply_to {
        meta = meta.child(
            text(format!("re:#{reply}"))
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
            .font(label_font(12.2, 480.))
            .color(ui.foreground.alpha(0.88))
            .w_full()
            .min_w(0.)
            .truncate_fade()
    };

    let header = button(ui, col())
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
            tx.scroll_into_view(format!("board-msg-card-{seq}"));
        })
        .child(meta)
        .child(summary_el);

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

        if !msg.refs.is_empty() {
            detail = detail.child(
                text(format!("refs: {}", msg.refs.join("  ·  ")))
                    .font(label_font(11.2, 480.).mono())
                    .color(ui.muted)
                    .w_full()
                    .wrap_anywhere(),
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
            Some(body) => format!(
                "#{seq} [{} -> {to_str}] {}\n\n{body}",
                msg.from, msg.summary
            ),
            None => format!("#{seq} [{} -> {to_str}] {}", msg.from, msg.summary),
        };
        let mut actions = row().w_full().center_y().gap(6.);
        if !read_only {
            actions = actions.child(small_action_button(
                ui,
                format!("board-msg-reply-{seq}"),
                tr!(ui, "board.reply"),
                &SEND,
                false,
                move |s, _| s.board_reply_to(seq, &from_reply),
            ));
        }
        actions = actions.child(small_action_button(
            ui,
            format!("board-msg-copy-{seq}"),
            tr!(ui, "tools.copy"),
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
fn open_export_dialog(
    s: &mut AppState,
    tx: &mut Tx,
    archive: Option<String>,
    decisions_only: bool,
) {
    let default_name = s.board_export_filename(archive.as_deref());
    let opts = rune::FileDialogOptions {
        title: tr!("board.exportDialogTitle").into(),
        file_name: Some(default_name),
        ..Default::default()
    };
    tx.save_file(opts, move |s: &mut AppState, result, _| match result {
        Ok(Some(target)) => s.board_export_markdown(target, archive.clone(), decisions_only),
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
            move |s, _| s.board_copy_markdown(Some(id_copy.clone()), false),
        ))
        .child(glyph_button(
            ui,
            format!("board-archive-export-{archive_id}"),
            tr!(ui, "board.exportMarkdown"),
            &IMPORT,
            move |s, tx| open_export_dialog(s, tx, Some(id_export.clone()), false),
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
fn composer_footer(ui: &Ui, state: &AppState) -> El {
    let board = &state.board_ui;
    let kinds = [
        (MessageKind::Note, tr!(ui, "board.kindNote")),
        (MessageKind::Handoff, tr!(ui, "board.kindHandoff")),
        (MessageKind::Decision, tr!(ui, "board.kindDecision")),
        (MessageKind::Question, tr!(ui, "board.kindQuestion")),
        (MessageKind::Review, tr!(ui, "board.kindReview")),
    ];

    let mut kind_row = row().w_full().center_y().gap(4.);
    for (kind, label) in kinds {
        let active = board.composer_kind == kind;
        kind_row = kind_row.child(
            button(ui, row())
                .key(format!("board-kind-{}", kind.as_str()))
                .role("radio")
                .checked(active)
                .label(label)
                .h(22.)
                .px(7.)
                .center()
                .radius(5.)
                .shrink_by(0.)
                .fill(if active {
                    ui.accent.alpha(0.18)
                } else {
                    ui.foreground.alpha(0.04)
                })
                .on_press(move |s: &mut AppState| s.board_set_composer_kind(kind))
                .child(
                    text(label)
                        .font(label_font(11., if active { 640. } else { 520. }))
                        .color(if active { ui.accent } else { ui.muted })
                        .nowrap(),
                ),
        );
    }

    let mut footer = col()
        .key("board-composer")
        .w_full()
        .px(14.)
        .py(10.)
        .gap(7.)
        .shrink_by(0.)
        .border_sides([1., 0., 0., 0.], ui.hairline);

    if let Some(reply_seq) = board.reply_to {
        footer = footer.child(
            row()
                .key("board-reply-banner")
                .w_full()
                .center_y()
                .gap(6.)
                .px(8.)
                .py(4.)
                .radius(6.)
                .fill(ui.accent.alpha(0.10))
                .child(
                    text(tr!(ui, "board.replyingTo", seq = reply_seq))
                        .font(label_font(11.5, 580.).mono())
                        .color(ui.accent)
                        .grow(1.)
                        .min_w(0.)
                        .truncate_fade(),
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

    let to_row = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(
            text(tr!(ui, "board.toLabel"))
                .font(label_font(11.5, 560.))
                .color(ui.muted)
                .nowrap(),
        )
        .child(
            text_input(&board.composer_to, label_font(12., 500.).mono())
                .key("board-composer-to")
                .label(tr!(ui, "board.toLabel"))
                .placeholder("all", ui.muted)
                .single_line()
                .min_w(0.)
                .grow(1.)
                .h(26.)
                .px(8.)
                .py(3.)
                .radius(6.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| s.board_composer_to_field()),
        );

    let to_chips = board.snapshot.as_ref().and_then(|snap| {
        let roster = collect_board_roster(state, snap);
        if roster.is_empty() {
            return None;
        }
        let current_to = board.composer_to.text.as_str();
        let all_active = composer_targets_handle(current_to, "all");
        let mut strip = row()
            .key("board-to-chips")
            .w_full()
            .flex_wrap()
            .gap(4.)
            .child(
                button(ui, row())
                    .key("board-to-chip-all")
                    .role("button")
                    .label("all")
                    .h(21.)
                    .px(7.)
                    .center()
                    .radius(5.)
                    .shrink_by(0.)
                    .fill(if all_active {
                        ui.accent.alpha(0.18)
                    } else {
                        ui.foreground.alpha(0.04)
                    })
                    .on_press(|s: &mut AppState| s.board_set_recipient("all"))
                    .child(
                        text("all")
                            .font(label_font(10.8, if all_active { 620. } else { 520. }).mono())
                            .color(if all_active { ui.accent } else { ui.muted })
                            .nowrap(),
                    ),
            );
        for member in roster {
            let handle = member.handle;
            let active = composer_targets_handle(current_to, &handle);
            let label = format!("@{handle}");
            let mut chip = button(ui, row())
                .key(format!("board-to-chip-{handle}"))
                .role("button")
                .label(label.clone())
                .h(21.)
                .px(7.)
                .gap(4.)
                .center_y()
                .radius(5.)
                .shrink_by(0.)
                .fill(if active {
                    ui.accent.alpha(0.18)
                } else {
                    ui.foreground.alpha(0.04)
                })
                .on_press(move |s: &mut AppState| s.board_set_recipient(&handle));
            if member.waiting {
                chip = chip.child(dot(ui.accent).shrink_by(0.));
            }
            chip = chip.child(
                text(label)
                    .font(label_font(10.8, if active { 620. } else { 520. }).mono())
                    .color(if active { ui.accent } else { ui.muted })
                    .nowrap(),
            );
            strip = strip.child(chip);
        }
        Some(strip)
    });

    let input_row = row()
        .w_full()
        .gap(8.)
        .child(
            text_input(&board.composer_body, label_font(12.5, 460.))
                .key("board-composer-body")
                .label(tr!(ui, "board.composerPlaceholder"))
                .placeholder(tr!(ui, "board.composerPlaceholder"), ui.muted)
                .min_w(0.)
                .grow(1.)
                .h(58.)
                .px(9.)
                .py(6.)
                .radius(7.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| s.board_composer_body_field()),
        )
        .child(
            col().justify_end().shrink_by(0.).child(
                text_button(
                    ui,
                    "board-composer-send",
                    tr!(ui, "board.send"),
                    true,
                    |s, _| s.board_post_message(),
                )
                .h(32.)
                .px(12.),
            ),
        );

    footer
        .child(to_row)
        .children(to_chips)
        .child(kind_row)
        .child(input_row)
}

pub(super) fn workspace_board_view(ui: &Ui, state: &AppState) -> El {
    #[cfg(not(unix))]
    {
        return col()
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
            );
    }

    #[cfg(unix)]
    {
        let board = &state.board_ui;
        let read_only = board.viewing_archive.is_some();
        let pad_x = if ui.panel.width < 600. { 12. } else { 16. };

        let mut toolbar = row()
            .key("board-status-bar")
            .w_full()
            .px(pad_x)
            .py(9.)
            .gap(5.)
            .center_y()
            .shrink_by(0.)
            .border_sides([0., 0., 1., 0.], ui.hairline);

        if let Some(archive_id) = board.viewing_archive.clone() {
            let copy_arch = archive_id.clone();
            let export_arch = archive_id.clone();
            toolbar = toolbar
                .child(glyph_button(
                    ui,
                    "board-archive-back",
                    tr!(ui, "board.backToLive"),
                    &BACK,
                    |s, _| s.board_close_archive(),
                ))
                .child(
                    text(tr!(ui, "board.archivePreviewBadge"))
                        .font(label_font(11.5, 620.))
                        .color(ui.accent)
                        .nowrap(),
                )
                .child(
                    text(archive_id)
                        .font(label_font(11.2, 500.).mono())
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
                    move |s, _| s.board_copy_markdown(Some(copy_arch.clone()), false),
                ))
                .child(glyph_button(
                    ui,
                    "board-export-save",
                    tr!(ui, "board.exportMarkdown"),
                    &IMPORT,
                    move |s, tx| open_export_dialog(s, tx, Some(export_arch.clone()), false),
                ));
        } else if let Some(snap) = &board.snapshot {
            toolbar = toolbar
                .child(lifecycle_badge(ui, snap.lifecycle))
                .child(
                    text(format!("#{}", snap.latest_seq))
                        .font(label_font(11.5, 560.).mono())
                        .color(ui.muted)
                        .nowrap(),
                )
                .child(el().grow(1.))
                .child(glyph_button(
                    ui,
                    "board-refresh",
                    tr!(ui, "board.refresh"),
                    &REFRESH,
                    |s, _| s.refresh_workspace_board(),
                ));
            if snap.lifecycle == BoardLifecycle::Active {
                toolbar = toolbar.child(glyph_button(
                    ui,
                    "board-pause",
                    tr!(ui, "board.pause"),
                    &PAUSE,
                    |s, _| s.board_control_action(BoardControlAction::Pause),
                ));
            } else {
                toolbar = toolbar.child(glyph_button(
                    ui,
                    "board-resume",
                    tr!(ui, "board.resume"),
                    &PLAY,
                    |s, _| s.board_control_action(BoardControlAction::Resume),
                ));
            }
            if snap.lifecycle != BoardLifecycle::Done {
                toolbar = toolbar.child(glyph_button(
                    ui,
                    "board-done",
                    tr!(ui, "board.markDone"),
                    &CHECK_CIRCLE,
                    |s, _| s.board_control_action(BoardControlAction::Done),
                ));
            }
            toolbar = toolbar
                .child(glyph_button(
                    ui,
                    "board-export-save",
                    tr!(ui, "board.exportMarkdown"),
                    &IMPORT,
                    |s, tx| open_export_dialog(s, tx, None, false),
                ))
                .child(glyph_button(
                    ui,
                    "board-archive",
                    tr!(ui, "board.archive"),
                    &ARCHIVE,
                    |s, _| s.board_request_archive(),
                ))
                .child(glyph_button(
                    ui,
                    "board-clear",
                    tr!(ui, "board.clear"),
                    &TRASH,
                    |s, _| s.board_request_clear(),
                ));
        } else {
            toolbar = toolbar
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
                ));
        }

        let mut scroll = col()
            .key("workspace-board-scroll")
            .scroll(rune::ScrollSpec::default())
            .min_h(0.)
            .grow(1.)
            .w_full()
            .px(pad_x)
            .py(12.)
            .gap(12.);

        if let Some(archive_id) = board.viewing_archive.clone() {
            let dec_copy = archive_id.clone();
            let dec_save = archive_id;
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
                    )
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(6.)
                            .child(small_action_button(
                                ui,
                                "board-archive-copy-decisions",
                                tr!(ui, "board.copyDecisions"),
                                &COPY,
                                false,
                                move |s, _| s.board_copy_markdown(Some(dec_copy.clone()), true),
                            ))
                            .child(small_action_button(
                                ui,
                                "board-archive-export-decisions",
                                tr!(ui, "board.exportDecisions"),
                                &IMPORT,
                                false,
                                move |s, tx| {
                                    open_export_dialog(s, tx, Some(dec_save.clone()), true)
                                },
                            )),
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
                                    .on_press(|s: &mut AppState| {
                                        s.board_toggle_archive_keep_locked()
                                    })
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

        if let Some(err) = &board.error {
            scroll = scroll.child(super::error_strip::inline(
                ui,
                "board-error",
                err,
                Some("board-error-copy".into()),
            ));
        }

        if let Some(snap) = &board.snapshot {
            if let Some(warn) = &snap.round_warning {
                scroll = scroll.child(
                    row()
                        .key("board-round-warning")
                        .w_full()
                        .px(9.)
                        .py(9.)
                        .gap(8.)
                        .center_y()
                        .radius(8.)
                        .fill(ui.warning.alpha(0.12))
                        .border(1., ui.warning.alpha(0.35))
                        .child(symbol(&ALERT, 14., ui.warning).shrink_by(0.))
                        .child(
                            text(warn.clone())
                                .font(label_font(12., 500.))
                                .color(ui.foreground)
                                .grow(1.)
                                .min_w(0.)
                                .wrap_anywhere(),
                        ),
                );
            }

            // Section 0: Active workspace terminals / Blackboard roster
            if !read_only {
                let roster = collect_board_roster(state, snap);
                if !roster.is_empty() {
                    scroll = scroll.child(roster_card(ui, state, &roster));
                }
            }

            // Section 1: Pinned area (goal, rules, custom pins)
            let mut pin_header = row().w_full().center_y().gap(6.).child(
                text(tr!(ui, "board.pinsHeading"))
                    .font(label_font(12., 620.))
                    .color(ui.muted)
                    .grow(1.),
            );
            if !read_only {
                pin_header = pin_header.child(small_action_button(
                    ui,
                    "board-add-pin",
                    tr!(ui, "board.addPin"),
                    &PLUS,
                    false,
                    |s, _| s.board_start_new_pin(),
                ));
            }
            let mut pin_section = col()
                .key("board-pins-section")
                .w_full()
                .gap(8.)
                .child(pin_header);

            if !read_only && let Some(draft) = &board.pin_draft {
                pin_section = pin_section.child(pin_editor_card(ui, draft));
            }
            if let Some(goal) = &snap.goal {
                pin_section = pin_section.child(pin_card(ui, goal, false, read_only));
            } else if !read_only {
                pin_section =
                    pin_section.child(unset_anchor_row(ui, "goal", tr!(ui, "board.setGoalHint")));
            }
            if let Some(rules) = &snap.rules {
                pin_section = pin_section.child(pin_card(ui, rules, false, read_only));
            } else if !read_only {
                pin_section =
                    pin_section.child(unset_anchor_row(ui, "rules", tr!(ui, "board.setRulesHint")));
            }
            for pin in &snap.pins {
                pin_section = pin_section.child(pin_card(ui, pin, true, read_only));
            }
            if !read_only || snap.goal.is_some() || snap.rules.is_some() || !snap.pins.is_empty() {
                scroll = scroll.child(pin_section);
            }

            // Section 2: Expandable Message stream with Markdown rendering
            let mut msg_header = row()
                .key("board-messages-header")
                .w_full()
                .center_y()
                .gap(6.)
                .child(
                    text(tr!(
                        ui,
                        "board.messagesHeading",
                        count = snap.total_messages
                    ))
                    .font(label_font(12., 620.))
                    .color(ui.muted)
                    .grow(1.),
                );
            if !read_only && snap.total_messages > 0 {
                msg_header = msg_header.child(small_action_button(
                    ui,
                    "board-copy-md",
                    tr!(ui, "board.copyMarkdown"),
                    &COPY,
                    false,
                    |s, _| s.board_copy_markdown(None, false),
                ));
            }
            let mut msg_section = col()
                .key("board-messages-section")
                .w_full()
                .gap(7.)
                .child(msg_header);

            if snap.messages.is_empty() {
                msg_section = msg_section.child(
                    text(tr!(ui, "board.emptyMessages"))
                        .key("board-empty-messages")
                        .font(label_font(12., 460.))
                        .color(ui.faint)
                        .w_full()
                        .wrap_anywhere(),
                );
            } else {
                for msg in &snap.messages {
                    let expanded = board.expanded_messages.contains(&msg.seq);
                    msg_section = msg_section.child(message_card(ui, msg, expanded, read_only));
                }
            }
            scroll = scroll.child(msg_section);

            // Section 3: Saved archives (compact list with preview, copy MD, export .md, delete)
            if !read_only && !snap.archives.is_empty() {
                let mut archive_section =
                    col().key("board-archives-section").w_full().gap(6.).child(
                        text(tr!(
                            ui,
                            "board.archivesHeading",
                            count = snap.archives.len()
                        ))
                        .font(label_font(12., 620.))
                        .color(ui.muted),
                    );
                for archive_id in &snap.archives {
                    archive_section = archive_section.child(archive_row(ui, archive_id));
                }
                scroll = scroll.child(archive_section);
            }
        } else if board.loading {
            scroll = scroll.child(
                text(tr!(ui, "board.loading"))
                    .font(label_font(12.5, 480.))
                    .color(ui.muted),
            );
        }

        let mut root = col()
            .key("workspace-board-tab")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .child(toolbar)
            .child(scroll);
        if board.snapshot.is_some() && !read_only {
            root = root.child(composer_footer(ui, state));
        }
        root
    }
}
