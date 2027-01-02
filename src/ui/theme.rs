//! A view takes its paint and translated strings from one immutable snapshot. Draft settings
//! update this snapshot immediately without altering the saved workspace.

use rune::Color;

use super::{PanelLayout, c};
use crate::app::AppState;
use crate::appearance::Appearance;
use crate::core::notify::{AlertKind, BoardAlertReason, NotifyAlertKind};
use crate::render::Palette;

#[derive(Clone)]
pub(super) struct Ui {
    pub panel: PanelLayout,
    pub attention: Option<crate::app::ControlAttention>,
    pub return_highlight: Option<usize>,
    pub titles: std::collections::HashMap<usize, String>,
    pub mappings: Vec<retty_net::forward::Mapping>,
    theme: UiTheme,
}

impl std::ops::Deref for Ui {
    type Target = UiTheme;

    fn deref(&self) -> &UiTheme {
        &self.theme
    }
}

/// Shared by the desktop and the separate, non-activating notification window.
/// Never copy workspace data, session titles or transport handles to render a HUD.
#[derive(Clone, Copy)]
pub(crate) struct UiTheme {
    pub messages: &'static rune_i18n::I18n,
    pub dark: bool,
    pub reduce_motion: bool,
    pub bg: Color,
    pub panel_bg: Color,
    pub raised: Color,
    pub body: Color,
    pub accent_text: Color,
    pub hairline: Color,
    #[cfg(unix)]
    pub selected_bg: Color,
    pub field_bg: Color,
    pub border: Color,
    pub foreground: Color,
    pub muted: Color,
    pub faint: Color,
    pub accent: Color,
    pub online: Color,
    pub warning: Color,
    pub danger: Color,
    pub track: Color,
    pub terminal: Palette,
}

impl Ui {
    pub fn new(state: &AppState, system_dark: bool, panel: PanelLayout) -> Self {
        state.system_dark.set(system_dark);
        Self {
            panel,
            attention: state.control_switch_attention(),
            return_highlight: if state.return_hovered && state.terminal_active() {
                state.attention_return_target().map(|s| s.id)
            } else {
                None
            },
            titles: super::tabs::titles(state),
            mappings: state.forwards.list(),
            theme: UiTheme::for_state(state),
        }
    }
}

impl UiTheme {
    /// One glyph, name and tone for a given signal on every surface.
    pub(crate) fn alert_visual(
        &self,
        kind: AlertKind,
    ) -> (&'static rune::Icon, Color, &'static str) {
        use super::icons::{ALERT, BELL, CHECK_CIRCLE, CIRCLE_HELP};
        match kind {
            AlertKind::Blocked => (&CIRCLE_HELP, self.warning, tr!(self, "program.blocked")),
            AlertKind::Error => (&ALERT, self.danger, tr!(self, "program.error")),
            AlertKind::Done => (&CHECK_CIRCLE, self.online, tr!(self, "program.done")),
            AlertKind::Bell => (&BELL, self.accent, tr!(self, "notify.bell")),
        }
    }

    pub(crate) fn notify_alert_visual(
        &self,
        kind: NotifyAlertKind,
        board_reason: Option<BoardAlertReason>,
    ) -> (&'static rune::Icon, Color, &'static str) {
        use super::icons::MESSAGE_SQUARE;
        if let Some(session_kind) = kind.as_session_kind() {
            return self.alert_visual(session_kind);
        }
        match board_reason {
            Some(BoardAlertReason::Unpicked) => {
                (&MESSAGE_SQUARE, self.warning, tr!(self, "board.tabTitle"))
            }
            Some(BoardAlertReason::Mention) | None => {
                (&MESSAGE_SQUARE, self.accent, tr!(self, "board.tabTitle"))
            }
        }
    }

    pub(crate) fn for_state(state: &AppState) -> Self {
        Self::new(
            state.appearance(),
            state.system_dark.get(),
            state.reduce_motion() || state.system_reduced_motion.get(),
        )
    }

    pub(crate) fn new(appearance: &Appearance, system_dark: bool, reduce_motion: bool) -> Self {
        let (dark, terminal) = Palette::from_appearance(appearance, system_dark);
        let accent = appearance.accent.color(dark);
        Self {
            messages: appearance.language.messages(),
            dark,
            reduce_motion,
            bg: c(0x14161c),
            #[cfg(unix)]
            selected_bg: c(0x2b303d),
            panel_bg: c(0x1e212a),
            raised: c(0x262a35),
            body: c(0xbec4d4),
            accent_text: c(0x14161c),
            field_bg: c(0x161820),
            border: c(0x323746),
            hairline: c(0x272b36),
            foreground: c(terminal.foreground),
            muted: c(0x98a0b6),
            faint: c(0x8991a5),
            accent: c(accent),
            online: c(0x5cb88a),
            danger: c(0xe8777e),
            warning: c(0xe2b063),
            track: c(0x4a5060),
            terminal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::Accent;
    use crate::config::AppConfig;

    #[test]
    fn input_hints_and_primary_actions_meet_the_text_contrast_floor() {
        let mut state = AppState::with_config(AppConfig::default());
        let panel = PanelLayout {
            chrome: Default::default(),
            width: 1024.,
            height: 640.,
            short: false,
        };
        for accent in Accent::ALL {
            state.config.appearance.accent = accent;
            let ui = Ui::new(&state, true, panel);
            let kit = crate::ui::ui_kit(&ui);
            assert!(
                ui.foreground.luminance() > ui.body.luminance()
                    && ui.body.luminance() > ui.muted.luminance()
                    && ui.muted.luminance() > ui.faint.luminance(),
                "{accent:?} text hierarchy inverted"
            );
            for (ink, bg) in [
                (ui.muted, ui.field_bg),
                (kit.field_placeholder_color(), ui.field_bg),
                (ui.accent_text, ui.accent),
                (ui.body, ui.panel_bg),
                // Status and path remain legible when a HUD card is hovered.
                (ui.warning, ui.panel_bg),
                (ui.warning, ui.raised),
                (ui.danger, ui.panel_bg),
                (ui.danger, ui.raised),
                (ui.muted, ui.panel_bg),
                (ui.muted, ui.raised),
                (ui.faint, ui.field_bg),
                (ui.faint, ui.panel_bg),
                (ui.faint, ui.raised),
            ] {
                let a = ink.luminance();
                let b = bg.luminance();
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(
                    ratio >= 4.5,
                    "{accent:?} {} / {} {ratio}",
                    ink.hex(),
                    bg.hex()
                );
            }
            #[cfg(unix)]
            {
                let a = ui.muted.luminance();
                let b = ui.selected_bg.luminance();
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(
                    ratio >= 4.5,
                    "{accent:?} muted selected contrast is {ratio}"
                );
            }
        }
    }
}
