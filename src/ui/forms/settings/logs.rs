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

    // Header matching Settings -> General / Shortcuts (`lead` rhythm: 19pt title + quiet right actions).
    let header_actions = row()
        .shrink_by(0.)
        .flex_wrap()
        .center_y()
        .gap(6.)
        .child(ghost_action(
            ui,
            "logs-open-folder",
            tr!(ui, "logs.openFolder"),
            Some(&FOLDER_OPEN),
            |s, tx| s.open_logs_dir(tx),
        ))
        .child(
            text_button(
                ui,
                "logs-copy-report",
                tr!(ui, "logs.copyReport"),
                false,
                |s, tx| s.copy_diagnostic_report(tx),
            )
            .h(30.)
            .px(11.),
        );

    let mut page = col().key("settings-logs-page").w_full().gap(16.).child(
        col()
            .w_full()
            .gap(4.)
            .child(
                row()
                    .w_full()
                    .min_w(0.)
                    .min_h(40.)
                    .flex_wrap()
                    .gap(10.)
                    .center_y()
                    .child(
                        text(tr!(ui, "logs.title"))
                            .font(label_font(19., 650.))
                            .color(ui.foreground)
                            .min_w(180.)
                            .grow(1.)
                            .wrap_anywhere(),
                    )
                    .child(header_actions),
            )
            .child(
                text(tr!(ui, "logs.subtitle"))
                    .font(label_font(12.25, 450.))
                    .color(ui.muted)
                    .w_full()
                    .wrap_anywhere(),
            ),
    );

    // Card 1: File logging toggle + calm hairline-separated status & path footer.
    let status_label = if file_active {
        tr!(ui, "logs.statusActive")
    } else {
        tr!(ui, "logs.statusMemoryOnly")
    };
    let status_dot_color = if file_active { ui.online } else { ui.faint };
    let status_text_color = if file_active { ui.body } else { ui.muted };

    let logging_card = col()
        .key("logs-config-card")
        .w_full()
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(col().w_full().px(16.).py(12.).child(switch(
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
        )))
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child(
            row()
                .w_full()
                .min_w(0.)
                .px(16.)
                .py(10.)
                .center_y()
                .gap(8.)
                .flex_wrap()
                .child(
                    row()
                        .shrink_by(0.)
                        .center_y()
                        .gap(6.)
                        .child(el().size(7., 7.).radius(3.5).fill(status_dot_color))
                        .child(
                            text(status_label)
                                .font(label_font(12., 560.))
                                .color(status_text_color)
                                .nowrap(),
                        ),
                )
                .child(
                    text(path_display)
                        .font(label_font(12., 450.).mono())
                        .color(ui.faint)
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
                .px(3.)
                .child(
                    text(format!(
                        "{} ({})",
                        tr!(ui, "errors.title"),
                        state.active_errors.len()
                    ))
                    .font(label_font(12.5, 650.))
                    .color(ui.danger)
                    .min_w(0.)
                    .grow(1.),
                )
                .child(ghost_action(
                    ui,
                    "logs-dismiss-all",
                    tr!(ui, "errors.dismissAll"),
                    None,
                    |s, _| s.dismiss_all_errors(),
                )),
        );
        for err in &state.active_errors {
            errs = errs.child(error_strip::active_card(ui, state, err));
        }
        page = page.child(errs);
    }

    // Card 2: Unified log viewer card with integrated segmented filter + ghost toolbar.
    let filter_tray = row()
        .key("logs-filter-group")
        .role("tablist")
        .h(30.)
        .px(2.)
        .gap(2.)
        .shrink_by(0.)
        .center_y()
        .radius(8.)
        .fill(ui.raised)
        .border(1., ui.hairline)
        .child(segment_tab(
            ui,
            "logs-filter-all",
            tr!(ui, "logs.filterAll", count = total),
            !errors_only,
            |s| s.debug_log_errors_only = false,
        ))
        .child(segment_tab(
            ui,
            "logs-filter-errors",
            tr!(ui, "logs.filterErrors", count = error_count),
            errors_only,
            |s| s.debug_log_errors_only = true,
        ));

    let toolbar = row()
        .key("logs-toolbar")
        .w_full()
        .min_w(0.)
        .px(14.)
        .py(10.)
        .flex_wrap()
        .center_y()
        .gap(8.)
        .child(filter_tray)
        .child(el().grow(1.).min_w(0.))
        .child(
            row()
                .shrink_by(0.)
                .center_y()
                .gap(4.)
                .child(ghost_action(
                    ui,
                    "logs-copy-lines",
                    tr!(ui, "logs.copyLogs"),
                    Some(&COPY),
                    |s, tx| {
                        let only = s.debug_log_errors_only;
                        s.copy_debug_logs(only, tx);
                    },
                ))
                .child(ghost_action(
                    ui,
                    "logs-clear",
                    tr!(ui, "logs.clear"),
                    Some(&TRASH),
                    |s, _| s.clear_debug_logs(),
                )),
        );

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
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(toolbar)
        .child(el().w_full().h(1.).fill(ui.hairline));

    if filtered.is_empty() {
        viewer = viewer.child(
            row().w_full().px(16.).py(28.).center().child(
                text(if errors_only {
                    tr!(ui, "logs.emptyErrors")
                } else {
                    tr!(ui, "logs.empty")
                })
                .font(label_font(12.25, 480.))
                .color(ui.muted)
                .wrap_anywhere(),
            ),
        );
    } else {
        let mut list = col()
            .key("logs-entry-list")
            .w_full()
            .min_w(0.)
            .max_h(if ui.panel.short { 180. } else { 360. })
            .min_h(0.)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(14.)
            .scroll_margin(16.)
            .px(14.)
            .py(6.);
        for (idx, entry) in filtered.into_iter().enumerate() {
            let (level_color, msg_color) = match entry.level {
                LogLevel::Error => (ui.danger, ui.danger),
                LogLevel::Warn => (ui.warning, ui.foreground),
                LogLevel::Info => (ui.muted, ui.body),
                LogLevel::Debug => (ui.faint, ui.muted),
            };
            let short_time = entry
                .timestamp
                .split_once(' ')
                .map_or(entry.timestamp.as_str(), |(_, t)| t.trim_end_matches('Z'));
            let mut item = col()
                .key(format!("log-entry-{}", entry.seq))
                .w_full()
                .min_w(0.)
                .py(6.)
                .gap(2.)
                .child(
                    row()
                        .w_full()
                        .min_w(0.)
                        .center_y()
                        .gap(8.)
                        .flex_wrap()
                        .child(
                            text(entry.level.as_str())
                                .font(label_font(12., 650.).mono())
                                .color(level_color)
                                .nowrap(),
                        )
                        .child(
                            text(entry.component)
                                .font(label_font(12., 540.).mono())
                                .color(ui.muted)
                                .nowrap(),
                        )
                        .child(el().grow(1.).min_w(0.))
                        .child(
                            text(short_time.to_owned())
                                .font(label_font(12., 450.).mono())
                                .color(ui.faint)
                                .nowrap(),
                        ),
                )
                .child(
                    text(entry.message)
                        .font(label_font(12., 460.).mono())
                        .color(msg_color)
                        .w_full()
                        .wrap_anywhere(),
                );
            if idx > 0 {
                item = item.border_sides([1., 0., 0., 0.], ui.hairline);
            }
            list = list.child(item);
        }
        viewer = viewer.child(list);
    }

    page.child(viewer)
}

fn segment_tab(
    ui: &Ui,
    key: &'static str,
    label: String,
    active: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let mut btn = button(ui, row())
        .key(key)
        .role("tab")
        .a11y_selected(active)
        .label(label.clone())
        .h(24.)
        .px(10.)
        .center_y()
        .radius(6.)
        .fill(if active {
            ui.accent.alpha(if ui.dark { 0.16 } else { 0.12 })
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(on_press)
        .child(
            text(label)
                .font(label_font(12., if active { 620. } else { 520. }))
                .color(if active { ui.accent } else { ui.body })
                .nowrap(),
        );
    if active {
        btn = btn.border(1., ui.accent.alpha(0.35));
    }
    btn
}

fn ghost_action(
    ui: &Ui,
    key: &'static str,
    label: &'static str,
    icon: Option<&'static rune::Icon>,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let mut node = button(ui, row())
        .key(key)
        .role("button")
        .label(label)
        .h(30.)
        .px(8.)
        .gap(6.)
        .center_y()
        .radius(7.)
        .on_press(on_press);
    if let Some(ic) = icon {
        node = node.child(symbol(ic, 14., ui.muted));
    }
    node.child(
        text(label)
            .font(label_font(12., 580.))
            .color(ui.muted)
            .nowrap(),
    )
}
