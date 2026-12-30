//! Outbound modes use the same silhouettes in the legend, selector and live status.
//! A port mapping and a relay are independent of the terminal's outbound mode.

use super::{ALERT, Color, El, GLOBE, Icon, symbol};
use crate::config::{Machine, NetworkShareMode};
use crate::network_state::NetBadgeKind;
use crate::ui::Ui;

line!(
    NET_DIRECT,
    r#"<circle cx="5.5" cy="15" r="3.25"/><circle cx="18.5" cy="9" r="3.25"/><path d="M8.5 13.6l7-3.2"/>"#
);
line!(
    NET_PROXY_ENV,
    r#"<path d="M15 4H5a3 3 0 0 0-3 3v10a3 3 0 0 0 3 3h10M6.5 8.5 10 12l-3.5 3.5M14 12h8m-4-4 4 4-4 4"/>"#
);
line!(
    NET_PROXY_TRANSPARENT,
    r#"<path d="M2 12h20m-4-4 4 4-4 4M15 4a9 9 0 0 0-11.5 3M15 20a9 9 0 0 1-11.5-3"/>"#
);
line!(
    NET_PROXY_STALE,
    r#"<path d="M9 7H6.5a5 5 0 0 0 0 10H9M15 17h2.5a5 5 0 0 0 0-10H15M2.5 2.5l19 19"/>"#
);
line!(
    PORT_FORWARD,
    r#"<rect x="2" y="14" width="6.5" height="6.5" rx="1.5"/><rect x="15.5" y="3.5" width="6.5" height="6.5" rx="1.5"/><path d="M5.25 14v-4.5a2.75 2.75 0 0 1 2.75-2.75h3.5M8 3.25l3.5 3.5-3.5 3.5"/>"#
);
line!(
    BLIND_RELAY,
    r#"<circle cx="4.5" cy="17" r="2.75"/><circle cx="19.5" cy="17" r="2.75"/><rect x="9" y="3.5" width="6" height="6" rx="1.5"/><path d="m6 14.5 3.5-5m5 0 3.5 5"/>"#
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum ProxyIcon {
    Direct,
    Env,
    /// A preference for new terminals, never evidence of a working driver.
    Auto,
    Transparent,
    Stale,
    Failed,
    Unknown,
    Mixed,
}

impl ProxyIcon {
    pub fn preference(machine: &Machine) -> Self {
        if !machine.share_network {
            Self::Direct
        } else if machine.network_share_mode == NetworkShareMode::Env {
            Self::Env
        } else {
            Self::Auto
        }
    }

    pub fn from_badge(badge: NetBadgeKind) -> Self {
        match badge {
            NetBadgeKind::NotShared => Self::Direct,
            NetBadgeKind::EnvWorking => Self::Env,
            NetBadgeKind::EbpfWorking => Self::Transparent,
            NetBadgeKind::StaleUpstream => Self::Stale,
            // A successful fallback has driver Env and maps to EnvWorking.
            // An attach failure with no driver must not claim a working proxy.
            NetBadgeKind::EnvDegraded => Self::Failed,
            NetBadgeKind::Unknown => Self::Unknown,
        }
    }

    pub fn is_error(self) -> bool {
        matches!(self, Self::Stale | Self::Failed)
    }

    pub fn glyph(self) -> &'static Icon {
        match self {
            Self::Direct => &NET_DIRECT,
            Self::Env => &NET_PROXY_ENV,
            Self::Auto | Self::Transparent => &NET_PROXY_TRANSPARENT,
            Self::Stale => &NET_PROXY_STALE,
            Self::Failed => &ALERT,
            Self::Unknown | Self::Mixed => &GLOBE,
        }
    }

    pub fn color(self, ui: &Ui) -> Color {
        match self {
            Self::Direct | Self::Unknown | Self::Mixed => ui.muted,
            Self::Env => ui.online,
            Self::Auto | Self::Transparent => ui.accent,
            Self::Stale | Self::Failed => ui.danger,
        }
    }

    pub fn render(self, ui: &Ui, size: f32) -> El {
        symbol(self.glyph(), size, self.color(ui))
    }

    pub fn label(self, ui: &Ui) -> &'static str {
        match self {
            Self::Direct => tr!(ui, "control.netModeDirect"),
            Self::Env => tr!(ui, "control.netModeEnv"),
            Self::Auto => tr!(ui, "control.netModeAuto"),
            Self::Transparent => tr!(ui, "control.netModeTransparent"),
            Self::Stale => tr!(ui, "tabs.staleProxy"),
            Self::Failed => tr!(ui, "netState.failed"),
            Self::Unknown => tr!(ui, "netState.unknown"),
            Self::Mixed => tr!(ui, "netState.mixed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icons::{GLOBE, UNPLUG, icon_size, stroke_scale};
    use rune::text::icon::icon_coverage_scaled;

    #[test]
    fn network_silhouettes_stay_distinct_without_color() {
        let glyphs = [
            ProxyIcon::Direct.glyph(),
            ProxyIcon::Env.glyph(),
            ProxyIcon::Transparent.glyph(),
            ProxyIcon::Stale.glyph(),
            &PORT_FORWARD,
            &BLIND_RELAY,
            &GLOBE,
            &UNPLUG,
        ];
        for size in [
            icon_size::BADGE,
            icon_size::INLINE,
            icon_size::CONTROL,
            icon_size::LEAD,
        ] {
            for scale in [1., 1.5, 2.] {
                let px = (size * scale) as u32;
                let masks = glyphs.map(|g| icon_coverage_scaled(g, px, stroke_scale(size)));
                for (i, a) in masks.iter().enumerate() {
                    let ink: u32 = a.iter().map(|&v| u32::from(v)).sum();
                    assert!(
                        ink > px * px * 255 / 10,
                        "{} too faint at {px}px",
                        glyphs[i].name
                    );
                    // Compare actual antialiased coverage, independent of names, colors
                    // and SVG serialization. Ignore incidental subpixel differences.
                    for (j, b) in masks[..i].iter().enumerate() {
                        let diff: u32 = a
                            .iter()
                            .zip(b)
                            .map(|(&x, &y)| u32::from(x.abs_diff(y)))
                            .sum();
                        let union: u32 = a.iter().zip(b).map(|(&x, &y)| u32::from(x.max(y))).sum();
                        assert!(
                            diff * 4 > union,
                            "{} and {} look alike at {px}px",
                            glyphs[i].name,
                            glyphs[j].name,
                        );
                    }
                }
            }
        }
    }
}
