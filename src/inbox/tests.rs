use super::*;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::thread;

// A real receipt fsync can outlast the transfer itself on busy CI disks.
#[track_caller]
fn until(mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for inbox");
        thread::sleep(Duration::from_millis(10));
    }
}

impl Inbox {
    pub(crate) fn poll(&mut self, auto: bool, notice: &mut Option<String>) -> bool {
        self.poll_window(auto, notice, &mut rune::Tx::default())
    }
}

#[test]
fn receipt_translates_the_system_local_label_without_renaming_a_sender() {
    use crate::i18n::Language;
    let mut record = Record {
        file: Transfer {
            id: TransferId::new_v4(),
            bytes: 1,
            name: "hello.md".into(),
            sha256: "a".repeat(64),
            created_at: 0,
        },
        host: "local".into(),
        machine: "本机".into(),
        received_at: Some(1),
    };
    assert_eq!(
        record.sender_name(Language::English.messages()),
        "Local machine"
    );
    assert_eq!(record.machine, "本机");
    record.host = "remote".into();
    assert_eq!(record.sender_name(Language::English.messages()), "本机");
    record.host = "local".into();
    record.machine = "Office Mac".into();
    assert_eq!(
        record.sender_name(Language::Chinese.messages()),
        "Office Mac"
    );
}

struct Fixture {
    temp: tempfile::TempDir,
    root: PathBuf,
    socket: PathBuf,
    server: Option<thread::JoinHandle<io::Result<()>>>,
}

impl Fixture {
    fn start() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("inbox");
        let socket = temp.path().join("daemon.sock");
        let path = socket.clone();
        let server = Some(thread::spawn(move || retty_daemon::run_blocking(&path)));
        until(|| Client::connect(&socket).is_ok());
        Self {
            temp,
            root,
            socket,
            server,
        }
    }

    fn send(&self, body: &[u8]) -> Record {
        let source = self.temp.path().join("source");
        fs::write(&source, body).unwrap();
        let file = Client::send_file(
            &self.socket,
            "报告 1.bin".into(),
            &mut File::open(source).unwrap(),
        )
        .unwrap();
        Record {
            file,
            host: "host".into(),
            machine: "训练机".into(),
            received_at: None,
        }
    }

    fn interrupted(&self, body: &[u8]) -> Record {
        let record = self.send(body);
        assert!(
            disk::receive(
                &Stop::default(),
                &self.socket,
                &self.root,
                record.clone(),
                |n| {
                    if n > 0 {
                        Err(io::Error::other("interrupt"))
                    } else {
                        Ok(())
                    }
                }
            )
            .is_err()
        );
        assert!(!record.path(&self.root).exists());
        record
    }

    fn outbox(&self) -> Vec<Transfer> {
        Client::connect(&self.socket).unwrap().outbox().unwrap()
    }

    fn loaded(&self) -> Inbox {
        let mut inbox = Inbox::new(self.root.clone(), Default::default());
        until(|| {
            inbox.poll(false, &mut None);
            !inbox.loading()
        });
        inbox
    }

    fn watch(&self) -> Inbox {
        let mut inbox = self.loaded();
        inbox.watch("host", "训练机", self.socket.clone(), false);
        inbox
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Ok(mut client) = Client::connect(&self.socket) {
            let _ = client.shutdown(true);
        }
        let _ = self.server.take().unwrap().join();
    }
}

#[test]
fn partial_survives_restart_and_resumes_at_the_last_written_byte() {
    let f = Fixture::start();
    let bytes: Vec<_> = (0..912_345_u32).map(|n| (n % 251) as u8).collect();
    let record = f.interrupted(&bytes);
    let partial = record.dir(&f.root).join("partial");
    let offset = partial.metadata().unwrap().len();
    assert!(offset > 0 && offset < bytes.len() as u64);
    let saved = disk::list(&f.root).pop().unwrap();
    assert!(saved.received_at.is_none());
    assert_eq!(saved.file, record.file);
    let mut progress = vec![];
    let result = disk::receive(&Stop::default(), &f.socket, &f.root, saved, |n| {
        progress.push(n);
        Ok(())
    })
    .unwrap();
    assert_eq!(progress.first(), Some(&offset));
    assert_eq!(progress.last(), Some(&record.file.bytes));
    assert!(!partial.exists());
    let target = result.path(&f.root);
    assert_eq!(
        target.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(fs::read(&target).unwrap() == bytes);
    assert!(result.received_at.is_some());
    // Simulate quitting after fsync but before the receipt reached the server.
    assert_eq!(f.outbox().len(), 1);
    let mut inbox = f.watch();
    until(|| {
        inbox.poll(true, &mut None);
        f.outbox().is_empty()
    });
    assert_eq!(inbox.entries.len(), 1);
    assert_eq!(inbox.unread(), 1);
}

#[test]
fn corruption_resets_partial_and_retry_keeps_unrelated_files_intact() {
    let f = Fixture::start();
    let bytes = vec![123; 343_019];
    let record = f.interrupted(&bytes);
    let partial = record.dir(&f.root).join("partial");
    OpenOptions::new()
        .write(true)
        .open(&partial)
        .unwrap()
        .write_all(b"x")
        .unwrap();
    let receive = || {
        disk::receive(&Stop::default(), &f.socket, &f.root, record.clone(), |_| {
            Ok(())
        })
    };
    assert!(receive().is_err());
    assert_eq!(partial.metadata().unwrap().len(), 0);
    let path = record.path(&f.root);
    assert!(!path.exists());
    assert_eq!(f.outbox().len(), 1);
    let other = f.temp.path().join("unrelated");
    fs::write(&other, "unrelated").unwrap();
    symlink(&other, &path).unwrap();
    assert!(receive().is_err());
    assert_eq!(fs::read(&other).unwrap(), b"unrelated");
    fs::remove_file(&path).unwrap();
    fs::write(&path, b"manual").unwrap();
    assert!(receive().is_err());
    assert_eq!(fs::read(&path).unwrap(), b"manual");
    fs::remove_file(&path).unwrap();
    let result = receive().unwrap();
    assert!(fs::read(result.path(&f.root)).unwrap() == bytes);
}

#[test]
fn disconnected_receipt_never_acknowledges_a_changed_or_missing_file() {
    let f = Fixture::start();
    let record = f.send(b"original");
    let received = disk::receive(&Stop::default(), &f.socket, &f.root, record.clone(), |_| {
        Ok(())
    })
    .unwrap();
    let path = received.path(&f.root);
    fs::write(&path, b"modified").unwrap();
    let mut inbox = f.watch();
    let mut notice = None;
    until(|| {
        inbox.poll(true, &mut notice);
        notice.is_some()
    });
    assert!(notice.unwrap().contains(&record.file.name));
    assert_eq!(f.outbox(), std::slice::from_ref(&record.file));
    drop(inbox);
    fs::remove_file(&path).unwrap();
    let mut inbox = f.watch();
    until(|| {
        inbox.poll(true, &mut None);
        matches!(inbox.entries[0].phase, Phase::Failed(_))
    });
    assert_eq!(f.outbox().len(), 1);
    assert!(!path.exists());
    inbox.accept(record.file.id);
    until(|| {
        inbox.poll(false, &mut None);
        inbox.unread() == 1 && f.outbox().is_empty()
    });
    assert_eq!(fs::read(path).unwrap(), b"original");
}

#[test]
fn cancellation_reclaims_incomplete_state_but_leaves_user_files() {
    let f = Fixture::start();
    let record = f.interrupted(&vec![5u8; 420_000]);
    let dir = record.dir(&f.root);
    let manual = dir.join("files").join("manual");
    fs::write(&manual, b"user").unwrap();
    let mut inbox = f.watch();
    until(|| {
        inbox.poll(false, &mut None);
        inbox.entries[0].phase == Phase::Waiting
    });
    Client::connect(&f.socket)
        .unwrap()
        .received(&record.file)
        .unwrap();
    until(|| {
        inbox.poll(false, &mut None);
        inbox.entries.is_empty() && !dir.join("receipt.json").exists()
    });
    assert!(disk::list(&f.root).is_empty());
    assert!(!dir.join("partial").exists());
    assert_eq!(fs::read(manual).unwrap(), b"user");
}

#[test]
fn manual_accepts_win_and_simultaneous_servers_share_one_auto_limit() {
    let mut inbox = Inbox::new(PathBuf::new(), Default::default());
    let entry = |host: &str, bytes, phase| Entry {
        record: Record {
            file: Transfer {
                id: TransferId::new_v4(),
                name: "file".into(),
                bytes,
                sha256: "1".repeat(64),
                created_at: 0,
            },
            host: host.into(),
            machine: host.into(),
            received_at: None,
        },
        phase,
        unread: false,
    };
    inbox.entries = vec![
        entry("a", AUTO_BYTES + 1, Phase::Waiting),
        entry("a", AUTO_BYTES, Phase::Waiting),
        entry("b", AUTO_TOTAL - 2 * AUTO_BYTES, Phase::Received),
        entry("b", AUTO_BYTES, Phase::Receiving(1)),
    ];
    assert_eq!(inbox.next_index("a", false), None);
    assert_eq!(inbox.next_index("a", true), Some(1));
    inbox.entries[2].record.file.bytes += 1;
    assert_eq!(inbox.next_index("a", true), None);
    inbox.accept(inbox.entries[0].record.file.id);
    assert_eq!(inbox.next_index("a", false), Some(0));
    assert_eq!(inbox.next_index("b", true), None);
    inbox.entries.truncate(2);
    assert_eq!(inbox.next_index("a", true), Some(0));
}

#[test]
fn pause_survives_restart_and_allows_other_files_to_arrive() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::start();
    let expected = vec![19; 16 * 1024 * 1024];
    let record = f.interrupted(&expected);
    let id = record.file.id;
    let partial = record.dir(&f.root).join("partial");
    let inode = partial.metadata().unwrap().ino();
    let mut inbox = f.watch();
    until(|| {
        inbox.poll(true, &mut None);
        matches!(inbox.entries[0].phase, Phase::Receiving(_))
    });
    inbox.pause(id);
    until(|| {
        inbox.poll(true, &mut None);
        inbox.sources["host"].active.is_none()
    });
    let position = partial.metadata().unwrap().len();
    assert!(position > 0 && position < record.file.bytes);
    assert_eq!(inbox.entries[0].phase, Phase::Paused(position));
    assert!(!record.path(&f.root).exists());
    let other = f.send(b"ready");
    until(|| {
        inbox.poll(true, &mut None);
        inbox.unread() == 1 && f.outbox().len() == 1
    });
    assert_eq!(fs::read(other.path(&f.root)).unwrap(), b"ready");
    assert_eq!(f.outbox(), std::slice::from_ref(&record.file));
    drop(inbox);
    let mut inbox = f.watch();
    until(|| {
        inbox.poll(true, &mut None);
        inbox.find(id).unwrap().phase == Phase::Paused(position)
    });
    assert!(inbox.sources["host"].active.is_none());
    inbox.accept(id);
    until(|| {
        inbox.poll(false, &mut None);
        inbox.unread() == 2 && f.outbox().is_empty()
    });
    let path = record.path(&f.root);
    assert_eq!(path.metadata().unwrap().ino(), inode);
    assert!(fs::read(path).unwrap() == expected);
    assert!(!partial.exists());
    assert!(disk::paused(&f.root, &record).is_none());
}

#[test]
fn export_marks_read_only_after_success() {
    let f = Fixture::start();
    let record = f.send(b"complete");
    let mut inbox = f.watch();
    until(|| {
        inbox.poll(true, &mut None);
        inbox.unread() == 1 && f.outbox().is_empty()
    });
    let mut notice = None;
    let target = f.temp.path().join("copy");
    let source = record.path(&f.root);
    let id = record.file.id;
    inbox.export(id, source.clone(), f.temp.path().join("missing/copy"));
    until(|| {
        inbox.poll(true, &mut notice);
        notice.is_some()
    });
    assert!(
        notice
            .take()
            .unwrap()
            .starts_with(&tr!("inbox.exportFailed", error = ""))
    );
    assert_eq!(inbox.unread(), 1);
    inbox.export(id, source.clone(), target.clone());
    until(|| {
        inbox.poll(true, &mut notice);
        inbox.confirmation.is_some()
    });
    assert!(notice.is_none());
    assert_eq!(inbox.unread(), 0);
    assert_eq!(fs::read(target).unwrap(), b"complete");
    assert_eq!(fs::read(source).unwrap(), b"complete");
    drop(inbox);
    assert_eq!(f.watch().unread(), 0);
}

#[test]
fn speed_excludes_the_existing_partial_and_smooths_bursts() {
    let mut speed = Speed::default();
    let start = Instant::now();
    let offset = 1u64 << 31;
    speed.record(start, offset);
    speed.record(start + Duration::from_millis(100), offset + 50);
    assert_eq!(speed.bytes_per_second, None);
    speed.record(start + Duration::from_millis(500), offset + 1000);
    assert_eq!(speed.bytes_per_second, Some(2000));
    speed.record(start + Duration::from_secs(1), offset + 3000);
    assert_eq!(speed.bytes_per_second, Some(3000));
}

#[test]
fn reimported_server_keeps_an_identical_paused_transfer() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::start();
    let bytes = vec![42; 1_234_567];
    let old = f.interrupted(&bytes);
    let inode = old.dir(&f.root).join("partial").metadata().unwrap().ino();
    disk::set_pause(&f.root, &old, true).unwrap();
    let mut inbox = Inbox::new(f.root.clone(), Default::default());
    inbox.watch("reimported", "新别名", f.socket.clone(), false);
    until(|| {
        inbox.poll(true, &mut None);
        matches!(
            inbox.entries.first().map(|e| &e.phase),
            Some(Phase::Paused(_))
        )
    });
    assert_eq!(inbox.entries[0].record.host, "reimported");
    assert_eq!(inbox.entries[0].record.machine, "新别名");
    assert_eq!(f.outbox().len(), 1);
    inbox.accept(old.file.id);
    until(|| {
        inbox.poll(true, &mut None);
        inbox.unread() == 1 && f.outbox().is_empty()
    });
    let target = old.path(&f.root);
    assert_eq!(target.metadata().unwrap().ino(), inode);
    assert!(fs::read(target).unwrap() == bytes);
    assert_eq!(disk::list(&f.root)[0].host, "reimported");
}

#[test]
fn clearing_offline_progress_is_confirmed_and_keeps_both_originals() {
    let f = Fixture::start();
    let bytes = vec![23; 554_321];
    let old = f.interrupted(&bytes);
    let id = old.file.id;
    let dir = old.dir(&f.root);
    let manual = dir.join("files/unrelated");
    fs::write(&manual, "keep").unwrap();
    let mut inbox = f.loaded();
    inbox.request_remove(id);
    assert_eq!(inbox.confirm_remove, Some(id));
    assert!(dir.join("partial").exists());
    inbox.request_remove(id);
    assert!(!inbox.removing(id));
    inbox.finish_remove();
    until(|| {
        inbox.poll(false, &mut None);
        inbox.entries.is_empty()
    });
    assert_eq!(f.outbox(), std::slice::from_ref(&old.file));
    assert!(fs::read(f.temp.path().join("source")).unwrap() == bytes);
    assert_eq!(fs::read(&manual).unwrap(), b"keep");
    assert!(!dir.join("partial").exists());
    assert!(disk::list(&f.root).is_empty());
    inbox.watch("host", "训练机", f.socket.clone(), false);
    until(|| {
        inbox.poll(true, &mut None);
        inbox.unread() == 1 && f.outbox().is_empty()
    });
    assert!(fs::read(old.path(&f.root)).unwrap() == bytes);
}

#[test]
fn a_missing_or_substituted_receipt_stays_unread() {
    let f = Fixture::start();
    let record = f.send("报告".as_bytes());
    let id = record.file.id;
    let mut inbox = f.watch();
    until(|| {
        inbox.poll(true, &mut None);
        inbox.unread() == 1 && f.outbox().is_empty()
    });
    let path = record.path(&f.root);
    fs::remove_file(&path).unwrap();
    symlink(f.temp.path().join("source"), &path).unwrap();
    inbox.request_path(id, rune::PathAction::Open);
    let mut notice = None;
    until(|| {
        inbox.poll(true, &mut notice);
        notice.is_some()
    });
    assert_eq!(inbox.unread(), 1);
}

#[test]
fn after_a_lost_ack_only_an_unchanged_file_is_confirmed() {
    use std::os::unix::net::UnixListener;
    for changed in [false, true] {
        let f = Fixture::start();
        let original = f.send(b"deliver me");
        let saved =
            disk::receive(&Stop::default(), &f.socket, &f.root, original, |_| Ok(())).unwrap();
        let alias = f.temp.path().join("receipt-channel");
        let listener = UnixListener::bind(&alias).unwrap();
        let next = f.socket.clone();
        let file = saved.path(&f.root);
        let disconnect = thread::spawn(move || {
            let (connection, _) = listener.accept().unwrap();
            if changed {
                fs::write(file, b"local edit").unwrap();
            }
            fs::remove_file(&alias).unwrap();
            symlink(next, &alias).unwrap();
            drop(connection);
        });
        let mut inbox = f.loaded();
        let sender = inbox.sender("host", Arc::default());
        sender.confirm(
            &f.temp.path().join("receipt-channel"),
            &f.root,
            &saved,
            true,
        );
        disconnect.join().unwrap();
        let mut notice = None;
        inbox.poll(false, &mut notice);
        assert_eq!(f.outbox().len(), usize::from(changed));
        assert_eq!(notice.is_some(), changed);
    }
}

#[test]
fn a_reimported_server_can_replace_a_missing_receipt_after_startup() {
    let f = Fixture::start();
    let original = f.send(b"report");
    let saved = disk::receive(&Stop::default(), &f.socket, &f.root, original, |_| Ok(())).unwrap();
    fs::remove_file(saved.path(&f.root)).unwrap();
    let mut inbox = Inbox::new(f.root.clone(), Default::default());
    assert!(inbox.loading());
    inbox.watch("new-id", "新别名", f.socket.clone(), false);
    until(|| {
        inbox.poll(true, &mut None);
        inbox
            .entries
            .first()
            .is_some_and(|e| matches!(e.phase, Phase::Failed(_)))
    });
    assert_eq!(inbox.entries[0].record.host, "new-id");
    inbox.accept(saved.file.id);
    until(|| {
        inbox.poll(false, &mut None);
        inbox.unread() == 1 && f.outbox().is_empty()
    });
    assert_eq!(inbox.entries.len(), 1);
    assert_eq!(fs::read(saved.path(&f.root)).unwrap(), b"report");
}

#[test]
fn hidden_downloads_keep_one_latest_update_without_repainting() {
    let f = Fixture::start();
    let id = f.send(&[0u8; 4096]).file.id;
    let mut inbox = f.watch();
    until(|| {
        inbox.poll(false, &mut None);
        inbox
            .entries
            .first()
            .is_some_and(|e| e.phase == Phase::Waiting)
    });
    inbox.entries[0].phase = Phase::Receiving(0);
    let sender = inbox.sender("host", inbox.sources["host"].stop.clone());
    let latest = LatestProgress::default();
    inbox.set_visible(false);
    for bytes in 1..=2000 {
        sender.progress(id, &latest, bytes);
    }
    // Only the worker and one queued event hold references.
    assert_eq!(Arc::strong_count(&latest), 2);
    assert!(!inbox.poll(false, &mut None));
    assert_eq!(inbox.entries[0].phase, Phase::Receiving(2000));
    inbox.set_visible(true);
    sender.progress(id, &latest, 3000);
    assert!(inbox.poll(false, &mut None));
    assert_eq!(inbox.entries[0].phase, Phase::Receiving(3000));
    inbox.set_visible(false);
    sender.emit(Event::Notice("finished".to_owned()));
    let mut notice = None;
    assert!(inbox.poll(false, &mut notice));
    assert_eq!(notice.as_deref(), Some("finished"));
}

#[test]
fn bulk_clear_received_only_removes_snapshotted_copies_and_tolerates_externally_deleted_dirs() {
    let f = Fixture::start();
    let first = f.send(b"alpha");
    let second = f.send(b"beta");
    let mut inbox = f.watch();
    until(|| {
        inbox.poll(true, &mut None);
        inbox.entries.len() == 2 && inbox.entries.iter().all(|e| e.phase == Phase::Received)
    });
    // Simulate user deleting one file's directory externally before clearing.
    fs::remove_dir_all(first.dir(&f.root)).unwrap();
    assert!(second.path(&f.root).exists());

    inbox.request_clear_received();
    assert_eq!(inbox.confirm_clear.as_ref().map(ClearRequest::len), Some(2));
    // A newly arriving file after the clear request must not be deleted.
    let third = f.send(b"gamma");
    until(|| {
        inbox.poll(true, &mut None);
        inbox.entries.len() == 3 && inbox.entries.iter().all(|e| e.phase == Phase::Received)
    });

    inbox.finish_remove();
    let mut notice = None;
    until(|| {
        inbox.poll(true, &mut notice);
        inbox.entries.len() == 1
    });
    assert!(notice.is_none(), "unexpected error notice: {notice:?}");
    assert_eq!(inbox.entries[0].record.file.id, third.file.id);
    assert!(!second.path(&f.root).exists());
    assert!(third.path(&f.root).exists());
}

#[test]
fn pending_offer_can_be_cancelled_from_inbox_without_deleting_source() {
    let f = Fixture::start();
    let record = f.send(b"queued payload");
    let id = record.file.id;
    let mut inbox = f.watch();
    until(|| {
        inbox.poll(false, &mut None);
        inbox
            .entries
            .first()
            .is_some_and(|e| e.record.file.id == id && e.phase == Phase::Waiting)
    });
    assert_eq!(f.outbox().len(), 1);

    inbox.request_remove(id);
    assert_eq!(inbox.confirm_remove, Some(id));
    inbox.finish_remove();
    let mut notice = None;
    until(|| {
        inbox.poll(false, &mut notice);
        inbox.entries.is_empty() && f.outbox().is_empty()
    });
    assert!(notice.is_none(), "unexpected error notice: {notice:?}");
    assert_eq!(
        fs::read(f.temp.path().join("source")).unwrap(),
        b"queued payload"
    );
}

#[test]
fn sent_history_supports_single_remove_and_bulk_clear_preserving_in_flight() {
    let f = Fixture::start();
    let mut inbox = f.loaded();
    let sending_id = TransferId::new_v4();
    let sent_a = TransferId::new_v4();
    let sent_b = TransferId::new_v4();
    let failed_id = TransferId::new_v4();
    inbox.sent = vec![
        Dispatch {
            id: sending_id,
            name: "live.bin".into(),
            machine: "srv".into(),
            status: Delivery::Sending { sent: 0, total: 10 },
            time: 10,
            host: "srv".into(),
            bytes: 10,
            source: None,
            cancel: None,
            speed: None,
        },
        Dispatch {
            id: sent_a,
            name: "a.txt".into(),
            machine: "srv".into(),
            status: Delivery::Sent("/remote/a.txt".into()),
            time: 9,
            host: "srv".into(),
            bytes: 1,
            source: None,
            cancel: None,
            speed: None,
        },
        Dispatch {
            id: sent_b,
            name: "b.txt".into(),
            machine: "srv".into(),
            status: Delivery::Sent("/remote/b.txt".into()),
            time: 8,
            host: "srv".into(),
            bytes: 1,
            source: None,
            cancel: None,
            speed: None,
        },
        Dispatch {
            id: failed_id,
            name: "c.txt".into(),
            machine: "srv".into(),
            status: Delivery::Failed("offline".into()),
            time: 7,
            host: "srv".into(),
            bytes: 1,
            source: None,
            cancel: None,
            speed: None,
        },
    ];
    inbox.select(Filter::Sent);
    assert_eq!(inbox.clearable_sent(), 3);
    assert!(!inbox.remove_sent(sending_id));
    assert!(inbox.remove_sent(sent_a));
    assert_eq!(inbox.clearable_sent(), 2);

    inbox.request_clear_sent();
    assert!(inbox.confirm_clear.is_none());
    assert_eq!(inbox.sent.len(), 1);
    assert_eq!(inbox.sent[0].id, sending_id);
}

#[test]
fn corrupt_sent_json_is_blocked_and_never_overwritten_by_new_dispatches() {
    let f = Fixture::start();
    fs::create_dir_all(&f.root).unwrap();
    let corrupt_bytes = b"[{ corrupt sent history json";
    let sent_path = f.root.join("sent.json");
    fs::write(&sent_path, corrupt_bytes).unwrap();

    let mut inbox = f.loaded();
    assert!(inbox.sent_blocked);
    assert!(inbox.sent.is_empty());

    let id = TransferId::new_v4();
    inbox.sent.push(Dispatch {
        id,
        name: "report.pdf".into(),
        machine: "srv".into(),
        status: Delivery::Sent("/remote/report.pdf".into()),
        time: 42,
        host: "srv".into(),
        bytes: 0,
        source: None,
        cancel: None,
        speed: None,
    });
    inbox.save_dispatches();
    assert!(inbox.remove_sent(id));
    drop(inbox);

    assert_eq!(
        fs::read(&sent_path).unwrap(),
        corrupt_bytes,
        "corrupted sent.json must remain byte-for-byte untouched"
    );
}

#[test]
fn small_file_jumps_ahead_of_large_queued_transfer() {
    let f = Fixture::start();
    let mut inbox = f.loaded();
    let make_entry = |name: &str, bytes: u64, phase: Phase| Entry {
        phase,
        unread: false,
        record: Record {
            host: "host".into(),
            machine: "srv".into(),
            file: Transfer {
                id: TransferId::new_v4(),
                name: name.into(),
                bytes,
                sha256: "a".repeat(64),
                created_at: 1,
            },
            received_at: None,
        },
    };
    let large_id = TransferId::new_v4();
    let small_id = TransferId::new_v4();
    // List is newest first; older large file sits at index 1, newer small file at index 0.
    let mut small = make_entry("summary.md", 1024, Phase::Queued);
    small.record.file.id = small_id;
    let mut large = make_entry("weights.bin", SMALL_FILE_BYTES + 1, Phase::Queued);
    large.record.file.id = large_id;
    inbox.entries = vec![small, large];
    let picked = inbox.next_index("host", false).unwrap();
    assert_eq!(inbox.entries[picked].record.file.id, small_id);

    // Same priority applies for automatic acceptance of Waiting offers.
    inbox.entries[0].phase = Phase::Waiting;
    inbox.entries[1].phase = Phase::Waiting;
    let picked_auto = inbox.next_index("host", true).unwrap();
    assert_eq!(inbox.entries[picked_auto].record.file.id, small_id);
}

#[test]
fn accept_all_queues_waiting_paused_and_failed_on_connected_hosts() {
    let f = Fixture::start();
    let mut inbox = f.watch();
    let entry = |host: &str, phase: Phase| Entry {
        phase,
        unread: false,
        record: Record {
            host: host.into(),
            machine: "srv".into(),
            file: Transfer {
                id: TransferId::new_v4(),
                name: "a.bin".into(),
                bytes: 128,
                sha256: "b".repeat(64),
                created_at: 1,
            },
            received_at: None,
        },
    };
    let waiting = entry("host", Phase::Waiting);
    let paused = entry("host", Phase::Paused(10));
    let failed = entry("host", Phase::Failed("boom".into()));
    let offline = entry("other", Phase::Waiting);
    let paused_id = paused.record.file.id;
    let offline_id = offline.record.file.id;
    inbox.paused.insert(paused_id, 10);
    inbox.entries = vec![waiting, paused, failed, offline];

    assert_eq!(inbox.pending_acceptable_count(), 3);
    assert_eq!(inbox.accept_all(), 3);
    assert!(inbox.paused.is_empty());
    assert_eq!(inbox.pending_acceptable_count(), 0);
    for e in &inbox.entries {
        if e.record.file.id == offline_id {
            assert_eq!(e.phase, Phase::Waiting);
        } else {
            assert_eq!(e.phase, Phase::Queued);
        }
    }
}

#[test]
fn export_to_dir_avoids_overwriting_existing_files() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("exports");
    fs::create_dir_all(&out).unwrap();
    let src1 = dir.path().join("s1");
    let src2 = dir.path().join("s2");
    let src3 = dir.path().join("s3");
    fs::write(&src1, b"first").unwrap();
    fs::write(&src2, b"second").unwrap();
    fs::write(&src3, b"third").unwrap();

    let p1 = disk::export_to_dir(&src1, &out, "report.txt").unwrap();
    let p2 = disk::export_to_dir(&src2, &out, "report.txt").unwrap();
    let p3 = disk::export_to_dir(&src3, &out, "report.txt").unwrap();

    assert_eq!(p1, out.join("report.txt"));
    assert_eq!(p2, out.join("report (1).txt"));
    assert_eq!(p3, out.join("report (2).txt"));
    assert_eq!(fs::read(&p1).unwrap(), b"first");
    assert_eq!(fs::read(&p2).unwrap(), b"second");
    assert_eq!(fs::read(&p3).unwrap(), b"third");
}

#[test]
fn active_transfer_summary_combines_download_upload_and_staging() {
    let f = Fixture::start();
    let mut inbox = f.watch();
    let dl_id = TransferId::new_v4();
    inbox.entries.push(Entry {
        phase: Phase::Receiving(30),
        unread: false,
        record: Record {
            host: "host".into(),
            machine: "srv".into(),
            file: Transfer {
                id: dl_id,
                name: "in.bin".into(),
                bytes: 100,
                sha256: "c".repeat(64),
                created_at: 1,
            },
            received_at: None,
        },
    });
    let dl_speed = Speed {
        bytes_per_second: Some(1024),
        ..Default::default()
    };
    inbox.sources.get_mut("host").unwrap().active = Some(Download {
        id: dl_id,
        speed: dl_speed,
        stop: Arc::default(),
    });
    inbox.sent.push(Dispatch {
        id: TransferId::new_v4(),
        name: "out.bin".into(),
        machine: "srv".into(),
        status: Delivery::Sending {
            sent: 50,
            total: 200,
        },
        time: 1,
        host: "host".into(),
        bytes: 200,
        source: None,
        cancel: None,
        speed: Some(2048),
    });
    inbox.begin_staging_pull("srv", "staged.bin");

    let summary = inbox.active_transfer_summary().unwrap();
    assert_eq!(summary.downloading, 1);
    assert_eq!(summary.uploading, 1);
    assert_eq!(summary.staging, 1);
    assert_eq!(summary.done_bytes, 80);
    assert_eq!(summary.total_bytes, 300);
    assert_eq!(summary.speed, 3072);
}

#[test]
fn auto_save_dir_exports_completed_receipt_without_clearing_unread() {
    let f = Fixture::start();
    let export_dir = f.temp.path().join("downloads");
    fs::create_dir_all(&export_dir).unwrap();
    let payload = b"auto saved report payload";
    let record = f.send(payload);
    let mut inbox = f.watch();
    inbox.auto_save_dir = Some(export_dir.clone());
    let exported = export_dir.join(&record.file.name);
    until(|| {
        inbox.poll(true, &mut None);
        exported.exists() && inbox.confirmation.is_some()
    });
    assert_eq!(fs::read(&exported).unwrap(), payload);
    assert_eq!(inbox.unread(), 1);
    assert_eq!(inbox.entries[0].phase, Phase::Received);
    assert!(inbox.confirmation.is_some());
}

#[test]
fn received_and_sent_badges_are_strictly_separated_by_direction() {
    let f = Fixture::start();
    let mut inbox = f.loaded();
    inbox.entries.push(Entry {
        phase: Phase::Waiting,
        unread: false,
        record: Record {
            host: "host".into(),
            machine: "srv".into(),
            file: Transfer {
                id: TransferId::new_v4(),
                name: "in.bin".into(),
                bytes: 100,
                sha256: "d".repeat(64),
                created_at: 1,
            },
            received_at: None,
        },
    });
    inbox.sent.push(Dispatch {
        id: TransferId::new_v4(),
        name: "out.bin".into(),
        machine: "srv".into(),
        status: Delivery::Sending {
            sent: 10,
            total: 100,
        },
        time: 1,
        host: "host".into(),
        bytes: 100,
        source: None,
        cancel: None,
        speed: None,
    });
    assert_eq!(inbox.incoming_pending(), 1);
    assert_eq!(inbox.uploading_count(), 1);
    assert_eq!(inbox.pending(), 2);
    assert_eq!(
        inbox.notification_count(),
        1,
        "only the waiting file needs input"
    );
    inbox.entries[0].phase = Phase::Receiving(1);
    assert_eq!(inbox.notification_count(), 0);
    inbox.entries[0].phase = Phase::Paused(1);
    assert_eq!(inbox.notification_count(), 1);
    inbox.entries[0].phase = Phase::Received;
    inbox.entries[0].unread = true;
    assert_eq!(inbox.notification_count(), 1);
    inbox.entries[0].unread = false;
    inbox.sent[0].status = Delivery::Failed("offline".into());
    assert_eq!(inbox.notification_count(), 1);
    assert_eq!(inbox.incoming_attention(), 0);
    assert_eq!(inbox.failed_uploads(), 1);
}

#[test]
fn small_files_sort_ahead_of_large_files_in_upload_batch() {
    let f = Fixture::start();
    let mut inbox = f.loaded();
    let large = f.temp.path().join("weights.bin");
    let small = f.temp.path().join("script.sh");
    let large_file = File::create(&large).unwrap();
    large_file.set_len(SMALL_FILE_BYTES + 1).unwrap();
    drop(large_file);
    fs::write(&small, b"echo hi\n").unwrap();

    inbox
        .send_files_with_meta("local", "local", None, vec![large, small])
        .unwrap();
    assert_eq!(inbox.sent.len(), 2);
    assert_eq!(inbox.sent[0].name, "script.sh");
    assert_eq!(inbox.sent[1].name, "weights.bin");
}

#[test]
fn remote_browser_preserves_cross_directory_selection_on_same_host_and_clears_on_host_switch() {
    let f = Fixture::start();
    let mut inbox = f.loaded();
    let req1 = inbox.begin_browse("forgets", PathBuf::from("/home/hw/reports"));
    let report = PathBuf::from("/home/hw/reports/eval.md");
    inbox
        .browser
        .as_mut()
        .unwrap()
        .selected
        .insert(report.clone());

    let req2 = inbox.begin_browse("forgets", PathBuf::from("/home/hw/logs"));
    assert_ne!(req1, req2);
    assert!(inbox.browser.as_ref().unwrap().selected.contains(&report));
    inbox.sender("", Arc::default()).emit(Event::DirListed {
        request_id: req2,
        host: "forgets".into(),
        result: Ok(retty_daemon::DirListing {
            path: PathBuf::from("/home/hw/logs"),
            parent: Some(PathBuf::from("/home/hw")),
            entries: Vec::new(),
        }),
    });
    assert!(inbox.poll(false, &mut None));
    assert!(inbox.browser.as_ref().unwrap().selected.contains(&report));

    inbox.begin_browse("lager", PathBuf::from("/home/hw"));
    assert!(inbox.browser.as_ref().unwrap().selected.is_empty());
}

#[test]
fn failed_dispatch_alert_is_per_attempt_and_only_successes_survive_reload() {
    let f = Fixture::start();
    let mut inbox = f.loaded();
    let failed = TransferId::new_v4();
    let success = TransferId::new_v4();
    for id in [failed, success] {
        inbox.sent.push(Dispatch {
            id,
            name: "report.pdf".into(),
            machine: "srv".into(),
            status: Delivery::Sending { sent: 0, total: 1 },
            time: 42,
            host: "srv".into(),
            bytes: 1,
            source: Some(f.temp.path().join("local.pdf")),
            cancel: None,
            speed: None,
        });
    }
    inbox.complete_dispatch(success, Ok("/remote/report.pdf".into()));
    inbox.select(Filter::Sent);
    for reason in ["offline", "retry failed"] {
        inbox.complete_dispatch(failed, Err(reason.into()));
        assert_eq!(inbox.notification_summary().failed_uploads, 1);
        inbox.note_viewed(FileNotice::UploadFailed(failed));
        inbox.finish_history_visit();
        assert_eq!(inbox.notification_summary().failed_uploads, 0);
        assert!(inbox.sent[0].source.is_some());
        assert!(matches!(&inbox.sent[0].status, Delivery::Failed(e) if e == reason));
    }
    inbox.save_dispatches();
    drop(inbox);
    assert!(!f.root.join(failed.to_string()).exists());
    let reloaded = f.loaded();
    assert!(!reloaded.sent_blocked);
    assert_eq!(reloaded.sent.len(), 1);
    assert_eq!(reloaded.sent[0].id, success);
    assert_eq!(reloaded.notification_summary().failed_uploads, 0);
}
