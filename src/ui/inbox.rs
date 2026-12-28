//! Files sent by agents go here. The list belongs to the desktop, independent
//! of the selected device. No receipt opens an application on its own.
use super::*;
mod actions;
use crate::inbox::{Delivery, Dispatch, Entry, Filter, Phase as FilePhase};
use chrono::{DateTime, Local, NaiveDate};
use retty_daemon::TransferId;

pub(super) fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KiB", bytes as f64 / 1024.0),
        1_048_576..1_073_741_824 => format!("{:.1} MiB", bytes as f64 / 1_048_576.0),
        _ => format!("{:.2} GiB", bytes as f64 / 1_073_741_824.0),
    }
}

fn receive(ui: &Ui, id: TransferId, label: &'static str) -> El {
    text_button(ui, format!("receive-{id}"), label, true, move |s, _| {
        s.inbox.accept(id);
    })
}

fn transfer_actions(ui: &Ui, state: &AppState, entry: &Entry) -> El {
    let file = &entry.record.file;
    let id = file.id;
    let buttons = row()
        .key(format!("actions-{id}"))
        .gap(6.0)
        .center_y()
        .flex_wrap();
    if state.inbox.removing(id) {
        return buttons.child(
            text(tr!(ui, "file.removing"))
                .color(ui.muted)
                .font(type_::LABEL),
        );
    }
    let cancel_button = || {
        glyph_button(
            ui,
            format!("cancel-file-{id}"),
            tr!(ui, "file.cancel"),
            &TRASH,
            move |s, _| s.inbox.request_remove(id),
        )
        .focusable(true)
        .help(tr!(ui, "file.cancelHelp"))
    };
    match &entry.phase {
        FilePhase::Waiting => buttons
            .child(receive(ui, id, tr!(ui, "file.receive")))
            .child(cancel_button()),
        FilePhase::Paused(_) => buttons
            .child(receive(ui, id, tr!(ui, "file.resume")))
            .child(cancel_button()),
        FilePhase::Receiving(n) if *n > 0 && *n < file.bytes => buttons.child(text_button(
            ui,
            format!("pause-{id}"),
            tr!(ui, "file.pause"),
            false,
            move |s, _| {
                s.inbox.pause(id);
            },
        )),
        FilePhase::Failed(_) => buttons
            .child(receive(ui, id, tr!(ui, "file.retry")))
            .child(cancel_button()),
        FilePhase::Queued => buttons.child(cancel_button()),
        FilePhase::Offline => {
            let host = entry.record.host.clone();
            let buttons = if state.config.machine(&host).is_some_and(|m| m.remote_daemon) {
                buttons.child(sync_button(ui, state, host, format!("inbox-connect-{id}")))
            } else {
                buttons.child(
                    text(tr!(ui, "file.offline"))
                        .font(type_::LABEL)
                        .color(ui.muted),
                )
            };
            if entry.record.received_at.is_none() {
                buttons.child(
                    text_button(
                        ui,
                        format!("discard-{id}"),
                        tr!(ui, "file.discard"),
                        false,
                        move |s, _| s.inbox.request_remove(id),
                    )
                    .help(tr!(ui, "file.discardHelp")),
                )
            } else {
                buttons
            }
        }
        _ => buttons,
    }
}

fn file_glyph(ui: &Ui, name: &str) -> El {
    use crate::appearance::Accent;
    let suffix = name
        .rsplit_once('.')
        .map_or(String::new(), |(_, s)| s.to_lowercase());
    let (icon, ink) = match suffix.as_str() {
        "png" | "jpeg" | "jpg" | "webp" | "gif" | "bmp" | "tiff" | "avif" | "heic" => {
            (&PHOTO, ui.accent)
        }
        "xlsx" | "xls" | "csv" | "tsv" => (&SHEET, ui.online),
        "gz" | "zip" | "tar" | "zst" | "xz" | "rar" | "7z" => (&ARCHIVE, ui.warning),
        "py" | "sh" | "js" | "ts" | "toml" | "json" | "rs" | "go" | "cpp" | "c" | "html"
        | "css" => (&FILE_CODE, c(Accent::Teal.color(ui.dark))),
        _ => (&DOCUMENT, c(Accent::Blue.color(ui.dark))),
    };
    symbol(icon, 29., ink)
}

fn receipt_time(entry: &Entry) -> Option<DateTime<Local>> {
    let time = i64::try_from(entry.record.received_at?).ok()?;
    DateTime::from_timestamp_secs(time).map(|stamp| stamp.with_timezone(&Local))
}

fn active_fetch_host(state: &AppState) -> String {
    let cur = &state.config.active_page().machine_id;
    state
        .config
        .machine(cur)
        .filter(|m| m.is_local() || (m.remote_daemon && state.hosts.connected(&m.id)))
        .or_else(|| {
            state
                .config
                .machines
                .iter()
                .find(|m| !m.is_local() && m.remote_daemon && state.hosts.connected(&m.id))
        })
        .or_else(|| state.config.machines.iter().find(|m| m.is_local()))
        .map(|m| m.id.clone())
        .unwrap_or_else(|| cur.clone())
}

fn format_eta(ui: &Ui, remaining: u64, rate: u64) -> Option<String> {
    if rate == 0 || remaining == 0 {
        return None;
    }
    let secs = remaining.div_ceil(rate);
    if secs >= 60 {
        Some(tr!(
            ui,
            "file.etaMin",
            minutes = secs / 60,
            seconds = secs % 60
        ))
    } else {
        Some(tr!(ui, "file.eta", seconds = secs))
    }
}

fn item(ui: &Ui, state: &AppState, entry: &Entry) -> El {
    let file = &entry.record.file;
    let id = file.id;
    let ready = entry.phase == FilePhase::Received && !state.inbox.removing(id);
    let checked = ready && state.inbox.selected.contains(&id);
    let (label, ink) = match &entry.phase {
        FilePhase::Received => (
            entry.record.age(),
            if entry.unread { ui.online } else { ui.muted },
        ),
        FilePhase::Waiting => (tr!(ui, "file.waiting").into(), ui.accent),
        FilePhase::Queued => (tr!(ui, "file.queued").into(), ui.muted),
        FilePhase::Offline => (tr!(ui, "file.reconnect").into(), ui.warning),
        FilePhase::Paused(n) => (
            tr!(ui, "file.paused", percent = 100 * n / file.bytes.max(1)),
            ui.muted,
        ),
        FilePhase::Receiving(n) if *n == file.bytes => {
            (tr!(ui, "file.verifying").into(), ui.accent)
        }
        FilePhase::Receiving(n) => {
            let pct = 100 * n / file.bytes.max(1);
            let mut progress = format!(
                "{} · {} / {}",
                tr!(ui, "file.receiving", percent = pct),
                size(*n),
                size(file.bytes)
            );
            if let Some(rate) = state.inbox.speed(&entry.record) {
                progress.push_str(&format!(" · {}/s", size(rate)));
                if let Some(eta) = format_eta(ui, file.bytes.saturating_sub(*n), rate) {
                    progress.push_str(&format!(" · {eta}"));
                }
            }
            (progress, ui.accent)
        }
        FilePhase::Failed(_) => (tr!(ui, "file.failed").into(), ui.warning),
    };
    let mut document = row()
        .key(format!("drag-file-{id}"))
        .size(34., 40.)
        .center()
        .child(file_glyph(ui, &file.name));
    let mut details = col()
        .key(format!("receipt-file-{id}"))
        .grow(1.)
        .min_w(0.)
        .gap(3.);
    let mut title = row().w_full().center_y().gap(7.).child(
        text(file.name.clone())
            .shrink()
            .min_w(0.)
            .truncate_fade()
            .font(label_font(13., 650.))
            .color(ui.foreground)
            .help(if ready {
                tr!(ui, "file.openReceipt", name = file.name)
            } else {
                file.name.clone()
            }),
    );
    if entry.unread {
        title = title.child(dot(ui.accent))
    }
    let meta = format!(
        "{} · {}",
        entry.record.sender_name(ui.messages),
        size(file.bytes)
    );
    details = details.child(title).child(
        text(meta.clone())
            .w_full()
            .truncate_fade()
            .help(meta)
            .font(label_font(11.5, 500.))
            .color(ui.muted),
    );
    if !ready {
        details = details.child(
            text(label.clone())
                .key(format!("transfer-state-{id}"))
                .w_full()
                .truncate_fade()
                .help(label.clone())
                .font(label_font(11.5, 600.))
                .color(ink),
        );
    }
    if ready {
        let path = entry.record.path(&state.inbox.root);
        let is_md = crate::scratchpad::is_markdown_path(&file.name);
        document = document
            .cursor(rune::Cursor::Grab)
            .help(tr!(ui, "file.drag"))
            .drag_out(move |_: &AppState| Some(rune::DragItem::new().file(&path)));
        details = details
            .role("button")
            .label(if is_md {
                tr!(ui, "scratchpad.openFromInbox").to_owned()
            } else {
                tr!(ui, "file.openReceipt", name = file.name)
            })
            .cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut AppState| {
                if is_md {
                    s.open_inbox_file_in_scratchpad(id);
                } else {
                    s.inbox.request_path(id, rune::PathAction::Open);
                }
            });
    }
    let mut line = row()
        .key(format!("file-row-{id}"))
        .w_full()
        .h(if ready { 62. } else { 74. })
        .px(5.)
        .gap(9.)
        .center_y()
        .radius(8.)
        .hover_group()
        .hover(ui.foreground.alpha(0.05));
    if ready {
        line = line.child(
            button(ui, row())
                .key(format!("select-file-{id}"))
                .role("checkbox")
                .checked(checked)
                .label(tr!(ui, "file.select"))
                .size(20., 20.)
                .shrink_by(0.)
                .center()
                .radius(5.)
                .border(1., if checked { ui.accent } else { ui.border })
                .fill(if checked {
                    ui.accent.alpha(0.18)
                } else {
                    rune::Color::TRANSPARENT
                })
                .on_press(move |s: &mut AppState| s.inbox.toggle_selected(id))
                .children(checked.then(|| symbol(&CHECK, 12., ui.accent))),
        );
    }
    line = line.child(document).child(details);
    if ready {
        // Keep the menu anchored to an identifiable row even when the pointer
        // moves into the popover and the usual hover group loses its hover.
        let selected = state.inbox.actions == Some(id) || state.inbox.confirm_remove == Some(id);
        if selected || checked {
            line = line.fill(ui.foreground.alpha(0.05));
        }
        let stamp = receipt_time(entry).map_or(label, |t| t.format("%H:%M").to_string());
        line = line.child(
            row()
                .w(122.)
                .h(32.)
                .child(
                    row()
                        .absolute(0., 0.)
                        .w(122.)
                        .h(32.)
                        .pr(4.)
                        .center_y()
                        .group_opacity(if selected { 0. } else { 1. }, 0.)
                        .child(el().grow(1.))
                        .child(text(stamp).font(label_font(11., 500.)).color(ui.muted)),
                )
                .child(actions::hover(ui, entry, selected)),
        );
    } else {
        line = line.child(transfer_actions(ui, state, entry))
    }
    let mut card = col().key(format!("file-{id}")).w_full().gap(3.).child(line);
    if let FilePhase::Failed(error) = &entry.phase {
        card = card.help(error.clone());
    }
    if let FilePhase::Receiving(n) | FilePhase::Paused(n) = entry.phase {
        let ratio = (n as f32 / file.bytes.max(1) as f32).clamp(0.0, 1.0);
        card = card.child(
            row()
                .key(format!("file-progress-{id}"))
                .h(3.0)
                .w_full()
                .fill(ui.selected_bg)
                .radius(1.5)
                .child(el().flex_basis(0.0).grow(ratio).h_full().fill(ink))
                .child(el().flex_basis(0.0).grow(1.0 - ratio)),
        );
    }
    card
}

fn sync_button(ui: &Ui, state: &AppState, host: String, key: String) -> El {
    if state.hosts.syncing(&host) {
        text(tr!(ui, "inbox.connecting"))
            .font(type_::LABEL)
            .color(ui.accent)
    } else {
        text_button(ui, key, tr!(ui, "inbox.connect"), false, move |s, _| {
            s.sync_inbox(&host)
        })
    }
}

fn servers(ui: &Ui, state: &AppState) -> El {
    let mut list = col().w_full().gap(3.);
    let active = &state.config.active_page().machine_id;
    let mut machines: Vec<_> = state
        .config
        .machines
        .iter()
        .filter(|m| m.is_local() || m.remote_daemon)
        .collect();
    machines.sort_by_key(|m| {
        (
            &m.id != active,
            !(m.is_local() || state.hosts.connected(&m.id)),
        )
    });
    for machine in machines {
        let id = machine.id.clone();
        let name = machine.display_name(ui.messages);
        let connected = machine.is_local() || state.hosts.connected(&id);
        let mut entry = row()
            .w_full()
            .h(48.)
            .px(5.)
            .gap(8.)
            .center_y()
            .key(format!("inbox-host-{id}"))
            .child(dot(if connected { ui.online } else { ui.faint }))
            .child(
                text(name.to_owned())
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade()
                    .font(label_font(13., 600.))
                    .color(ui.foreground),
            );
        if connected {
            if !machine.is_local() && state.inbox_only(&id) {
                let host = id.clone();
                entry = entry.child(glyph_button(
                    ui,
                    format!("stop-inbox-{id}"),
                    tr!(ui, "inbox.detach"),
                    &CLOSE,
                    move |s, _| {
                        if s.inbox_only(&host) {
                            s.detach_host(&host);
                        }
                    },
                ));
            }
            entry = entry.child(
                text_button(
                    ui,
                    format!("send-to-{id}"),
                    tr!(ui, "upload.select"),
                    false,
                    move |s, tx| s.pick_delivery(&id, tx),
                )
                .h(30.)
                .px(10.),
            );
        } else {
            entry = entry.child(sync_button(
                ui,
                state,
                id.clone(),
                format!("sync-inbox-{id}"),
            ));
        }
        list = list.child(entry);
    }
    list
}

fn sent_row(ui: &Ui, state: &AppState, item: &Dispatch) -> El {
    let (label, ink, progress) = match &item.status {
        Delivery::Sending { sent, total } => {
            let text_val = if *total > 0 {
                let pct = (sent.saturating_mul(100) / (*total).max(1)).min(100);
                let mut s = format!("{pct}% · {} / {}", size(*sent), size(*total));
                if let Some(rate) = item.speed {
                    s.push_str(&format!(" · {}/s", size(rate)));
                    if let Some(eta) = format_eta(ui, total.saturating_sub(*sent), rate) {
                        s.push_str(&format!(" · {eta}"));
                    }
                }
                s
            } else {
                tr!(ui, "upload.sending").to_owned()
            };
            let ratio = (*total > 0).then(|| (*sent as f32 / (*total).max(1) as f32).clamp(0., 1.));
            (text_val, ui.accent, ratio)
        }
        Delivery::Sent(_) => (tr!(ui, "upload.sent").to_owned(), ui.muted, None),
        Delivery::Failed(_) => (tr!(ui, "upload.failedShort").to_owned(), ui.warning, None),
    };
    let mut line = row()
        .key(format!("sent-{}", item.id))
        .w_full()
        .h(if progress.is_some() { 68. } else { 60. })
        .px(6.)
        .center_y()
        .gap(10.)
        .radius(8.)
        .hover(ui.foreground.alpha(0.05))
        .child(symbol(&SEND, 16., ink))
        .child(
            col()
                .min_w(0.)
                .grow(1.)
                .gap(3.)
                .child(
                    text(item.name.clone())
                        .truncate_fade()
                        .w_full()
                        .font(label_font(13., 650.))
                        .color(ui.foreground),
                )
                .child(
                    text(format!("{}  ·  {label}", item.machine))
                        .w_full()
                        .truncate_fade()
                        .font(label_font(11.5, 500.))
                        .color(ink),
                ),
        );
    let id = item.id;
    let can_insert = matches!(&item.status, Delivery::Sent(_))
        && !item.host.is_empty()
        && state.focused_id().is_some_and(|sid| {
            state.session(sid).is_some_and(|s| {
                s.alive()
                    && state
                        .config
                        .page(&s.page_id)
                        .is_some_and(|p| p.machine_id == item.host)
            })
        });
    match &item.status {
        Delivery::Sent(path) => {
            if can_insert {
                let insert_path = path.clone();
                line = line.child(glyph_button(
                    ui,
                    format!("insert-sent-{id}"),
                    tr!(ui, "inbox.insertPath"),
                    &PROMPT,
                    move |s, _| {
                        if let Some(sid) = s.focused_id() {
                            let quoted = retty_net::share::shell_quote(&insert_path);
                            s.paste_clipboard(sid, &rune::ClipboardContent::new(quoted));
                        }
                    },
                ));
            }
            let path = path.clone();
            line = line
                .child(glyph_button(
                    ui,
                    format!("copy-sent-{id}"),
                    tr!(ui, "upload.copyPath"),
                    &COPY,
                    move |s, tx| {
                        tx.copy(path.clone());
                        s.acknowledge(tr!("file.copiedPath"));
                    },
                ))
                .child(glyph_button(
                    ui,
                    format!("remove-sent-{id}"),
                    tr!(ui, "upload.removeRecord"),
                    &TRASH,
                    move |s, _| {
                        s.inbox.remove_sent(id);
                    },
                ));
        }
        Delivery::Failed(error) => {
            if item.source.is_some() && !item.host.is_empty() {
                line = line.child(
                    text_button(
                        ui,
                        format!("retry-sent-{id}"),
                        tr!(ui, "upload.retry"),
                        false,
                        move |s, _| s.retry_dispatch(id),
                    )
                    .h(26.)
                    .px(8.),
                );
            }
            line = line
                .child(symbol(&ALERT, 15., ui.warning))
                .child(glyph_button(
                    ui,
                    format!("remove-sent-{id}"),
                    tr!(ui, "upload.removeRecord"),
                    &TRASH,
                    move |s, _| {
                        s.inbox.remove_sent(id);
                    },
                ))
                .help(error.clone())
        }
        Delivery::Sending { .. } => {
            if item.cancel.is_some() {
                line = line.child(glyph_button(
                    ui,
                    format!("cancel-sent-{id}"),
                    tr!(ui, "upload.cancel"),
                    &CLOSE,
                    move |s, _| s.inbox.cancel_dispatch(id),
                ));
            }
        }
    }
    let mut wrap = col().w_full().gap(2.).child(line);
    if let Some(ratio) = progress {
        wrap = wrap.child(
            row()
                .key(format!("sent-progress-{id}"))
                .h(3.0)
                .w_full()
                .fill(ui.selected_bg)
                .radius(1.5)
                .child(el().flex_basis(0.0).grow(ratio).h_full().fill(ui.accent))
                .child(el().flex_basis(0.0).grow(1.0 - ratio)),
        );
    }
    wrap
}

fn search(ui: &Ui, state: &AppState) -> El {
    row()
        .key("inbox-search")
        .w_full()
        .h(34.)
        .gap(7.)
        .center_y()
        .pl(10.)
        .pr(3.)
        .fill(ui.field_bg)
        .radius(8.)
        .border(1., ui.accent.alpha(0.6))
        .child(symbol(&FIND, 15., ui.muted))
        .child(
            text_input(&state.inbox.query, field_font())
                .key("inbox-find")
                .label(tr!(ui, "inbox.search"))
                .single_line()
                .grow(1.)
                .min_w(0.)
                .h(30.)
                .py(5.)
                .color(ui.foreground)
                .caret_style(caret_style(ui))
                .placeholder(tr!(ui, "inbox.searchHint"), ui.muted)
                .help(tr!(ui, "inbox.searchEnter"))
                .on_submit(|s: &mut AppState, _: &mut Tx| {
                    let id = s
                        .inbox
                        .matching()
                        .find(|e| e.phase == FilePhase::Received)
                        .map(|e| e.record.file.id);
                    if let Some(id) = id {
                        s.inbox.request_path(id, rune::PathAction::Open)
                    }
                })
                .on_edit(|s: &mut AppState| {
                    s.inbox.clear_confirmations();
                    s.inbox.limit = crate::inbox::PAGE_SIZE;
                    &mut s.inbox.query
                })
                .on_escape(|s: &mut AppState, tx: &mut Tx| {
                    if s.inbox.query.text.is_empty() {
                        s.inbox.search_open = false;
                    } else {
                        s.inbox.clear_search();
                        tx.focus("inbox-find", false);
                    }
                }),
        )
        .child(
            glyph_button(
                ui,
                "clear-inbox-find",
                tr!(ui, "inbox.clearSearch"),
                &CLOSE,
                |s, tx| {
                    if s.inbox.query.text.is_empty() {
                        s.inbox.search_open = false;
                    } else {
                        s.inbox.clear_search();
                        tx.focus("inbox-find", false);
                    }
                },
            )
            .size(25., 25.),
        )
}

fn filters(ui: &Ui, state: &AppState) -> El {
    let inbox = &state.inbox;
    let mut group = row()
        .w_full()
        .h(36.)
        .center_y()
        .gap(2.)
        .px(3.)
        .fill(ui.field_bg)
        .radius(9.);
    let recv_count = inbox.unread() + inbox.incoming_pending();
    let sent_count = inbox.uploading_count();
    for (id, label, choice) in [
        (
            "inbox-all",
            if recv_count == 0 {
                tr!(ui, "inbox.everything").to_owned()
            } else {
                format!("{} {recv_count}", tr!(ui, "inbox.everything"))
            },
            Filter::All,
        ),
        (
            "inbox-sent",
            if sent_count == 0 {
                tr!(ui, "inbox.sent").to_owned()
            } else {
                format!("{} {sent_count}", tr!(ui, "inbox.sent"))
            },
            Filter::Sent,
        ),
    ] {
        let selected = inbox.filter == choice;
        let mut tab = button(ui, row())
            .key(id)
            .role("button")
            .label(label.clone())
            .checked(selected)
            .h(30.)
            .flex_basis(0.)
            .grow(1.)
            .min_w(0.)
            .center()
            .radius(7.)
            .fill(if selected && ui.reduce_motion {
                ui.raised
            } else {
                rune::Color::TRANSPARENT
            })
            .on_press(move |s: &mut AppState| s.inbox.select(choice));
        if selected && !ui.reduce_motion {
            tab = tab.child(
                el().key(format!("{id}-pill"))
                    .inert()
                    .absolute(0., 0.)
                    .w_full()
                    .h_full()
                    .radius(7.)
                    .fill(ui.raised)
                    .matched("inbox-filter-pill")
                    .matched_in_place()
                    .matched_motion(Spring::snappy(0.22, 0.04)),
            );
        }
        group = group.child(
            tab.child(
                text(label)
                    .key(format!("{id}-label"))
                    .font(label_font(12., if selected { 650. } else { 500. }))
                    .color(if selected { ui.foreground } else { ui.muted })
                    .truncate_fade(),
            ),
        );
    }
    group
}

fn send_header(ui: &Ui) -> El {
    row()
        .key("send-heading")
        .h(30.)
        .w_full()
        .gap(7.)
        .center_y()
        .child(glyph_button(
            ui,
            "send-back",
            tr!(ui, "inbox.back"),
            &BACK,
            |s, _| s.back(),
        ))
        .child(
            text(tr!(ui, "inbox.send"))
                .font(label_font(14., 650.))
                .color(ui.foreground),
        )
}

fn send_help(ui: &Ui, state: &AppState) -> El {
    col()
        .w_full()
        .gap(13.)
        .child(
            row()
                .w_full()
                .h(44.)
                .center_y()
                .px(10.)
                .gap(8.)
                .radius(8.)
                .fill(ui.field_bg)
                .child(symbol(&PROMPT, 16., ui.accent))
                .child(
                    text("retty send ./report.pdf")
                        .font(field_font().mono())
                        .color(ui.foreground)
                        .truncate_fade()
                        .min_w(0.)
                        .grow(1.),
                )
                .child(glyph_button(
                    ui,
                    "copy-send",
                    tr!(ui, "inbox.command"),
                    &COPY,
                    |s, tx| {
                        tx.copy("retty send ./report.pdf".to_owned());
                        s.acknowledge(tr!("inbox.copiedCommand"));
                    },
                )),
        )
        .child(row().child(text_button(
            ui,
            "copy-agent",
            tr!(ui, "inbox.agent"),
            false,
            |s, tx| {
                tx.copy(tr!("inbox.agentInstruction").to_owned());
                s.acknowledge(tr!("inbox.copiedAgent"));
            },
        )))
        .child(el().w_full().h(1.).fill(ui.border))
        .child(servers(ui, state))
        .child(row().child(text_button(
            ui,
            "inbox-manage",
            tr!(ui, "inbox.manage"),
            false,
            |s, _| s.open_servers_settings(),
        )))
}

fn day_title(ui: &Ui, day: Option<NaiveDate>, today: NaiveDate) -> El {
    let name = match day {
        Some(t) if t == today => tr!(ui, "inbox.today").to_owned(),
        Some(t) if today.pred_opt() == Some(t) => tr!(ui, "inbox.yesterday").to_owned(),
        Some(t) => t.format("%Y-%m-%d").to_string(),
        None => tr!(ui, "inbox.servers").to_owned(),
    };
    row()
        .w_full()
        .h(32.)
        .pt(10.)
        .pl(4.)
        .child(text(name).font(label_font(11., 650.)).color(ui.muted))
}

fn read_button(ui: &Ui, key: &'static str, ids: Vec<TransferId>, results: bool) -> El {
    let title = if results {
        tr!(ui, "inbox.readResults", count = ids.len())
    } else {
        tr!(ui, "inbox.readAll", count = ids.len())
    };
    let enabled = !ids.is_empty();
    button(ui, row())
        .key(key)
        .role("button")
        .label(title.clone())
        .focusable(true)
        .disabled(!enabled)
        .opacity(if enabled { 1. } else { 0.6 })
        .h(32.)
        .px(8.)
        .gap(5.)
        .center_y()
        .radius(8.)
        .fill(ui.accent.alpha(if key == "inbox-read" { 0.14 } else { 0. }))
        .on_press(move |s: &mut AppState| s.inbox.mark_read_batch(&ids))
        .children((key == "inbox-read").then(|| symbol(&READ_ALL, 15., ui.accent)))
        .child(
            text(title)
                .font(label_font(12., 600.))
                .color(ui.body)
                .nowrap(),
        )
}

fn list(ui: &Ui, state: &AppState) -> El {
    let inbox = &state.inbox;
    let mut list = col()
        .key(match inbox.filter {
            Filter::All => "inbox-list",
            Filter::Unread => "unread-list",
            Filter::Pending => "pending-list",
            Filter::Sent => "sent-list",
            Filter::Servers => "server-list",
        })
        .w_full()
        .grow(1.)
        .min_h(0.)
        .pb(9.)
        .gap(3.)
        .scroll(rune::ScrollSpec::default());
    let mut matches = inbox.matching().peekable();
    if inbox.filter == Filter::Servers {
        return list.child(send_help(ui, state));
    }
    let mut show_sent = false;
    if !matches!(inbox.filter, Filter::Sent | Filter::Pending) && !inbox.staging_pulls.is_empty() {
        let query = inbox.query.text.trim().to_lowercase();
        for pull in inbox.staging_pulls.iter().filter(|pull| {
            query.is_empty()
                || pull.name.to_lowercase().contains(&query)
                || pull.machine.to_lowercase().contains(&query)
        }) {
            list = list.child(
                row()
                    .key(format!("staging-pull-{}", pull.id))
                    .w_full()
                    .h(56.)
                    .px(8.)
                    .gap(10.)
                    .center_y()
                    .radius(8.)
                    .fill(ui.field_bg)
                    .child(spinner(ui, 14., ui.accent))
                    .child(
                        col()
                            .min_w(0.)
                            .grow(1.)
                            .gap(2.)
                            .child(
                                text(pull.name.clone())
                                    .font(label_font(13., 600.))
                                    .color(ui.foreground)
                                    .w_full()
                                    .truncate_fade(),
                            )
                            .child(
                                text(tr!(ui, "inbox.preparing", machine = pull.machine))
                                    .font(label_font(11.5, 500.))
                                    .color(ui.muted)
                                    .w_full()
                                    .truncate_fade(),
                            ),
                    ),
            );
        }
    }
    if matches!(inbox.filter, Filter::Sent | Filter::Pending) {
        let mut outgoing = inbox.matching_sent();
        let mut last = None;
        let today = Local::now().date_naive();
        for item in outgoing.by_ref().take(inbox.limit) {
            show_sent = true;
            let day = DateTime::from_timestamp_secs(item.time as i64)
                .map(|stamp| stamp.with_timezone(&Local).date_naive());
            if day != last {
                list = list.child(day_title(ui, day, today));
                last = day;
            }
            list = list.child(sent_row(ui, state, item));
        }
        if outgoing.next().is_some() {
            list = list.child(text_button(
                ui,
                "sent-more",
                tr!(ui, "list.more"),
                false,
                |s, _| s.inbox.limit += crate::inbox::PAGE_SIZE,
            ));
        }
    }
    if !show_sent && inbox.staging_pulls.is_empty() && matches.peek().is_none() {
        let (title, help) = if inbox.loading() {
            (tr!(ui, "inbox.loading"), "")
        } else if !inbox.query.text.trim().is_empty() {
            (tr!(ui, "inbox.noMatches"), tr!(ui, "inbox.noMatchesHint"))
        } else if inbox.filter == Filter::Pending {
            (tr!(ui, "inbox.noPending"), tr!(ui, "inbox.noPendingHint"))
        } else if inbox.filter == Filter::Sent {
            (tr!(ui, "inbox.noSent"), tr!(ui, "inbox.sendHint"))
        } else if inbox.filter == Filter::Unread {
            (tr!(ui, "inbox.noUnread"), tr!(ui, "inbox.noUnreadHint"))
        } else {
            (tr!(ui, "inbox.empty"), tr!(ui, "inbox.emptyHint"))
        };
        return list.child(
            col()
                .w_full()
                .gap(13.)
                .px(12.)
                .center()
                .pt(if ui.panel.short { 8. } else { 86. })
                .child(symbol(
                    if inbox.filter == Filter::Unread {
                        &CHECK_CIRCLE
                    } else {
                        &TRAY
                    },
                    36.,
                    ui.accent,
                ))
                .child(text(title).font(label_font(15., 650.)).color(ui.foreground))
                .child(
                    text(help)
                        .font(field_font())
                        .color(ui.muted)
                        .wrap_anywhere()
                        .w_full(),
                )
                .children(
                    (inbox.filter == Filter::All && inbox.query.text.trim().is_empty()).then(
                        || {
                            row()
                                .w_full()
                                .h(38.)
                                .center_y()
                                .px(10.)
                                .gap(8.)
                                .radius(8.)
                                .fill(ui.field_bg)
                                .child(symbol(&PROMPT, 14., ui.accent))
                                .child(
                                    text("retty send ./report.pdf")
                                        .font(field_font().mono())
                                        .color(ui.foreground)
                                        .truncate_fade()
                                        .min_w(0.)
                                        .grow(1.),
                                )
                                .child(glyph_button(
                                    ui,
                                    "copy-send",
                                    tr!(ui, "inbox.command"),
                                    &COPY,
                                    |s, tx| {
                                        tx.copy("retty send ./report.pdf".to_owned());
                                        s.acknowledge(tr!("inbox.copiedCommand"));
                                    },
                                ))
                        },
                    ),
                ),
        );
    }
    let mut items: Vec<_> = matches.collect();
    if inbox.filter == Filter::All {
        items.sort_by_key(|entry| match (&entry.phase, entry.unread) {
            (FilePhase::Received, false) => 2u8,
            (FilePhase::Received, true) => 1u8,
            _ => 0u8,
        });
    }
    let today = Local::now().date_naive();
    let mut last = None;
    for entry in items.into_iter().take(inbox.limit) {
        let day = receipt_time(entry).map(|t| t.date_naive());
        if day != last && day.is_some() {
            list = list.child(day_title(ui, day, today));
        }
        last = day;
        list = list.child(item(ui, state, entry));
    }
    if inbox.matching().count() > inbox.limit {
        list = list.child(row().w_full().center().child(text_button(
            ui,
            "inbox-more",
            tr!(ui, "list.more"),
            false,
            |s, _| s.inbox.limit += crate::inbox::PAGE_SIZE,
        )));
    }
    list
}

fn send_draft_view(ui: &Ui, state: &AppState, draft: &crate::inbox::SendDraft) -> El {
    let drop_hover = state.inbox.drop_hover;
    let mut file_section = col().w_full().gap(6.).child(
        row()
            .w_full()
            .center_y()
            .child(
                text(tr!(ui, "upload.filesSection"))
                    .font(label_font(11.5, 600.))
                    .color(ui.muted)
                    .grow(1.),
            )
            .children((!draft.files.is_empty()).then(|| {
                text(draft.files.len().to_string())
                    .font(label_font(11., 600.).mono())
                    .color(ui.faint)
            })),
    );
    if draft.files.is_empty() {
        file_section = file_section.child(
            button(ui, col())
                .key("send-dropzone")
                .role("button")
                .label(tr!(ui, "upload.dropzoneTitle"))
                .w_full()
                .h(104.)
                .px(14.)
                .gap(5.)
                .center()
                .radius(8.)
                .fill(if drop_hover {
                    ui.accent.alpha(0.12)
                } else {
                    ui.field_bg
                })
                .border(1., if drop_hover { ui.accent } else { ui.border })
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.pick_files_to_send(None, tx);
                })
                .child(symbol(
                    &UPLOAD,
                    18.,
                    if drop_hover { ui.accent } else { ui.muted },
                ))
                .child(
                    text(tr!(ui, "upload.dropzoneTitle"))
                        .font(label_font(12.5, 600.))
                        .color(ui.foreground),
                )
                .child(
                    text(tr!(ui, "upload.dropzoneSub"))
                        .font(label_font(11., 450.))
                        .color(ui.faint),
                ),
        );
    } else {
        for (idx, file) in draft.files.iter().enumerate() {
            let path = file.path.clone();
            file_section = file_section.child(
                row()
                    .key(format!("staged-file-{idx}"))
                    .w_full()
                    .h(42.)
                    .px(8.)
                    .gap(8.)
                    .center_y()
                    .radius(7.)
                    .fill(ui.field_bg)
                    .child(symbol(&DOCUMENT, 16., ui.muted))
                    .child(
                        col()
                            .min_w(0.)
                            .grow(1.)
                            .gap(1.)
                            .child(
                                text(file.name.clone())
                                    .font(label_font(12.5, 600.))
                                    .color(ui.foreground)
                                    .w_full()
                                    .truncate_fade(),
                            )
                            .child(
                                text(size(file.bytes))
                                    .font(label_font(11., 450.).mono())
                                    .color(ui.muted),
                            ),
                    )
                    .child(
                        glyph_button(
                            ui,
                            format!("staged-remove-{idx}"),
                            tr!(ui, "file.cancel"),
                            &CLOSE,
                            move |s, _| {
                                if let Some(d) = &mut s.inbox.send_draft {
                                    d.files.retain(|f| f.path != path);
                                }
                            },
                        )
                        .size(24., 24.),
                    ),
            );
        }
        file_section = file_section.child(
            button(ui, row())
                .key("send-draft-add")
                .role("button")
                .label(tr!(ui, "upload.addFiles"))
                .w_full()
                .h(34.)
                .px(10.)
                .center()
                .radius(7.)
                .fill(if drop_hover {
                    ui.accent.alpha(0.12)
                } else {
                    rune::Color::TRANSPARENT
                })
                .border(1., if drop_hover { ui.accent } else { ui.border })
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.pick_files_to_send(None, tx);
                })
                .child(
                    text(tr!(ui, "upload.addMoreStrip"))
                        .font(label_font(11.5, 500.))
                        .color(if drop_hover { ui.accent } else { ui.muted }),
                ),
        );
    }

    let mut targets_list = col().w_full().gap(5.).child(
        text(tr!(ui, "upload.selectTargets"))
            .font(label_font(11.5, 600.))
            .color(ui.muted),
    );
    let active_id = &state.config.active_page().machine_id;
    let mut machines: Vec<_> = state
        .config
        .machines
        .iter()
        .filter(|m| m.is_local() || m.remote_daemon)
        .collect();
    machines.sort_by_key(|m| {
        (
            !(m.is_local() || state.hosts.connected(&m.id)),
            &m.id != active_id,
        )
    });
    let mut selected_connected = 0usize;
    for machine in machines {
        let id = machine.id.clone();
        let name = machine.display_name(ui.messages).to_owned();
        let connected = machine.is_local() || state.hosts.connected(&id);
        let checked = connected && draft.targets.contains(&id);
        if checked {
            selected_connected += 1;
        }
        let mut entry = row()
            .key(format!("send-target-{id}"))
            .w_full()
            .h(42.)
            .px(8.)
            .gap(8.)
            .center_y()
            .radius(7.)
            .fill(if checked {
                ui.accent.alpha(0.10)
            } else {
                ui.field_bg
            })
            .border(1., if checked { ui.accent } else { ui.border });
        if connected {
            let toggle_id = id.clone();
            entry = button(ui, entry)
                .role("checkbox")
                .checked(checked)
                .label(name.clone())
                .on_press(move |s: &mut AppState| {
                    if let Some(d) = &mut s.inbox.send_draft
                        && !d.targets.remove(&toggle_id)
                    {
                        d.targets.insert(toggle_id.clone());
                    }
                })
                .child(
                    row()
                        .size(18., 18.)
                        .shrink_by(0.)
                        .center()
                        .radius(4.)
                        .border(1., if checked { ui.accent } else { ui.border })
                        .fill(if checked {
                            ui.accent
                        } else {
                            rune::Color::TRANSPARENT
                        })
                        .children(checked.then(|| symbol(&CHECK, 11., ui.accent_text))),
                )
                .child(dot(ui.online))
                .child(
                    text(name)
                        .font(label_font(12.5, 600.))
                        .color(ui.foreground)
                        .grow(1.)
                        .min_w(0.)
                        .truncate_fade(),
                );
        } else {
            entry = entry
                .child(dot(ui.faint))
                .child(
                    text(name)
                        .font(label_font(12.5, 500.))
                        .color(ui.muted)
                        .grow(1.)
                        .min_w(0.)
                        .truncate_fade(),
                )
                .child(sync_button(
                    ui,
                    state,
                    id.clone(),
                    format!("sync-inbox-{id}"),
                ));
        }
        targets_list = targets_list.child(entry);
    }

    let can_submit = !draft.files.is_empty() && selected_connected > 0;
    let submit_label = if draft.files.is_empty() {
        tr!(ui, "upload.needFiles").to_owned()
    } else if selected_connected == 0 {
        tr!(ui, "upload.needTargets").to_owned()
    } else {
        tr!(
            ui,
            "upload.sendFilesToMachines",
            files = draft.files.len(),
            machines = selected_connected
        )
    };
    let body = col()
        .key("send-draft-sheet")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .px(18.)
        .gap(12.)
        .child(
            row()
                .w_full()
                .gap(7.)
                .center_y()
                .child(glyph_button(
                    ui,
                    "send-draft-cancel",
                    tr!(ui, "inbox.back"),
                    &BACK,
                    |s, _| s.inbox.send_draft = None,
                ))
                .child(
                    col()
                        .min_w(0.)
                        .grow(1.)
                        .gap(1.)
                        .child(
                            text(tr!(ui, "inbox.send"))
                                .font(label_font(14., 650.))
                                .color(ui.foreground),
                        )
                        .child(
                            text(tr!(ui, "upload.sendSubtitle"))
                                .font(label_font(11., 450.))
                                .color(ui.faint)
                                .w_full()
                                .truncate_fade(),
                        ),
                ),
        )
        .child(
            col()
                .w_full()
                .min_h(0.)
                .grow(1.)
                .gap(12.)
                .scroll(rune::ScrollSpec::default())
                .child(file_section)
                .child(el().w_full().h(1.).fill(ui.hairline))
                .child(targets_list),
        );

    let footer = row()
        .w_full()
        .h(56.)
        .px(18.)
        .center_y()
        .border_sides([1., 0., 0., 0.], ui.hairline)
        .fill(ui.raised)
        .child(
            text_button(ui, "send-draft-submit", submit_label, can_submit, |s, _| {
                s.commit_send_draft();
            })
            .w_full()
            .h(34.)
            .disabled(!can_submit),
        );

    col()
        .key("inbox-panel")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .accepts_drag(|_s: &AppState, paths| crate::file_drop::acceptable_paths(paths))
        .on_drop_hover(|s: &mut AppState, over, _: &mut Tx| s.inbox.drop_hover = over)
        .on_drop_files(|s: &mut AppState, files, _: &mut Tx| {
            s.inbox.drop_hover = false;
            s.stage_files_for_send(files.to_vec(), None);
        })
        .child(body)
        .child(footer)
}

fn pull_sheet_view(ui: &Ui, state: &AppState) -> El {
    let inbox = &state.inbox;
    let active_id = &state.config.active_page().machine_id;
    let mut machines: Vec<_> = state
        .config
        .machines
        .iter()
        .filter(|m| m.is_local() || m.remote_daemon)
        .collect();
    machines.sort_by_key(|m| {
        (
            !(m.is_local() || state.hosts.connected(&m.id)),
            &m.id != active_id,
        )
    });
    let selected_host = inbox
        .browser
        .as_ref()
        .map(|b| b.host.clone())
        .or_else(|| inbox.fetch_host.clone())
        .unwrap_or_else(|| active_fetch_host(state));
    let mut source_chips = row().w_full().gap(6.).flex_wrap();
    for machine in machines {
        let id = machine.id.clone();
        let name = machine.display_name(ui.messages).to_owned();
        let online = machine.is_local() || state.hosts.connected(&id);
        let active = id == selected_host;
        let pick_id = id.clone();
        source_chips = source_chips.child(
            button(ui, row())
                .key(format!("pull-source-{id}"))
                .role("button")
                .label(name.clone())
                .checked(active)
                .h(30.)
                .px(9.)
                .gap(6.)
                .center_y()
                .radius(7.)
                .fill(if active {
                    ui.accent.alpha(0.14)
                } else {
                    ui.field_bg
                })
                .border(1., if active { ui.accent } else { ui.border })
                .on_press(move |s: &mut AppState| {
                    s.inbox.fetch_host = Some(pick_id.clone());
                    s.inbox.fetch_error = None;
                    s.browse_remote_dir(&pick_id, None);
                })
                .child(dot(if online { ui.online } else { ui.faint }))
                .child(
                    text(name)
                        .font(label_font(12., if active { 650. } else { 500. }))
                        .color(if online || active {
                            ui.foreground
                        } else {
                            ui.muted
                        })
                        .nowrap(),
                ),
        );
    }

    let selected_count = inbox.browser.as_ref().map_or(0, |b| b.selected.len());
    let browser_has_error = inbox.browser.as_ref().is_some_and(|b| b.error.is_some());
    let browser_ready = inbox
        .browser
        .as_ref()
        .is_some_and(|b| !b.loading && b.error.is_none());

    let mut files_head = row().w_full().center_y().gap(6.).child(
        text(tr!(ui, "inbox.pullFilesLabel"))
            .font(label_font(11.5, 600.))
            .color(ui.muted)
            .grow(1.),
    );
    if selected_count > 0 {
        files_head = files_head.child(
            text_button(
                ui,
                "pull-clear-selected",
                tr!(ui, "inbox.pullClearSelected", count = selected_count),
                false,
                |s, _| {
                    if let Some(b) = &mut s.inbox.browser {
                        b.selected.clear();
                    }
                },
            )
            .h(22.)
            .px(7.),
        );
    }

    let quick_path_row = row()
        .w_full()
        .gap(6.)
        .center_y()
        .child(
            text_input(&inbox.fetch_path, field_font().mono())
                .key("inbox-fetch-input")
                .label(tr!(ui, "inbox.fetch"))
                .placeholder(tr!(ui, "inbox.fetchHint"), ui.muted)
                .single_line()
                .min_w(0.)
                .grow(1.)
                .h(30.)
                .px(9.)
                .py(5.)
                .radius(6.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| &mut s.inbox.fetch_path)
                .on_submit(|s: &mut AppState, _: &mut Tx| {
                    s.submit_inbox_fetch();
                })
                .on_escape(|s: &mut AppState, _: &mut Tx| {
                    s.inbox.fetch_open = false;
                    s.inbox.fetch_error = None;
                }),
        )
        .child(
            text_button(
                ui,
                "inbox-fetch-submit",
                tr!(ui, "inbox.fetchSubmit"),
                false,
                |s, _| {
                    s.submit_inbox_fetch();
                },
            )
            .h(30.)
            .px(10.),
        );

    let mut files_section = col()
        .w_full()
        .min_h(0.)
        .grow(1.)
        .gap(8.)
        .child(files_head)
        .child(quick_path_row);
    if let Some(err) = &inbox.fetch_error {
        files_section = files_section.child(
            text(err.clone())
                .key("inbox-fetch-error")
                .font(label_font(11.5, 500.))
                .color(ui.warning)
                .w_full()
                .wrap_anywhere(),
        );
    }
    if browser_ready && let Some(browser) = &inbox.browser {
        files_section = files_section.child(
            text_input(&browser.filter, field_font())
                .key("remote-browser-filter")
                .label(tr!(ui, "inbox.pullFilterHint"))
                .placeholder(tr!(ui, "inbox.pullFilterHint"), ui.muted)
                .single_line()
                .w_full()
                .h(28.)
                .px(9.)
                .py(4.)
                .radius(6.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| &mut s.inbox.browser.as_mut().unwrap().filter),
        );
    }

    let mut dir_box = col()
        .key("inbox-remote-browser")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .radius(8.)
        .fill(ui.field_bg)
        .border(1., ui.border);

    if let Some(browser) = &inbox.browser {
        let b_host = browser.host.clone();
        let cur_dir = browser.path.clone();
        let is_disconnected_remote = state
            .config
            .machine(&b_host)
            .is_some_and(|m| !m.is_local() && m.remote_daemon && !state.hosts.connected(&b_host));
        dir_box = dir_box.child(
            row()
                .w_full()
                .h(28.)
                .px(9.)
                .gap(6.)
                .center_y()
                .fill(ui.raised)
                .border_sides([0., 0., 1., 0.], ui.hairline)
                .child(symbol(&FOLDER_OPEN, 12., ui.faint))
                .child(
                    text(cur_dir.to_string_lossy().into_owned())
                        .font(label_font(10.5, 500.).mono())
                        .color(ui.faint)
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                ),
        );
        let mut dir_scroll = col()
            .w_full()
            .min_h(0.)
            .grow(1.)
            .gap(2.)
            .px(6.)
            .py(6.)
            .scroll(rune::ScrollSpec::default());
        if browser.loading {
            dir_scroll = dir_scroll.child(
                row()
                    .w_full()
                    .h(64.)
                    .gap(8.)
                    .center()
                    .child(spinner(ui, 13., ui.accent))
                    .child(
                        text(tr!(ui, "inbox.browserLoading"))
                            .font(label_font(11.5, 500.))
                            .color(ui.muted),
                    ),
            );
        } else if let Some(err) = &browser.error {
            let mut err_col = col()
                .w_full()
                .grow(1.)
                .px(12.)
                .py(24.)
                .gap(10.)
                .center()
                .child(
                    text(err.clone())
                        .font(label_font(12., 500.))
                        .color(ui.warning)
                        .wrap_anywhere(),
                );
            if is_disconnected_remote {
                err_col = err_col.child(sync_button(
                    ui,
                    state,
                    b_host.clone(),
                    format!("sync-pull-{b_host}"),
                ));
            }
            dir_scroll = dir_scroll.child(err_col);
        } else {
            if let Some(parent) = browser.parent.clone() {
                let h = b_host.clone();
                dir_scroll = dir_scroll.child(
                    button(ui, row())
                        .key("remote-dir-up")
                        .role("button")
                        .label(tr!(ui, "inbox.browserParent"))
                        .w_full()
                        .h(28.)
                        .px(6.)
                        .gap(6.)
                        .center_y()
                        .radius(5.)
                        .on_press(move |s: &mut AppState| {
                            s.browse_remote_dir(&h, Some(parent.clone()));
                        })
                        .child(symbol(&BACK, 12., ui.muted))
                        .child(
                            text("..")
                                .font(label_font(11.5, 600.).mono())
                                .color(ui.body),
                        ),
                );
            }
            let filter_q = browser.filter.text.trim().to_lowercase();
            let mut shown = 0usize;
            for (idx, entry) in browser.entries.iter().enumerate() {
                if !filter_q.is_empty() && !entry.name.to_lowercase().contains(&filter_q) {
                    continue;
                }
                shown += 1;
                if entry.is_dir {
                    let next = cur_dir.join(&entry.name);
                    let h = b_host.clone();
                    dir_scroll = dir_scroll.child(
                        button(ui, row())
                            .key(format!("remote-dir-{idx}"))
                            .role("button")
                            .label(entry.name.clone())
                            .w_full()
                            .h(29.)
                            .px(6.)
                            .gap(6.)
                            .center_y()
                            .radius(5.)
                            .on_press(move |s: &mut AppState| {
                                s.browse_remote_dir(&h, Some(next.clone()));
                            })
                            .child(symbol(&FOLDER_OPEN, 13., ui.accent))
                            .child(
                                text(entry.name.clone())
                                    .font(label_font(11.5, 600.).mono())
                                    .color(ui.foreground)
                                    .grow(1.)
                                    .min_w(0.)
                                    .truncate_fade(),
                            ),
                    );
                } else {
                    let name = entry.name.clone();
                    let full_path = cur_dir.join(&name);
                    let picked = browser.selected.contains(&full_path);
                    let toggle_path = full_path.clone();
                    dir_scroll = dir_scroll.child(
                        button(ui, row())
                            .key(format!("remote-file-{idx}"))
                            .role("checkbox")
                            .checked(picked)
                            .label(name.clone())
                            .w_full()
                            .h(29.)
                            .px(6.)
                            .gap(6.)
                            .center_y()
                            .radius(5.)
                            .fill(if picked {
                                ui.accent.alpha(0.14)
                            } else {
                                rune::Color::TRANSPARENT
                            })
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = &mut s.inbox.browser
                                    && !b.selected.remove(&toggle_path)
                                {
                                    b.selected.insert(toggle_path.clone());
                                }
                            })
                            .child(
                                row()
                                    .size(15., 15.)
                                    .shrink_by(0.)
                                    .center()
                                    .radius(3.)
                                    .border(1., if picked { ui.accent } else { ui.border })
                                    .fill(if picked {
                                        ui.accent
                                    } else {
                                        rune::Color::TRANSPARENT
                                    })
                                    .children(picked.then(|| symbol(&CHECK, 10., ui.accent_text))),
                            )
                            .child(
                                text(name)
                                    .font(label_font(11.5, 450.).mono())
                                    .color(ui.foreground)
                                    .grow(1.)
                                    .min_w(0.)
                                    .truncate_fade(),
                            )
                            .child(
                                text(size(entry.bytes))
                                    .font(label_font(10.5, 450.).mono())
                                    .color(ui.faint)
                                    .nowrap(),
                            ),
                    );
                }
            }
            if shown == 0 {
                dir_scroll = dir_scroll.child(
                    row().w_full().h(64.).center().child(
                        text(if filter_q.is_empty() {
                            tr!(ui, "inbox.browserEmpty")
                        } else {
                            tr!(ui, "inbox.noMatches")
                        })
                        .font(label_font(11.5, 500.))
                        .color(ui.faint),
                    ),
                );
            }
        }
        dir_box = dir_box.child(dir_scroll);
    }

    files_section = files_section.child(dir_box);

    let can_pull = selected_count > 0 && !browser_has_error;
    let pull_label = if selected_count > 0 {
        tr!(ui, "inbox.pullSubmitCount", count = selected_count)
    } else {
        tr!(ui, "inbox.pullSubmitEmpty").to_owned()
    };

    let body = col()
        .key("pull-sheet")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .px(18.)
        .gap(10.)
        .child(
            row()
                .w_full()
                .gap(7.)
                .center_y()
                .child(glyph_button(
                    ui,
                    "pull-sheet-cancel",
                    tr!(ui, "inbox.back"),
                    &BACK,
                    |s, _| {
                        s.inbox.fetch_open = false;
                        s.inbox.fetch_error = None;
                    },
                ))
                .child(
                    col()
                        .min_w(0.)
                        .grow(1.)
                        .gap(1.)
                        .child(
                            text(tr!(ui, "inbox.fetch"))
                                .font(label_font(14., 650.))
                                .color(ui.foreground),
                        )
                        .child(
                            text(tr!(ui, "inbox.pullSubtitle"))
                                .font(label_font(11., 450.))
                                .color(ui.faint)
                                .w_full()
                                .truncate_fade(),
                        ),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(6.)
                .child(
                    text(tr!(ui, "inbox.pullSourceLabel"))
                        .font(label_font(11.5, 600.))
                        .color(ui.muted),
                )
                .child(source_chips),
        )
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child(files_section);

    let footer = row()
        .w_full()
        .h(56.)
        .px(18.)
        .center_y()
        .border_sides([1., 0., 0., 0.], ui.hairline)
        .fill(ui.raised)
        .child(
            text_button(
                ui,
                "inbox-remote-pull-selected",
                pull_label,
                can_pull,
                |s, _| {
                    s.pull_selected_remote_files();
                },
            )
            .w_full()
            .h(34.)
            .disabled(!can_pull),
        );

    let mut panel = col()
        .key("inbox-panel")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .accepts_drag(|_s: &AppState, paths| crate::file_drop::acceptable_paths(paths))
        .on_drop_hover(|s: &mut AppState, over, _: &mut Tx| s.inbox.drop_hover = over)
        .on_drop_files(|s: &mut AppState, files, _: &mut Tx| {
            s.inbox.drop_hover = false;
            s.stage_files_for_send(files.to_vec(), None);
        })
        .child(body)
        .child(footer);
    if inbox.drop_hover {
        panel = panel.child(
            row().inert().absolute(0., 12.).w_full().px(12.).child(
                row()
                    .w_full()
                    .h(34.)
                    .center()
                    .radius(7.)
                    .fill(ui.raised)
                    .border(1., ui.accent)
                    .child(
                        text(tr!(ui, "inbox.dropToSend"))
                            .font(label_font(12., 600.))
                            .color(ui.accent),
                    ),
            ),
        );
    }
    panel
}

pub(super) fn body(ui: &Ui, state: &AppState, overlays: &mut Vec<El>) -> El {
    let inbox = &state.inbox;
    if let Some(menu) = confirm::file(ui, state).or_else(|| actions::menu(ui, state)) {
        overlays.push(menu);
    }
    if let Some(draft) = &inbox.send_draft {
        return send_draft_view(ui, state, draft);
    }
    if inbox.fetch_open {
        return pull_sheet_view(ui, state);
    }
    let sending = inbox.filter == Filter::Servers;
    let mut page = col()
        .key("inbox-body")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .px(18.)
        .gap(if ui.panel.short { 8. } else { 12. });
    if sending {
        page = page.child(send_header(ui));
    } else {
        if inbox.search_open {
            page = page.child(search(ui, state))
        }
        page = page.child(filters(ui, state));
        let selected_ids = inbox.selected_received_ids();
        if !selected_ids.is_empty() && inbox.filter != Filter::Sent {
            let count = selected_ids.len();
            let export_ids = selected_ids.clone();
            let forward_ids = selected_ids.clone();
            page = page.child(
                row()
                    .key("inbox-selection-bar")
                    .w_full()
                    .h(34.)
                    .px(8.)
                    .gap(6.)
                    .center_y()
                    .radius(7.)
                    .fill(ui.field_bg)
                    .border(1., ui.border)
                    .child(
                        text(tr!(ui, "inbox.selectedCount", count = count))
                            .font(label_font(11.5, 600.))
                            .color(ui.foreground)
                            .min_w(0.)
                            .nowrap()
                            .truncate_fade()
                            .grow(1.),
                    )
                    .child(
                        text_button(
                            ui,
                            "inbox-export-selected",
                            tr!(ui, "inbox.exportSelected", count = count),
                            true,
                            move |_, tx| {
                                let ids = export_ids.clone();
                                let opts = rune::FileDialogOptions {
                                    title: tr!("settings.downloadDirChoose").into(),
                                    ..Default::default()
                                };
                                tx.open_folder(
                                    opts,
                                    move |s: &mut AppState, result, _| match result {
                                        Ok(Some(folder)) => s.inbox.export_many(ids, folder),
                                        Ok(None) => {}
                                        Err(e) => s.warn(tr!(
                                            "file.dialogError",
                                            error = format_args!("{e:?}")
                                        )),
                                    },
                                );
                            },
                        )
                        .h(24.)
                        .px(8.),
                    )
                    .child(
                        text_button(
                            ui,
                            "inbox-forward-selected",
                            tr!(ui, "inbox.forwardSelected", count = count),
                            false,
                            move |s, _| s.forward_received_to_send(forward_ids.clone()),
                        )
                        .h(24.)
                        .px(8.),
                    )
                    .child(
                        glyph_button(
                            ui,
                            "inbox-clear-selected",
                            tr!(ui, "inbox.clearSelection"),
                            &CLOSE,
                            |s, _| s.inbox.clear_selected(),
                        )
                        .size(24., 24.),
                    ),
            );
        } else if inbox.filter != Filter::Sent && inbox.pending_acceptable_count() >= 2 {
            let count = inbox.pending_acceptable_count();
            page = page.child(
                row().w_full().center_y().child(el().grow(1.)).child(
                    text_button(
                        ui,
                        "inbox-accept-all",
                        tr!(ui, "inbox.acceptAll", count = count),
                        true,
                        |s, _| {
                            s.inbox.accept_all();
                        },
                    )
                    .h(26.)
                    .px(10.),
                ),
            );
        }
    }
    let mut body = col()
        .key("inbox-panel")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .accepts_drag(|_s: &AppState, paths| crate::file_drop::acceptable_paths(paths))
        .on_drop_hover(|s: &mut AppState, over, _: &mut Tx| s.inbox.drop_hover = over)
        .on_drop_files(|s: &mut AppState, files, _: &mut Tx| {
            s.inbox.drop_hover = false;
            s.stage_files_for_send(files.to_vec(), None);
        })
        .child(page.child(list(ui, state)));
    if inbox.drop_hover {
        body = body.child(
            row().inert().absolute(0., 12.).w_full().px(12.).child(
                row()
                    .w_full()
                    .h(34.)
                    .center()
                    .radius(7.)
                    .fill(ui.raised)
                    .border(1., ui.accent)
                    .child(
                        text(tr!(ui, "inbox.dropToSend"))
                            .font(label_font(12., 600.))
                            .color(ui.accent),
                    ),
            ),
        );
    }
    if !sending {
        let has_remote_daemon = state
            .config
            .machines
            .iter()
            .any(|m| !m.is_local() && m.remote_daemon);
        let fetch_default_host = active_fetch_host(state);
        let mut footer = row()
            .h(if ui.panel.short { 48. } else { 58. })
            .w_full()
            .px(12.)
            .center_y()
            .gap(6.)
            .border_sides([1., 0., 0., 0.], ui.foreground.alpha(0.075))
            .fill(ui.raised)
            .child(
                button(ui, row())
                    .key("inbox-fetch-toggle")
                    .role("button")
                    .label(tr!(ui, "inbox.fetch"))
                    .px(8.)
                    .h(32.)
                    .gap(5.)
                    .center_y()
                    .radius(7.)
                    .fill(ui.panel_bg)
                    .border(1., ui.border)
                    .on_press(move |s: &mut AppState, _: &mut Tx| {
                        let host = fetch_default_host.clone();
                        s.inbox.send_draft = None;
                        s.inbox.fetch_open = true;
                        s.inbox.fetch_error = None;
                        s.inbox.fetch_host = Some(host.clone());
                        s.browse_remote_dir(&host, None);
                    })
                    .child(symbol(&IMPORT, 13.5, ui.muted))
                    .child(
                        text(tr!(ui, "inbox.fetch"))
                            .color(ui.foreground)
                            .font(label_font(12., 600.))
                            .nowrap(),
                    ),
            )
            .child(
                button(ui, row())
                    .key("inbox-send")
                    .role("button")
                    .label(tr!(ui, "inbox.send"))
                    .px(8.)
                    .h(32.)
                    .gap(5.)
                    .center_y()
                    .radius(7.)
                    .fill(ui.panel_bg)
                    .border(1., ui.border)
                    .on_press(|s: &mut AppState, _: &mut Tx| {
                        s.open_send_draft(None);
                    })
                    .child(symbol(&UPLOAD, 13.5, ui.muted))
                    .child(
                        text(tr!(ui, "inbox.send"))
                            .color(ui.foreground)
                            .font(label_font(12., 600.))
                            .nowrap(),
                    ),
            )
            .children(has_remote_daemon.then(|| {
                glyph_button(
                    ui,
                    "inbox-servers",
                    tr!(ui, "inbox.servers"),
                    &SERVER,
                    |s, _| s.inbox.select(Filter::Servers),
                )
                .size(28., 28.)
            }))
            .child(el().grow(1.));
        type ClearAction = (&'static str, fn(&mut AppState));
        let clear_action: Option<ClearAction> = match inbox.filter {
            Filter::All | Filter::Unread if inbox.clearable_received() > 0 => {
                Some((tr!(ui, "inbox.clear"), |s| s.inbox.request_clear_received()))
            }
            Filter::Sent if inbox.clearable_sent() > 0 => {
                Some((tr!(ui, "inbox.clearSent"), |s| s.inbox.request_clear_sent()))
            }
            Filter::Pending if inbox.clearable_pending() > 0 => {
                Some((tr!(ui, "inbox.clear"), |s| s.inbox.request_clear_pending()))
            }
            _ => None,
        };
        if let Some((label, action)) = clear_action {
            footer = footer.child(
                button(ui, row())
                    .key("inbox-clear")
                    .role("button")
                    .label(label)
                    .focusable(true)
                    .preserve_focus_on_press(false)
                    .h(34.)
                    .px(9.)
                    .gap(6.)
                    .center_y()
                    .radius(8.)
                    .on_press(move |s: &mut AppState| action(s))
                    .child(symbol(&TRASH, 15., ui.muted))
                    .child(text(label).font(label_font(12., 600.)).color(ui.body)),
            );
        }
        if inbox.unread() > 0 && inbox.filter != Filter::Sent {
            let all: Vec<_> = inbox
                .entries
                .iter()
                .filter(|e| e.unread)
                .map(|e| e.record.file.id)
                .collect();
            if !inbox.query.text.trim().is_empty() || inbox.filter == Filter::Pending {
                let results = inbox
                    .matching()
                    .filter(|e| e.unread)
                    .map(|e| e.record.file.id)
                    .collect();
                body = body.child(
                    row()
                        .key("inbox-read-scope")
                        .w_full()
                        .px(14.)
                        .py(3.)
                        .center_y()
                        .border_sides([1., 0., 0., 0.], ui.hairline)
                        .child(read_button(ui, "inbox-read-all", all, false))
                        .child(el().grow(1.))
                        .child(read_button(ui, "inbox-read", results, true)),
                );
            } else {
                footer = footer.child(read_button(ui, "inbox-read", all, false));
            }
        }
        body = body.child(footer);
    }
    body
}
