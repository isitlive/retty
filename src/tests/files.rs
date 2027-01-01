use super::*;

#[cfg(unix)]
#[test]
fn inbox_settings_keep_the_selected_filter_and_focus() {
    let mut rt = runtime(state_with_terminal());
    rt.frame(0.0);
    let terminal = rt.state.focused_id();
    assert!(
        rt.find("inbox").is_none(),
        "inbox must live in the right drawer"
    );
    rt.key(KeyEvent {
        key: Key::Command('i'),
        mods: rune::Mods::CMD | rune::Mods::SHIFT,
    });
    rt.frame(0.4);
    assert!(rt.state.inbox_open());
    rt.frame(0.4);
    rt.frame(0.4);
    press_button(&mut rt, "inbox-sent");
    rt.frame(0.4);
    rt.key(KeyEvent::from(Key::Command(',')));
    rt.frame(0.4);
    rt.update(|_, tx| tx.scroll_into_view("setting-receive"));
    rt.frame(0.4);
    press_button(&mut rt, "setting-receive");
    rt.frame(0.4);
    press_button(&mut rt, "close-panel");
    rt.frame(0.4);
    assert!(!rt.state.config.auto_receive);
    assert!(rt.state.inbox_open());
    assert!(rt.state.inbox.filter == inbox::Filter::Sent);
    rt.set_viewport((520.0, 360.0), 1.0);
    rt.frame(0.5);
    rt.frame(0.5);
    assert!(rt.find("inbox-send").is_some());
    assert!(rt.find("inbox-mode-browse").is_some());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.9);
    assert_eq!(terminal, rt.state.focused_id());
    assert!(!rt.state.inbox_open());
    assert!(matches!(rt.state.panel, app::Panel::None));
}

#[cfg(unix)]
#[test]
fn inbox_find_reaches_older_files_and_matches_the_sending_machine() {
    use crate::inbox::{Entry, PAGE_SIZE, Phase, Record};
    use retty_daemon::{Transfer, TransferId};
    let mut state = state_with_terminal();
    let dir = tempfile::tempdir().unwrap();
    state.inbox.root = dir.path().to_path_buf();
    let oldest = TransferId::new_v4();
    for n in 0..=PAGE_SIZE {
        let special = n == PAGE_SIZE;
        state.inbox.entries.push(Entry {
            phase: Phase::Received,
            unread: true,
            record: Record {
                host: format!("server-{n}"),
                machine: if special {
                    "构建服务器"
                } else {
                    "训练机"
                }
                .into(),
                file: Transfer {
                    id: if special {
                        oldest
                    } else {
                        TransferId::new_v4()
                    },
                    name: if special {
                        "report.TXT".into()
                    } else {
                        format!("模型 {n}.bin")
                    },
                    bytes: 1024,
                    sha256: "1".repeat(64),
                    created_at: 1,
                },
                received_at: Some(1),
            },
        });
    }
    let mut rt = runtime(state);
    rt.frame(0.0);
    assert!(rt.find("quick-inbox").is_none());
    assert!(
        rt.find("unread-count").is_none(),
        "Work Mode chrome must not display an ambiguous numeric unread badge"
    );
    assert!(
        rt.find("control-attention-dot").is_none(),
        "file notifications must not also light the Overview switch"
    );
    assert!(
        rt.find("work-inbox-badge").is_some(),
        "newly received unread files surface a direct File Transfer pill in Work Mode"
    );
    press_button(&mut rt, "quick-switch");
    rt.frame(0.3);
    assert!(
        rt.find("control-files-badge").is_some(),
        "Control Mode File Transfer tab displays unread count badge"
    );
    press_button(&mut rt, "control-tab-inbox");
    rt.frame(0.5);
    rt.frame(0.5);
    assert!(rt.find("inbox-more").is_some());
    assert!(rt.find(&format!("copy-file-{oldest}")).is_none());
    rt.key(KeyEvent {
        key: Key::Command('f'),
        mods: rune::Mods::CMD,
    });
    rt.frame(0.5);
    rt.frame(0.5);
    type_text(&mut rt, "RePoRt");
    rt.frame(0.5);
    assert_eq!(rt.state.inbox.matching().count(), 1);
    assert!(rt.find("inbox-more").is_none());
    assert!(rt.find(&format!("more-file-{oldest}")).is_some());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.5);
    assert!(rt.state.inbox.query.text.is_empty());
    assert!(rt.find("inbox-panel").is_some());
    rt.paste("构建");
    rt.frame(0.5);
    assert_eq!(rt.state.inbox.matching().count(), 1);
    press_button(&mut rt, &format!("more-file-{oldest}"));
    rt.frame(1.1);
    rt.frame(1.5);
    press_button(&mut rt, &format!("copy-file-{oldest}"));
    rt.frame(0.5);
    assert_eq!(rt.state.inbox.unread(), PAGE_SIZE);
    for query in [
        oldest.to_string(),
        oldest.to_string()[..8].to_ascii_uppercase(),
    ] {
        rt.state.inbox.query = rune::TextEdit::new(&query);
        assert_eq!(
            rt.state
                .inbox
                .matching()
                .map(|e| e.record.file.id)
                .collect::<Vec<_>>(),
            vec![oldest]
        );
    }
    assert!(screen(&rt.state).lines().all(|l| !l.contains("RePoRt")));
}

#[cfg(unix)]
#[test]
fn search_opens_only_the_selected_result_and_preserves_filter_and_drag() {
    use crate::inbox::{Entry, Phase, Record};
    use retty_daemon::{Transfer, TransferId};
    let mut state = state_with_terminal();
    let dir = tempfile::tempdir().unwrap();
    state.inbox.root = dir.path().to_owned();
    let id = TransferId::new_v4();
    let report = "name,score\n实验 A,42\n";
    let record = Record {
        file: Transfer {
            id,
            bytes: report.len() as u64,
            name: "result 01.csv".into(),
            sha256: "c".repeat(64),
            created_at: 1,
        },
        host: "remote".into(),
        machine: "服务器".into(),
        received_at: Some(1),
    };
    let file = record.path(dir.path());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, report).unwrap();
    state.inbox.entries.push(Entry {
        record,
        phase: Phase::Received,
        unread: true,
    });
    state.open_inbox();
    state.inbox.query = rune::TextEdit::new("result");
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.frame(0.25);
    assert!(rt.take_path_requests().is_empty());
    rt.key(KeyEvent::from(Key::Command('f')));
    rt.frame(0.4);
    rt.frame(0.5);
    rt.key(KeyEvent::from(Key::Enter));
    assert!(wait(&mut rt, |s| s.inbox.unread() == 0));
    let requests = rt.take_path_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, rune::PathAction::Open);
    assert_eq!(requests[0].path, file);
    assert_eq!(rt.state.inbox.query.text, "result");
    assert!(rt.find("inbox-panel").is_some());
    let key = format!("drag-file-{id}");
    let (x, y) = rt.find(&key).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 22.0, y);
    assert!(
        rt.events
            .iter()
            .any(|s| s.starts_with("drag-out ") && s.ends_with(&key))
    );
    rt.pointer_up(x + 22.0, y);
    rt.frame(0.1);
    assert_eq!(std::fs::read_to_string(file).unwrap(), report);
    assert!(rt.take_path_requests().is_empty());
}

#[cfg(unix)]
#[test]
fn completed_receipt_opens_or_reveals_the_exact_file_only_on_explicit_command() {
    use crate::inbox::{Entry, Phase, Record};
    use retty_daemon::{Transfer, TransferId};
    let mut state = state_with_terminal();
    let dir = tempfile::tempdir().unwrap();
    state.inbox.root = dir.path().to_owned();
    let id = TransferId::new_v4();
    let mut pending = Entry {
        record: Record {
            file: Transfer {
                id,
                bytes: 3,
                name: "测试报告 · release 2.txt".into(),
                sha256: "a".repeat(64),
                created_at: 0,
            },
            host: "test".into(),
            machine: "Build".into(),
            received_at: Some(1),
        },
        phase: Phase::Received,
        unread: true,
    };
    let file = pending.record.path(dir.path());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "abc").unwrap();
    state.inbox.entries.push(Entry {
        record: pending.record.clone(),
        phase: Phase::Received,
        unread: true,
    });
    let other = TransferId::new_v4();
    pending.record.file.id = other;
    pending.record.received_at = None;
    pending.phase = Phase::Receiving(2);
    pending.unread = false;
    state.inbox.entries.push(pending);
    state.open_inbox();
    let mut rt = runtime(state);
    rt.frame(0.);
    rt.frame(0.6);
    assert!(rt.find(&format!("show-file-{other}")).is_none());
    assert!(rt.find(&format!("more-file-{other}")).is_none());
    assert!(rt.take_path_requests().is_empty());
    assert_eq!(rt.state.inbox.matching().count(), 2);
    press_button(&mut rt, &format!("more-file-{id}"));
    rt.frame(1.2);
    rt.frame(1.7);
    assert!(rt.find(&format!("open-with-{id}")).is_none());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(2.3);
    assert_eq!(rt.state.inbox.unread(), 1);
    assert!(rt.take_path_requests().is_empty());
    let next_request = |rt: &mut Runtime<AppState>| {
        for _ in 0..200 {
            thread::sleep(Duration::from_millis(10));
            rt.frame(0.01);
            let requests = rt.take_path_requests();
            if !requests.is_empty() {
                return requests;
            }
        }
        panic!("receipt check failed: {:?}", rt.state.notice)
    };
    press_button(&mut rt, &format!("show-file-{id}"));
    let shown = next_request(&mut rt);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].action, rune::PathAction::Reveal);
    assert_eq!(shown[0].path, file);
    assert_eq!(rt.state.inbox.matching().count(), 2);
    press_button(&mut rt, "inbox-all");
    rt.frame(3.1);
    rt.frame(3.4);
    press_button(&mut rt, &format!("receipt-file-{id}"));
    let opened = next_request(&mut rt);
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].action, rune::PathAction::Open);
    assert_eq!(opened[0].path, file);
    assert!(rt.find(&format!("show-file-{id}")).is_some());
    // A click after the file moved must not launch a missing file.
    let moved = dir.path().join("elsewhere");
    std::fs::rename(&file, &moved).unwrap();
    rt.state.notice = None;
    press_button(&mut rt, &format!("receipt-file-{id}"));
    assert!(wait(&mut rt, |s| s.notice.is_some()));
    assert!(
        [
            crate::i18n::Language::English,
            crate::i18n::Language::Chinese
        ]
        .into_iter()
        .any(|lang| {
            let messages = lang.messages();
            rt.state.notice.as_deref() == Some(tr!(@get messages, "inbox.moved"))
        }),
        "unexpected moved notice: {:?}",
        rt.state.notice
    );
    assert!(rt.take_path_requests().is_empty());
    rt.state.notice = None;
    std::os::unix::fs::symlink(&moved, &file).unwrap();
    press_button(&mut rt, &format!("show-file-{id}"));
    assert!(wait(&mut rt, |s| s.notice.is_some()));
    assert!(rt.take_path_requests().is_empty());
}

#[cfg(unix)]
#[test]
fn failed_batch_has_one_brief_warning_and_never_claims_success() {
    let tmp = tempfile::tempdir().unwrap();
    let mut rt = runtime(state_with_terminal());
    let initial = rt.state.focused_id();
    rt.state.inbox.root = tmp.path().join("receipts");
    rt.state
        .inbox
        .send_files_with_meta(
            "local",
            "local",
            None,
            vec![tmp.path().join("absent"), tmp.path().join("missing")],
        )
        .unwrap();
    assert!(wait(&mut rt, |s| s.notice.is_some()));
    assert_eq!(rt.state.inbox.pending(), 0);
    assert_eq!(rt.state.inbox.sent.len(), 2);
    assert!(
        rt.state
            .inbox
            .sent
            .iter()
            .all(|e| matches!(e.status, inbox::Delivery::Failed(_)))
    );
    assert_eq!(
        rt.state.notice.as_deref(),
        Some(plural!("upload.failed", 2).as_str())
    );
    assert_eq!(rt.state.focused_id(), initial);
    rt.frame(5.);
    rt.frame(0.4);
    assert!(rt.state.notice.is_none());
}

#[cfg(unix)]
#[test]
fn file_removal_is_safe_by_default_and_only_removes_the_bound_receipt() {
    use crate::inbox::{Entry, Phase, Record};
    use retty_daemon::{Transfer, TransferId};

    let dir = tempfile::tempdir().unwrap();
    let id = TransferId::new_v4();
    let record = Record {
        file: Transfer {
            id,
            bytes: 3,
            name: "confirmation.txt".into(),
            sha256: "a".repeat(64),
            created_at: 0,
        },
        host: "remote".into(),
        machine: "Build".into(),
        received_at: Some(1),
    };
    let file = record.path(dir.path());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "abc").unwrap();
    let mut state = state_with_terminal();
    state.inbox.root = dir.path().to_owned();
    state.inbox.entries.push(Entry {
        record,
        phase: Phase::Received,
        unread: false,
    });
    state.open_inbox();
    let mut rt = runtime(state);
    rt.set_viewport((520., 360.), 1.);
    rt.frame(0.);
    rt.frame(0.3);
    let more = format!("more-file-{id}");
    press_button(&mut rt, &more);
    rt.frame(0.5);
    rt.frame(0.8);
    press_button(&mut rt, &format!("remove-file-{id}"));
    rt.frame(0.01);
    assert_eq!(
        rt.state.inbox.confirm_remove,
        Some(id),
        "actions={:?}, inbox_open={}",
        rt.state.inbox.actions,
        rt.state.inbox_open()
    );
    rt.frame(1.1);
    assert!(file.exists());
    assert!(rt.state.inbox.confirm_remove == Some(id));
    assert_eq!(focused_key(&rt).as_deref(), Some("confirm-cancel"));
    let (rect, _) = rt.presented("remove-prompt").unwrap();
    assert!(rect[0] >= 0. && rect[1] >= 0.);
    assert!(rect[0] + rect[2] <= 520. && rect[1] + rect[3] <= 360.);

    rt.key(Key::Enter.into());
    assert!(file.exists() && rt.state.inbox.confirm_remove == Some(id));
    rt.key(Key::Escape.into());
    rt.frame(1.1);
    assert!(rt.state.inbox.confirm_remove.is_none());
    assert_eq!(focused_key(&rt).as_deref(), Some(more.as_str()));

    press_button(&mut rt, &more);
    rt.frame(1.4);
    press_button(&mut rt, &format!("remove-file-{id}"));
    rt.frame(0.01);
    rt.frame(1.7);
    press_button(&mut rt, "confirm-remove");
    rt.frame(0.05);
    assert!(rt.state.inbox.removing(id) || !file.exists());
    rt.state.confirm_removal();
    assert!(wait(&mut rt, |_| !file.exists()));
}

#[cfg(unix)]
#[test]
fn inbox_bulk_clear_works_for_received_and_sent_views() {
    use crate::inbox::{Delivery, Dispatch, Entry, Filter, Phase, Record};
    use retty_daemon::{Transfer, TransferId};

    let dir = tempfile::tempdir().unwrap();
    let make_record = |name: &str| {
        let id = TransferId::new_v4();
        let record = Record {
            host: "local".into(),
            machine: "Local".into(),
            file: Transfer {
                id,
                name: name.into(),
                bytes: 3,
                sha256: "0".repeat(64),
                created_at: 1,
            },
            received_at: Some(1),
        };
        let file = record.path(dir.path());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "abc").unwrap();
        (record, file)
    };
    let (r1, f1) = make_record("one.txt");
    let (r2, f2) = make_record("two.txt");
    let sent_id = TransferId::new_v4();
    let sending_id = TransferId::new_v4();

    let mut state = state_with_terminal();
    state.inbox.root = dir.path().to_owned();
    state.inbox.entries.push(Entry {
        record: r1,
        phase: Phase::Received,
        unread: false,
    });
    state.inbox.entries.push(Entry {
        record: r2,
        phase: Phase::Received,
        unread: true,
    });
    state.inbox.sent.push(Dispatch {
        id: sent_id,
        name: "sent.txt".into(),
        machine: "srv".into(),
        status: Delivery::Sent("/tmp/sent.txt".into()),
        time: 2,
        host: "srv".into(),
        bytes: 4,
        source: None,
        cancel: None,
        speed: None,
    });
    state.inbox.sent.push(Dispatch {
        id: sending_id,
        name: "sending.txt".into(),
        machine: "srv".into(),
        status: Delivery::Sending { sent: 2, total: 10 },
        time: 3,
        host: "srv".into(),
        bytes: 10,
        source: None,
        cancel: None,
        speed: None,
    });
    state.open_inbox();
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.frame(0.3);

    // Clear received files via footer button + confirmation.
    press_button(&mut rt, "inbox-clear");
    rt.frame(0.05);
    assert!(rt.state.inbox.confirm_clear.is_some());
    assert_eq!(focused_key(&rt).as_deref(), Some("confirm-cancel"));
    rt.key(Key::Escape.into());
    rt.frame(0.05);
    assert!(rt.state.inbox.confirm_clear.is_none());
    assert_eq!(focused_key(&rt).as_deref(), Some("inbox-clear"));

    press_button(&mut rt, "inbox-clear");
    rt.frame(0.05);
    press_button(&mut rt, "confirm-remove");
    assert!(wait(&mut rt, |s| s.inbox.entries.is_empty()
        && !f1.exists()
        && !f2.exists()));

    // Switch to Sent view and clear completed history immediately while keeping in-flight sends.
    rt.update(|s, _| s.inbox.select(Filter::Sent));
    rt.frame(0.05);
    press_button(&mut rt, "inbox-clear");
    rt.frame(0.05);
    assert!(rt.state.inbox.confirm_clear.is_none());
    assert_eq!(rt.state.inbox.sent.len(), 1);
    assert_eq!(rt.state.inbox.sent[0].id, sending_id);
}

#[test]
fn filtered_inbox_marks_only_the_displayed_scope_before_an_explicit_global_action() {
    use crate::inbox::{Entry, Phase, Record};
    use retty_daemon::{Transfer, TransferId};
    let dir = tempfile::tempdir().unwrap();
    let mut state = state_with_terminal();
    state.inbox.root = dir.path().to_path_buf();
    for (index, host) in ["camera", "build", "laptop"].into_iter().enumerate() {
        state.inbox.entries.push(Entry {
            phase: Phase::Received,
            unread: true,
            record: Record {
                host: host.into(),
                machine: host.into(),
                file: Transfer {
                    id: TransferId::new_v4(),
                    name: format!("{index}.log"),
                    bytes: 7,
                    sha256: "1".repeat(64),
                    created_at: 1,
                },
                received_at: Some(1),
            },
        });
    }
    let mut rt = runtime(state);
    rt.set_viewport((520., 360.), 1.);
    rt.frame(0.);
    rt.update(|s, _| {
        s.open_inbox();
        s.inbox.search_open = true;
        s.inbox.query = rune::TextEdit::new("build");
    });
    rt.frame(0.6);
    rt.frame(0.4);
    assert_eq!(rt.state.inbox.matching().count(), 1);
    press_button(&mut rt, "inbox-read");
    rt.frame(0.2);
    assert_eq!(rt.state.inbox.unread(), 2);
    assert!(rt.state.inbox.matching().all(|e| !e.unread));
    assert!(rt.find("inbox-read").is_none());
    rt.update(|s, _| s.inbox.clear_search());
    rt.frame(0.4);
    press_button(&mut rt, "inbox-read");
    rt.frame(0.2);
    assert_eq!(rt.state.inbox.unread(), 0);
    assert!(rt.find("inbox-read").is_none());
}

#[cfg(unix)]
#[test]
fn file_first_send_draft_supports_multi_machine_selection_and_forwarding() {
    use crate::inbox::{Entry, Phase, Record};
    use retty_daemon::{Transfer, TransferId};
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("alpha.txt");
    let b = tmp.path().join("beta.txt");
    std::fs::write(&a, b"alpha").unwrap();
    std::fs::write(&b, b"beta").unwrap();

    let mut state = state_with_terminal();
    state.inbox.root = tmp.path().join("receipts");
    let mut rt = runtime(state);
    rt.frame(0.);

    rt.update(|s, _| {
        s.stage_files_for_send(vec![a.clone(), b.clone()], None);
    });
    rt.frame(0.4);
    assert!(rt.find("send-draft-sheet").is_some());
    assert!(rt.find("staged-file-0").is_some());
    assert!(rt.find("staged-file-1").is_some());
    assert!(rt.find("send-target-local").is_some());
    press_button(&mut rt, "send-draft-submit");
    assert!(wait(&mut rt, |s| s.inbox.send_draft.is_none()
        && s.inbox.sent.len() == 2));
    assert!(rt.state.inbox.filter == inbox::Filter::Sent);

    // Forwarding a verified received receipt stages it into send_draft.
    let recv_id = TransferId::new_v4();
    let recv_dir = rt.state.inbox.root.join(recv_id.to_string()).join("files");
    std::fs::create_dir_all(&recv_dir).unwrap();
    let recv_file = recv_dir.join("forwarded.txt");
    std::fs::write(&recv_file, b"payload").unwrap();
    rt.update(|s, _| {
        s.inbox.entries.push(Entry {
            phase: Phase::Received,
            unread: true,
            record: Record {
                host: "local".into(),
                machine: "本机".into(),
                file: Transfer {
                    id: recv_id,
                    name: "forwarded.txt".into(),
                    bytes: 7,
                    sha256: "2".repeat(64),
                    created_at: 1,
                },
                received_at: Some(1),
            },
        });
        s.forward_received_to_send(vec![recv_id]);
    });
    rt.frame(0.4);
    assert!(rt.find("send-draft-sheet").is_some());
    assert!(
        rt.state
            .inbox
            .send_draft
            .as_ref()
            .is_some_and(|d| d.files.len() == 1 && d.files[0].name == "forwarded.txt")
    );
}

#[cfg(unix)]
#[test]
fn top_bar_shows_live_progress_for_download_and_upload_and_failed_upload_exposes_retry() {
    use crate::inbox::{Delivery, Dispatch, Entry, Phase, Record};
    use retty_daemon::{Transfer, TransferId};
    let tmp = tempfile::tempdir().unwrap();
    let mut state = state_with_terminal();
    state.inbox.root = tmp.path().join("receipts");

    let retryable_id = TransferId::new_v4();
    let non_retryable_id = TransferId::new_v4();
    state.inbox.sent = vec![
        Dispatch {
            id: TransferId::new_v4(),
            name: "uploading.bin".into(),
            machine: "local".into(),
            status: Delivery::Sending {
                sent: 40,
                total: 100,
            },
            time: 10,
            host: "local".into(),
            bytes: 100,
            source: None,
            cancel: None,
            speed: Some(1024),
        },
        Dispatch {
            id: retryable_id,
            name: "retry.bin".into(),
            machine: "local".into(),
            status: Delivery::Failed("offline".into()),
            time: 9,
            host: "local".into(),
            bytes: 10,
            source: Some(tmp.path().join("retry.bin")),
            cancel: None,
            speed: None,
        },
        Dispatch {
            id: non_retryable_id,
            name: "noretry.bin".into(),
            machine: "local".into(),
            status: Delivery::Failed("offline".into()),
            time: 8,
            host: "local".into(),
            bytes: 10,
            source: None,
            cancel: None,
            speed: None,
        },
    ];
    let mut rt = runtime(state);
    rt.frame(0.2);
    // Work Mode top bar AND Control Mode top Files tab stay completely free of transfer progress clutter;
    // per-item percentages and progress bars live cleanly inside Transfer History below.
    assert!(rt.find("top-transfer-progress").is_none());
    assert_eq!(
        rt.state.inbox.notification_count(),
        2,
        "only the two failed uploads"
    );
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.4);
    assert!(rt.find("control-tab-inbox-progress").is_none());
    assert!(rt.find("control-tab-inbox-badge").is_none());
    rt.update(|s, _| s.open_inbox_with_filter(inbox::Filter::Sent));
    rt.frame(0.4);
    assert!(rt.state.inbox_open());
    assert!(rt.state.inbox.filter == inbox::Filter::Sent);
    assert!(rt.find(&format!("retry-sent-{retryable_id}")).is_some());
    assert!(rt.find(&format!("retry-sent-{non_retryable_id}")).is_none());

    // Adding an active download renders its own per-item progress bar inside Transfer History without
    // adding extra status noise to the top Control Mode Files tab.
    let dl_id = TransferId::new_v4();
    rt.update(|s, _| {
        s.inbox.entries.push(Entry {
            phase: Phase::Receiving(25),
            unread: false,
            record: Record {
                host: "host".into(),
                machine: "srv".into(),
                file: Transfer {
                    id: dl_id,
                    name: "dl.bin".into(),
                    bytes: 100,
                    sha256: "3".repeat(64),
                    created_at: 1,
                },
                received_at: None,
            },
        });
    });
    rt.update(|s, _| s.open_inbox_with_filter(inbox::Filter::All));
    rt.frame(0.4);
    assert!(rt.find("control-tab-inbox-progress").is_none());
    assert!(rt.find(&format!("file-progress-{dl_id}")).is_some());
}

#[cfg(unix)]
#[test]
fn remote_browser_disconnected_host_never_lists_local_disk_and_local_multi_select_renders() {
    use crate::inbox::RemoteBrowser;
    use retty_daemon::DirEntryInfo;
    use std::collections::HashSet;
    use std::path::PathBuf;

    let mut state = state_with_terminal();
    let mut remote = config::Machine::ssh("gpu", "gpu.example.invalid");
    remote.remote_daemon = true;
    let remote_id = remote.id.clone();
    state.config.upsert_machine(remote);
    let mut rt = runtime(state);
    rt.frame(0.2);

    rt.update(|s, _| {
        s.browse_remote_dir(&remote_id, Some(PathBuf::from("/tmp")));
    });
    rt.frame(0.2);
    let browser = rt.state.inbox.browser.as_ref().unwrap();
    assert!(!browser.loading);
    assert!(browser.error.is_some());
    assert!(browser.entries.is_empty());

    rt.update(|s, _| {
        s.open_inbox();
        s.inbox.fetch_open = true;
        s.inbox.browser = Some(RemoteBrowser {
            host: "local".into(),
            path: PathBuf::from("/tmp"),
            parent: Some(PathBuf::from("/")),
            entries: vec![
                DirEntryInfo {
                    name: "logs".into(),
                    is_dir: true,
                    bytes: 0,
                    modified: 1,
                },
                DirEntryInfo {
                    name: "a.txt".into(),
                    is_dir: false,
                    bytes: 12,
                    modified: 1,
                },
                DirEntryInfo {
                    name: "b.txt".into(),
                    is_dir: false,
                    bytes: 24,
                    modified: 1,
                },
            ],
            selected: HashSet::new(),
            filter: rune::TextEdit::new(""),
            loading: false,
            error: None,
            request_id: 99,
        });
    });
    rt.frame(0.4);
    assert!(rt.find("pull-sheet").is_some());
    assert!(rt.find("inbox-remote-browser").is_some());
    assert!(rt.find("inbox-remote-pull-selected").is_some());
    press_button(&mut rt, "remote-file-1");
    rt.frame(0.2);
    press_button(&mut rt, "remote-file-2");
    rt.frame(0.2);
    let sel = &rt.state.inbox.browser.as_ref().unwrap().selected;
    assert_eq!(sel.len(), 2);
    assert!(sel.contains(&PathBuf::from("/tmp/a.txt")));
    assert!(sel.contains(&PathBuf::from("/tmp/b.txt")));

    rt.update(|s, _| {
        s.inbox.browser.as_mut().unwrap().filter = rune::TextEdit::new("b.txt");
    });
    rt.frame(0.2);
    assert!(rt.find("remote-file-1").is_none());
    assert!(rt.find("remote-file-2").is_some());
}

#[cfg(unix)]
#[test]
fn send_button_opens_dropzone_without_dialog_and_escape_unwinds_layers() {
    use retty_daemon::TransferId;

    let tmp = tempfile::tempdir().unwrap();
    let sample = tmp.path().join("notes.md");
    std::fs::write(&sample, b"hello").unwrap();

    let mut state = state_with_terminal();
    state.inbox.root = tmp.path().join("receipts");
    let mut rt = runtime(state);
    rt.frame(0.0);

    rt.update(|s, _| s.open_inbox());
    rt.frame(0.4);
    press_button(&mut rt, "inbox-send");
    rt.frame(0.4);
    assert!(rt.find("send-draft-sheet").is_some());
    assert!(rt.find("send-dropzone").is_some());
    assert!(rt.find("send-target-local").is_some());

    rt.update(|s, _| s.stage_files_for_send(vec![sample], None));
    rt.frame(0.2);
    assert!(rt.find("staged-file-0").is_some());
    assert!(rt.find("send-dropzone").is_none());

    press_button(&mut rt, "staged-remove-0");
    rt.frame(0.2);
    assert!(rt.find("send-draft-sheet").is_some());
    assert!(rt.find("send-dropzone").is_some());

    // Escape unwinds send_draft -> pull_sheet -> selection -> drawer.
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.2);
    assert!(rt.state.inbox.send_draft.is_none());
    assert!(rt.state.inbox_open());

    rt.update(|s, _| s.inbox.fetch_open = true);
    rt.frame(0.2);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.2);
    assert!(!rt.state.inbox.fetch_open);
    assert!(rt.state.inbox_open());

    rt.update(|s, _| {
        s.inbox.selected.insert(TransferId::new_v4());
    });
    rt.frame(0.2);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.2);
    assert!(rt.state.inbox.selected.is_empty());
    assert!(rt.state.inbox_open());

    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.4);
    assert!(matches!(rt.state.panel, app::Panel::None));
}

#[cfg(unix)]
#[test]
fn unread_inbox_badge_shows_on_files_tab_and_persists_across_workspaces() {
    use crate::inbox::{Entry, Phase, Record};
    use retty_daemon::{Transfer, TransferId};

    let mut state = state_with_terminal();
    let dir = tempfile::tempdir().unwrap();
    state.inbox.root = dir.path().to_path_buf();
    let first_page = state.active_page_id();
    let second_page = state.config.new_page("local").unwrap();
    state.select_page(&second_page);
    state.add_terminal();
    let second_term = state.focused_id().unwrap();
    state.select_page(&first_page);

    state.inbox.entries.push(Entry {
        phase: Phase::Received,
        unread: true,
        record: Record {
            host: "local".into(),
            machine: "Build".into(),
            file: Transfer {
                id: TransferId::new_v4(),
                name: "artifact.tar.gz".into(),
                bytes: 4096,
                sha256: "b".repeat(64),
                created_at: 1,
            },
            received_at: Some(1),
        },
    });

    let mut rt = runtime(state);
    rt.frame(0.1);

    let check_file_position = |rt: &Runtime<AppState>| {
        let (context, _) = rt.presented("quick-switch").unwrap();
        let (badge, _) = rt.presented("work-inbox-badge").unwrap();
        let gap = badge[0] - context[0] - context[2];
        assert!(
            (0.0..=8.0).contains(&gap),
            "context={context:?}, badge={badge:?}"
        );
        assert!((context[1] + context[3] / 2. - badge[1] - badge[3] / 2.).abs() <= 1.);
        assert!(rt.find("control-attention-dot").is_none());
    };
    check_file_position(&rt);

    // Open Overview: File Transfer tab carries its own numeric badge pill.
    press_button(&mut rt, "quick-switch");
    rt.frame(0.2);
    assert!(rt.find("control-files-badge").is_some());

    // Jump through Overview into a different workspace's terminal page: badge persists.
    press_button(&mut rt, &format!("overview-terminal-{second_term}"));
    rt.frame(0.2);
    assert_eq!(rt.state.active_page_id(), second_page);
    check_file_position(&rt);

    // Vertical tab layout also displays the global File Transfer badge pill.
    rt.update(|s, _| s.config.tab_bar_layout = config::TabBarLayout::Vertical);
    rt.frame(0.2);
    check_file_position(&rt);
    rt.set_titlebar_inset(78.);
    rt.frame(0.4);
    check_file_position(&rt);

    // Clicking the badge jumps straight to File Transfer; marking read clears all badges.
    press_button(&mut rt, "work-inbox-badge");
    rt.frame(0.2);
    assert!(rt.state.inbox_open());
    assert!(rt.find("control-files-badge").is_some());

    assert_eq!(
        rt.state.inbox.unread(),
        1,
        "keep new items marked during the visit"
    );
    assert!(rt.find("inbox-read").is_some());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.2);
    assert_eq!(rt.state.inbox.unread(), 0);
    assert!(rt.find("work-inbox-badge").is_none());
    assert!(rt.find("control-attention-dot").is_none());
}

fn unread_receipt(root: &std::path::Path, index: usize) -> inbox::Entry {
    let id = retty_daemon::TransferId::new_v4();
    std::fs::create_dir_all(root.join(id.to_string())).unwrap();
    inbox::Entry {
        phase: inbox::Phase::Received,
        unread: true,
        record: inbox::Record {
            host: "local".into(),
            machine: "Local".into(),
            file: retty_daemon::Transfer {
                id,
                name: format!("report-{index}.txt"),
                bytes: 1,
                sha256: "a".repeat(64),
                created_at: 1,
            },
            received_at: Some(1),
        },
    }
}

#[test]
fn leaving_inbox_acknowledges_only_rows_seen_before_the_last_frame() {
    use crate::inbox::PAGE_SIZE;
    let dir = tempfile::tempdir().unwrap();
    let mut state = state_with_terminal();
    state.inbox.root = dir.path().to_owned();
    state.inbox.entries = (0..=PAGE_SIZE)
        .map(|i| unread_receipt(dir.path(), i))
        .collect();
    let first = state.inbox.entries[0].record.file.id;
    let last = state.inbox.entries[PAGE_SIZE - 1].record.file.id;
    state.open_inbox();
    let mut rt = runtime(state);
    rt.set_viewport((760., 420.), 1.);
    rt.frame(0.3);
    rt.frame(0.3);
    assert!(rt.presented(&format!("file-unread-{first}")).is_some());
    assert_eq!(rt.state.inbox.unread(), PAGE_SIZE + 1);
    rt.update(|s, _| s.switch_control_tab(app::OverviewTab::Graph));
    rt.frame(0.3);
    assert!(!rt.state.inbox.entries[0].unread);
    assert!(
        rt.state.inbox.entries[PAGE_SIZE - 1].unread,
        "below the fold"
    );
    assert!(rt.state.inbox.entries[PAGE_SIZE].unread, "not paged in");
    assert!(wait(&mut rt, |_| dir
        .path()
        .join(first.to_string())
        .join("read")
        .is_file()));

    rt.update(|s, _| s.open_inbox());
    rt.frame(0.4);
    rt.update(|_, tx| tx.scroll_into_view(format!("file-row-{last}")));
    rt.frame(0.4);
    rt.frame(0.4);
    rt.update(|s, _| {
        s.inbox
            .entries
            .insert(0, unread_receipt(dir.path(), PAGE_SIZE + 1));
        s.switch_to_settings_tab();
    });
    assert!(
        !rt.state.inbox.entries[PAGE_SIZE].unread,
        "scrolled into view"
    );
    assert!(
        rt.state.inbox.entries[0].unread,
        "new arrival was never drawn"
    );
    assert!(rt.state.inbox.entries[PAGE_SIZE + 1].unread);
}

#[test]
fn hidden_and_searched_history_does_not_consume_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = state_with_terminal();
    state.inbox.root = dir.path().to_owned();
    state.inbox.entries.push(unread_receipt(dir.path(), 1));
    let mut rt = runtime(state);
    for mode in ["search", "browser", "draft", "unfocused"] {
        rt.update(|s, _| {
            s.open_inbox();
            match mode {
                "search" => s.inbox.query = rune::TextEdit::new("report"),
                "browser" => s.inbox.fetch_open = true,
                "draft" => s.inbox.send_draft = Some(Default::default()),
                "unfocused" => s.window_focused = false,
                _ => unreachable!(),
            }
        });
        rt.frame(0.4);
        rt.frame(0.4);
        rt.update(|s, _| {
            s.close_panel();
            s.inbox.send_draft = None;
        });
        rt.frame(0.4);
        assert_eq!(rt.state.inbox.unread(), 1, "{mode}");
    }
}

#[test]
fn file_alerts_separate_directions_keep_retry_and_leave_waiting_alone() {
    use crate::inbox::{Delivery, Filter, Phase};
    let dir = tempfile::tempdir().unwrap();
    let mut state = AppState::with_config(local_config());
    SCENES
        .iter()
        .find(|(name, _)| *name == "history-zh")
        .unwrap()
        .1(&mut state);
    state.inbox.root = dir.path().to_owned();
    let receipt = state
        .inbox
        .entries
        .iter()
        .find(|e| e.unread)
        .unwrap()
        .record
        .file
        .id;
    std::fs::create_dir_all(dir.path().join(receipt.to_string())).unwrap();
    let failed = state
        .inbox
        .entries
        .iter()
        .find(|e| matches!(e.phase, Phase::Failed(_)))
        .unwrap()
        .record
        .file
        .id;
    let sent = state
        .inbox
        .sent
        .iter()
        .find(|d| matches!(d.status, Delivery::Failed(_)))
        .unwrap()
        .id;
    let mut rt = runtime(state);
    rt.frame(0.4);
    assert_eq!(
        rt.state
            .control_switch_attention()
            .unwrap()
            .file_badge_count(),
        4
    );
    press_button(&mut rt, "inbox-read");
    rt.frame(0.4);
    assert_eq!(rt.state.inbox.unread(), 0);
    assert_eq!(
        rt.state
            .control_switch_attention()
            .unwrap()
            .file_badge_count(),
        2
    );
    assert_eq!(rt.state.inbox.notification_summary().failed_uploads, 1);
    assert!(rt.find("inbox-read").is_none());
    assert!(rt.find(&format!("receive-{failed}")).is_some());
    assert!(
        rt.state
            .inbox
            .entries
            .iter()
            .any(|e| e.phase == Phase::Waiting)
    );
    rt.update(|s, _| {
        s.inbox.entries.retain(|e| e.phase != Phase::Waiting);
        s.close_panel();
    });
    rt.frame(0.4);
    press_button(&mut rt, "work-inbox-badge");
    rt.frame(0.4);
    rt.frame(0.4);
    assert!(rt.state.inbox.filter == Filter::Sent);
    assert!(rt.find(&format!("sent-error-{sent}")).is_some());
    rt.update(|s, _| {
        s.inbox.entries.push(unread_receipt(dir.path(), 2));
        s.open_settings();
    });
    assert_eq!(rt.state.inbox.notification_summary().failed_uploads, 0);
    assert_eq!(rt.state.inbox.unread(), 1);
    assert!(
        rt.state
            .inbox
            .sent
            .iter()
            .any(|d| d.id == sent && matches!(d.status, Delivery::Failed(_)))
    );
    assert!(!dir.path().join(sent.to_string()).join("read").exists());
    assert!(!dir.path().join(failed.to_string()).join("read").exists());
}

#[test]
fn inspecting_a_machine_or_page_settles_visible_receipts_but_not_waiting_offers() {
    use crate::inbox::Phase;
    let dir = tempfile::tempdir().unwrap();
    for machine in [true, false] {
        let mut state = state_with_terminal();
        state.inbox.root = dir.path().to_owned();
        let mut offer = unread_receipt(dir.path(), 1);
        offer.phase = Phase::Waiting;
        offer.unread = false;
        offer.record.received_at = None;
        state.inbox.entries = vec![unread_receipt(dir.path(), 0), offer];
        state.open_inbox();
        let mut rt = runtime(state);
        rt.frame(0.4);
        rt.frame(0.4);
        rt.update(|s, _| {
            if machine {
                s.inspect_machine_in_overview("local");
            } else {
                s.inspect_page_in_overview(&s.active_page_id());
            }
        });
        assert!(rt.state.overview_graph_open());
        let counts = rt.state.inbox.notification_summary();
        assert_eq!(counts.unread_received, 0);
        assert_eq!(counts.pending_decisions, 1);
        assert_eq!(
            rt.state
                .control_switch_attention()
                .unwrap()
                .file_badge_count(),
            1
        );
        assert_eq!(rt.state.inbox.entries[1].phase, Phase::Waiting);
    }
}

#[test]
fn mixed_alerts_start_on_the_failed_side_and_settle_each_direction_on_switch() {
    use crate::inbox::Filter;
    let dir = tempfile::tempdir().unwrap();
    let mut state = AppState::with_config(local_config());
    SCENES
        .iter()
        .find(|(name, _)| *name == "history-zh")
        .unwrap()
        .1(&mut state);
    state.inbox.root = dir.path().to_owned();
    state.inbox.entries = vec![unread_receipt(dir.path(), 0)];
    state.close_panel();
    state.open_file_notifications();
    assert!(state.inbox.filter == Filter::Sent);
    let mut rt = runtime(state);
    rt.frame(0.4);
    rt.frame(0.4);
    press_button(&mut rt, "inbox-all");
    rt.frame(0.4);
    rt.frame(0.4);
    assert_eq!(rt.state.inbox.notification_summary().failed_uploads, 0);
    assert_eq!(rt.state.inbox.unread(), 1);
    assert!(rt.state.inbox.filter == Filter::All);
    assert!(
        rt.presented(&format!(
            "file-unread-{}",
            rt.state.inbox.entries[0].record.file.id
        ))
        .is_some()
    );
    press_button(&mut rt, "inbox-sent");
    rt.frame(0.4);
    assert!(rt.state.inbox.filter == Filter::Sent);
    assert_eq!(rt.state.inbox.unread(), 0);
    rt.update(|s, _| s.close_panel());
    assert_eq!(rt.state.inbox.notification_summary().total(), 0);
}

#[test]
fn read_all_respects_the_last_rendered_scope_and_excludes_late_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = state_with_terminal();
    state.inbox.root = dir.path().to_owned();
    state.inbox.entries.push(unread_receipt(dir.path(), 0));
    state.open_inbox();
    let displayed = state.inbox.read_targets();
    state.inbox.entries.push(unread_receipt(dir.path(), 1));
    state.inbox.mark_notices_read(&displayed);
    assert!(!state.inbox.entries[0].unread);
    assert!(state.inbox.entries[1].unread);
}

#[cfg(unix)]
#[test]
fn inbox_machine_filter_scopes_both_received_and_sent_transfers() {
    use crate::inbox::{Delivery, Dispatch, Entry, Filter, Phase, Record};
    use retty_daemon::{Transfer, TransferId};

    let dir = tempfile::tempdir().unwrap();
    let mut state = state_with_terminal();
    state.inbox.root = dir.path().to_owned();

    let rx_alpha = TransferId::new_v4();
    let rx_beta = TransferId::new_v4();
    let tx_alpha = TransferId::new_v4();
    let tx_legacy = TransferId::new_v4();

    let make_rx = |id: TransferId, host: &str, machine: &str, name: &str| Entry {
        record: Record {
            file: Transfer {
                id,
                name: name.into(),
                bytes: 512,
                sha256: "a".repeat(64),
                created_at: 1,
            },
            host: host.into(),
            machine: machine.into(),
            received_at: Some(1),
        },
        phase: Phase::Received,
        unread: true,
    };
    state.inbox.entries = vec![
        make_rx(rx_alpha, "gpu-1", "GPU-01", "weights.pt"),
        make_rx(rx_beta, "build-2", "Build-02", "artifact.tar.gz"),
    ];
    state.inbox.sent = vec![
        Dispatch {
            id: tx_alpha,
            name: "dataset.csv".into(),
            machine: "GPU-01".into(),
            status: Delivery::Sent("/tmp/dataset.csv".into()),
            time: 2,
            host: "gpu-1".into(),
            bytes: 128,
            source: None,
            cancel: None,
            speed: None,
        },
        Dispatch {
            id: tx_legacy,
            name: "legacy.bin".into(),
            machine: "LegacyBox".into(),
            status: Delivery::Sent("/tmp/legacy.bin".into()),
            time: 1,
            host: String::new(),
            bytes: 64,
            source: None,
            cancel: None,
            speed: None,
        },
    ];

    state.open_inbox();
    let mut rt = runtime(state);
    rt.frame(0.4);
    rt.frame(0.4);

    // Multi-machine transfer list surfaces compact machine filter pills.
    assert!(rt.find("inbox-machine-filters").is_some());
    assert!(rt.find("inbox-machine-filter-all").is_some());
    assert!(rt.find("inbox-machine-filter-gpu-1").is_some());
    assert!(rt.find("inbox-machine-filter-build-2").is_some());
    assert!(rt.find("inbox-machine-filter-name:legacybox").is_some());

    // Filtering by gpu-1 scopes received list, read_targets, and clearable_received.
    press_button(&mut rt, "inbox-machine-filter-gpu-1");
    rt.frame(0.2);
    assert_eq!(rt.state.inbox.machine_filter.as_deref(), Some("gpu-1"));
    assert_eq!(
        rt.state
            .inbox
            .matching()
            .map(|e| e.record.file.id)
            .collect::<Vec<_>>(),
        vec![rx_alpha]
    );
    assert_eq!(rt.state.inbox.clearable_received(), 1);
    assert_eq!(rt.state.inbox.read_targets().len(), 1);

    // Switching to Sent preserves the same machine filter across sent records too.
    press_button(&mut rt, "inbox-sent");
    rt.frame(0.2);
    assert!(rt.state.inbox.filter == Filter::Sent);
    assert_eq!(
        rt.state
            .inbox
            .matching_sent()
            .map(|d| d.id)
            .collect::<Vec<_>>(),
        vec![tx_alpha]
    );
    assert_eq!(rt.state.inbox.clearable_sent(), 1);

    // Clicking the row's machine chip toggles the filter off so all sent records return.
    press_button(&mut rt, &format!("sent-machine-{tx_alpha}"));
    rt.frame(0.2);
    assert_eq!(rt.state.inbox.machine_filter, None);
    assert_eq!(rt.state.inbox.matching_sent().count(), 2);

    // Legacy empty-host sent records filter cleanly by machine name fallback, and Esc clears it.
    press_button(&mut rt, &format!("sent-machine-{tx_legacy}"));
    rt.frame(0.2);
    assert_eq!(
        rt.state.inbox.machine_filter.as_deref(),
        Some("name:legacybox")
    );
    assert_eq!(
        rt.state
            .inbox
            .matching_sent()
            .map(|d| d.id)
            .collect::<Vec<_>>(),
        vec![tx_legacy]
    );
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.2);
    assert_eq!(rt.state.inbox.machine_filter, None);
    assert!(rt.state.inbox_open());
}
