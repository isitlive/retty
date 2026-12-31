//! Unified non-truncating diagnostic error strips shared across inline panels and global alerts.

use std::sync::Arc;

use rune::{El, ScrollSpec, Tx};

use super::*;
use crate::debug_log::ActiveError;

pub(super) type StripAction = Arc<dyn Fn(&mut AppState, &mut Tx) + Send + Sync>;

/// Visual tone for an error strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StripTone {
    Error,
}

impl StripTone {
    fn color(self, ui: &Ui) -> rune::Color {
        match self {
            Self::Error => ui.danger,
        }
    }
}

/// Configuration for a unified diagnostic error strip.
pub(super) struct StripSpec<'a> {
    pub key: String,
    pub tone: StripTone,
    pub title: String,
    pub message: &'a str,
    pub count: usize,
    pub max_body_h: f32,
    pub floating: bool,
    pub width: Option<f32>,
    pub copy_key: Option<String>,
    pub show_logs: bool,
    pub logs_key: Option<String>,
    pub dismiss: Option<(String, String, StripAction)>,
    pub primary_action: Option<(String, String, StripAction)>,
    pub secondary_action: Option<(String, String, StripAction)>,
}

/// Renders an inline contextual error strip inside cards, forms, modals, and detail drawers.
pub(super) fn inline(
    ui: &Ui,
    key: impl Into<String>,
    message: &str,
    copy_key: Option<String>,
) -> El {
    let key = key.into();
    let max_body_h = if ui.panel.short { 96. } else { 156. };
    render(
        ui,
        StripSpec {
            copy_key: Some(copy_key.unwrap_or_else(|| format!("{key}-copy"))),
            key,
            tone: StripTone::Error,
            title: tr!(ui, "errors.title").to_owned(),
            message,
            count: 1,
            max_body_h,
            floating: false,
            width: None,
            show_logs: true,
            logs_key: None,
            dismiss: None,
            primary_action: None,
            secondary_action: None,
        },
    )
}

/// Renders an inline form validation error strip without a "View logs" redirect
/// (validation errors are local form feedback, never written to debug logs).
pub(super) fn inline_validation(
    ui: &Ui,
    key: impl Into<String>,
    message: &str,
    copy_key: Option<String>,
) -> El {
    let key = key.into();
    let max_body_h = if ui.panel.short { 96. } else { 156. };
    render(
        ui,
        StripSpec {
            copy_key: Some(copy_key.unwrap_or_else(|| format!("{key}-copy"))),
            key,
            tone: StripTone::Error,
            title: tr!(ui, "errors.validationTitle").to_owned(),
            message,
            count: 1,
            max_body_h,
            floating: false,
            width: None,
            show_logs: false,
            logs_key: None,
            dismiss: None,
            primary_action: None,
            secondary_action: None,
        },
    )
}

/// Renders an inline contextual error strip with an explicit title and dismiss action.
#[cfg(unix)]
pub(super) fn inline_dismissible(
    ui: &Ui,
    key: impl Into<String>,
    title: String,
    message: &str,
    copy_key: Option<String>,
    dismiss_key: String,
    on_dismiss: StripAction,
) -> El {
    let key = key.into();
    let max_body_h = if ui.panel.short { 96. } else { 156. };
    render(
        ui,
        StripSpec {
            copy_key: Some(copy_key.unwrap_or_else(|| format!("{key}-copy"))),
            key,
            tone: StripTone::Error,
            title,
            message,
            count: 1,
            max_body_h,
            floating: false,
            width: None,
            show_logs: true,
            logs_key: None,
            dismiss: Some((
                dismiss_key,
                tr!(ui, "errors.dismiss").to_owned(),
                on_dismiss,
            )),
            primary_action: None,
            secondary_action: None,
        },
    )
}

/// Renders the global top-center persistent error banner for an [`ActiveError`].
pub(super) fn banner(
    ui: &Ui,
    state: &AppState,
    err: &ActiveError,
    extra_count: usize,
    width: f32,
    max_body_h: f32,
) -> El {
    let title = format_error_title(ui, state, err);
    let err_id = err.id;
    let total = extra_count + 1;
    let primary_action = if extra_count > 0 {
        Some((
            "notice-more-errors".into(),
            tr!(ui, "errors.viewAll", count = total),
            Arc::new(|s: &mut AppState, _: &mut Tx| s.open_debug_logs()) as StripAction,
        ))
    } else {
        None
    };
    let secondary_action = if extra_count > 0 {
        Some((
            "notice-dismiss-all".into(),
            tr!(ui, "errors.dismissAll").to_owned(),
            Arc::new(|s: &mut AppState, _: &mut Tx| s.dismiss_all_errors()) as StripAction,
        ))
    } else {
        None
    };
    render(
        ui,
        StripSpec {
            key: format!("notice-error-{}", err.id),
            tone: StripTone::Error,
            title,
            message: &err.message,
            count: err.count,
            max_body_h,
            floating: true,
            width: Some(width),
            copy_key: Some("notice-copy".into()),
            // The multi-error footer already opens the logs.
            show_logs: extra_count == 0,
            logs_key: Some("notice-logs".into()),
            dismiss: Some((
                "notice-dismiss".into(),
                tr!(ui, "errors.dismiss").to_owned(),
                Arc::new(move |s: &mut AppState, _: &mut Tx| s.dismiss_active_error(err_id)),
            )),
            primary_action,
            secondary_action,
        },
    )
}

/// Renders an inline card for an [`ActiveError`] inside Settings -> Logs.
pub(super) fn active_card(ui: &Ui, state: &AppState, err: &ActiveError) -> El {
    let err_id = err.id;
    let key = format!("logs-active-error-{err_id}");
    render(
        ui,
        StripSpec {
            key: key.clone(),
            tone: StripTone::Error,
            title: format_error_title(ui, state, err),
            message: &err.message,
            count: err.count,
            max_body_h: 120.,
            floating: false,
            width: None,
            copy_key: Some(format!("{key}-copy")),
            show_logs: false,
            logs_key: None,
            dismiss: Some((
                format!("{key}-dismiss"),
                tr!(ui, "errors.dismiss").to_owned(),
                Arc::new(move |s: &mut AppState, _: &mut Tx| s.dismiss_active_error(err_id)),
            )),
            primary_action: None,
            secondary_action: None,
        },
    )
}

fn format_error_title(ui: &Ui, state: &AppState, err: &ActiveError) -> String {
    // Keep diagnostic source IDs in the logs. The visible heading names the
    // operation and, when available, the machine the user can act on.
    let base = match err.source {
        "host" | "ssh" => tr!(ui, "errors.hostTitle"),
        "share" => tr!(ui, "errors.shareTitle"),
        "daemon" => tr!(ui, "errors.daemonTitle"),
        "net_helper" => tr!(ui, "errors.helperTitle"),
        "forward" => tr!(ui, "errors.forwardTitle"),
        "route" => tr!(ui, "errors.routeTitle"),
        "relay" => tr!(ui, "errors.relayTitle"),
        "storage" => tr!(ui, "errors.storageTitle"),
        "logs" => tr!(ui, "errors.logsTitle"),
        _ => tr!(ui, "errors.title"),
    };
    match err
        .host
        .as_deref()
        .and_then(|host| state.config.machine(host))
    {
        Some(machine) => format!("{base} · {}", machine.display_name(ui.messages)),
        None => base.to_owned(),
    }
}

pub(super) fn render(ui: &Ui, spec: StripSpec<'_>) -> El {
    let key_base = spec.key.clone();
    let accent = spec.tone.color(ui);
    let trimmed = spec.message.trim();
    let copy_text = trimmed.to_owned();

    let mut left = row()
        .min_w(0.)
        .grow(1.)
        .center_y()
        .gap(6.)
        .child(symbol(&ALERT, icon_size::CONTROL, accent).shrink_by(0.))
        .child(
            text(spec.title)
                .font(label_font(13., 640.))
                .color(accent)
                .min_w(0.)
                .shrink_by(1.)
                .wrap_anywhere(),
        );
    if spec.count > 1 {
        left = left.child(
            row()
                .shrink_by(0.)
                .px(5.)
                .py(1.)
                .radius(5.)
                .fill(accent.alpha(0.10))
                .child(
                    text(tr!(ui, "errors.occurrences", count = spec.count))
                        .font(label_font(12., 600.))
                        .color(accent)
                        .nowrap(),
                ),
        );
    }

    let mut actions = row().shrink_by(0.).center_y().gap(2.);
    if !trimmed.is_empty()
        && let Some(copy_key) = spec.copy_key
    {
        let payload = copy_text.clone();
        actions = actions.child(strip_icon_btn(
            ui,
            copy_key,
            &COPY,
            tr!(ui, "errors.copy").to_owned(),
            ui.muted,
            Arc::new(move |s: &mut AppState, tx: &mut Tx| {
                tx.copy(payload.clone());
                s.acknowledge(tr!("errors.copied"));
            }),
        ));
    }
    if spec.show_logs {
        let logs_key = spec.logs_key.unwrap_or_else(|| format!("{key_base}-logs"));
        actions = actions.child(strip_icon_btn(
            ui,
            logs_key,
            &FILE_CODE,
            tr!(ui, "errors.viewLogs").to_owned(),
            ui.muted,
            Arc::new(|s: &mut AppState, _: &mut Tx| s.open_debug_logs()),
        ));
    }
    if let Some((dismiss_key, tip, cb)) = spec.dismiss {
        actions = actions.child(strip_icon_btn(ui, dismiss_key, &CLOSE, tip, ui.muted, cb));
    }

    let header = row()
        .w_full()
        .min_w(0.)
        .center_y()
        .gap(8.)
        .child(left)
        .child(actions);

    let mut box_el = col()
        .key(spec.key)
        .min_w(0.)
        .px(12.)
        .py(9.)
        .gap(6.)
        .radius(9.);

    box_el = if let Some(w) = spec.width {
        box_el.w(w)
    } else {
        box_el.w_full()
    };

    box_el = if spec.floating {
        box_el
            .radius(12.)
            .fill(ui.raised)
            .border(1., ui.border)
            .box_shadow(rune::Shadow {
                y: 4.,
                blur: 16.,
                color: c(0x050615).alpha(0.24),
                ..Default::default()
            })
    } else {
        box_el
            .fill(accent.alpha(if ui.dark { 0.075 } else { 0.05 }))
            .border(1., accent.alpha(0.20))
    };

    box_el = box_el.child(header);

    if !trimmed.is_empty() {
        box_el = box_el.child(
            col()
                .key(format!("{key_base}-body"))
                .w_full()
                .min_w(0.)
                .max_h(spec.max_body_h.max(36.))
                .min_h(0.)
                .scroll(ScrollSpec::default())
                .child(
                    text(copy_text)
                        .font(label_font(13., 480.))
                        .color(ui.foreground)
                        .w_full()
                        .wrap_anywhere()
                        .text_wrap(rune::text::TextWrap::Balance),
                ),
        );
    }

    if spec.primary_action.is_some() || spec.secondary_action.is_some() {
        let mut footer = row().w_full().min_w(0.).center_y().gap(6.);
        if let Some((k, label, cb)) = spec.primary_action {
            footer = footer.child(strip_text_btn(ui, k, label, ui.accent, cb));
        }
        footer = footer.child(el().grow(1.).min_w(0.));
        if let Some((k, label, cb)) = spec.secondary_action {
            footer = footer.child(strip_text_btn(ui, k, label, ui.muted, cb));
        }
        box_el = box_el.child(footer);
    }

    box_el
}

fn strip_icon_btn(
    ui: &Ui,
    key: String,
    icon: &'static rune::Icon,
    tip: String,
    color: rune::Color,
    on_press: StripAction,
) -> El {
    button(ui, row())
        .key(key)
        .role("button")
        .label(tip.clone())
        .size(28., 28.)
        .center()
        .radius(7.)
        .hover(ui.foreground.alpha(0.09))
        .help(tip)
        .on_press(move |s: &mut AppState, tx: &mut Tx| on_press(s, tx))
        .child(symbol(icon, icon_size::INLINE, color))
}

fn strip_text_btn(
    ui: &Ui,
    key: String,
    label: String,
    color: rune::Color,
    on_press: StripAction,
) -> El {
    button(ui, row())
        .key(key)
        .role("button")
        .label(label.clone())
        .h(24.)
        .px(8.)
        .center_y()
        .radius(6.)
        .fill(ui.raised.alpha(0.75))
        .border(1., ui.border)
        .on_press(move |s: &mut AppState, tx: &mut Tx| on_press(s, tx))
        .child(
            text(label)
                .font(label_font(12., 560.))
                .color(color)
                .nowrap(),
        )
}
