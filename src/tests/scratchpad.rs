use super::*;
use crate::scratchpad::{ArtifactViewMode, CanvasLayout};

#[test]
fn canvas_menu_dock_full_and_close_flow() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    let tab_id = rt.state.focused_id().unwrap();

    // No idle toolbar slot. The tab menu and keyboard still open existing documents.
    assert!(rt.find("toggle-canvas").is_none());
    assert!(rt.find("tab-scratchpad-dock").is_none());
    assert!(rt.find("tab-scratchpad-layer").is_none());

    // The menu opens Docked split view by default.
    let active = rt.state.focused_id().unwrap();
    secondary_click(&mut rt, &format!("terminal-tab-{active}"));
    press_button(&mut rt, "tab-canvas");
    rt.frame(0.2);
    assert_eq!(rt.state.scratchpad.layout(tab_id), CanvasLayout::Docked);
    assert!(rt.find("tab-scratchpad-dock").is_some());
    assert!(rt.find("scratchpad-composer").is_some());

    // Expand to Full-pane overlay.
    press_button(&mut rt, "canvas-toggle-full");
    rt.frame(0.2);
    assert_eq!(rt.state.scratchpad.layout(tab_id), CanvasLayout::Full);
    assert!(rt.find("tab-scratchpad-layer").is_some());

    // Shrink back to Docked.
    press_button(&mut rt, "canvas-toggle-full");
    rt.frame(0.2);
    assert_eq!(rt.state.scratchpad.layout(tab_id), CanvasLayout::Docked);
    assert!(rt.find("tab-scratchpad-dock").is_some());

    // Close button returns to Closed.
    press_button(&mut rt, "canvas-close");
    rt.frame(0.2);
    assert_eq!(rt.state.scratchpad.layout(tab_id), CanvasLayout::Closed);
    assert!(rt.find("tab-scratchpad-dock").is_none());
    assert!(rt.find("tab-scratchpad-layer").is_none());

    // Keyboard shortcut opens Docked directly and toggles Closed.
    rt.update(|s, _| s.toggle_scratchpad());
    rt.frame(0.1);
    assert_eq!(rt.state.scratchpad.layout(tab_id), CanvasLayout::Docked);
    rt.update(|s, _| s.toggle_scratchpad());
    rt.frame(0.1);
    assert_eq!(rt.state.scratchpad.layout(tab_id), CanvasLayout::Closed);
}

#[test]
fn canvas_read_quote_and_source_diff_full_reset_flow() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    let tab_id = rt.state.focused_id().unwrap();

    rt.update(|s, _| {
        s.scratchpad.push_artifact(
            tab_id,
            "plan.md".into(),
            "# Plan\n\nFirst paragraph.\n\nSecond paragraph.".into(),
            None,
            true,
        );
    });
    rt.frame(0.2);
    assert!(rt.find("canvas-block-0").is_some());
    assert!(rt.find("canvas-block-1").is_some());
    assert!(rt.find("canvas-quote-1").is_some());

    // Quote block #1 directly into Composer.
    press_button(&mut rt, "canvas-quote-1");
    rt.frame(0.1);
    assert_eq!(
        rt.state.scratchpad.canvas(tab_id).composer.edit.text,
        "> First paragraph.\n\n"
    );

    // Switch to Source mode, edit, send diff, send full, and reset.
    rt.update(|s, _| {
        s.scratchpad.set_view_mode(tab_id, ArtifactViewMode::Source);
    });
    rt.frame(0.2);
    assert!(rt.find("canvas-source-editor").is_some());
    assert!(rt.find("canvas-source-reset").is_none());

    rt.update(|s, _| {
        s.scratchpad
            .active_source_mut(tab_id)
            .unwrap()
            .replace_text_recorded("# Plan\n\nUpdated paragraph.\n\nSecond paragraph.");
    });
    rt.frame(0.2);
    assert!(rt.find("canvas-source-reset").is_some());
    let diff = rt
        .state
        .scratchpad
        .canvas(tab_id)
        .active()
        .unwrap()
        .unified_diff()
        .expect("diff generated");
    assert!(diff.contains("-First paragraph."));
    assert!(diff.contains("+Updated paragraph."));

    press_button(&mut rt, "canvas-source-reset");
    rt.frame(0.1);
    assert!(
        !rt.state
            .scratchpad
            .canvas(tab_id)
            .active()
            .unwrap()
            .is_modified()
    );
    assert!(rt.find("canvas-source-reset").is_none());
}

#[test]
fn canvas_selection_and_file_drop_behavior() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    let tab_id = rt.state.focused_id().unwrap();

    rt.update(|s, _| s.open_text_in_canvas(tab_id, "selected terminal output".into()));
    rt.frame(0.2);
    assert!(rt.state.scratchpad_dock_visible());
    assert_eq!(
        rt.state
            .scratchpad
            .canvas(tab_id)
            .active()
            .unwrap()
            .original,
        "selected terminal output"
    );

    let dir = tempfile::tempdir().unwrap();
    let md_path = dir.path().join("notes.md");
    std::fs::write(&md_path, "# Dropped Note\n\nHello canvas.").unwrap();
    rt.update(|s, _| s.drop_scratchpad_files(vec![md_path]));
    rt.frame(0.2);
    assert_eq!(
        rt.state.scratchpad.canvas(tab_id).active().unwrap().title,
        "notes.md"
    );
    assert!(
        rt.state
            .scratchpad
            .canvas(tab_id)
            .composer
            .attachments
            .is_empty()
    );

    let png_path = dir.path().join("shot.png");
    std::fs::write(
        &png_path,
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15c\x89\x00\x00\x00\nIDATx\x9cc\x00\x01\x00\x00\x05\x00\x01\r\n-\xb4\x00\x00\x00\x00IEND\xaeB`\x82",
    )
    .unwrap();
    rt.update(|s, _| s.drop_scratchpad_files(vec![png_path]));
    rt.frame(0.2);
    assert_eq!(
        rt.state
            .scratchpad
            .canvas(tab_id)
            .composer
            .attachments
            .len(),
        1
    );
    assert!(rt.state.scratchpad.canvas(tab_id).composer.attachments[0].is_image);
}

#[cfg(unix)]
#[test]
fn exited_shell_keeps_canvas_accessible_and_requires_confirmation_to_discard() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.);
    let id = rt.state.focused_id().unwrap();
    rt.update(|s, _| {
        s.open_scratchpad();
        s.scratchpad
            .canvas_mut(id)
            .composer
            .replace_text("unfinished");
        s.session(id).unwrap().send(b"exit 0\r");
    });
    assert!(wait(&mut rt, |s| !s.session(id).unwrap().alive()));
    rt.frame(0.2);
    assert!(rt.find("canvas-unavailable").is_some());
    assert!(rt.find("scratchpad-composer").is_some());
    press_button(&mut rt, "canvas-close");
    rt.frame(0.2);
    rt.key(Key::Enter.into());
    rt.frame(0.2);
    assert!(rt.find("confirmation").is_some());
    assert!(rt.find("keep-terminal").is_none());
    press_button(&mut rt, "confirm-cancel");
    rt.frame(0.2);
    let active = rt.state.focused_id().unwrap();
    secondary_click(&mut rt, &format!("terminal-tab-{active}"));
    press_button(&mut rt, "tab-canvas");
    rt.frame(0.2);
    assert_eq!(
        rt.state.scratchpad.canvas(id).composer.edit.text,
        "unfinished"
    );
    let before = rt.state.session(id).unwrap().input_version();
    rt.update(|s, _| s.inject_scratchpad());
    assert_eq!(rt.state.session(id).unwrap().input_version(), before);
    assert_eq!(
        rt.state.scratchpad.canvas(id).composer.edit.text,
        "unfinished"
    );
    press_button(&mut rt, "canvas-close");
    rt.frame(0.2);
    press_button(&mut rt, "close-exited-0");
    rt.frame(0.2);
    assert!(rt.find("confirmation").is_some());
    press_button(&mut rt, "confirm-remove");
    rt.frame(0.2);
    assert!(rt.state.session(id).is_none());
    assert!(!rt.state.scratchpad.canvas(id).has_unsent_edits());
}

#[cfg(unix)]
#[test]
fn composer_send_stays_docked_and_stale_submit_is_cancelled() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    let tab_id = rt.state.focused_id().unwrap();

    rt.update(|s, _| {
        s.open_scratchpad();
        s.scratchpad.canvas_mut(tab_id).composer.edit = rune::TextEdit::new("echo hello");
        s.inject_scratchpad();
    });
    rt.frame(0.02);
    assert!(
        rt.state.scratchpad_dock_visible(),
        "Canvas must stay docked after send"
    );
    assert!(rt.state.scratchpad.canvas(tab_id).composer.is_empty());
    assert!(rt.state.has_pending_submits());

    // Simulate user typing into terminal before 60ms Enter fires -> version fence cancels stale Enter!
    rt.update(|s, _| {
        s.session(tab_id).unwrap().send(b"x");
        assert!(!s.tick_canvas_submits(s.last_clock + 1.0));
    });
    assert!(!rt.state.has_pending_submits());

    // Insert-only never schedules auto-submit.
    rt.update(|s, _| {
        s.scratchpad.canvas_mut(tab_id).composer.edit = rune::TextEdit::new("echo draft");
        s.inject_scratchpad_only();
    });
    assert!(!rt.state.has_pending_submits());
    assert!(rt.state.scratchpad_dock_visible());
}

#[cfg(unix)]
#[test]
fn daemon_note_delivery_auto_opens_focused_and_badges_background_with_lightbox() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    let srv_sock = sock.clone();
    let server = std::thread::spawn(move || {
        let _ = retty_daemon::run_blocking(&srv_sock);
    });

    let mut cfg = local_config();
    cfg.persist_sessions = true;
    cfg.save(&dir.path().join("config.json")).unwrap();

    let connect_sock = sock.clone();
    let state = AppState::open(dir.path().to_path_buf(), || {
        for _ in 0..200 {
            if let Ok(link) = remote::DaemonLink::connect(connect_sock.clone()) {
                return Ok(Some(link));
            }
            thread::sleep(Duration::from_millis(15));
        }
        Err("daemon did not start".to_owned())
    });

    let mut rt = runtime(state);
    rt.frame(0.0);
    let t1 = rt.state.focused_id().unwrap();
    rt.update(|s, _| s.add_terminal());
    let t2 = rt.state.focused_id().unwrap();
    rt.state.activate_terminal(t1);
    rt.frame(0.2);

    let s1 = rt.state.session(t1).unwrap().daemon_id().unwrap();
    let s2 = rt.state.session(t2).unwrap().daemon_id().unwrap();

    let png_path = dir.path().join("plot.png");
    std::fs::write(
        &png_path,
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15c\x89\x00\x00\x00\nIDATx\x9cc\x00\x01\x00\x00\x05\x00\x01\r\n-\xb4\x00\x00\x00\x00IEND\xaeB`\x82",
    )
    .unwrap();
    let img_bytes = std::fs::read(&png_path).unwrap();
    let img_file = std::fs::File::open(&png_path).unwrap();
    let mut images = vec![(
        retty_daemon::NoteImageOffer {
            src: "plot.png".into(),
            name: "plot.png".into(),
            bytes: img_bytes.len() as u64,
        },
        img_file,
    )];

    // Push to focused session s1 -> auto-opens Docked Canvas and fetches bundled image.
    retty_daemon::Client::post_note(
        &sock,
        "Plot Review".into(),
        Some(s1),
        "![plot](plot.png)",
        &mut images,
    )
    .unwrap();
    assert!(wait(&mut rt, |s| {
        s.scratchpad.canvas(t1).active().is_some_and(|a| {
            a.title == "Plot Review" && s.scratchpad.resolve_artifact_image(a, "plot.png").is_some()
        })
    }));
    rt.frame(0.2);
    assert!(rt.state.scratchpad_dock_visible());
    assert!(rt.find("canvas-header").is_some());

    // Push to background session s2 -> increments unread badge without stealing focus.
    retty_daemon::Client::post_note(
        &sock,
        "Bg Update".into(),
        Some(s2),
        "Background summary.",
        &mut [],
    )
    .unwrap();
    assert!(wait(&mut rt, |s| s.scratchpad.unread(t2) == 1));
    rt.frame(0.2);
    assert!(rt.find(&format!("tab-scratchpad-unread-{t2}")).is_some());
    assert_eq!(rt.state.focused_id(), Some(t1));

    // Lightbox opens and closes cleanly via Escape.
    let img = rt.state.scratchpad.test_rgba_image(4, 4, vec![255; 64]);
    rt.update(|s, _| s.scratchpad.open_zoom("plot.png", "plot", img));
    rt.frame(0.2);
    assert!(rt.find("image-preview").is_some());
    rt.update(|s, _| s.back());
    rt.frame(0.2);
    assert!(rt.find("image-preview").is_none());

    if let Ok(mut client) = retty_daemon::Client::connect(&sock) {
        let _ = client.shutdown(true);
    }
    let _ = server.join();
}

#[test]
fn docked_canvas_never_oscillates_at_mid_width_or_narrow_viewport() {
    let mut state = state_with_terminal();
    state.sidebar_open = false;
    let mut rt = runtime(state);
    rt.set_viewport((960.0, 640.0), 1.0);
    rt.frame(0.0);
    let tab_id = rt.state.focused_id().unwrap();

    rt.update(|s, _| {
        s.scratchpad.push_artifact(
            tab_id,
            "arch.md".into(),
            "# Title\n\n---\n\nParagraph.".into(),
            None,
            true,
        );
    });
    // Workspace width 960px has post-split terminal width ~518px < 560px; must remain stably Docked.
    for frame in 0..10 {
        rt.frame(0.05);
        assert!(
            rt.state.scratchpad_dock_visible(),
            "frame {frame}: expected stable Docked mode at 960px"
        );
        assert!(
            !rt.state.scratchpad_open(),
            "frame {frame}: must not bounce to Full overlay at 960px"
        );
        assert!(rt.find("tab-scratchpad-dock").is_some());
        assert!(rt.find("tab-scratchpad-layer").is_none());
    }
    // Thematic break `---` block (#1) must not render an orphan Quote button.
    assert!(rt.find("canvas-quote-0").is_some());
    assert!(rt.find("canvas-quote-1").is_none());
    assert!(rt.find("canvas-quote-2").is_some());

    // Narrow workspace (< 720px) falls back cleanly and stably to Full overlay.
    rt.set_viewport((500.0, 640.0), 1.0);
    for frame in 0..5 {
        rt.frame(0.05);
        assert!(
            rt.state.scratchpad_open(),
            "frame {frame}: expected stable Full fallback at 500px"
        );
        assert!(!rt.state.scratchpad_dock_visible());
        assert!(rt.find("tab-scratchpad-layer").is_some());
    }
}

#[test]
fn canvas_focus_tracks_the_visible_editor_across_clicks_escape_and_resizes() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.);
    let id = rt.state.focused_id().unwrap();
    let before = rt.state.session(id).unwrap().input_version();
    let active = rt.state.focused_id().unwrap();
    secondary_click(&mut rt, &format!("terminal-tab-{active}"));
    press_button(&mut rt, "tab-canvas");
    rt.frame(0.2);
    type_text(&mut rt, "abc");
    rt.ime(rune::Ime::Preedit("zhong".into(), None, Vec::new()));
    rt.ime(rune::Ime::Commit("中".into()));
    rt.frame(0.1);
    assert_eq!(rt.state.scratchpad.canvas(id).composer.edit.text, "abc中");
    rt.key(Key::Escape.into());
    rt.frame(0.1);
    assert!(rt.state.scratchpad_dock_visible());
    assert!(!rt.state.scratchpad_dock_captures_input());
    let ([x, y, w, h], _) = rt.presented("tab-scratchpad-dock").unwrap();
    rt.pointer_down(x + w * 0.5, y + h * 0.65);
    rt.pointer_up(x + w * 0.5, y + h * 0.65);
    rt.frame(0.1);
    type_text(&mut rt, "d");
    rt.frame(0.1);
    assert_eq!(rt.state.scratchpad.canvas(id).composer.edit.text, "abc中d");
    rt.key(Key::Escape.into());
    rt.frame(0.1);
    rt.set_viewport(
        (
            crate::scratchpad::DOCK_MIN_WIDTH + ui::sidebar_width(914.) - 1.,
            600.,
        ),
        1.,
    );
    for _ in 0..3 {
        rt.frame(0.1);
    }
    assert!(rt.state.scratchpad_open());
    press_button(&mut rt, "canvas-toggle-full");
    assert_eq!(rt.state.scratchpad.layout(id), CanvasLayout::Docked);
    type_text(&mut rt, "e");
    rt.frame(0.1);
    rt.set_viewport(
        (
            crate::scratchpad::DOCK_MIN_WIDTH + ui::sidebar_width(915.),
            600.,
        ),
        1.,
    );
    for _ in 0..3 {
        rt.frame(0.1);
    }
    assert!(rt.state.scratchpad_dock_visible());
    type_text(&mut rt, "f");
    rt.frame(0.1);
    assert_eq!(
        rt.state.scratchpad.canvas(id).composer.edit.text,
        "abc中def"
    );
    assert_eq!(rt.state.session(id).unwrap().input_version(), before);
}

#[test]
fn canvas_toolbar_is_reachable_without_stealing_tab_from_markdown_indentation() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.);
    let id = rt.state.focused_id().unwrap();
    let before = rt.state.session(id).unwrap().input_version();
    let active = rt.state.focused_id().unwrap();
    secondary_click(&mut rt, &format!("terminal-tab-{active}"));
    press_button(&mut rt, "tab-canvas");
    rt.frame(0.2);
    rt.key(Key::Tab.into());
    rt.frame(0.1);
    assert_eq!(rt.state.scratchpad.canvas(id).composer.edit.text, "  ");
    rt.key(Key::Function(6).into());
    rt.frame(0.1);
    assert_eq!(focused_key(&rt).as_deref(), Some("scratchpad-attach"));
    rt.key(Key::Function(6).into());
    rt.frame(0.1);
    rt.frame(0.1);
    assert!(rt.state.scratchpad.canvas(id).composer.edit.focused);
    rt.key(Key::Function(6).into());
    rt.frame(0.1);
    assert_eq!(focused_key(&rt).as_deref(), Some("scratchpad-attach"));
    rt.key(Key::Escape.into());
    rt.frame(0.1);
    assert!(!rt.state.scratchpad_dock_captures_input());
    assert_eq!(rt.state.session(id).unwrap().input_version(), before);
}

#[test]
fn terminal_find_stays_inside_the_left_pane_at_both_canvas_divider_limits() {
    let mut rt = runtime(state_with_terminal());
    rt.set_viewport(
        (
            crate::scratchpad::DOCK_MIN_WIDTH + ui::sidebar_width(915.),
            580.,
        ),
        1.,
    );
    rt.frame(0.);
    rt.update(|s, _| s.open_scratchpad());
    rt.frame(0.3);
    let id = rt.state.focused_id().unwrap();
    for distance in [-260., 410.] {
        let (x, y) = rt.find("scratchpad-dock-divider").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_move(x + distance, y);
        rt.pointer_up(x + distance, y);
        rt.frame(0.3);
        rt.key(Key::Command('f').into());
        rt.frame(0.3);
        rt.frame(0.3);
        let ([left, _, width, _], _) = rt.presented("main").unwrap();
        if distance < 0. {
            assert!(width < 348., "expected compact search, width={width}");
        } else {
            assert!(width > 348., "expected regular search, width={width}");
        }
        for key in [
            "search-bar",
            interact::SEARCH_FIELD,
            "search-older",
            "search-newer",
            "search-close",
        ] {
            let ([x, _, w, _], _) = rt.presented(key).unwrap();
            assert!(
                x >= left && x + w <= left + width + 0.5 && w >= 20.,
                "{key}: [{x}, {w}] vs [{left}, {width}]"
            );
        }
        assert_eq!(
            focused_key(&rt).as_deref(),
            Some(interact::SEARCH_FIELD),
            "distance {distance}"
        );
        type_text(&mut rt, "terminal");
        rt.frame(0.1);
        assert_eq!(
            rt.state.search.as_ref().unwrap().edit.text,
            "terminal",
            "distance {distance}, focus {:?}",
            focused_key(&rt)
        );
        assert!(rt.state.scratchpad.canvas(id).composer.is_empty());
        press_button(&mut rt, "search-close");
        rt.frame(0.3);
        assert!(rt.state.search.is_none());
    }
}

#[test]
fn canvas_document_menu_reset_undo_and_discard_are_scoped_to_the_active_file() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.);
    let id = rt.state.focused_id().unwrap();
    rt.update(|s, _| {
        s.open_scratchpad();
        for i in 0..6 {
            s.scratchpad.push_artifact(
                id,
                format!("report-number-{i}-long-title.md"),
                "before".into(),
                None,
                true,
            );
        }
    });
    for _ in 0..3 {
        rt.frame(0.1);
    }
    let c = rt.state.scratchpad.canvas(id);
    let first = c.artifacts[0].id;
    let active = c.active_artifact.unwrap();
    let ([left, _, width, _], _) = rt.presented("canvas-tabs").unwrap();
    let ([x, _, w, _], _) = rt.presented(&format!("canvas-pill-{active}")).unwrap();
    assert!(
        x >= left - 1. && x + w <= left + width + 1.,
        "{left} {width} {x} {w}"
    );
    press_button(&mut rt, "canvas-documents");
    rt.frame(0.2);
    assert!(rt.state.scratchpad.canvas(id).document_menu);
    press_button(&mut rt, &format!("canvas-open-document-{first}"));
    rt.frame(0.2);
    assert_eq!(rt.state.scratchpad.canvas(id).active_artifact, Some(first));
    rt.update(|s, _| {
        s.scratchpad.set_view_mode(id, ArtifactViewMode::Source);
        s.focus_canvas_editor();
    });
    rt.frame(0.1);
    type_text(&mut rt, "edit");
    rt.frame(0.1);
    let modified = rt
        .state
        .scratchpad
        .canvas(id)
        .active()
        .unwrap()
        .source
        .text
        .clone();
    assert!(modified.contains("edit"));
    press_button(&mut rt, "canvas-source-reset");
    rt.frame(0.1);
    assert!(
        !rt.state
            .scratchpad
            .canvas(id)
            .active()
            .unwrap()
            .is_modified()
    );
    rt.update(|s, _| s.scratchpad.active_source_mut(id).unwrap().undo());
    rt.frame(0.1);
    let close = format!("canvas-artifact-close-{first}");
    press_button(&mut rt, &close);
    rt.frame(0.3);
    assert!(rt.find("remove-prompt").is_some());
    press_button(&mut rt, "confirm-cancel");
    rt.frame(0.3);
    assert_eq!(
        rt.state.scratchpad.canvas(id).active().unwrap().source.text,
        modified
    );
    press_button(&mut rt, &close);
    rt.frame(0.3);
    press_button(&mut rt, "confirm-remove");
    rt.frame(0.3);
    assert_eq!(rt.state.scratchpad.canvas(id).artifacts.len(), 5);
    assert!(rt.state.session(id).unwrap().alive());
}
