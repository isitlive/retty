//! Settings -> Diagnostics & Debug Logs (`诊断日志`).
//!
//! Reads only in-memory buffered entries from `crate::debug_log`; disk writes and exports
//! are delegated to `AppState` methods so `src/ui/` performs zero direct I/O.

use retty_net::diag::LogLevel;
use rune::{ScrollSpec, Tx};

use super::*;
use crate::debug_log::{current_log_path, is_file_logging_enabled, logs_dir, snapshot};
use crate::ui::error_strip;

pub(super) fn view(ui: &Ui, state: &AppState, form: &SettingsForm) -> El {
    let entries = snapshot();
    let total = entries.len();
    let error_count = entries
        .iter()
        .filter(|e| matches!(e.level, LogLevel::Error | LogLevel::Warn))
        .count();
    let errors_only = state.debug_log_errors_only;
    let file_active = is_file_logging_enabled();
    let path_display = current_log_path()
        .unwrap_or_else(|| logs_dir().join("retty.log"))
        .display()
        .to_string();

    let mut page = col().key("settings-logs-page").w_full().gap(16.).child(
        col()
            .w_full()
            .gap(4.)
            .child(
                text(tr!(ui, "logs.title"))
                    .font(label_font(15., 650.))
                    .color(ui.foreground)
                    .w_full()
                    .wrap_anywhere(),
            )
            .child(
                text(tr!(ui, "logs.subtitle"))
                    .font(label_font(12.25, 450.))
                    .color(ui.muted)
                    .w_full()
                    .wrap_anywhere(),
            ),
    );

    let status_label = if file_active {
        tr!(ui, "logs.statusActive")
    } else {
        tr!(ui, "logs.statusMemoryOnly")
    };
    let status_color = if file_active { ui.accent } else { ui.muted };

    let logging_card = col()
        .key("logs-config-card")
        .w_full()
        .px(16.)
        .py(12.)
        .gap(10.)
        .radius(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(switch(
            ui,
            "setting-debug-log",
            tr!(ui, "logs.fileLogging"),
            tr!(ui, "logs.fileLoggingHelp"),
            form.debug_log,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.debug_log = !f.debug_log;
                    s.apply_settings_now();
                }
            },
        ))
        .child(
            row()
                .w_full()
                .min_w(0.)
                .center_y()
                .gap(8.)
                .flex_wrap()
                .child(
                    row()
                        .shrink_by(0.)
                        .px(8.)
                        .py(3.)
                        .radius(999.)
                        .fill(status_color.alpha(0.14))
                        .border(1., status_color.alpha(0.32))
                        .child(
                            text(status_label)
                                .font(label_font(11.5, 600.))
                                .color(status_color)
                                .nowrap(),
                        ),
                )
                .child(
                    text(format!("{}: {path_display}", tr!(ui, "logs.path")))
                        .font(label_font(11.5, 450.).mono())
                        .color(ui.muted)
                        .min_w(0.)
                        .grow(1.)
                        .wrap_anywhere(),
                ),
        );
    page = page.child(logging_card);

    if !state.active_errors.is_empty() {
        let mut errs = col().key("logs-active-errors").w_full().gap(8.).child(
            row()
                .w_full()
                .min_w(0.)
                .center_y()
                .gap(8.)
                .child(
                    text(format!(
                        "{} ({})",
                        tr!(ui, "errors.title"),
                        state.active_errors.len()
                    ))
                    .font(label_font(13., 620.))
                    .color(ui.danger)
                    .min_w(0.)
                    .grow(1.),
                )
                .child(action_btn(
                    ui,
                    "logs-dismiss-all".into(),
                    tr!(ui, "errors.dismissAll", count = state.active_errors.len()),
                    None,
                    |s, _| s.dismiss_all_errors(),
                )),
        );
        for err in &state.active_errors {
            errs = errs.child(error_strip::active_card(ui, state, err));
        }
        page = page.child(errs);
    }

    let filter_bar = row()
        .key("logs-toolbar")
        .w_full()
        .min_w(0.)
        .flex_wrap()
        .center_y()
        .gap(8.)
        .child(filter_pill(
            ui,
            "logs-filter-all",
            tr!(ui, "logs.filterAll", count = total),
            !errors_only,
            |s| s.debug_log_errors_only = false,
        ))
        .child(filter_pill(
            ui,
            "logs-filter-errors",
            tr!(ui, "logs.filterErrors", count = error_count),
            errors_only,
            |s| s.debug_log_errors_only = true,
        ))
        .child(el().grow(1.).min_w(0.))
        .child(action_btn(
            ui,
            "logs-copy-report".into(),
            tr!(ui, "logs.copyReport").to_owned(),
            Some(&COPY),
            |s, tx| s.copy_diagnostic_report(tx),
        ))
        .child(action_btn(
            ui,
            "logs-copy-lines".into(),
            tr!(ui, "logs.copyLogs").to_owned(),
            Some(&DOCUMENT),
            |s, tx| {
                let only = s.debug_log_errors_only;
                s.copy_debug_logs(only, tx);
            },
        ))
        .child(action_btn(
            ui,
            "logs-open-folder".into(),
            tr!(ui, "logs.openFolder").to_owned(),
            Some(&FOLDER_OPEN),
            |s, tx| s.open_logs_dir(tx),
        ))
        .child(action_btn(
            ui,
            "logs-clear".into(),
            tr!(ui, "logs.clear").to_owned(),
            Some(&TRASH),
            |s, _| s.clear_debug_logs(),
        ));

    page = page.child(filter_bar);

    let filtered: Vec<_> = entries
        .into_iter()
        .rev()
        .filter(|e| !errors_only || matches!(e.level, LogLevel::Error | LogLevel::Warn))
        .take(150)
        .collect();

    let mut viewer = col()
        .key("logs-viewer-card")
        .w_full()
        .min_w(0.)
        .px(14.)
        .py(12.)
        .gap(8.)
        .radius(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(
            text(tr!(ui, "logs.summary", total = total, errors = error_count))
                .font(label_font(11.75, 520.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        );

    if filtered.is_empty() {
        viewer = viewer.child(
            text(if errors_only {
                tr!(ui, "logs.emptyErrors")
            } else {
                tr!(ui, "logs.empty")
            })
            .font(label_font(12.25, 450.))
            .color(ui.muted)
            .w_full()
            .wrap_anywhere()
            .py(12.),
        );
    } else {
        let mut list = col()
            .key("logs-entry-list")
            .w_full()
            .min_w(0.)
            .max_h(if ui.panel.short { 160. } else { 320. })
            .min_h(0.)
            .scroll(ScrollSpec::default())
            .gap(4.);
        for entry in filtered {
            let color = match entry.level {
                LogLevel::Error => ui.danger,
                LogLevel::Warn => ui.warning,
                LogLevel::Info => ui.body,
                LogLevel::Debug => ui.muted,
            };
            list = list.child(
                text(entry.format_line())
                    .key(format!("log-entry-{}", entry.seq))
                    .font(label_font(11.5, 450.).mono())
                    .color(color)
                    .w_full()
                    .wrap_anywhere(),
            );
        }
        viewer = viewer.child(list);
    }

    page.child(viewer)
}

fn filter_pill(
    ui: &Ui,
    key: &'static str,
    label: String,
    active: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    button(ui, row())
        .key(key)
        .role("tab")
        .a11y_selected(active)
        .label(label.clone())
        .h(28.)
        .px(10.)
        .center_y()
        .radius(7.)
        .fill(if active {
            ui.accent.alpha(0.16)
        } else {
            ui.raised
        })
        .border(1., if active { ui.accent } else { ui.border })
        .on_press(on_press)
        .child(
            text(label)
                .font(label_font(12., if active { 600. } else { 500. }))
                .color(if active { ui.accent } else { ui.body })
                .nowrap(),
        )
}

fn action_btn(
    ui: &Ui,
    key: String,
    label: String,
    icon: Option<&'static rune::Icon>,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let mut node = button(ui, row())
        .key(key)
        .role("button")
        .label(label.clone())
        .h(28.)
        .px(10.)
        .gap(6.)
        .center_y()
        .radius(7.)
        .fill(ui.raised)
        .border(1., ui.border)
        .on_press(on_press);
    if let Some(ic) = icon {
        node = node.child(symbol(ic, 12.5, ui.body));
    }
    node.child(
        text(label)
            .font(label_font(12., 540.))
            .color(ui.body)
            .nowrap(),
    )
}
