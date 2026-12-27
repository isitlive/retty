//! Canvas actions stay in reach even at the minimum dock width.
use super::*;
use crate::shortcuts::{KeyBinding, ShortcutKey};

pub(super) fn upload_status(ui: &Ui, id: usize) -> El {
    let target = ui.titles.get(&id).map_or("", String::as_str);
    row()
        .key("canvas-upload")
        .w_full()
        .px(12.)
        .h(36.)
        .gap(6.)
        .center_y()
        .fill(ui.accent.alpha(0.08))
        .child(
            text(tr!(ui, "canvas.staging", target = target))
                .font(label_font(12., 550.))
                .color(ui.body)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        )
        .child(
            text_button(
                ui,
                "canvas-cancel-upload",
                tr!(ui, "canvas.cancelUpload"),
                false,
                move |s, _| {
                    s.scratchpad.cancel_delivery(id);
                    s.focus_canvas_editor();
                },
            )
            .h(28.)
            .px(8.)
            .focusable(true)
            .press_on_return()
            .focus_ring(1.5, 1., ui.accent),
        )
}

fn format_button(
    ui: &Ui,
    id: usize,
    key: &'static str,
    symbol: &'static str,
    name: &'static str,
    action: MarkdownAction,
) -> El {
    button(ui, row())
        .key(key)
        .role("button")
        .label(name)
        .help(name)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, 1., ui.accent)
        .size(26., 26.)
        .center()
        .radius(6.)
        .fill(ui.raised)
        .on_press(move |s: &mut AppState| {
            s.scratchpad.apply_markdown_action(id, action);
            s.focus_canvas_editor();
        })
        .child(
            text(symbol)
                .font(label_font(11.5, 650.).mono())
                .color(ui.body),
        )
}

pub(super) fn delivery_blocked(
    ui: &Ui,
    state: &AppState,
    id: usize,
    edit: &rune::TextEdit,
) -> Option<&'static str> {
    if !state.session(id).is_some_and(|s| s.alive()) {
        Some(tr!(ui, "canvas.unavailable"))
    } else if state.scratchpad.is_staging(id) {
        Some(tr!(ui, "canvas.uploadBusy"))
    } else if edit.preedit().is_some() {
        Some(tr!(ui, "scratchpad.composing"))
    } else {
        None
    }
}

fn delivery_button(ui: &Ui, send: bool, file: bool, blocked: Option<&str>, keys: bool) -> El {
    let available = blocked.is_none();
    let (key, title, hint) = match (send, file) {
        (true, true) => (
            "scratchpad-send",
            tr!(ui, "canvas.sendingFile"),
            tr!(ui, "canvas.fileSendHelp"),
        ),
        (true, false) => (
            "scratchpad-send",
            tr!(ui, "canvas.send"),
            tr!(ui, "canvas.sendHelp"),
        ),
        (false, true) => (
            "scratchpad-fill",
            tr!(ui, "canvas.fileOnly"),
            tr!(ui, "canvas.fileHelp"),
        ),
        (false, false) => (
            "scratchpad-fill",
            tr!(ui, "canvas.fill"),
            tr!(ui, "canvas.fillHelp"),
        ),
    };
    let binding = KeyBinding::new(true, false, false, !send, ShortcutKey::Enter).display();
    let description = format!("{hint}  {binding}");
    let color = if send { ui.foreground } else { ui.accent_text };
    let mut control = button(ui, row())
        .key(key)
        .role("button")
        .label(description.clone())
        .help(blocked.unwrap_or(&description).to_owned())
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, 1., ui.accent)
        .disabled(!available)
        .opacity(if available { 1. } else { 0.55 })
        .h(28.)
        .min_w(if send { 108. } else { 72. })
        .shrink_by(0.)
        .px(9.)
        .gap(5.)
        .center()
        .radius(7.)
        .fill(if send { ui.raised } else { ui.accent })
        .border(1., if send { ui.border } else { ui.accent })
        .children(send.then(|| symbol(&SEND, 12., color)))
        .child(
            text(title)
                .font(label_font(11.5, 610.))
                .color(color)
                .nowrap(),
        )
        .children(keys.then(|| {
            text(binding)
                .font(label_font(10.5, 500.))
                .color(color)
                .nowrap()
        }));
    if available {
        control = control.on_press(move |s: &mut AppState| {
            if send {
                s.inject_scratchpad()
            } else {
                s.inject_scratchpad_only()
            }
        });
    }
    control
}

pub(super) fn composer_actions(ui: &Ui, state: &AppState, id: usize, width: f32) -> El {
    let composer = &state.scratchpad.canvas(id).composer;
    let bracketed = state
        .session(id)
        .is_some_and(|s| s.screen().bracketed_paste());
    let auto = state.scratchpad.auto_as_file(id, bracketed);
    let file = auto || composer.as_file;
    let file_label = if auto {
        tr!(ui, "canvas.autoFileShort")
    } else {
        tr!(ui, "canvas.file")
    };
    let mut file_button = button(ui, row())
        .key("scratchpad-as-file")
        .role("switch")
        .label(file_label)
        .checked(file)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, 1., ui.accent)
        .help(if auto {
            tr!(ui, "canvas.autoFile")
        } else {
            tr!(ui, "scratchpad.asFileHelp")
        })
        .h(26.)
        .px(7.)
        .gap(4.)
        .center()
        .radius(6.)
        .fill(if file {
            ui.accent.alpha(0.16)
        } else {
            ui.raised
        })
        .child(symbol(
            &DOCUMENT,
            12.,
            if file { ui.accent } else { ui.muted },
        ))
        .child(
            text(if file {
                format!("✓ {file_label}")
            } else {
                file_label.to_owned()
            })
            .font(label_font(11.5, 580.))
            .color(if file { ui.foreground } else { ui.body })
            .nowrap(),
        );
    if auto {
        file_button = file_button.disabled(true);
    } else {
        file_button = file_button.on_press(move |s: &mut AppState| {
            let c = &mut s.scratchpad.canvas_mut(id).composer;
            c.as_file = !c.as_file;
            s.focus_canvas_editor();
        });
    }
    let format = row()
        .key("canvas-format-actions")
        .h(28.)
        .gap(4.)
        .center_y()
        .child(format_button(
            ui,
            id,
            "canvas-fmt-bold",
            "B",
            tr!(ui, "canvas.formatBold"),
            MarkdownAction::Bold,
        ))
        .child(format_button(
            ui,
            id,
            "canvas-fmt-code",
            "<>",
            tr!(ui, "canvas.formatCode"),
            MarkdownAction::InlineCode,
        ))
        .child(format_button(
            ui,
            id,
            "canvas-fmt-list",
            "•",
            tr!(ui, "canvas.formatList"),
            MarkdownAction::BulletList,
        ))
        .child(format_button(
            ui,
            id,
            "canvas-fmt-link",
            "[]",
            tr!(ui, "canvas.formatLink"),
            MarkdownAction::Link,
        ))
        .child(file_button);
    let failed = composer
        .attachments
        .iter()
        .find(|a| matches!(a.status, AttachmentStatus::Failed(_)))
        .map(|a| tr!(ui, "scratchpad.attachmentFailed", name = a.name));
    let blocked = delivery_blocked(ui, state, id, &composer.edit)
        .or_else(|| composer.is_empty().then(|| tr!(ui, "scratchpad.empty")))
        .or_else(|| {
            composer
                .has_uploading_attachments()
                .then(|| tr!(ui, "scratchpad.uploadingBusy"))
        })
        .or(failed.as_deref());
    let actions = row()
        .key("canvas-delivery-actions")
        .center_y()
        .gap(5.)
        .h(30.)
        .children((!composer.is_empty()).then(|| {
            glyph_button(
                ui,
                "scratchpad-clear-draft",
                tr!(ui, "scratchpad.clearDraft"),
                &TRASH,
                move |s, _| {
                    s.scratchpad.clear_composer_draft(id);
                    s.focus_canvas_editor();
                },
            )
            .focusable(true)
            .press_on_return()
            .focus_ring(1.5, 1., ui.accent)
            .size(26., 26.)
        }))
        .child(delivery_button(ui, false, file, blocked, width >= 664.))
        .child(delivery_button(ui, true, file, blocked, width >= 664.));
    if width < super::COMPACT_WIDTH {
        col()
            .w_full()
            .px(10.)
            .gap(4.)
            .shrink_by(0.)
            .child(format)
            .child(row().w_full().child(el().grow(1.)).child(actions))
    } else {
        row()
            .w_full()
            .px(12.)
            .gap(6.)
            .center_y()
            .shrink_by(0.)
            .child(format)
            .child(el().grow(1.))
            .child(actions)
    }
}
