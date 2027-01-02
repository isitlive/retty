//! Outbound modes use the same silhouettes in the legend, selector and live status.
//! A port mapping and a relay are independent of the terminal's outbound mode.

use super::{ALERT, Color, El, GLOBE, Icon, symbol};
use crate::config::Machine;
use crate::network_state::NetBadgeKind;
use crate::ui::Ui;

// Direct: crisp bidirectional straight arrows (`⇄`) — unobstructed peer-to-peer traffic, no proxy hop.
line!(
    NET_DIRECT,
    r#"<path d="M4 7.75h16m-3.75-3.75L20 7.75l-3.75 3.75"/><path d="M20 16.25H4m3.75-3.75L4 16.25l3.75 3.75"/>"#
);
// Proxy: organic shield gateway housing an optically centered pass-through arrow (`🛡️→`).
line!(
    NET_PROXY_ENV,
    r#"<path d="M20 12.5c0 4.8-3.4 7.5-7.66 8.95a1 1 0 0 1-.68 0C7.4 20 4 17.3 4 12.5V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.5 3.8 17 5 19 5a1 1 0 0 1 1 1z"/><path d="M8.25 11.5h7m-2.75-2.75 2.75 2.75-2.75 2.75"/>"#
);
// Proxy stale / broken: the same shield contour cleanly severed by a 45° slash with wide knockout gaps.
line!(
    NET_PROXY_STALE,
    r#"<path d="M8.15 4.24C9.27 3.75 10.35 3.06 11.24 2.28a1.17 1.17 0 0 1 1.52 0C14.5 3.8 17 5 19 5a1 1 0 0 1 1 1v6.5c0 1.1-.18 2.1-.51 2.99"/><path d="M4 8.2v4.3c0 4.8 3.4 7.5 7.66 8.95a1 1 0 0 0 .68 0c1.28-.43 2.48-.98 3.53-1.67"/><path d="M3.25 3.25 20.75 20.75"/>"#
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
    Stale,
    Failed,
    Unknown,
    Mixed,
}

impl ProxyIcon {
    pub fn preference(machine: &Machine) -> Self {
        if machine.share_network {
            Self::Env
        } else {
            Self::Direct
        }
    }

    pub fn from_badge(badge: NetBadgeKind) -> Self {
        match badge {
            NetBadgeKind::NotShared => Self::Direct,
            NetBadgeKind::EnvWorking => Self::Env,
            NetBadgeKind::StaleUpstream => Self::Stale,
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
            Self::Stale => &NET_PROXY_STALE,
            Self::Failed => &ALERT,
            Self::Unknown | Self::Mixed => &GLOBE,
        }
    }

    pub fn color(self, ui: &Ui) -> Color {
        match self {
            Self::Direct | Self::Unknown | Self::Mixed => ui.muted,
            Self::Env => ui.online,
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
    use crate::ui::icons::{GLOBE, PLUG, UNPLUG, icon_size, stroke_scale};
    use rune::text::icon::icon_coverage_scaled;

    #[test]
    fn network_silhouettes_stay_distinct_without_color() {
        let glyphs = [
            ProxyIcon::Direct.glyph(),
            ProxyIcon::Env.glyph(),
            ProxyIcon::Stale.glyph(),
            &PORT_FORWARD,
            &BLIND_RELAY,
            &GLOBE,
            &PLUG,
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

    #[test]
    fn redesigned_connection_icons_keep_balanced_ink_and_margin() {
        let icons = [
            ProxyIcon::Direct.glyph(),
            ProxyIcon::Env.glyph(),
            ProxyIcon::Stale.glyph(),
            &UNPLUG,
        ];
        for size in [
            icon_size::BADGE,
            icon_size::INLINE,
            icon_size::CONTROL,
            icon_size::LEAD,
        ] {
            for scale in [1., 2.] {
                let px = (size * scale) as u32;
                let n = px as usize;
                for glyph in icons {
                    let mask = icon_coverage_scaled(glyph, px, stroke_scale(size));
                    assert_eq!(mask.len(), n * n);
                    let ink: u32 = mask.iter().map(|&v| u32::from(v)).sum();
                    let full = px * px * 255;
                    assert!(
                        ink * 100 > full * 12 && ink * 100 < full * 45,
                        "{} ink ratio out of balanced range at {px}px: {:.1}%",
                        glyph.name,
                        (ink as f32 / full as f32) * 100.0,
                    );
                    // Outer 1px border must never hit hard opaque clipping at 2x DPI.
                    if scale >= 2. {
                        let edge_clipped = (0..n).any(|i| {
                            mask[i] == 255
                                || mask[(n - 1) * n + i] == 255
                                || mask[i * n] == 255
                                || mask[i * n + (n - 1)] == 255
                        });
                        assert!(
                            !edge_clipped,
                            "{} clips against outer canvas edge at {px}px",
                            glyph.name,
                        );
                    }
                }
            }
        }
    }
}
