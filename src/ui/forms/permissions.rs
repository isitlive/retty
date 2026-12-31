//! macOS-exclusive System Permissions surface (`Settings → 系统权限` & first-launch onboarding).
//!
//! Styled directly in Retty's unified Settings aesthetic (`19 pt / 650` lead header,
//! `radius(10.)` `ui.field_bg` + `ui.border` cards, `ui.hairline` internal dividers,
//! calm `7px` status dots, and quiet ghost actions).

use super::*;
use crate::core::permissions::{PermissionId, PermissionStatus};
use crate::permissions::item_path_display;

fn status_indicator(ui: &Ui, status: PermissionStatus) -> El {
    match status {
        PermissionStatus::Checking => row()
            .shrink_by(0.)
            .center_y()
            .gap(6.)
            .child(working_indicator(ui, 12.5))
            .child(
                text(tr!(ui, "permissions.statusChecking"))
                    .font(label_font(12., 580.))
                    .color(ui.accent)
                    .nowrap(),
            ),
        _ => {
            let (label, tone) = match status {
                PermissionStatus::Granted => (tr!(ui, "permissions.statusGranted"), ui.online),
                PermissionStatus::CoveredByFullDisk => {
                    (tr!(ui, "permissions.statusCovered"), ui.online)
                }
                PermissionStatus::Denied => (tr!(ui, "permissions.statusDenied"), ui.danger),
                PermissionStatus::NeedsSettings => {
                    (tr!(ui, "permissions.statusNeedsSettings"), ui.warning)
                }
                PermissionStatus::NotChecked => (tr!(ui, "permissions.statusPending"), ui.muted),
                PermissionStatus::OptionalManaged => {
                    (tr!(ui, "permissions.statusSystemManaged"), ui.muted)
                }
                PermissionStatus::Unavailable => {
                    (tr!(ui, "permissions.statusUnavailable"), ui.muted)
                }
                PermissionStatus::Checking => unreachable!(),
            };
            row()
                .shrink_by(0.)
                .center_y()
                .gap(6.)
                .child(el().size(7., 7.).shrink_by(0.).radius(3.5).fill(tone))
                .child(text(label).font(label_font(12., 560.)).color(tone).nowrap())
        }
    }
}

fn ghost_action(
    ui: &Ui,
    key: impl Into<String>,
    label: &'static str,
    icon: &'static rune::Icon,
    accent: bool,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let tone = if accent { ui.accent } else { ui.muted };
    let text_tone = if accent { ui.accent } else { ui.body };
    button(ui, row())
        .key(key.into())
        .role("button")
        .label(label)
        .h(30.)
        .px(10.)
        .gap(6.)
        .center_y()
        .shrink_by(0.)
        .radius(7.)
        .fill(if accent {
            ui.accent.alpha(0.12)
        } else {
            rune::Color::TRANSPARENT
        })
        .border(
            1.,
            if accent {
                ui.accent.alpha(0.35)
            } else {
                ui.hairline
            },
        )
        .hover(if accent {
            ui.accent.alpha(0.18)
        } else {
            ui.foreground.alpha(0.06)
        })
        .on_press(on_press)
        .child(symbol(icon, 13.5, tone).shrink_by(0.))
        .child(
            text(label)
                .font(label_font(12., 580.))
                .color(text_tone)
                .nowrap(),
        )
}

fn subtle_tag(label: &'static str, tone: rune::Color) -> El {
    row()
        .shrink_by(0.)
        .h(20.)
        .px(7.)
        .center()
        .radius(5.)
        .fill(tone.alpha(0.12))
        .border(1., tone.alpha(0.24))
        .child(text(label).font(label_font(11., 600.)).color(tone).nowrap())
}

fn leading_icon(ui: &Ui, id: PermissionId, status: PermissionStatus) -> El {
    let inner = match status {
        PermissionStatus::Checking => working_indicator(ui, 16.),
        PermissionStatus::Granted | PermissionStatus::CoveredByFullDisk => {
            symbol(&CHECK_CIRCLE, 16., ui.online)
        }
        PermissionStatus::Denied => symbol(&ALERT, 16., ui.danger),
        _ => match id {
            PermissionId::FullDiskAccess => symbol(&HARD_DRIVE, 16., ui.accent),
            PermissionId::LocalNetwork => symbol(&GLOBE, 16., ui.muted),
            _ => symbol(&FOLDER_OPEN, 16., ui.muted),
        },
    };
    row()
        .size(28., 28.)
        .center()
        .shrink_by(0.)
        .radius(7.)
        .fill(ui.foreground.alpha(0.04))
        .child(inner)
}

fn item_copy(ui: &Ui, id: PermissionId, status: PermissionStatus) -> (&'static str, &'static str) {
    match id {
        PermissionId::FullDiskAccess => (
            tr!(ui, "permissions.fullDiskTitle"),
            tr!(ui, "permissions.fullDiskDesc"),
        ),
        PermissionId::Desktop => (
            tr!(ui, "permissions.desktopTitle"),
            if status == PermissionStatus::Denied {
                tr!(ui, "permissions.deniedFolderHelp")
            } else {
                tr!(ui, "permissions.desktopDesc")
            },
        ),
        PermissionId::Documents => (
            tr!(ui, "permissions.documentsTitle"),
            if status == PermissionStatus::Denied {
                tr!(ui, "permissions.deniedFolderHelp")
            } else {
                tr!(ui, "permissions.documentsDesc")
            },
        ),
        PermissionId::Downloads => (
            tr!(ui, "permissions.downloadsTitle"),
            if status == PermissionStatus::Denied {
                tr!(ui, "permissions.deniedFolderHelp")
            } else {
                tr!(ui, "permissions.downloadsDesc")
            },
        ),
        PermissionId::LocalNetwork => (
            tr!(ui, "permissions.localNetworkTitle"),
            tr!(ui, "permissions.localNetworkDesc"),
        ),
        PermissionId::ConfigDir => (
            tr!(ui, "permissions.configDirTitle"),
            tr!(ui, "permissions.configDirDesc"),
        ),
        PermissionId::SshDir => (
            tr!(ui, "permissions.sshDirTitle"),
            if status == PermissionStatus::Unavailable {
                tr!(ui, "permissions.sshDirMissing")
            } else {
                tr!(ui, "permissions.sshDirDesc")
            },
        ),
    }
}

fn full_disk_card(ui: &Ui, status: PermissionStatus, narrow: bool) -> El {
    let granted = status == PermissionStatus::Granted;
    let title_row = row()
        .w_full()
        .center_y()
        .gap(10.)
        .child(leading_icon(ui, PermissionId::FullDiskAccess, status))
        .child(
            row()
                .min_w(0.)
                .grow(1.)
                .center_y()
                .gap(8.)
                .flex_wrap()
                .child(
                    text(tr!(ui, "permissions.fullDiskTitle"))
                        .font(label_font(13.5, 640.))
                        .color(ui.foreground),
                )
                .child(subtle_tag(
                    tr!(ui, "permissions.recommended"),
                    if granted { ui.online } else { ui.accent },
                )),
        )
        .children((!narrow).then(|| status_indicator(ui, status)));

    let mut actions = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(ghost_action(
            ui,
            "perm-action-full-disk-access",
            if granted {
                tr!(ui, "permissions.openSettings")
            } else {
                tr!(ui, "permissions.openFullDiskSettings")
            },
            &SHIELD_CHECK,
            !granted,
            |s, _| s.request_permission(PermissionId::FullDiskAccess),
        ));
    if !granted {
        actions = actions.child(ghost_action(
            ui,
            "perm-reveal-app",
            tr!(ui, "permissions.revealApp"),
            &FOLDER_OPEN,
            false,
            |s, tx| s.reveal_app_bundle(tx),
        ));
    }

    let mut body = col().w_full().px(14.).py(13.).gap(8.).child(title_row);
    if narrow {
        body = body.child(row().w_full().pl(38.).child(status_indicator(ui, status)));
    }
    body = body
        .child(
            text(tr!(ui, "permissions.fullDiskDesc"))
                .font(label_font(12.5, 470.))
                .color(ui.body)
                .w_full()
                .wrap_anywhere(),
        )
        .child(
            text(tr!(ui, "permissions.fullDiskHint"))
                .font(label_font(12., 450.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        );

    col()
        .key("perm-card-full-disk-access")
        .w_full()
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(
            1.,
            if granted {
                ui.online.alpha(0.28)
            } else {
                ui.border
            },
        )
        .child(body)
        .child(
            row()
                .w_full()
                .px(14.)
                .py(10.)
                .border_sides([1., 0., 0., 0.], ui.hairline)
                .child(actions),
        )
}

fn folder_row(
    ui: &Ui,
    state: &AppState,
    id: PermissionId,
    status: PermissionStatus,
    narrow: bool,
) -> El {
    let (title, desc) = item_copy(ui, id, status);
    let path = item_path_display(id, state.config.download_dir.as_deref());
    let mut header = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(text(title).font(label_font(13., 600.)).color(ui.foreground));
    if let Some(path) = path {
        header = header.child(
            text(path)
                .font(label_font(11.5, 460.).mono())
                .color(ui.faint)
                .min_w(0.)
                .truncate_fade(),
        );
    }

    let action = match status {
        PermissionStatus::NotChecked => Some(
            text_button(
                ui,
                format!("perm-action-{}", id.key()),
                tr!(ui, "permissions.grant"),
                false,
                move |s, _| s.request_permission(id),
            )
            .h(28.)
            .px(11.),
        ),
        PermissionStatus::Denied | PermissionStatus::NeedsSettings => Some(
            text_button(
                ui,
                format!("perm-action-{}", id.key()),
                tr!(ui, "permissions.openSettings"),
                false,
                move |s, _| s.request_permission(id),
            )
            .h(28.)
            .px(11.),
        ),
        _ => None,
    };

    let info = col().min_w(0.).grow(1.).gap(3.).child(header).child(
        text(desc)
            .font(label_font(12., 450.))
            .color(if status == PermissionStatus::Denied {
                ui.danger
            } else {
                ui.muted
            })
            .w_full()
            .wrap_anywhere(),
    );

    if narrow {
        let mut controls = row()
            .w_full()
            .pl(38.)
            .center_y()
            .gap(10.)
            .flex_wrap()
            .child(status_indicator(ui, status));
        if let Some(btn) = action {
            controls = controls.child(btn);
        }
        col()
            .key(format!("perm-row-{}", id.key()))
            .w_full()
            .px(14.)
            .py(11.)
            .gap(8.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.)
                    .child(leading_icon(ui, id, status))
                    .child(info),
            )
            .child(controls)
    } else {
        let mut right = row()
            .shrink_by(0.)
            .center_y()
            .gap(12.)
            .child(status_indicator(ui, status));
        if let Some(btn) = action {
            right = right.child(btn);
        }
        row()
            .key(format!("perm-row-{}", id.key()))
            .w_full()
            .px(14.)
            .py(12.)
            .center_y()
            .gap(12.)
            .child(leading_icon(ui, id, status))
            .child(info)
            .child(right)
    }
}

fn local_network_card(ui: &Ui, status: PermissionStatus, narrow: bool) -> El {
    let info = col()
        .min_w(0.)
        .grow(1.)
        .gap(3.)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .flex_wrap()
                .child(
                    text(tr!(ui, "permissions.localNetworkTitle"))
                        .font(label_font(13., 600.))
                        .color(ui.foreground),
                )
                .child(subtle_tag(tr!(ui, "permissions.lanBadge"), ui.muted)),
        )
        .child(
            text(tr!(ui, "permissions.localNetworkDesc"))
                .font(label_font(12., 450.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        );
    let open_btn = text_button(
        ui,
        "perm-action-local-network",
        tr!(ui, "permissions.openSettings"),
        false,
        |s, _| s.request_permission(PermissionId::LocalNetwork),
    )
    .h(28.)
    .px(11.);

    let inner = if narrow {
        col()
            .w_full()
            .px(14.)
            .py(12.)
            .gap(8.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.)
                    .child(leading_icon(ui, PermissionId::LocalNetwork, status))
                    .child(info),
            )
            .child(
                row()
                    .w_full()
                    .pl(38.)
                    .center_y()
                    .gap(10.)
                    .flex_wrap()
                    .child(status_indicator(ui, status))
                    .child(open_btn),
            )
    } else {
        row()
            .w_full()
            .px(14.)
            .py(12.)
            .center_y()
            .gap(12.)
            .child(leading_icon(ui, PermissionId::LocalNetwork, status))
            .child(info)
            .child(
                row()
                    .shrink_by(0.)
                    .center_y()
                    .gap(12.)
                    .child(status_indicator(ui, status))
                    .child(open_btn),
            )
    };
    col()
        .key("perm-card-local-network")
        .w_full()
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(inner)
}

fn permissions_body(ui: &Ui, state: &AppState, onboarding: bool, narrow: bool) -> El {
    let core = &state.permissions.core;
    let fda_status = core.effective_status(PermissionId::FullDiskAccess);
    let folders = [
        PermissionId::Desktop,
        PermissionId::Documents,
        PermissionId::Downloads,
    ];
    let satisfied_count = folders
        .iter()
        .filter(|&&id| core.effective_status(id).is_satisfied())
        .count();
    let requestable = core.requestable_folders();

    let mut folder_header = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(symbol(&FOLDER_OPEN, 14., ui.accent).shrink_by(0.))
        .child(
            text(tr!(ui, "permissions.foldersHeading"))
                .font(label_font(13., 620.))
                .color(ui.foreground),
        )
        .child(
            text(tr!(
                ui,
                "permissions.foldersProgress",
                done = satisfied_count,
                total = folders.len()
            ))
            .font(label_font(12., 500.))
            .color(if satisfied_count == folders.len() {
                ui.online
            } else {
                ui.muted
            }),
        )
        .child(el().grow(1.));
    if satisfied_count < folders.len() && (!onboarding || requestable.is_empty()) {
        folder_header = folder_header.child(
            text_button(
                ui,
                "perm-request-all-folders",
                if requestable.is_empty() {
                    tr!(ui, "permissions.openFilesSettings")
                } else {
                    tr!(ui, "permissions.grantAllFolders")
                },
                !onboarding && fda_status != PermissionStatus::Granted && !requestable.is_empty(),
                |s, _| s.request_all_folder_permissions(),
            )
            .h(28.)
            .px(11.),
        );
    }

    let mut folder_list = col()
        .key("perm-folders-list")
        .w_full()
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(1., ui.border);
    for (idx, id) in folders.into_iter().enumerate() {
        if idx > 0 {
            folder_list = folder_list.child(el().w_full().h(1.).fill(ui.hairline));
        }
        folder_list =
            folder_list.child(folder_row(ui, state, id, core.effective_status(id), narrow));
    }

    let network_section = col()
        .w_full()
        .gap(7.)
        .child(
            row()
                .w_full()
                .h(24.)
                .pl(2.)
                .gap(7.)
                .center_y()
                .child(symbol(&GLOBE, 14., ui.accent).shrink_by(0.))
                .child(
                    text(tr!(ui, "permissions.localNetworkTitle"))
                        .font(label_font(13., 620.))
                        .color(ui.foreground),
                ),
        )
        .child(local_network_card(
            ui,
            core.effective_status(PermissionId::LocalNetwork),
            narrow,
        ));

    col()
        .w_full()
        .gap(18.)
        .child(
            col()
                .w_full()
                .gap(7.)
                .child(
                    row()
                        .w_full()
                        .h(24.)
                        .pl(2.)
                        .gap(7.)
                        .center_y()
                        .child(symbol(&HARD_DRIVE, 14., ui.accent).shrink_by(0.))
                        .child(
                            text(tr!(ui, "permissions.fullDiskTitle"))
                                .font(label_font(13., 620.))
                                .color(ui.foreground),
                        ),
                )
                .child(full_disk_card(ui, fda_status, narrow)),
        )
        .child(
            col()
                .w_full()
                .gap(7.)
                .child(folder_header)
                .child(folder_list),
        )
        .child(network_section)
}

/// Embedded Settings view (`Settings → 系统权限`, macOS-only).
pub(in crate::ui::forms) fn settings_view(ui: &Ui, state: &AppState) -> El {
    let core = &state.permissions.core;
    let ready = core.is_ready();
    let busy = core.busy();
    let pending = core.pending_count();
    let narrow = ui.panel.width < 560.;

    let status_dot = if ready { ui.online } else { ui.warning };
    let status_summary = if ready {
        tr!(ui, "permissions.readyPill").to_owned()
    } else {
        tr!(ui, "permissions.pendingPill", count = pending)
    };

    let header = col()
        .w_full()
        .gap(6.)
        .child(
            row()
                .w_full()
                .min_h(40.)
                .gap(10.)
                .center_y()
                .flex_wrap()
                .child(
                    text(tr!(ui, "permissions.title"))
                        .font(label_font(19., 650.))
                        .color(ui.foreground)
                        .min_w(160.)
                        .grow(1.)
                        .wrap_anywhere(),
                )
                .child(
                    row()
                        .shrink_by(0.)
                        .center_y()
                        .gap(10.)
                        .child(
                            row()
                                .shrink_by(0.)
                                .center_y()
                                .gap(6.)
                                .child(el().size(7., 7.).radius(3.5).fill(status_dot))
                                .child(
                                    text(status_summary)
                                        .font(label_font(12., 580.))
                                        .color(status_dot)
                                        .nowrap(),
                                ),
                        )
                        .child(ghost_action(
                            ui,
                            "perm-recheck",
                            if busy {
                                tr!(ui, "permissions.rechecking")
                            } else {
                                tr!(ui, "permissions.recheck")
                            },
                            &ROTATE_CCW,
                            false,
                            |s, _| s.recheck_permissions(),
                        )),
                ),
        )
        .child(
            text(tr!(ui, "permissions.heroSubtitleMac"))
                .font(label_font(12.5, 450.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        );

    col()
        .key("section-permissions")
        .w_full()
        .pb(16.)
        .gap(18.)
        .child(header)
        .child(permissions_body(ui, state, false, narrow))
}

/// First-launch macOS onboarding overlay (`Panel::Permissions { onboarding: true }`).
pub(in crate::ui::forms) fn onboarding_surface(ui: &Ui, state: &AppState, onboarding: bool) -> El {
    let core = &state.permissions.core;
    let ready = core.is_ready();
    let busy = core.busy();
    let pending = core.pending_count();
    let chrome = ui.panel.chrome;
    let narrow = ui.panel.width < 640.;

    let status_dot = if ready { ui.online } else { ui.warning };
    let status_summary = if ready {
        tr!(ui, "permissions.readyPill").to_owned()
    } else {
        tr!(ui, "permissions.pendingPill", count = pending)
    };

    let top = row()
        .key("permissions-heading")
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .shrink_by(0.)
        .center_y()
        .window_drag()
        .preserve_focus_on_press(true)
        .pl(chrome.leading + if narrow { 12. } else { 20. })
        .pr(chrome.trailing + 12.)
        .gap(10.)
        .child(symbol(&SHIELD_CHECK, 17., ui.accent))
        .child(
            text(tr!(ui, "permissions.onboardingTitle"))
                .font(label_font(14.5, 650.))
                .color(ui.foreground)
                .min_w(0.)
                .truncate_fade(),
        )
        .child(el().grow(1.))
        .children((!narrow).then(|| {
            row()
                .shrink_by(0.)
                .center_y()
                .gap(6.)
                .mr(6.)
                .child(el().size(7., 7.).radius(3.5).fill(status_dot))
                .child(
                    text(status_summary)
                        .font(label_font(12., 560.))
                        .color(status_dot)
                        .nowrap(),
                )
        }))
        .child(close_button(ui, "close-panel", |s, _| s.dismiss_panel()));

    let intro = col()
        .w_full()
        .gap(5.)
        .child(
            text(tr!(ui, "permissions.heroTitle"))
                .font(label_font(19., 650.))
                .color(ui.foreground)
                .w_full()
                .wrap_anywhere(),
        )
        .child(
            text(tr!(ui, "permissions.heroSubtitleMac"))
                .font(label_font(12.5, 460.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        );

    let max_width = 760.;
    let margin = ((ui.panel.width - max_width) * 0.5).max(if narrow { 18. } else { 36. });

    let scroller = col()
        .key("permissions-scroll")
        .scroll(rune::ScrollSpec::default())
        .grow(1.)
        .min_h(0.)
        .w_full()
        .px(margin)
        .pt(if ui.panel.short { 14. } else { 24. })
        .pb(24.)
        .gap(18.)
        .child(intro)
        .child(permissions_body(ui, state, onboarding, narrow));

    let recheck_btn = ghost_action(
        ui,
        "perm-recheck",
        if busy {
            tr!(ui, "permissions.rechecking")
        } else {
            tr!(ui, "permissions.recheck")
        },
        &ROTATE_CCW,
        false,
        |s, _| s.recheck_permissions(),
    );

    let mut footer = row()
        .key("permissions-actions")
        .w_full()
        .h(if ui.panel.short { 54. } else { 64. })
        .shrink_by(0.)
        .px(margin)
        .gap(10.)
        .center_y()
        .border_sides([1., 0., 0., 0.], ui.hairline)
        .child(recheck_btn)
        .child(el().grow(1.));

    if onboarding {
        if ready {
            footer = footer.child(text_button(
                ui,
                "perm-finish",
                tr!(ui, "permissions.startUsing"),
                true,
                |s, _| s.dismiss_panel(),
            ));
        } else {
            footer = footer.child(text_button(
                ui,
                "perm-skip",
                tr!(ui, "permissions.later"),
                false,
                |s, _| s.dismiss_panel(),
            ));
            let requestable = core.requestable_folders();
            if !requestable.is_empty() {
                footer = footer.child(text_button(
                    ui,
                    "perm-primary-action",
                    tr!(ui, "permissions.grantAllFolders"),
                    true,
                    |s, _| s.request_all_folder_permissions(),
                ));
            } else {
                footer = footer.child(text_button(
                    ui,
                    "perm-finish",
                    tr!(ui, "permissions.startUsing"),
                    true,
                    |s, _| s.dismiss_panel(),
                ));
            }
        }
    } else {
        footer = footer.child(text_button(
            ui,
            "perm-finish",
            tr!(ui, "settings.done"),
            true,
            |s, _| s.dismiss_panel(),
        ));
    }

    let card = col()
        .w_full()
        .min_h(0.)
        .grow(1.)
        .radius(CARD_RADIUS)
        .clip_rounded(CARD_RADIUS)
        .fill(ui.panel_bg)
        .border(1., card_border_color(ui))
        .child(scroller)
        .child(footer);

    let root = col()
        .key("section-permissions")
        .w_full()
        .h_full()
        .fill(ui.bg)
        .child(top)
        .child(
            col()
                .w_full()
                .min_h(0.)
                .grow(1.)
                .px(CARD_PAD_X)
                .pb(CARD_PAD_BOTTOM)
                .child(card),
        );

    full_overlay(ui, root)
}
