use std::path::{Component, PathBuf};

use super::*;

fn quick_path_row(ui: &Ui, inbox: &crate::inbox::Inbox) -> El {
    row()
        .w_full()
        .gap(8.)
        .center_y()
        .child(
            text_input(&inbox.fetch_path, field_font().mono())
                .key("inbox-fetch-input")
                .label(tr!(ui, "inbox.fetch"))
                .placeholder(tr!(ui, "inbox.fetchHint"), ui.muted)
                .single_line()
                .min_w(0.)
                .grow(1.)
                .h(32.)
                .px(10.)
                .py(5.)
                .radius(7.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| &mut s.inbox.fetch_path)
                .on_submit(|s: &mut AppState, _: &mut Tx| {
                    s.submit_inbox_fetch();
                })
                .on_escape(|s: &mut AppState, _: &mut Tx| {
                    s.inbox.path_open = false;
                    s.inbox.fetch_error = None;
                }),
        )
        .child(
            text_button(
                ui,
                "inbox-fetch-submit",
                tr!(ui, "inbox.fetchSubmit"),
                true,
                |s, _| {
                    s.submit_inbox_fetch();
                },
            )
            .h(32.)
            .px(12.),
        )
}

fn breadcrumbs(ui: &Ui, state: &AppState, browser: &crate::inbox::RemoteBrowser) -> El {
    let host = browser.host.clone();
    let full_path = browser.path.to_string_lossy().into_owned();
    let machine = state.config.machine(&host);
    let machine_name = machine
        .map(|m| m.display_name(ui.messages).to_owned())
        .unwrap_or_else(|| host.clone());
    let machine_icon = if machine.is_some_and(|m| m.is_local()) {
        &LAPTOP
    } else {
        &SERVER
    };

    // Build clickable (label, target_path) path segments.
    let mut segments: Vec<(String, PathBuf)> = Vec::new();
    let mut acc = PathBuf::new();
    for comp in browser.path.components() {
        match comp {
            Component::RootDir => {
                acc.push(comp.as_os_str());
            }
            Component::Normal(seg) => {
                acc.push(seg);
                segments.push((seg.to_string_lossy().into_owned(), acc.clone()));
            }
            _ => {
                acc.push(comp.as_os_str());
            }
        }
    }

    let root_host = host.clone();
    let mut bar = row()
        .key("remote-current-path")
        .help(full_path)
        .min_w(0.)
        .grow(1.)
        .h(30.)
        .px(6.)
        .gap(2.)
        .center_y()
        .radius(7.)
        .fill(ui.field_bg)
        .border(1., ui.hairline)
        .scroll_x()
        .scroll_fade(rune::ScrollFade::feather(10.))
        .child(
            button(ui, row())
                .key("remote-crumb-root")
                .role("button")
                .label(machine_name.clone())
                .h(22.)
                .px(6.)
                .gap(5.)
                .shrink_by(0.)
                .center_y()
                .radius(5.)
                .on_press(move |s: &mut AppState| {
                    s.browse_remote_dir(&root_host, Some(PathBuf::from("/")));
                })
                .child(symbol(machine_icon, 13., ui.muted))
                .child(
                    text(machine_name)
                        .font(label_font(12., 580.))
                        .color(if segments.is_empty() {
                            ui.foreground
                        } else {
                            ui.muted
                        })
                        .nowrap(),
                ),
        );

    let total = segments.len();
    let skip_middle = total > 4;
    for (idx, (name, target)) in segments.into_iter().enumerate() {
        if skip_middle && idx > 0 && idx < total - 2 {
            if idx == 1 {
                bar = bar
                    .child(symbol(&RIGHT, 11., ui.faint).shrink_by(0.))
                    .child(text("…").font(label_font(12., 500.)).color(ui.muted).px(4.));
            }
            continue;
        }
        let is_last = idx + 1 == total;
        bar = bar.child(symbol(&RIGHT, 11., ui.faint).shrink_by(0.));
        if is_last {
            bar = bar.child(
                row().h(22.).px(5.).shrink_by(0.).center_y().child(
                    text(name)
                        .font(label_font(12., 620.))
                        .color(ui.foreground)
                        .nowrap(),
                ),
            );
        } else {
            let h = host.clone();
            bar = bar.child(
                button(ui, row())
                    .key(format!("remote-crumb-{idx}"))
                    .role("button")
                    .label(name.clone())
                    .h(22.)
                    .px(5.)
                    .shrink_by(0.)
                    .center_y()
                    .radius(5.)
                    .on_press(move |s: &mut AppState| {
                        s.browse_remote_dir(&h, Some(target.clone()));
                    })
                    .child(
                        text(name)
                            .font(label_font(12., 500.))
                            .color(ui.muted)
                            .nowrap(),
                    ),
            );
        }
    }
    bar
}

fn entry_row(
    ui: &Ui,
    browser: &crate::inbox::RemoteBrowser,
    idx: usize,
    item: &retty_daemon::DirEntryInfo,
    show_kind: bool,
) -> El {
    let host = browser.host.clone();
    let path = browser.path.join(&item.name);
    let title = text(item.name.clone())
        .font(label_font(13., if item.is_dir { 560. } else { 490. }))
        .color(ui.foreground)
        .grow(1.)
        .min_w(0.)
        .truncate_fade();

    if item.is_dir {
        let mut line = button(ui, row())
            .key(format!("remote-dir-{idx}"))
            .role("button")
            .w_full()
            .h(42.)
            .px(14.)
            .gap(10.)
            .center_y()
            .label(item.name.clone())
            .help(path.display().to_string())
            .on_press(move |s: &mut AppState| s.browse_remote_dir(&host, Some(path.clone())))
            .child(
                row()
                    .size(28., 28.)
                    .shrink_by(0.)
                    .center()
                    .radius(7.)
                    .fill(ui.accent.alpha(if ui.dark { 0.13 } else { 0.10 }))
                    .child(symbol(&PAGE, 15., ui.accent)),
            )
            .child(title);
        if show_kind {
            line = line.child(
                text(tr!(ui, "inbox.kindFolder"))
                    .w(72.)
                    .shrink_by(0.)
                    .font(label_font(12., 460.))
                    .color(ui.muted)
                    .nowrap(),
            );
        }
        return line
            .child(
                row()
                    .w(84.)
                    .shrink_by(0.)
                    .center_y()
                    .child(el().grow(1.))
                    .child(text("—").font(label_font(12., 460.).mono()).color(ui.faint)),
            )
            .child(
                row()
                    .w(36.)
                    .shrink_by(0.)
                    .center()
                    .child(symbol(&RIGHT, 14., ui.muted)),
            );
    }

    let selected = browser.selected.contains(&path);
    let check = path.clone();
    let version = browser.request_id;
    let icon_tile = row()
        .size(28., 28.)
        .shrink_by(0.)
        .center()
        .radius(7.)
        .fill(if selected {
            ui.accent.alpha(if ui.dark { 0.22 } else { 0.16 })
        } else {
            ui.foreground.alpha(if ui.dark { 0.055 } else { 0.05 })
        })
        .child(if selected {
            symbol(&CHECK, 14., ui.accent)
        } else {
            symbol(file_icon(&item.name), 15., ui.muted)
        });

    let mut line = button(ui, row())
        .key(format!("remote-file-{idx}"))
        .role("checkbox")
        .checked(selected)
        .w_full()
        .h(42.)
        .px(14.)
        .gap(10.)
        .center_y()
        .label(item.name.clone())
        .help(path.display().to_string())
        .fill(if selected {
            ui.selected_bg
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(move |s: &mut AppState| {
            if let Some(b) = &mut s.inbox.browser
                && b.request_id == version
                && !b.selected.remove(&check)
            {
                b.selected.insert(check.clone());
            }
        })
        .child(icon_tile)
        .child(title);

    if show_kind {
        line = line.child(
            text(file_kind_label(ui, &item.name))
                .w(72.)
                .shrink_by(0.)
                .font(label_font(12., 460.))
                .color(ui.muted)
                .nowrap(),
        );
    }

    line.child(
        row()
            .w(84.)
            .shrink_by(0.)
            .center_y()
            .child(el().grow(1.))
            .child(
                text(size(item.bytes))
                    .font(label_font(12., 470.).mono())
                    .color(ui.muted)
                    .nowrap(),
            ),
    )
    .child(
        row().w(36.).shrink_by(0.).center().child(
            glyph_button(
                ui,
                format!("download-{idx}"),
                tr!(ui, "inbox.fetchFile"),
                &IMPORT,
                move |s, _| {
                    if s.inbox
                        .browser
                        .as_ref()
                        .is_some_and(|b| b.request_id == version)
                    {
                        s.pull_browser_paths(&host, vec![path.clone()]);
                    }
                },
            )
            .size(28., 28.),
        ),
    )
}

pub(super) fn pull_sheet_view(ui: &Ui, state: &AppState) -> El {
    let inbox = &state.inbox;
    let Some(browser) = inbox.browser.as_ref() else {
        return el()
            .key("pull-sheet")
            .w_full()
            .grow(1.)
            .center()
            .child(spinner(ui, 16., ui.accent));
    };

    let host = browser.host.clone();
    let reload_host = host.clone();
    let reload_path = browser.path.clone();
    let show_kind = ui.panel.width >= 560.;
    let max_width = 960.;
    let margin =
        ((ui.panel.width - max_width) * 0.5).max(if ui.panel.width < 560. { 16. } else { 28. });

    // Top explorer bar: parent button + clickable breadcrumbs + filter / refresh / upload.
    let mut top = row().key("pull-sheet").w_full().h(34.).center_y().gap(8.);

    let parent_target = browser.parent.clone();
    let up_host = host.clone();
    let can_go_up = parent_target.is_some();
    top = top
        .child(
            glyph_button(
                ui,
                "remote-dir-up",
                tr!(ui, "inbox.browserParent"),
                &BACK,
                move |s, _| {
                    if let Some(parent) = &parent_target {
                        s.browse_remote_dir(&up_host, Some(parent.clone()));
                    }
                },
            )
            .size(30., 30.)
            .disabled(!can_go_up)
            .opacity(if can_go_up { 1. } else { 0.35 }),
        )
        .child(breadcrumbs(ui, state, browser))
        .child(
            glyph_button(
                ui,
                "remote-find",
                tr!(ui, "inbox.filterFiles"),
                &FIND,
                |s, tx| {
                    s.inbox.search_open = !s.inbox.search_open;
                    if s.inbox.search_open {
                        tx.focus("remote-browser-filter", false);
                    } else if let Some(b) = &mut s.inbox.browser {
                        b.filter = Default::default();
                    }
                },
            )
            .size(30., 30.),
        )
        .child(
            glyph_button(
                ui,
                "remote-reload",
                tr!(ui, "inbox.browserRefresh"),
                &REFRESH,
                move |s, _| s.browse_remote_dir(&reload_host, Some(reload_path.clone())),
            )
            .size(30., 30.),
        );

    let connected = state
        .config
        .machine(&host)
        .is_some_and(|m| m.is_local() || state.hosts.connected(&m.id));
    if connected {
        let target = host.clone();
        top = top.child(
            button(ui, row())
                .key("remote-upload")
                .role("button")
                .label(tr!(ui, "inbox.sendToMachine"))
                .help(tr!(ui, "inbox.sendToMachineTip"))
                .gap(6.)
                .px(11.)
                .center_y()
                .radius(7.)
                .h(30.)
                .fill(ui.raised)
                .border(1., ui.border)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.pick_files_to_send(Some(target.clone()), tx)
                })
                .child(symbol(&SEND, 13.5, ui.foreground))
                .child(
                    text(tr!(ui, "inbox.sendToMachine"))
                        .font(label_font(12.5, 580.))
                        .color(ui.foreground)
                        .nowrap(),
                ),
        );
    }

    // Structured File Table Card (column header + hairline rows + integrated status footer).
    let mut table_header = row()
        .w_full()
        .h(32.)
        .px(14.)
        .gap(10.)
        .center_y()
        .shrink_by(0.)
        .fill(ui.foreground.alpha(if ui.dark { 0.025 } else { 0.03 }))
        .border_sides([0., 0., 1., 0.], ui.hairline)
        .child(
            text(tr!(ui, "inbox.colName"))
                .font(label_font(11.5, 600.))
                .color(ui.muted)
                .min_w(0.)
                .grow(1.),
        );
    if show_kind {
        table_header = table_header.child(
            text(tr!(ui, "inbox.colKind"))
                .w(72.)
                .shrink_by(0.)
                .font(label_font(11.5, 600.))
                .color(ui.muted)
                .nowrap(),
        );
    }
    table_header = table_header
        .child(
            row()
                .w(84.)
                .shrink_by(0.)
                .center_y()
                .child(el().grow(1.))
                .child(
                    text(tr!(ui, "inbox.colSize"))
                        .font(label_font(11.5, 600.))
                        .color(ui.muted)
                        .nowrap(),
                ),
        )
        .child(el().w(36.).shrink_by(0.));

    let mut list = col()
        .key("inbox-remote-browser")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .scroll(rune::ScrollSpec::default());

    let mut shown_dirs = 0usize;
    let mut shown_files = 0usize;
    if browser.loading {
        list = list.child(
            row()
                .w_full()
                .h(96.)
                .gap(8.)
                .center()
                .child(spinner(ui, 15., ui.accent))
                .child(
                    text(tr!(ui, "inbox.browserLoading"))
                        .font(field_font())
                        .color(ui.muted),
                ),
        );
    } else if let Some(error) = &browser.error {
        list = list.child(
            row()
                .w_full()
                .px(16.)
                .py(16.)
                .child(super::tools::inline_error_strip(
                    ui,
                    "browser-dir-error",
                    error,
                    None,
                )),
        );
    } else {
        let filter = browser.filter.text.trim().to_lowercase();
        let mut rendered = 0usize;
        for (idx, item) in browser.entries.iter().enumerate() {
            if filter.is_empty() || item.name.to_lowercase().contains(&filter) {
                if rendered > 0 {
                    list = list.child(el().w_full().h(1.).fill(ui.hairline));
                }
                if item.is_dir {
                    shown_dirs += 1;
                } else {
                    shown_files += 1;
                }
                rendered += 1;
                list = list.child(entry_row(ui, browser, idx, item, show_kind));
            }
        }
        if rendered == 0 {
            list = list.child(
                col()
                    .w_full()
                    .h(120.)
                    .gap(8.)
                    .center()
                    .child(symbol(&FOLDER_OPEN, 22., ui.muted))
                    .child(
                        text(if filter.is_empty() {
                            tr!(ui, "inbox.browserEmpty")
                        } else {
                            tr!(ui, "inbox.noMatches")
                        })
                        .font(label_font(13., 520.))
                        .color(ui.muted),
                    ),
            );
        }
    }

    let count = browser.selected.len();
    let total_shown = shown_dirs + shown_files;
    let summary_text = if count > 0 {
        tr!(ui, "inbox.selectedCount", count = count)
    } else if shown_dirs > 0 && shown_files > 0 {
        tr!(
            ui,
            "inbox.browserSummary",
            count = total_shown,
            dirs = shown_dirs,
            files = shown_files
        )
    } else {
        tr!(ui, "inbox.browserSummarySimple", count = total_shown)
    };

    let mut footer = row()
        .w_full()
        .h(42.)
        .px(14.)
        .gap(8.)
        .center_y()
        .shrink_by(0.)
        .fill(ui.foreground.alpha(if ui.dark { 0.02 } else { 0.025 }))
        .border_sides([1., 0., 0., 0.], ui.hairline)
        .child(
            text(summary_text)
                .font(label_font(12., 480.))
                .color(if count > 0 { ui.foreground } else { ui.muted })
                .min_w(0.)
                .truncate_fade(),
        );
    if count > 0 {
        footer = footer.child(
            glyph_button(
                ui,
                "remote-clear-selected",
                tr!(ui, "inbox.pullClearSelected", count = count),
                &CLOSE,
                |s, _| {
                    if let Some(b) = &mut s.inbox.browser {
                        b.selected.clear();
                    }
                },
            )
            .size(24., 24.),
        );
    }
    footer = footer.child(el().grow(1.));
    let pull_btn = if count > 0 {
        text_button(
            ui,
            "inbox-remote-pull-selected",
            tr!(ui, "inbox.selected", count = count),
            true,
            |s, _| {
                s.pull_selected_remote_files();
            },
        )
        .px(11.)
        .h(28.)
    } else {
        text_button(
            ui,
            "inbox-remote-pull-selected",
            tr!(ui, "inbox.path"),
            false,
            |s, tx| {
                s.inbox.path_open = !s.inbox.path_open;
                if s.inbox.path_open {
                    tx.focus("inbox-fetch-input", false);
                }
            },
        )
        .px(10.)
        .h(28.)
    };
    footer = footer.child(pull_btn);

    let table_card = col()
        .w_full()
        .min_h(0.)
        .grow(1.)
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(
            1.,
            if inbox.drop_hover {
                ui.accent
            } else {
                ui.border
            },
        )
        .child(table_header)
        .child(list)
        .child(footer);

    let mut content = col()
        .key("inbox-browser-body")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .px(margin)
        .pt(if ui.panel.short { 12. } else { 20. })
        .pb(if ui.panel.short { 10. } else { 18. })
        .gap(12.)
        .child(top);

    if connected {
        let target = host.clone();
        content = content
            .accepts_drag(|_: &AppState, paths| crate::file_drop::acceptable_paths(paths))
            .on_drop_hover(|s: &mut AppState, over, _: &mut Tx| s.inbox.drop_hover = over)
            .on_drop_files(move |s: &mut AppState, files, _: &mut Tx| {
                s.inbox.drop_hover = false;
                s.stage_files_for_send(files.to_vec(), Some(target.clone()));
            });
    }
    if inbox.path_open {
        content = content.child(quick_path_row(ui, inbox));
    }
    if inbox.search_open {
        content = content.child(
            text_input(&browser.filter, field_font())
                .key("remote-browser-filter")
                .label(tr!(ui, "inbox.pullFilterHint"))
                .placeholder(tr!(ui, "inbox.pullFilterHint"), ui.muted)
                .single_line()
                .w_full()
                .h(32.)
                .px(10.)
                .py(5.)
                .radius(7.)
                .fill(ui.field_bg)
                .border(1., ui.accent.alpha(0.6))
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| {
                    if let Some(b) = s.inbox.browser.as_mut() {
                        &mut b.filter
                    } else {
                        &mut s.scratch
                    }
                }),
        );
    }
    content = content.child(table_card);
    if let Some(err) = inbox.fetch_error.as_ref() {
        content = content.child(super::tools::inline_error_strip(
            ui,
            "inbox-fetch-error",
            err,
            None,
        ));
    }
    content
}
