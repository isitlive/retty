use super::*;
use crate::core::permissions::{PermissionId, PermissionPlatform, PermissionStatus};
use crate::permissions::item_path_display;

fn badge(label: impl Into<String>, ink: rune::Color, bg: rune::Color) -> El {
    row()
        .shrink_by(0.)
        .h(24.)
        .px(10.)
        .center()
        .radius(12.)
        .fill(bg)
        .child(
            text(label.into())
                .font(label_font(12., 600.))
                .color(ink)
                .nowrap(),
        )
}

fn status_badge(ui: &Ui, status: PermissionStatus) -> El {
    match status {
        PermissionStatus::Granted => badge(
            tr!(ui, "permissions.statusGranted"),
            ui.online,
            ui.online.alpha(0.14),
        ),
        PermissionStatus::CoveredByFullDisk => badge(
            tr!(ui, "permissions.statusCovered"),
            ui.online,
            ui.online.alpha(0.14),
        ),
        PermissionStatus::Checking => row()
            .shrink_by(0.)
            .h(24.)
            .px(9.)
            .gap(6.)
            .center()
            .radius(12.)
            .fill(ui.accent.alpha(0.14))
            .child(working_indicator(ui, 13.))
            .child(
                text(tr!(ui, "permissions.statusChecking"))
                    .font(label_font(12., 600.))
                    .color(ui.accent)
                    .nowrap(),
            ),
        PermissionStatus::Denied => badge(
            tr!(ui, "permissions.statusDenied"),
            ui.danger,
            ui.danger.alpha(0.14),
        ),
        PermissionStatus::NeedsSettings => badge(
            tr!(ui, "permissions.statusNeedsSettings"),
            ui.warning,
            ui.warning.alpha(0.15),
        ),
        PermissionStatus::NotChecked => badge(
            tr!(ui, "permissions.statusPending"),
            ui.muted,
            ui.foreground.alpha(0.07),
        ),
        PermissionStatus::OptionalManaged => badge(
            tr!(ui, "permissions.statusSystemManaged"),
            ui.muted,
            ui.foreground.alpha(0.07),
        ),
        PermissionStatus::Unavailable => badge(
            tr!(ui, "permissions.statusUnavailable"),
            ui.muted,
            ui.foreground.alpha(0.07),
        ),
    }
}

fn leading_icon(ui: &Ui, id: PermissionId, status: PermissionStatus) -> El {
    let inner = match status {
        PermissionStatus::Checking => working_indicator(ui, 18.),
        PermissionStatus::Granted | PermissionStatus::CoveredByFullDisk => {
            symbol(&CHECK_CIRCLE, 19., ui.online)
        }
        PermissionStatus::Denied => symbol(&ALERT, 19., ui.danger),
        PermissionStatus::Unavailable => symbol(&CHECK_CIRCLE, 19., ui.muted),
        _ => match id {
            PermissionId::FullDiskAccess => symbol(&HARD_DRIVE, 19., ui.accent),
            PermissionId::LocalNetwork => symbol(&GLOBE, 19., ui.muted),
            _ => symbol(&FOLDER_OPEN, 19., ui.muted),
        },
    };
    row().size(24., 24.).center().shrink_by(0.).child(inner)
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
    let fill = if granted {
        ui.online.alpha(if ui.dark { 0.08 } else { 0.07 })
    } else {
        ui.accent.alpha(if ui.dark { 0.09 } else { 0.06 })
    };
    let border = if granted {
        ui.online.alpha(0.32)
    } else {
        ui.accent.alpha(0.34)
    };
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
                        .font(label_font(14.5, 650.))
                        .color(ui.foreground),
                )
                .child(badge(
                    tr!(ui, "permissions.recommended"),
                    if granted { ui.online } else { ui.accent },
                    if granted {
                        ui.online.alpha(0.14)
                    } else {
                        ui.accent.alpha(0.16)
                    },
                )),
        )
        .children((!narrow).then(|| status_badge(ui, status)));

    let mut actions = row().w_full().center_y().gap(8.).flex_wrap().child(
        text_button(
            ui,
            "perm-action-full-disk-access",
            if granted {
                tr!(ui, "permissions.openSettings")
            } else {
                tr!(ui, "permissions.openFullDiskSettings")
            },
            false,
            |s, _| s.request_permission(PermissionId::FullDiskAccess),
        )
        .h(32.)
        .px(12.)
        .border(
            1.,
            if granted {
                ui.border
            } else {
                ui.accent.alpha(0.5)
            },
        ),
    );
    if !granted {
        actions = actions.child(
            text_button(
                ui,
                "perm-reveal-app",
                tr!(ui, "permissions.revealApp"),
                false,
                |s, tx| s.reveal_app_bundle(tx),
            )
            .h(32.)
            .px(12.)
            .border(1., ui.border),
        );
    }

    let mut card = col()
        .key("perm-card-full-disk-access")
        .w_full()
        .px(16.)
        .py(14.)
        .gap(10.)
        .radius(12.)
        .fill(fill)
        .border(1., border)
        .child(title_row);
    if narrow {
        card = card.child(row().w_full().child(status_badge(ui, status)));
    }
    card.child(
        text(tr!(ui, "permissions.fullDiskDesc"))
            .font(label_font(13., 480.))
            .color(ui.body)
            .w_full()
            .wrap_anywhere(),
    )
    .child(
        text(tr!(ui, "permissions.fullDiskHint"))
            .font(label_font(12., 460.))
            .color(ui.muted)
            .w_full()
            .wrap_anywhere(),
    )
    .child(actions)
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
    let mut header = row().w_full().center_y().gap(8.).flex_wrap().child(
        text(title)
            .font(label_font(13.5, 620.))
            .color(ui.foreground),
    );
    if let Some(path) = path {
        header = header.child(
            text(path)
                .font(label_font(12., 480.).mono())
                .color(ui.muted)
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
            .h(30.)
            .px(12.),
        ),
        PermissionStatus::Denied | PermissionStatus::NeedsSettings => Some(
            text_button(
                ui,
                format!("perm-action-{}", id.key()),
                tr!(ui, "permissions.openSettings"),
                false,
                move |s, _| s.request_permission(id),
            )
            .h(30.)
            .px(12.),
        ),
        _ => None,
    };

    let info = col().min_w(0.).grow(1.).gap(3.).child(header).child(
        text(desc)
            .font(label_font(12., 460.))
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
            .pl(34.)
            .center_y()
            .gap(8.)
            .flex_wrap()
            .child(status_badge(ui, status));
        if let Some(btn) = action {
            controls = controls.child(btn);
        }
        col()
            .key(format!("perm-row-{}", id.key()))
            .w_full()
            .px(14.)
            .py(12.)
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
            .gap(10.)
            .child(status_badge(ui, status));
        if let Some(btn) = action {
            right = right.child(btn);
        }
        row()
            .key(format!("perm-row-{}", id.key()))
            .w_full()
            .px(16.)
            .py(13.)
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
                        .font(label_font(13.5, 620.))
                        .color(ui.foreground),
                )
                .child(badge(
                    tr!(ui, "permissions.lanBadge"),
                    ui.muted,
                    ui.foreground.alpha(0.07),
                )),
        )
        .child(
            text(tr!(ui, "permissions.localNetworkDesc"))
                .font(label_font(12., 460.))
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
    .h(30.)
    .px(12.);

    if narrow {
        col()
            .key("perm-card-local-network")
            .w_full()
            .px(14.)
            .py(12.)
            .gap(8.)
            .radius(12.)
            .fill(ui.field_bg)
            .border(1., ui.border)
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
                    .pl(34.)
                    .center_y()
                    .gap(8.)
                    .flex_wrap()
                    .child(status_badge(ui, status))
                    .child(open_btn),
            )
    } else {
        row()
            .key("perm-card-local-network")
            .w_full()
            .px(16.)
            .py(13.)
            .center_y()
            .gap(12.)
            .radius(12.)
            .fill(ui.field_bg)
            .border(1., ui.border)
            .child(leading_icon(ui, PermissionId::LocalNetwork, status))
            .child(info)
            .child(
                row()
                    .shrink_by(0.)
                    .center_y()
                    .gap(10.)
                    .child(status_badge(ui, status))
                    .child(open_btn),
            )
    }
}

pub(in crate::ui::forms) fn surface(ui: &Ui, state: &AppState, onboarding: bool) -> El {
    let core = &state.permissions.core;
    let platform = core.platform();
    let ready = core.is_ready();
    let busy = core.busy();
    let pending = core.pending_count();
    let chrome = ui.panel.chrome;
    let width = ui.panel.width - chrome.leading - chrome.trailing;
    let compact = width < 640.;
    let narrow = ui.panel.width < 640.;

    let title = if onboarding {
        tr!(ui, "permissions.onboardingTitle")
    } else {
        tr!(ui, "permissions.title")
    };
    let summary_pill = if ready {
        badge(
            tr!(ui, "permissions.readyPill"),
            ui.online,
            ui.online.alpha(0.14),
        )
    } else {
        badge(
            tr!(ui, "permissions.pendingPill", count = pending),
            ui.warning,
            ui.warning.alpha(0.15),
        )
    };

    let mut top = row()
        .key("permissions-heading")
        .w_full()
        .h(56.)
        .shrink_by(0.)
        .center_y()
        .window_drag()
        .preserve_focus_on_press(true)
        .pl(chrome.leading + if compact { 12. } else { 26. })
        .pr(chrome.trailing + 14.)
        .gap(12.)
        .border_sides([0., 0., 1., 0.], ui.border)
        .child(symbol(&SHIELD_CHECK, 18., ui.accent))
        .child(
            text(title)
                .font(label_font(15., 650.))
                .color(ui.foreground)
                .min_w(0.)
                .truncate_fade(),
        );
    if !compact {
        top = top.child(summary_pill);
    }
    top = top
        .child(el().grow(1.))
        .children((!compact).then(|| {
            text("Esc")
                .font(label_font(12., 460.).mono())
                .color(ui.muted)
        }))
        .child(glyph_button(
            ui,
            "close-panel",
            tr!(ui, "form.close"),
            &CLOSE,
            |s, _| s.dismiss_panel(),
        ));

    let intro = col()
        .w_full()
        .gap(6.)
        .child(
            text(if onboarding {
                tr!(ui, "permissions.heroTitle")
            } else {
                tr!(ui, "permissions.settingsHeroTitle")
            })
            .font(label_font(19., 650.))
            .color(ui.foreground)
            .w_full()
            .wrap_anywhere(),
        )
        .child(
            text(if platform == PermissionPlatform::MacOs {
                tr!(ui, "permissions.heroSubtitleMac")
            } else {
                tr!(ui, "permissions.heroSubtitleOther")
            })
            .font(label_font(13., 480.))
            .color(ui.muted)
            .w_full()
            .wrap_anywhere(),
        );

    let mut content = col().w_full().gap(16.).child(intro);
    if platform == PermissionPlatform::MacOs {
        let fda_status = core.effective_status(PermissionId::FullDiskAccess);
        content = content.child(full_disk_card(ui, fda_status, narrow));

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
            .gap(10.)
            .flex_wrap()
            .child(
                text(tr!(ui, "permissions.foldersHeading"))
                    .font(label_font(14., 650.))
                    .color(ui.foreground),
            )
            .child(
                text(tr!(
                    ui,
                    "permissions.foldersProgress",
                    done = satisfied_count,
                    total = folders.len()
                ))
                .font(label_font(12.5, 500.))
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
                    !onboarding
                        && fda_status != PermissionStatus::Granted
                        && !requestable.is_empty(),
                    |s, _| s.request_all_folder_permissions(),
                )
                .h(30.)
                .px(12.),
            );
        }

        let mut folder_list = col()
            .key("perm-folders-list")
            .w_full()
            .radius(12.)
            .fill(ui.field_bg)
            .border(1., ui.border);
        for (idx, id) in folders.into_iter().enumerate() {
            if idx > 0 {
                folder_list = folder_list.child(divider(ui));
            }
            folder_list =
                folder_list.child(folder_row(ui, state, id, core.effective_status(id), narrow));
        }

        content = content
            .child(
                col()
                    .w_full()
                    .gap(8.)
                    .child(folder_header)
                    .child(folder_list),
            )
            .child(local_network_card(
                ui,
                core.effective_status(PermissionId::LocalNetwork),
                narrow,
            ));
    } else {
        let mut dir_list = col()
            .key("perm-folders-list")
            .w_full()
            .radius(12.)
            .fill(ui.field_bg)
            .border(1., ui.border);
        let items = core.items();
        for (idx, (id, status)) in items.into_iter().enumerate() {
            if idx > 0 {
                dir_list = dir_list.child(divider(ui));
            }
            dir_list = dir_list.child(folder_row(ui, state, id, status, narrow));
        }
        content = content.child(dir_list);
    }

    let max_width = 760.;
    let margin = ((ui.panel.width - max_width) * 0.5).max(if narrow { 18. } else { 36. });

    let scroller = col()
        .key("permissions-scroll")
        .scroll(rune::ScrollSpec::default())
        .grow(1.)
        .min_h(0.)
        .w_full()
        .px(margin)
        .pt(if ui.panel.short { 14. } else { 28. })
        .pb(24.)
        .child(content);

    let recheck_btn = text_button(
        ui,
        "perm-recheck",
        if busy {
            tr!(ui, "permissions.rechecking")
        } else {
            tr!(ui, "permissions.recheck")
        },
        false,
        |s, _| s.recheck_permissions(),
    );

    let mut footer = row()
        .key("permissions-actions")
        .w_full()
        .h(if ui.panel.short { 54. } else { 66. })
        .shrink_by(0.)
        .px(margin)
        .gap(10.)
        .center_y()
        .border_sides([1., 0., 0., 0.], ui.border)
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
            if platform == PermissionPlatform::MacOs && !requestable.is_empty() {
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

    let root = col()
        .key("section-permissions")
        .w_full()
        .h_full()
        .child(top)
        .child(scroller)
        .child(footer);

    full_overlay(ui, state, root)
}
