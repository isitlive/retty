//! Lightweight dual-mode Retty Canvas embedded natively in each terminal tab.
//!
//! Supports two layouts (`Docked` side-by-side split and `Full` pane overlay) and two
//! artifact modes (`Read` with native Markdown/tables/LaTeX/Mermaid/Lightbox + per-block
//! quote into composer, and `Source` with raw editing + one-click diff / full-text return).

mod toolbar;

use super::*;
use crate::scratchpad::editor::MarkdownAction;
use crate::scratchpad::{
    ArtifactViewMode, AttachmentStatus, CanvasArtifact, Composer, SessionCanvas, ZoomContent,
};
use rune_kit_core::{Markdown, MarkdownStyle, Note, SegmentedControl, TextArea};
use std::collections::HashMap;

const COMPACT_WIDTH: f32 = 484.;

fn has_note_blocks(src: &str) -> bool {
    src.lines().any(|line| {
        let t = line.trim_start();
        t.starts_with("```facts")
            || t.starts_with("```compare")
            || t.starts_with("```steps")
            || t.starts_with("```size")
            || t.starts_with("> [!note]")
            || t.starts_with("> [!NOTE]")
    })
}

fn has_markdown_images(src: &str) -> bool {
    src.contains("![")
}

fn has_mermaid_blocks(src: &str) -> bool {
    src.lines()
        .any(|line| line.trim_start().starts_with("```mermaid"))
}

fn mermaid_svg_for(source: &str, k: &rune_kit_core::Kit) -> Option<String> {
    let style = MarkdownStyle::from_kit(k);
    rune_kit_core::mermaid::svg(source, &style)
}

fn open_safe_link(url: &str, tx: &mut Tx) {
    let trimmed = url.trim();
    if trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("mailto:")
    {
        let _ = tx.open_url(trimmed);
    }
}

fn collect_artifact_images(
    state: &AppState,
    artifact: &CanvasArtifact,
) -> HashMap<String, rune::Image> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut resolved = HashMap::new();
    #[cfg(unix)]
    {
        for img in &artifact.images {
            if let Some(pic) = state.scratchpad.resolve_artifact_image(artifact, &img.src) {
                resolved.insert(img.src.clone(), pic);
            }
        }
        for img_src in retty_daemon::notes::extract_local_images(&artifact.source.text) {
            if let Some(pic) = state.scratchpad.resolve_artifact_image(artifact, &img_src) {
                resolved.insert(img_src, pic);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (state, artifact);
    resolved
}

fn lightbox_pill_button(
    ui: &Ui,
    key: &'static str,
    label: String,
    active: bool,
    action: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let white = rune::Color::srgb_u8(255, 255, 255);
    let fg = if active {
        white
    } else {
        rune::Color::srgb_u8(235, 240, 248).alpha(0.92)
    };
    button(ui, row())
        .key(key)
        .role("button")
        .label(label.clone())
        .h(26.)
        .px(8.)
        .center()
        .radius(13.)
        .fill(if active {
            ui.accent.alpha(0.32)
        } else {
            white.alpha(0.08)
        })
        .hover_fill(white.alpha(0.16))
        .on_press(action)
        .child(text(label).font(label_font(11.5, 620.).mono()).color(fg))
}

fn push_zoom_overlay(ui: &Ui, state: &AppState, k: &rune_kit_core::Kit, overlays: &mut Vec<El>) {
    let Some(target) = &state.scratchpad.zoom_target else {
        return;
    };
    let white = rune::Color::srgb_u8(255, 255, 255);
    let chrome_bg = rune::Color::srgb_u8(18, 21, 27);
    let full_w = ui.panel.width.max(1.0);
    let full_h = (ui.panel.height + ui.panel.chrome.top).max(1.0);
    let natural_opt = match &target.content {
        ZoomContent::Image(img) => img
            .intrinsic_size()
            .or_else(|| img.size().map(|[w, h]| [w as f32, h as f32])),
        ZoomContent::Mermaid { .. } => Some([900.0, 620.0]),
    };
    state
        .scratchpad
        .lightbox
        .sync_metrics([full_w, full_h], natural_opt);
    let natural = natural_opt.unwrap_or([640.0, 480.0]);

    let [x, y, w, h] = state.scratchpad.lightbox.image_rect();
    let pct = state.scratchpad.lightbox.level_percent();
    let dragging = state.scratchpad.lightbox.dragging();
    let fit_pct = (state.scratchpad.lightbox.fit_scale() * 100.0).round() as u32;

    let media_inner = match &target.content {
        ZoomContent::Image(img) => el().w_full().h_full().pixels(img.pixels()),
        ZoomContent::Mermaid { source } => {
            let fenced = format!("```mermaid\n{source}\n```");
            col()
                .w_full()
                .h_full()
                .px(16.)
                .py(16.)
                .center()
                .child(Markdown::new(&fenced).build(k))
        }
    };

    let media_layer = col()
        .key("image-preview-canvas")
        .inert()
        .absolute(x, y)
        .size(w, h)
        .radius(8.)
        .clip_rounded(8.)
        .fill(ui.panel_bg.alpha(0.96))
        .border(1., white.alpha(0.16))
        .child(media_inner);

    let title = if target.alt.is_empty() {
        target.src.as_str()
    } else {
        target.alt.as_str()
    };
    let caption = row()
        .inert()
        .absolute(0., ui.panel.chrome.top.max(10.0))
        .w_full()
        .h(30.)
        .center()
        .child(
            row()
                .h(28.)
                .max_w((full_w - 48.).max(160.))
                .px(12.)
                .gap(8.)
                .center_y()
                .radius(14.)
                .fill(chrome_bg.alpha(0.88))
                .border(1., white.alpha(0.14))
                .child(
                    text(title)
                        .font(label_font(11.5, 600.))
                        .color(rune::Color::srgb_u8(240, 244, 250).alpha(0.94))
                        .min_w(0.)
                        .shrink()
                        .truncate_fade(),
                )
                .child(
                    text(format!("{} × {}", natural[0].round(), natural[1].round()))
                        .font(label_font(10.5, 550.).mono())
                        .color(rune::Color::srgb_u8(186, 196, 212).alpha(0.82)),
                ),
        );

    let mut pill = row()
        .key("image-preview-controls")
        .h(38.)
        .px(10.)
        .gap(5.)
        .center_y()
        .radius(19.)
        .fill(chrome_bg.alpha(0.94))
        .border(1., white.alpha(0.16))
        .on_drag(|_: &mut AppState, _: &mut Drag, _: &mut Tx| {})
        .child(lightbox_pill_button(
            ui,
            "image-preview-zoom-out",
            "−".to_owned(),
            false,
            |s, _| s.scratchpad.lightbox.zoom_out(),
        ))
        .child(lightbox_pill_button(
            ui,
            "image-preview-zoom-level",
            format!("{pct}%"),
            false,
            |s, _| s.scratchpad.lightbox.zoom_fit(),
        ))
        .child(lightbox_pill_button(
            ui,
            "image-preview-zoom-in",
            "+".to_owned(),
            false,
            |s, _| s.scratchpad.lightbox.zoom_in(),
        ))
        .child(el().w(1.).h(16.).mx(2.).fill(white.alpha(0.16)))
        .child(lightbox_pill_button(
            ui,
            "lightbox-fit",
            tr!(ui, "scratchpad.lightboxFit").to_owned(),
            pct.abs_diff(fit_pct) <= 1,
            |s, _| s.scratchpad.lightbox.zoom_fit(),
        ))
        .child(lightbox_pill_button(
            ui,
            "lightbox-actual",
            tr!(ui, "scratchpad.lightboxActual").to_owned(),
            pct == 100,
            |s, _| s.scratchpad.lightbox.zoom_actual(),
        ));

    if full_w >= 720.0 {
        pill = pill
            .child(el().w(1.).h(16.).mx(2.).fill(white.alpha(0.16)))
            .child(
                text(tr!(ui, "scratchpad.lightboxControlsHint"))
                    .font(label_font(10.8, 500.))
                    .color(rune::Color::srgb_u8(196, 206, 220).alpha(0.80))
                    .px(4.),
            );
    }

    pill = pill.child(
        button(ui, row())
            .key("image-preview-close")
            .role("button")
            .label(tr!(ui, "scratchpad.lightboxClose"))
            .size(26., 26.)
            .center()
            .radius(13.)
            .fill(white.alpha(0.10))
            .hover_fill(white.alpha(0.20))
            .on_press(|s: &mut AppState| s.scratchpad.close_zoom())
            .child(symbol(&CLOSE, 13., rune::Color::srgb_u8(245, 248, 252))),
    );

    let bottom_bar = row()
        .absolute(0., (full_h - 60.).max(0.))
        .w_full()
        .h(46.)
        .center()
        .child(pill);

    let overlay = col()
        .key("image-preview")
        .absolute(0., 0.)
        .size(full_w, full_h)
        .clip_rounded(0.)
        .fill(rune::Color::srgb_u8(8, 10, 14).alpha(0.88))
        .focusable(true)
        .cursor(if dragging {
            rune::Cursor::Grabbing
        } else {
            rune::Cursor::Grab
        })
        .on_drag(|s: &mut AppState, drag: &mut Drag, _: &mut Tx| {
            if s.scratchpad.lightbox.on_drag(drag) {
                s.scratchpad.close_zoom();
            }
        })
        .on_wheel(|s: &mut AppState, ev: WheelEvent, _: &mut Tx| {
            s.scratchpad.lightbox.on_wheel(ev);
            true
        })
        .on_magnify(|s: &mut AppState, ev: rune::MagnifyEvent, _: &mut Tx| {
            s.scratchpad.lightbox.on_magnify(ev);
            true
        })
        .on_key(|s: &mut AppState, ev: &KeyEvent, _: &mut Tx| {
            if let Some(close) = s.scratchpad.lightbox.on_key(ev) {
                if close {
                    s.scratchpad.close_zoom();
                }
                return true;
            }
            false
        })
        .child(media_layer)
        .child(caption)
        .child(bottom_bar);

    overlays.push(overlay);
}

fn header_bar(
    ui: &Ui,
    state: &AppState,
    session_id: usize,
    width: f32,
    k: &rune_kit_core::Kit,
    overlays: &mut Vec<El>,
) -> El {
    let canvas = state.scratchpad.canvas(session_id);
    let docked = state.scratchpad_dock_visible();
    let narrow = state.canvas_narrow_viewport();
    let mut left = row()
        .key("canvas-tabs")
        .on_layout(move |s: &mut AppState, rect| {
            if (s.scratchpad.dock.tab_strip_width - rect[2]).abs() > 0.5 {
                s.scratchpad.dock.tab_strip_width = rect[2];
                s.scratchpad.canvas_mut(session_id).reveal_active = true;
            }
        })
        .min_w(0.)
        .grow(1.)
        .h(30.)
        .gap(6.)
        .center_y()
        .scroll_x()
        .scroll_fade(rune::ScrollFade::feather(12.));

    if canvas.artifacts.is_empty() {
        left = left
            .child(symbol(&DOCUMENT, 14., ui.muted).shrink_by(0.))
            .child(
                text(tr!(ui, "canvas.title"))
                    .font(label_font(12.5, 650.))
                    .color(ui.foreground)
                    .nowrap(),
            );
        if let Some(title) = ui.titles.get(&session_id) {
            let target = tr!(ui, "canvas.target", target = title);
            left = left.child(
                text(target.clone())
                    .key("canvas-target")
                    .max_w((width - 200.).max(50.))
                    .truncate_fade()
                    .help(target)
                    .font(label_font(11., 500.))
                    .color(ui.muted),
            );
        }
    } else {
        for art in &canvas.artifacts {
            let art_id = art.id;
            let active = canvas.active_artifact == Some(art_id);
            let mut pill = row()
                .key(format!("canvas-pill-{art_id}"))
                .shrink_by(0.)
                .h(28.)
                .pl(8.)
                .pr(if active { 4. } else { 8. })
                .gap(4.)
                .max_w(180.)
                .center_y()
                .radius(7.)
                .fill(if active { ui.selected_bg } else { ui.raised })
                .border(
                    1.,
                    if active {
                        ui.accent.alpha(0.45)
                    } else {
                        ui.hairline
                    },
                )
                .child(
                    button(ui, row())
                        .key(format!("canvas-artifact-{art_id}"))
                        .role("button")
                        .label(art.title.clone())
                        .help(art.title.clone())
                        .focusable(true)
                        .press_on_return()
                        .focus_ring(1.5, 1., ui.accent)
                        .min_w(0.)
                        .shrink()
                        .gap(4.)
                        .center_y()
                        .on_press(move |s: &mut AppState| {
                            s.scratchpad.select_artifact(session_id, Some(art_id));
                            s.focus_canvas_editor();
                        })
                        .child(
                            text(if art.is_modified() {
                                format!("• {}", art.title)
                            } else {
                                art.title.clone()
                            })
                            .font(label_font(11.5, if active { 620. } else { 500. }))
                            .color(if active { ui.foreground } else { ui.muted })
                            .min_w(0.)
                            .shrink()
                            .truncate_fade(),
                        ),
                );
            if active {
                pill = pill.child(
                    glyph_button(
                        ui,
                        format!("canvas-artifact-close-{art_id}"),
                        tr!(ui, "canvas.closeDocument"),
                        &CLOSE,
                        move |s, _| {
                            s.scratchpad.close_artifact(session_id, art_id);
                            if s.scratchpad.closing_document().is_none() {
                                s.focus_canvas_editor();
                            }
                        },
                    )
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(1.5, 1., ui.accent)
                    .size(24., 24.),
                );
            }
            left = left.child(pill);
        }
    }
    let documents = (canvas.artifacts.len() > 1).then(|| {
        let label = tr!(ui, "canvas.documents", count = canvas.artifacts.len());
        let trigger = button(ui, row())
            .key("canvas-documents")
            .role("button")
            .focusable(true)
            .press_on_return()
            .focus_ring(1.5, 1., ui.accent)
            .label(label.clone())
            .help(label)
            .h(26.)
            .px(6.)
            .gap(3.)
            .center()
            .radius(6.)
            .fill(ui.raised)
            .child(symbol(&DOCUMENT, 12., ui.body))
            .child(
                text(canvas.artifacts.len().to_string())
                    .font(label_font(11.5, 580.))
                    .color(ui.body),
            )
            .on_press(move |s: &mut AppState| {
                let canvas = s.scratchpad.canvas_mut(session_id);
                canvas.document_menu = !canvas.document_menu;
            });
        let mut menu = rune_kit_core::Menu::new("canvas-documents-list")
            .trigger(trigger)
            .open(canvas.document_menu)
            .min_width(220.)
            .max_width(320.)
            .on_close(move |s: &mut AppState| {
                s.scratchpad.canvas_mut(session_id).document_menu = false;
                s.focus_canvas_editor();
            });
        if canvas.document_menu {
            for art in &canvas.artifacts {
                let id = art.id;
                let title = if art.is_modified() {
                    format!("• {}", art.title)
                } else {
                    art.title.clone()
                };
                menu = menu.item(
                    rune_kit_core::MenuItem::new(title)
                        .key(format!("canvas-open-document-{id}"))
                        .selected(canvas.active_artifact == Some(id))
                        .on_select(move |s: &mut AppState| {
                            s.scratchpad.select_artifact(session_id, Some(id));
                            s.focus_canvas_editor();
                        }),
                );
            }
        }
        menu.build(k, overlays)
    });
    let new_draft = (!canvas.artifacts.is_empty()).then(|| {
        glyph_button(
            ui,
            "canvas-new-draft",
            tr!(ui, "canvas.newDraft"),
            &EDIT,
            move |s, _| {
                s.scratchpad.select_artifact(session_id, None);
                s.focus_canvas_editor();
            },
        )
        .size(26., 26.)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, 1., ui.accent)
    });

    let mut right = row().shrink_by(0.).gap(6.).center_y();
    if canvas.active_artifact.is_some() {
        let selected = match canvas.view_mode {
            ArtifactViewMode::Read => 0,
            ArtifactViewMode::Source => 1,
        };
        right = right.child(
            SegmentedControl::new(
                &[tr!(ui, "canvas.modeRead"), tr!(ui, "canvas.modeSource")],
                Some(selected),
            )
            .fit()
            .on_pick(move |s: &mut AppState, idx, _| {
                let mode = if idx == 1 {
                    ArtifactViewMode::Source
                } else {
                    ArtifactViewMode::Read
                };
                s.scratchpad.set_view_mode(session_id, mode);
                s.focus_canvas_editor();
            })
            .build(k)
            .key("canvas-view-mode"),
        );
    }

    if narrow && state.sidebar_open {
        right = right.child(
            glyph_button(
                ui,
                "canvas-hide-sidebar",
                tr!(ui, "sidebar.collapse"),
                &SIDE,
                |s, _| {
                    s.sidebar_open = false;
                    s.save();
                },
            )
            .focusable(true)
            .press_on_return()
            .focus_ring(1.5, 1., ui.accent)
            .size(26., 26.),
        );
    }
    right = right
        .child(
            glyph_button(
                ui,
                "canvas-toggle-full",
                if narrow {
                    tr!(ui, "canvas.narrow")
                } else if docked {
                    tr!(ui, "canvas.expand")
                } else {
                    tr!(ui, "canvas.shrink")
                },
                if docked { &EXPAND } else { &SHRINK },
                |s, _| s.toggle_scratchpad_dock(),
            )
            .focusable(true)
            .press_on_return()
            .focus_ring(1.5, 1., ui.accent)
            .disabled(narrow)
            .opacity(if narrow { 0.48 } else { 1. })
            .size(26., 26.),
        )
        .child(
            glyph_button(
                ui,
                "canvas-close",
                tr!(ui, "canvas.hide"),
                &CLOSE,
                |s, _| s.close_scratchpad(),
            )
            .focusable(true)
            .press_on_return()
            .focus_ring(1.5, 1., ui.accent)
            .size(26., 26.),
        );

    if width < COMPACT_WIDTH && canvas.active_artifact.is_some() {
        return col()
            .key("canvas-header")
            .w_full()
            .px(10.)
            .py(4.)
            .gap(2.)
            .shrink_by(0.)
            .border_sides([0., 0., 1., 0.], ui.hairline)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(6.)
                    .child(left)
                    .children(documents)
                    .children(new_draft),
            )
            .child(row().w_full().child(el().grow(1.)).child(right));
    }
    row()
        .key("canvas-header")
        .w_full()
        .h(40.)
        .px(12.)
        .gap(8.)
        .center_y()
        .border_sides([0., 0., 1., 0.], ui.hairline)
        .child(left)
        .children(documents)
        .children(new_draft)
        .child(right)
}

fn is_thematic_break(block: &str) -> bool {
    let trimmed = block.trim();
    if trimmed.contains('\n') {
        return false;
    }
    let mut marker = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        match ch {
            ' ' | '\t' => {}
            '-' | '*' | '_' => {
                if marker.is_some_and(|m| m != ch) {
                    return false;
                }
                marker = Some(ch);
                count += 1;
            }
            _ => return false,
        }
    }
    count >= 3
}

fn render_markdown(
    ui: &Ui,
    state: &AppState,
    session_id: usize,
    artifact: &CanvasArtifact,
    key: String,
    src: &str,
    k: &rune_kit_core::Kit,
) -> El {
    let images = collect_artifact_images(state, artifact);
    let zoom_hint_img = tr!(ui, "scratchpad.zoomHint").to_owned();
    let zoom_hint_diag = zoom_hint_img.clone();
    let kit_for_mermaid = k.clone();
    if has_note_blocks(src) && !has_markdown_images(src) && !has_mermaid_blocks(src) {
        Note::new(src).key(&key).build(k)
    } else {
        Markdown::new(src)
            .key(&key)
            .selectable(true)
            .scroll_wide(true)
            .wrap_anywhere(true)
            .images(move |s| images.get(s).cloned())
            .image_frame(move |img_el, frame| {
                let src = frame.src.to_owned();
                let alt = frame.alt.to_owned();
                let pic = frame.image.clone();
                img_el
                    .cursor(rune::Cursor::ZoomIn)
                    .help(zoom_hint_img.clone())
                    .image_menu(rune::ImageMenu::new(frame.image).address(frame.src))
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.scratchpad.open_zoom(&src, &alt, pic.clone());
                        tx.focus("image-preview", false);
                    })
            })
            .diagram_frame(move |card, frame| {
                let src = frame.source.to_owned();
                let kit_for_click = kit_for_mermaid.clone();
                card.min_w(0.)
                    .w_full()
                    .scroll_x()
                    .cursor(rune::Cursor::ZoomIn)
                    .help(zoom_hint_diag.clone())
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        let svg = mermaid_svg_for(&src, &kit_for_click);
                        s.scratchpad.open_mermaid_zoom("Mermaid", &src, svg);
                        tx.focus("image-preview", false);
                    })
            })
            .on_link_tx(|_: &mut AppState, url, tx| open_safe_link(url, tx))
            .on_task(move |s: &mut AppState, _block, offset, checked| {
                s.scratchpad
                    .toggle_artifact_task(session_id, offset, checked);
            })
            .build(k)
    }
}

fn read_body(
    ui: &Ui,
    state: &AppState,
    session_id: usize,
    artifact: &CanvasArtifact,
    k: &rune_kit_core::Kit,
) -> El {
    let raw = artifact.source.text.as_str();
    let mut stack = col().w_full().px(14.).py(12.).gap(10.);

    if has_note_blocks(raw) {
        let block_text = raw.to_owned();
        stack = stack
            .child(
                row().w_full().justify_end().child(
                    button(ui, row())
                        .key("canvas-quote-0")
                        .role("button")
                        .label(tr!(ui, "canvas.quoteAll"))
                        .h(22.)
                        .px(8.)
                        .center()
                        .radius(5.)
                        .fill(ui.raised)
                        .border(1., ui.hairline)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.quote_canvas_block(session_id, block_text.clone());
                            tx.focus_in("scratchpad-composer", "input", false);
                        })
                        .child(
                            text(tr!(ui, "canvas.quoteAll"))
                                .font(label_font(10.5, 600.))
                                .color(ui.muted),
                        ),
                ),
            )
            .child(render_markdown(
                ui,
                state,
                session_id,
                artifact,
                "canvas-markdown-0".into(),
                raw,
                k,
            ));
    } else {
        let blocks = crate::scratchpad::diff::split_markdown_blocks(raw);
        for (idx, block) in blocks.into_iter().enumerate() {
            let show_quote = !is_thematic_break(&block);
            let mut block_card = col()
                .key(format!("canvas-block-{idx}"))
                .w_full()
                .min_w(0.)
                .gap(4.)
                .hover_group()
                .child(render_markdown(
                    ui,
                    state,
                    session_id,
                    artifact,
                    format!("canvas-markdown-{idx}"),
                    &block,
                    k,
                ));
            if show_quote {
                let block_quote = block.clone();
                block_card = block_card.child(
                    row().w_full().justify_end().child(
                        button(ui, row())
                            .key(format!("canvas-quote-{idx}"))
                            .role("button")
                            .label(tr!(ui, "canvas.quote"))
                            .h(20.)
                            .px(7.)
                            .center()
                            .radius(5.)
                            .fill(ui.raised)
                            .hover_fill(ui.selected_bg)
                            .group_opacity(0., 1.)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.quote_canvas_block(session_id, block_quote.clone());
                                tx.focus_in("scratchpad-composer", "input", false);
                            })
                            .child(
                                text(tr!(ui, "canvas.quote"))
                                    .font(label_font(10., 600.))
                                    .color(ui.muted),
                            ),
                    ),
                );
            }
            stack = stack.child(block_card);
        }
    }

    col()
        .key("canvas-read-scroll")
        .w_full()
        .flex_basis(0.)
        .grow(1.)
        .min_h(0.)
        .scroll(rune::ScrollSpec::default())
        .child(stack)
}

fn source_body(
    ui: &Ui,
    state: &AppState,
    session_id: usize,
    artifact: &CanvasArtifact,
    k: &rune_kit_core::Kit,
) -> El {
    let modified = artifact.is_modified();
    let blocked = toolbar::delivery_blocked(ui, state, session_id, &artifact.source);
    let full_blocked = blocked.or_else(|| {
        artifact
            .source
            .text
            .trim()
            .is_empty()
            .then(|| tr!(ui, "scratchpad.empty"))
    });
    let diff_blocked = blocked.or_else(|| (!modified).then(|| tr!(ui, "canvas.noDiff")));
    let editor = TextArea::new(&artifact.source)
        .plain()
        .width(None)
        .rows(2)
        .return_inserts_newline(true)
        .label(tr!(ui, "canvas.modeSource"))
        .on_focus_change(move |s: &mut AppState, focused, _| {
            if focused && s.focused_id() == Some(session_id) {
                s.scratchpad.dock.editor_focused = true;
            }
        })
        .on_edit(move |s: &mut AppState| {
            if let Some(src) = s.scratchpad.active_source_mut(session_id) {
                src
            } else {
                &mut s.scratch
            }
        })
        .build(k)
        .key("canvas-source-editor");

    let status_text = if modified {
        text(tr!(ui, "canvas.modified"))
            .font(label_font(11., 600.))
            .color(ui.accent)
            .min_w(0.)
            .grow(1.)
            .truncate_fade()
    } else {
        text(tr!(ui, "canvas.sourceHint"))
            .font(label_font(11., 450.))
            .color(ui.muted)
            .min_w(0.)
            .grow(1.)
            .truncate_fade()
    };

    let mut actions = row().shrink_by(0.).gap(6.).center_y();
    if modified {
        actions = actions.child(
            button(ui, row())
                .key("canvas-source-reset")
                .role("button")
                .label(tr!(ui, "canvas.resetUndo"))
                .help(tr!(ui, "canvas.resetUndo"))
                .focusable(true)
                .press_on_return()
                .focus_ring(1.5, 1., ui.accent)
                .h(26.)
                .px(9.)
                .center()
                .radius(6.)
                .fill(ui.raised)
                .border(1., ui.hairline)
                .on_press(move |s: &mut AppState| {
                    s.scratchpad.reset_active_artifact(session_id);
                    s.focus_canvas_editor();
                })
                .child(
                    text(tr!(ui, "canvas.reset"))
                        .font(label_font(11., 580.))
                        .color(ui.foreground)
                        .nowrap(),
                ),
        );
    }
    actions = actions
        .children(modified.then(|| {
            button(ui, row())
                .key("canvas-diff-to-draft")
                .role("button")
                .label(tr!(ui, "canvas.diffToDraft"))
                .help(tr!(ui, "canvas.diffToDraft"))
                .focusable(true)
                .press_on_return()
                .focus_ring(1.5, 1., ui.accent)
                .h(26.)
                .px(9.)
                .center()
                .radius(6.)
                .fill(ui.raised)
                .border(1., ui.hairline)
                .on_press(|s: &mut AppState| s.insert_canvas_diff_to_draft())
                .child(
                    text(tr!(ui, "canvas.diffToDraft"))
                        .font(label_font(11., 580.))
                        .color(ui.foreground)
                        .nowrap(),
                )
        }))
        .child(
            button(ui, row())
                .key("canvas-send-full")
                .role("button")
                .label(tr!(ui, "canvas.fullHelp"))
                .help(full_blocked.unwrap_or_else(|| tr!(ui, "canvas.fullHelp")))
                .focusable(true)
                .press_on_return()
                .focus_ring(1.5, 1., ui.accent)
                .disabled(full_blocked.is_some())
                .opacity(if full_blocked.is_some() { 0.55 } else { 1. })
                .h(26.)
                .px(10.)
                .center()
                .radius(6.)
                .fill(ui.raised)
                .border(1., ui.hairline)
                .on_press(|s: &mut AppState| s.send_canvas_full(true))
                .child(
                    text(tr!(ui, "canvas.sendFull"))
                        .font(label_font(11., 600.))
                        .color(ui.foreground)
                        .nowrap(),
                ),
        )
        .child(
            button(ui, row())
                .key("canvas-send-diff")
                .role("button")
                .label(tr!(ui, "canvas.diffHelp"))
                .help(diff_blocked.unwrap_or_else(|| tr!(ui, "canvas.diffHelp")))
                .focusable(true)
                .press_on_return()
                .focus_ring(1.5, 1., ui.accent)
                .disabled(diff_blocked.is_some())
                .h(26.)
                .px(10.)
                .center()
                .radius(6.)
                .opacity(if diff_blocked.is_some() { 0.55 } else { 1. })
                .fill(if modified { ui.accent } else { ui.raised })
                .border(1., if modified { ui.accent } else { ui.hairline })
                .on_press(|s: &mut AppState| s.send_canvas_diff(true))
                .child(
                    text(tr!(ui, "canvas.sendDiff"))
                        .font(label_font(11., 620.))
                        .color(if modified { ui.accent_text } else { ui.muted })
                        .nowrap(),
                ),
        );

    let footer = row()
        .key("canvas-source-footer")
        .w_full()
        .h(42.)
        .px(12.)
        .gap(8.)
        .center_y()
        .border_sides([1., 0., 0., 0.], ui.hairline)
        .child(status_text)
        .child(actions);

    col()
        .key("canvas-source-pane")
        .w_full()
        .flex_basis(0.)
        .grow(1.)
        .min_h(0.)
        .child(
            col()
                .w_full()
                .flex_basis(0.)
                .grow(1.)
                .min_h(0.)
                .px(12.)
                .py(10.)
                .child(
                    col()
                        .w_full()
                        .flex_basis(0.)
                        .grow(1.)
                        .min_h(0.)
                        .px(8.)
                        .py(6.)
                        .radius(9.)
                        .clip_rounded(9.)
                        .scroll(rune::ScrollSpec::default())
                        .fill(ui.field_bg)
                        .border(
                            1.,
                            if artifact.source.focused {
                                ui.accent
                            } else {
                                ui.border
                            },
                        )
                        .cursor(rune::Cursor::Text)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.focus_canvas_editor();
                            tx.focus_in("canvas-source-editor", "input", false);
                        })
                        .child(editor),
                ),
        )
        .child(footer)
}

fn attachments_bar(
    ui: &Ui,
    state: &AppState,
    session_id: usize,
    composer: &Composer,
) -> Option<El> {
    if composer.attachments.is_empty() {
        return None;
    }
    let mut strip = row()
        .key("scratchpad-attachments")
        .w_full()
        .min_w(0.)
        .px(12.)
        .gap(6.)
        .scroll_x()
        .scroll_fade(rune::ScrollFade::feather(12.))
        .center_y();
    for att in &composer.attachments {
        let id = att.id;
        let (dot_color, hint) = match &att.status {
            AttachmentStatus::Uploading => {
                (ui.warning, tr!(ui, "scratchpad.uploadingBusy").to_string())
            }
            AttachmentStatus::Ready(_) => (
                ui.online,
                format!("{} · {}", tr!(ui, "scratchpad.insertAtCursor"), att.name),
            ),
            AttachmentStatus::Failed(err) => (ui.danger, format!("{} · {err}", att.name)),
        };
        let chip = row()
            .key(format!("scratchpad-att-{id}"))
            .h(26.)
            .px(7.)
            .gap(5.)
            .center_y()
            .radius(6.)
            .fill(ui.raised)
            .border(1., ui.hairline)
            .child(
                button(ui, row())
                    .key(format!("scratchpad-att-insert-{id}"))
                    .role("button")
                    .label(hint.clone())
                    .help(hint)
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(1.5, 1., ui.accent)
                    .disabled(!matches!(att.status, AttachmentStatus::Ready(_)))
                    .gap(5.)
                    .center_y()
                    .on_press(move |s: &mut AppState| {
                        s.scratchpad.insert_attachment_into_composer(session_id, id);
                        s.focus_canvas_editor();
                    })
                    .child(el().size(6., 6.).radius(3.).fill(dot_color))
                    .child(if att.is_image {
                        symbol(&PHOTO, 11.5, ui.muted)
                    } else {
                        symbol(&DOCUMENT, 11.5, ui.muted)
                    })
                    .child(
                        text(att.name.clone())
                            .font(label_font(11., 550.))
                            .color(ui.foreground),
                    ),
            )
            .child(
                glyph_button(
                    ui,
                    format!("scratchpad-att-remove-{id}"),
                    format!("{} · {}", tr!(ui, "scratchpad.removeAttachment"), att.name),
                    &CLOSE,
                    move |s, _| {
                        s.scratchpad.remove_attachment(id);
                        s.focus_canvas_editor();
                    },
                )
                .focusable(true)
                .press_on_return()
                .focus_ring(1.5, 1., ui.accent)
                .size(24., 24.),
            );
        if att.is_image
            && let Some(img) = att
                .source_path
                .to_str()
                .and_then(|s| state.scratchpad.resolve_composer_image(composer, s))
        {
            let src = att.source_path.display().to_string();
            let alt = att.name.clone();
            let pic = img.clone();
            strip = strip.child(
                row()
                    .gap(4.)
                    .center_y()
                    .child(
                        button(ui, el())
                            .key(format!("scratchpad-att-preview-{id}"))
                            .role("button")
                            .label(format!("{} · {}", tr!(ui, "scratchpad.preview"), att.name))
                            .help(tr!(ui, "scratchpad.preview"))
                            .focusable(true)
                            .press_on_return()
                            .focus_ring(1.5, 1., ui.accent)
                            .size(26., 26.)
                            .radius(5.)
                            .clip_rounded(5.)
                            .cursor(rune::Cursor::ZoomIn)
                            .border(1., ui.hairline)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.scratchpad.open_zoom(&src, &alt, pic.clone());
                                tx.focus("image-preview", false);
                            })
                            .child(el().w_full().h_full().pixels(img.pixels())),
                    )
                    .child(chip),
            );
        } else {
            strip = strip.child(chip);
        }
    }
    Some(strip)
}

fn composer_panel(
    ui: &Ui,
    state: &AppState,
    session_id: usize,
    canvas: &SessionCanvas,
    fill_space: bool,
    width: f32,
    k: &rune_kit_core::Kit,
) -> El {
    let composer = &canvas.composer;
    let target_editor_h = if fill_space {
        (ui.panel.height - 180.).max(120.)
    } else {
        let att_h = if composer.attachments.is_empty() {
            0.
        } else {
            34.
        };
        let extra = if width < COMPACT_WIDTH { 66. } else { 0. };
        let available = (ui.panel.height - 220. - extra - att_h).max(50.);
        composer.height.min(ui.panel.height * 0.45).min(available)
    };
    let editor_rows = if fill_space {
        8
    } else if target_editor_h < 96. {
        2
    } else {
        4
    };

    let area = TextArea::new(&composer.edit)
        .plain()
        .width(None)
        .rows(editor_rows)
        .max_height((target_editor_h - 12.).max(40.))
        .scroll_bar(true)
        .return_inserts_newline(true)
        .label(tr!(ui, "canvas.title"))
        .placeholder(tr!(ui, "canvas.composerPlaceholder"))
        .on_focus_change(move |s: &mut AppState, focused, _| {
            if focused && s.focused_id() == Some(session_id) {
                s.scratchpad.dock.editor_focused = true;
            }
        })
        .on_edit(move |s: &mut AppState| &mut s.scratchpad.canvas_mut(session_id).composer.edit)
        .on_input_paste(
            move |s: &mut AppState, content: &rune::ClipboardContent, _| {
                s.paste_into_scratchpad(session_id, content)
            },
        )
        .on_key_preview(move |s: &mut AppState, ev: &rune::KeyEvent, _| {
            if s.scratchpad
                .canvas(session_id)
                .composer
                .edit
                .preedit()
                .is_some()
            {
                return false;
            }
            if ev.mods.cmd
                && ev.mods.shift
                && !ev.mods.alt
                && ev.key == rune::Key::Enter
                && let Some(id) = s.focused_id()
                && s.scratchpad.can_shortcut_inject(id)
            {
                s.inject_scratchpad_only();
                return true;
            }
            if !ev.mods.alt && !ev.mods.shift && ev.is_command('b') {
                s.scratchpad
                    .apply_markdown_action(session_id, MarkdownAction::Bold);
                return true;
            }
            if !ev.mods.alt && !ev.mods.shift && ev.is_command('i') {
                s.scratchpad
                    .apply_markdown_action(session_id, MarkdownAction::Italic);
                return true;
            }
            if !ev.mods.alt && !ev.mods.shift && ev.is_command('`') {
                s.scratchpad
                    .apply_markdown_action(session_id, MarkdownAction::InlineCode);
                return true;
            }
            if ev.key == rune::Key::Tab && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
                return s.scratchpad.indent_composer(session_id, ev.mods.shift);
            }
            if ev.key == rune::Key::Enter && ev.mods == rune::Mods::NONE {
                return s.scratchpad.continue_composer_list(session_id);
            }
            false
        })
        .on_submit(|s: &mut AppState, _| s.inject_scratchpad())
        .build(k)
        .key("scratchpad-composer");

    let mut box_el = col()
        .key("canvas-input-box")
        .w_full()
        .px(8.)
        .py(6.)
        .radius(9.)
        .clip_rounded(9.)
        .fill(ui.field_bg)
        .border(
            1.,
            if state.scratchpad.drop_hover || composer.edit.focused {
                ui.accent
            } else {
                ui.border
            },
        )
        .cursor(rune::Cursor::Text)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.focus_canvas_editor();
            tx.focus_in("scratchpad-composer", "input", false);
        })
        .child(area);
    if fill_space {
        box_el = box_el.flex_basis(0.).grow(1.).min_h(0.);
    } else {
        box_el = box_el.h(target_editor_h);
    }

    let mut panel = col()
        .key("canvas-composer-panel")
        .w_full()
        .gap(6.)
        .pb(10.)
        .pt(if fill_space { 10. } else { 0. })
        .accepts_drag(|s: &AppState, paths| s.accepts_scratchpad_drop(paths))
        .on_drop_hover(|s: &mut AppState, over, _: &mut Tx| s.scratchpad.drop_hover = over)
        .on_drop_files(|s: &mut AppState, files, _: &mut Tx| {
            s.drop_scratchpad_composer_files(files.to_vec())
        });
    if !fill_space {
        panel = panel.child(
            row()
                .key("scratchpad-composer-resize")
                .w_full()
                .h(10.)
                .motion(Spring::NONE)
                .center()
                .hover(ui.accent.alpha(0.14))
                .press(ui.accent.alpha(0.22))
                .cursor(rune::Cursor::ResizeRow)
                .preserve_focus_on_press(true)
                .on_drag(move |s: &mut AppState, drag: &mut Drag, _: &mut Tx| {
                    s.scratchpad.resize_composer_height(session_id, drag);
                })
                .child(el().w(38.).h(3.).radius(2.).fill(ui.border)),
        );
    }
    if fill_space {
        panel = panel.flex_basis(0.).grow(1.).min_h(0.);
    } else {
        panel = panel.border_sides([1., 0., 0., 0.], ui.hairline);
    }

    let mut editor_wrap = col()
        .key("canvas-input-wrap")
        .w_full()
        .px(12.)
        .child(box_el);
    if fill_space {
        editor_wrap = editor_wrap.flex_basis(0.).grow(1.).min_h(0.);
    }

    panel
        .children(attachments_bar(ui, state, session_id, composer))
        .child(editor_wrap)
        .child(toolbar::composer_actions(ui, state, session_id, width))
}

fn canvas_surface(
    ui: &Ui,
    state: &AppState,
    session_id: usize,
    docked: bool,
    width: f32,
    overlays: &mut Vec<El>,
) -> El {
    let k = ui_kit(ui);
    let canvas = state.scratchpad.canvas(session_id);
    push_zoom_overlay(ui, state, &k, overlays);

    let mut surface = col()
        .key(if docked {
            "tab-scratchpad-dock"
        } else {
            "tab-scratchpad-layer"
        })
        .w_full()
        .h_full()
        .motion(Spring::NONE)
        .fill(ui.panel_bg)
        .accepts_drag(|s: &AppState, paths| s.accepts_scratchpad_drop(paths))
        .on_drop_hover(|s: &mut AppState, over, _: &mut Tx| s.scratchpad.drop_hover = over)
        .on_drop_files(|s: &mut AppState, files, _: &mut Tx| {
            s.drop_scratchpad_files(files.to_vec())
        })
        .on_mount(move |s: &mut AppState, _| {
            // Resizing or toggling the sidebar may replace both the dock and its
            // focused input. In full view the terminal is no longer a target.
            if (!docked || s.scratchpad.dock.editor_focused)
                && s.focused_id() == Some(session_id)
                && matches!(s.panel, Panel::None)
            {
                s.focus_canvas_editor();
            }
        })
        .on_key_preview(move |s: &mut AppState, ev: &rune::KeyEvent, tx| {
            if ev.mods != rune::Mods::NONE
                || !matches!(ev.key, rune::Key::Escape | rune::Key::Function(6))
            {
                return false;
            }
            let c = s.scratchpad.canvas(session_id);
            let edit = c
                .active()
                .filter(|_| c.view_mode == ArtifactViewMode::Source)
                .map_or(&c.composer.edit, |a| &a.source);
            if edit.preedit().is_some() || c.document_menu || s.scratchpad.zoom_target.is_some() {
                return false;
            }
            if ev.key == rune::Key::Function(6) {
                // Tab indents a draft. F6 moves between the editor and its
                // actions, unless the user assigned it to another shortcut.
                if crate::shortcuts::match_action(
                    &s.config.shortcuts,
                    ev,
                    crate::shortcuts::ShortcutAction::visible(),
                )
                .is_some()
                {
                    return false;
                }
                if !edit.focused {
                    s.focus_canvas_editor();
                } else if s.scratchpad.is_staging(session_id) {
                    tx.focus("canvas-cancel-upload", true);
                } else if c.view_mode == ArtifactViewMode::Source {
                    tx.focus_next_in("canvas-source-footer", true);
                } else {
                    tx.focus_next_in("canvas-format-actions", true);
                }
                return true;
            }
            s.back();
            true
        })
        .child(header_bar(ui, state, session_id, width, &k, overlays));

    if !state.session(session_id).is_some_and(|s| s.alive()) {
        surface = surface.child(
            text(tr!(ui, "canvas.unavailable"))
                .key("canvas-unavailable")
                .w_full()
                .px(12.)
                .py(4.)
                .font(label_font(11.5, 550.))
                .color(ui.body)
                .wrap_anywhere(),
        );
    } else if state.scratchpad.is_staging(session_id) {
        surface = surface.child(toolbar::upload_status(ui, session_id));
    }
    if canvas.waiting_count() > 0 {
        surface = surface.child(
            text(tr!(ui, "canvas.queued", count = canvas.waiting_count()))
                .key("canvas-waiting")
                .w_full()
                .px(12.)
                .py(4.)
                .font(label_font(11.5, 600.))
                .color(ui.warning)
                .wrap_anywhere(),
        );
    }
    if let Some(artifact) = canvas.active() {
        match canvas.view_mode {
            ArtifactViewMode::Read => {
                surface = surface
                    .child(read_body(ui, state, session_id, artifact, &k))
                    .child(composer_panel(
                        ui, state, session_id, canvas, false, width, &k,
                    ));
            }
            ArtifactViewMode::Source => {
                surface = surface.child(source_body(ui, state, session_id, artifact, &k));
            }
        }
    } else {
        surface = surface.child(composer_panel(
            ui, state, session_id, canvas, true, width, &k,
        ));
    }

    if docked {
        surface.border_sides([0., 0., 0., 1.], ui.border)
    } else {
        surface.absolute(0., 0.)
    }
}

pub(super) fn view(ui: &Ui, state: &AppState, width: f32, overlays: &mut Vec<El>) -> Option<El> {
    if !state.scratchpad_open() {
        return None;
    }
    let session_id = state.focused_id()?;
    Some(canvas_surface(
        ui, state, session_id, false, width, overlays,
    ))
}

pub(super) fn docked_view(
    ui: &Ui,
    state: &AppState,
    width: f32,
    overlays: &mut Vec<El>,
) -> Option<El> {
    if !state.scratchpad_dock_visible() {
        return None;
    }
    let session_id = state.focused_id()?;
    Some(canvas_surface(ui, state, session_id, true, width, overlays))
}
