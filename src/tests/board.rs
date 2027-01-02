//! Workspace inspector workflows against a real, isolated daemon and Rune viewport.
use super::*;
use crate::board::BoardSection;
use retty_daemon::{BoardControlAction, BoardControlOp, BoardPostRequest, Client};

struct Workspace {
    dir: tempfile::TempDir,
    socket: std::path::PathBuf,
    server: Option<thread::JoinHandle<std::io::Result<()>>>,
    page: String,
}

impl Workspace {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        let mut cfg = local_config();
        cfg.persist_sessions = true;
        cfg.save(&dir.path().join("config.json")).unwrap();
        let mut board = Self {
            dir,
            socket,
            server: None,
            page: cfg.pages[0].id.clone(),
        };
        board.start();
        board
    }

    fn start(&mut self) {
        let path = self.socket.clone();
        self.server = Some(thread::spawn(move || retty_daemon::run_blocking(&path)));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while Client::connect(&self.socket).is_err() {
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop(&mut self) {
        if let Some(server) = self.server.take() {
            if let Ok(mut client) = Client::connect(&self.socket) {
                let _ = client.shutdown(true);
            }
            server.join().unwrap().unwrap();
        }
    }

    fn client(&self) -> Client {
        Client::connect(&self.socket).unwrap()
    }

    fn post(&self, c: &mut Client, to: &str, refs: &[&str]) -> u64 {
        self.post_to(c, &[to], refs)
    }

    fn post_to(&self, c: &mut Client, to: &[&str], refs: &[&str]) -> u64 {
        c.board_post(
            self.page.clone(),
            BoardPostRequest {
                from: "otter".into(),
                session_id: None,
                to: to.iter().map(|s| (*s).to_owned()).collect(),
                reply_to: None,
                refs: refs.iter().map(|s| s.to_string()).collect(),
                summary: "Inspect this change".into(),
                body: "## Scope\n- [x] Board view".into(),
            },
        )
        .unwrap()
        .message
        .seq
    }

    fn open(&self) -> Runtime<AppState> {
        let socket = self.socket.clone();
        let state = AppState::open(self.dir.path().to_path_buf(), || {
            remote::DaemonLink::connect(socket.clone()).map(Some)
        });
        let mut rt = runtime(state);
        rt.frame(0.);
        rt.update(|s, _| s.open_workspace_blackboard(&self.page));
        assert!(wait(&mut rt, |s| s.board_ui.watching()));
        rt.frame(0.2);
        rt
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.stop();
    }
}

#[test]
fn task_saves_silently_then_assigns_the_same_text_to_the_renamed_pty() {
    use retty_daemon::{BoardActivity, BoardMemberStatus};
    let board = Workspace::new();
    let mut c = board.client();
    let mut rt = board.open();
    let tab = rt.state.focused_session().unwrap();
    let id = tab.daemon_id().unwrap();
    let original = rt.state.terminal_handle(tab.id).unwrap().to_owned();
    let body = "# Release\n- Review the files\n- Tell the next person";
    press_button(&mut rt, "board-section-setup");
    rt.frame(0.2);
    assert!(rt.find("board-standby-prompt").is_some());
    press_button(&mut rt, "board-copy-standby");
    rt.frame(0.2);
    assert!(rt.state.board_ui.snapshot.as_ref().unwrap().task.is_none());
    press_button(&mut rt, "board-section-task");
    rt.frame(0.2);
    press_button(&mut rt, "board-new-task");
    rt.frame(0.2);
    assert!(rt.find("board-task-editor").is_some());
    rt.update(|s, _| s.board_task_body_field().text = body.into());
    rt.frame(0.2);
    // Two-mode Markdown preview in Task editor renders Markdown without WYSIWYG.
    press_button(&mut rt, "board-task-mode-preview");
    rt.frame(0.1);
    assert!(rt.find("board-task-preview-pane").is_some());
    assert!(rt.find("board-task-body").is_none());
    press_button(&mut rt, "board-task-mode-edit");
    rt.frame(0.1);
    assert!(rt.find("board-task-body").is_some());
    press_button(&mut rt, "board-task-save");
    assert!(wait(&mut rt, |s| s.board_ui.task_draft.is_none()
        && s.board_ui.snapshot.as_ref().is_some_and(|snap| snap
            .task
            .as_ref()
            .is_some_and(|t| t.body == body))));
    let saved = c.board_export_snapshot(board.page.clone(), None).unwrap();
    assert!(saved.messages.is_empty());
    assert_eq!(saved.task.as_ref().unwrap().updated_by, "human");
    rt.frame(0.2);
    press_button(&mut rt, "board-section-task");
    rt.frame(0.2);
    press_button(&mut rt, "board-task-edit");
    rt.frame(0.2);
    press_button(&mut rt, &format!("board-assignee-{original}"));
    rt.frame(0.2);
    assert_eq!(
        rt.state.board_ui.task_draft.as_ref().unwrap().to.text,
        original
    );
    c.board_status(
        board.page.clone(),
        id,
        Some(BoardMemberStatus {
            agent: "Build Agent".into(),
            state: BoardActivity::Working,
            task: "Prepare the report".into(),
        }),
    )
    .unwrap();
    assert!(wait(&mut rt, |s| s
        .board_ui
        .task_draft
        .as_ref()
        .is_some_and(|d| d.to.text == "buildagent01")));
    rt.frame(0.2);
    press_button(&mut rt, "board-task-save");
    assert!(wait(&mut rt, |s| s.board_ui.section
        == BoardSection::Discussion
        && s.board_ui
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.messages.len() == 1)));
    let posted = c.board_export_snapshot(board.page.clone(), None).unwrap();
    assert_eq!(posted.task, saved.task);
    let msg = &posted.messages[0];
    assert_eq!(msg.to, ["buildagent01"]);
    assert_eq!(msg.from, "human");
    assert_eq!(msg.body.as_deref(), Some(body));
    assert_eq!(msg.recipient_sessions["buildagent01"], id);
    assert_eq!(posted.human_unread, Some(0));
    assert!(rt.state.board_ui.task_draft.is_none());
}

#[test]
fn stale_task_edits_keep_the_draft_and_cannot_clobber_newer_instructions() {
    use retty_daemon::BoardTaskOp;
    let board = Workspace::new();
    let mut c = board.client();
    let mut rt = board.open();
    press_button(&mut rt, "board-section-task");
    rt.frame(0.2);
    press_button(&mut rt, "board-new-task");
    rt.frame(0.2);
    rt.update(|s, _| {
        s.board_task_body_field().text = "local draft".into();
        s.board_task_to_field().text = "worker01".into();
    });
    c.board_task(
        board.page.clone(),
        BoardTaskOp {
            to: Vec::new(),
            body: Some("another editor".into()),
            actor: "worker01".into(),
            session_id: None,
            expect_rev: Some(0),
            remove: false,
            force: false,
            lock: None,
        },
    )
    .unwrap();
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .is_some_and(|snap| snap.task.is_some())));
    rt.frame(0.2);
    assert!(rt.find("board-task-copy-draft").is_some());
    rt.update(|s, _| s.board_save_task());
    assert!(wait(&mut rt, |s| !s.board_ui.busy && s.board_ui.watching()));
    rt.frame(0.2);
    let draft = rt.state.board_ui.task_draft.as_ref().unwrap();
    assert_eq!(draft.body.text, "local draft");
    assert_eq!(draft.to.text, "worker01");
    assert_eq!(draft.expect_rev, 0);
    let current = c.board_export_snapshot(board.page.clone(), None).unwrap();
    assert!(current.messages.is_empty());
    assert_eq!(current.task.unwrap().body, "another editor");
    press_button(&mut rt, "board-task-reload");
    rt.frame(0.2);
    let draft = rt.state.board_ui.task_draft.as_ref().unwrap();
    assert_eq!(draft.body.text, "another editor");
    assert!(draft.to.text.is_empty());
    rt.update(|s, _| {
        s.board_task_body_field().text = "committed".into();
        s.board_save_task();
        s.board_task_body_field().text = "newer edit during save".into();
    });
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .and_then(|snap| snap.task.as_ref())
        .is_some_and(|t| t.body == "committed")));
    assert_eq!(
        rt.state.board_ui.task_draft.as_ref().unwrap().body.text,
        "newer edit during save"
    );
    rt.frame(0.2);
    press_button(&mut rt, "board-task-cancel");
    rt.frame(0.2);
    press_button(&mut rt, "board-task-remove");
    rt.frame(0.2);
    assert!(rt.find("board-task-confirm-remove").is_some());
    press_button(&mut rt, "board-task-confirm-remove");
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .is_some_and(|snap| snap.task.is_none())));
    assert!(
        c.board_export_snapshot(board.page.clone(), None)
            .unwrap()
            .messages
            .is_empty()
    );
}

#[test]
fn watch_reconnects_with_a_fresh_snapshot_and_preserves_the_draft() {
    let mut board = Workspace::new();
    board.post(&mut board.client(), "human", &[]);
    let mut rt = board.open();
    rt.update(|s, _| s.board_composer_body_field().text = "Keep this while reconnecting".into());
    board.stop();
    assert!(wait(&mut rt, |s| s.board_ui.retry_at.is_some()));
    assert!(rt.state.board_ui.error.is_none());
    assert!(rt.find("board-msg-toggle-1").is_some());
    let retry = rt.state.board_ui.retry_at;
    rt.frame(0.05);
    assert_eq!(rt.state.board_ui.retry_at, retry);
    assert!(!rt.state.board_ui.watching());
    board.start();
    board.post(&mut board.client(), "all", &[]);
    assert!(wait(&mut rt, |s| s.board_ui.watching()
        && s.board_ui
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.latest_seq == 2)));
    assert!(rt.state.board_ui.retry_at.is_none());
    assert_eq!(
        rt.state.board_ui.composer_body.text,
        "Keep this while reconnecting"
    );
    board.post(&mut board.client(), "all", &[]);
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .unwrap()
        .latest_seq
        == 3));
}

#[test]
fn inbox_only_acknowledges_opened_posts_and_follows_an_older_ref_in_place() {
    let board = Workspace::new();
    let mut c = board.client();
    assert_eq!(board.post(&mut c, "human", &[]), 1);
    for _ in 0..99 {
        board.post(&mut c, "jade", &[]);
    }
    // Agent-only `@all` broadcast must not enter human's inbox or unread count.
    assert_eq!(board.post(&mut c, "all", &[]), 101);
    let latest = board.post_to(&mut c, &["all", "human"], &["#1", "src/app.rs:22"]);
    assert_eq!(latest, 102);
    let mut rt = board.open();
    assert_eq!(
        rt.state.board_ui.snapshot.as_ref().unwrap().messages.len(),
        100
    );
    assert_eq!(
        rt.state.board_ui.snapshot.as_ref().unwrap().human_unread,
        Some(2)
    );
    assert!(rt.find("board-unread-101").is_none());
    assert!(rt.find("board-human-read-101").is_none());
    assert!(rt.find("board-msg-ack-101").is_none());
    assert!(rt.find("board-readers-101").is_none());
    // Unread post addressed to human renders its body & explicit "Mark read" button
    // immediately without auto-acking.
    assert!(rt.find("board-unread-102").is_some());
    assert!(rt.find("board-human-read-102").is_none());
    assert!(rt.find("board-msg-detail-102").is_some());
    assert!(rt.find("board-msg-ack-102").is_some());
    assert!(rt.find("board-ref-102-1").is_some());
    press_button(&mut rt, "board-msg-ack-102");
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .unwrap()
        .human_unread
        == Some(1)));
    assert!(rt.find("board-unread-102").is_none());
    assert!(rt.find("board-read-102").is_some());
    assert!(rt.find("board-msg-ack-102").is_none());
    assert!(rt.find("board-readers-102").is_some());
    // Clicking `#1` jumps to the older page and shows `#1` without auto-acking.
    press_button(&mut rt, "board-ref-102-0");
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .is_some_and(|snap| snap.messages.len() == 102)));
    rt.frame(0.3);
    assert!(rt.find("board-msg-detail-1").is_some());
    assert_eq!(
        rt.state.board_ui.snapshot.as_ref().unwrap().human_unread,
        Some(1)
    );
    assert!(rt.find("board-msg-ack-1").is_some());
    press_button(&mut rt, "board-msg-ack-1");
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .unwrap()
        .human_unread
        == Some(0)));
    rt.frame(0.4);
    assert!(rt.find("board-msg-detail-1").is_some());
    assert!(rt.find("board-msg-ack-1").is_none());
    let rect = rt.presented("board-msg-toggle-1").unwrap().0;
    let bottom = rt.presented("board-composer").unwrap().0[1];
    assert!(
        rect[1] > 0. && rect[1] + rect[3] <= bottom + 1.,
        "{rect:?}, footer starts at {bottom}"
    );
    assert!(rt.find("board-msg-card-102").is_none());
    assert!(rt.find("board-msg-card-2").is_some());
    assert!(rt.find("board-newer").is_some());
    press_button(&mut rt, "board-newer");
    rt.frame(0.3);
    assert!(rt.find("board-msg-card-1").is_none());
    assert!(rt.find("board-msg-card-101").is_some());
    assert!(rt.find("board-msg-card-102").is_some());
    assert!(rt.find("board-msg-card-2").is_none());
    rt.update(|s, _| s.board_page_through(Some(2)));
    rt.frame(0.3);
    assert!(rt.find("board-msg-card-2").is_some());
    assert!(rt.find("board-msg-card-3").is_none());
    press_button(&mut rt, "board-section-inbox");
    rt.frame(0.3);
    assert!(rt.find("board-empty-messages").is_some());
    assert!(rt.find("board-msg-card-1").is_none());
    press_button(&mut rt, "board-inbox-filter-all");
    rt.frame(0.3);
    assert!(rt.find("board-msg-card-1").is_some());
    assert!(rt.find("board-msg-card-102").is_some());
    assert!(rt.find("board-msg-card-101").is_none());
    let snap = c
        .board_show(board.page.clone(), Some(2), false, true)
        .unwrap();
    assert_eq!(snap.total_messages, 102);
    assert!(snap.messages[0].read_by.is_empty());
    assert_eq!(snap.messages[1].read_by, ["human"]);
}

#[test]
fn archive_view_preserves_live_drafts_but_never_retargets_them_to_a_new_round() {
    let board = Workspace::new();
    let mut c = board.client();
    let control = |action| BoardControlOp {
        action,
        actor: "human".into(),
        session_id: None,
        reason: None,
    };
    board.post(&mut c, "human", &[]);
    let id = c
        .board_control(
            board.page.clone(),
            control(BoardControlAction::Archive {
                label: None,
                keep_locked: false,
            }),
        )
        .unwrap()
        .archived_id
        .unwrap();
    assert_eq!(board.post(&mut c, "human", &[]), 1);
    let mut rt = board.open();
    rt.update(|s, _| {
        s.board_reply_to(1, "otter");
        s.board_composer_body_field().text = "pending reply".into();
        s.board_composer_refs_field().text = "#1\nsrc/board.rs:42".into();
        s.board_edit_task();
        s.board_task_body_field().text = "unpublished task".into();
        s.board_task_to_field().text = "otter".into();
    });
    for reset in [false, true] {
        rt.update(|s, _| s.board_open_archive(id.clone()));
        assert!(wait(&mut rt, |s| s.board_ui.viewing_archive.as_ref()
            == Some(&id)));
        if reset {
            c.board_control(
                board.page.clone(),
                control(BoardControlAction::Clear { keep_locked: false }),
            )
            .unwrap();
            assert_eq!(board.post(&mut c, "human", &[]), 1);
        }
        rt.update(|s, _| s.board_close_archive());
        assert!(wait(&mut rt, |s| s.board_ui.viewing_archive.is_none()
            && s.board_ui.watching()));
        assert_eq!(rt.state.board_ui.reply_to, (!reset).then_some(1));
        assert_eq!(rt.state.board_ui.composer_body.text, "pending reply");
        assert_eq!(
            rt.state.board_ui.composer_refs.text,
            if reset {
                "src/board.rs:42"
            } else {
                "#1\nsrc/board.rs:42"
            }
        );
        rt.update(|s, tx| s.board_open_task(tx));
        rt.frame(0.2);
        assert_eq!(rt.find("board-task-copy-draft").is_some(), reset);
        let draft = rt.state.board_ui.task_draft.as_ref().unwrap();
        assert_eq!(draft.body.text, "unpublished task");
        assert_eq!(draft.epoch, 1);
    }
    // Both rounds had no saved Task (rev 0). The original epoch must still
    // be sent to the daemon even if the UI's disabled button is bypassed.
    rt.update(|s, _| s.board_save_task());
    assert!(wait(&mut rt, |s| !s.board_ui.busy && s.board_ui.watching()));
    let live = c.board_export_snapshot(board.page.clone(), None).unwrap();
    assert!(live.task.is_none());
    assert_eq!(live.messages.len(), 1);
    assert!(rt.state.board_ui.task_draft.is_some());
}

#[test]
fn live_updates_keep_the_draft_and_reset_reply_identity_on_a_new_round() {
    let board = Workspace::new();
    let mut c = board.client();
    board.post(&mut c, "human", &[]);
    let mut rt = board.open();
    // Direct `@human` posts are expanded by default; Reply is ready immediately.
    press_button(&mut rt, "board-msg-reply-1");
    rt.frame(0.1);
    assert_eq!(rt.state.board_ui.composer_to.text, "otter");
    assert_eq!(focused_key(&rt).as_deref(), Some("board-composer-body"));
    rt.update(|s, _| s.board_composer_body_field().text = "Review complete".into());
    board.post(&mut c, "jade", &[]);
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .unwrap()
        .latest_seq
        == 2));
    assert_eq!(rt.state.board_ui.reply_to, Some(1));
    assert_eq!(rt.state.board_ui.composer_body.text, "Review complete");
    // Adding refs opens inline composer extras without hiding the conversation.
    press_button(&mut rt, "board-add-ref");
    rt.frame(0.2);
    assert_eq!(rt.state.board_ui.section, BoardSection::Discussion);
    assert!(rt.state.board_ui.compose_extras_open);
    assert!(rt.find("board-msg-card-1").is_some());
    assert!(rt.find("board-composer-refs").is_some());
    rt.update(|s, _| s.board_composer_refs_field().text = "#2\nsrc/ui/board.rs:42".into());
    rt.frame(0.2);
    press_button(&mut rt, "board-composer-send");
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .unwrap()
        .latest_seq
        == 3));
    let snap = c
        .board_show(board.page.clone(), Some(3), false, true)
        .unwrap();
    let reply = &snap.messages[2];
    assert_eq!(reply.to, ["otter"]);
    assert_eq!(reply.reply_to, Some(1));
    assert!(serde_json::to_value(reply).unwrap().get("kind").is_none());
    assert_eq!(reply.refs, ["#2", "src/ui/board.rs:42"]);
    assert!(rt.state.board_ui.composer_refs.text.is_empty());
    assert!(rt.state.board_ui.composer_body.text.is_empty());
    c.board_ack(board.page.clone(), "otter".into(), snap.epoch, vec![3])
        .unwrap();
    assert!(wait(&mut rt, |s| !s
        .board_ui
        .snapshot
        .as_ref()
        .unwrap()
        .messages[2]
        .read_by
        .is_empty()));
    assert!(rt.find("board-read-3").is_some());

    rt.update(|s, _| {
        s.board_reply_to(1, "otter");
        s.board_composer_body_field().text = "Keep my draft".into();
        s.board_composer_refs_field().text = "#1\n src/board.rs:74\n  #2".into();
    });
    c.board_control(
        board.page.clone(),
        BoardControlOp {
            action: BoardControlAction::Clear { keep_locked: false },
            actor: "human".into(),
            session_id: None,
            reason: None,
        },
    )
    .unwrap();
    board.post(&mut c, "human", &[]);
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .is_some_and(|b| b.epoch != snap.epoch && b.latest_seq == 1)));
    assert!(rt.state.board_ui.reply_to.is_none());
    assert!(rt.state.board_ui.toggled_messages.is_empty());
    assert_eq!(rt.state.board_ui.composer_body.text, "Keep my draft");
    assert_eq!(rt.state.board_ui.composer_refs.text, " src/board.rs:74");
}

#[test]
fn receipts_do_not_move_actions_under_a_pressed_pointer() {
    let mut state = AppState::with_config(local_config());
    SCENES.iter().find(|(k, _)| *k == "reply-zh").unwrap().1(&mut state);
    state.board_ui.reply_to = None;
    let mut rt = runtime(state);
    rt.frame(0.4);
    rt.frame(0.4);
    let key = "board-msg-reply-6";
    // Buttons have a press scale animation around their layout center.
    let center = |[x, y, w, h]: [f32; 4]| (x + w * 0.5, y + h * 0.5);
    let before = center(rt.presented(key).unwrap().0);
    let (x, y) = rt.find(key).unwrap();
    rt.pointer_down(x, y);
    rt.update(|s, _| {
        let snapshot = s.board_ui.snapshot.as_mut().unwrap();
        snapshot.messages[5].read_by = (0..48).map(|n| format!("member-{n}")).collect();
        snapshot.messages[5].read_by.push("human".into());
        snapshot.human_unread = Some(1);
    });
    rt.frame(0.15);
    assert!(rt.find("board-readers-6").is_some());
    assert_eq!(center(rt.presented(key).unwrap().0), before);
    rt.pointer_up(x, y);
    rt.frame(0.15);
    assert_eq!(rt.state.board_ui.reply_to, Some(6));
    assert_eq!(rt.state.board_ui.composer_to.text, "review01");
}

#[test]
fn latest_post_and_composer_fit_short_desktop_and_narrow_viewports() {
    for (width, height) in [(520., 408.), (820., 560.), (1100., 740.), (1440., 900.)] {
        let mut state = AppState::with_config(local_config());
        SCENES
            .iter()
            .find(|(name, _)| *name == "board-zh")
            .unwrap()
            .1(&mut state);
        let mut rt = runtime(state);
        rt.set_viewport((width, height), 1.);
        rt.frame(0.4);
        rt.frame(0.4);
        let rect = |key: &str| {
            rt.presented(key)
                .unwrap_or_else(|| panic!("missing {key} at {width}"))
                .0
        };
        let latest = rect("board-msg-card-6");
        let footer = rect("board-composer");
        // Chronological order: latest post sits below #5 and right above composer.
        assert!(
            latest[1] > rect("board-msg-card-5")[1],
            "latest #6 should appear below #5 in chronological feed"
        );
        assert!(
            latest[1] + latest[3] <= footer[1] + 1.,
            "latest {latest:?} footer {footer:?} at {width}x{height}"
        );
        let mut required = vec![
            "board-section-discussion",
            "board-section-inbox",
            "board-section-task",
            "board-section-members",
            "board-section-setup",
            "board-more",
            "board-composer-body",
            "board-composer-send",
        ];
        if width >= 760. {
            required.push("board-nav-rail");
        } else {
            let bar = rect("board-status-bar");
            if height >= 700. {
                assert!(
                    bar[1] + bar[3] <= latest[1],
                    "bar {bar:?} latest {latest:?} at {width}x{height}"
                );
            }
        }
        for key in required {
            let r = rect(key);
            assert!(
                r[0] >= 0.
                    && r[0] + r[2] <= width + 0.5
                    && r[1] + r[3] <= height + 0.5
                    && r[2] >= 22.
                    && r[3] >= 22.,
                "{key} {r:?} at {width} x {height}"
            );
        }
        assert!(rt.find("board-composer-resize").is_some());
        // Direct `#seq` ref quote on #6 and reverse backlink on #3 are both present.
        assert!(rt.find("board-ref-6-0").is_some());
        assert!(rt.find("board-backlink-3-6").is_some());
        press_button(&mut rt, "board-section-members");
        rt.frame(0.25);
        assert!(rt.find("board-task-review01").is_some());
        assert!(rt.find("board-agent-build01").is_some());
        assert!(rt.find("board-listening-build01").is_some());
        assert!(rt.find("board-listening-review01").is_none());
        press_button(&mut rt, "board-filter-qa01");
        rt.frame(0.25);
        assert!(rt.find("board-msg-card-5").is_some());
        assert!(rt.find("board-msg-card-6").is_none());
    }
}

#[test]
fn blackboard_opens_full_two_column_standalone_in_work_mode_and_drags_composer_height() {
    let mut state = AppState::with_config(local_config());
    SCENES
        .iter()
        .find(|(name, _)| *name == "board-zh")
        .unwrap()
        .1(&mut state);
    let mut rt = runtime(state);
    rt.set_viewport((1280., 800.), 1.);
    rt.frame(0.4);
    rt.frame(0.4);

    // Blackboard opens full-width as a standalone Work Mode tab with left navigation rail + timeline.
    assert!(rt.state.viewing_board());
    assert!(!rt.state.in_control_mode());
    assert!(rt.find("pinned-board-tab").is_some());
    assert!(rt.find("board-standalone-card").is_some());
    assert!(rt.find("overview-graph-card").is_none());
    assert!(rt.find("board-nav-rail").is_some());
    assert!(rt.find("board-to-chips").is_some());
    // Long agent-to-agent post (#4) folds by default; unread `@human` post (#6) is open by default.
    assert!(rt.find("board-msg-detail-4").is_none());
    assert!(rt.find("board-msg-detail-6").is_some());
    assert!(rt.find("board-msg-ack-6").is_some());

    // Two-mode Markdown composer switches cleanly between raw Edit and rendered Preview.
    rt.update(|s, _| {
        s.board_composer_body_field().text = "## Preview check\n![img](a.png)".into();
    });
    rt.frame(0.1);
    press_button(&mut rt, "board-composer-mode-preview");
    rt.frame(0.1);
    assert!(rt.find("board-composer-preview").is_some());
    assert!(rt.find("board-composer-body").is_none());
    press_button(&mut rt, "board-composer-mode-edit");
    rt.frame(0.1);
    assert!(rt.find("board-composer-body").is_some());

    let full_card = rt.presented("board-standalone-card").unwrap().0;
    assert!(
        full_card[2] > 1200.,
        "expected full-width standalone blackboard card, got width {}",
        full_card[2]
    );

    // Dragging the composer resize handle upward expands the input box height live.
    let before_h = rt.presented("board-body-scroll").unwrap().0[3];
    let (rx, ry) = rt.find("board-composer-resize").unwrap();
    rt.pointer_move(rx, ry);
    rt.pointer_down(rx, ry);
    rt.pointer_move(rx, ry - 140.);
    rt.pointer_up(rx, ry - 140.);
    rt.frame(0.2);
    let after_h = rt.presented("board-body-scroll").unwrap().0[3];
    assert!(
        after_h > before_h + 120.,
        "dragging resize handle up should enlarge composer: before={before_h} after={after_h}"
    );

    // Clicking a terminal tab switches cleanly back to the terminal canvas; clicking Board returns.
    let first_tab = rt.state.current_view().unwrap().tabs[0];
    press_button(&mut rt, &format!("terminal-tab-{first_tab}"));
    rt.frame(0.2);
    assert!(!rt.state.viewing_board());
    assert!(rt.find("board-standalone-card").is_none());
    press_button(&mut rt, "pinned-board-tab");
    rt.frame(0.2);
    assert!(rt.state.viewing_board());
    assert!(rt.find("board-standalone-card").is_some());
}

#[test]
fn live_identity_updates_preserve_targeted_drafts_and_bind_replies_to_the_author() {
    use retty_daemon::{BoardActivity, BoardMemberStatus};
    let board = Workspace::new();
    let mut rt = board.open();
    let mut c = board.client();
    let tab = rt.state.focused_session().unwrap();
    let id = tab.id;
    let session_id = tab.daemon_id().expect("hosted PTY");
    let initial = rt.state.terminal_handle(id).unwrap().to_owned();
    let summary = "Please check the file".to_owned();
    c.board_post(
        board.page.clone(),
        BoardPostRequest {
            from: initial.clone(),
            session_id: Some(session_id.to_string()),
            to: vec!["human".into()],
            reply_to: None,
            refs: vec![],
            summary: summary.clone(),
            body: summary,
        },
    )
    .unwrap();
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .is_some_and(|snap| snap.latest_seq == 1)));
    rt.update(|s, _| {
        s.board_filter_member(&initial);
        s.board_composer_to_field().text = format!("@{initial},other01");
        s.board_composer_body_field().text = "in progress".into();
    });
    let report = BoardMemberStatus {
        agent: "Review Agent".into(),
        task: "Read the draft".into(),
        state: BoardActivity::Review,
    };
    c.board_status(board.page.clone(), session_id, Some(report))
        .unwrap();
    assert!(wait(&mut rt, |s| s.board_ui.composer_to.text
        == "reviewagent01,other01"));
    assert_eq!(
        rt.state.board_ui.participant.as_deref(),
        Some("reviewagent01")
    );
    assert_eq!(rt.state.board_ui.composer_body.text, "in progress");
    assert!(rt.find("board-msg-toggle-1").is_some());
    rt.update(|s, _| s.board_reply_to(1, &initial));
    assert_eq!(rt.state.board_ui.composer_to.text, "reviewagent01");
    rt.update(|s, _| {
        s.board_composer_to_field().text.clear();
        s.board_post_message();
    });
    assert!(rt.state.board_ui.error.is_none());
    assert!(wait(&mut rt, |s| !s.board_ui.busy
        && s.board_ui
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.latest_seq == 2)));
    let quiet = c
        .board_show(board.page.clone(), Some(2), false, true)
        .unwrap();
    assert!(quiet.messages[1].to.is_empty());
    assert_eq!(quiet.messages[1].reply_to, Some(1));
    rt.update(|s, _| {
        s.board_reply_to(1, &initial);
        s.board_composer_to_field().text = " @Review Agent 01 ".into();
        s.board_composer_body_field().text = "Targeted follow-up".into();
        s.board_post_message();
    });
    assert!(wait(&mut rt, |s| !s.board_ui.busy
        && s.board_ui
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.latest_seq == 3)));
    let snap = c
        .board_show(board.page.clone(), Some(3), false, true)
        .unwrap();
    assert_eq!(snap.messages[2].to, ["reviewagent01"]);
    assert_eq!(
        snap.messages[2].recipient_sessions["reviewagent01"],
        session_id
    );
    assert_eq!(snap.messages[2].reply_to, Some(1));
    rt.update(|s, _| s.board_reply_to(3, "human"));
    assert_eq!(rt.state.board_ui.composer_to.text, "reviewagent01");
}

#[test]
fn hosted_handle_rename_does_not_commit_on_rejection_or_require_an_open_inspector() {
    let board = Workspace::new();
    let mut rt = board.open();
    let mut c = board.client();
    let tab = rt.state.focused_session().unwrap();
    let id = tab.id;
    let session = tab.daemon_id().expect("hosted PTY");
    let initial = rt.state.terminal_handle(id).unwrap().to_owned();
    // This other PTY belongs to a separate client. The GUI cannot reject the
    // duplicate from its tab metadata, so this exercises the actual RPC error.
    let other = c
        .create(retty_daemon::CreateSpec {
            cwd: Some(board.dir.path().to_path_buf()),
            shell: Some("/bin/sh".into()),
            args: Vec::new(),
            size: retty_daemon::Size { rows: 24, cols: 80 },
            env: vec![
                ("RETTY_WORKSPACE_ID".into(), board.page.clone()),
                ("RETTY_HANDLE".into(), "other01".into()),
            ],
            scrollback: None,
        })
        .unwrap();
    rt.update(|s, _| {
        s.activate_terminal(id);
        s.notice = None;
        s.tab_renaming_handle = true;
        s.tab_renaming = Some((id, rune::TextEdit::new("Other 01")));
        assert!(s.commit_tab_rename());
        assert_eq!(s.terminal_handle(id), Some(initial.as_str()));
    });
    assert!(wait(&mut rt, |s| s.notice.is_some()));
    assert_eq!(rt.state.terminal_handle(id), Some(initial.as_str()));
    assert!(!rt.state.terminal_handle_manual(id));
    assert_eq!(
        c.snapshot(session, 0).unwrap().session.handle.as_deref(),
        Some(initial.as_str())
    );
    c.close(other.id).unwrap();
    rt.update(|s, _| {
        s.tab_renaming_handle = true;
        s.tab_renaming = Some((id, rune::TextEdit::new("Other 01")));
        assert!(s.commit_tab_rename());
    });
    assert!(wait(&mut rt, |s| s.terminal_handle(id) == Some("other01")
        && s.terminal_handle_manual(id)));
    assert!(c.snapshot(session, 0).unwrap().session.handle_manual);
}

#[test]
fn inbox_defaults_to_pending_unread_supports_mark_all_read_and_reconciles_stale_counts() {
    let board = Workspace::new();
    let mut c = board.client();
    let read_seq = board.post(&mut c, "human", &[]);
    let unread_a = board.post(&mut c, "human", &[]);
    let unread_b = board.post_to(&mut c, &["all", "human"], &[]);
    let _agents_only = board.post(&mut c, "all", &[]);
    let snap0 = c
        .board_show(board.page.clone(), Some(10), false, true)
        .unwrap();
    c.board_ack(
        board.page.clone(),
        "human".into(),
        snap0.epoch,
        vec![read_seq],
    )
    .unwrap();

    let mut rt = board.open();
    // Entering "For me" defaults to Pending unread only (old already-read #1 is hidden).
    press_button(&mut rt, "board-section-inbox");
    rt.frame(0.3);
    assert!(
        rt.find(&format!("board-msg-card-{read_seq}")).is_none(),
        "section={:?} show_all={} acked={:?} snap={:?}",
        rt.state.board_ui.section,
        rt.state.board_ui.inbox_show_all,
        rt.state.board_ui.inbox_session_acked,
        rt.state.board_ui.snapshot.as_ref().map(|s| (
            &s.human_unread,
            s.messages
                .iter()
                .map(|m| (m.seq, &m.read_by))
                .collect::<Vec<_>>()
        ))
    );
    assert!(rt.find(&format!("board-msg-card-{unread_a}")).is_some());
    assert!(rt.find(&format!("board-msg-card-{unread_b}")).is_some());
    assert!(rt.find("board-inbox-ack-all").is_some());

    // Switching to "All @me" reveals historical read posts too.
    press_button(&mut rt, "board-inbox-filter-all");
    rt.frame(0.2);
    assert!(rt.find(&format!("board-msg-card-{read_seq}")).is_some());
    press_button(&mut rt, "board-inbox-filter-unread");
    rt.frame(0.2);
    assert!(rt.find(&format!("board-msg-card-{read_seq}")).is_none());

    // One-click "Mark all read" clears all unread @human posts at once and keeps them visible
    // during this visit without layout jumps; re-entering shows the Inbox Zero card.
    press_button(&mut rt, "board-inbox-ack-all");
    assert!(wait(&mut rt, |s| s
        .board_ui
        .snapshot
        .as_ref()
        .is_some_and(|snap| snap.human_unread == Some(0))));
    rt.frame(0.2);
    assert!(rt.find("board-inbox-ack-all").is_none());
    assert!(rt.find(&format!("board-msg-card-{unread_a}")).is_some());
    assert!(rt.find(&format!("board-read-{unread_a}")).is_some());
    assert!(rt.find(&format!("board-read-{unread_b}")).is_some());

    press_button(&mut rt, "board-section-discussion");
    rt.frame(0.2);
    press_button(&mut rt, "board-section-inbox");
    rt.frame(0.3);
    assert!(rt.find("board-empty-messages").is_some());
    assert!(rt.find("board-inbox-view-all").is_some());
    assert!(rt.find(&format!("board-msg-card-{unread_a}")).is_none());

    // Reconciling a full snapshot with a stale inflated daemon unread count (e.g. old remote daemon
    // counting `@all`) immediately corrects `human_unread` to the authoritative explicit count (0).
    let mut inflated = c.board_export_snapshot(board.page.clone(), None).unwrap();
    inflated.human_unread = Some(3);
    rt.update(|s, _| {
        s.board_ui.install_snapshot_for_test(inflated);
    });
    assert_eq!(
        rt.state.board_ui.snapshot.as_ref().unwrap().human_unread,
        Some(0)
    );
}

#[test]
fn recipient_chip_toggles_preserve_reply_link_and_allow_clearing_to_silence() {
    let board = Workspace::new();
    let mut c = board.client();
    let target = board.post(&mut c, "human", &[]);
    let mut rt = board.open();
    rt.update(|s, _| s.board_reply_to(target, "otter"));
    rt.frame(0.2);
    assert_eq!(rt.state.board_ui.reply_to, Some(target));
    assert_eq!(rt.state.board_ui.composer_to.text, "otter");

    // Adding and removing a recipient preserves reply_to and never widens empty to "all".
    press_button(&mut rt, "board-to-chip-all");
    rt.frame(0.1);
    assert_eq!(rt.state.board_ui.reply_to, Some(target));
    assert_eq!(rt.state.board_ui.composer_to.text, "all");
    press_button(&mut rt, "board-to-chip-all");
    rt.frame(0.1);
    assert_eq!(rt.state.board_ui.reply_to, Some(target));
    assert!(rt.state.board_ui.composer_to.text.is_empty());

    // Clicking a specific chip then clearing via "No notifications" preserves reply_to too.
    rt.update(|s, _| s.board_toggle_recipient("otter"));
    rt.frame(0.1);
    assert_eq!(rt.state.board_ui.composer_to.text, "otter");
    assert_eq!(rt.state.board_ui.reply_to, Some(target));
    press_button(&mut rt, "board-notify-nobody");
    rt.frame(0.1);
    assert_eq!(rt.state.board_ui.reply_to, Some(target));
    assert!(rt.state.board_ui.composer_to.text.is_empty());
}

#[test]
fn agent_wait_delivery_updates_desktop_read_receipt_without_explicit_ack() {
    let board = Workspace::new();
    let mut c = board.client();
    let seq = c
        .board_post(
            board.page.clone(),
            BoardPostRequest {
                from: "human".into(),
                session_id: None,
                to: vec!["otter".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "Check this diff".into(),
                body: "Please verify the build.".into(),
            },
        )
        .unwrap()
        .message
        .seq;

    let mut rt = board.open();
    assert!(rt.find(&format!("board-sent-{seq}")).is_some());
    assert!(rt.find(&format!("board-read-{seq}")).is_none());

    // Receiving the message via unread-mode `board_wait` (after: None) marks it read passively with zero `board_ack` call.
    let wait_res = c
        .board_wait(
            board.page.clone(),
            retty_daemon::BoardWaitRequest {
                recipient: "otter".into(),
                epoch: None,
                after: None,
                timeout_secs: 1,
                include_task: false,
            },
        )
        .unwrap();
    assert_eq!(wait_res.messages.len(), 1);
    assert_eq!(wait_res.messages[0].seq, seq);
    assert_eq!(wait_res.messages[0].read_by, ["otter"]);

    assert!(wait(&mut rt, |s| s.board_ui.snapshot.as_ref().is_some_and(
        |snap| snap
            .messages
            .iter()
            .any(|m| m.seq == seq && m.read_by == ["otter"])
    )));
    rt.frame(0.2);
    assert!(rt.find(&format!("board-read-{seq}")).is_some());
    assert!(rt.find(&format!("board-sent-{seq}")).is_none());

    // Quiet human posts (empty `to`) show neither header nor footer single checkmark.
    let quiet_seq = c
        .board_post(
            board.page.clone(),
            BoardPostRequest {
                from: "human".into(),
                session_id: None,
                to: Vec::new(),
                reply_to: None,
                refs: Vec::new(),
                summary: "Private log note".into(),
                body: "No one should be pinged.".into(),
            },
        )
        .unwrap()
        .message
        .seq;
    assert!(wait(&mut rt, |s| s.board_ui.snapshot.as_ref().is_some_and(
        |snap| snap.messages.iter().any(|m| m.seq == quiet_seq)
    )));
    rt.frame(0.2);
    assert!(rt.find(&format!("board-sent-{quiet_seq}")).is_none());
    press_button(&mut rt, &format!("board-msg-toggle-{quiet_seq}"));
    rt.frame(0.2);
    assert!(rt.find(&format!("board-sent-status-{quiet_seq}")).is_none());
}

#[test]
fn board_enabled_config_backwards_compat_and_pinned_tab_standalone_invariants() {
    // 1. Config JSON backwards compatibility: legacy `blackboard_enabled`, new `board_enabled`, and omitted.
    let base = local_config();
    let mut val = serde_json::to_value(&base).unwrap();
    val["pages"][0]["blackboard_enabled"] = serde_json::json!(true);
    let legacy: crate::config::AppConfig = serde_json::from_value(val).unwrap();
    assert!(legacy.pages[0].board_enabled);

    let mut val2 = serde_json::to_value(&base).unwrap();
    val2["pages"][0]["board_enabled"] = serde_json::json!(true);
    let modern: crate::config::AppConfig = serde_json::from_value(val2).unwrap();
    assert!(modern.pages[0].board_enabled);

    let mut val3 = serde_json::to_value(&base).unwrap();
    val3["pages"][0]
        .as_object_mut()
        .unwrap()
        .remove("board_enabled");
    let default_off: crate::config::AppConfig = serde_json::from_value(val3).unwrap();
    assert!(!default_off.pages[0].board_enabled);

    // 2. Pinned Board Tab standalone behavior in Work Mode (horizontal & vertical layouts).
    let mut state = state_with_terminal();
    let page_id = state.active_page_id();
    let t1 = state.focused_id().unwrap();
    state.split_right();
    let t2 = state.focused_id().unwrap();
    assert!(state.active_group().is_some());
    assert_eq!(state.active_group().unwrap().members, vec![t1, t2]);

    let mut rt = runtime(state);
    rt.set_viewport((1280., 800.), 1.);
    rt.frame(0.2);
    // Disabled by default -> no pinned Board Tab.
    assert!(rt.find("pinned-board-tab").is_none());
    assert!(!rt.state.viewing_board());

    // Control Mode only has the Board Mode toggle, never the full Blackboard view.
    rt.update(|s, _| s.inspect_page_in_overview(&page_id));
    rt.frame(0.2);
    assert!(rt.find("workspace-blackboard-toggle").is_some());
    assert!(rt.find("workspace-tab-board").is_none());
    assert!(rt.find("workspace-board-tab").is_none());

    // Enabling toggle in Control Mode shows the compact Open Board Tab jump.
    press_button(&mut rt, "workspace-blackboard-toggle");
    rt.frame(0.2);
    assert!(rt.state.workspace_blackboard_enabled(&page_id));
    assert!(rt.find("workspace-tab-board").is_none());
    assert!(rt.find("workspace-open-board-tab").is_some());

    // Return to Work Mode: pinned Board Tab sits strictly left of terminal tabs (index 0).
    rt.update(|s, _| s.close_control_plane());
    rt.frame(0.2);
    let board_rect = rt.presented("pinned-board-tab").unwrap().0;
    let term_rect = rt.presented(&format!("terminal-tab-{t2}")).unwrap().0;
    assert!(
        board_rect[0] + board_rect[2] < term_rect[0],
        "pinned board tab {board_rect:?} must sit left of terminal tab {term_rect:?}"
    );

    // Clicking pinned Board Tab switches to standalone Board view without touching split layout.
    press_button(&mut rt, "pinned-board-tab");
    rt.frame(0.2);
    assert!(rt.state.viewing_board());
    assert!(!rt.state.terminal_active());
    assert!(rt.find("board-standalone-card").is_some());
    assert!(rt.state.active_split_drop_target().is_none());

    // Pinned Board Tab cannot be closed via close_focused or CloseTerminal shortcut, and never
    // closes a hidden terminal behind it.
    let session_count_before = rt.state.sessions.len();
    rt.update(|s, _| s.close_focused());
    rt.frame(0.1);
    assert!(rt.state.viewing_board());
    assert_eq!(rt.state.sessions.len(), session_count_before);

    // Vertical tab layout also pins Board Tab strictly at index 0 (topmost).
    rt.update(|s, _| s.config.tab_bar_layout = crate::config::TabBarLayout::Vertical);
    rt.frame(0.2);
    let v_board_rect = rt.presented("pinned-board-tab").unwrap().0;
    let v_term_rect = rt.presented(&format!("terminal-tab-{t2}")).unwrap().0;
    assert!(
        v_board_rect[1] + v_board_rect[3] < v_term_rect[1],
        "vertical pinned board tab {v_board_rect:?} must sit above terminal tab {v_term_rect:?}"
    );
    rt.update(|s, _| s.config.tab_bar_layout = crate::config::TabBarLayout::Horizontal);
    rt.frame(0.2);

    // Clicking the terminal tab switches back with the user's 2-pane BSP split untouched.
    press_button(&mut rt, &format!("terminal-tab-{t2}"));
    rt.frame(0.2);
    assert!(!rt.state.viewing_board());
    assert!(rt.find("board-standalone-card").is_none());
    assert_eq!(
        rt.state.active_group().map(|g| g.members.clone()),
        Some(vec![t1, t2])
    );

    // Disabling Board Mode while viewing Board falls back cleanly to the active terminal tab.
    press_button(&mut rt, "pinned-board-tab");
    rt.frame(0.1);
    assert!(rt.state.viewing_board());
    rt.update(|s, _| s.set_workspace_blackboard_enabled(&page_id, false));
    rt.frame(0.2);
    assert!(!rt.state.viewing_board());
    assert!(rt.find("pinned-board-tab").is_none());
    assert!(rt.find("board-standalone-card").is_none());
}

#[test]
fn board_mode_terminal_tabs_show_handle_and_linkage_status_while_normal_mode_stays_unchanged() {
    use crate::core::notify::{AlertKind, SessionActivity};
    use crate::ui::tabs::{BoardLinkageStatus, derive_board_linkage_status};
    use retty_daemon::{BoardActivity, BoardMember, BoardMemberStatus};

    // 1. Pure linkage status derivation across all 4 states.
    let mk_member = |waiting: bool, state: Option<BoardActivity>| BoardMember {
        handle: "worker01".into(),
        session_id: Some("sid-1".into()),
        waiting,
        online: true,
        cwd: Some("/tmp/repo".into()),
        scope: Some("src/board.rs".into()),
        branch: Some("main".into()),
        status: state.map(|s| BoardMemberStatus {
            agent: "codex".into(),
            task: "implement".into(),
            state: s,
        }),
    };
    assert_eq!(
        derive_board_linkage_status(
            Some(&mk_member(true, Some(BoardActivity::Working))),
            None,
            SessionActivity::Idle,
            true
        ),
        BoardLinkageStatus::Listening
    );
    assert_eq!(
        derive_board_linkage_status(
            Some(&mk_member(false, Some(BoardActivity::Working))),
            None,
            SessionActivity::Idle,
            true
        ),
        BoardLinkageStatus::Working
    );
    assert_eq!(
        derive_board_linkage_status(
            Some(&mk_member(false, Some(BoardActivity::Blocked))),
            None,
            SessionActivity::Idle,
            true
        ),
        BoardLinkageStatus::Attention
    );
    assert_eq!(
        derive_board_linkage_status(
            Some(&mk_member(false, Some(BoardActivity::Idle))),
            Some(AlertKind::Blocked),
            SessionActivity::Idle,
            true
        ),
        BoardLinkageStatus::Attention
    );
    assert_eq!(
        derive_board_linkage_status(None, None, SessionActivity::Idle, true),
        BoardLinkageStatus::Offline
    );
    assert_eq!(
        derive_board_linkage_status(
            Some(&mk_member(true, Some(BoardActivity::Working))),
            None,
            SessionActivity::Working,
            false
        ),
        BoardLinkageStatus::Offline
    );

    // 2. Live UI tab title & linkage dot behavior: off -> normal title; on -> @handle + status dot.
    let mut state = state_with_terminal();
    let page_id = state.active_page_id();
    let t1 = state.focused_id().unwrap();
    state.add_terminal();
    let t2 = state.focused_id().unwrap();
    if let Some(view) = state.pages.get_mut(&page_id) {
        view.tab_meta.entry(t1).or_default().handle = Some("planner01".into());
        view.tab_meta.entry(t2).or_default().handle = Some("coder01".into());
    }
    let mut rt = runtime(state);
    rt.frame(0.2);

    // Board Mode OFF: normal titles (not `@handle`) and zero board linkage dots.
    let normal_titles = crate::ui::tabs::page_titles(&rt.state, &page_id);
    assert_ne!(
        normal_titles.get(&t1).map(String::as_str),
        Some("@planner01")
    );
    assert_ne!(normal_titles.get(&t2).map(String::as_str), Some("@coder01"));
    assert!(rt.find(&format!("tab-board-status-{t1}")).is_none());
    assert!(rt.find(&format!("tab-board-status-{t2}")).is_none());

    // Board Mode ON: titles become `@<handle>` and linkage status dots render on each terminal tab.
    rt.update(|s, _| s.set_workspace_blackboard_enabled(&page_id, true));
    rt.frame(0.2);
    let board_titles = crate::ui::tabs::page_titles(&rt.state, &page_id);
    assert_eq!(
        board_titles.get(&t1).map(String::as_str),
        Some("@planner01")
    );
    assert_eq!(board_titles.get(&t2).map(String::as_str), Some("@coder01"));
    assert!(rt.find(&format!("tab-board-status-{t1}")).is_some());
    assert!(rt.find(&format!("tab-board-status-{t2}")).is_some());

    // Board Mode OFF again: reverts immediately back to normal titles & removes linkage dots.
    rt.update(|s, _| s.set_workspace_blackboard_enabled(&page_id, false));
    rt.frame(0.2);
    let reverted_titles = crate::ui::tabs::page_titles(&rt.state, &page_id);
    assert_ne!(
        reverted_titles.get(&t1).map(String::as_str),
        Some("@planner01")
    );
    assert!(rt.find(&format!("tab-board-status-{t1}")).is_none());
}

#[test]
fn board_summary_notifies_unified_core_survives_zombie_prune_and_focuses_pinned_board_tab() {
    use crate::core::notify::AlertTarget;

    let board = Workspace::new();
    let mut c = board.client();
    // Seed 1 historical `@human` post BEFORE Desktop connects: must NOT fire a HUD card on seed.
    board.post(&mut c, "human", &[]);

    let socket = board.socket.clone();
    let state = AppState::open(board.dir.path().to_path_buf(), || {
        remote::DaemonLink::connect(socket.clone()).map(Some)
    });
    let mut rt = runtime(state);
    rt.frame(0.0);
    // Wait for initial host-level BoardWatchSummary seed to populate `board_unread` silently.
    assert!(wait(&mut rt, |s| s.notify_core.board_unread(&board.page) == 1));
    assert!(
        rt.state.notify_core.active_board_alerts().is_empty(),
        "initial BoardSeeded must not emit spurious HUD alerts"
    );

    // Now post a live `@human` mention while the user is on a Terminal Tab (NOT viewing Board).
    board.post(&mut c, "human", &[]);
    assert!(wait(&mut rt, |s| {
        s.notify_core.board_unread(&board.page) == 2
            && !s.notify_core.active_board_alerts().is_empty()
    }));
    rt.frame(0.2);

    // Top-bar Board unread badge must appear via ControlAttention.board_unread.
    let attn = rt
        .state
        .control_switch_attention()
        .expect("board attention expected");
    assert_eq!(attn.board_unread, 2);
    assert!(rt.find("work-board-badge").is_some());

    // Board alert must exist in NotificationCenter and NEVER be dropped by prune_zombie_notifications!
    let alert_id = rt.state.notify_core.active_board_alerts()[0].id;
    assert!(rt.state.notify_center.records().iter().any(|r| {
        r.id == alert_id
            && r.target
                == AlertTarget::Board {
                    page_id: board.page.clone(),
                }
    }));
    rt.update(|s, _| s.prune_zombie_notifications());
    assert!(
        rt.state.notify_center.find(alert_id).is_some(),
        "AlertTarget::Board must survive prune_zombie_notifications"
    );

    // Activating the Board alert dispatches NotifyAction::FocusBoard -> jumps straight to Work Mode
    // pinned Board Tab (Inbox section) and updates NotifyCore::viewing_board_page.
    rt.update(|s, _| s.activate_notification(alert_id));
    rt.frame(0.2);
    assert!(rt.state.viewing_board());
    assert!(!rt.state.in_control_mode());
    assert_eq!(rt.state.board_ui.section, BoardSection::Inbox);
    assert_eq!(
        rt.state.notify_core.viewing_board_page(),
        Some(board.page.as_str())
    );
    assert!(rt.state.notify_core.active_board_alerts().is_empty());
}

#[test]
fn streaming_delta_application_handles_append_task_lifecycle_delete_and_refresh() {
    use retty_daemon::{
        BoardLifecycle, BoardMessageView, BoardSnapshot, BoardStreamEvent, BoardTask,
        BoardWatchEvent,
    };

    let mut panel = crate::board::BoardPanelState::default();
    panel.install_snapshot_for_test(BoardSnapshot {
        board_id: "page-1".into(),
        live_revision: 10,
        human_unread: Some(0),
        epoch: 1,
        archive: None,
        lifecycle: BoardLifecycle::Active,
        latest_seq: 0,
        total_messages: 0,
        task: None,
        messages: Vec::new(),
        archives: Vec::new(),
        members: Vec::new(),
    });

    // 1. MessageAppended increments seq, total_messages, and human_unread.
    let msg = BoardMessageView {
        seq: 1,
        ts: 1000,
        from: "agent01".into(),
        session_id: None,
        to: vec!["human".into()],
        recipient_sessions: Default::default(),
        reply_to: None,
        refs: Vec::new(),
        summary: "Ready for review".into(),
        body_bytes: 16,
        body: Some("Ready for review".into()),
        read_by: Vec::new(),
    };
    assert!(panel.apply_stream_event(BoardWatchEvent {
        revision: 11,
        event: BoardStreamEvent::MessageAppended(msg),
    }));
    {
        let snap = panel.snapshot.as_ref().unwrap();
        assert_eq!(snap.live_revision, 11);
        assert_eq!(snap.latest_seq, 1);
        assert_eq!(snap.total_messages, 1);
        assert_eq!(snap.messages.len(), 1);
        assert_eq!(snap.human_unread, Some(1));
    }

    // 2. TaskUpdated sets the pinned task in place.
    let task = BoardTask {
        body: "Ship Wave 3B".into(),
        rev: 1,
        updated_at: 2000,
        updated_by: "human".into(),
        session_id: None,
        locked: true,
    };
    assert!(panel.apply_stream_event(BoardWatchEvent {
        revision: 12,
        event: BoardStreamEvent::TaskUpdated {
            task: Some(task.clone()),
            latest_seq: 1,
        },
    }));
    assert_eq!(panel.snapshot.as_ref().unwrap().task, Some(task));
    assert_eq!(panel.snapshot.as_ref().unwrap().live_revision, 12);

    // 3. LifecycleChanged updates lifecycle in place.
    assert!(panel.apply_stream_event(BoardWatchEvent {
        revision: 13,
        event: BoardStreamEvent::LifecycleChanged(BoardLifecycle::Paused),
    }));
    assert_eq!(
        panel.snapshot.as_ref().unwrap().lifecycle,
        BoardLifecycle::Paused
    );

    // 4. MessageDeleted removes the post, decrements total_messages & human_unread, and clears reply_to.
    panel.reply_to = Some(1);
    assert!(panel.apply_stream_event(BoardWatchEvent {
        revision: 14,
        event: BoardStreamEvent::MessageDeleted(1),
    }));
    {
        let snap = panel.snapshot.as_ref().unwrap();
        assert!(snap.messages.is_empty());
        assert_eq!(snap.total_messages, 0);
        assert_eq!(snap.human_unread, Some(0));
        assert!(panel.reply_to.is_none());
    }

    // 5. Revision gap or Refresh signals a full snapshot resync (`false`).
    assert!(!panel.apply_stream_event(BoardWatchEvent {
        revision: 99,
        event: BoardStreamEvent::LifecycleChanged(BoardLifecycle::Done),
    }));
    assert!(!panel.apply_stream_event(BoardWatchEvent {
        revision: 15,
        event: BoardStreamEvent::Refresh,
    }));
}

#[test]
fn not_waiting_notice_set_handle_actor_and_member_pills_with_focus_terminal_button() {
    use retty_daemon::{BoardActivity, BoardMemberStatus};

    // 1. P0-2 recipient_notice formatting (unknown + not_waiting).
    assert_eq!(crate::board::recipient_notice(vec![], vec![]), None);
    let only_not_waiting = crate::board::recipient_notice(vec![], vec!["codex01".into()]).unwrap();
    assert!(
        only_not_waiting.contains("@codex01"),
        "expected @codex01 in {only_not_waiting:?}"
    );
    let combined =
        crate::board::recipient_notice(vec!["ghost".into()], vec!["codex01".into()]).unwrap();
    assert!(combined.contains("@ghost") && combined.contains("@codex01"));

    // 2. P1-2 SetHandle control op uses actor="human" and session_id: None.
    let op = crate::board::set_handle_control_op("sess-42".into(), "reviewer01".into());
    assert_eq!(op.actor, "human");
    assert_eq!(op.session_id, None);
    assert_eq!(
        op.action,
        BoardControlAction::SetHandle {
            target_session_id: "sess-42".into(),
            handle: "reviewer01".into(),
        }
    );

    // 3. P2-1 scope/cwd/branch pills & P0-2 Tier 1 1-click Focus terminal button in Members UI.
    let board = Workspace::new();
    let mut c = board.client();
    let mut rt = board.open();
    let tab_id = rt.state.focused_id().unwrap();
    let daemon_sid = rt.state.session(tab_id).unwrap().daemon_id().unwrap();
    let input_ver_before = rt.state.session(tab_id).unwrap().input_version();

    c.board_status_with_context(
        board.page.clone(),
        daemon_sid,
        Some(BoardMemberStatus {
            agent: "Worker".into(),
            task: "Implementing Board UI".into(),
            state: BoardActivity::Working,
        }),
        Some("src/ui/board.rs".into()),
        Some("feat/board-tab".into()),
    )
    .unwrap();

    assert!(wait(&mut rt, |s| s.board_ui.snapshot.as_ref().is_some_and(
        |snap| snap.members.iter().any(|m| {
            m.handle == "worker01"
                && m.scope.as_deref() == Some("src/ui/board.rs")
                && m.branch.as_deref() == Some("feat/board-tab")
        })
    )));

    press_button(&mut rt, "board-section-members");
    rt.frame(0.2);
    assert!(rt.find("board-scope-worker01").is_some());
    assert!(rt.find("board-branch-worker01").is_some());
    assert!(rt.find("board-cwd-worker01").is_some());
    assert!(rt.find("board-focus-member-worker01").is_some());

    // Clicking "Focus terminal" switches cleanly out of Board Tab to that terminal with 0 PTY writes.
    press_button(&mut rt, "board-focus-member-worker01");
    rt.frame(0.2);
    assert!(!rt.state.viewing_board());
    assert_eq!(rt.state.focused_id(), Some(tab_id));
    assert_eq!(
        rt.state.session(tab_id).unwrap().input_version(),
        input_ver_before
    );
}
