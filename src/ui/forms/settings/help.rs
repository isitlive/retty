//! Settings → Help (`使用说明`):
//! Calm, single-surface reference built directly from live theme colors and icons
//! (`src/ui/icons.rs`, `src/ui/tabs.rs`) with zero nested box clutter.

use super::*;
use crate::ui::tabs::{SignalBadge, idle_icon_sized, signal_icon_sized, signal_visuals};

fn section(
    ui: &Ui,
    key: &'static str,
    title: &'static str,
    subtitle: Option<&'static str>,
    body: El,
) -> El {
    let mut header = col().w_full().gap(2.).child(
        text(title)
            .font(label_font(13.5, 640.))
            .color(ui.foreground)
            .w_full(),
    );
    if let Some(sub) = subtitle {
        header = header.child(
            text(sub)
                .font(label_font(12., 450.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        );
    }
    col().key(key).w_full().gap(8.).child(header).child(
        col()
            .w_full()
            .px(16.)
            .py(12.)
            .radius(10.)
            .fill(ui.field_bg)
            .border(1., ui.border)
            .child(body),
    )
}

fn note_row(ui: &Ui, heading: &'static str, body: &'static str, divider: bool) -> El {
    let mut item = col()
        .w_full()
        .gap(3.)
        .py(8.)
        .child(
            text(heading)
                .font(label_font(13., 600.))
                .color(ui.foreground)
                .w_full()
                .wrap_anywhere(),
        )
        .child(
            text(body)
                .font(label_font(12.25, 450.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        );
    if divider {
        item = item.border_sides([1., 0., 0., 0.], ui.hairline);
    }
    item
}

fn clean_entry(ui: &Ui, glyph: El, title: &'static str, desc: &'static str) -> El {
    row()
        .w_full()
        .py(6.)
        .gap(11.)
        .child(row().size(22., 22.).shrink_by(0.).center().child(glyph))
        .child(
            col()
                .min_w(0.)
                .grow(1.)
                .gap(2.)
                .child(
                    text(title)
                        .font(label_font(12.75, 600.))
                        .color(ui.foreground)
                        .w_full()
                        .wrap_anywhere(),
                )
                .child(
                    text(desc)
                        .font(label_font(12., 450.))
                        .color(ui.muted)
                        .w_full()
                        .wrap_anywhere(),
                ),
        )
}

fn open_grid(key: &'static str, items: Vec<El>, two_col: bool) -> El {
    let mut grid = col().key(key).w_full().gap(4.);
    if !two_col {
        for item in items {
            grid = grid.child(item);
        }
        return grid;
    }
    let mut iter = items.into_iter();
    while let Some(left) = iter.next() {
        let mut pair = row()
            .w_full()
            .gap(18.)
            .child(col().flex_basis(0.).grow(1.).min_w(0.).child(left));
        if let Some(right) = iter.next() {
            pair = pair.child(col().flex_basis(0.).grow(1.).min_w(0.).child(right));
        } else {
            pair = pair.child(el().flex_basis(0.).grow(1.).min_w(0.));
        }
        grid = grid.child(pair);
    }
    grid
}

fn legend_subgroup(
    ui: &Ui,
    key: &'static str,
    title: &'static str,
    items: Vec<El>,
    two_col: bool,
    divider: bool,
) -> El {
    let mut group = col()
        .w_full()
        .gap(6.)
        .py(if divider { 10. } else { 4. })
        .child(
            text(title)
                .font(label_font(12., 620.))
                .color(ui.muted)
                .w_full(),
        )
        .child(open_grid(key, items, two_col));
    if divider {
        group = group.border_sides([1., 0., 0., 0.], ui.hairline);
    }
    group
}

fn color_row(ui: &Ui, swatch: rune::Color, title: &'static str, desc: &'static str) -> El {
    clean_entry(ui, el().size(10., 10.).radius(5.).fill(swatch), title, desc)
}

pub(super) fn view(ui: &Ui) -> El {
    let two_col = ui.panel.width >= 600.;

    // 1. Color & interaction rules (concise, direct, zero nested box frames).
    let color_swatches = vec![
        color_row(
            ui,
            ui.online,
            tr!(ui, "help.colorGreenTitle"),
            tr!(ui, "help.colorGreenDesc"),
        ),
        color_row(
            ui,
            ui.warning,
            tr!(ui, "help.colorAmberTitle"),
            tr!(ui, "help.colorAmberDesc"),
        ),
        color_row(
            ui,
            ui.danger,
            tr!(ui, "help.colorRedTitle"),
            tr!(ui, "help.colorRedDesc"),
        ),
        color_row(
            ui,
            working_color(ui),
            tr!(ui, "help.colorBlueTitle"),
            tr!(ui, "help.colorBlueDesc"),
        ),
        color_row(
            ui,
            ui.accent,
            tr!(ui, "help.colorAccentTitle"),
            tr!(ui, "help.colorAccentDesc"),
        ),
        color_row(
            ui,
            ui.muted,
            tr!(ui, "help.colorNeutralTitle"),
            tr!(ui, "help.colorNeutralDesc"),
        ),
    ];

    let principles = section(
        ui,
        "help-card-principles",
        tr!(ui, "help.principlesTitle"),
        Some(tr!(ui, "help.colorRuleBody")),
        col()
            .w_full()
            .gap(4.)
            .child(open_grid("help-color-swatches", color_swatches, two_col))
            .child(note_row(
                ui,
                tr!(ui, "help.latencyRuleTitle"),
                tr!(ui, "help.latencyRuleBody"),
                true,
            ))
            .child(note_row(
                ui,
                tr!(ui, "help.tooltipRuleTitle"),
                tr!(ui, "help.tooltipRuleBody"),
                true,
            )),
    );

    // 2. Icons & states (live primitives from icons.rs & tabs.rs).
    let size = icon_size::LEAD;
    let proxy_entry = |key: &'static str, proxy: ProxyIcon, desc| {
        clean_entry(ui, proxy.render(ui, size).key(key), proxy.label(ui), desc)
    };
    let net_items = vec![
        proxy_entry(
            "help-legend-direct",
            ProxyIcon::Direct,
            tr!(ui, "help.legendNetDirectDesc"),
        ),
        proxy_entry(
            "help-legend-env",
            ProxyIcon::Env,
            tr!(ui, "help.legendNetEnvDesc"),
        ),
        proxy_entry(
            "help-legend-transparent",
            ProxyIcon::Transparent,
            tr!(ui, "help.legendNetTransparentDesc"),
        ),
        proxy_entry(
            "help-legend-mixed",
            ProxyIcon::Mixed,
            tr!(ui, "tooltip.netMixedDetail"),
        ),
        proxy_entry(
            "help-legend-stale",
            ProxyIcon::Stale,
            tr!(ui, "help.legendNetStaleDesc"),
        ),
        proxy_entry(
            "help-legend-failed",
            ProxyIcon::Failed,
            tr!(ui, "tooltip.netFailedDetail"),
        ),
    ];

    let route_items = vec![
        clean_entry(
            ui,
            symbol(&PORT_FORWARD, size, ui.accent).key("help-legend-forward"),
            tr!(ui, "help.legendPortForwardTitle"),
            tr!(ui, "help.legendPortForwardDesc"),
        ),
        clean_entry(
            ui,
            symbol(&BLIND_RELAY, size, ui.accent).key("help-legend-relay"),
            tr!(ui, "help.legendRelayHubTitle"),
            tr!(ui, "help.legendRelayHubDesc"),
        ),
    ];

    let status_items = vec![
        clean_entry(
            ui,
            signal_icon_sized(ui, SignalBadge::Working, "help-legend-working".into(), size),
            signal_visuals(ui, SignalBadge::Working).2,
            tr!(ui, "help.legendWorkingDesc"),
        ),
        clean_entry(
            ui,
            signal_icon_sized(ui, SignalBadge::Blocked, "help-legend-blocked".into(), size),
            signal_visuals(ui, SignalBadge::Blocked).2,
            tr!(ui, "help.legendBlockedDesc"),
        ),
        clean_entry(
            ui,
            signal_icon_sized(ui, SignalBadge::Error, "help-legend-error".into(), size),
            signal_visuals(ui, SignalBadge::Error).2,
            tr!(ui, "help.legendErrorDesc"),
        ),
        clean_entry(
            ui,
            signal_icon_sized(ui, SignalBadge::Done, "help-legend-done".into(), size),
            signal_visuals(ui, SignalBadge::Done).2,
            tr!(ui, "help.legendDoneDesc"),
        ),
        clean_entry(
            ui,
            idle_icon_sized(ui, "help-legend-idle".into(), size),
            tr!(ui, "help.legendIdleTitle"),
            tr!(ui, "help.legendIdleDesc"),
        ),
        clean_entry(
            ui,
            signal_icon_sized(ui, SignalBadge::Bell, "help-legend-bell".into(), size),
            signal_visuals(ui, SignalBadge::Bell).2,
            tr!(ui, "help.legendBellDesc"),
        ),
        clean_entry(
            ui,
            symbol(&PLUG, size, ui.accent).key("help-legend-connecting"),
            tr!(ui, "switch.treeConnecting"),
            tr!(ui, "help.legendConnectingDesc"),
        ),
        clean_entry(
            ui,
            symbol(&UNPLUG, size, ui.muted).key("help-legend-disconnected"),
            tr!(ui, "help.legendDisconnectedTitle"),
            tr!(ui, "help.legendDisconnectedDesc"),
        ),
        clean_entry(
            ui,
            col()
                .gap(3.)
                .center()
                .child(
                    row()
                        .gap(3.)
                        .center_y()
                        .child(dot(ui.online))
                        .child(dot(ui.warning)),
                )
                .child(
                    row()
                        .gap(3.)
                        .center_y()
                        .child(dot(ui.accent))
                        .child(dot(ui.faint)),
                ),
            tr!(ui, "help.badgeMachineTitle"),
            tr!(ui, "help.badgeMachineDesc"),
        ),
        clean_entry(
            ui,
            text("ms")
                .font(label_font(12., 700.).mono())
                .color(ui.online)
                .nowrap(),
            tr!(ui, "help.legendLatencyTitle"),
            tr!(ui, "help.legendLatencyDesc"),
        ),
    ];

    let object_items = vec![
        clean_entry(
            ui,
            symbol(&LAPTOP, size, ui.body),
            tr!(ui, "help.legendLocalTitle"),
            tr!(ui, "help.legendLocalDesc"),
        ),
        clean_entry(
            ui,
            symbol(&SERVER, size, ui.body),
            tr!(ui, "help.legendServerTitle"),
            tr!(ui, "help.legendServerDesc"),
        ),
        clean_entry(
            ui,
            symbol(&FOLDER_OPEN, size, ui.accent),
            tr!(ui, "help.legendWorkspaceTitle"),
            tr!(ui, "help.legendWorkspaceDesc"),
        ),
        clean_entry(
            ui,
            symbol(&PROMPT, size, ui.body),
            tr!(ui, "help.legendTerminalTitle"),
            tr!(ui, "help.legendTerminalDesc"),
        ),
        clean_entry(
            ui,
            symbol(&SPLIT, size, ui.accent),
            tr!(ui, "help.legendSplitTitle"),
            tr!(ui, "help.legendSplitDesc"),
        ),
        clean_entry(
            ui,
            symbol(&INBOX, size, ui.body),
            tr!(ui, "help.legendFilesTitle"),
            tr!(ui, "help.legendFilesDesc"),
        ),
        clean_entry(
            ui,
            symbol(&PLUS, size, ui.accent),
            tr!(ui, "help.legendAddTitle"),
            tr!(ui, "help.legendAddDesc"),
        ),
    ];

    let legend = section(
        ui,
        "help-card-legend",
        tr!(ui, "help.legendTitle"),
        None,
        col()
            .w_full()
            .child(legend_subgroup(
                ui,
                "help-legend-network",
                tr!(ui, "help.legendNetworkGroup"),
                net_items,
                two_col,
                false,
            ))
            .child(legend_subgroup(
                ui,
                "help-legend-routes",
                tr!(ui, "help.legendRoutesGroup"),
                route_items,
                two_col,
                true,
            ))
            .child(legend_subgroup(
                ui,
                "help-legend-status",
                tr!(ui, "help.legendStatusGroup"),
                status_items,
                two_col,
                true,
            ))
            .child(legend_subgroup(
                ui,
                "help-legend-objects",
                tr!(ui, "help.legendObjectsGroup"),
                object_items,
                two_col,
                true,
            )),
    );

    // 3. Basics & commands (tight, scannable, human prose).
    let basics = section(
        ui,
        "help-card-philosophy",
        tr!(ui, "help.philosophyTitle"),
        None,
        col()
            .w_full()
            .child(note_row(
                ui,
                tr!(ui, "help.dualPlaneTitle"),
                tr!(ui, "help.dualPlaneBody"),
                false,
            ))
            .child(note_row(
                ui,
                tr!(ui, "help.hierarchyTitle"),
                tr!(ui, "help.hierarchyBody"),
                true,
            ))
            .child(note_row(
                ui,
                tr!(ui, "help.desktopAlertsTitle"),
                tr!(ui, "help.desktopAlertsBody"),
                true,
            ))
            .child(note_row(
                ui,
                tr!(ui, "help.cliToolsTitle"),
                tr!(ui, "help.cliToolsBody"),
                true,
            )),
    );

    col()
        .key("help-guide")
        .w_full()
        .gap(20.)
        .pb(20.)
        .child(
            col()
                .w_full()
                .gap(3.)
                .child(
                    text(tr!(ui, "settings.help"))
                        .font(label_font(19., 650.))
                        .color(ui.foreground),
                )
                .child(
                    text(tr!(ui, "help.subtitle"))
                        .font(label_font(12.5, 460.))
                        .color(ui.muted)
                        .w_full()
                        .wrap_anywhere(),
                ),
        )
        .child(principles)
        .child(legend)
        .child(basics)
}
