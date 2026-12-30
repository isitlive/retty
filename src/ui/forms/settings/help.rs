//! Settings → Help / User Guide (`使用说明`):
//! Concise bilingual design reference and live global icon/status legend
//! rendered directly from `src/ui/icons.rs` and `src/ui/tabs.rs` primitives
//! (single source of truth so legends never drift from live UI).

use super::*;
use crate::ui::tabs::{SignalBadge, idle_icon_sized, signal_icon_sized};

fn card(
    ui: &Ui,
    key: &'static str,
    title: &'static str,
    icon: &'static rune::Icon,
    body: El,
) -> El {
    col()
        .key(key)
        .w_full()
        .px(16.)
        .py(14.)
        .gap(10.)
        .radius(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(symbol(icon, 16., ui.accent).shrink_by(0.))
                .child(
                    text(title)
                        .font(label_font(14.5, 650.))
                        .color(ui.foreground)
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                ),
        )
        .child(body)
}

fn bullet(ui: &Ui, heading: &'static str, body: &'static str) -> El {
    col()
        .w_full()
        .gap(3.)
        .child(
            text(heading)
                .font(label_font(13., 620.))
                .color(ui.foreground)
                .w_full()
                .wrap_anywhere(),
        )
        .child(
            text(body)
                .font(label_font(12.5, 450.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        )
}

fn legend_tile(ui: &Ui, glyph: El, title: &'static str, desc: &'static str) -> El {
    row()
        .w_full()
        .px(11.)
        .py(9.)
        .gap(10.)
        .center_y()
        .radius(8.)
        .fill(ui.raised.alpha(if ui.dark { 0.55 } else { 0.92 }))
        .border(1., ui.hairline)
        .child(
            row()
                .size(28., 28.)
                .shrink_by(0.)
                .center()
                .radius(7.)
                .fill(ui.panel_bg)
                .border(1., ui.hairline)
                .child(glyph),
        )
        .child(
            col()
                .min_w(0.)
                .grow(1.)
                .gap(2.)
                .child(
                    text(title)
                        .font(label_font(12.5, 620.))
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

fn legend_grid(key: &'static str, items: Vec<El>, two_col: bool) -> El {
    let mut grid = col().key(key).w_full().gap(8.);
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
            .gap(8.)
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

fn legend_group(
    ui: &Ui,
    key: &'static str,
    title: &'static str,
    items: Vec<El>,
    two_col: bool,
) -> El {
    col()
        .w_full()
        .gap(7.)
        .child(
            text(title)
                .font(label_font(12.5, 640.))
                .color(ui.body)
                .w_full(),
        )
        .child(legend_grid(key, items, two_col))
}

pub(super) fn view(ui: &Ui) -> El {
    let two_col = ui.panel.width >= 620.;

    let philosophy = card(
        ui,
        "help-card-philosophy",
        tr!(ui, "help.philosophyTitle"),
        &GRID,
        col()
            .w_full()
            .gap(10.)
            .child(bullet(
                ui,
                tr!(ui, "help.dualPlaneTitle"),
                tr!(ui, "help.dualPlaneBody"),
            ))
            .child(bullet(
                ui,
                tr!(ui, "help.focusInvariantTitle"),
                tr!(ui, "help.focusInvariantBody"),
            ))
            .child(bullet(
                ui,
                tr!(ui, "help.hierarchyTitle"),
                tr!(ui, "help.hierarchyBody"),
            )),
    );

    let notifications = card(
        ui,
        "help-card-notifications",
        tr!(ui, "help.notificationsTitle"),
        &BELL,
        col()
            .w_full()
            .gap(10.)
            .child(bullet(
                ui,
                tr!(ui, "help.protocolsTitle"),
                tr!(ui, "help.protocolsBody"),
            ))
            .child(bullet(
                ui,
                tr!(ui, "help.desktopAlertsTitle"),
                tr!(ui, "help.desktopAlertsBody"),
            ))
            .child(bullet(
                ui,
                tr!(ui, "help.inAppStatusTitle"),
                tr!(ui, "help.inAppStatusBody"),
            )),
    );

    let organization = card(
        ui,
        "help-card-organization",
        tr!(ui, "help.organizationTitle"),
        &SLIDERS,
        col()
            .w_full()
            .gap(10.)
            .child(bullet(
                ui,
                tr!(ui, "help.controlTabsTitle"),
                tr!(ui, "help.controlTabsBody"),
            ))
            .child(bullet(
                ui,
                tr!(ui, "help.overviewFlowTitle"),
                tr!(ui, "help.overviewFlowBody"),
            ))
            .child(bullet(
                ui,
                tr!(ui, "help.cliToolsTitle"),
                tr!(ui, "help.cliToolsBody"),
            )),
    );

    let net_items = vec![
        legend_tile(
            ui,
            symbol(&NET_DIRECT, 15., ui.muted),
            tr!(ui, "help.legendNetDirectTitle"),
            tr!(ui, "help.legendNetDirectDesc"),
        ),
        legend_tile(
            ui,
            symbol(&NET_PROXY_ENV, 15., ui.online),
            tr!(ui, "help.legendNetEnvTitle"),
            tr!(ui, "help.legendNetEnvDesc"),
        ),
        legend_tile(
            ui,
            symbol(&NET_PROXY_TRANSPARENT, 15., ui.accent),
            tr!(ui, "help.legendNetTransparentTitle"),
            tr!(ui, "help.legendNetTransparentDesc"),
        ),
        legend_tile(
            ui,
            symbol(&NET_PROXY_STALE, 15., ui.warning),
            tr!(ui, "help.legendNetStaleTitle"),
            tr!(ui, "help.legendNetStaleDesc"),
        ),
        legend_tile(
            ui,
            symbol(&PORT_FORWARD, 15., ui.accent),
            tr!(ui, "help.legendPortForwardTitle"),
            tr!(ui, "help.legendPortForwardDesc"),
        ),
        legend_tile(
            ui,
            symbol(&CHANNELS, 15., ui.body),
            tr!(ui, "help.legendChannelsTitle"),
            tr!(ui, "help.legendChannelsDesc"),
        ),
    ];

    let status_items = vec![
        legend_tile(
            ui,
            signal_icon_sized(ui, SignalBadge::Working, "help-legend-working".into(), 16.),
            tr!(ui, "help.legendWorkingTitle"),
            tr!(ui, "help.legendWorkingDesc"),
        ),
        legend_tile(
            ui,
            signal_icon_sized(ui, SignalBadge::Blocked, "help-legend-blocked".into(), 16.),
            tr!(ui, "help.legendBlockedTitle"),
            tr!(ui, "help.legendBlockedDesc"),
        ),
        legend_tile(
            ui,
            signal_icon_sized(ui, SignalBadge::Error, "help-legend-error".into(), 16.),
            tr!(ui, "help.legendErrorTitle"),
            tr!(ui, "help.legendErrorDesc"),
        ),
        legend_tile(
            ui,
            signal_icon_sized(ui, SignalBadge::Done, "help-legend-done".into(), 16.),
            tr!(ui, "help.legendDoneTitle"),
            tr!(ui, "help.legendDoneDesc"),
        ),
        legend_tile(
            ui,
            idle_icon_sized(ui, "help-legend-idle".into(), 16.),
            tr!(ui, "help.legendIdleTitle"),
            tr!(ui, "help.legendIdleDesc"),
        ),
        legend_tile(
            ui,
            row()
                .gap(3.)
                .center_y()
                .child(dot(ui.online))
                .child(dot(ui.warning))
                .child(dot(ui.danger)),
            tr!(ui, "help.badgeMachineTitle"),
            tr!(ui, "help.badgeMachineDesc"),
        ),
    ];

    let object_items = vec![
        legend_tile(
            ui,
            symbol(&LAPTOP, 15., ui.body),
            tr!(ui, "help.legendLocalTitle"),
            tr!(ui, "help.legendLocalDesc"),
        ),
        legend_tile(
            ui,
            symbol(&SERVER, 15., ui.body),
            tr!(ui, "help.legendServerTitle"),
            tr!(ui, "help.legendServerDesc"),
        ),
        legend_tile(
            ui,
            symbol(&FOLDER_OPEN, 15., ui.accent),
            tr!(ui, "help.legendWorkspaceTitle"),
            tr!(ui, "help.legendWorkspaceDesc"),
        ),
        legend_tile(
            ui,
            symbol(&PROMPT, 15., ui.body),
            tr!(ui, "help.legendTerminalTitle"),
            tr!(ui, "help.legendTerminalDesc"),
        ),
        legend_tile(
            ui,
            symbol(&SPLIT, 15., ui.accent),
            tr!(ui, "help.legendSplitTitle"),
            tr!(ui, "help.legendSplitDesc"),
        ),
        legend_tile(
            ui,
            symbol(&DOCUMENT, 15., ui.accent),
            tr!(ui, "help.legendCanvasTitle"),
            tr!(ui, "help.legendCanvasDesc"),
        ),
        legend_tile(
            ui,
            symbol(&INBOX, 15., ui.body),
            tr!(ui, "help.legendFilesTitle"),
            tr!(ui, "help.legendFilesDesc"),
        ),
        legend_tile(
            ui,
            symbol(&PLUS, 15., ui.accent),
            tr!(ui, "help.legendAddTitle"),
            tr!(ui, "help.legendAddDesc"),
        ),
    ];

    let legend = card(
        ui,
        "help-card-legend",
        tr!(ui, "help.legendTitle"),
        &BOOK_OPEN,
        col()
            .w_full()
            .gap(14.)
            .child(legend_group(
                ui,
                "help-legend-network",
                tr!(ui, "help.legendNetworkGroup"),
                net_items,
                two_col,
            ))
            .child(legend_group(
                ui,
                "help-legend-status",
                tr!(ui, "help.legendStatusGroup"),
                status_items,
                two_col,
            ))
            .child(legend_group(
                ui,
                "help-legend-objects",
                tr!(ui, "help.legendObjectsGroup"),
                object_items,
                two_col,
            )),
    );

    let docs_btn = text_button(
        ui,
        "help-open-docs",
        tr!(ui, "menu.docs"),
        false,
        |s, tx| s.open_docs_url(tx),
    )
    .h(30.)
    .px(12.);

    col()
        .key("help-guide")
        .w_full()
        .gap(16.)
        .pb(16.)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.)
                .child(
                    col()
                        .min_w(0.)
                        .grow(1.)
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
                .child(docs_btn),
        )
        .child(philosophy)
        .child(notifications)
        .child(organization)
        .child(legend)
}
