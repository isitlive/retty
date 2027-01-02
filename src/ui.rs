//! Desktop workspace. Dialogs and drawers are independent layers, so opening one never
//! changes terminal geometry or interrupts a program.

mod avatar;
mod board;
mod chrome;
mod commands;
mod confirm;
mod error_strip;
mod forms;
mod graph_canvas;
mod home;
pub(crate) mod icons;
#[cfg(unix)]
mod inbox;
#[cfg(any(unix, test))]
mod markdown;
mod panes;
mod switcher;
pub(crate) mod tabs;
mod theme;
mod tools;
mod tools_network;
mod tooltip;

use forms::panel;
use icons::*;
use panes::search_bar;
use tabs::{link_preview, tab_bar};
use theme::Ui;
pub(crate) use theme::UiTheme;

use rune::tok::type_;
use rune::{
    Cx, Drag, El, ImePurpose, KeyEvent, Phase, TextEdit, TextStyle, Tx, WheelEvent, col, el, row,
    text, text_input,
};
use rune::{Spring, SpringPair, Transition};

use crate::app::{AppState, PRIMARY_PANE, Panel, TabDrag};
use crate::interact::SEARCH_FIELD;
use crate::manage::RENAME_FIELD;
use crate::render::Overlay;

fn present(state: &AppState, node: El, x: f32, y: f32) -> El {
    if state.reduce_motion() || state.system_reduced_motion.get() {
        node
    } else {
        node.transition(
            Transition::offset(x, y)
                .combined(Transition::opacity())
                .springs(SpringPair::new(
                    Spring::snappy(0.27, 0.01),
                    Spring::smooth(0.19, 0.0),
                )),
        )
    }
}

fn present_solid(state: &AppState, node: El, x: f32, y: f32) -> El {
    if state.reduce_motion() || state.system_reduced_motion.get() || (x == 0. && y == 0.) {
        node
    } else {
        node.transition(Transition::offset(x, y).springs(SpringPair::new(
            Spring::snappy(0.22, 0.01),
            Spring::smooth(0.16, 0.0),
        )))
    }
}

const BREATHE_STOPS: &[(f32, f32)] = &[(0.0, 1.0), (0.5, 0.36), (1.0, 1.0)];

const BREATHE_CYCLE: rune::Cycle = rune::Cycle {
    period: 1.5,
    phase: 0.0,
    stops: BREATHE_STOPS,
    still: 1.0,
    fps: 30.0,
};

fn spinner(ui: &Ui, size: f32, color: rune::Color) -> El {
    rune_kit_core::Loader::new()
        .size(size)
        .color(color)
        .paused(ui.reduce_motion)
        .build(&ui_kit(ui))
}

fn working_color(ui: &Ui) -> rune::Color {
    c(if ui.dark { 0x80baff } else { 0x3268b4 })
}

fn working_indicator(ui: &Ui, size: f32) -> El {
    spinner(ui, size, working_color(ui))
}

fn caret_style(ui: &Ui) -> rune::CaretStyle {
    let base = rune::CaretStyle::new().width(2.0).radius(1.0);
    if ui.reduce_motion {
        base
    } else {
        base.pulse(std::time::Duration::from_millis(1100))
    }
}
fn button(ui: &Ui, node: El) -> El {
    let node = node
        .preserve_focus_on_press(true)
        .cursor(rune::Cursor::Pointer)
        .hover(ui.foreground.alpha(0.075))
        .press(ui.foreground.alpha(0.10));
    if ui.reduce_motion {
        node
    } else {
        node.press_scale(0.96)
            .press_motion(Spring::smooth(0.12, 0.0), Spring::snappy(0.22, 0.05))
    }
}

pub(crate) const TITLEBAR_HEIGHT: f32 = 44.0;
pub(crate) const SPLIT_GAP: f32 = 8.0;
const CARD_PAD_X: f32 = 8.0;
const CARD_PAD_TOP: f32 = 5.0;
const CARD_PAD_BOTTOM: f32 = 8.0;
const CARD_RADIUS: f32 = 8.5;
const DOCK_GAP: f32 = 8.0;
const LIGHT_PADDING: f32 = (TITLEBAR_HEIGHT - rune::Chrome::TRAFFIC_LIGHT) / 2.0;
/// AppKit keeps its native buttons. The Work Mode tab row and Control Mode header share their centre line.
pub const CHROME: rune::Chrome = rune::Chrome {
    traffic_lights: Some((LIGHT_PADDING, LIGHT_PADDING)),
    drag_regions: true,
    ..rune::Chrome::DEFAULT
};
/// Pointer travel that turns a tab press into a drag onto the panes.
pub(crate) const TAB_DROP_DISTANCE: f32 = 36.0;

fn c(value: u32) -> rune::Color {
    rune::Color::srgb(value)
}

/// Cells in the hidden text that measures the monospace advance.
const PROBE_CELLS: usize = 20;

fn terminal_font(state: &AppState) -> TextStyle {
    grid_font_with_line_height(state.font_size(), state.config.line_height)
}

fn grid_font_with_line_height(size: f32, line_height: f32) -> TextStyle {
    TextStyle::new(size, 400.0)
        .mono()
        .features("'kern' 0, 'calt' 0, 'liga' 0, 'clig' 0")
        .lh(AppState::line_height_for_ratio(size, line_height))
}

/// Unified UI typography scale across all desktop pages:
/// - Page hero / heading: 19–20 pt
/// - Top bar title: 15 pt
/// - Card / section heading: 14–16 pt
/// - Primary body, labels, tabs, sidebar, inputs: 13 pt (`field_font()`)
/// - Secondary captions, paths, metadata, hints: 12 pt (legibility floor)
pub(crate) fn label_font(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).lh((size * 1.45).round())
}
fn field_font() -> TextStyle {
    label_font(13., 500.)
}

fn glyph_button(
    ui: &Ui,
    key: impl Into<String>,
    label: impl Into<String>,
    image: &'static rune::Icon,
    action: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let label = tooltip::action(&label.into());
    button(ui, row())
        .key(key.into())
        .role("button")
        .label(label.clone())
        .help(label)
        .size(30., 30.)
        .center()
        .radius(7.)
        .on_press(action)
        .child(symbol(image, 17., ui.body))
}

fn glyph_button_tip(
    ui: &Ui,
    key: impl Into<String>,
    label: impl Into<String>,
    help: impl Into<String>,
    image: &'static rune::Icon,
    action: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let label = tooltip::action(&label.into());
    button(ui, row())
        .key(key.into())
        .role("button")
        .label(label)
        .help(help.into())
        .size(30., 30.)
        .center()
        .radius(7.)
        .on_press(action)
        .child(symbol(image, 17., ui.body))
}

fn close_button(
    ui: &Ui,
    key: impl Into<String>,
    action: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let label = tr!(ui, "form.close");
    glyph_button_tip(
        ui,
        key,
        label,
        tooltip::action_shortcut(label, "Esc"),
        &CLOSE,
        action,
    )
}

fn text_button(
    ui: &Ui,
    key: impl Into<String>,
    label: impl Into<String>,
    primary: bool,
    action: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let label = label.into();
    button(ui, row())
        .key(key.into())
        .role("button")
        .label(label.clone())
        .h(34.0)
        .px(14.0)
        .center()
        .radius(8.0)
        .fill(if primary { ui.accent } else { ui.raised })
        .on_press(action)
        .child(text(label).font(label_font(13., 650.)).color(if primary {
            ui.accent_text
        } else {
            ui.foreground
        }))
}

/// Interactive SSH terminal keystroke-echo latency thresholds (round-trip time).
/// Unlike web pages where 200 ms feels snappy, remote terminal typing waits a full
/// round-trip before every character echoes on screen:
/// - `< 50 ms`:     imperceptible, feels local; zero hesitation in Vim/TUI.
/// - `50..120 ms`:  mild elastic echo lag on rapid typing or backspace, still usable.
/// - `>= 120 ms`:   visible lag trailing keystrokes and sluggish TUI responsiveness.
const TERMINAL_RTT_NOTICEABLE_MS: u128 = 50;
const TERMINAL_RTT_SLUGGISH_MS: u128 = 120;

fn terminal_latency_color(ui: &Ui, duration: std::time::Duration) -> rune::Color {
    let ms = duration.as_millis();
    if ms >= TERMINAL_RTT_SLUGGISH_MS {
        ui.danger
    } else if ms >= TERMINAL_RTT_NOTICEABLE_MS {
        ui.warning
    } else {
        ui.online
    }
}

fn terminal_latency_tier_desc(ui: &Ui, duration: std::time::Duration) -> &'static str {
    let ms = duration.as_millis();
    if ms >= TERMINAL_RTT_SLUGGISH_MS {
        tr!(ui, "latency.tierSluggish")
    } else if ms >= TERMINAL_RTT_NOTICEABLE_MS {
        tr!(ui, "latency.tierNoticeable")
    } else {
        tr!(ui, "latency.tierSmooth")
    }
}

fn latency_duration(duration: std::time::Duration) -> String {
    if duration.as_millis() == 0 {
        "<1 ms".into()
    } else {
        format!("{} ms", duration.as_millis())
    }
}

fn latency(
    ui: &Ui,
    state: &AppState,
    target: Option<crate::latency::Endpoint>,
    key: impl Into<String>,
) -> Option<El> {
    use crate::latency::{Endpoint, Reading, Service};
    let target = target?;
    let service = state.probes.service(&target);
    let mut help = match target {
        Endpoint::Ssh(..) | Endpoint::Direct(..) => tr!(ui, "latency.tcp").to_owned(),
        #[cfg(unix)]
        Endpoint::Tunnel(_) => tr!(ui, "latency.tunnel").to_owned(),
        Endpoint::Relay { .. } => tr!(ui, "latency.relay").to_owned(),
    };
    if matches!(target, Endpoint::Ssh(..) | Endpoint::Direct(..)) {
        help.push_str(&format!("\n{}", tr!(ui, "latency.auth")));
    }
    let (label, color) = match state.probes.get(&target)? {
        Reading::Timed(d) => {
            let value = latency_duration(d);
            let prefix = match (&target, service) {
                (Endpoint::Ssh(..) | Endpoint::Direct(..), Service::Ssh) => "SSH ",
                (Endpoint::Ssh(..) | Endpoint::Direct(..), _) => "TCP ",
                #[cfg(unix)]
                (Endpoint::Tunnel(_), _) => "",
                (Endpoint::Relay { .. }, _) => "",
            };
            (
                format!("{prefix}{value}"),
                if service == Service::Other {
                    ui.warning
                } else {
                    terminal_latency_color(ui, d)
                },
            )
        }
        Reading::Pending => ("…".into(), ui.faint),
        Reading::Unknown => (tr!(ui, "latency.unknown").to_owned(), ui.faint),
        Reading::TimedOut => (tr!(ui, "latency.timeout").to_owned(), ui.danger),
        Reading::Unreachable => (tr!(ui, "latency.unreachable").to_owned(), ui.danger),
    };
    Some(
        text(label)
            .key(key.into())
            .help(help)
            .font(label_font(12., 550.))
            .color(color),
    )
}

fn dot(color: rune::Color) -> El {
    el().size(6.0, 6.0).radius(3.0).fill(color)
}

#[derive(Clone, Copy)]
struct PanelLayout {
    chrome: rune::ChromeInsets,
    width: f32,
    height: f32,
    short: bool,
}

fn floating(ui: &Ui, node: El, radius: f32) -> El {
    node.fill(ui.panel_bg)
        .radius(radius)
        .clip_rounded(radius)
        .border(1., ui.foreground.alpha(if ui.dark { 0.13 } else { 0.11 }))
        .box_shadow(rune::Shadow {
            y: 16.,
            blur: 55.,
            color: c(0x050615).alpha(if ui.dark { 0.38 } else { 0.16 }),
            ..Default::default()
        })
}

fn layer(ui: &Ui, state: &AppState, body: El, width: f32, height: f32) -> El {
    let panel = ui.panel;
    let margin = 18.;
    let w = width.min((panel.width - 2. * margin).max(1.));
    let x = ((panel.width - w) * 0.5).max(margin);
    let controls =
        x < panel.chrome.leading + 5. || x + w > panel.width - panel.chrome.trailing - 5.;
    let top = if controls && panel.chrome.leading + panel.chrome.trailing > 0. {
        42.
    } else {
        margin
    };
    let h = height.min((panel.height - margin - top).max(1.));
    let y = ((panel.height - h) * 0.5).max(top);
    let mut card = floating(
        ui,
        col()
            .key("modal-dialog")
            .absolute(x, y)
            .size(w, h)
            .modal(true, |s: &mut AppState| s.back())
            .child(body),
        15.,
    );
    if !ui.reduce_motion {
        card = card
            .transition(
                Transition::scale(0.95)
                    .combined(Transition::offset(0., 8.))
                    .combined(Transition::opacity())
                    .springs(SpringPair::new(
                        Spring::snappy(0.25, 0.06),
                        Spring::smooth(0.16, 0.0),
                    )),
            )
            .transition_opacity_motion(
                rune::Curve::tween(0.14, rune::Easing::EASE_OUT),
                rune::Curve::tween(0.10, rune::Easing::EASE_IN),
            );
    }
    let scrim = el()
        .key("modal-scrim")
        .inert()
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .fill(c(0x050615).alpha(if ui.dark { 0.42 } else { 0.22 }));
    col()
        .key("modal-overlay")
        .absolute(0., panel.chrome.top)
        .size(panel.width, panel.height)
        .child(present(state, scrim, 0., 0.))
        .child(card)
}

fn dialog(ui: &Ui, state: &AppState, body: El, width: f32, height: f32) -> El {
    layer(ui, state, body, width, height)
}

/// A paint-only preview. It must not move a cell, take focus or handle input.
fn return_highlight(ui: &Ui, id: usize, radius: f32) -> El {
    el().key(format!("return-highlight-{id}"))
        .inert()
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .radius(radius)
        .fill(ui.accent.alpha(0.07))
        .border(2., ui.accent)
        .motion(Spring::NONE)
        .transition(Transition::none())
}

fn card_border_color(ui: &Ui) -> rune::Color {
    ui.foreground.alpha(if ui.dark { 0.065 } else { 0.085 })
}

/// Keep the frame and the pointer targets stationary. Only incoming content
/// travels, and never from zero opacity. Removing the previous text immediately
/// also keeps rapid reversals from stacking multiple legible pages.
fn reveal_content(ui: &Ui, node: El, dx: f32, dy: f32) -> El {
    if ui.reduce_motion {
        return node.mount_whole().transition(Transition::none());
    }
    let mut enter = Transition::offset(dx, dy);
    enter.insertion.opacity = 0.62;
    node.transition(
        Transition::asymmetric(enter, Transition::none())
            .springs(SpringPair::new(Spring::smooth(0.17, 0.), Spring::NONE)),
    )
}

fn tab_content_transition(ui: &Ui, dir: i8, node: El) -> El {
    if dir == 0 {
        reveal_content(ui, node, 0., 5.)
    } else {
        reveal_content(ui, node, f32::from(dir) * 8., 0.)
    }
}

/// Rune defaults to a fade on the outermost inserted element. An opaque fill
/// on a fading group still reveals live terminal text under the incoming page.
fn full_overlay(ui: &Ui, body: El) -> El {
    let panel = ui.panel;
    let surface = col()
        .key("dialog")
        .absolute(0., 0.)
        .size(panel.width, panel.height)
        .fill(ui.bg)
        .modal(true, |s: &mut AppState| s.back())
        .transition(Transition::none())
        .child(body.transition(Transition::none()));
    col()
        .key("overlay")
        .absolute(0., panel.chrome.top)
        .size(panel.width, panel.height)
        .fill(ui.bg)
        .transition(Transition::none())
        .child(surface)
}

/// Full-window nested modal surface rendered strictly above Control Mode so
/// multi-row forms (SSH Import, Quick Add Server) never collide with the base
/// `"overlay"` / `"dialog"` keys or expose the underlying terminal.
fn full_modal_overlay(ui: &Ui, _state: &AppState, body: El) -> El {
    let panel = ui.panel;
    let mut surface = col()
        .key("modal-dialog")
        .absolute(0., 0.)
        .size(panel.width, panel.height)
        .fill(ui.bg)
        .modal(true, |s: &mut AppState| s.back())
        .child(body);
    if !ui.reduce_motion {
        surface = surface
            .transition(
                Transition::scale(0.97)
                    .combined(Transition::offset(0., 10.))
                    .combined(Transition::opacity())
                    .springs(SpringPair::new(
                        Spring::snappy(0.25, 0.05),
                        Spring::smooth(0.16, 0.0),
                    )),
            )
            .transition_opacity_motion(
                rune::Curve::tween(0.14, rune::Easing::EASE_OUT),
                rune::Curve::tween(0.10, rune::Easing::EASE_IN),
            );
    }
    col()
        .key("modal-overlay")
        .absolute(0., panel.chrome.top)
        .size(panel.width, panel.height)
        .child(surface)
}
fn ui_kit(ui: &Ui) -> rune_kit_core::Kit {
    let mut kit = rune_kit_core::Kit::neutral(ui.dark);
    kit.c.bg_accent = ui.accent;
    kit.c.border_focus = ui.accent;
    kit.c.bg_base = ui.panel_bg;
    kit.c.bg_deep = ui.field_bg;
    kit.c.bg_button_neutral = ui.raised;
    kit.c.layer_01 = ui.panel_bg;
    kit.c.layer_02 = ui.field_bg;
    kit.c.layer_03 = ui.raised;
    kit.c.text_base = ui.foreground;
    kit.c.text_muted = ui.muted;
    kit.c.text_faint = ui.muted;
    kit.c.border_base = ui.foreground.alpha(0.11);
    kit.c.border_strong = ui.foreground.alpha(0.18);
    kit
}

// Transient messages never participate in layout, hit testing or focus.
fn resize_hint(ui: &Ui, state: &AppState) -> Option<El> {
    let (id, _) = state.resize_hint?;
    if state.notice.is_some() || state.focused_id() != Some(id) || !state.terminal_active() {
        return None;
    }
    let (rows, cols) = state.session(id)?.size();
    Some(
        row()
            .key("terminal-resize-hint")
            .inert()
            .absolute(
                (ui.panel.width - 116.).max(0.),
                (ui.panel.height + ui.panel.chrome.top - 54.).max(0.),
            )
            .size(98., 26.)
            .center()
            .radius(7.)
            .fill(ui.raised)
            .border(1., ui.border)
            .child(
                text(format!("{cols} × {rows}"))
                    .font(label_font(12., 550.).mono())
                    .color(ui.muted),
            ),
    )
}

fn notice(ui: &Ui, state: &AppState) -> Option<El> {
    let dragging_without_zone = state.active_split_drop_target().is_none()
        && state
            .tab_drag
            .as_ref()
            .is_some_and(|d| !d.reordered && d.split_pull() > TAB_DROP_DISTANCE);
    let viewing_logs_tab = matches!(
        &state.panel,
        Panel::Settings(form) if form.tab == crate::manage::SettingsTab::Logs
    );
    let active_error = (!dragging_without_zone && !viewing_logs_tab)
        .then(|| state.active_errors.first())
        .flatten();
    let pill_info: Option<(&str, &rune::Icon, rune::Color)> = if dragging_without_zone {
        Some((tr!(ui, "split.drop"), &SPLIT, ui.accent))
    } else if let Some(toast) = state.notice.as_ref().filter(|t| !t.warning) {
        use crate::app::ToastCue;
        let (icon, tone) = match toast.cue {
            ToastCue::Message => (&INFO, ui.accent),
            ToastCue::Confirmed => (&CHECK_CIRCLE, ui.online),
            #[cfg(unix)]
            ToastCue::Sending => (&UPLOAD, ui.accent),
        };
        Some((toast.message.as_str(), icon, tone))
    } else {
        None
    };

    if active_error.is_none() && pill_info.is_none() {
        return None;
    }

    let vertical_tabs = state.tab_bar_layout() == crate::config::TabBarLayout::Vertical;
    let vertical_work_stage =
        vertical_tabs && matches!(state.panel, Panel::None) && state.machine_home.is_none();
    let (anchor_x, anchor_w) = if vertical_work_stage {
        let (min_w, max_w) = AppState::vertical_tab_bounds(ui.panel.width, ui.panel.chrome.leading);
        let rail_w = state.config.vertical_tab_width.clamp(min_w, max_w);
        let stage_x = CARD_PAD_X + rail_w + DOCK_GAP;
        let stage_w = (ui.panel.width - stage_x - CARD_PAD_X).max(1.);
        (stage_x + 12., (stage_w - 24.).max(1.))
    } else {
        (18., (ui.panel.width - 36.).max(1.))
    };
    let max_card_w = anchor_w.clamp(1., 448.);
    let top_anchor_y = ui.panel.chrome.top
        + if vertical_work_stage {
            CARD_PAD_TOP + 12.
        } else {
            TITLEBAR_HEIGHT + 8.
        };
    let safe_bottom = ui.panel.height + ui.panel.chrome.top - 16.;
    let available_h = (safe_bottom - top_anchor_y).max(48.);

    let status_pill = pill_info.map(|(value, icon, ink)| {
        let mut pill = row()
            .key(format!("notice-pill-{}", state.notice_seq))
            .max_w(max_card_w)
            .min_h(36.)
            .pl(9.)
            .pr(13.)
            .py(6.)
            .center_y()
            .gap(8.)
            .radius(10.)
            .fill(if ui.reduce_motion {
                ui.raised
            } else {
                ui.raised.alpha(if ui.dark { 0.94 } else { 0.96 })
            })
            .box_shadow(rune::Shadow {
                y: 8.,
                blur: 24.,
                color: c(0x050615).alpha(if ui.dark { 0.44 } else { 0.16 }),
                ..Default::default()
            })
            .inert()
            .child(
                row()
                    .size(20., 20.)
                    .shrink_by(0.)
                    .center()
                    .radius(6.)
                    .fill(ink.alpha(if ui.dark { 0.16 } else { 0.13 }))
                    .child(symbol(icon, 13.5, ink)),
            )
            .child(
                text(value.trim().to_owned())
                    .font(label_font(12.5, 580.))
                    .color(ui.foreground)
                    .min_w(0.)
                    .shrink()
                    .wrap_anywhere(),
            );
        if !ui.reduce_motion {
            pill = pill.backdrop_blur(rune::BackdropBlur::new(14.0).saturate(1.25));
        }
        present(state, pill, 0., -5.)
    });

    let extra_errors = state.active_errors.len().saturating_sub(1);
    let pill_reserve = if status_pill.is_some() { 44. } else { 0. };
    let footer_reserve = if extra_errors > 0 { 32. } else { 0. };
    let max_body_h = (available_h - pill_reserve - footer_reserve - 70.).clamp(28., 180.);

    let alert_card = active_error.map(|err| {
        (
            err.message.clone(),
            present(
                state,
                error_strip::banner(ui, state, err, extra_errors, max_card_w, max_body_h),
                0.,
                -4.,
            ),
        )
    });

    let root = match (alert_card, status_pill) {
        (Some((label, card)), Some(pill)) => col()
            .key("notice")
            .role("alert")
            .label(label)
            .modal_exempt(true)
            .gap(8.)
            .child(card)
            .child(
                row()
                    .w(max_card_w)
                    .inert()
                    .child(el().grow(1.).inert())
                    .child(pill)
                    .child(el().grow(1.).inert()),
            ),
        (Some((label, card)), None) => col()
            .key("notice")
            .role("alert")
            .label(label)
            .modal_exempt(true)
            .child(card),
        (None, Some(pill)) => {
            let label = pill_info.map(|(v, _, _)| v.to_owned()).unwrap_or_default();
            row()
                .key("notice")
                .role("status")
                .label(label)
                .inert()
                .child(pill)
        }
        (None, None) => return None,
    };

    let anchor_rect = [anchor_x, top_anchor_y, anchor_w, 0.];
    let anchored = root
        .anchored_rect_fit(anchor_rect, rune::Side::Bottom, rune::Align::Center, 0.)
        .anchored_flip(false)
        .anchored_margin(16.);
    Some(anchored)
}

pub fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let (width, height) = cx.window_size();
    let mut chrome = cx.chrome_insets();
    if chrome.leading == 0. && chrome.trailing == 0. {
        chrome.leading = cx.titlebar_inset()
    }
    let panel_layout = PanelLayout {
        chrome,
        width,
        height: height - chrome.top,
        short: height - chrome.top < 520.,
    };
    state.system_reduced_motion.set(cx.system_reduced_motion());
    let theme = Ui::new(state, cx.system_dark(), panel_layout);
    cx.reduced_motion(theme.reduce_motion);
    cx.help_look(rune::HelpLook::system(theme.dark).on_focus(true));
    let ui = &theme;
    let bar_width = width;
    let mut panel_overlays = Vec::new();
    let confirm_prompt = confirm::view(ui, state);
    let modal_layer = forms::control_modal(ui, state);
    let base_panel = panel(ui, state, &mut panel_overlays);
    let has_confirm = confirm_prompt.is_some();
    let has_modal = modal_layer.is_some();
    let base_panel = base_panel.map(|el| {
        if has_modal || has_confirm {
            el.inert()
        } else {
            el
        }
    });
    let modal_layer = modal_layer.map(|el| if has_confirm { el.inert() } else { el });
    let mut overlays = Vec::new();
    let vertical_tabs = state.tab_bar_layout() == crate::config::TabBarLayout::Vertical;
    let workspace = if vertical_tabs {
        let top_pad = if chrome.trailing > 0.0 {
            TITLEBAR_HEIGHT
        } else {
            CARD_PAD_TOP
        };
        let (min_w, max_w) = AppState::vertical_tab_bounds(bar_width, chrome.leading);
        let rail_w = state.config.vertical_tab_width.clamp(min_w, max_w);
        let inner_w = (bar_width - CARD_PAD_X * 2. - rail_w - DOCK_GAP).max(0.);
        let inner_h = (ui.panel.height - top_pad - CARD_PAD_BOTTOM).max(0.);
        let panes = panes::workspace(ui, state, inner_w, inner_h);
        let viewing_board = state.viewing_board();
        let main_content = col()
            .key("main")
            .grow(1.)
            .min_h(0.)
            .min_w(0.)
            .w_full()
            .motion(Spring::NONE)
            .child(panes)
            .children(
                (!viewing_board)
                    .then(|| link_preview(ui, state, inner_h))
                    .flatten(),
            )
            .children(
                (!viewing_board)
                    .then(|| search_bar(ui, state, inner_w))
                    .flatten(),
            );
        let main_content = if ui.reduce_motion {
            main_content
        } else {
            main_content
                .opacity(if state.in_control_mode() { 0.68 } else { 1. })
                .opacity_motion(rune::Curve::tween(0.12, rune::Easing::EASE_OUT))
        };
        let main = col()
            .key("work-stage")
            .grow(1.)
            .min_h(0.)
            .min_w(0.)
            .h_full()
            .motion(Spring::NONE)
            .child(main_content);
        let ws = row()
            .key("workspace")
            .min_w(0.)
            .grow(1.)
            .h_full()
            .px(CARD_PAD_X)
            .pt(top_pad)
            .pb(CARD_PAD_BOTTOM)
            .fill(ui.bg)
            .preserve_focus_on_press(true)
            .motion(Spring::NONE)
            .child(tabs::vertical_tab_rail(ui, state, rail_w))
            .child(tabs::vertical_tab_divider(ui, state))
            .child(main);
        if chrome.trailing > 0.0 {
            ws.window_drag()
        } else {
            ws.window_drag_only()
        }
    } else {
        let inner_w = (bar_width - CARD_PAD_X * 2.).max(0.);
        let inner_h = (ui.panel.height - TITLEBAR_HEIGHT - CARD_PAD_TOP - CARD_PAD_BOTTOM).max(0.);
        let panes = panes::workspace(ui, state, inner_w, inner_h);
        let viewing_board = state.viewing_board();
        let main_content = col()
            .key("main")
            .grow(1.)
            .min_h(0.)
            .min_w(0.)
            .w_full()
            .motion(Spring::NONE)
            .child(panes)
            .children(
                (!viewing_board)
                    .then(|| link_preview(ui, state, inner_h))
                    .flatten(),
            )
            .children(
                (!viewing_board)
                    .then(|| search_bar(ui, state, inner_w))
                    .flatten(),
            );
        // Returning restores contrast in place. Never translate, resize or snapshot a live VT.
        let main_content = if ui.reduce_motion {
            main_content
        } else {
            main_content
                .opacity(if state.in_control_mode() { 0.68 } else { 1. })
                .opacity_motion(rune::Curve::tween(0.12, rune::Easing::EASE_OUT))
        };
        let main = col()
            .key("work-stage")
            .grow(1.)
            .min_h(0.)
            .min_w(0.)
            .w_full()
            .px(CARD_PAD_X)
            .pt(CARD_PAD_TOP)
            .pb(CARD_PAD_BOTTOM)
            .fill(ui.bg)
            .motion(Spring::NONE)
            .child(main_content);
        col()
            .key("workspace")
            .min_w(0.)
            .grow(1.)
            .h_full()
            .motion(Spring::NONE)
            .child(tab_bar(ui, state))
            .child(main)
    };
    let layout = row()
        .key("layout")
        .w_full()
        .min_h(0.)
        .flex_basis(0.)
        .grow(1.);
    let active_overlays = if has_confirm || has_modal {
        overlays
    } else {
        overlays.extend(panel_overlays);
        overlays
    };
    let app_root = col()
        .key("app")
        .on_paste_content(|s: &mut AppState, content, _| {
            if s.terminal_active()
                && let Some(id) = s.focused_id()
            {
                s.paste_clipboard(id, content)
            }
        })
        .w_full()
        .h_full()
        .pt(chrome.top)
        .fill(ui.bg)
        .on_layout(|s: &mut AppState, r| s.window_layout(r[2], r[3]))
        .motion(if ui.reduce_motion {
            Spring::NONE
        } else {
            Spring::snappy(0.26, 0.)
        })
        .child(layout.child(workspace))
        .children(base_panel)
        .children(modal_layer)
        .children(active_overlays)
        .children(confirm_prompt)
        .children(resize_hint(ui, state))
        .children(notice(ui, state));
    if ui.reduce_motion {
        app_root
    } else {
        app_root.hover_motion_within(
            rune::Curve::tween(0.08, rune::Easing::EASE_OUT),
            rune::Curve::tween(0.14, rune::Easing::EASE_OUT),
        )
    }
}
fn relative_age(ui: &Ui, at: std::time::Instant) -> String {
    let seconds = at.elapsed().as_secs();
    match seconds {
        0..=59 => tr!(ui, "time.now").to_owned(),
        60..=3599 => tr!(ui, "time.minutes", count = seconds / 60),
        3600..=86399 if seconds / 3600 == 1 => tr!(ui, "time.hours.one", count = 1),
        3600..=86399 => tr!(ui, "time.hours.other", count = seconds / 3600),
        _ if seconds / 86400 == 1 => tr!(ui, "time.days.one", count = 1),
        _ => tr!(ui, "time.days.other", count = seconds / 86400),
    }
}

fn panel_heading(ui: &Ui, title: &str, icon: &'static rune::Icon) -> El {
    row()
        .key("panel-heading")
        .w_full()
        .h(32.)
        .gap(10.)
        .window_drag()
        .preserve_focus_on_press(true)
        .center_y()
        .child(symbol(icon, 19., ui.accent))
        .child(
            text(title.to_owned())
                .font(label_font(17., 700.))
                .color(ui.foreground),
        )
        .child(el().grow(1.))
        .child(close_button(ui, "close-panel", |s, _| s.back()))
}
