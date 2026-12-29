use super::*;

fn quick_path_row(ui: &Ui, inbox: &crate::inbox::Inbox) -> El {
    row()
        .w_full()
        .gap(6.)
        .center_y()
        .child(
            text_input(&inbox.fetch_path, field_font().mono())
                .key("inbox-fetch-input")
                .label(tr!(ui, "inbox.fetch"))
                .placeholder(tr!(ui, "inbox.fetchHint"), ui.muted)
                .single_line()
                .min_w(0.)
                .grow(1.)
                .h(30.)
                .px(9.)
                .py(5.)
                .radius(6.)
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
                false,
                |s, _| {
                    s.submit_inbox_fetch();
                },
            )
            .h(30.)
            .px(10.),
        )
}

fn entry_row(
    ui: &Ui,
    browser: &crate::inbox::RemoteBrowser,
    idx: usize,
    item: &retty_daemon::DirEntryInfo,
) -> El {
    let host = browser.host.clone();
    let path = browser.path.join(&item.name);
    let title = text(item.name.clone())
        .font(field_font())
        .color(ui.body)
        .grow(1.)
        .min_w(0.)
        .truncate_fade();
    let line = button(ui, row())
        .w_full()
        .h(39.)
        .px(9.)
        .gap(10.)
        .radius(6.)
        .center_y()
        .label(item.name.clone())
        .help(path.display().to_string());
    if item.is_dir {
        return line
            .key(format!("remote-dir-{idx}"))
            .role("button")
            .on_press(move |s: &mut AppState| s.browse_remote_dir(&host, Some(path.clone())))
            .child(symbol(&PAGE, 16., ui.accent))
            .child(title)
            .child(symbol(&RIGHT, 14., ui.muted));
    }
    let selected = browser.selected.contains(&path);
    let check = path.clone();
    let version = browser.request_id;
    line.key(format!("remote-file-{idx}"))
        .role("checkbox")
        .checked(selected)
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
        .child(if selected {
            symbol(&CHECK_CIRCLE, 16., ui.accent)
        } else {
            symbol(&DOCUMENT, 16., ui.muted)
        })
        .child(title)
        .child(
            text(size(item.bytes))
                .font(label_font(12., 470.))
                .color(ui.muted)
                .nowrap(),
        )
        .child(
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
            .size(25., 27.),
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
    let path = browser.path.to_string_lossy().into_owned();
    let mut top = row().key("pull-sheet").w_full().h(39.).center_y().gap(6.);
    if let Some(parent) = browser.parent.clone() {
        let h = host.clone();
        top = top.child(
            glyph_button(
                ui,
                "remote-dir-up",
                tr!(ui, "inbox.browserParent"),
                &UP,
                move |s, _| s.browse_remote_dir(&h, Some(parent.clone())),
            )
            .size(26., 26.),
        );
    }
    top = top
        .child(
            text(path.clone())
                .key("remote-current-path")
                .help(path)
                .font(label_font(12.5, 500.).mono())
                .color(ui.body)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        )
        .child(
            glyph_button(
                ui,
                "remote-find",
                tr!(ui, "inbox.pullFilterHint"),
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
            .size(26., 26.),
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
                .label(tr!(ui, "inbox.upload"))
                .help(tr!(ui, "inbox.uploadTip"))
                .gap(6.)
                .px(10.)
                .center_y()
                .radius(7.)
                .h(30.)
                .fill(ui.accent.alpha(0.12))
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.pick_files_to_send(Some(target.clone()), tx)
                })
                .child(symbol(&UPLOAD, 15., ui.accent))
                .child(
                    text(tr!(ui, "inbox.upload"))
                        .font(label_font(12., 560.))
                        .color(ui.accent),
                ),
        );
    }
    let mut content = col()
        .key("inbox-browser-body")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .pt(8.)
        .px(18.)
        .gap(8.)
        .border(
            1.,
            if inbox.drop_hover {
                ui.accent
            } else {
                rune::Color::TRANSPARENT
            },
        )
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
                .h(30.)
                .px(9.)
                .py(5.)
                .radius(6.)
                .fill(ui.field_bg)
                .border(1., ui.border)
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
    let mut list = col()
        .key("inbox-remote-browser")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .scroll(rune::ScrollSpec::default())
        .gap(1.);
    if browser.loading {
        list = list.child(
            row()
                .w_full()
                .h(60.)
                .gap(8.)
                .center()
                .child(spinner(ui, 14., ui.accent))
                .child(
                    text(tr!(ui, "inbox.browserLoading"))
                        .font(field_font())
                        .color(ui.muted),
                ),
        );
    } else if let Some(error) = &browser.error {
        list = list.child(
            text(error.clone())
                .font(field_font())
                .color(ui.warning)
                .w_full()
                .wrap_anywhere()
                .py(12.),
        );
    } else {
        let filter = browser.filter.text.trim().to_lowercase();
        let mut found = false;
        for (idx, item) in browser.entries.iter().enumerate() {
            if filter.is_empty() || item.name.to_lowercase().contains(&filter) {
                found = true;
                list = list.child(entry_row(ui, browser, idx, item));
            }
        }
        if !found {
            list = list.child(
                text(if filter.is_empty() {
                    tr!(ui, "inbox.browserEmpty")
                } else {
                    tr!(ui, "inbox.noMatches")
                })
                .font(field_font())
                .color(ui.muted)
                .w_full()
                .px(8.)
                .py(12.),
            );
        }
    }
    let count = browser.selected.len();
    let path = browser.path.clone();
    let mut actions = row()
        .w_full()
        .center_y()
        .gap(5.)
        .h(44.)
        .shrink_by(0.)
        .child(
            glyph_button(
                ui,
                "remote-reload",
                tr!(ui, "latency.retry"),
                &RESTORE_TAB,
                move |s, _| s.browse_remote_dir(&host, Some(path.clone())),
            )
            .size(24., 24.),
        )
        .child(
            text_button(
                ui,
                "inbox-history",
                tr!(ui, "inbox.history"),
                false,
                |s, _| {
                    s.inbox.fetch_open = false;
                    s.inbox.search_open = false;
                    s.inbox.fetch_error = None;
                },
            )
            .px(6.)
            .h(28.),
        )
        .child(el().grow(1.));
    if count > 0 {
        actions = actions.child(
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
    let pull = if count > 0 {
        text_button(
            ui,
            "inbox-remote-pull-selected",
            tr!(ui, "inbox.selected", count = count),
            true,
            |s, _| {
                s.pull_selected_remote_files();
            },
        )
        .px(9.)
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
        .px(6.)
        .h(28.)
    };
    content
        .child(list)
        .children(inbox.fetch_error.as_ref().map(|e| {
            text(e.clone())
                .key("inbox-fetch-error")
                .font(field_font())
                .color(ui.warning)
                .wrap_anywhere()
                .w_full()
        }))
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child(actions.child(pull))
}
