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
            bg: color(0x14161c, 0xf0f1f5, 0x181e1a),
            selected_bg: color(0x2b303d, 0xdcdde5, 0x313d36),
            panel_bg: color(0x1e212a, 0xfafafc, 0x232b26),
            raised: color(0x262a35, 0xffffff, 0x2c3630),
            body: color(0xbec4d4, 0x3d4458, 0xc3cdc4),
            accent_text: color(0x14161c, 0xffffff, 0x151b17),
            field_bg: color(0x161820, 0xebedf3, 0x1a201c),
            border: color(0x323746, 0xd8dce6, 0x38453d),
            hairline: color(0x272b36, 0xe3e5ee, 0x2d3731),
            foreground: c(terminal.foreground),
            muted: color(0x8d95ab, 0x5f667d, 0x92a398),
            faint: color(0x70788e, 0x717890, 0x788c7f),
            accent: c(accent),
            online: color(0x5cb88a, 0x149464, 0x67b88d),
            danger: color(0xe8777e, 0xb4293e, 0xe68484),
            warning: color(0xe2b063, 0x985611, 0xdfb66c),
            track: color(0x4a5060, 0xb2bac6, 0x45564c),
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
