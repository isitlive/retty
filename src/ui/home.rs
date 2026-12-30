//! A navigation destination, independent of the machine's terminal workspaces.
use super::*;
use crate::config::Machine;

fn choice(
    ui: &Ui,
    compact: bool,
    key: &str,
    icon: &'static rune::Icon,
    title: &str,
    hint: &str,
    action: fn(&mut AppState),
) -> El {
    let caption = col()
        .min_w(0.)
        .gap(4.)
        .child(
            text(title.to_owned())
                .font(label_font(14., 650.))
                .color(ui.foreground),
        )
        .child(
            text(hint.to_owned())
                .font(label_font(12., 500.))
                .color(ui.muted),
        );
    let glyph = symbol(icon, 21., ui.accent);
    let card = if compact {
        row()
            .w_full()
            .px(14.)
            .py(14.)
            .center_y()
            .gap(13.)
            .child(glyph)
            .child(caption.grow(1.))
    } else {
        col()
            .min_w(0.)
            .grow(1.)
            .flex_basis(0.)
            .px(18.)
            .py(18.)
            .gap(15.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .child(glyph)
                    .child(el().grow(1.))
                    .child(symbol(&RIGHT, 15., ui.faint)),
            )
            .child(caption)
    };
    button(ui, card)
        .key(key.to_owned())
        .role("button")
        .focusable(true)
        .label(title.to_owned())
        .fill(ui.bg)
        .radius(12.)
        .border(1., ui.border)
        .hover(ui.accent.alpha(0.08))
        .on_press(action)
}

pub(super) fn view(ui: &Ui, state: &AppState, machine: &Machine, width: f32, height: f32) -> El {
    let compact = width < 524.;
    let w = (width - if compact { 32. } else { 48. }).clamp(0., 508.);
    let mut identity = col().grow(1.).min_w(0.).child(
        text(machine.display_name(ui.messages).to_owned())
            .font(label_font(20., 700.))
            .color(ui.foreground)
            .truncate_fade(),
    );
    if let Some(first) = machine.all_routes().first() {
        identity = identity.child(
            text(first.target_summary())
                .font(label_font(12., 400.).mono())
                .color(ui.muted)
                .truncate_fade(),
        );
    }
    let presence = state.machine_presence(&machine.id);
    let live = machine.is_local() || presence.connected;
    let mut status = el()
        .absolute(29., 29.)
        .size(12., 12.)
        .radius(6.)
        .border(2., ui.panel_bg)
        .fill(if live {
            ui.online
        } else if presence.connecting {
            ui.warning
        } else {
            ui.faint
        });
    if !live && presence.connecting {
        status = status.help(tr!(ui, "session.connecting"));
        if !ui.reduce_motion {
            status = status.cycle(BREATHE_CYCLE);
        }
    }
    let device = row()
        .size(43., 43.)
        .center()
        .radius(12.)
        .fill(ui.panel_bg)
        .border(1., ui.border)
        .child(symbol(
            if machine.is_local() { &LAPTOP } else { &SERVER },
            23.,
            ui.body,
        ))
        .child(status);
    let heading = row()
        .w_full()
        .center_y()
        .gap(14.)
        .child(device)
        .child(identity);
    #[cfg(unix)]
    let heading = if !live && !presence.connecting && machine.remote_daemon {
        let id = machine.id.clone();
        heading.child(glyph_button(
            ui,
            "home-reconnect",
            tr!(ui, "terminal.reconnect"),
            &RESTORE_TAB,
            move |s, _| s.connect_machine(&id),
        ))
    } else {
        heading
    };
    let options = if compact {
        col().gap(8.)
    } else {
        row().gap(12.)
    };
    let options = options
        .w_full()
        .child(choice(
            ui,
            compact,
            "home-new-workspace",
            &ADD_PAGE,
            tr!(ui, "home.newWorkspace"),
            tr!(ui, "home.workspaceHint"),
            AppState::create_workspace,
        ))
        .child(choice(
            ui,
            compact,
            "home-new-terminal",
            &PROMPT,
            tr!(ui, "home.newTerminal"),
            tr!(ui, "home.terminalHint"),
            AppState::add_terminal,
        ));
    let mut content = col()
        .w(w)
        .key("machine-home")
        .shrink_by(0.)
        .child(heading)
        .child(el().h(if height < 480. { 14. } else { 24. }))
        .child(options);
    if let Some(root) = state.config.pages_of(&machine.id).find(|p| p.is_root())
        && let Some(view) = state.pages.get(&root.id).filter(|v| !v.tabs.is_empty())
    {
        let titles = tabs::page_titles(state, &root.id);
        content = content.child(
            row()
                .w_full()
                .pt(24.)
                .pb(8.)
                .center_y()
                .gap(8.)
                .child(
                    text(tr!(ui, "home.existing"))
                        .font(label_font(12., 550.))
                        .color(ui.muted),
                )
                .child(
                    text(view.tabs.len().to_string())
                        .font(label_font(12., 450.).mono())
                        .color(ui.muted),
                )
                .child(el().h(1.).grow(1.).fill(ui.border)),
        );
        for &id in &view.tabs {
            let Some(session) = state.session(id) else {
                continue;
            };
            let title = titles
                .get(&id)
                .cloned()
                .unwrap_or_else(|| session.shell_name.clone());
            content = content.child(
                button(ui, row())
                    .key(format!("home-session-{id}"))
                    .role("button")
                    .focusable(true)
                    .label(title.clone())
                    .w_full()
                    .h(38.)
                    .center_y()
                    .gap(10.)
                    .px(10.)
                    .radius(8.)
                    .on_press(move |s: &mut AppState| s.open_home_terminal(id))
                    .child(symbol(&PROMPT, 16., ui.muted))
                    .child(
                        text(title)
                            .max_w(w * 0.48)
                            .truncate_fade()
                            .font(label_font(13., 550.))
                            .color(ui.foreground),
                    )
                    .child(
                        text(session.display_cwd().display().to_string())
                            .font(label_font(12., 450.).mono())
                            .color(ui.muted)
                            .grow(1.)
                            .min_w(0.)
                            .truncate_fade(),
                    )
                    .children(tabs::signal(
                        ui,
                        state,
                        std::iter::once(id),
                        format!("home-signal-{id}"),
                    ))
                    .child(symbol(&RIGHT, 14., ui.faint)),
            );
        }
    }
    col()
        .key(PRIMARY_PANE)
        .grow(1.)
        .min_h(0.)
        .min_w(0.)
        .h_full()
        .radius(CARD_RADIUS)
        .clip_rounded(CARD_RADIUS)
        .border(1., ui.foreground.alpha(if ui.dark { 0.055 } else { 0.075 }))
        .fill(c(ui.terminal.background))
        .scroll(rune::ScrollSpec::default())
        .focusable(true)
        .child(el().min_h(20.).grow(1.))
        .child(row().w_full().center().shrink_by(0.).child(content))
        .child(el().min_h(20.).grow(1.2))
}
