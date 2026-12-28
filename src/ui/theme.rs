//! A view takes its paint and translated strings from one immutable snapshot. Draft settings
//! update this snapshot immediately without altering the saved workspace.

use rune::Color;

use super::{PanelLayout, c};
use crate::app::AppState;
use crate::appearance::Theme;
use crate::render::Palette;

#[derive(Clone)]
pub(super) struct Ui {
    pub panel: PanelLayout,
    pub messages: &'static rune_i18n::I18n,
    pub titles: std::collections::HashMap<usize, String>,
    pub mappings: Vec<retty_net::forward::Mapping>,
    pub dark: bool,
    pub reduce_motion: bool,
    pub bg: Color,
    pub sidebar_bg: Color,
    pub panel_bg: Color,
    pub raised: Color,
    pub body: Color,
    pub accent_text: Color,
    pub hairline: Color,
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
        let appearance = state.appearance();
        state.system_dark.set(system_dark);
        let (dark, terminal) = Palette::from_appearance(appearance, system_dark);
        let forest = appearance.theme == Theme::Forest;
        let color = |night, day, pine| {
            c(if forest {
                pine
            } else if dark {
                night
            } else {
                day
            })
        };
        let accent = appearance.accent.color(dark);
        Self {
            panel,
            titles: super::tabs::titles(state),
            mappings: state.forwards.list(),
            messages: appearance.language.messages(),
            dark,
            reduce_motion: state.reduce_motion(),
            bg: color(0x17181c, 0xf4f4f6, 0x172324),
            sidebar_bg: color(0x17181c, 0xf4f4f6, 0x172324),
            selected_bg: color(0x2c2d33, 0xdcdde5, 0x2c3737),
            panel_bg: color(0x202126, 0xf9fafe, 0x1c2c2b),
            raised: color(0x2b2d34, 0xffffff, 0x293e3d),
            body: color(0xc9cbd2, 0x41485d, 0xc5d2ce),
            accent_text: color(0x151429, 0xffffff, 0x171624),
            field_bg: color(0x18191e, 0xedecf4, 0x121f1e),
            border: color(0x2c2d33, 0xdcdde5, 0x303c3b),
            hairline: color(0x25262d, 0xe5e6ed, 0x242e2f),
            foreground: c(terminal.foreground),
            muted: color(0x9a9da8, 0x626981, 0x94aba8),
            faint: color(0x80848f, 0x727890, 0x839995),
            accent: c(accent),
            online: color(0x67d6a0, 0x149b69, 0x74d9a4),
            danger: color(0xff8285, 0xb4293e, 0xff9995),
            warning: color(0xefb869, 0x985611, 0xefb869),
            track: color(0x50535d, 0xb2bac6, 0x415652),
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
        for theme in [Theme::System, Theme::Dark, Theme::Light, Theme::Forest] {
            state.config.appearance.theme = theme;
            for dark in [true, false] {
                for accent in Accent::ALL {
                    state.config.appearance.accent = accent;
                    let ui = Ui::new(&state, dark, panel);
                    let kit = crate::ui::ui_kit(&ui);
                    for (ink, bg) in [
                        (ui.muted, ui.field_bg),
                        (kit.field_placeholder_color(), ui.field_bg),
                        (ui.accent_text, ui.accent),
                        (ui.body, ui.panel_bg),
                    ] {
                        let a = ink.luminance();
                        let b = bg.luminance();
                        let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                        assert!(
                            ratio >= 4.5,
                            "{theme:?} {accent:?} {} / {} {ratio}",
                            ink.hex(),
                            bg.hex()
                        );
                    }
                }
            }
        }
    }
}
