//! Non-focus-stealing floating notification HUD built on Rune's native overlay surface.
//!
//! Displays up to 3 stacked compact notification cards in the top-right corner of the
//! primary display (`OverlayInput::Regions` + `KeyPolicy::None`), styled with Retty's
//! exact theme palette and Lucide semantic icons so empty overlay space passes clicks
//! straight through and alerts blend natively into the desktop experience.

use std::time::Duration;

use rune::{
    Align, AppHandle, Color, Cx, El, KeyPolicy, OverlayHandle, OverlayInput, OverlayLevel,
    OverlayOptions, OverlaySpec, ScreenEdge, Shadow, col, row, text,
};

use crate::app::AppState;
use crate::config::AppConfig;
use crate::core::notify::{
    AlertKind, AlertTarget, BoardAlertReason, MAX_VISIBLE_ALERTS, NotifyAlert, NotifyAlertKind,
};
use crate::ui::icons::{CLOSE, GRID, symbol};
use crate::ui::{UiTheme, label_font};

const HUD_WIDTH: f32 = 360.;
const HUD_HEIGHT: f32 = 420.;
const PREVIEW_SECONDS: f64 = 4.;
const DEFAULT_TOP_MARGIN: f32 = 12.;
#[cfg(any(target_os = "macos", test))]
const MACOS_FALLBACK_TOP_MARGIN: f32 = 44.;
/// Extra breathing room between the bottom of the macOS menu bar and the HUD
/// surface (`view()` already adds `pt(6.)`, giving a 12 pt visual gap below the bar).
#[cfg(any(target_os = "macos", test))]
const MACOS_MENU_BAR_GAP: f32 = 6.;

#[cfg(any(target_os = "macos", test))]
fn top_margin_for_menu_bar(menu_bar_pt: f32) -> f32 {
    if menu_bar_pt > 0.0 && menu_bar_pt.is_finite() {
        menu_bar_pt + MACOS_MENU_BAR_GAP
    } else {
        DEFAULT_TOP_MARGIN
    }
}

#[cfg(target_os = "macos")]
fn macos_top_margin_from_displays(displays: &[rune::Display]) -> f32 {
    let Some(primary) = displays
        .iter()
        .find(|d| d.primary)
        .or_else(|| displays.first())
    else {
        return MACOS_FALLBACK_TOP_MARGIN;
    };
    let scale = if primary.scale.is_finite() && primary.scale > 0.0 {
        primary.scale
    } else {
        1.0
    };
    let ((_, work_y), _) = primary.work_area();
    let work_top_pt = ((work_y - primary.position.1).max(0) as f64 / scale) as f32;
    let safe_top_pt = primary.safe_area()[0].max(0.0);
    top_margin_for_menu_bar(work_top_pt.max(safe_top_pt))
}

fn initial_top_margin() -> f32 {
    #[cfg(target_os = "macos")]
    {
        MACOS_FALLBACK_TOP_MARGIN
    }
    #[cfg(not(target_os = "macos"))]
    {
        DEFAULT_TOP_MARGIN
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HudCard {
    id: u64,
    kind: NotifyAlertKind,
    board_reason: Option<BoardAlertReason>,
    human_unread: usize,
    unpicked_count: usize,
    terminal: String,
    machine: String,
    page: String,
    preview: bool,
}

impl HudCard {
    fn new(id: u64, kind: AlertKind, machine: &str, page: &str, terminal: &str) -> Self {
        Self::new_unified(
            id,
            NotifyAlertKind::from(kind),
            None,
            0,
            0,
            machine,
            page,
            terminal,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_unified(
        id: u64,
        kind: NotifyAlertKind,
        board_reason: Option<BoardAlertReason>,
        human_unread: usize,
        unpicked_count: usize,
        machine: &str,
        page: &str,
        terminal: &str,
    ) -> Self {
        // No terminal output in the HUD. Even a user-supplied multi-line name
        // must not add a third line or move the dismiss target.
        fn line(label: &str) -> String {
            label.lines().next().unwrap_or_default().trim().to_owned()
        }
        let machine = line(machine);
        let mut page = line(page);
        if page == machine {
            page.clear();
        }
        Self {
            id,
            kind,
            board_reason,
            human_unread,
            unpicked_count,
            terminal: line(terminal),
            machine,
            page,
            preview: false,
        }
    }
}

pub struct HudState {
    cards: Vec<HudCard>,
    extra_unread: usize,
    theme: UiTheme,
    // X11 can fall back to an opaque surface. Paint its entire footprint.
    solid_stack: bool,
    app: Option<AppHandle<AppState>>,
}

impl HudState {
    pub fn for_app(app: AppHandle<AppState>) -> Self {
        Self {
            app: Some(app),
            solid_stack: cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_none(),
            ..Default::default()
        }
    }
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            cards: Vec::new(),
            extra_unread: 0,
            theme: UiTheme::new(&Default::default(), true, false),
            solid_stack: false,
            app: None,
        }
    }
}

#[derive(Default)]
pub struct NotificationHud {
    pub handle: Option<OverlayHandle<HudState>>,
    shown: bool,
    preview_seq: u64,
    preview_until: Option<f64>,
    #[cfg(target_os = "macos")]
    last_top_margin: Option<f32>,
}

impl NotificationHud {
    fn sync_top_margin(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(handle) = &self.handle {
            let margin = macos_top_margin_from_displays(&rune::displays());
            if self
                .last_top_margin
                .is_none_or(|prev| (prev - margin).abs() > 0.5)
            {
                self.last_top_margin = Some(margin);
                handle.place(ScreenEdge::Top, margin);
            }
        }
    }

    fn set_visible(&mut self, visible: bool, reduce_motion: bool) {
        if visible {
            self.sync_top_margin();
        }
        if self.shown == visible {
            return;
        }
        if let Some(handle) = &self.handle {
            self.shown = visible;
            match (visible, reduce_motion) {
                (true, true) => handle.show(),
                (false, true) => handle.hide(),
                (true, false) => handle.fade_in(Duration::from_millis(140)),
                (false, false) => handle.fade_out(Duration::from_millis(120)),
            }
        }
    }

    pub fn sync_unified(
        &mut self,
        alerts: &[NotifyAlert],
        extra_unread: usize,
        config: &AppConfig,
        theme: UiTheme,
    ) {
        let Some(handle) = self.handle.as_ref() else {
            return;
        };
        self.preview_until = None;
        if alerts.is_empty() {
            // Keep the last visible cards intact while fading out so the overlay
            // fades smoothly instead of shrinking to an empty 32 pt stack mid-fade.
            if self.shown {
                self.set_visible(false, theme.reduce_motion);
            }
            return;
        }
        let cards = alerts
            .iter()
            .map(|item| {
                let page = match &item.target {
                    AlertTarget::Session(_) => config
                        .page(&item.page_id)
                        .map(|p| p.display_name(theme.messages))
                        .unwrap_or_default()
                        .to_owned(),
                    AlertTarget::Board { .. } => tr!(theme, "board.pinnedTabLabel").to_owned(),
                };
                HudCard::new_unified(
                    item.id,
                    item.kind,
                    item.board_reason,
                    item.human_unread,
                    item.unpicked_count,
                    &item.machine_name,
                    &page,
                    &item.title,
                )
            })
            .collect();
        handle.update(move |state, _| {
            state.cards = cards;
            state.extra_unread = extra_unread;
            state.theme = theme;
        });
        self.set_visible(true, theme.reduce_motion);
    }

    pub fn preview_until(&self) -> Option<f64> {
        self.preview_until
    }

    /// Keep the displayed cards and the current preview deadline intact.
    pub fn restyle(&self, theme: UiTheme) {
        if self.shown
            && let Some(handle) = &self.handle
        {
            handle.update(move |state, _| state.theme = theme);
        }
    }

    pub fn show_preview(
        &mut self,
        kind: AlertKind,
        machine: &str,
        tab: &str,
        theme: UiTheme,
        clock: f64,
    ) {
        let Some(handle) = self.handle.as_ref() else {
            return;
        };
        self.preview_seq = self.preview_seq.wrapping_add(1);
        let id = self.preview_seq | (1 << 63);
        self.preview_until = Some(clock + PREVIEW_SECONDS);
        let mut card = HudCard::new(id, kind, machine, "", tab);
        card.preview = true;
        let was_shown = self.shown;
        handle.update(move |state, _| {
            state.theme = theme;
            if !was_shown {
                state.cards.clear();
                state.extra_unread = 0;
            } else {
                state.cards.retain(|c| !c.preview);
            }
            state.cards.insert(0, card);
        });
        self.set_visible(true, theme.reduce_motion);
    }
}

pub fn overlay_spec() -> OverlaySpec<HudState> {
    let spec = OverlaySpec::new("retty-notify", (HUD_WIDTH, HUD_HEIGHT), view)
        .edge(ScreenEdge::Top)
        .align(Align::End)
        .margin(initial_top_margin())
        .inset(4.0)
        .interactive(true)
        .suspend_during_file_dialog(true)
        .options(OverlayOptions {
            // On macOS, stay at NSStatusWindowLevel (25) below the menu bar rather
            // than level 26 above it, and keep a fixed transparent canvas (empty
            // areas pass through via `OverlayInput::Regions`) to avoid Rune's
            // retained-panel `fit_content_height` stale-swapchain clipping bug.
            level: if cfg!(target_os = "macos") {
                OverlayLevel::Status
            } else {
                OverlayLevel::AboveStatus
            },
            keys: KeyPolicy::None,
            input: OverlayInput::Regions,
            ..Default::default()
        });
    #[cfg(target_os = "macos")]
    {
        spec
    }
    #[cfg(not(target_os = "macos"))]
    {
        spec.fit_content_height()
    }
}

fn view(state: &HudState, cx: &mut Cx<HudState>) -> El {
    cx.reduced_motion(state.theme.reduce_motion || cx.system_reduced_motion());
    let mut stack = if state.solid_stack {
        col().w_full().fill(state.theme.panel_bg).gap(2.)
    } else {
        col().w_full().px(14.).pt(6.).pb(26.).gap(8.)
    };
    // A preview can temporarily displace a card, never discard a live alert.
    for card in state.cards.iter().take(MAX_VISIBLE_ALERTS) {
        stack = stack.child(card_el(state, card));
    }
    let count = state.extra_unread + state.cards.len().saturating_sub(MAX_VISIBLE_ALERTS);
    if count > 0 {
        let p = state.theme;
        stack = stack.child(overflow_pill(
            state,
            tr!(p, "notify.hudMore", count = count),
        ));
    }
    stack
}

fn surface(state: &HudState, label: String) -> El {
    let p = &state.theme;
    let card = row()
        .hit()
        .role("button")
        .label(label)
        .w_full()
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .fill(p.panel_bg)
        .hover(p.raised);
    if state.solid_stack {
        return card;
    }
    card.radius(12.).box_shadow(Shadow {
        y: 8.,
        blur: 22.,
        color: Color::srgb(0x050615).alpha(if p.dark { 0.42 } else { 0.16 }),
        ..Default::default()
    })
}

fn overflow_pill(state: &HudState, label: String) -> El {
    let p = &state.theme;
    surface(state, label.clone())
        .key("hud-overflow-pill")
        .h(34.)
        .px(12.)
        .gap(7.)
        .center()
        .on_press(|s: &mut HudState| {
            if let Some(app) = s.app.as_ref() {
                app.open();
                app.update(|state, _| state.open_attention_in_overview());
            }
        })
        .child(symbol(&GRID, 14., p.accent).shrink_by(0.))
        .child(
            text(label)
                .font(label_font(12., 580.))
                .color(p.body)
                .nowrap()
                .truncate_fade(),
        )
}

fn card_el(state: &HudState, card: &HudCard) -> El {
    let p = &state.theme;
    let (icon, tone, default_status) = p.notify_alert_visual(card.kind, card.board_reason);
    let status: String = if card.kind == NotifyAlertKind::BoardMention {
        match card.board_reason {
            Some(BoardAlertReason::Unpicked) if card.unpicked_count > 0 => {
                tr!(p, "notify.boardUnpicked", count = card.unpicked_count)
            }
            _ if card.human_unread > 0 => {
                tr!(p, "notify.boardMention", count = card.human_unread)
            }
            _ => default_status.to_owned(),
        }
    } else {
        default_status.to_owned()
    };
    let important = matches!(
        card.kind,
        NotifyAlertKind::Blocked | NotifyAlertKind::Error | NotifyAlertKind::BoardMention
    );
    let id = card.id;
    let preview = card.preview;
    let terminal = if card.terminal.is_empty() {
        tr!(p, "switch.treeTerminal")
    } else {
        &card.terminal
    };
    let page = if preview {
        tr!(p, "notify.preview")
    } else {
        &card.page
    };
    let path = [card.machine.as_str(), page]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let label = format!("{terminal} · {status}\n{}", path.join(" · "));
    let tile = row()
        .size(32., 32.)
        .shrink_by(0.)
        .center()
        .radius(9.)
        .fill(tone.alpha(if p.dark { 0.12 } else { 0.09 }))
        .child(symbol(icon, 19., tone));
    let heading = row()
        .w_full()
        .min_w(0.)
        .center_y()
        .gap(8.)
        .child(
            text(terminal.to_owned())
                .key(format!("hud-terminal-{id}"))
                .font(label_font(13.5, 680.))
                .color(p.foreground)
                .min_w(0.)
                .grow(1.)
                .nowrap()
                .truncate(),
        )
        .child(
            text(status)
                .key(format!("hud-status-{id}"))
                .font(label_font(12., 590.))
                .color(if important { tone } else { p.body })
                // Reserve three em for the shortest status even with narrow
                // fallback glyphs. Longer labels keep their natural width.
                .min_w(36.)
                .align(Align::End)
                .nowrap()
                .shrink_by(0.),
        );
    let mut context = row().w_full().min_w(0.).center_y().gap(5.);
    for (i, part) in path.iter().enumerate() {
        if i > 0 {
            context = context.child(
                text("·")
                    .font(label_font(12., 600.))
                    .color(p.muted)
                    .shrink_by(0.),
            );
        }
        let segment = text((*part).to_owned())
            .key(format!("hud-context-{id}-{i}"))
            .font(label_font(12., 500.))
            .color(p.muted)
            .min_w(0.)
            .nowrap()
            .truncate_middle();
        context = context.child(if i == 0 {
            segment.shrink()
        } else {
            // Preserve a short workspace even when the machine name is long.
            segment.max_w(118.).shrink_by(0.)
        });
    }

    let content = col()
        .grow(1.)
        .min_w(0.)
        .gap(2.)
        .child(heading)
        .child(context);
    let close = tr!(p, "notify.dismiss");
    let dismiss = row()
        .key(format!("hud-dismiss-{id}"))
        .hit()
        .role("button")
        .label(close)
        .size(28., 28.)
        .shrink_by(0.)
        .radius(7.)
        .center()
        .cursor(rune::Cursor::Pointer)
        .hover(p.foreground.alpha(0.09))
        .on_press(move |s: &mut HudState| {
            s.cards.retain(|c| c.id != id);
            if !preview && let Some(app) = s.app.as_ref() {
                app.update(move |state, _| state.dismiss_notification(id));
            }
        })
        .child(symbol(&CLOSE, 14., p.muted));

    surface(state, label)
        .key(format!("hud-card-{id}"))
        .pl(12.)
        .pr(7.)
        .py(11.)
        .gap(10.)
        .on_press(move |s: &mut HudState| {
            if !preview && let Some(app) = s.app.as_ref() {
                // Only retire a live card after the destination accepted the
                // request. A validation error or a prompt can stop navigation.
                app.open();
                app.update(move |state, _| state.activate_notification(id));
            } else {
                s.cards.retain(|c| c.id != id);
            }
        })
        .child(tile)
        .child(content)
        .child(dismiss)
}

#[cfg(any(test, feature = "tooling"))]
fn sample(language: crate::i18n::Language, theme: crate::appearance::Theme) -> HudState {
    use crate::appearance::Appearance;
    let appearance = Appearance {
        language,
        theme,
        ..Default::default()
    };
    let theme = UiTheme::new(&appearance, true, false);
    HudState {
        theme,
        cards: vec![
            HudCard::new(1, AlertKind::Blocked, "Build 01", "Retty", "deploy"),
            HudCard::new(
                2,
                AlertKind::Error,
                "GPU Lab — Shanghai East · Production",
                "Inference",
                "eval-oom",
            ),
            HudCard::new(
                3,
                AlertKind::Done,
                tr!(theme, "machine.local"),
                "Retty",
                "cargo test --workspace --locked",
            ),
        ],
        extra_unread: 2,
        solid_stack: false,
        app: None,
    }
}

/// The non-activating overlay has its own state and event dispatch. Render it
/// in an isolated headless app, with no system overlay or real notifications.
#[cfg(feature = "tooling")]
pub(crate) fn render_scene() -> bool {
    use crate::appearance::Theme;
    use crate::i18n::Language;
    type Scene = (&'static str, fn(&mut HudState));
    const SCENES: &[Scene] = &[
        ("hud-zh", |s| *s = sample(Language::Chinese, Theme::Dark)),
        ("hud-en", |s| *s = sample(Language::English, Theme::Dark)),
    ];
    let mut args = std::env::args_os().skip(1).take_while(|a| a != "--");
    if !args.any(|a| a == "--scene")
        || !args
            .next()
            .is_some_and(|name| SCENES.iter().any(|(n, _)| name == *n))
    {
        return false;
    }
    rune::App::new(rune::AppSpec {
        scenes: SCENES,
        // Native overlays inherit the main window's font families. An isolated
        // tooling app must register the same bundled face itself.
        fonts: &[crate::appearance::UI_FONT_BYTES],
        families: (crate::appearance::UI_FONT, "ui-monospace"),
        ..rune::AppSpec::new(
            "Notifications",
            (HUD_WIDTH, 304.),
            HudState::default,
            |s, cx| col().w_full().h_full().fill(s.theme.bg).child(view(s, cx)),
        )
    })
    .run();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_cannot_cover_status_or_dismiss_across_themes() {
        use crate::appearance::Theme;
        use crate::i18n::Language;
        for lang in [Language::Chinese, Language::English] {
            for theme in [Theme::Dark] {
                let mut s = sample(lang, theme);
                let name = "release-上海-production-".repeat(8);
                s.cards[0] = HudCard::new(1, AlertKind::Blocked, &name, "Inference", &name);
                s.cards[1] = HudCard::new(2, AlertKind::Bell, "Remote", &name, "ssh\nsecond");
                assert_eq!(s.cards[1].terminal, "ssh");
                let mut rt = rune::Runtime::new(
                    s,
                    view,
                    (HUD_WIDTH, HUD_HEIGHT),
                    rune::Env {
                        system_dark: true,
                        scale: 2.,
                    },
                );
                // Standalone HUD runtimes do not inherit the app's fonts.
                rt.update(|_, tx| crate::appearance::Fonts::default().apply(tx, true));
                rt.frame(0.);
                for id in 1..=3 {
                    let rect = |name: &str| rt.presented(&format!("hud-{name}-{id}")).unwrap().0;
                    let title = rect("terminal");
                    let status = rect("status");
                    let close = rect("dismiss");
                    let card = rect("card");
                    assert!(title[2] > 80. && title[0] + title[2] < status[0]);
                    assert!(
                        status[2] > 24. && status[0] + status[2] < close[0],
                        "{lang:?} {theme:?} card {id}: title={title:?} status={status:?} dismiss={close:?}"
                    );
                    assert!(close[2] >= 28. && close[0] + close[2] < card[0] + card[2]);
                    for segment in 0..2 {
                        let path = rt
                            .presented(&format!("hud-context-{id}-{segment}"))
                            .unwrap()
                            .0;
                        assert!(
                            path[2] > 12. && path[0] + path[2] < close[0],
                            "{lang:?} {theme:?} card {id} context {segment}: path={path:?} dismiss={close:?}"
                        );
                    }
                }
                let (x, y) = rt.find("hud-dismiss-2").unwrap();
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.3);
                assert_eq!(
                    rt.state.cards.iter().map(|c| c.id).collect::<Vec<_>>(),
                    [1, 3]
                );
            }
        }
    }

    #[test]
    fn hud_height_fits_three_cards_overflow_pill_and_shadows_without_clipping() {
        let mut rt = rune::Runtime::new(
            HudState {
                cards: (1..=3)
                    .map(|id| {
                        HudCard::new(
                            id,
                            match id {
                                1 => AlertKind::Blocked,
                                2 => AlertKind::Error,
                                _ => AlertKind::Done,
                            },
                            &format!("Build 0{id}"),
                            "Retty",
                            "long-session-title",
                        )
                    })
                    .collect(),
                extra_unread: 2,
                ..Default::default()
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

    #[test]
    fn macos_top_margin_clears_standard_notched_and_autohide_menu_bars() {
        // Standard 25 pt macOS menu bar -> margin 31 pt (+ 6 pt stack pad = 37 pt, 12 pt below bar).
        assert_eq!(top_margin_for_menu_bar(25.0), 31.0);
        // Notched MacBook 37 pt menu bar -> margin 43 pt (+ 6 pt stack pad = 49 pt, 12 pt below bar).
        assert_eq!(top_margin_for_menu_bar(37.0), 43.0);
        // Auto-hidden menu bar (0 pt) or invalid values fall back to default 12 pt margin.
        assert_eq!(top_margin_for_menu_bar(0.0), DEFAULT_TOP_MARGIN);
        assert_eq!(top_margin_for_menu_bar(-4.0), DEFAULT_TOP_MARGIN);
        assert_eq!(top_margin_for_menu_bar(f32::NAN), DEFAULT_TOP_MARGIN);
        // Fallback margin before displays are enumerated clears notch bars cleanly.
        const { assert!(MACOS_FALLBACK_TOP_MARGIN >= 38.0 + MACOS_MENU_BAR_GAP) };
    }
}
