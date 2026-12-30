//! Desktop workspace. Dialogs and drawers are independent layers, so opening one never
//! changes terminal geometry or interrupts a program.

mod commands;
mod confirm;
mod forms;
mod graph_canvas;
mod home;
mod icons;
#[cfg(unix)]
mod inbox;
mod panes;
mod scratchpad;
mod switcher;
mod tabs;
mod theme;
mod tools;
mod tools_network;

use forms::panel;
use icons::*;
use panes::search_bar;
use tabs::{link_preview, tab_bar};
use theme::Ui;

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

const TITLEBAR_HEIGHT: f32 = 44.0;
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
const TAB_DROP_DISTANCE: f32 = 36.0;

fn c(value: u32) -> rune::Color {
    rune::Color::srgb(value)
}

/// Cells in the hidden text that measures the monospace advance.
const PROBE_CELLS: usize = 20;

fn terminal_font(state: &AppState) -> TextStyle {
    grid_font(state.font_size())
}

fn grid_font(size: f32) -> TextStyle {
    TextStyle::new(size, 400.0)
        .mono()
        .features("'kern' 0, 'calt' 0, 'liga' 0, 'clig' 0")
        .lh(AppState::line_height_for(size))
}

/// Unified UI typography scale across all desktop pages:
/// - Page hero / heading: 19–20 pt
/// - Top bar title: 15 pt
/// - Card / section heading: 14–16 pt
/// - Primary body, labels, tabs, sidebar, inputs: 13 pt (`field_font()`)
/// - Secondary captions, paths, metadata, hints: 12 pt (legibility floor)
fn label_font(size: f32, weight: f32) -> TextStyle {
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
    let label = label.into();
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
                if service == Service::Other || d.as_millis() >= 250 {
                    ui.warning
                } else {
                    ui.muted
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

fn card_border_color(ui: &Ui) -> rune::Color {
    ui.foreground.alpha(if ui.dark { 0.065 } else { 0.085 })
}

fn tab_content_transition(ui: &Ui, dir: i8, node: El) -> El {
    if ui.reduce_motion || dir == 0 {
        node
    } else {
        let dx = (dir as f32) * 18.;
        node.transition(Transition::offset(dx, 0.).springs(SpringPair::new(
            Spring::snappy(0.24, 0.05),
            Spring::smooth(0.14, 0.0),
        )))
    }
}

/// Full-window opaque overlay matching the entire application window stage (`ui.bg`).
/// The backdrop stays immediately opaque (zero terminal bleed-through) while the inner
/// Control Mode surface springs cleanly into place with Rune's scale + offset + opacity curve.
fn full_overlay(ui: &Ui, _state: &AppState, body: El) -> El {
    let panel = ui.panel;
    let mut inner = col()
        .key("control-surface-motion")
        .w_full()
        .h_full()
        .child(body);
    if !ui.reduce_motion {
        inner = inner
            .transition(
                Transition::scale(0.975)
                    .combined(Transition::offset(0., 8.))
                    .combined(Transition::opacity())
                    .springs(SpringPair::new(
                        Spring::snappy(0.24, 0.05),
                        Spring::smooth(0.15, 0.0),
                    )),
            )
            .transition_opacity_motion(
                rune::Curve::tween(0.14, rune::Easing::EASE_OUT),
                rune::Curve::tween(0.10, rune::Easing::EASE_IN),
            );
    }
    let surface = col()
        .key("dialog")
        .absolute(0., 0.)
        .size(panel.width, panel.height)
        .fill(ui.bg)
        .modal(true, |s: &mut AppState| s.back())
        .child(inner);
    col()
        .key("overlay")
        .absolute(0., panel.chrome.top)
        .size(panel.width, panel.height)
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

fn notice(ui: &Ui, state: &AppState, modal: bool) -> Option<El> {
    let dragging = state
        .tab_drag
        .as_ref()
        .is_some_and(|d| !d.reordered && d.dy > TAB_DROP_DISTANCE);
    let (value, icon, ink) = if dragging {
        (tr!(ui, "split.drop"), &SPLIT, ui.accent)
    } else {
        let toast = state.notice.as_ref()?;
        if toast.warning {
            (toast.message.as_str(), &ALERT, ui.warning)
        } else {
            (toast.message.as_str(), &CHECK, ui.accent)
        }
    };
    let label = value.lines().next().unwrap_or_default();
    let width = label
        .chars()
        .take(64)
        .map(|c| if c.is_ascii() { 7. } else { 12.5 })
        .sum::<f32>();
    let w = (width + 40.)
        .clamp(88., 348.)
        .min((ui.panel.width - 32.).max(1.));
    let bottom = ui.panel.height + ui.panel.chrome.top - if modal { 104. } else { 74. };
    let body = row()
        .key("notice")
        .role("status")
        .label(value.to_owned())
        .inert()
        .absolute(ui.panel.width - w - 18., bottom)
        .size(w, 30.)
        .px(10.)
        .center_y()
        .gap(6.)
        .radius(9.)
        .fill(ui.raised)
        .border(1., ui.foreground.alpha(0.1))
        .box_shadow(rune::Shadow {
            y: 3.,
            blur: 12.,
            color: c(0x050615).alpha(0.18),
            ..Default::default()
        })
        .child(symbol(icon, 14., ink))
        .child(
            text(label.to_owned())
                .font(label_font(12., 550.))
                .color(ui.foreground)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );
    Some(present(state, body, 0., 4.))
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
    let mut theme = Ui::new(state, cx.system_dark(), panel_layout);
    let system_reduced_motion = cx.system_reduced_motion();
    state.system_reduced_motion.set(system_reduced_motion);
    theme.reduce_motion |= system_reduced_motion;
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
    let toast_over_panel = base_panel.is_some() || has_modal || has_confirm;
    let base_panel = base_panel.map(|el| {
        if has_modal || has_confirm {
            el.inert()
        } else {
            el
        }
    });
    let modal_layer = modal_layer.map(|el| if has_confirm { el.inert() } else { el });
    let mut overlays = Vec::new();
    let inner_w = (bar_width - CARD_PAD_X * 2.).max(0.);
    let inner_h = (ui.panel.height - TITLEBAR_HEIGHT - CARD_PAD_TOP - CARD_PAD_BOTTOM).max(0.);
    let tab_scratchpad = scratchpad::view(ui, state, inner_w, &mut overlays);
    let dock_visible = state.scratchpad_dock_visible();
    let dock_split = if dock_visible && let Some(focused_id) = state.focused_id() {
        let ratio = state.scratchpad.dock_ratio(focused_id);
        let available = (inner_w - DOCK_GAP).max(0.);
        let dock_width = (available * ratio).clamp(280., (available - 260.).max(280.));
        let terminal_width = (available - dock_width).max(0.);
        Some((focused_id, dock_width, terminal_width))
    } else {
        None
    };
    let main_width = dock_split.map_or(inner_w, |(_, _, terminal_width)| terminal_width);
    let main_height = inner_h;
    let panes = panes::workspace(ui, state, main_width, main_height);
    let panes = if tab_scratchpad.is_some() {
        panes.inert()
    } else {
        panes
    };
    let main_content = if let Some((focused_id, dock_width, terminal_width)) = dock_split {
        let docked_pad = scratchpad::docked_view(ui, state, dock_width, &mut overlays);
        let left_terminal = col()
            .key("main")
            .flex_basis(0.)
            .grow(1.)
            .min_w(260.)
            .min_h(0.)
            .h_full()
            .motion(Spring::NONE)
            .child(panes)
            .children(link_preview(ui, state))
            .children(search_bar(ui, state, terminal_width));
        let divider = el()
            .key("scratchpad-dock-divider")
            .w(DOCK_GAP)
            .h_full()
            .shrink_by(0.)
            .motion(Spring::NONE)
            .center()
            .radius(4.)
            .hover(ui.accent.alpha(0.14))
            .press(ui.accent.alpha(0.22))
            .cursor(rune::Cursor::ResizeColumn)
            .preserve_focus_on_press(true)
            .help(tr!(ui, "scratchpad.dockResize"))
            .on_drag(move |s: &mut AppState, drag: &mut Drag, _: &mut Tx| {
                let current = s.scratchpad.dock_ratio(focused_id);
                if let Some(next) = s.scratchpad.dock.resize_divider(focused_id, current, drag) {
                    s.scratchpad.set_dock_ratio(focused_id, next);
                }
            })
            .child(el().w(2.).h(32.).radius(1.).fill(ui.foreground.alpha(0.14)));
        let right_dock = col()
            .w(dock_width)
            .shrink_by(0.)
            .min_h(0.)
            .h_full()
            .motion(Spring::NONE)
            .children(docked_pad);
        row()
            .key("workspace-dock-split")
            .grow(1.)
            .min_h(0.)
            .min_w(0.)
            .w_full()
            .motion(Spring::NONE)
            .on_layout(|s: &mut AppState, r| s.scratchpad.dock.container_width = r[2])
            .child(left_terminal)
            .child(divider)
            .child(right_dock)
    } else {
        col()
            .key("main")
            .grow(1.)
            .min_h(0.)
            .min_w(0.)
            .w_full()
            .motion(Spring::NONE)
            .child(panes)
            .children(link_preview(ui, state))
            .children(search_bar(ui, state, inner_w))
            .children(tab_scratchpad)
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
    let workspace = col()
        .key("workspace")
        .min_w(0.)
        .grow(1.)
        .h_full()
        .motion(Spring::NONE)
        .child(tab_bar(ui, state, chrome, bar_width))
        .child(main);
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
            if (s.scratchpad_open() || s.scratchpad_dock_captures_input())
                && let Some(id) = s.focused_id()
            {
                let _ = s.paste_into_scratchpad(id, content);
            } else if s.terminal_active()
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
        .children(notice(ui, state, toast_over_panel));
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
        .child(glyph_button(
            ui,
            "close-panel",
            tr!(ui, "form.close"),
            &CLOSE,
            |s, _| s.back(),
        ))
}
