//! Non-focus-stealing floating notification HUD built on Rune's native overlay surface.
//!
//! Displays up to 3 stacked compact notification cards in the top-right corner of the
//! primary display (`OverlayInput::Regions` + `KeyPolicy::None`), styled with Retty's
//! exact theme palette and Lucide semantic icons so empty overlay space passes clicks
//! straight through and alerts blend natively into the desktop experience.

use std::time::Duration;

use rune::{
    Align, AppHandle, Color, Cx, El, KeyPolicy, OverlayHandle, OverlayInput, OverlayLevel,
    OverlayOptions, OverlaySpec, ScreenEdge, Shadow, TextStyle, col, el, row, text,
};

use crate::app::AppState;
use crate::appearance::{Accent, Appearance, Theme};
use crate::core::notify::{AlertItem, AlertKind};
use crate::ui::icons::{ALERT, BELL, CHECK_CIRCLE, CIRCLE_HELP, CLOSE, symbol};

const HUD_WIDTH: f32 = 360.0;
const HUD_HEIGHT: f32 = 420.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HudCard {
    pub id: u64,
    pub kind: AlertKind,
    pub status_label: String,
    pub title: String,
    pub subtitle: String,
    pub preview: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct HudPalette {
    pub dark: bool,
    pub panel_bg: Color,
    pub raised: Color,
    pub border: Color,
    pub fg: Color,
    pub body: Color,
    pub muted: Color,
    pub accent: Color,
    pub online: Color,
    pub warning: Color,
    pub danger: Color,
}

impl Default for HudPalette {
    fn default() -> Self {
        Self::from_theme(Theme::Dark, Accent::default(), true)
    }
}

impl HudPalette {
    pub fn from_appearance(appearance: &Appearance, dark: bool) -> Self {
        Self::from_theme(appearance.theme, appearance.accent, dark)
    }

    pub fn from_theme(theme: Theme, accent: Accent, dark: bool) -> Self {
        let forest = theme == Theme::Forest;
        let pick = |night: u32, day: u32, pine: u32| {
            c(if forest {
                pine
            } else if dark {
                night
            } else {
                day
            })
        };
        Self {
            dark,
            panel_bg: pick(0x1e212a, 0xfafafc, 0x232b26),
            raised: pick(0x262a35, 0xffffff, 0x2c3630),
            border: pick(0x323746, 0xd8dce6, 0x38453d),
            fg: pick(0xe6e9f2, 0x161923, 0xe7efe9),
            body: pick(0xbec4d4, 0x3d4458, 0xc3cdc4),
            muted: pick(0x8d95ab, 0x5f667d, 0x92a398),
            accent: c(accent.color(dark)),
            online: pick(0x5cb88a, 0x149464, 0x67b88d),
            warning: pick(0xe2b063, 0x985611, 0xdfb66c),
            danger: pick(0xe8777e, 0xb4293e, 0xe68484),
        }
    }
}

#[derive(Default)]
pub struct HudState {
    pub cards: Vec<HudCard>,
    pub overflow_label: Option<String>,
    pub palette: HudPalette,
    pub app: Option<AppHandle<AppState>>,
}

/// Manages the optional floating notification overlay handle inside `AppState`.
#[derive(Default)]
pub struct NotificationHud {
    pub handle: Option<OverlayHandle<HudState>>,
    shown: bool,
    preview_seq: u64,
}

impl NotificationHud {
    pub fn sync(
        &mut self,
        alerts: &[AlertItem],
        extra_unread: usize,
        appearance: &Appearance,
        dark: bool,
        messages: &rune_i18n::I18n,
    ) {
        let Some(handle) = self.handle.as_ref() else {
            return;
        };
        if alerts.is_empty() {
            if self.shown {
                self.shown = false;
                handle.fade_out(Duration::from_millis(150));
                handle.update(|state, _| {
                    state.cards.clear();
                    state.overflow_label = None;
                });
            }
            return;
        }
        let palette = HudPalette::from_appearance(appearance, dark);
        let cards: Vec<HudCard> = alerts
            .iter()
            .map(|item| {
                let status_label = match item.kind {
                    AlertKind::Blocked => tr!(@get messages, "notify.blocked").to_owned(),
                    AlertKind::Done => tr!(@get messages, "notify.done").to_owned(),
                    AlertKind::Error => tr!(@get messages, "notify.error").to_owned(),
                    AlertKind::Bell => tr!(@get messages, "notify.bell").to_owned(),
                };
                let title = item.machine_name.clone();
                let subtitle = item
                    .tab_title
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                HudCard {
                    id: item.id,
                    kind: item.kind,
                    status_label,
                    title,
                    subtitle,
                    preview: false,
                }
            })
            .collect();
        let overflow_label =
            (extra_unread > 0).then(|| tr!(@get messages, "notify.hudMore", count = extra_unread));
        handle.update(move |state, _| {
            state.cards = cards;
            state.overflow_label = overflow_label;
            state.palette = palette;
        });
        if !self.shown {
            self.shown = true;
            handle.fade_in(Duration::from_millis(150));
        }
    }

    /// Shows a transient preview card in the floating HUD so the user can inspect the
    /// live top-right notification look directly from Settings.
    pub fn show_preview(
        &mut self,
        kind: AlertKind,
        title: String,
        subtitle: String,
        appearance: &Appearance,
        dark: bool,
        messages: &rune_i18n::I18n,
    ) {
        let Some(handle) = self.handle.as_ref() else {
            return;
        };
        self.preview_seq = self.preview_seq.wrapping_add(1);
        let id = 0x7FFF_0000_0000_0000 + self.preview_seq;
        let status_label = match kind {
            AlertKind::Blocked => tr!(@get messages, "notify.blocked").to_owned(),
            AlertKind::Done => tr!(@get messages, "notify.done").to_owned(),
            AlertKind::Error => tr!(@get messages, "notify.error").to_owned(),
            AlertKind::Bell => tr!(@get messages, "notify.bell").to_owned(),
        };
        let palette = HudPalette::from_appearance(appearance, dark);
        let card = HudCard {
            id,
            kind,
            status_label,
            title,
            subtitle,
            preview: true,
        };
        handle.update(move |state, _| {
            state.palette = palette;
            state.cards.retain(|c| !c.preview);
            state.cards.insert(0, card);
            state.cards.truncate(3);
        });
        if !self.shown {
            self.shown = true;
            handle.fade_in(Duration::from_millis(150));
        }
    }
}

pub fn overlay_spec() -> OverlaySpec<HudState> {
    OverlaySpec::new("retty-notify", (HUD_WIDTH, HUD_HEIGHT), view)
        .edge(ScreenEdge::Top)
        .align(Align::End)
        .margin(12.0)
        .inset(4.0)
        .interactive(true)
        .suspend_during_file_dialog(true)
        .options(OverlayOptions {
            level: OverlayLevel::AboveStatus,
            keys: KeyPolicy::None,
            input: OverlayInput::Regions,
            ..Default::default()
        })
}

fn c(hex: u32) -> Color {
    Color::srgb(hex)
}

fn hud_font(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).lh((size * 1.38).round())
}

fn view(state: &HudState, _cx: &mut Cx<HudState>) -> El {
    // Generous horizontal & bottom padding ensures drop shadows never clip against
    // the overlay edge while `OverlayInput::Regions` keeps empty areas click-through.
    let mut stack = col().w_full().px(14.0).pt(6.0).pb(26.0).gap(8.0);
    for card in &state.cards {
        stack = stack.child(card_el(state, card));
    }
    if let Some(label) = &state.overflow_label {
        stack = stack.child(overflow_pill(state, label));
    }
    stack
}

fn overflow_pill(state: &HudState, label: &str) -> El {
    let p = state.palette;
    let bg = p.panel_bg.alpha(if p.dark { 0.96 } else { 0.98 });
    let hover = p.raised.alpha(if p.dark { 0.98 } else { 1.0 });
    row()
        .key("hud-overflow-pill")
        .hit()
        .w_full()
        .h(34.0)
        .px(12.0)
        .gap(7.0)
        .center()
        .radius(10.0)
        .cursor(rune::Cursor::Pointer)
        .fill(bg)
        .hover(hover)
        .border(1.0, p.border)
        .box_shadow(Shadow {
            y: 6.0,
            blur: 18.0,
            color: c(0x050615).alpha(if p.dark { 0.34 } else { 0.14 }),
            ..Default::default()
        })
        .on_press(|s: &mut HudState| {
            if let Some(app) = s.app.as_ref() {
                app.open();
                app.update(|state, _| state.open_attention_in_overview());
            }
        })
        .child(symbol(&BELL, 13.5, p.accent).shrink_by(0.))
        .child(
            text(label.to_owned())
                .font(hud_font(12.0, 580.0))
                .color(p.body)
                .nowrap()
                .truncate_fade(),
        )
}

fn card_el(state: &HudState, card: &HudCard) -> El {
    let p = state.palette;
    let bg = p.panel_bg.alpha(if p.dark { 0.96 } else { 0.98 });
    let hover = p.raised.alpha(if p.dark { 0.98 } else { 1.0 });
    let close_hover = p.fg.alpha(if p.dark { 0.10 } else { 0.07 });
    let (icon, tone, emphasize_status) = match card.kind {
        AlertKind::Blocked => (&CIRCLE_HELP, p.warning, true),
        AlertKind::Error => (&ALERT, p.danger, true),
        AlertKind::Done => (&CHECK_CIRCLE, p.online, false),
        AlertKind::Bell => (&BELL, p.accent, false),
    };
    let alert_id = card.id;
    let dismiss_id = card.id;
    let is_preview = card.preview;

    let accent_bar = el().w(3.0).h(38.0).shrink_by(0.).radius(1.5).fill(tone);

    let icon_tile = row()
        .size(32.0, 32.0)
        .shrink_by(0.)
        .center()
        .radius(8.5)
        .fill(tone.alpha(if p.dark { 0.14 } else { 0.11 }))
        .border(1.0, tone.alpha(if p.dark { 0.28 } else { 0.24 }))
        .child(symbol(icon, 16.0, tone));

    let mut title_row = row().w_full().center_y().gap(6.0).child(
        text(card.title.clone())
            .font(hud_font(13.0, 640.0))
            .color(p.fg)
            .nowrap()
            .shrink_by(0.),
    );
    if !card.subtitle.is_empty() {
        title_row = title_row
            .child(
                text("·")
                    .font(hud_font(12.0, 500.0))
                    .color(p.muted)
                    .nowrap(),
            )
            .child(
                text(card.subtitle.clone())
                    .font(hud_font(12.5, 500.0))
                    .color(p.body)
                    .min_w(0.)
                    .grow(1.)
                    .nowrap()
                    .truncate_fade(),
            );
    }

    let content = col().grow(1.0).min_w(0.0).gap(3.0).child(title_row).child(
        text(card.status_label.clone())
            .font(hud_font(12.0, if emphasize_status { 560.0 } else { 480.0 }))
            .color(if emphasize_status { tone } else { p.muted })
            .w_full()
            .nowrap()
            .truncate_fade(),
    );

    let close_btn = row()
        .key(format!("hud-dismiss-{dismiss_id}"))
        .hit()
        .size(24.0, 24.0)
        .shrink_by(0.)
        .radius(6.5)
        .center()
        .cursor(rune::Cursor::Pointer)
        .hover(close_hover)
        .on_press(move |s: &mut HudState| {
            s.cards.retain(|c| c.id != dismiss_id);
            if !is_preview && let Some(app) = s.app.as_ref() {
                app.update(move |state, _| state.dismiss_notification(dismiss_id));
            }
        })
        .child(symbol(&CLOSE, 13.0, p.muted));

    row()
        .key(format!("hud-card-{alert_id}"))
        .hit()
        .w_full()
        .pl(10.0)
        .pr(10.0)
        .py(11.0)
        .gap(10.0)
        .center_y()
        .radius(13.0)
        .cursor(rune::Cursor::Pointer)
        .fill(bg)
        .hover(hover)
        .border(1.0, p.border)
        .box_shadow(Shadow {
            y: 8.0,
            blur: 24.0,
            color: c(0x050615).alpha(if p.dark { 0.42 } else { 0.16 }),
            ..Default::default()
        })
        .on_press(move |s: &mut HudState| {
            s.cards.retain(|c| c.id != alert_id);
            if !is_preview && let Some(app) = s.app.as_ref() {
                app.open();
                app.update(move |state, _| state.activate_notification(alert_id));
            }
        })
        .child(accent_bar)
        .child(icon_tile)
        .child(content)
        .child(close_btn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_height_fits_three_cards_overflow_pill_and_shadows_without_clipping() {
        let mut rt = rune::Runtime::new(
            HudState {
                cards: (1..=3)
                    .map(|id| HudCard {
                        id,
                        kind: match id {
                            1 => AlertKind::Blocked,
                            2 => AlertKind::Error,
                            _ => AlertKind::Done,
                        },
                        status_label: "等待审批 / 输入".into(),
                        title: format!("Build 0{id}"),
                        subtitle: "claude · long-session-title".into(),
                        preview: false,
                    })
                    .collect(),
                overflow_label: Some("还有 2 条未读 · 查看全部".into()),
                palette: HudPalette::default(),
                app: None,
            },
            view,
            (HUD_WIDTH, HUD_HEIGHT),
            rune::Env {
                system_dark: true,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        let (third, _) = rt.presented("hud-card-3").expect("3rd card drawn");
        let (pill, _) = rt
            .presented("hud-overflow-pill")
            .expect("overflow pill drawn");
        assert!(
            third[1] + third[3] < HUD_HEIGHT - 20.0,
            "3rd HUD card clipped: rect={third:?} height={HUD_HEIGHT}"
        );
        assert!(
            pill[1] + pill[3] <= HUD_HEIGHT - 16.0,
            "overflow pill clipped or lacks shadow room: rect={pill:?} height={HUD_HEIGHT}"
        );
    }
}
