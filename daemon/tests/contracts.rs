//! Node 4 (Retty Daemon) & Node 5 (CLI) Authority, Isolation & Blast-Radius Contracts.
//!
//! Exercises the real Unix-socket daemon and real `retty-daemon` CLI binary across:
//! 1. Outbox path-traversal safety, SHA-256 integrity, and sibling transfer isolation.

use retty_daemon::{
    BoardControlAction, BoardControlOp, BoardLifecycle, BoardPostRequest, BoardTaskOp,
    BoardWaitReason, BoardWaitRequest, Client, CreateSpec, SessionId, Size,
};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

struct Daemon {
    _dir: tempfile::TempDir,
    socket: PathBuf,
    server: Option<thread::JoinHandle<()>>,
}

impl Daemon {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        let srv_sock = socket.clone();
        let server = thread::spawn(move || {
            let _ = retty_daemon::run_blocking(&srv_sock);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while Client::connect(&socket).is_err() {
            assert!(Instant::now() < deadline, "daemon did not start");
            thread::sleep(Duration::from_millis(10));
        }
        Self {
            _dir: dir,
            socket,
            server: Some(server),
        }
    }

    fn client(&self) -> Client {
        Client::connect(&self.socket).unwrap()
    }

    fn spawn_pty(&self, cwd: &Path) -> SessionId {
        self.client()
            .create(CreateSpec {
                cwd: Some(cwd.to_path_buf()),
                size: Size { rows: 24, cols: 80 },
                shell: Some(PathBuf::from("/bin/sh")),
                ..CreateSpec::default()
            })
            .unwrap()
            .id
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(mut c) = Client::connect(&self.socket) {
            let _ = c.shutdown(true);
        }
        if let Some(handle) = self.server.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn daemon_outbox_path_safety_integrity_and_sibling_isolation() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let s1 = daemon.spawn_pty(cwd.path());
    let s2 = daemon.spawn_pty(cwd.path());

    // 1. Unsafe/traversal filenames MUST be rejected before touching DaemonDB.
    let payload_file = cwd.path().join("ok.txt");
    fs::write(&payload_file, b"hello safe payload").unwrap();
    for bad_name in [
        "../escape.txt",
        "nested/path.txt",
        "..",
        ".",
        "",
        "bad\0name.txt",
    ] {
        let mut f = File::open(&payload_file).unwrap();
        assert!(
            Client::send_file(&daemon.socket, bad_name.into(), &mut f).is_err(),
            "unsafe outbox filename must be rejected: {bad_name:?}"
        );
    }
    assert!(daemon.client().outbox().unwrap().is_empty());

    // 2. Queue two independent transfers (`a.bin` and `b.bin`), fetch & acknowledge `a.bin`,
    //    and verify `b.bin` stays intact with exact bytes & SHA-256 even after closing `s1`.
    let path_a = cwd.path().join("a.bin");
    let path_b = cwd.path().join("b.bin");
    let bytes_a = b"alpha-delivery-bytes-1234567890".to_vec();
    let bytes_b = b"beta-sibling-bytes-abcdefghijkl".to_vec();
    fs::write(&path_a, &bytes_a).unwrap();
    fs::write(&path_b, &bytes_b).unwrap();

    let t_a = Client::send_file(
        &daemon.socket,
        "a.bin".into(),
        &mut File::open(&path_a).unwrap(),
    )
    .unwrap();
    let t_b = Client::send_file(
        &daemon.socket,
        "b.bin".into(),
        &mut File::open(&path_b).unwrap(),
    )
    .unwrap();

    let mut got_a = Vec::new();
    Client::fetch_file(&daemon.socket, &t_a, 0, |chunk| {
        got_a.extend_from_slice(chunk);
        Ok(())
    })
    .unwrap();
    assert_eq!(got_a, bytes_a);

    // Acknowledging `t_a` removes ONLY `t_a`; closing `s1` leaves `t_b` intact.
    let mut client = daemon.client();
    client.received(&t_a).unwrap();
    client.close(s1).unwrap();
    let outbox_after = client.outbox().unwrap();
    assert_eq!(outbox_after.len(), 1);
    assert_eq!(outbox_after[0], t_b);

    // Fetch `t_b` with resume offset and verify exact remaining suffix.
    let mut tail_b = Vec::new();
    Client::fetch_file(&daemon.socket, &t_b, 5, |chunk| {
        tail_b.extend_from_slice(chunk);
        Ok(())
    })
    .unwrap();
    assert_eq!(tail_b, bytes_b[5..]);

    client.received(&t_b).unwrap();
    assert!(client.outbox().unwrap().is_empty());
    client.close(s2).unwrap();
}

fn cli_cmd(daemon: &Daemon) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_retty-daemon"));
    for key in [
        "RETTY_SOCKET",
        "RETTY_CLI",
        "RETTY_SKILL",
        "RETTY_SESSION_ID",
        "RETTY_CAPABILITIES",
        "RETTY_WORKSPACE_ID",
        "RETTY_WORKSPACE_NAME",
        "RETTY_AGENT_NAME",
    ] {
        cmd.env_remove(key);
    }
    cmd.arg("--socket").arg(&daemon.socket);
    cmd
}

#[test]
fn daemon_blackboard_safety_corruption_isolation_and_wakeup_contracts() {
    let daemon = Daemon::start();

    // 1. Unsafe board ids / pin keys / actor names are rejected without writing to disk.
    let mut client = daemon.client();
    for bad_board in ["../escape", "a/b", ".hidden", "..", "", "bad\0id"] {
        assert!(
            client
                .board_show(bad_board.into(), None, false, false)
                .is_err(),
            "unsafe board id must be rejected: {bad_board:?}"
        );
    }
    // There is only one task. A legacy key must never be silently accepted
    // as an edit to it, even when the unknown key appears in a wire request.
    for bad_key in ["../x", "-lead", "UPPER", "", "has space"] {
        assert!(
            serde_json::from_value::<BoardTaskOp>(serde_json::json!({
                "key": bad_key, "body": "x", "actor": "codex"
            }))
            .is_err(),
            "unsafe pin key must be rejected: {bad_key:?}"
        );
        let output = cli_cmd(&daemon)
            .env("RETTY_WORKSPACE_ID", "ws-safe")
            .args(["board", "pin", bad_key, "x", "--from=codex"])
            .output()
            .unwrap();
        assert!(!output.status.success());
    }
    for invalid in ["../x", ".hidden", "a/b", "", "bad\0id"] {
        let task = BoardTaskOp {
            to: vec!["codex".into(), invalid.into()],
            remove: false,
            body: Some("x".into()),
            actor: "human".into(),
            session_id: None,
            expect_rev: Some(0),
            lock: None,
            force: false,
        };
        assert!(client.board_task("ws-safe".into(), task.clone()).is_err());
        assert!(
            client
                .board_task(
                    "ws-safe".into(),
                    BoardTaskOp {
                        actor: invalid.into(),
                        to: Vec::new(),
                        ..task
                    }
                )
                .is_err()
        );
    }
    assert!(
        !daemon
            .socket
            .with_added_extension("boards")
            .join("ws-safe/board.json")
            .exists()
    );

    // 2. Corrupted board.json MUST stay completely untouched and block all mutations.
    let corrupt_dir = daemon
        .socket
        .with_added_extension("boards")
        .join("ws-corrupt");
    fs::create_dir_all(&corrupt_dir).unwrap();
    let corrupt_path = corrupt_dir.join("board.json");
    let corrupt_bytes = b"{ broken json bytes that must never be overwritten";
    fs::write(&corrupt_path, corrupt_bytes).unwrap();
    assert!(
        client
            .board_show("ws-corrupt".into(), None, false, false)
            .is_err()
    );
    assert!(
        client
            .board_post(
                "ws-corrupt".into(),
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: None,
                    to: vec!["claude".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "must fail".into(),
                    body: String::new(),
                }
            )
            .is_err()
    );
    assert_eq!(fs::read(&corrupt_path).unwrap(), corrupt_bytes);

    // 3. Sibling workspace boards stay isolated; event-driven wait wakes without polling,
    //    never self-wakes, and wakes on assigned task updates and lifecycle pause/done.
    let wait_sock = daemon.socket.clone();
    let waiter = thread::spawn(move || {
        let mut c = Client::connect(&wait_sock).unwrap();
        c.board_wait(
            "ws-alpha".into(),
            BoardWaitRequest {
                recipient: "claude".into(),
                epoch: None,
                after: Some(0),
                timeout_secs: 10,
                include_task: false,
            },
        )
        .unwrap()
    });
    thread::sleep(Duration::from_millis(80));

    // Post on sibling board and self-post for claude must NOT wake ws-alpha's claude waiter.
    client
        .board_post(
            "ws-beta".into(),
            BoardPostRequest {
                from: "codex".into(),
                session_id: None,
                to: vec!["claude".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "sibling board post".into(),
                body: String::new(),
            },
        )
        .unwrap();
    client
        .board_post(
            "ws-alpha".into(),
            BoardPostRequest {
                from: "claude".into(),
                session_id: None,
                to: vec!["claude".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "self note must not wake self".into(),
                body: String::new(),
            },
        )
        .unwrap();
    thread::sleep(Duration::from_millis(80));
    assert!(
        !waiter.is_finished(),
        "sibling or self post must not wake waiter"
    );

    // Targeted post wakes waiter immediately.
    let sent = client
        .board_post(
            "ws-alpha".into(),
            BoardPostRequest {
                from: "codex".into(),
                session_id: Some("sess-codex".into()),
                to: vec!["claude".into()],
                reply_to: None,
                refs: vec!["src/auth.rs:10-40".into()],
                summary: "Please cross-check auth lock".into(),
                body: "Verified unit tests pass.".into(),
            },
        )
        .unwrap();
    let woken = waiter.join().unwrap();
    assert_eq!(woken.reason, BoardWaitReason::Messages);
    assert_eq!(woken.messages.len(), 1);
    assert_eq!(woken.messages[0].seq, sent.message.seq);
    assert_eq!(woken.messages[0].body, "Verified unit tests pass.");

    // Task assignment wakes its recipient immediately, even without --include-task.
    let cursor = woken.latest_seq;
    let wait_sock = daemon.socket.clone();
    let task_waiter = thread::spawn(move || {
        let mut c = Client::connect(&wait_sock).unwrap();
        c.board_wait(
            "ws-alpha".into(),
            BoardWaitRequest {
                recipient: "codex".into(),
                epoch: None,
                after: Some(cursor),
                timeout_secs: 10,
                include_task: false,
            },
        )
        .unwrap()
    });
    thread::sleep(Duration::from_millis(80));
    let assignment = client
        .board_task(
            "ws-alpha".into(),
            BoardTaskOp {
                to: vec!["codex".into()],
                remove: false,
                body: Some("Tighten auth concurrency with zero regressions".into()),
                actor: "human".into(),
                session_id: None,
                expect_rev: Some(0),
                lock: Some(true),
                force: false,
            },
        )
        .unwrap();
    let task_res = task_waiter.join().unwrap();
    assert_eq!(task_res.reason, BoardWaitReason::Messages);
    assert!(task_res.task_changed);
    assert_eq!(task_res.messages.len(), 1);
    assert_eq!(Some(task_res.messages[0].seq), assignment.posted_seq);
    assert_eq!(task_res.messages[0].from, "human");
    assert_eq!(task_res.messages[0].to, ["codex"]);
    assert_eq!(task_res.latest_seq, task_res.messages[0].seq);
    let assigned = assignment.task.unwrap();
    assert!(assigned.locked);
    assert_eq!(
        task_res.messages[0].refs,
        [format!("task:r{}", assigned.rev)]
    );
    assert_eq!(
        client
            .board_show("ws-alpha".into(), None, true, false)
            .unwrap()
            .task,
        Some(assigned)
    );

    // Pause keeps blocked waiters parked (preserving waiting status) and queues posts;
    // Resume wakes the parked waiter in place with queued posts; only Done exits with LifecycleChanged.
    let cursor2 = task_res.latest_seq;
    let wait_sock = daemon.socket.clone();
    let pause_waiter = thread::spawn(move || {
        let mut c = Client::connect(&wait_sock).unwrap();
        c.board_wait(
            "ws-alpha".into(),
            BoardWaitRequest {
                recipient: "claude".into(),
                epoch: None,
                after: Some(cursor2),
                timeout_secs: 10,
                include_task: false,
            },
        )
        .unwrap()
    });
    thread::sleep(Duration::from_millis(80));
    client
        .board_control(
            "ws-alpha".into(),
            BoardControlOp {
                action: BoardControlAction::Pause,
                actor: "human".into(),
                session_id: None,
                reason: Some("human review".into()),
            },
        )
        .unwrap();
    // Posts while paused stay queued without waking the parked waiter.
    let queued = client
        .board_post(
            "ws-alpha".into(),
            BoardPostRequest {
                from: "human".into(),
                session_id: None,
                to: vec!["claude".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "Queued while paused".into(),
                body: "Deliver after resume.".into(),
            },
        )
        .unwrap();
    thread::sleep(Duration::from_millis(80));
    assert!(
        !pause_waiter.is_finished(),
        "paused board must keep waiter parked until resume or done"
    );
    // Timeout while paused returns Timeout (not LifecycleChanged) with lifecycle=Paused.
    let paused_poll = client
        .board_wait(
            "ws-alpha".into(),
            BoardWaitRequest {
                recipient: "claude".into(),
                epoch: None,
                after: Some(cursor2),
                timeout_secs: 0,
                include_task: false,
            },
        )
        .unwrap();
    assert_eq!(paused_poll.reason, BoardWaitReason::Timeout);
    assert_eq!(paused_poll.lifecycle, BoardLifecycle::Paused);
    assert!(paused_poll.messages.is_empty());

    // Resume wakes the parked waiter in place with the queued post.
    client
        .board_control(
            "ws-alpha".into(),
            BoardControlOp {
                action: BoardControlAction::Resume,
                actor: "human".into(),
                session_id: None,
                reason: None,
            },
        )
        .unwrap();
    let resumed = pause_waiter.join().unwrap();
    assert_eq!(resumed.reason, BoardWaitReason::Messages);
    assert_eq!(resumed.lifecycle, BoardLifecycle::Active);
    assert_eq!(resumed.messages.len(), 1);
    assert_eq!(resumed.messages[0].seq, queued.message.seq);

    // Done exits a parked waiter immediately with LifecycleChanged.
    let cursor3 = resumed.latest_seq;
    let wait_sock = daemon.socket.clone();
    let done_waiter = thread::spawn(move || {
        let mut c = Client::connect(&wait_sock).unwrap();
        c.board_wait(
            "ws-alpha".into(),
            BoardWaitRequest {
                recipient: "claude".into(),
                epoch: None,
                after: Some(cursor3),
                timeout_secs: 10,
                include_task: false,
            },
        )
        .unwrap()
    });
    thread::sleep(Duration::from_millis(80));
    client
        .board_control(
            "ws-alpha".into(),
            BoardControlOp {
                action: BoardControlAction::Done,
                actor: "human".into(),
                session_id: None,
                reason: Some("round complete".into()),
            },
        )
        .unwrap();
    let done = done_waiter.join().unwrap();
    assert_eq!(done.reason, BoardWaitReason::LifecycleChanged);
    assert_eq!(done.lifecycle, BoardLifecycle::Done);

    // Sibling board stays unaffected and active.
    let beta = client
        .board_show("ws-beta".into(), None, false, false)
        .unwrap();
    assert_eq!(beta.lifecycle, BoardLifecycle::Active);
    assert_eq!(beta.total_messages, 1);
    assert!(beta.task.is_none());
}

#[test]
fn daemon_blackboard_cli_crawl_search_timeout_and_skill_sync() {
    let daemon = Daemon::start();

    // 1. CLI `board task`, `post` (stdin Markdown), `show`, `search`, `read` (range/chain/index),
    //    `wait` (timeout exit 124), and `archive` via RETTY_WORKSPACE_ID.
    let mut task_child = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args(["board", "task", "--lock", "--from=human", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    task_child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Ship cross-verified auth refactor\n")
        .unwrap();
    let task_out = task_child.wait_with_output().unwrap();
    assert!(
        task_out.status.success(),
        "{}",
        String::from_utf8_lossy(&task_out.stderr)
    );

    let task_json: serde_json::Value = serde_json::from_slice(&task_out.stdout).unwrap();
    assert_eq!(task_json["task"]["locked"], true);
    assert_eq!(
        task_json["task"]["body"].as_str().unwrap().trim(),
        "Ship cross-verified auth refactor"
    );
    assert!(task_json["posted_seq"].is_null());

    let mut post1 = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .env("RETTY_AGENT_NAME", "codex")
        .args([
            "board",
            "post",
            "--to=claude",
            "--ref",
            "src/auth.rs:42-88",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    post1
        .stdin
        .take()
        .unwrap()
        .write_all(b"## Refactored refresh_token\nAdded unit test coverage.\n")
        .unwrap();
    let post1_out = post1.wait_with_output().unwrap();
    assert!(
        post1_out.status.success(),
        "{}",
        String::from_utf8_lossy(&post1_out.stderr)
    );
    let p1_json: serde_json::Value = serde_json::from_slice(&post1_out.stdout).unwrap();
    let p1_seq = p1_json["message"]["seq"].as_u64().unwrap();
    assert_eq!(p1_json["message"]["summary"], "Refactored refresh_token");

    let post2_out = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args([
            "board",
            "post",
            "--from",
            "claude",
            "--to",
            "codex",
            "--reply-to",
            &p1_seq.to_string(),
            "--ref",
            "src/auth.rs:70",
            "--summary",
            "Cancel path leaks lock",
            "--body",
            "Guard drop happens after await point.",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        post2_out.status.success(),
        "{}",
        String::from_utf8_lossy(&post2_out.stderr)
    );
    let p2_json: serde_json::Value = serde_json::from_slice(&post2_out.stdout).unwrap();
    let p2_seq = p2_json["message"]["seq"].as_u64().unwrap();

    // `board search` finds exact hit by text + --ref without dumping full bodies.
    let search_out = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args([
            "board",
            "search",
            "await",
            "--ref",
            "src/auth.rs",
            "--from",
            "claude",
            "--to",
            "codex",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(search_out.status.success());
    let search_json: serde_json::Value = serde_json::from_slice(&search_out.stdout).unwrap();
    assert_eq!(search_json["total_hits"], 1);
    assert_eq!(search_json["message_hits"][0]["seq"], p2_seq);
    assert!(search_json["message_hits"][0].get("body").is_none());
    assert!(search_json["message_hits"][0].get("kind").is_none());
    assert!(p1_json["message"].get("kind").is_none());
    assert!(p2_json["message"].get("kind").is_none());

    // `board read --chain` pulls both posts in causal order.
    let chain_out = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args(["board", "read", "--chain", &p2_seq.to_string(), "--json"])
        .output()
        .unwrap();
    assert!(chain_out.status.success());
    let chain_json: serde_json::Value = serde_json::from_slice(&chain_out.stdout).unwrap();
    let msgs = chain_json["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["seq"], p1_seq);
    assert_eq!(msgs[1]["seq"], p2_seq);

    // `board wait --timeout 1` exits cleanly with code 124 on timeout.
    let wait_out = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args([
            "board",
            "wait",
            "--for",
            "kimi",
            "--after",
            &p2_seq.to_string(),
            "--timeout",
            "1",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(wait_out.status.code(), Some(124));
    let wait_json: serde_json::Value = serde_json::from_slice(&wait_out.stdout).unwrap();
    assert_eq!(wait_json["reason"], "timeout");

    // `board archive` snapshots old board and resets active board; old history stays readable.
    let arch_out = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args(["board", "archive", "--label", "round-1", "--json"])
        .output()
        .unwrap();
    assert!(arch_out.status.success());
    let arch_json: serde_json::Value = serde_json::from_slice(&arch_out.stdout).unwrap();
    let archive_id = arch_json["archived_id"].as_str().unwrap().to_owned();
    assert_eq!(arch_json["latest_seq"], 0);

    let archived_read = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args([
            "board",
            "read",
            &p2_seq.to_string(),
            "--archive",
            &archive_id,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(archived_read.status.success());
    let archived_json: serde_json::Value = serde_json::from_slice(&archived_read.stdout).unwrap();
    assert_eq!(
        archived_json["messages"][0]["summary"],
        "Cancel path leaks lock"
    );

    // `board show --archive`, `board archives`, `board export` (md/json), and `board archive --delete`.
    let arch_show = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args(["board", "show", "--archive", &archive_id, "--json"])
        .output()
        .unwrap();
    assert!(arch_show.status.success());
    let arch_show_json: serde_json::Value = serde_json::from_slice(&arch_show.stdout).unwrap();
    assert_eq!(arch_show_json["archive"], archive_id);
    assert_eq!(arch_show_json["task"], task_json["task"]);
    for old in ["goal", "rules", "pins"] {
        assert!(arch_show_json.get(old).is_none());
    }

    let arch_list = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args(["board", "archives", "--json"])
        .output()
        .unwrap();
    assert!(arch_list.status.success());
    let arch_list_json: serde_json::Value = serde_json::from_slice(&arch_list.stdout).unwrap();
    assert_eq!(arch_list_json.as_array().unwrap().len(), 1);

    let export_dir = tempfile::tempdir().unwrap();
    let export_md_path = export_dir.path().join("exported.md");
    let export_out = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args([
            "board",
            "export",
            "--archive",
            &archive_id,
            "-o",
            export_md_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(export_out.status.success());
    let exported_md = fs::read_to_string(&export_md_path).unwrap();
    assert!(exported_md.contains("# Blackboard Archive: page-cli-1"));
    assert!(exported_md.contains("Cancel path leaks lock"));
    assert!(exported_md.contains("## Timeline"));

    let export_full = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args([
            "board",
            "export",
            "--archive",
            &archive_id,
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(export_full.status.success());
    let export_full_json: serde_json::Value = serde_json::from_slice(&export_full.stdout).unwrap();
    assert_eq!(export_full_json["archive"], archive_id);
    assert_eq!(export_full_json["task"], task_json["task"]);
    assert_eq!(export_full_json["messages"].as_array().unwrap().len(), 2);
    assert_eq!(export_full_json["messages"][0]["seq"], p1_seq);
    assert_eq!(export_full_json["messages"][1]["seq"], p2_seq);
    assert_eq!(export_full_json["messages"][1]["reply_to"], p1_seq);
    assert!(exported_md.contains("## Task"));
    assert!(exported_md.contains("Ship cross-verified auth refactor"));
    for args in [
        &["board", "export", "--decisions-only"][..],
        &[
            "board",
            "post",
            "--kind=handoff",
            "--to=codex",
            "--body=untyped",
        ],
        &["board", "search", "await", "--kind", "review"],
    ] {
        let rejected = cli_cmd(&daemon)
            .env("RETTY_WORKSPACE_ID", "page-cli-1")
            .args(args)
            .output()
            .unwrap();
        assert!(
            !rejected.status.success(),
            "retired selector was accepted: {args:?}"
        );
    }

    let arch_del = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args(["board", "archive", "--delete", &archive_id, "--json"])
        .output()
        .unwrap();
    assert!(arch_del.status.success());
    let arch_list_after = cli_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .args(["board", "archives", "--json"])
        .output()
        .unwrap();
    assert!(arch_list_after.status.success());
    let arch_list_after_json: serde_json::Value =
        serde_json::from_slice(&arch_list_after.stdout).unwrap();
    assert!(arch_list_after_json.as_array().unwrap().is_empty());

    // 2. `retty skill --check` / `--sync` version parity & self-update loop.
    let ok_check = cli_cmd(&daemon)
        .args(["skill", "--check", retty_daemon::skill::VERSION, "--json"])
        .output()
        .unwrap();
    assert!(ok_check.status.success());
    let ok_json: serde_json::Value = serde_json::from_slice(&ok_check.stdout).unwrap();
    assert_eq!(ok_json["up_to_date"], true);

    let stale_check = cli_cmd(&daemon)
        .args(["skill", "--check", "0.0.1", "--json"])
        .output()
        .unwrap();
    assert_eq!(stale_check.status.code(), Some(2));
    let stale_json: serde_json::Value = serde_json::from_slice(&stale_check.stdout).unwrap();
    assert_eq!(stale_json["up_to_date"], false);
    assert_eq!(stale_json["current"], retty_daemon::skill::VERSION);

    let skill_dir = tempfile::tempdir().unwrap();
    let agent_skill = skill_dir.path().join("SKILL.md");
    fs::write(&agent_skill, "---\nversion: 0.0.1\n---\nold").unwrap();

    let sync1 = cli_cmd(&daemon)
        .args(["skill", "--sync", agent_skill.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(sync1.status.success());
    let sync1_json: serde_json::Value = serde_json::from_slice(&sync1.stdout).unwrap();
    assert_eq!(sync1_json["updated"], true);
    assert_eq!(
        fs::read_to_string(&agent_skill).unwrap(),
        retty_daemon::skill::SKILL_MD
    );

    let sync2 = cli_cmd(&daemon)
        .args(["skill", "--sync", agent_skill.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(sync2.status.success());
    let sync2_json: serde_json::Value = serde_json::from_slice(&sync2.stdout).unwrap();
    assert_eq!(sync2_json["updated"], false);

    // 3. `retty context --json` exposes workspace identity and board capability.
    let ctx_out = cli_cmd(&daemon)
        .env("TERM_PROGRAM", "Retty")
        .env("RETTY_WORKSPACE_ID", "page-cli-1")
        .env("RETTY_WORKSPACE_NAME", "Auth Refactor")
        .args(["context", "--json"])
        .output()
        .unwrap();
    assert!(ctx_out.status.success());
    let ctx: serde_json::Value = serde_json::from_slice(&ctx_out.stdout).unwrap();
    assert_eq!(ctx["workspace_id"], "page-cli-1");
    assert_eq!(ctx["workspace_name"], "Auth Refactor");
    assert!(
        ctx["capabilities"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|c| c == "board"))
    );
}
