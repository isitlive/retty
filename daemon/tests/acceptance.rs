//! End-to-end acceptance scenario against the built daemon binary (see README).
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use retty_daemon::{
    AttachOptions, Attachment, Client, CreateSpec, Frame, PROTOCOL_VERSION, SessionId, Size, Status,
};
use std::io::{self, ErrorKind};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::mpsc;
use std::thread::sleep;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

/// Exercise the shipped binary, optionally through a cross-architecture runner.
fn daemon_command() -> Command {
    let binary = std::env::var_os("RETTY_TEST_DAEMON_BIN")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_retty-daemon").into());
    let mut command = if let Some(runner) = std::env::var_os("RETTY_TEST_RUNNER") {
        let mut command = Command::new(runner);
        command.arg(binary);
        command
    } else {
        Command::new(binary)
    };
    // Keep tests hermetic when `cargo test` itself runs inside a Retty terminal.
    for key in [
        "RETTY_SOCKET",
        "RETTY_SESSION_ID",
        "RETTY_SESSION",
        "RETTY_SKILL",
        "RETTY_CLI",
        "RETTY_CAPABILITIES",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
    ] {
        command.env_remove(key);
    }
    command
}

struct Daemon {
    child: Child,
    socket: PathBuf,
    _dir: tempfile::TempDir,
}

impl Daemon {
    fn start() -> Self {
        Self::start_in(tempfile::tempdir().unwrap())
    }

    /// Starts a daemon on `dir/run/daemon.sock`, e.g. again after a previous one stopped.
    fn start_in(dir: tempfile::TempDir) -> Self {
        let socket = dir.path().join("run/daemon.sock");
        let child = daemon_command()
            .arg("--socket")
            .arg(&socket)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + TIMEOUT;
        while Client::connect(&socket).is_err() {
            assert!(Instant::now() < deadline, "daemon did not start");
            sleep(Duration::from_millis(20));
        }
        Daemon {
            child,
            socket,
            _dir: dir,
        }
    }

    fn client(&self) -> Client {
        Client::connect(&self.socket).unwrap()
    }

    fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "daemon did not exit");
            sleep(Duration::from_millis(20));
        }
    }

    /// Waits for the process to exit and hands back its directory for a restart.
    fn into_dir(mut self) -> tempfile::TempDir {
        self.wait_exit();
        let dir = tempfile::tempdir().unwrap();
        std::mem::replace(&mut self._dir, dir)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(mut client) = Client::connect(&self.socket) {
            let _ = client.shutdown(true);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct PrivateHolder {
    child: Child,
    socket: PathBuf,
}

impl PrivateHolder {
    fn start(public: &Path, slot: usize) -> Self {
        let suffix = char::from(b"hijklmnopqrstuvwxyz"[slot]);
        let socket = public.with_added_extension(suffix.to_string());
        let child = daemon_command()
            .arg("--pty-holder")
            .arg(public)
            .arg(slot.to_string())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + TIMEOUT;
        while Client::connect(&socket).is_err() {
            assert!(Instant::now() < deadline, "private holder did not start");
            sleep(Duration::from_millis(20));
        }
        Self { child, socket }
    }

    fn client(&self) -> Client {
        Client::connect(&self.socket).unwrap()
    }

    fn wait_exit(&mut self) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "private holder failed: {status}");
                return;
            }
            assert!(
                Instant::now() < deadline,
                "idle private holder did not exit"
            );
            sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for PrivateHolder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spec(cwd: &Path) -> CreateSpec {
    CreateSpec {
        cwd: Some(cwd.to_owned()),
        size: Size { rows: 24, cols: 80 },
        shell: Some("/bin/sh".into()),
        args: Vec::new(),
        env: vec![
            ("PS1".into(), "$ ".into()),
            ("ENV".into(), "/dev/null".into()),
        ],
        ..CreateSpec::default()
    }
}

fn text(frame: &Frame) -> String {
    frame.screen().unwrap().contents()
}

/// Moves blocking `recv` calls to a thread so the test can apply timeouts.
fn frames(mut attachment: Attachment) -> mpsc::Receiver<io::Result<Frame>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        loop {
            let frame = attachment.recv();
            let end = frame.is_err();
            if tx.send(frame).is_err() || end {
                break;
            }
        }
    });
    rx
}

fn next(rx: &mpsc::Receiver<io::Result<Frame>>) -> io::Result<Frame> {
    rx.recv_timeout(TIMEOUT)
        .expect("timed out waiting for a frame")
}

fn wait_frame(
    rx: &mpsc::Receiver<io::Result<Frame>>,
    what: &str,
    done: impl Fn(&Frame) -> bool,
) -> Frame {
    let deadline = Instant::now() + TIMEOUT;
    let mut last = String::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(Ok(frame)) if done(&frame) => return frame,
            Ok(Ok(frame)) => last = text(&frame),
            Ok(Err(error)) => panic!("stream ended while waiting for {what}: {error}\n{last}"),
            Err(_) => panic!("timed out waiting for {what}; last screen:\n{last}"),
        }
    }
}

fn has_shell_prompt(frame: &Frame) -> bool {
    frame
        .screen()
        .is_ok_and(|s| s.contents().contains('$') && s.cursor_position().1 >= 2)
}

fn wait_snapshot(client: &mut Client, id: SessionId, needle: &str) -> Frame {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let frame = client.snapshot(id, 0).unwrap();
        if text(&frame).contains(needle) {
            return frame;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {needle}; screen:\n{}",
            text(&frame)
        );
        sleep(Duration::from_millis(50));
    }
}

fn alive(pid: u32) -> bool {
    kill(Pid::from_raw(pid as i32), None).is_ok()
}

#[test]
fn reconnect_resize_exit_and_close() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(daemon.socket.parent().unwrap()), 0o700);
    assert_eq!(mode(&daemon.socket), 0o600);

    // A second daemon on the same socket refuses to start and leaves the first one alone.
    let second = daemon_command()
        .arg("--socket")
        .arg(&daemon.socket)
        .output()
        .unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("another daemon"));

    // Client A starts a shell, leaves state and delayed output behind, then disconnects entirely.
    let (id, pid) = {
        let mut a = daemon.client();
        let info = a.create(spec(cwd.path())).unwrap();
        assert_eq!(info.status, Status::Running);
        let attachment = Client::attach(&daemon.socket, info.id).unwrap();
        assert_eq!(attachment.id(), info.id);
        a.input(info.id, b"X=41\r(sleep 0.15; echo DELAYED_$((20+1)))&\r")
            .unwrap();
        drop(attachment);
        (info.id, info.pid)
    };
    sleep(Duration::from_millis(250));

    // Client B finds the same shell, including the output produced while nobody was attached.
    let mut b = daemon.client();
    let list = b.list().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        (list[0].id, list[0].pid, &list[0].status),
        (id, pid, &Status::Running)
    );
    wait_snapshot(&mut b, id, "DELAYED_21");
    let rx = frames(Client::attach(&daemon.socket, id).unwrap());
    let first = next(&rx).unwrap();
    assert!(
        text(&first).contains("DELAYED_21"),
        "first frame:\n{}",
        text(&first)
    );
    b.input(id, b"echo R_$((X+1))\r").unwrap();
    wait_frame(&rx, "R_42", |f| text(f).contains("R_42"));

    // Resizing reaches both the PTY and the parsed screen.
    let size = Size {
        rows: 33,
        cols: 101,
    };
    b.resize(id, size).unwrap();
    b.input(id, b"stty size\r").unwrap();
    let frame = wait_frame(&rx, "stty size", |f| text(f).contains("33 101"));
    assert_eq!(frame.session.size, size);
    assert_eq!(
        b.resize(id, Size { rows: 1, cols: 5 }).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );

    // Exiting one shell ends its stream with a final frame and leaves other sessions working.
    let other = b.create(spec(cwd.path())).unwrap();
    b.input(id, b"exit 7\r").unwrap();
    let last = wait_frame(&rx, "exit status", |f| f.session.status != Status::Running);
    assert_eq!(
        last.session.status,
        Status::Exited {
            code: 7,
            signal: None
        }
    );
    assert_eq!(next(&rx).unwrap_err().kind(), ErrorKind::UnexpectedEof);
    assert!(!alive(pid), "exited shell should be reaped");
    let info = b.list().unwrap().into_iter().find(|s| s.id == id).unwrap();
    assert_eq!(
        info.status,
        Status::Exited {
            code: 7,
            signal: None
        }
    );
    assert!(text(&b.snapshot(id, 0).unwrap()).contains("exit 7"));
    assert_eq!(
        b.input(id, b"true\r").unwrap_err().kind(),
        ErrorKind::BrokenPipe
    );
    b.input(other.id, b"echo S2_$((1+1))\r").unwrap();
    wait_snapshot(&mut b, other.id, "S2_2");

    // Close ends the remaining shell and its subscribers; unknown ids report a lost session.
    let other_rx = frames(Client::attach(&daemon.socket, other.id).unwrap());
    next(&other_rx).unwrap();
    b.close(id).unwrap();
    b.close(other.id).unwrap();
    assert!(b.list().unwrap().is_empty());
    loop {
        match next(&other_rx) {
            Ok(_) => continue,
            Err(error) => break assert_eq!(error.kind(), ErrorKind::UnexpectedEof),
        }
    }
    let deadline = Instant::now() + TIMEOUT;
    while alive(other.pid) {
        assert!(Instant::now() < deadline, "closed shell still running");
        sleep(Duration::from_millis(50));
    }
    assert_eq!(
        Client::attach(&daemon.socket, id).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(b.snapshot(id, 0).unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(b.close(id).unwrap_err().kind(), ErrorKind::NotFound);
}

#[test]
fn sighup_is_ignored_and_sigterm_cleans_up() {
    let mut daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let info = daemon.client().create(spec(cwd.path())).unwrap();
    let pid = Pid::from_raw(daemon.child.id() as i32);

    kill(pid, Signal::SIGHUP).unwrap();
    sleep(Duration::from_millis(200));
    assert_eq!(daemon.client().list().unwrap().len(), 1);

    kill(pid, Signal::SIGTERM).unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = daemon.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "daemon ignored SIGTERM");
        sleep(Duration::from_millis(20));
    };
    assert!(status.success());
    assert!(!daemon.socket.exists());
    while alive(info.pid) {
        assert!(Instant::now() < deadline, "session outlived the daemon");
        sleep(Duration::from_millis(50));
    }
}

#[test]
fn stale_socket_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let mut child = daemon_command()
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let result = loop {
        match Client::connect(&socket).and_then(|mut c| c.list()) {
            Ok(list) => break Ok(list),
            Err(_) if Instant::now() < deadline => sleep(Duration::from_millis(20)),
            Err(error) => break Err(error),
        }
    };
    let mode = std::fs::metadata(&socket).map(|m| m.permissions().mode() & 0o777);
    let _ = child.kill();
    let _ = child.wait();
    assert!(result.unwrap().is_empty());
    assert_eq!(mode.unwrap(), 0o600);
}

#[test]
fn slow_attachment_does_not_block_the_session() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let id = client.create(spec(cwd.path())).unwrap().id;
    // Subscribe but do not read while the shell floods the PTY.
    let stalled = Client::attach(&daemon.socket, id).unwrap();
    client
        .input(id, b"yes | head -n 200000; echo FLOOD_$((2+3))\r")
        .unwrap();
    let started = Instant::now();
    wait_snapshot(&mut client, id, "FLOOD_5");
    assert!(started.elapsed() < TIMEOUT);
    // Frames were coalesced instead of queued, so the reader catches up to the final screen quickly.
    let rx = frames(stalled);
    wait_frame(&rx, "latest frame", |f| text(f).contains("FLOOD_5"));
    client.close(id).unwrap();
}

fn wait_dead(pid: u32, what: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while alive(pid) {
        assert!(Instant::now() < deadline, "{what}");
        sleep(Duration::from_millis(50));
    }
}

#[test]
fn hello_and_shutdown() {
    let mut daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let hello = client.hello().unwrap();
    assert_eq!(hello.protocol, PROTOCOL_VERSION);
    assert_eq!(hello.build, retty_daemon::build_id());
    assert_eq!(hello.pid, daemon.child.id());
    assert_eq!(hello.sessions, 0);

    // A running shell blocks a polite shutdown; an exited one does not.
    let info = client.create(spec(cwd.path())).unwrap();
    assert_eq!(client.hello().unwrap().sessions, 1);
    let busy = client.shutdown(false).unwrap_err();
    assert_eq!(busy.kind(), ErrorKind::ResourceBusy, "{busy}");
    assert!(daemon.child.try_wait().unwrap().is_none());
    client.input(info.id, b"exit 0\r").unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while client.list().unwrap()[0].status == Status::Running {
        assert!(Instant::now() < deadline, "shell did not exit");
        sleep(Duration::from_millis(20));
    }
    client.shutdown(false).unwrap();
    assert!(daemon.wait_exit().success());
    assert!(!daemon.socket.exists());

    // Forced shutdown ends running shells.
    let mut daemon = Daemon::start_in(daemon.into_dir());
    let mut client = daemon.client();
    let info = client.create(spec(cwd.path())).unwrap();
    let rx = frames(Client::attach(&daemon.socket, info.id).unwrap());
    next(&rx).unwrap();
    client.shutdown(true).unwrap();
    assert!(daemon.wait_exit().success());
    assert!(!daemon.socket.exists());
    wait_dead(info.pid, "forced shutdown left the shell running");
    loop {
        match next(&rx) {
            Ok(_) => continue,
            Err(error) => break assert_eq!(error.kind(), ErrorKind::UnexpectedEof),
        }
    }

    // Sessions do not survive a daemon restart: the list is empty and old ids are lost.
    let daemon = Daemon::start_in(daemon.into_dir());
    let mut client = daemon.client();
    assert!(client.list().unwrap().is_empty());
    assert_eq!(
        Client::attach(&daemon.socket, info.id).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

/// Frames that arrive within `window`, after discarding whatever is already queued.
fn count_frames(rx: &mpsc::Receiver<io::Result<Frame>>, window: Duration) -> usize {
    while rx.try_recv().is_ok() {}
    let end = Instant::now() + window;
    let mut count = 0;
    while let Ok(frame) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
        frame.unwrap();
        count += 1;
    }
    count
}

#[test]
fn attach_interval_throttles_frames() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let id = client.create(spec(cwd.path())).unwrap().id;
    client.input(id, b"yes\r").unwrap();
    let slow = AttachOptions {
        min_interval: Duration::from_millis(200),
    };
    let attachment = Client::attach_with(&daemon.socket, id, slow).unwrap();
    let control = attachment.shutdown_handle().unwrap();
    let rx = frames(attachment);
    next(&rx).unwrap();
    let throttled = count_frames(&rx, Duration::from_millis(600));
    assert!(
        (1..=5).contains(&throttled),
        "{throttled} frames in 600 ms at 200 ms"
    );

    // The interval can change without re-attaching; values below 16 ms are clamped.
    control.set_interval(Duration::ZERO).unwrap();
    let fast = count_frames(&rx, Duration::from_millis(400));
    assert!(fast >= 5, "only {fast} frames in 400 ms at 16 ms");
    control.set_interval(Duration::from_millis(200)).unwrap();
    sleep(Duration::from_millis(80));
    let slow_again = count_frames(&rx, Duration::from_millis(600));
    assert!(
        slow_again <= 5,
        "{slow_again} frames in 600 ms after slowing"
    );

    client.close(id).unwrap();
}

#[test]
fn cwd_clipboard_and_bell_reach_frames() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let info = client.create(spec(cwd.path())).unwrap();
    let id = info.id;
    let canonical = |p: &Path| p.canonicalize().unwrap();
    let expected = canonical(cwd.path());

    // Without OSC 7 the directory comes from the shell process, refreshed on `list`.
    let process = retty_daemon::process_cwd(info.pid).expect("process cwd");
    assert_eq!(canonical(&process), expected);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let frame = client.snapshot(id, 0).unwrap();
        if has_shell_prompt(&frame) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for shell prompt; screen:\n{}",
            text(&frame)
        );
        sleep(Duration::from_millis(50));
    }
    let listed = client.list().unwrap().remove(0).cwd.expect("listed cwd");
    assert_eq!(canonical(&listed), expected);
    client.input(id, b"cd /\r").unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while client.list().unwrap()[0].cwd.as_deref() != Some(Path::new("/")) {
        assert!(Instant::now() < deadline, "cd / not reflected in list");
        sleep(Duration::from_millis(50));
    }

    let rx = frames(Client::attach(&daemon.socket, id).unwrap());
    let first = next(&rx).unwrap();
    assert_eq!(first.cwd, None);
    assert_eq!(first.session.cwd.as_deref(), Some(Path::new("/")));
    assert_eq!((first.clipboard.clone(), first.bell), (None, 0));

    client
        .input(id, b"printf '\\033]7;file://host/tmp/a%%20b\\007'\r")
        .unwrap();
    let frame = wait_frame(&rx, "OSC 7", |f| f.cwd.is_some());
    assert_eq!(frame.cwd.as_deref(), Some(Path::new("/tmp/a b")));
    assert_eq!(frame.session.cwd, frame.cwd);
    assert_eq!(
        client.list().unwrap()[0].cwd.as_deref(),
        Some(Path::new("/tmp/a b"))
    );

    client
        .input(id, b"printf '\\033]52;c;aGVsbG8gd29ybGQ=\\007'\r")
        .unwrap();
    let frame = wait_frame(&rx, "OSC 52", |f| f.clipboard.is_some());
    assert_eq!(frame.clipboard, Some((1, "hello world".into())));

    client
        .input(id, b"printf '\\a\\a\\a'; echo BELL_$((1+2))\r")
        .unwrap();
    let frame = wait_frame(&rx, "bells", |f| text(f).contains("BELL_3"));
    assert_eq!(frame.bell, 3);
    assert_eq!(frame.clipboard, Some((1, "hello world".into())));
    client.close(id).unwrap();
}

#[test]
fn history_preserves_order_across_overlapping_last_page_and_clears() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    let mut launch = spec(daemon._dir.path());
    launch.size = Size { rows: 7, cols: 30 };
    launch.args = vec![
        "-c".into(),
        "i=0; while [ $i -lt 33 ]; do echo row-$i; i=$((i+1)); done; printf '中文ok'; sleep 20"
            .into(),
    ];
    let id = client.create(launch).unwrap().id;
    let frame = wait_snapshot(&mut client, id, "中文ok");
    assert_eq!(frame.history_rows, 27);
    let lines = client.history(id, None).unwrap();
    assert_eq!(lines.len(), 34);
    for (i, line) in lines.iter().enumerate().take(33) {
        assert_eq!(line, &format!("row-{i}"));
    }
    assert_eq!(
        client.history(id, Some(((29, 2), (31, 2)))).unwrap(),
        ["w-29", "row-30", "row"]
    );
    assert_eq!(
        client.history(id, Some(((33, 2), (33, 4)))).unwrap(),
        ["文o"]
    );
    assert_eq!(
        client
            .history(id, Some(((100, 0), (200, 0))))
            .unwrap()
            .len(),
        0
    );
    client.clear_history(id).unwrap();
    assert_eq!(client.snapshot(id, 0).unwrap().history_rows, 0);
    assert_eq!(client.history(id, None).unwrap().len(), 7);
    client.close(id).unwrap();
}

#[test]
fn agent_cli_queues_offline_then_resumes_binary_delivery_after_restart() {
    use sha2::{Digest, Sha256};
    let daemon = Daemon::start();
    let mut events = Client::subscribe_files(&daemon.socket).unwrap();
    assert!(events.recv().unwrap().is_empty());
    let files = tempfile::tempdir().unwrap();
    let source = files.path().join("云端 报告.tar");
    let body: Vec<_> = (0..530_017u32).map(|n| (n % 256) as u8).collect();
    std::fs::write(&source, &body).unwrap();
    let output = daemon_command()
        .env("RETTY_SOCKET", &daemon.socket)
        .args(["send", "--json"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let items: Vec<retty_daemon::Transfer> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(events.recv().unwrap(), items);
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item.name, "云端 报告.tar");
    assert_eq!(item.sha256, format!("{:x}", Sha256::digest(&body)));
    std::fs::write(&source, b"changed").unwrap();
    let mut bad = item.clone();
    bad.sha256 = "0".repeat(64);
    assert!(daemon.client().received(&bad).is_err());
    assert!(Client::fetch_file(&daemon.socket, item, item.bytes + 1, |_| Ok(())).is_err());
    let mut got = Vec::new();
    let interrupted = Client::fetch_file(&daemon.socket, item, 0, |chunk| {
        got.extend_from_slice(chunk);
        Err(io::ErrorKind::Interrupted.into())
    });
    assert!(interrupted.is_err() && !got.is_empty() && got.len() < body.len());
    daemon.client().shutdown(false).unwrap();
    let daemon = Daemon::start_in(daemon.into_dir());
    assert_eq!(daemon.client().outbox().unwrap(), items);
    Client::fetch_file(&daemon.socket, item, got.len() as u64, |chunk| {
        got.extend_from_slice(chunk);
        Ok(())
    })
    .unwrap();
    assert_eq!(got.len(), body.len());
    assert!(got == body);
    daemon.client().received(item).unwrap();
    assert!(daemon.client().outbox().unwrap().is_empty());
    assert_eq!(std::fs::read(&source).unwrap(), b"changed");
}

#[test]
fn file_cli_handles_multiple_sources_cancellation_and_invalid_inputs() {
    let daemon = Daemon::start();
    let cli = || {
        let mut command = daemon_command();
        command.arg("--socket").arg(&daemon.socket);
        command
    };
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("-name");
    let b = dir.path().join("b.bin");
    let link = dir.path().join("link");
    std::fs::write(&a, []).unwrap();
    std::fs::write(&b, [0, 1, 255]).unwrap();
    std::os::unix::fs::symlink(&b, &link).unwrap();
    for bad in [
        &link,
        &dir.path().to_path_buf(),
        &dir.path().join("missing"),
    ] {
        let result = cli()
            .args(["send", "--json"])
            .arg(&b)
            .arg(bad)
            .output()
            .unwrap();
        assert!(!result.status.success());
        let queued: Vec<retty_daemon::Transfer> = serde_json::from_slice(&result.stdout).unwrap();
        assert!(queued.is_empty());
        assert!(!result.stderr.is_empty());
    }
    assert!(
        daemon.client().outbox().unwrap().is_empty(),
        "batch preflight"
    );
    assert!(
        cli()
            .current_dir(dir.path())
            .args(["send", "--", "-name", "b.bin"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let output = cli().args(["outbox", "--json"]).output().unwrap();
    let items: Vec<retty_daemon::Transfer> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(items.len(), 2);
    let empty = items.iter().find(|i| i.name == "-name").unwrap();
    assert_eq!(empty.bytes, 0);
    assert!(
        cli()
            .arg("cancel")
            .arg(empty.id.to_string())
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(daemon.client().outbox().unwrap().len(), 1);
    assert!(a.exists() && b.exists());
}

#[test]
fn vim_alternate_screen_resize_paste_and_shell_restore() {
    if !Command::new("vim")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("Vim is unavailable, skipping the optional full-screen integration check");
        return;
    }
    let daemon = Daemon::start();
    let mut client = daemon.client();
    let cwd = daemon._dir.path();
    let mut launch = spec(cwd);
    launch
        .env
        .push(("HOME".into(), cwd.to_string_lossy().into_owned()));
    let id = client.create(launch).unwrap().id;
    let rx = frames(Client::attach(&daemon.socket, id).unwrap());
    wait_frame(&rx, "shell prompt", has_shell_prompt);
    client.input(id, b"echo SHELL_$((6+3))\r").unwrap();
    wait_frame(&rx, "original shell", |f| text(f).contains("SHELL_9"));
    client
        .input(
            id,
            b"vim -Nu NONE -n -i NONE -X --noplugin -c 'set encoding=utf-8 showmode laststatus=2 statusline=%f' result.txt\r",
        )
        .unwrap();
    let vim = wait_frame(&rx, "full-screen Vim", |f| {
        f.alternate_screen && text(f).contains('~')
    });
    let screen = vim.screen().unwrap();
    assert!(screen.alternate_screen());
    assert_eq!(screen.application_cursor(), vim.application_cursor);
    assert_eq!(screen.bracketed_paste(), vim.bracketed_paste);
    assert!(!screen.contents().contains("SHELL_9"));
    let size = Size { rows: 31, cols: 95 };
    client.resize(id, size).unwrap();
    wait_frame(&rx, "Vim resize", |f| {
        f.session.size == size && f.alternate_screen
    });
    client.input(id, b"i").unwrap();
    let insert = wait_frame(&rx, "insert mode", |f| text(f).contains("INSERT"));
    if insert.bracketed_paste {
        client
            .input(id, "\x1b[200~hello\n中文 123\x1b[201~".as_bytes())
            .unwrap();
    } else {
        client.input(id, "hello\r中文 123".as_bytes()).unwrap();
    }
    wait_frame(&rx, "multilingual input", |f| text(f).contains("中文 123"));
    client.input(id, b"\x1b:wq\r").unwrap();
    wait_frame(&rx, "restore main screen", |f| {
        !f.alternate_screen && text(f).contains("SHELL_9")
    });
    assert_eq!(
        std::fs::read_to_string(cwd.join("result.txt")).unwrap(),
        "hello\n中文 123\n"
    );
    client.input(id, b"echo RETURN_$((7+1))\r").unwrap();
    wait_frame(&rx, "input after Vim", |f| text(f).contains("RETURN_8"));
    client.close(id).unwrap();
}

#[test]
fn clipboard_cache_and_agent_inbox_have_separate_lifetimes() {
    use std::process::Stdio;
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("原始.txt");
    std::fs::write(&file, b"rich clipboard\0test").unwrap();
    let run = |args: &[&str]| {
        daemon_command()
            .env("HOME", tmp.path())
            .args(args)
            .stdin(Stdio::from(std::fs::File::open(&file).unwrap()))
            .output()
            .unwrap()
    };
    let bad = run(&["cache", "put", "--name", "../escape"]);
    assert!(!bad.status.success());
    assert!(!tmp.path().join("escape").exists());
    let mut paths = Vec::<PathBuf>::new();
    for _ in 0..2 {
        let out = run(&["cache", "put", "--json", "--name", "clipboard.png"]);
        assert!(out.status.success(), "{:?}", out.stderr);
        let path: PathBuf = serde_json::from_slice(&out.stdout).unwrap();
        assert!(path.starts_with(tmp.path().join(".retty/cache")));
        assert_eq!(std::fs::read(&path).unwrap(), b"rich clipboard\0test");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        paths.push(path);
    }
    assert_ne!(paths[0], paths[1]);
    let empty = run(&["inbox", "--json"]);
    assert!(empty.status.success());
    assert_eq!(String::from_utf8_lossy(&empty.stdout).trim(), "[]");
    let received = run(&["cache", "put", "--json", "--inbox", "--name", "桌面 1.txt"]);
    assert!(received.status.success());
    let target: PathBuf = serde_json::from_slice(&received.stdout).unwrap();
    let rows: Vec<serde_json::Value> =
        serde_json::from_slice(&run(&["inbox", "--json"]).stdout).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["path"], target.to_str().unwrap());
    assert!(target.starts_with(tmp.path().join(".retty/inbox")));
    assert_eq!(std::fs::read(target).unwrap(), b"rich clipboard\0test");
    assert!(!run(&["inbox", "--invalid"]).status.success());
}

#[cfg(target_os = "linux")]
#[test]
fn idle_shells_close_without_confirmation_but_exec_still_requires_it() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let mut ids = Vec::new();
    for _ in 0..8 {
        let id = client.create(spec(cwd.path())).unwrap().id;
        client.input(id, b"echo ready_$((20+22))\r").unwrap();
        ids.push(id);
    }
    for &id in &ids {
        wait_snapshot(&mut client, id, "ready_42");
        assert!(!client.busy(id).unwrap(), "idle shell {id}");
    }
    let id = ids[0];
    client.input(id, b"exec sleep 30\r").unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while !client.busy(id).unwrap() {
        assert!(Instant::now() < deadline, "exec replaced the shell");
        sleep(Duration::from_millis(20));
    }
    for id in ids {
        client.close(id).unwrap();
    }
}

#[test]
fn holder_survives_crash_and_upgrade_without_replaying_commands() {
    let mut daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let original = client.create(spec(cwd.path())).unwrap();
    let id = original.id;
    client
        .input(id, b"export RETTY_TEST=42; echo ready_$RETTY_TEST\r")
        .unwrap();
    wait_snapshot(&mut client, id, "ready_42");
    assert!(!client.busy(id).unwrap());
    daemon.child.kill().unwrap();
    let daemon = Daemon::start_in(daemon.into_dir());
    let mut client = daemon.client();
    assert_eq!(client.list().unwrap()[0].pid, original.pid);
    wait_snapshot(&mut client, id, "ready_42");
    client.retire().unwrap();
    let mut daemon = Daemon::start_in(daemon.into_dir());
    let mut client = daemon.client();
    assert_eq!(client.list().unwrap()[0].pid, original.pid);
    client
        .input(id, b"echo recovered_$RETTY_TEST; sleep 10\r")
        .unwrap();
    wait_snapshot(&mut client, id, "recovered_42");
    let deadline = Instant::now() + TIMEOUT;
    while !client.busy(id).unwrap() {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(20));
    }
    client.shutdown(true).unwrap();
    daemon.wait_exit();
    wait_dead(original.pid, "explicit shutdown did not end holder session");
}

#[test]
fn previous_holder_reclaims_after_last_close_without_touching_current() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_owned();
    let public = cwd.join("run/daemon.sock");
    // A populated sibling beside an empty current holder models a previous
    // build. The public core must route new Creates only to the current one.
    let mut current_holder = PrivateHolder::start(&public, 0);
    let mut old_holder = PrivateHolder::start(&public, 1);
    let mut old_client = old_holder.client();
    let original = old_client.create(spec(&cwd)).unwrap();
    old_client
        .input(original.id, b"export RETTY_TEST=42; echo old_$RETTY_TEST\r")
        .unwrap();
    wait_snapshot(&mut old_client, original.id, "old_42");
    drop(old_client);

    let mut daemon = Daemon::start_in(dir);
    let mut client = daemon.client();
    let recovered = client.list().unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(
        (recovered[0].id, recovered[0].pid),
        (original.id, original.pid)
    );
    let current = client.create(spec(&cwd)).unwrap();
    assert_ne!(current.id, original.id);
    client
        .resize(original.id, Size { rows: 28, cols: 90 })
        .unwrap();
    client
        .input(original.id, b"echo restored_$RETTY_TEST\r")
        .unwrap();
    wait_snapshot(&mut client, original.id, "restored_42");
    assert!(
        client
            .history(original.id, None)
            .unwrap()
            .iter()
            .any(|line| line.contains("old_42"))
    );

    // Rediscovery preserves both generations and their exact shell identities.
    daemon.child.kill().unwrap();
    let mut daemon = Daemon::start_in(daemon.into_dir());
    let mut client = daemon.client();
    for _ in 0..2 {
        client.retire().unwrap();
        let next = Daemon::start_in(daemon.into_dir());
        daemon = next;
        client = daemon.client();
        let listed = client.list().unwrap();
        assert_eq!(listed.len(), 2);
        assert!(
            listed
                .iter()
                .any(|s| s.id == original.id && s.pid == original.pid)
        );
        assert!(
            listed
                .iter()
                .any(|s| s.id == current.id && s.pid == current.pid)
        );
    }

    let current_rx = frames(Client::observe(&daemon.socket, current.id).unwrap());
    next(&current_rx).unwrap();
    let old_rx = frames(Client::observe(&daemon.socket, original.id).unwrap());
    next(&old_rx).unwrap();

    // Creates racing the last old Close must all go to the current holder.
    let creators: Vec<_> = (0..3)
        .map(|_| {
            let socket = daemon.socket.clone();
            let launch = spec(&cwd);
            std::thread::spawn(move || {
                Client::connect(&socket).and_then(|mut client| client.create(launch))
            })
        })
        .collect();
    client.close(original.id).unwrap();
    let created: Vec<_> = creators
        .into_iter()
        .map(|task| task.join().unwrap().unwrap())
        .collect();
    wait_dead(original.pid, "closed previous shell is still running");
    old_holder.wait_exit();
    assert!(!old_holder.socket.exists());
    assert!(daemon.child.try_wait().unwrap().is_none());
    loop {
        match next(&old_rx) {
            Ok(_) => continue,
            Err(error) => break assert_eq!(error.kind(), ErrorKind::UnexpectedEof),
        }
    }

    // The already-connected current observer and its shell survive old EOF.
    client
        .input(current.id, b"echo current_survived\r")
        .unwrap();
    wait_frame(
        &current_rx,
        "current shell after old reclamation",
        |frame| text(frame).contains("current_survived"),
    );
    assert_eq!(
        client.snapshot(original.id, 0).unwrap_err().kind(),
        ErrorKind::NotFound
    );

    let listed = client.list().unwrap();
    let ids: std::collections::HashSet<_> = listed.iter().map(|s| s.id).collect();
    assert_eq!(listed.len(), 4);
    assert_eq!(
        ids.len(),
        4,
        "aggregate list dropped or duplicated a session"
    );
    assert!(!ids.contains(&original.id));
    assert!(ids.contains(&current.id));
    assert!(created.iter().all(|s| ids.contains(&s.id)));
    let current_ids: std::collections::HashSet<_> =
        Client::connect(&public.with_added_extension("h"))
            .unwrap()
            .list()
            .unwrap()
            .iter()
            .map(|s| s.id)
            .collect();
    assert!(created.iter().all(|s| current_ids.contains(&s.id)));

    // Refusing a non-forced close leaves the sole current generation alive.
    assert_eq!(
        client.shutdown(false).unwrap_err().kind(),
        ErrorKind::ResourceBusy
    );
    client
        .input(current.id, b"echo after_refused_shutdown\r")
        .unwrap();
    wait_frame(
        &current_rx,
        "current shell after refused shutdown",
        |frame| text(frame).contains("after_refused_shutdown"),
    );
    client.shutdown(true).unwrap();
    assert!(daemon.wait_exit().success());
    current_holder.wait_exit();
    wait_dead(current.pid, "forced shutdown left current shell running");
}

#[test]
fn crashed_previous_holder_does_not_stop_current_connections() {
    let dir = tempfile::tempdir().unwrap();
    let public = dir.path().join("run/daemon.sock");
    let mut current_holder = PrivateHolder::start(&public, 0);
    let mut old_holder = PrivateHolder::start(&public, 1);
    let original = old_holder.client().create(spec(dir.path())).unwrap();
    let mut daemon = Daemon::start_in(dir);
    let mut client = daemon.client();
    let current = client.create(spec(daemon._dir.path())).unwrap();
    let rx = frames(Client::observe(&daemon.socket, current.id).unwrap());
    next(&rx).unwrap();

    kill(Pid::from_raw(old_holder.child.id() as i32), Signal::SIGKILL).unwrap();
    let status = old_holder.child.wait().unwrap();
    assert!(!status.success());
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let listed = Client::connect(&daemon.socket).and_then(|mut client| client.list());
        if listed.is_ok_and(|list| list.len() == 1 && list[0].id == current.id) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "crashed old holder was not forgotten"
        );
        sleep(Duration::from_millis(20));
    }
    assert!(daemon.child.try_wait().unwrap().is_none());
    client
        .input(current.id, b"echo survived_old_crash\r")
        .unwrap();
    wait_frame(&rx, "current connection after old holder crash", |frame| {
        text(frame).contains("survived_old_crash")
    });
    assert_ne!(original.pid, current.pid);
    client.shutdown(true).unwrap();
    assert!(daemon.wait_exit().success());
    current_holder.wait_exit();
}

#[test]
fn retire_refuses_an_active_transfer_without_breaking_terminal_connections() {
    let mut daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let session = client.create(spec(cwd.path())).unwrap();
    let rx = frames(Client::observe(&daemon.socket, session.id).unwrap());
    next(&rx).unwrap();

    let source = cwd.path().join("active.bin");
    let body: Vec<_> = (0..512 * 1024).map(|n| (n % 251) as u8).collect();
    std::fs::write(&source, &body).unwrap();
    let item = Client::send_file(
        &daemon.socket,
        "active.bin".into(),
        &mut std::fs::File::open(&source).unwrap(),
    )
    .unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let socket = daemon.socket.clone();
    let expected = item.clone();
    let download = std::thread::spawn(move || {
        let mut received = Vec::new();
        Client::fetch_file(&socket, &expected, 0, |chunk| {
            if received.is_empty() {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            }
            received.extend_from_slice(chunk);
            Ok(())
        })?;
        io::Result::Ok(received)
    });
    started_rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(client.retire().unwrap_err().kind(), ErrorKind::ResourceBusy);
    assert!(daemon.child.try_wait().unwrap().is_none());
    client
        .input(session.id, b"echo transfer_survived\r")
        .unwrap();
    wait_frame(&rx, "terminal during active transfer", |frame| {
        text(frame).contains("transfer_survived")
    });
    release_tx.send(()).unwrap();
    assert_eq!(download.join().unwrap().unwrap(), body);
    assert_eq!(client.list().unwrap()[0].id, session.id);
    client.shutdown(true).unwrap();
    assert!(daemon.wait_exit().success());
}

#[test]
fn slow_observer_catches_up_without_resizing_or_losing_history() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let info = client.create(spec(cwd.path())).unwrap();
    let mut viewer = Client::observe(&daemon.socket, info.id).unwrap();
    let mut live = Client::observe(&daemon.socket, info.id).unwrap();
    let mut commands = daemon.client().pipeline(None).unwrap();
    for n in 0..18 {
        commands
            .input(info.id, format!("echo result{n}_$((4*9))\r").as_bytes())
            .unwrap();
        sleep(Duration::from_millis(22));
    }
    commands.finish().unwrap();
    wait_snapshot(&mut client, info.id, "result17_36");
    for view in [&mut viewer, &mut live] {
        assert!((0..3).any(|_| {
            let frame = view.recv().unwrap();
            assert_eq!(frame.session.size, info.size);
            frame.screen().unwrap().contents().contains("result17_36")
        }));
    }
    let output = client.history(info.id, None).unwrap().join("\n");
    for n in 0..18 {
        assert!(output.contains(&format!("result{n}_36")));
    }
    client.shutdown(true).unwrap();
}

#[test]
fn osc8_destinations_survive_the_holder_and_snapshot_transport() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let id = client.create(spec(cwd.path())).unwrap().id;
    let prefix = "https://example.org/authorize?state=";
    let url = format!("{prefix}{}", "a".repeat(438 - prefix.len()));
    assert_eq!(url.len(), 438);
    let labels = ["One", "Two", "Three", "文字按钮"];
    let mut login = "\x1b[?1049h\x1b[H\x1b[2J".to_owned();
    for label in labels {
        login.push_str(&format!("\x1b]8;id=1;{url}\x07{label}\x1b]8;;\x07\r\n"));
    }
    std::fs::write(cwd.path().join("display"), login).unwrap();
    client.input(id, b"cat display\r").unwrap();
    let frame = wait_snapshot(&mut client, id, "文字按钮");
    assert_eq!(frame.links.len(), 4);
    assert!(!frame.vt.contains(&url));
    assert!(!format!("{:?}", frame.links).contains(&url));
    let mut screen = frame.screen().unwrap();
    let mut links = retty_daemon::hyperlinks::Links::default();
    links.restore_on(&mut screen, &frame.links);
    for row in 0..4 {
        assert_eq!(links.at(&screen, row, 0), Some(url.as_str()));
    }
    assert_eq!(links.at(&screen, 0, 3), None);
    client.close(id).unwrap();
}

#[test]
fn ordinary_grid_reflows_without_losing_text_or_the_cursor() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let mut spec = spec(cwd.path());
    spec.size = Size { rows: 6, cols: 32 };
    spec.args = vec![
        "-c".into(),
        "stty raw -echo; printf '0123456789ABCDEFGHIJ'; read line; printf '!'; sleep 15".into(),
    ];
    let id = client.create(spec).unwrap().id;
    wait_snapshot(&mut client, id, "ABCDEFGHIJ");
    for _ in 0..3 {
        client.resize(id, Size { rows: 6, cols: 10 }).unwrap();
        assert_eq!(
            client.history_text(id, None, true).unwrap()[0],
            "0123456789ABCDEFGHIJ"
        );
        assert_eq!(
            &client.history(id, None).unwrap()[..2],
            ["0123456789", "ABCDEFGHIJ"]
        );
        client.resize(id, Size { rows: 6, cols: 32 }).unwrap();
        assert_eq!(client.history(id, None).unwrap()[0], "0123456789ABCDEFGHIJ");
    }
    client.input(id, b"\n").unwrap();
    wait_snapshot(&mut client, id, "ABCDEFGHIJ!");
    client.close(id).unwrap();
}

#[test]
fn terminal_queries_are_answered_once_with_two_observers() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let mut spec = spec(cwd.path());
    spec.args = vec![
        "-c".into(),
        r#"stty raw -echo; printf ready; read line
printf '\033[3;7H\033[6n\033[5n\033[?6n'
reply=$(dd bs=1 count=17 2>/dev/null)
if [ "$reply" = "$(printf '\033[3;7R\033[0n\033[?3;7R')" ]; then printf accepted; fi
test "$(dd bs=1 count=1 2>/dev/null)" = x && printf unique
sleep 15"#
            .into(),
    ];
    let id = client.create(spec).unwrap().id;
    wait_snapshot(&mut client, id, "ready");
    let _first = Client::observe(&daemon.socket, id).unwrap();
    let _second = Client::observe(&daemon.socket, id).unwrap();
    client.input(id, b"\n").unwrap();
    wait_snapshot(&mut client, id, "accepted");
    client.input(id, b"x").unwrap();
    wait_snapshot(&mut client, id, "unique");
    client.close(id).unwrap();
}

#[test]
fn graphic_pixels_survive_frames_and_reconnect_then_clear() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let mut cmd = spec(cwd.path());
    cmd.args = vec![
        "-c".into(),
        r#"stty raw -echo
printf '\033[3;7H\033_Ga=T,f=24,s=1,v=1,i=8,C=1,q=2;/wAA\033\134\033[Hdrawn'
read line
printf '\033[Hnext'
read line
printf '\033[2J\033[Hcleared'
sleep 15"#
            .into(),
    ];
    let id = client.create(cmd).unwrap().id;
    let snapshot = wait_snapshot(&mut client, id, "drawn");
    assert_eq!(snapshot.pictures.len(), 1);
    let picture = &snapshot.pictures[0];
    assert_eq!((picture.row, picture.col), (2, 6));
    assert_eq!(picture.bitmap.as_ref().unwrap().rgba, [255, 0, 0, 255]);
    let rx = frames(Client::attach(&daemon.socket, id).unwrap());
    let first = wait_frame(&rx, "first image", |f| !f.pictures.is_empty());
    client.input(id, b"\n").unwrap();
    let second = wait_frame(&rx, "changed text", |f| text(f).contains("next"));
    assert!(std::sync::Arc::ptr_eq(
        first.pictures[0].bitmap.as_ref().unwrap(),
        second.pictures[0].bitmap.as_ref().unwrap(),
    ));
    let mut other = Client::observe(&daemon.socket, id).unwrap();
    let restored = other.recv().unwrap();
    assert_eq!(
        restored.pictures[0].bitmap.as_ref().unwrap().rgba,
        [255, 0, 0, 255]
    );
    client.input(id, b"\n").unwrap();
    assert!(
        wait_snapshot(&mut client, id, "cleared")
            .pictures
            .is_empty()
    );
    client.close(id).unwrap();
}

fn mode_spec(cwd: &Path, size: Size, script: &str) -> CreateSpec {
    CreateSpec {
        cwd: Some(cwd.to_owned()),
        size,
        shell: Some("/bin/sh".into()),
        args: vec!["-c".into(), script.into()],
        env: Vec::new(),
        ..CreateSpec::default()
    }
}

#[test]
fn negotiated_modes_and_replies_survive_snapshot_restore() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    let script = r#"
stty raw -echo
check() {
    expected=$(printf '%b' "$1")
    actual=$(dd bs=1 count="${#expected}" 2>/dev/null)
    if [ "$actual" != "$expected" ]; then
        printf 'REPLY_MISMATCH: '
        printf %s "$actual" | od -An -tx1
        exit 1
    fi
}
printf '\033[>7u\033[>4;2m\033[?2004h\033[?1004h\033[?1007lMODES_ON'
read line
printf '\033[?2004$p\033[?1004$p\033[?1007$p\033[?u\033[?4m'
check '\033[?2004;1$y\033[?1004;1$y\033[?1007;2$y\033[?1u\033[>4;2m'
printf 'REPLIES_ON'
read line
printf '\033[?2004l\033[?1004l\033[?1007h\033[<u\033[>4;0m'
printf '\033[?2004$p\033[?1004$p\033[?1007$p\033[?2027h\033[?2027$p\033[?u\033[?4m'
check '\033[?2004;2$y\033[?1004;2$y\033[?1007;1$y\033[?2027;1$y\033[?0u\033[>4;0m'
printf 'MODES_OFF'
sleep 20
"#;
    let id = client
        .create(mode_spec(
            daemon._dir.path(),
            Size { rows: 8, cols: 100 },
            script,
        ))
        .unwrap()
        .id;

    let enabled = wait_snapshot(&mut client, id, "MODES_ON");
    assert!(enabled.bracketed_paste);
    let screen = enabled.screen().unwrap();
    assert_eq!(screen.keyboard_flags(), 1, "unsupported flags are masked");
    assert_eq!(screen.modify_other_keys(), 2);
    assert!(screen.bracketed_paste());
    assert!(screen.report_focus());
    assert!(!screen.alternate_scroll());

    client.input(id, b"\n").unwrap();
    wait_snapshot(&mut client, id, "REPLIES_ON");
    client.input(id, b"\n").unwrap();
    let restored = wait_snapshot(&mut client, id, "MODES_OFF");
    assert!(!restored.bracketed_paste);
    let screen = restored.screen().unwrap();
    assert_eq!(screen.keyboard_flags(), 0);
    assert_eq!(screen.modify_other_keys(), 0);
    assert!(!screen.bracketed_paste());
    assert!(!screen.report_focus());
    assert!(screen.alternate_scroll());
    client.close(id).unwrap();
}

#[test]
fn color_queries_follow_foreground_and_background_palette_updates() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    let script = r#"
stty raw -echo
check() {
    expected=$(printf '%b' "$1")
    actual=$(dd bs=1 count="${#expected}" 2>/dev/null)
    if [ "$actual" != "$expected" ]; then
        printf 'REPLY_MISMATCH: '
        printf %s "$actual" | od -An -tx1
        exit 1
    fi
}
printf '\033]10;?\033\\\033]11;?\007'
check '\033]10;rgb:0101/0202/0303\033\\\033]11;rgb:0404/0505/0606\033\\'
printf 'COLORS_BEFORE'
read line
printf '\033]10;?\007\033]11;?\033\\'
check '\033]10;rgb:fefe/dcdc/baba\033\\\033]11;rgb:1212/3434/5656\033\\'
printf 'COLORS_AFTER'
sleep 20
"#;
    let mut colors = retty_daemon::queries::DARK;
    colors[0] = 0x010203;
    colors[1] = 0x040506;
    let id = client
        .create_with_colors(
            mode_spec(daemon._dir.path(), Size { rows: 8, cols: 100 }, script),
            Some(colors),
        )
        .unwrap()
        .id;
    wait_snapshot(&mut client, id, "COLORS_BEFORE");

    colors[0] = 0xfedcba;
    colors[1] = 0x123456;
    client.set_palette(id, colors).unwrap();
    client.input(id, b"\n").unwrap();
    wait_snapshot(&mut client, id, "COLORS_AFTER");
    client.close(id).unwrap();
}

#[test]
fn ordinary_scrollback_reflow_joins_soft_wraps_but_not_hard_lines() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    let soft = "abcdefghijklmnopqrstuvwxyz";
    let script = r#"stty raw -echo; printf 'hard-a\r\nabcdefghijklmnopqrstuvwxyz\r\nhard-b\r\nhard-c\r\ntail'; sleep 20"#;
    let id = client
        .create(mode_spec(
            daemon._dir.path(),
            Size { rows: 3, cols: 12 },
            script,
        ))
        .unwrap()
        .id;
    let initial = wait_snapshot(&mut client, id, "tail");
    assert!(
        initial.history_rows > 0,
        "the soft-wrapped line must scroll"
    );

    let physical = |width: usize| {
        let mut rows = vec!["hard-a".to_owned()];
        rows.extend(
            soft.as_bytes()
                .chunks(width)
                .map(|chunk| std::str::from_utf8(chunk).unwrap().to_owned()),
        );
        rows.extend(["hard-b", "hard-c", "tail"].map(str::to_owned));
        rows
    };
    for cols in [12, 10, 30, 10, 30] {
        client.resize(id, Size { rows: 3, cols }).unwrap();
        assert_eq!(
            client.history_text(id, None, true).unwrap(),
            ["hard-a", soft, "hard-b", "hard-c", "tail"],
            "logical history at {cols} columns"
        );
        let rows = physical(usize::from(cols));
        assert_eq!(
            client.history(id, None).unwrap(),
            rows,
            "physical history at {cols} columns"
        );
        let frame = client.snapshot(id, 0).unwrap();
        assert_eq!(frame.history_rows, rows.len() - 3);
        assert!(!frame.alternate_screen);
    }
    client.close(id).unwrap();
}

#[test]
fn color_scheme_queries_and_changes_reach_only_the_real_pty() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let mut spec = spec(cwd.path());
    spec.args = vec![
        "-c".into(),
        r#"stty raw -echo
printf '\033[?2031h\033[?2031$p\033[?996n'
reply=$(dd bs=1 count=20 2>/dev/null)
if [ "$reply" = "$(printf '\033[?2031;1$y\033[?997;1n')" ]; then printf ready; fi
reply=$(dd bs=1 count=9 2>/dev/null)
if [ "$reply" = "$(printf '\033[?997;2n')" ]; then printf light; fi
reply=$(dd bs=1 count=9 2>/dev/null)
if [ "$reply" = "$(printf '\033[?997;1n')" ]; then printf dark; fi
printf '\033[?996n'
reply=$(dd bs=1 count=9 2>/dev/null)
if [ "$reply" = "$(printf '\033[?997;1n')" ]; then printf done; fi
test "$(dd bs=1 count=1 2>/dev/null)" = x && printf unique
sleep 15"#
            .into(),
    ];
    let id = client.create(spec).unwrap().id;
    wait_snapshot(&mut client, id, "ready");
    let _first = Client::observe(&daemon.socket, id).unwrap();
    let _second = Client::observe(&daemon.socket, id).unwrap();

    let mut light = retty_daemon::queries::DARK;
    light[1] = 0xfcfcff;
    let mut palette = daemon.client().pipeline(None).unwrap();
    palette.set_palette(id, light).unwrap();
    wait_snapshot(&mut client, id, "light");

    // Reapplying a palette or changing colors within one brightness must not
    // enqueue a notification ahead of the real dark transition.
    palette.set_palette(id, light).unwrap();
    light[1] = 0xf0f0f0;
    palette.set_palette(id, light).unwrap();
    let mut dark = retty_daemon::queries::DARK;
    dark[1] = 0x101010;
    palette.set_palette(id, dark).unwrap();
    palette.finish().unwrap();
    wait_snapshot(&mut client, id, "dark");
    wait_snapshot(&mut client, id, "done");
    client.input(id, b"x").unwrap();
    wait_snapshot(&mut client, id, "unique");
    client.close(id).unwrap();
}

#[test]
fn scrollback_snapshot_waits_for_synchronized_update_completion() {
    let daemon = Daemon::start();
    let cwd = tempfile::tempdir().unwrap();
    let mut client = daemon.client();
    let mut spec = spec(cwd.path());
    spec.size = Size { rows: 6, cols: 30 };
    spec.args = vec![
        "-c".into(),
        r#"stty -echo
i=1; while [ "$i" -le 10 ]; do printf 'HIST_%02d\n' "$i"; i=$((i+1)); done
printf 'LIVE_OK\nBOTTOM_ROW'
IFS= read -r _
printf '\033[?2026h\033[1A\033[2K\rHALF_DRAWN'
IFS= read -r _
printf '\033[2K\rFINAL_SYNC\033[?2026l'
sleep 15"#
            .into(),
    ];
    let id = client.create(spec).unwrap().id;
    wait_snapshot(&mut client, id, "BOTTOM_ROW");

    // The public daemon opens its holder connection lazily on the first PTY
    // request. Warm up that entire path before the 250 ms DEC 2026 window.
    let mut snap_client = daemon.client();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::sync_channel(0);
    let (frame_tx, frame_rx) = mpsc::channel();
    let snap = std::thread::spawn(move || {
        assert!(text(&snap_client.snapshot(id, 1).unwrap()).contains("LIVE_OK"));
        ready_tx.send(()).unwrap();
        go_rx.recv().unwrap();
        frame_tx.send(snap_client.snapshot(id, 1).unwrap()).unwrap();
    });
    ready_rx.recv_timeout(TIMEOUT).unwrap();

    // History reads the parser's text, whereas a live snapshot must still
    // show the frozen screen. A shell-side file marker cannot prove either.
    let start = Instant::now();
    client.input(id, b"g\n").unwrap();
    while !client
        .history(id, None)
        .unwrap()
        .iter()
        .any(|line| line.contains("HALF_DRAWN"))
    {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "PTY never parsed the partial redraw"
        );
        std::thread::yield_now();
    }
    let frozen = text(&client.snapshot(id, 0).unwrap());
    assert!(
        frozen.contains("LIVE_OK") && !frozen.contains("HALF_DRAWN"),
        "expected frozen live frame at {:?}, got:\n{frozen}",
        start.elapsed()
    );

    go_tx.send(()).unwrap();
    assert!(
        matches!(
            frame_rx.recv_timeout(Duration::from_millis(10)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ),
        "scrollback snapshot returned before the redraw completed at {:?}",
        start.elapsed()
    );
    client.input(id, b"c\n").unwrap();
    let frame = frame_rx.recv_timeout(TIMEOUT).unwrap();
    snap.join().unwrap();
    assert_eq!(frame.offset, 1);
    let visible = text(&frame);
    assert!(
        visible.contains("FINAL_SYNC"),
        "expected completed sync redraw in scrollback snapshot, got:\n{visible}"
    );
    assert!(
        !visible.contains("HALF_DRAWN"),
        "scrollback snapshot exposed torn mid-sync frame:\n{visible}"
    );
    client.close(id).unwrap();
}

fn daemon_cmd(daemon: &Daemon) -> Command {
    let mut cmd = daemon_command();
    cmd.env("RETTY_SOCKET", &daemon.socket);
    cmd
}

#[test]
fn pty_exposes_retty_env_contract_skill_file_and_context_cli() {
    let daemon = Daemon::start();
    let mut client = daemon.client();
    let spec = CreateSpec {
        shell: Some(PathBuf::from("/bin/sh")),
        ..CreateSpec::default()
    };
    let info = client.create(spec).unwrap();
    let id = info.id;

    let cmd = "printf 'ENV=%s|%s|%s\\n' \"$TERM_PROGRAM\" \"$RETTY_SESSION_ID\" \"$RETTY_CAPABILITIES\"\r";
    client.input(id, cmd.as_bytes()).unwrap();
    let expected_env = format!("ENV=Retty|{id}|{}", retty_daemon::skill::CAPABILITIES);
    wait_snapshot(&mut client, id, &expected_env);

    // RETTY_SKILL points to an authoritative SKILL.md inside the daemon directory.
    let skill_path = daemon.socket.parent().unwrap().join("SKILL.md");
    assert!(
        skill_path.is_file(),
        "expected synced {}",
        skill_path.display()
    );
    assert_eq!(
        std::fs::read_to_string(&skill_path).unwrap(),
        retty_daemon::skill::SKILL_MD
    );

    // `retty skill` outputs exact SKILL_MD and `retty context --json` reports live capabilities.
    let skill_out = daemon_cmd(&daemon).arg("skill").output().unwrap();
    assert!(skill_out.status.success());
    assert_eq!(
        String::from_utf8(skill_out.stdout).unwrap(),
        retty_daemon::skill::SKILL_MD
    );

    let ctx_out = daemon_cmd(&daemon)
        .env("TERM_PROGRAM", "Retty")
        .env("RETTY_SOCKET", &daemon.socket)
        .env("RETTY_SESSION_ID", id.to_string())
        .env("RETTY_SKILL", &skill_path)
        .args(["context", "--json"])
        .output()
        .unwrap();
    assert!(
        ctx_out.status.success(),
        "{:?}",
        String::from_utf8_lossy(&ctx_out.stderr)
    );
    let ctx: serde_json::Value = serde_json::from_slice(&ctx_out.stdout).unwrap();
    assert_eq!(ctx["in_retty"], true);
    assert_eq!(ctx["daemon_connected"], true);
    assert_eq!(ctx["daemon_protocol"], retty_daemon::PROTOCOL_VERSION);
    assert_eq!(ctx["session_id"], id.to_string());
    assert!(ctx.get("inbox_count").is_some());
    assert!(ctx.get("views_count").is_none());
    assert!(ctx.get("agent_integration").is_none());
    assert!(ctx.get("prefs_bytes").is_none());

    // `retty sessions --json` returns structured session info including this PTY.
    let sessions_out = daemon_cmd(&daemon)
        .args(["sessions", "--json"])
        .output()
        .unwrap();
    assert!(sessions_out.status.success());
    let sessions: serde_json::Value = serde_json::from_slice(&sessions_out.stdout).unwrap();
    assert!(
        sessions
            .as_array()
            .is_some_and(|list| list.iter().any(|s| s["id"] == id.to_string())),
        "expected {id} in sessions --json: {sessions}"
    );

    client.close(id).unwrap();
}

#[test]
fn protocol_18_binary_input_and_incremental_observe_through_holder() {
    let d = Daemon::start();
    let mut client = d.client();
    let hello = client.hello().unwrap();
    assert_eq!(hello.protocol, PROTOCOL_VERSION);

    let id = client.create(spec(d._dir.path())).unwrap().id;
    let mut obs = Client::observe_delta(&d.socket, id).unwrap();
    let first = obs.recv().unwrap();
    assert!(!first.incremental);
    let rx = frames(obs);

    let mut pipe = Client::connect(&d.socket)
        .unwrap()
        .pipeline_with_options(true, None, |_| {})
        .unwrap();
    pipe.input(id, b"printf '\\033]52;c;aGVsbG8gd29ybGQ=\\007'\r")
        .unwrap();
    let clip_frame = wait_frame(&rx, "OSC 52 clipboard", |f| f.clipboard.is_some());
    assert_eq!(clip_frame.clipboard, Some((1, "hello world".into())));

    // Subsequent single-row update arrives as an incremental diff with repeated clipboard elided.
    pipe.input(id, b"printf 'DELTA_P18_%s\\n' OK\r").unwrap();
    let mut saw_incremental_elided = false;
    let deadline = Instant::now() + TIMEOUT;
    let mut mirror = retty_vt::Parser::new(
        first.session.size.rows.try_into().unwrap(),
        first.session.size.cols.try_into().unwrap(),
        0,
    );
    mirror.process(first.vt.as_bytes());
    while Instant::now() < deadline {
        if let Ok(Ok(f)) = rx.recv_timeout(Duration::from_millis(200)) {
            if f.incremental {
                mirror.process(f.vt.as_bytes());
                if f.clipboard.is_none() && mirror.screen().contents().contains("DELTA_P18_OK") {
                    saw_incremental_elided = true;
                    break;
                }
            } else {
                mirror.reset_for_frame(
                    f.session.size.rows.try_into().unwrap(),
                    f.session.size.cols.try_into().unwrap(),
                );
                if f.alternate_screen {
                    mirror.process(b"\x1b[?1049h");
                }
                mirror.process(f.vt.as_bytes());
            }
        }
    }
    assert!(
        saw_incremental_elided,
        "expected incremental frame with elided OSC 52 clipboard; screen:\n{}",
        mirror.screen().contents()
    );
    pipe.close(id).unwrap();
    pipe.finish().unwrap();
}

#[test]
fn protocol_18_public_daemon_downgrades_observe_delta_and_binary_input_for_protocol_17_holder() {
    use std::io::{Read, Write};
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("run");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&run_dir)
        .unwrap();
    let public = run_dir.join("daemon.sock");
    let legacy_socket = public.with_added_extension("i");
    let legacy_id = SessionId::new_v4();
    let cwd = dir.path().to_path_buf();
    let session_json = serde_json::json!({
        "id": legacy_id,
        "pid": std::process::id(),
        "shell": "/bin/sh",
        "args": [],
        "initial_cwd": cwd,
        "size": { "rows": 24, "cols": 80 },
        "status": "running",
        "revision": 1
    });

    let listener = UnixListener::bind(&legacy_socket).unwrap();
    listener.set_nonblocking(true).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let saw_delta_field = Arc::new(AtomicBool::new(false));
    let saw_binary_input = Arc::new(AtomicBool::new(false));
    let saw_credit = Arc::new(AtomicBool::new(false));
    let received_input = Arc::new(Mutex::new(Vec::<u8>::new()));

    let server_stop = Arc::clone(&stop);
    let server_delta = Arc::clone(&saw_delta_field);
    let server_binary = Arc::clone(&saw_binary_input);
    let server_credit = Arc::clone(&saw_credit);
    let server_input = Arc::clone(&received_input);
    let server_socket = legacy_socket.clone();
    let server_thread = std::thread::spawn(move || {
        let mut handlers = Vec::new();
        while !server_stop.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                sleep(Duration::from_millis(10));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            let stop = Arc::clone(&server_stop);
            let saw_delta = Arc::clone(&server_delta);
            let saw_binary = Arc::clone(&server_binary);
            let saw_credit = Arc::clone(&server_credit);
            let received_input = Arc::clone(&server_input);
            let session_json = session_json.clone();
            let server_socket = server_socket.clone();
            handlers.push(std::thread::spawn(move || {
                let write_json = |s: &mut std::os::unix::net::UnixStream,
                                  val: &serde_json::Value| {
                    let body = serde_json::to_vec(val).unwrap();
                    let mut frame = Vec::with_capacity(5 + body.len());
                    frame.push(1);
                    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
                    frame.extend_from_slice(&body);
                    s.write_all(&frame)
                };
                while !stop.load(Ordering::Acquire) {
                    let mut header = [0u8; 5];
                    match stream.read_exact(&mut header) {
                        Ok(()) => {}
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                    let len =
                        u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
                    let mut body = vec![0u8; len.min(1024 * 1024)];
                    if stream.read_exact(&mut body).is_err() {
                        break;
                    }
                    if header[0] != 1 {
                        saw_binary.store(true, Ordering::Release);
                        let _ = write_json(
                            &mut stream,
                            &serde_json::json!({
                                "error": {
                                    "code": "invalid_data",
                                    "message": "unsupported IPC version"
                                }
                            }),
                        );
                        continue;
                    }
                    let req: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    match req.get("op").and_then(|v| v.as_str()) {
                        Some("hello") => {
                            let _ = write_json(
                                &mut stream,
                                &serde_json::json!({
                                    "hello": {
                                        "protocol": 17,
                                        "build": "1.7.2+protocol.17+legacy",
                                        "pid": std::process::id(),
                                        "sessions": 1
                                    }
                                }),
                            );
                        }
                        Some("list") => {
                            let _ = write_json(
                                &mut stream,
                                &serde_json::json!({ "sessions": [session_json] }),
                            );
                        }
                        Some("observe") => {
                            if req.get("delta").is_some() {
                                saw_delta.store(true, Ordering::Release);
                                let _ = write_json(
                                    &mut stream,
                                    &serde_json::json!({
                                        "error": {
                                            "code": "invalid_data",
                                            "message": "unknown field `delta`, expected `id`"
                                        }
                                    }),
                                );
                                continue;
                            }
                            let _ = write_json(
                                &mut stream,
                                &serde_json::json!({
                                    "frame": {
                                        "session": session_json,
                                        "offset": 0,
                                        "history_rows": 0,
                                        "alternate_screen": false,
                                        "title": "",
                                        "application_cursor": false,
                                        "bracketed_paste": false,
                                        "vt": "legacy_ok"
                                    }
                                }),
                            );
                        }
                        Some("credit") => {
                            saw_credit.store(true, Ordering::Release);
                        }
                        Some("input") => {
                            if let Some(arr) = req.get("bytes").and_then(|v| v.as_array()) {
                                let mut buf = received_input.lock().unwrap();
                                for b in arr {
                                    buf.push(b.as_u64().unwrap() as u8);
                                }
                            }
                            let _ = write_json(&mut stream, &serde_json::json!("ack"));
                        }
                        Some("shutdown") => {
                            let _ = write_json(&mut stream, &serde_json::json!("ack"));
                            stop.store(true, Ordering::Release);
                            let _ = std::fs::remove_file(&server_socket);
                            break;
                        }
                        _ => {
                            let _ = write_json(&mut stream, &serde_json::json!("ack"));
                        }
                    }
                }
            }));
        }
        for h in handlers {
            let _ = h.join();
        }
    });

    let mut daemon = Daemon::start_in(dir);
    let mut client = daemon.client();
    assert_eq!(client.hello().unwrap().protocol, PROTOCOL_VERSION);
    assert!(client.list().unwrap().iter().any(|s| s.id == legacy_id));

    let mut att = Client::observe_delta(&public, legacy_id).unwrap();
    let frame = att.recv().unwrap();
    assert_eq!(frame.session.id, legacy_id);
    assert!(!frame.incremental);
    assert_eq!(frame.vt, "legacy_ok");

    let deadline = Instant::now() + TIMEOUT;
    while !saw_credit.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline, "credit never reached p17 holder");
        sleep(Duration::from_millis(10));
    }

    let mut pipe = daemon
        .client()
        .pipeline_with_options(true, None, |_| {})
        .unwrap();
    pipe.input(legacy_id, b"hello_p17\r").unwrap();
    pipe.finish().unwrap();
    assert_eq!(*received_input.lock().unwrap(), b"hello_p17\r");
    assert!(!saw_delta_field.load(Ordering::Acquire));
    assert!(!saw_binary_input.load(Ordering::Acquire));

    let modern = client.create(spec(daemon._dir.path())).unwrap();
    assert_ne!(modern.id, legacy_id);
    let mut modern_obs = Client::observe_delta(&public, modern.id).unwrap();
    let modern_first = modern_obs.recv().unwrap();
    assert!(!modern_first.incremental);
    let modern_rx = frames(modern_obs);
    let mut modern_pipe = daemon
        .client()
        .pipeline_with_options(true, None, |_| {})
        .unwrap();
    modern_pipe
        .input(modern.id, b"echo MODERN_P18_OK\r")
        .unwrap();
    let mut modern_mirror = retty_vt::Parser::new(
        modern_first.session.size.rows.try_into().unwrap(),
        modern_first.session.size.cols.try_into().unwrap(),
        0,
    );
    modern_mirror.process(modern_first.vt.as_bytes());
    let mut saw_modern_inc = false;
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(Ok(f)) = modern_rx.recv_timeout(Duration::from_millis(200)) {
            if f.incremental {
                modern_mirror.process(f.vt.as_bytes());
                if modern_mirror.screen().contents().contains("MODERN_P18_OK") {
                    saw_modern_inc = true;
                    break;
                }
            } else {
                modern_mirror.reset_for_frame(
                    f.session.size.rows.try_into().unwrap(),
                    f.session.size.cols.try_into().unwrap(),
                );
                if f.alternate_screen {
                    modern_mirror.process(b"\x1b[?1049h");
                }
                modern_mirror.process(f.vt.as_bytes());
            }
        }
    }
    assert!(
        saw_modern_inc,
        "expected incremental frame on modern p18 holder; screen:\n{}",
        modern_mirror.screen().contents()
    );
    modern_pipe.finish().unwrap();
    drop(modern_rx);
    drop(att);

    client.shutdown(true).unwrap();
    daemon.wait_exit();
    stop.store(true, Ordering::Release);
    server_thread.join().unwrap();
}

#[test]
fn dial_tcp_streams_and_reports_refused_immediately() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    let daemon = Daemon::start();
    let echo = TcpListener::bind("127.0.0.1:0").unwrap();
    let echo_port = echo.local_addr().unwrap().port();
    let srv = std::thread::spawn(move || {
        let (mut stream, _) = echo.accept().unwrap();
        let mut buf = [0u8; 32];
        let n = stream.read(&mut buf).unwrap();
        stream.write_all(&buf[..n]).unwrap();
    });

    let mut tunnel = Client::dial_tcp(&daemon.socket, "127.0.0.1", echo_port).unwrap();
    tunnel.write_all(b"wave2-dial-tcp").unwrap();
    tunnel.flush().unwrap();
    let mut got = [0u8; 32];
    let n = tunnel.read(&mut got).unwrap();
    assert_eq!(&got[..n], b"wave2-dial-tcp");
    drop(tunnel);
    srv.join().unwrap();

    // Closed loopback port fails immediately without hanging.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = closed.local_addr().unwrap().port();
    drop(closed);
    let err = Client::dial_tcp(&daemon.socket, "127.0.0.1", closed_port).unwrap_err();
    assert_ne!(err.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn cache_put_streams_verifies_sha256_and_supports_cancellation() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let daemon = Daemon::start();
    let payload: Vec<u8> = (0..180_000u32).map(|i| (i % 251) as u8).collect();
    let cancel = AtomicBool::new(false);

    let cached = Client::put_cache(
        &daemon.socket,
        "artifact.bin",
        payload.len() as u64,
        false,
        &mut io::Cursor::new(&payload),
        &cancel,
    )
    .unwrap();
    assert!(cached.to_string_lossy().contains("/.retty/cache/"));
    assert_eq!(std::fs::read(&cached).unwrap(), payload);
    let _ = std::fs::remove_dir_all(cached.parent().unwrap());

    let delivered = Client::put_cache(
        &daemon.socket,
        "inbox-item.txt",
        payload.len() as u64,
        true,
        &mut io::Cursor::new(&payload),
        &cancel,
    )
    .unwrap();
    assert!(delivered.to_string_lossy().contains("/.retty/inbox/"));
    assert_eq!(std::fs::read(&delivered).unwrap(), payload);
    let _ = std::fs::remove_dir_all(delivered.parent().unwrap());

    cancel.store(true, Ordering::Release);
    let err = Client::put_cache(
        &daemon.socket,
        "cancelled.bin",
        payload.len() as u64,
        false,
        &mut io::Cursor::new(&payload),
        &cancel,
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
}

#[test]
fn protocol_20_mux_streams_binary_grid_for_multiple_sessions_and_isolates_close() {
    use retty_daemon::MuxEvent;
    use std::num::NonZeroU16;

    let d = Daemon::start();
    let mut client = d.client();
    let s1 = client.create(spec(d._dir.path())).unwrap().id;
    let s2 = client.create(spec(d._dir.path())).unwrap().id;

    let (mut wx, mut rx) = Client::open_mux(&d.socket).unwrap();
    wx.subscribe(s1, None).unwrap();
    wx.subscribe(s2, None).unwrap();

    let mut m1 = retty_vt::Parser::new(
        NonZeroU16::new(24).unwrap(),
        NonZeroU16::new(80).unwrap(),
        0,
    );
    let mut m2 = retty_vt::Parser::new(
        NonZeroU16::new(24).unwrap(),
        NonZeroU16::new(80).unwrap(),
        0,
    );
    let mut got1 = false;
    let mut got2 = false;
    let deadline = Instant::now() + TIMEOUT;
    wx.input(s1, b"printf '\\033[32mMUX_ONE_\\344\\270\\255\\033[m\\n'\r")
        .unwrap();
    wx.input(s2, b"printf '\\033[34mMUX_TWO_OK\\033[m\\n'\r")
        .unwrap();

    while !(got1 && got2) && Instant::now() < deadline {
        match rx.recv().unwrap() {
            MuxEvent::Frame(f) => {
                assert!(
                    f.vt.is_empty() && !f.grid_patch.is_empty(),
                    "mux must emit binary grid_patch without VT text"
                );
                let fid = f.session.id;
                let _ = wx.credit(fid);
                if fid == s1 {
                    m1.screen_mut().apply_viewport_patch(&f.grid_patch).unwrap();
                    if m1.screen().contents().contains("MUX_ONE_中") {
                        got1 = true;
                    }
                } else if fid == s2 {
                    m2.screen_mut().apply_viewport_patch(&f.grid_patch).unwrap();
                    if m2.screen().contents().contains("MUX_TWO_OK") {
                        got2 = true;
                    }
                }
            }
            MuxEvent::Ack { error, .. } => assert!(error.is_none()),
            MuxEvent::Ended { id, error } => panic!("unexpected ended for {id}: {error}"),
        }
    }
    assert!(got1 && got2, "did not receive both mux streams");

    // Closing s1 via a separate client emits MuxEvent::Ended ONLY for s1; s2 stays live.
    client.close(s1).unwrap();
    wx.input(s2, b"echo STILL_ALIVE_2\r").unwrap();
    let mut s1_ended = false;
    let mut s2_alive = false;
    let deadline = Instant::now() + TIMEOUT;
    while !(s1_ended && s2_alive) && Instant::now() < deadline {
        match rx.recv().unwrap() {
            MuxEvent::Ended { id, .. } if id == s1 => s1_ended = true,
            MuxEvent::Ended { id, error } => panic!("sibling {id} ended unexpectedly: {error}"),
            MuxEvent::Frame(f) if f.session.id == s2 => {
                let _ = wx.credit(s2);
                m2.screen_mut().apply_viewport_patch(&f.grid_patch).unwrap();
                if m2.screen().contents().contains("STILL_ALIVE_2") {
                    s2_alive = true;
                }
            }
            _ => {}
        }
    }
    assert!(s1_ended && s2_alive);
}

#[test]
fn protocol_20_scm_rights_handoff_survives_public_daemon_retire() {
    use retty_daemon::MuxEvent;
    use std::num::NonZeroU16;

    let mut d = Daemon::start();
    let mut client = d.client();
    let id = client.create(spec(d._dir.path())).unwrap().id;
    let (mut wx, mut rx) = Client::open_mux(&d.socket).unwrap();
    wx.subscribe(id, None).unwrap();

    let mut mirror = retty_vt::Parser::new(
        NonZeroU16::new(24).unwrap(),
        NonZeroU16::new(80).unwrap(),
        0,
    );
    // Drain initial full frame so we know the handoff completed cleanly.
    loop {
        if let MuxEvent::Frame(f) = rx.recv().unwrap() {
            let _ = wx.credit(id);
            mirror
                .screen_mut()
                .apply_viewport_patch(&f.grid_patch)
                .unwrap();
            break;
        }
    }

    // Retire the public daemon core; the handed-off Mux FD talks straight to pty-holder.
    client.retire().unwrap();
    d.wait_exit();
    assert!(!d.socket.exists());

    wx.input(id, b"echo DIRECT_AFTER_RETIRE\r").unwrap();
    let mut saw = false;
    let deadline = Instant::now() + TIMEOUT;
    while !saw && Instant::now() < deadline {
        match rx.recv().unwrap() {
            MuxEvent::Frame(f) => {
                let _ = wx.credit(id);
                mirror
                    .screen_mut()
                    .apply_viewport_patch(&f.grid_patch)
                    .unwrap();
                if mirror.screen().contents().contains("DIRECT_AFTER_RETIRE") {
                    saw = true;
                }
            }
            MuxEvent::Ack { error, .. } => assert!(error.is_none()),
            MuxEvent::Ended { error, .. } => panic!("handed-off stream died on retire: {error}"),
        }
    }
    assert!(saw);
    drop(rx);
    drop(wx);
    let d2 = Daemon::start_in(d.into_dir());
    d2.client().shutdown(true).unwrap();
}

#[test]
fn list_dir_returns_sorted_directories_and_files_with_parent() {
    let daemon = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("beta_dir")).unwrap();
    std::fs::create_dir(root.join("Alpha_dir")).unwrap();
    std::fs::write(root.join("z.txt"), b"12345").unwrap();
    std::fs::write(root.join("A.bin"), b"01").unwrap();

    let mut client = daemon.client();
    let listing = client.list_dir(Some(root)).unwrap();
    assert_eq!(listing.path, std::fs::canonicalize(root).unwrap());
    assert!(listing.parent.is_some());
    let names: Vec<(&str, bool, u64)> = listing
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.is_dir, e.bytes))
        .collect();
    assert_eq!(
        names,
        vec![
            ("Alpha_dir", true, 0),
            ("beta_dir", true, 0),
            ("A.bin", false, 2),
            ("z.txt", false, 5),
        ]
    );
    assert!(client.list_dir(Some(&root.join("nonexistent"))).is_err());
    assert!(client.list_dir(Some(Path::new("relative/path"))).is_err());
    client.shutdown(true).unwrap();
}

#[test]
fn board_status_and_live_watch_follow_the_pty_without_consuming_messages() {
    use retty_daemon::{
        BoardActivity, BoardControlAction, BoardControlOp, BoardMember, BoardMemberStatus,
        BoardWaitReason, BoardWaitRequest,
    };

    let d = Daemon::start();
    let mut client = d.client();
    let mut spec = spec(d._dir.path());
    spec.env.extend([
        ("RETTY_WORKSPACE_ID".into(), "ws-team".into()),
        ("RETTY_HANDLE".into(), "otter".into()),
        ("RETTY_HANDLE_MANUAL".into(), "1".into()),
    ]);
    let session = client.create(spec.clone()).unwrap();
    let board = "ws-team";
    let command = |args: &[&str]| {
        daemon_cmd(&d)
            .env("RETTY_WORKSPACE_ID", board)
            .env("RETTY_SESSION_ID", session.id.to_string())
            .env("RETTY_HANDLE", "outdated")
            .arg("board")
            .args(args)
            .output()
            .unwrap()
    };
    let show = |c: &mut Client| c.board_show(board.into(), Some(10), false, true).unwrap();
    let initial = show(&mut client);
    assert_eq!(initial.latest_seq, 0);
    assert_eq!(initial.members.len(), 1);
    assert_eq!(initial.members[0].handle, "otter");
    assert!(initial.members[0].status.is_none());

    // Absence of a report must never be interpreted as an idle agent.
    let legacy: BoardMember = serde_json::from_str(r#"{"handle":"legacy","online":true}"#).unwrap();
    assert!(legacy.status.is_none());
    let mut old = serde_json::to_value(&initial).unwrap();
    old.as_object_mut().unwrap().remove("live_revision");
    old.as_object_mut().unwrap().remove("epoch");
    assert!(serde_json::from_value::<retty_daemon::BoardSnapshot>(old).is_err());
    let watch = |revision| {
        let mut observer = d.client();
        let stop = observer.shutdown_handle().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(observer.board_watch(board.into(), revision));
        });
        (stop, rx)
    };
    let (stop, rx) = watch(initial.live_revision);
    let args = [
        "status",
        "--agent=Test Runner",
        "--task",
        "验证分流与重试",
        "--state",
        "review",
        "--json",
    ];
    let report = command(&args);
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stderr)
    );
    let delta = rx.recv_timeout(TIMEOUT).unwrap().unwrap();
    drop(stop);
    let member: BoardMember = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(
        delta,
        retty_daemon::BoardChange::Members(vec![member.clone()])
    );
    assert_eq!(member.handle, "otter");
    assert_eq!(member.status.as_ref().unwrap().agent, "Test Runner");
    assert_eq!(member.status.as_ref().unwrap().task, "验证分流与重试");
    assert_eq!(member.status.as_ref().unwrap().state, BoardActivity::Review);
    let current = show(&mut client);
    assert_ne!(current.live_revision, initial.live_revision);
    assert_eq!(current.members, vec![member.clone()]);
    assert_eq!(current.latest_seq, 0);
    assert!(current.messages.is_empty());
    assert!(
        !d.socket
            .with_added_extension("boards")
            .join(board)
            .join("board.json")
            .exists()
    );
    let text = String::from_utf8(command(&["show"]).stdout).unwrap();
    assert!(
        text.contains("@otter")
            && text.contains("Test Runner [review]")
            && text.contains("验证分流与重试"),
        "{text}"
    );

    // Even if the edit predated subscribe, its cursor must be noticed.
    let (_stop, immediate) = watch(initial.live_revision);
    immediate.recv_timeout(TIMEOUT).unwrap().unwrap();
    let (cancel, parked) = watch(current.live_revision);
    assert!(command(&args).status.success());
    assert_eq!(show(&mut client).live_revision, current.live_revision);
    for bad in [
        vec!["status", "--clear", "--task", "a"],
        vec!["status", "--agent", "X", "--task", "bad\nline"],
        vec!["status", "--agent", "X", "--task", "a", "--state", "typing"],
        vec!["status", "--clear", "--from", "otter"],
        vec!["status", "--clear", "--board", "ws-other"],
    ] {
        assert!(!command(&bad).status.success(), "{bad:?}");
    }
    let bad = BoardMemberStatus {
        agent: " ".into(),
        task: "x".into(),
        state: BoardActivity::Idle,
    };
    assert!(
        client
            .board_status(board.into(), session.id, Some(bad))
            .is_err()
    );
    assert!(
        client
            .board_status(board.into(), SessionId::new_v4(), None)
            .is_err()
    );
    assert_eq!(show(&mut client).members, vec![member.clone()]);
    assert!(parked.try_recv().is_err());
    cancel.shutdown().unwrap();
    assert!(parked.recv_timeout(TIMEOUT).unwrap().is_err());

    let waited = client
        .board_wait(
            board.into(),
            BoardWaitRequest {
                recipient: "otter".into(),
                epoch: None,
                after: Some(0),
                timeout_secs: 0,
                include_task: true,
            },
        )
        .unwrap();
    assert_eq!(waited.reason, BoardWaitReason::Timeout);
    let op = |action| BoardControlOp {
        action,
        actor: "human".into(),
        session_id: None,
        reason: None,
    };
    client
        .board_control(
            board.into(),
            op(BoardControlAction::SetHandle {
                target_session_id: session.id.to_string(),
                handle: "jade".into(),
            }),
        )
        .unwrap();
    let renamed = show(&mut client);
    assert_eq!(renamed.members[0].handle, "jade");
    assert_eq!(renamed.members[0].status, member.status);
    assert!(command(&["status", "--clear"]).status.success());
    assert!(show(&mut client).members[0].status.is_none());
    assert!(command(&args).status.success());

    let archive = client
        .board_control(
            board.into(),
            op(BoardControlAction::Archive {
                label: Some("end".into()),
                keep_locked: false,
            }),
        )
        .unwrap()
        .archived_id
        .unwrap();
    let archived = client
        .board_export_snapshot(board.into(), Some(archive))
        .unwrap();
    assert!(archived.members.is_empty() && archived.live_revision == 0);
    assert_ne!(show(&mut client).epoch, initial.epoch);
    assert!(show(&mut client).members[0].status.is_none());
    assert!(command(&args).status.success());
    let (_stop, departed) = watch(show(&mut client).live_revision);
    client.close(session.id).unwrap();
    assert_eq!(
        departed.recv_timeout(TIMEOUT).unwrap().unwrap(),
        retty_daemon::BoardChange::Members(Vec::new()),
    );
    assert!(!command(&args).status.success());
    let (_stop, joined) = watch(show(&mut client).live_revision);
    let replacement = client.create(spec).unwrap();
    let retty_daemon::BoardChange::Members(members) =
        joined.recv_timeout(TIMEOUT).unwrap().unwrap()
    else {
        panic!("joining a workspace should update just its roster");
    };
    let fresh = show(&mut client);
    assert_eq!(members, fresh.members);
    assert_eq!(fresh.members.len(), 1);
    assert_eq!(
        fresh.members[0].session_id,
        Some(replacement.id.to_string())
    );
    assert!(fresh.members[0].status.is_none());
    client.close(replacement.id).unwrap();
}

#[test]
fn board_cli_inbox_ref_and_silent_receipts_use_one_public_timeline() {
    use retty_daemon::{BoardWaitReason, BoardWaitRequest};
    let d = Daemon::start();
    let mut c = d.client();
    let board = "ws-notes";
    let spawn = |client: &mut Client, name: &str| {
        let mut shell = spec(d._dir.path());
        shell.env.extend([
            ("RETTY_HANDLE".into(), name.into()),
            ("RETTY_WORKSPACE_ID".into(), board.into()),
        ]);
        client.create(shell).unwrap().id
    };
    let jade = spawn(&mut c, "jade");
    let otter = spawn(&mut c, "otter");
    let call = |sid: SessionId, args: &[&str]| {
        daemon_cmd(&d)
            .env("RETTY_WORKSPACE_ID", board)
            .env("RETTY_SESSION_ID", sid.to_string())
            .env("RETTY_HANDLE", "outdated")
            .arg("board")
            .args(args)
            .output()
            .unwrap()
    };
    let json = |sid, args: &[&str]| {
        let mut a = args.to_vec();
        a.push("--json");
        let out = call(sid, &a);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let post = |to: &str| {
        json(
            otter,
            &["post", "--to", to, "--body", "Verify narrow layout"],
        )
    };
    post("@jade");
    post("fern");
    post("@all");
    // `@all` broadcasts to agents only; `human` inbox ignores it until mentioned explicitly.
    assert_eq!(
        json(jade, &["inbox", "--for", "human", "--unread"])["total_messages"],
        0
    );
    let mailbox = json(jade, &["inbox", "--index", "--unread"]);
    let plain = String::from_utf8(call(jade, &["inbox", "--index"]).stdout).unwrap();
    assert!(!plain.contains("epoch:"), "{plain}");
    let invalid = call(jade, &["ack", "--unknown"]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("unknown option"));
    assert_eq!(mailbox["total_messages"], 2);
    assert_eq!(mailbox["messages"][0]["seq"], 1);
    assert_eq!(mailbox["messages"][1]["seq"], 3);
    assert!(mailbox["messages"][0].get("body").is_none());
    // Other people's posts remain searchable and readable by choice without marking jade's inbox read.
    assert_eq!(
        json(jade, &["read", "2"])["messages"][0]["body"],
        "Verify narrow layout"
    );
    assert!(json(otter, &["show", "--tail", "2"])["messages"][0]["read_by"].is_null());
    assert_eq!(
        json(jade, &["inbox", "--index", "--unread"])["total_messages"],
        2
    );

    let mut watcher = d.client();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let wait = watcher.board_wait(
            board.into(),
            BoardWaitRequest {
                recipient: "otter".into(),
                epoch: None,
                after: Some(3),
                timeout_secs: 5,
                include_task: true,
            },
        );
        let _ = tx.send(wait);
    });
    let deadline = Instant::now() + TIMEOUT;
    while !c
        .board_show(board.into(), Some(0), false, false)
        .unwrap()
        .members
        .iter()
        .any(|m| m.handle == "otter" && m.waiting)
    {
        assert!(Instant::now() < deadline, "wait never parked");
        sleep(Duration::from_millis(10));
    }

    // Full `read` of an addressed post passively marks it read without waking otter.
    let read_one = json(jade, &["read", "1"]);
    assert_eq!(read_one["messages"][0]["seq"], 1);
    assert_eq!(
        read_one["messages"][0]["read_by"],
        serde_json::json!(["jade"])
    );
    assert_eq!(
        json(jade, &["inbox", "--index", "--unread"])["total_messages"],
        1
    );
    assert_eq!(
        json(jade, &["inbox", "--index", "--unread"])["messages"][0]["seq"],
        3
    );

    // Full `inbox` delivers #3 and passively marks it read without waking otter,
    // emitting an incremental `BoardChange::Receipts` event for desktop observers.
    let rx_cursor = c
        .board_show(board.into(), Some(0), false, false)
        .unwrap()
        .live_revision;
    let inbox_full = json(jade, &["inbox", "--unread"]);
    assert_eq!(inbox_full["messages"].as_array().unwrap().len(), 1);
    assert_eq!(inbox_full["messages"][0]["seq"], 3);
    assert_eq!(
        inbox_full["messages"][0]["read_by"],
        serde_json::json!(["jade"])
    );
    assert_eq!(
        c.board_watch(board.into(), rx_cursor).unwrap(),
        retty_daemon::BoardChange::Receipts(vec![(3, "jade".into(), 1)])
    );
    assert_eq!(json(jade, &["inbox", "--unread"])["total_messages"], 0);
    assert_eq!(
        json(otter, &["show", "--tail", "1"])["messages"][0]["read_by"],
        serde_json::json!(["jade"])
    );
    // Explicit `board ack` remains compatible & idempotent for already-read posts.
    assert_eq!(
        json(jade, &["ack", "#3", "3", "2"])["updated"],
        serde_json::json!([])
    );
    assert!(!call(jade, &["ack", "1..3"]).status.success());
    assert!(!call(jade, &["ack", "--epoch", "999", "1"]).status.success());
    let indexed = String::from_utf8(call(otter, &["show"]).stdout).unwrap();
    assert!(indexed.contains("1 read"), "{indexed}");
    assert!(rx.try_recv().is_err(), "receipt sent a notification");
    assert_eq!(json(otter, &["show"])["latest_seq"], 3);

    let quiet = json(otter, &["post", "--body", "Quiet public note"]);
    assert_eq!(quiet["message"]["seq"], 4);
    assert_eq!(quiet["message"]["to"], serde_json::json!([]));
    assert!(rx.try_recv().is_err(), "quiet post woke a waiting member");

    let reply = json(
        jade,
        &[
            "post",
            "--to",
            "otter",
            "--reply-to",
            "1",
            "--ref",
            "#3",
            "--ref",
            "src/ui/board.rs:42",
            "--body",
            "Verified",
        ],
    );
    let wake = rx.recv_timeout(TIMEOUT).unwrap().unwrap();
    assert_eq!(wake.reason, BoardWaitReason::Messages);
    assert_eq!(wake.messages.len(), 1);
    assert_eq!(wake.messages[0].seq, 5);
    assert_eq!(wake.messages[0].refs, ["#3", "src/ui/board.rs:42"]);
    assert_eq!(wake.messages[0].read_by, ["otter"]);
    assert_eq!(
        json(otter, &["show", "--tail", "1"])["messages"][0]["read_by"],
        serde_json::json!(["otter"])
    );
    assert!(reply["message"].get("kind").is_none());
    assert_eq!(json(jade, &["inbox", "--unread"])["total_messages"], 0);
    assert_eq!(
        json(otter, &["read", "1"])["messages"][0]["read_by"],
        serde_json::json!(["jade"])
    );
    assert_eq!(json(otter, &["search", "--ref", "#3"])["total_hits"], 1);
    assert!(
        String::from_utf8(call(otter, &["read", "1"]).stdout)
            .unwrap()
            .contains("read by: jade")
    );
    // Agent PTYs cannot clear the board; human (without RETTY_SESSION_ID) clears to start the next round.
    assert!(!call(otter, &["clear"]).status.success());
    let clear_out = daemon_cmd(&d)
        .env("RETTY_WORKSPACE_ID", board)
        .args(["board", "clear", "--json"])
        .output()
        .unwrap();
    assert!(
        clear_out.status.success(),
        "{}",
        String::from_utf8_lossy(&clear_out.stderr)
    );
    let next = post("jade")["message"]["seq"].to_string();
    assert!(!call(jade, &["ack", &next]).status.success());
    assert!(!call(jade, &["ack", &next, "--epoch", "0"]).status.success());
    assert!(
        !call(
            jade,
            &[
                "post",
                "--to",
                "otter",
                "--reply-to",
                &next,
                "--epoch",
                "0",
                "--body",
                "Stale"
            ]
        )
        .status
        .success()
    );
    assert_eq!(json(jade, &["show"])["latest_seq"], 1);
    let round = json(jade, &["inbox", "--index", "--unread"]);
    assert_eq!(round["total_messages"], 1);
    assert_eq!(round["epoch"], 1);
    for args in [&["inbox", "--index"][..], &["inbox", "--after", "100"]] {
        let result = call(jade, args);
        assert!(result.status.success());
        let output = String::from_utf8(result.stdout).unwrap();
        assert!(!output.contains("epoch:"), "{output}");
    }
    let cursor = c
        .board_show(board.into(), Some(0), false, false)
        .unwrap()
        .live_revision;
    let wait_out = call(jade, &["wait", "--timeout", "0", "--after", "0"]);
    assert!(wait_out.status.success());
    let wait_text = String::from_utf8(wait_out.stdout).unwrap();
    assert!(!wait_text.contains("epoch:"), "{wait_text}");
    assert_eq!(
        json(otter, &["read", "1"])["messages"][0]["read_by"],
        serde_json::json!(["jade"])
    );
    assert_eq!(json(jade, &["inbox", "--unread"])["total_messages"], 0);
    // Only the posts addressed before a rename follow this terminal.
    let rename = |handle: &str| retty_daemon::BoardControlOp {
        action: retty_daemon::BoardControlAction::SetHandle {
            target_session_id: jade.to_string(),
            handle: handle.into(),
        },
        actor: "human".into(),
        session_id: None,
        reason: None,
    };
    assert!(c.board_control("ws-other".into(), rename("ember")).is_err());
    assert!(c.board_control(board.into(), rename("otter")).is_err());
    post("jade");
    c.board_control(board.into(), rename("fern")).unwrap();
    post("fern");
    c.board_control(board.into(), rename("walnut")).unwrap();
    c.board_control(board.into(), rename("nebula")).unwrap();
    let replacement = spawn(&mut c, "jade");
    let reused = post("jade");
    let fresh = post("nebula");
    let inbox_idx = json(jade, &["inbox", "--index", "--unread"]);
    let seqs: Vec<_> = inbox_idx["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, [2, 3, 5]);
    assert_eq!(reused["message"]["seq"], 4);
    assert_eq!(fresh["message"]["seq"], 5);
    let delivered = json(jade, &["inbox", "--unread"]);
    let delivered_seqs: Vec<_> = delivered["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(delivered_seqs, [2, 3, 5]);
    assert_eq!(
        json(otter, &["read", "2"])["messages"][0]["read_by"],
        serde_json::json!(["jade"])
    );
    assert_eq!(
        json(otter, &["read", "3"])["messages"][0]["read_by"],
        serde_json::json!(["fern"])
    );
    assert_eq!(
        json(otter, &["read", "5"])["messages"][0]["read_by"],
        serde_json::json!(["nebula"])
    );
    assert_eq!(json(jade, &["inbox", "--unread"])["total_messages"], 0);
    assert_eq!(
        json(replacement, &["inbox", "--unread"])["messages"][0]["seq"],
        4
    );
    assert_eq!(
        c.board_watch(board.into(), cursor).unwrap(),
        retty_daemon::BoardChange::Refresh
    );
    c.close(replacement).unwrap();
    c.close(jade).unwrap();
    c.close(otter).unwrap();
}

/// Reads individual flushed events and reaps the CLI even if an assertion fails.
struct BoardStream {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl BoardStream {
    fn start(daemon: &Daemon, board: &str, args: &[&str]) -> Self {
        use std::io::{BufRead, BufReader};
        let mut child = daemon_cmd(daemon)
            .env("RETTY_WORKSPACE_ID", board)
            .arg("board")
            .args(args)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::sync_channel(8);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn next(&self) -> String {
        self.lines.recv_timeout(TIMEOUT).unwrap()
    }

    fn finish(mut self) -> String {
        let deadline = Instant::now() + TIMEOUT;
        let mut output = String::new();
        loop {
            assert!(Instant::now() < deadline, "board stream did not stop");
            match self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(line) => {
                    output.push_str(&line);
                    output.push('\n');
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => panic!("board stream did not stop"),
            }
        }
        assert!(self.child.wait().unwrap().success());
        output
    }
}

impl Drop for BoardStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn board_tail_and_wait_follow_park_on_pause_resume_in_place_and_stop_on_done() {
    use retty_daemon::{
        BoardControlAction, BoardControlOp, BoardLifecycle, BoardPostRequest, BoardWaitReason,
        BoardWaitResult,
    };
    let daemon = Daemon::start();
    let board = "ws-pause";
    let mut client = daemon.client();
    let tail = || BoardStream::start(&daemon, board, &["tail", "-f"]);
    let active = tail();
    assert!(active.next().contains("[active"));
    let stream = BoardStream::start(
        &daemon,
        board,
        &["wait", "--for", "worker01", "--follow", "--json"],
    );
    // Wait until worker01 is parked on the board roster.
    let deadline = Instant::now() + TIMEOUT;
    while !client
        .board_show(board.into(), None, false, false)
        .unwrap()
        .members
        .iter()
        .any(|m| m.handle == "worker01" && m.waiting)
    {
        assert!(Instant::now() < deadline, "waiter did not register");
        std::thread::sleep(Duration::from_millis(15));
    }

    // Pause keeps both `tail -f` and `wait --follow` parked and preserves `waiting: true`.
    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::Pause,
                actor: "human".into(),
                session_id: None,
                reason: None,
            },
        )
        .unwrap();
    client
        .board_post(
            board.into(),
            BoardPostRequest {
                from: "human".into(),
                session_id: None,
                to: vec!["worker01".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "Queued during pause".into(),
                body: "Resume should deliver this in place.".into(),
            },
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(120));
    assert!(
        stream.lines.try_recv().is_err(),
        "paused board must not wake or exit wait --follow"
    );
    assert!(
        client
            .board_show(board.into(), None, false, false)
            .unwrap()
            .members
            .iter()
            .any(|m| m.handle == "worker01" && m.waiting),
        "paused board must preserve waiting: true on the roster"
    );

    // Resume wakes the parked stream in place and delivers the queued message.
    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::Resume,
                actor: "human".into(),
                session_id: None,
                reason: None,
            },
        )
        .unwrap();
    let delivered: BoardWaitResult = serde_json::from_str(&stream.next()).unwrap();
    assert_eq!(delivered.reason, BoardWaitReason::Messages);
    assert_eq!(delivered.lifecycle, BoardLifecycle::Active);
    assert_eq!(delivered.messages.len(), 1);
    assert_eq!(delivered.messages[0].summary, "Queued during pause");

    // Done stops both `tail -f` and `wait --follow` cleanly.
    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::Done,
                actor: "human".into(),
                session_id: None,
                reason: None,
            },
        )
        .unwrap();
    assert!(active.finish().contains("done"));
    assert!(tail().finish().contains("[done"));
    let event: BoardWaitResult = serde_json::from_str(&stream.finish()).unwrap();
    assert_eq!(event.reason, BoardWaitReason::LifecycleChanged);
    assert_eq!(event.lifecycle, BoardLifecycle::Done);
}

#[test]
fn board_follow_streams_task_edits_dispatches_and_new_rounds_without_losing_posts() {
    use retty_daemon::{
        BoardControlAction, BoardControlOp, BoardLifecycle, BoardTaskOp, BoardWaitReason,
        BoardWaitRequest, BoardWaitResult,
    };
    let daemon = Daemon::start();
    let board = "ws-follow";
    let mut client = daemon.client();
    let stream = BoardStream::start(
        &daemon,
        board,
        &[
            "wait",
            "--for",
            "worker01",
            "--after",
            "0",
            "--epoch",
            "0",
            "--include-task",
            "--follow",
            "--json",
            "--timeout",
            "1",
        ],
    );
    let event = || serde_json::from_str::<BoardWaitResult>(&stream.next()).unwrap();
    let task = |body: &str, to| BoardTaskOp {
        actor: "human".into(),
        session_id: None,
        body: Some(body.into()),
        to,
        remove: false,
        expect_rev: None,
        lock: None,
        force: false,
    };
    let control = |action| BoardControlOp {
        action,
        actor: "human".into(),
        session_id: None,
        reason: None,
    };
    let poll = |epoch, after| BoardWaitRequest {
        recipient: "worker01".into(),
        epoch: Some(epoch),
        after: Some(after),
        timeout_secs: 0,
        include_task: true,
    };

    client.board_task(board.into(), task("A", vec![])).unwrap();
    let edit = event();
    assert_eq!(edit.reason, BoardWaitReason::Messages);
    assert!(edit.task_changed && edit.messages.is_empty());
    assert_eq!((edit.epoch, edit.latest_seq), (0, 1));
    let idle = client.board_wait(board.into(), poll(0, 1)).unwrap();
    assert_eq!(idle.reason, BoardWaitReason::Timeout);
    assert!(!idle.task_changed);

    client
        .board_task(board.into(), task("A", vec!["worker01".into()]))
        .unwrap();
    let dispatch = event();
    assert_eq!(dispatch.reason, BoardWaitReason::Messages);
    assert!(!dispatch.task_changed);
    assert_eq!(dispatch.latest_seq, 2);
    assert_eq!(dispatch.messages.len(), 1);
    assert_eq!(dispatch.messages[0].body, "A");

    client
        .board_control(
            board.into(),
            control(BoardControlAction::Clear { keep_locked: false }),
        )
        .unwrap();
    client
        .board_task(board.into(), task("B\nnew round", vec!["worker01".into()]))
        .unwrap();
    let reset = event();
    assert_eq!(reset.reason, BoardWaitReason::LifecycleChanged);
    assert_eq!((reset.epoch, reset.latest_seq), (1, 0));
    let fresh = event();
    assert_eq!((fresh.epoch, fresh.latest_seq), (1, 1));
    assert!(fresh.task_changed);
    assert_eq!(fresh.messages.len(), 1);
    assert_eq!(fresh.messages[0].body, "B\nnew round");

    // A disconnected listener can resume after the same sequence number has
    // already been reused. The epoch must force a rewind in this case too.
    let stale = client.board_wait(board.into(), poll(0, 1)).unwrap();
    assert_eq!(stale.reason, BoardWaitReason::LifecycleChanged);
    assert_eq!((stale.epoch, stale.latest_seq), (1, 0));
    assert!(stale.has_more);
    let replay = client
        .board_wait(board.into(), poll(stale.epoch, stale.latest_seq))
        .unwrap();
    assert_eq!(replay, fresh);

    client
        .board_control(board.into(), control(BoardControlAction::Done))
        .unwrap();
    let done = event();
    assert_eq!(done.reason, BoardWaitReason::LifecycleChanged);
    assert_eq!(done.lifecycle, BoardLifecycle::Done);
    assert!(stream.finish().is_empty());
}

#[test]
fn board_numbered_names_preserve_wait_mentions_and_receipts_across_reuse_and_restart() {
    use retty_daemon::{BoardControlAction, BoardControlOp};
    let daemon = Daemon::start();
    let board = "ws-numbered";
    let mut client = daemon.client();
    let mut launch = spec(daemon._dir.path());
    launch.env.push(("RETTY_WORKSPACE_ID".into(), board.into()));
    let first = client.create(launch.clone()).unwrap();
    assert_eq!(first.handle.as_deref(), Some("term01"));
    assert!(!first.agent_active && !first.handle_manual);

    let cli = |d: &Daemon, id: Option<SessionId>, args: &[&str]| {
        let mut cmd = daemon_cmd(d);
        cmd.env("RETTY_WORKSPACE_ID", board)
            .env_remove("RETTY_SESSION_ID")
            .env("RETTY_HANDLE", "term01");
        if let Some(id) = id {
            cmd.env("RETTY_SESSION_ID", id.to_string());
        }
        cmd.arg("board").args(args).arg("--json");
        cmd
    };
    let json = |d: &Daemon, id: Option<SessionId>, args: &[&str]| {
        let out = cli(d, id, args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let post = |d: &Daemon, to: &str| {
        json(
            d,
            None,
            &[
                "post",
                "--from",
                "HuMan",
                "--to",
                to,
                "--body",
                "public note",
            ],
        )
    };
    let inbox = |d: &Daemon, id: SessionId| {
        json(d, Some(id), &["inbox", "--index", "--unread"])["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["seq"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    let report = |d: &Daemon, id: SessionId| {
        json(
            d,
            Some(id),
            &[
                "status",
                "--agent",
                "Build Team",
                "--task",
                "Verify numbering",
            ],
        )
    };
    assert_eq!(
        post(&daemon, "@Term 01, term01")["message"]["to"],
        serde_json::json!(["term01"])
    );
    post(&daemon, "ALL");
    assert_eq!(
        json(&daemon, Some(first.id), &["ack", "2"])["updated"],
        serde_json::json!([2])
    );
    let mut wait = cli(
        &daemon,
        Some(first.id),
        &[
            "wait",
            "--for",
            "@Term 01",
            "--after",
            "2",
            "--timeout",
            "5",
        ],
    );
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(wait.output().unwrap());
    });
    let deadline = Instant::now() + TIMEOUT;
    while !client
        .board_show(board.into(), Some(0), false, false)
        .unwrap()
        .members
        .iter()
        .any(|m| m.waiting)
    {
        assert!(Instant::now() < deadline, "wait did not park");
        sleep(Duration::from_millis(10));
    }
    let member = report(&daemon, first.id);
    assert_eq!(member["handle"], "buildteam01");
    assert_eq!(member["waiting"], true);
    let frame = client.snapshot(first.id, 0).unwrap();
    assert_eq!(frame.session.handle.as_deref(), Some("buildteam01"));
    assert!(frame.session.agent_active && !frame.session.handle_manual);
    let replacement = client.create(launch.clone()).unwrap();
    assert_eq!(replacement.handle.as_deref(), Some("term01"));
    post(&daemon, "TERM 01");
    post(&daemon, "@Build Team 01");
    let output = rx.recv_timeout(TIMEOUT).unwrap();
    let wake: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{wake}");
    assert_eq!(wake["messages"].as_array().unwrap().len(), 1);
    assert_eq!(wake["messages"][0]["seq"], 4);
    assert_eq!(
        wake["messages"][0]["read_by"],
        serde_json::json!(["buildteam01"])
    );
    assert_eq!(inbox(&daemon, first.id), [1]);
    assert_eq!(inbox(&daemon, replacement.id), [2, 3]);
    assert_eq!(
        json(&daemon, Some(replacement.id), &["ack", "1", "2"])["updated"],
        serde_json::json!([2])
    );
    assert_eq!(
        json(&daemon, Some(first.id), &["ack", "2"])["updated"],
        serde_json::json!([])
    );
    // The search filter includes the public broadcast as well as the specific mention.
    let hits = json(
        &daemon,
        Some(first.id),
        &["search", "--from", "@Hu Man", "--to", "Build Team 01"],
    );
    assert_eq!(hits["total_hits"], 2);
    let mut seqs = hits["message_hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["seq"].as_u64().unwrap())
        .collect::<Vec<_>>();
    seqs.sort();
    assert_eq!(seqs, [2, 4]);
    assert_eq!(
        json(
            &daemon,
            Some(first.id),
            &["wait", "--for", "*", "--after", "0", "--timeout", "0"]
        )["messages"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    // This is a new control process and the same physical PTYs.
    client.retire().unwrap();
    let daemon = Daemon::start_in(daemon.into_dir());
    let mut client = daemon.client();
    assert_eq!(
        client
            .snapshot(first.id, 0)
            .unwrap()
            .session
            .handle
            .as_deref(),
        Some("buildteam01")
    );
    assert_eq!(inbox(&daemon, first.id), [1]);
    assert_eq!(inbox(&daemon, replacement.id), [3]);
    assert_eq!(
        json(&daemon, Some(first.id), &["ack", "1", "2", "3"])["updated"],
        serde_json::json!([1])
    );
    assert_eq!(inbox(&daemon, replacement.id), [3]);
    assert_eq!(
        json(
            &daemon,
            Some(first.id),
            &["wait", "--for", "TERM 01", "--after", "2", "--timeout", "0"]
        )["messages"][0]["seq"],
        3
    );
    assert!(inbox(&daemon, replacement.id).is_empty());
    let renamed = BoardControlOp {
        actor: "human".into(),
        session_id: None,
        reason: None,
        action: BoardControlAction::SetHandle {
            target_session_id: first.id.to_string().to_ascii_uppercase(),
            handle: " @Review Lead 07 ".into(),
        },
    };
    client.board_control(board.into(), renamed).unwrap();
    assert_eq!(report(&daemon, first.id)["handle"], "reviewlead07");
    let info = client.snapshot(first.id, 0).unwrap().session;
    assert!(info.handle_manual && info.agent_active);
    assert_eq!(info.handle.as_deref(), Some("reviewlead07"));
    json(&daemon, Some(first.id), &["status", "--clear"]);
    let info = client.snapshot(first.id, 0).unwrap().session;
    assert!(info.handle_manual && !info.agent_active);
    assert_eq!(info.handle.as_deref(), Some("reviewlead07"));
    assert_eq!(report(&daemon, replacement.id)["handle"], "buildteam01");
    assert_eq!(inbox(&daemon, replacement.id), [3]);
    assert!(inbox(&daemon, first.id).is_empty());
    json(
        &daemon,
        Some(first.id),
        &[
            "post",
            "--to",
            "human",
            "--reply-to",
            "4",
            "--body",
            "Reviewed",
        ],
    );
    assert!(inbox(&daemon, first.id).is_empty());
    assert_eq!(
        json(&daemon, None, &["read", "4"])["messages"][0]["read_by"],
        serde_json::json!(["buildteam01"])
    );
    let broadcast = json(
        &daemon,
        Some(first.id),
        &[
            "post",
            "--to",
            "all",
            "--body",
            "Broadcast from the original owner",
        ],
    );
    let seq = broadcast["message"]["seq"].as_u64().unwrap();
    client
        .board_control(
            board.into(),
            BoardControlOp {
                actor: "human".into(),
                session_id: None,
                reason: None,
                action: BoardControlAction::SetHandle {
                    target_session_id: first.id.to_string(),
                    handle: "lead08".into(),
                },
            },
        )
        .unwrap();
    launch
        .env
        .push(("RETTY_HANDLE".into(), "reviewlead07".into()));
    let successor = client.create(launch).unwrap();
    assert!(!inbox(&daemon, first.id).contains(&seq));
    assert!(inbox(&daemon, successor.id).contains(&seq));
    assert_eq!(
        json(&daemon, Some(successor.id), &["ack", &seq.to_string()])["updated"],
        serde_json::json!([seq])
    );
    client.close(successor.id).unwrap();
    client.close(first.id).unwrap();
    client.close(replacement.id).unwrap();
}

#[test]
fn board_concurrent_create_and_status_allocate_distinct_names_in_each_workspace() {
    use retty_daemon::{BoardActivity, BoardMemberStatus};
    let d = Daemon::start();
    let board = "ws-team";
    let mut launch = spec(d._dir.path());
    launch.env.extend([
        ("RETTY_WORKSPACE_ID".into(), board.into()),
        ("RETTY_HANDLE".into(), "Term 01".into()),
        ("RETTY_HANDLE_MANUAL".into(), "0".into()),
    ]);
    let report = || BoardMemberStatus {
        agent: "Review Agent 01".into(),
        task: "Review the release".into(),
        state: BoardActivity::Review,
    };
    let group = (0..6)
        .map(|_| {
            let mut c = d.client();
            let spec = launch.clone();
            std::thread::spawn(move || c.create(spec).unwrap())
        })
        .collect::<Vec<_>>();
    let sessions = group
        .into_iter()
        .map(|task| task.join().unwrap())
        .collect::<Vec<_>>();
    let mut names: Vec<_> = sessions
        .iter()
        .map(|s| s.handle.as_deref().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["term01", "term02", "term03", "term04", "term05", "term06"]
    );
    let group = sessions
        .iter()
        .map(|s| {
            let mut c = d.client();
            let id = s.id;
            let status = report();
            std::thread::spawn(move || {
                (
                    id,
                    c.board_status(board.into(), id, Some(status))
                        .unwrap()
                        .handle,
                )
            })
        })
        .collect::<Vec<_>>();
    let mut names = group
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect::<Vec<_>>();
    names.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        names
            .iter()
            .map(|(_, name)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "reviewagent01",
            "reviewagent02",
            "reviewagent03",
            "reviewagent04",
            "reviewagent05",
            "reviewagent06"
        ]
    );
    let mut c = d.client();
    c.close(names[0].0).unwrap();
    assert_eq!(
        c.board_status(board.into(), names[1].0, Some(report()))
            .unwrap()
            .handle,
        "reviewagent02"
    );
    let fresh = c.create(launch.clone()).unwrap();
    assert_eq!(
        c.board_status(board.into(), fresh.id, Some(report()))
            .unwrap()
            .handle,
        "reviewagent01"
    );
    launch
        .env
        .push(("RETTY_WORKSPACE_ID".into(), "ws-other".into()));
    let other = c.create(launch).unwrap();
    assert_eq!(other.handle.as_deref(), Some("term01"));
    assert_eq!(
        c.board_status("ws-other".into(), other.id, Some(report()))
            .unwrap()
            .handle,
        "reviewagent01"
    );
}

#[test]
fn board_wait_unread_mode_and_follow_ride_resets_without_cursor() {
    use retty_daemon::{
        BoardControlAction, BoardControlOp, BoardLifecycle, BoardPostRequest, BoardWaitReason,
        BoardWaitResult,
    };
    let daemon = Daemon::start();
    let board = "ws-unread-cli";
    let mut client = daemon.client();
    let post = |c: &mut Client, to: &str, summary: &str| {
        c.board_post(
            board.into(),
            BoardPostRequest {
                from: "human".into(),
                session_id: None,
                to: vec![to.into()],
                reply_to: None,
                refs: Vec::new(),
                summary: summary.into(),
                body: format!("body: {summary}"),
            },
        )
        .unwrap()
        .message
        .seq
    };

    let s1 = post(&mut client, "worker01", "pending before wait");
    let first_out = daemon_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", board)
        .args([
            "board",
            "wait",
            "--for",
            "worker01",
            "--timeout",
            "0",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        first_out.status.success(),
        "{}",
        String::from_utf8_lossy(&first_out.stderr)
    );
    let first: BoardWaitResult = serde_json::from_slice(&first_out.stdout).unwrap();
    assert_eq!(first.reason, BoardWaitReason::Messages);
    assert_eq!(first.messages.len(), 1);
    assert_eq!(first.messages[0].seq, s1);
    assert_eq!(first.messages[0].read_by, ["worker01"]);

    let idle_out = daemon_cmd(&daemon)
        .env("RETTY_WORKSPACE_ID", board)
        .args(["board", "wait", "--for", "worker01", "--timeout", "0"])
        .output()
        .unwrap();
    assert_eq!(idle_out.status.code(), Some(124));
    let idle_text = String::from_utf8(idle_out.stdout).unwrap();
    assert!(!idle_text.contains("epoch:"), "{idle_text}");

    let stream = BoardStream::start(
        &daemon,
        board,
        &["wait", "--for", "worker01", "--follow", "--json"],
    );
    let s2 = post(&mut client, "worker01", "live wakeup");
    let live_ev: BoardWaitResult = serde_json::from_str(&stream.next()).unwrap();
    assert_eq!(live_ev.reason, BoardWaitReason::Messages);
    assert_eq!(live_ev.messages.len(), 1);
    assert_eq!(live_ev.messages[0].seq, s2);
    assert_eq!(live_ev.messages[0].read_by, ["worker01"]);

    // Clear + new-round post delivers seamlessly without emitting a reset event.
    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::Clear { keep_locked: false },
                actor: "human".into(),
                session_id: None,
                reason: None,
            },
        )
        .unwrap();
    let s3 = post(&mut client, "worker01", "after reset");
    assert_eq!(s3, 1);
    let reset_ev: BoardWaitResult = serde_json::from_str(&stream.next()).unwrap();
    assert_eq!(reset_ev.reason, BoardWaitReason::Messages);
    assert_eq!(reset_ev.epoch, 1);
    assert_eq!(reset_ev.messages.len(), 1);
    assert_eq!(reset_ev.messages[0].seq, 1);
    assert_eq!(reset_ev.messages[0].summary, "after reset");
    assert_eq!(reset_ev.messages[0].read_by, ["worker01"]);

    // Pause keeps --follow parked; Resume delivers queued posts; Done stops cleanly without system messages.
    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::Pause,
                actor: "human".into(),
                session_id: None,
                reason: Some("pause briefly".into()),
            },
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(80));
    assert!(stream.lines.try_recv().is_err());
    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::Done,
                actor: "human".into(),
                session_id: None,
                reason: Some("stop here".into()),
            },
        )
        .unwrap();
    let done_ev: BoardWaitResult = serde_json::from_str(&stream.next()).unwrap();
    assert_eq!(done_ev.reason, BoardWaitReason::LifecycleChanged);
    assert_eq!(done_ev.lifecycle, BoardLifecycle::Done);
    assert!(stream.finish().is_empty());
    let snap = client.board_show(board.into(), None, false, false).unwrap();
    assert_eq!(snap.total_messages, 1);
    assert_eq!(snap.latest_seq, 1);
}

#[test]
fn protocol_24_mux_v2_delta_binary_credit_op_scroll_and_snapshot_grid() {
    use retty_daemon::{Frame, MuxEvent, PROTOCOL_VERSION};
    use std::collections::HashMap;
    use std::num::NonZeroU16;
    use std::os::unix::net::UnixStream;

    let mut d = Daemon::start();
    let mut client = d.client();
    assert_eq!(client.hello().unwrap().protocol, PROTOCOL_VERSION);
    assert_eq!(PROTOCOL_VERSION, 24);

    let id = client.create(spec(d._dir.path())).unwrap().id;
    let (mut wx, mut rx, is_p24) = Frame::open_mux_v24(&d.socket).unwrap();
    assert!(is_p24, "Protocol 24 daemon must negotiate MuxV2");
    Frame::write_mux_subscribe(&mut wx, id, None).unwrap();

    let mut cache: HashMap<SessionId, Frame> = HashMap::new();
    let mut mirror = retty_vt::Parser::new(
        NonZeroU16::new(24).unwrap(),
        NonZeroU16::new(80).unwrap(),
        0,
    );

    // Drain initial full baseline frame.
    let first = loop {
        if let MuxEvent::Frame(f) = Frame::read_mux_event(&mut rx, &mut cache, true).unwrap() {
            Frame::write_mux_credit(&mut wx, id, true).unwrap();
            mirror
                .screen_mut()
                .apply_viewport_patch(&f.grid_patch)
                .unwrap();
            break f;
        }
    };
    assert!(first.vt.is_empty() && !first.grid_patch.is_empty());

    // Emit scrollback lines + OSC 133 marker so OP_SCROLL v2 and SnapshotGrid are both exercised.
    Frame::write_mux_input(
        &mut wx,
        id,
        b"printf '\\033]133;A\\007'; i=1; while [ $i -le 40 ]; do echo \"P24_LINE_$i\"; i=$((i+1)); done; printf '\\033]133;D;0\\007'\r",
    )
    .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let mut saw_line40 = false;
    while !saw_line40 && Instant::now() < deadline {
        match Frame::read_mux_event(&mut rx, &mut cache, true).unwrap() {
            MuxEvent::Frame(f) => {
                Frame::write_mux_credit(&mut wx, id, true).unwrap();
                mirror
                    .screen_mut()
                    .apply_viewport_patch(&f.grid_patch)
                    .unwrap();
                if mirror.screen().contents().contains("P24_LINE_40") {
                    saw_line40 = true;
                }
            }
            MuxEvent::Ack { error, .. } => assert!(error.is_none()),
            MuxEvent::Ended { error, .. } => panic!("unexpected ended: {error}"),
        }
    }
    assert!(saw_line40, "did not observe P24_LINE_40 over MuxV2");

    // Binary scrollback SnapshotGrid returns GridWire patch (no ANSI vt) and omits redundant shell.
    let mut snap_stream = UnixStream::connect(&d.socket).unwrap();
    snap_stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    snap_stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    let scrolled = Frame::request_snapshot_grid(&mut snap_stream, id, 10).unwrap();
    assert_eq!(scrolled.offset, 10);
    assert!(scrolled.vt.is_empty());
    assert!(!scrolled.grid_patch.is_empty());
    assert!(
        scrolled.shell.is_none(),
        "scrollback SnapshotGrid should omit redundant shell history"
    );
    let scrolled_screen = scrolled.screen().unwrap();
    assert!(
        scrolled_screen.contents().contains("P24_LINE_"),
        "scrolled binary snapshot must render scrollback content"
    );

    // Emit a Kitty PNG (f=100) image: P24 SnapshotGrid preserves raw compressed PNG while
    // legacy Snapshot / legacy Mux (< 24) filter it out instead of failing hydration.
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgZGJmAQAAGQAL51pGpAAAAABJRU5ErkJggg==";
    Frame::write_mux_input(
        &mut wx,
        id,
        format!("printf '\\033[H\\033_Ga=T,f=100,i=42,c=2,r=1,C=1,q=2;{png_b64}\\033\\134PNG_READY\\r\\n'\r")
            .as_bytes(),
    )
    .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let mut saw_png = false;
    while !saw_png && Instant::now() < deadline {
        if let MuxEvent::Frame(f) = Frame::read_mux_event(&mut rx, &mut cache, true).unwrap() {
            Frame::write_mux_credit(&mut wx, id, true).unwrap();
            mirror
                .screen_mut()
                .apply_viewport_patch(&f.grid_patch)
                .unwrap();
            if f.pictures.iter().any(|p| {
                p.bitmap
                    .as_ref()
                    .is_some_and(|b| b.format == retty_daemon::graphics::ImageEncoding::Png)
            }) {
                saw_png = true;
            }
        }
    }
    assert!(saw_png, "P24 MuxV2 must deliver raw compressed PNG picture");

    let p24_snap = Frame::request_snapshot_grid(&mut snap_stream, id, 0).unwrap();
    assert!(
        p24_snap.pictures.iter().any(|p| {
            p.bitmap
                .as_ref()
                .is_some_and(|b| b.format == retty_daemon::graphics::ImageEncoding::Png)
        }),
        "P24 SnapshotGrid must preserve raw compressed PNG picture"
    );
    let legacy_snap = client.snapshot(id, 0).unwrap();
    assert!(
        legacy_snap.pictures.iter().all(|p| {
            p.bitmap
                .as_ref()
                .is_none_or(|b| b.format == retty_daemon::graphics::ImageEncoding::Rgba)
        }),
        "legacy Snapshot must strip non-RGBA compressed pictures for < 24 compatibility"
    );
    let (mut leg_wx, mut leg_rx) = Client::open_mux(&d.socket).unwrap();
    leg_wx.subscribe(id, None).unwrap();
    if let MuxEvent::Frame(leg_frame) = leg_rx.recv().unwrap() {
        assert!(
            leg_frame.pictures.iter().all(|p| {
                p.bitmap
                    .as_ref()
                    .is_none_or(|b| b.format == retty_daemon::graphics::ImageEncoding::Rgba)
            }),
            "legacy Mux (< 24) must strip non-RGBA compressed pictures"
        );
    }
    drop(leg_rx);
    drop(leg_wx);

    // Retire public daemon: SCM_RIGHTS-handed-off Protocol 24 MuxV2 keeps streaming directly from holder.
    client.retire().unwrap();
    d.wait_exit();
    assert!(!d.socket.exists());

    Frame::write_mux_input(&mut wx, id, b"echo P24_SURVIVED_RETIRE\r").unwrap();
    let mut survived = false;
    let deadline = Instant::now() + TIMEOUT;
    while !survived && Instant::now() < deadline {
        match Frame::read_mux_event(&mut rx, &mut cache, true).unwrap() {
            MuxEvent::Frame(f) => {
                Frame::write_mux_credit(&mut wx, id, true).unwrap();
                mirror
                    .screen_mut()
                    .apply_viewport_patch(&f.grid_patch)
                    .unwrap();
                if mirror.screen().contents().contains("P24_SURVIVED_RETIRE") {
                    survived = true;
                }
            }
            MuxEvent::Ack { error, .. } => assert!(error.is_none()),
            MuxEvent::Ended { error, .. } => panic!("P24 MuxV2 died on retire: {error}"),
        }
    }
    assert!(survived);
    drop(rx);
    drop(wx);
    let d2 = Daemon::start_in(d.into_dir());
    d2.client().shutdown(true).unwrap();
}

#[test]
fn board_p1_1_tail_follow_receives_quiet_posts_without_waking_agent_waiters() {
    use retty_daemon::{BoardControlAction, BoardControlOp, BoardPostRequest, BoardWaitRequest};
    let daemon = Daemon::start();
    let board = "ws-quiet-tail";
    let mut client = daemon.client();

    let tail = BoardStream::start(&daemon, board, &["tail", "-f"]);
    assert!(tail.next().contains("[active"));

    // Park a named agent waiter.
    let agent_sock = daemon.socket.clone();
    let agent_wait = std::thread::spawn(move || {
        let mut c = Client::connect(&agent_sock).unwrap();
        c.board_wait(
            board.into(),
            BoardWaitRequest {
                recipient: "codex".into(),
                epoch: None,
                after: Some(0),
                timeout_secs: 10,
                include_task: false,
            },
        )
        .unwrap()
    });
    std::thread::sleep(Duration::from_millis(80));

    // Quiet post (no `--to`) MUST appear in `tail -f` while leaving `codex` parked.
    client
        .board_post(
            board.into(),
            BoardPostRequest {
                from: "human".into(),
                session_id: None,
                to: Vec::new(),
                reply_to: None,
                refs: Vec::new(),
                summary: "Quiet observation".into(),
                body: "Visible in tail -f without waking agents.".into(),
            },
        )
        .unwrap();
    let mut saw_quiet = false;
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(line) = tail.lines.recv_timeout(Duration::from_millis(500))
            && line.contains("Quiet observation")
        {
            saw_quiet = true;
            break;
        }
    }
    assert!(saw_quiet, "tail -f must receive quiet posts without --to");
    assert!(
        !agent_wait.is_finished(),
        "quiet post must not wake parked named agent waiter"
    );

    // Finish cleanly via Done.
    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::Done,
                actor: "human".into(),
                session_id: None,
                reason: None,
            },
        )
        .unwrap();
    let _ = agent_wait.join().unwrap();
    let _ = tail.finish();
}

#[test]
fn board_p1_2_pty_identity_lock_and_destructive_ops_denied() {
    use retty_daemon::{BoardControlAction, BoardControlOp, BoardPostRequest, BoardTaskOp};
    let d = Daemon::start();
    let board = "ws-p12-lock";
    let mut client = d.client();
    let mut sp = spec(d._dir.path());
    sp.env.extend([
        ("RETTY_WORKSPACE_ID".into(), board.into()),
        ("RETTY_HANDLE".into(), "codex".into()),
        ("RETTY_HANDLE_MANUAL".into(), "1".into()),
    ]);
    let s = client.create(sp).unwrap();

    // Human creates a locked task and an archive so archive --list can be tested.
    client
        .board_task(
            board.into(),
            BoardTaskOp {
                to: Vec::new(),
                remove: false,
                body: Some("Locked human task".into()),
                actor: "human".into(),
                session_id: None,
                expect_rev: None,
                lock: Some(true),
                force: false,
            },
        )
        .unwrap();
    let arch_id = client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::Archive {
                    label: Some("keep".into()),
                    keep_locked: true,
                },
                actor: "human".into(),
                session_id: None,
                reason: None,
            },
        )
        .unwrap()
        .archived_id
        .unwrap();
    let posted = client
        .board_post(
            board.into(),
            BoardPostRequest {
                from: "human".into(),
                session_id: None,
                to: vec!["codex".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "Do not delete".into(),
                body: "Body".into(),
            },
        )
        .unwrap();

    // Server-side: spoofing --from with real session_id fails with PermissionDenied.
    let spoof_err = client
        .board_post(
            board.into(),
            BoardPostRequest {
                from: "human".into(),
                session_id: Some(s.id.to_string()),
                to: vec!["codex".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "Spoof".into(),
                body: String::new(),
            },
        )
        .unwrap_err();
    assert_eq!(spoof_err.kind(), std::io::ErrorKind::PermissionDenied);

    // Server-side: matching handle (case-insensitive) succeeds.
    client
        .board_post(
            board.into(),
            BoardPostRequest {
                from: "CODEX".into(),
                session_id: Some(s.id.to_string()),
                to: vec!["human".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "Authentic".into(),
                body: String::new(),
            },
        )
        .unwrap();

    // Server-side: destructive ops with session_id fail with PermissionDenied.
    for action in [
        BoardControlAction::Clear { keep_locked: false },
        BoardControlAction::DeleteMessage {
            seq: posted.message.seq,
        },
        BoardControlAction::Archive {
            label: None,
            keep_locked: false,
        },
        BoardControlAction::DeleteArchive {
            archive: arch_id.clone(),
        },
    ] {
        let err = client
            .board_control(
                board.into(),
                BoardControlOp {
                    action,
                    actor: "codex".into(),
                    session_id: Some(s.id.to_string()),
                    reason: None,
                },
            )
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    // Wave 3A Desktop compat: SetHandle with actor="human" + session_id=Some(...) still works.
    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::SetHandle {
                    target_session_id: s.id.to_string(),
                    handle: "codex-renamed".into(),
                },
                actor: "human".into(),
                session_id: Some(s.id.to_string()),
                reason: None,
            },
        )
        .unwrap();

    // CLI fast-fail with RETTY_SESSION_ID set: --from spoof and clear/delete/archive/--force fail.
    let pty_cli = |args: &[&str]| {
        daemon_cmd(&d)
            .env("RETTY_WORKSPACE_ID", board)
            .env("RETTY_SESSION_ID", s.id.to_string())
            .arg("board")
            .args(args)
            .output()
            .unwrap()
    };
    for bad in [
        &["post", "--from", "human", "--body", "spoof"][..],
        &["clear"][..],
        &["delete", "1"][..],
        &["archive"][..],
        &["archive", "--delete", &arch_id][..],
        &["task", "--force", "override"][..],
        &["task", "--unlock"][..],
    ] {
        let out = pty_cli(bad);
        assert!(
            !out.status.success(),
            "PTY CLI must reject {bad:?}: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    // Read-only `archive --list` still succeeds inside a PTY!
    let list_out = pty_cli(&["archive", "--list", "--json"]);
    assert!(
        list_out.status.success(),
        "{}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    client.close(s.id).unwrap();
}

#[test]
fn board_p1_3_streaming_watch_deltas_and_p0_1_summary_zero_chatter_and_p2_1_scope() {
    use retty_daemon::{
        BoardControlAction, BoardControlOp, BoardLifecycle, BoardMember, BoardPostRequest,
        BoardStreamEvent, BoardTaskOp, BoardWaitRequest,
    };

    // Fast unpicked escalation timer for deterministic testing (150ms).
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let srv_sock = socket.clone();
    // SAFETY: test runs in-process daemon? No, spawn child daemon via CLI with RETTY_BOARD_UNPICKED_MS=150!
    let mut daemon_proc = Command::new(env!("CARGO_BIN_EXE_retty-daemon"))
        .env("RETTY_BOARD_UNPICKED_MS", "150")
        .arg("--socket")
        .arg(&srv_sock)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while Client::connect(&socket).is_err() {
        assert!(Instant::now() < deadline, "daemon did not start");
        std::thread::sleep(Duration::from_millis(15));
    }

    let mut client = Client::connect(&socket).unwrap();
    let board = "ws-stream";
    let mut sp_a = spec(dir.path());
    sp_a.env.extend([
        ("RETTY_WORKSPACE_ID".into(), board.into()),
        ("RETTY_HANDLE".into(), "alpha".into()),
        ("RETTY_HANDLE_MANUAL".into(), "1".into()),
    ]);
    let mut sp_b = spec(dir.path());
    sp_b.env.extend([
        ("RETTY_WORKSPACE_ID".into(), board.into()),
        ("RETTY_HANDLE".into(), "beta".into()),
        ("RETTY_HANDLE_MANUAL".into(), "1".into()),
    ]);
    let sa = client.create(sp_a).unwrap();
    let sb = client.create(sp_b).unwrap();

    // Open host-level BoardWatchSummary and receive initial snapshot.
    let mut summary_sub = Client::board_watch_summary(&socket).unwrap();
    let summary_stop = summary_sub.shutdown_handle().unwrap();
    let (sum_tx, sum_rx) = mpsc::channel();
    let sum_thread = std::thread::spawn(move || {
        while let Ok(entries) = summary_sub.recv() {
            if sum_tx.send(entries).is_err() {
                break;
            }
        }
    });
    let initial_sum = sum_rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(initial_sum.len(), 1);
    assert_eq!(initial_sum[0].board_id, board);
    assert_eq!(initial_sum[0].human_unread, 0);
    assert_eq!(initial_sum[0].unpicked_count, 0);
    assert_eq!(initial_sum[0].active_members, 2);

    // Open persistent streaming BoardWatchStream on `board`.
    let snap = client.board_show(board.into(), None, false, false).unwrap();
    let mut stream_sub =
        Client::board_watch_stream(&socket, board.into(), snap.live_revision).unwrap();
    let stream_stop = stream_sub.shutdown_handle().unwrap();
    let (ev_tx, ev_rx) = mpsc::channel();
    let ev_thread = std::thread::spawn(move || {
        while let Ok(ev) = stream_sub.recv() {
            if ev_tx.send(ev).is_err() {
                break;
            }
        }
    });

    // P2-1: `board status --scope` populates scope + git branch + cwd on BoardMember and emits Members delta.
    let repo_dir = dir.path().join("fake-repo");
    std::fs::create_dir_all(repo_dir.join(".git")).unwrap();
    std::fs::write(repo_dir.join(".git/HEAD"), "ref: refs/heads/wave-3a-test\n").unwrap();
    let st_out = Command::new(env!("CARGO_BIN_EXE_retty-daemon"))
        .current_dir(&repo_dir)
        .env("RETTY_WORKSPACE_ID", board)
        .env("RETTY_SESSION_ID", sa.id.to_string())
        .arg("--socket")
        .arg(&socket)
        .args([
            "board",
            "status",
            "--agent",
            "Alpha Agent",
            "--task",
            "Implement streaming",
            "--scope",
            "daemon/src/board.rs",
            "--state",
            "working",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        st_out.status.success(),
        "{}",
        String::from_utf8_lossy(&st_out.stderr)
    );
    let reported_member: BoardMember = serde_json::from_slice(&st_out.stdout).unwrap();
    assert_eq!(
        reported_member.scope.as_deref(),
        Some("daemon/src/board.rs")
    );
    assert_eq!(reported_member.branch.as_deref(), Some("wave-3a-test"));
    assert!(reported_member.cwd.is_some());

    let ev_members = ev_rx.recv_timeout(TIMEOUT).unwrap();
    match ev_members.event {
        BoardStreamEvent::Members(members) => {
            let alpha = members.iter().find(|m| m.handle == "alpha").unwrap();
            assert_eq!(alpha.scope.as_deref(), Some("daemon/src/board.rs"));
            assert_eq!(alpha.branch.as_deref(), Some("wave-3a-test"));
            assert!(alpha.cwd.is_some());
        }
        other => panic!("expected Members delta, got {other:?}"),
    }

    // Park beta on `board wait` so agent-to-agent chatter is picked up immediately.
    let wait_sock = socket.clone();
    let beta_wait = std::thread::spawn(move || {
        let mut c = Client::connect(&wait_sock).unwrap();
        c.board_wait_for_session(
            board.into(),
            BoardWaitRequest {
                recipient: "beta".into(),
                epoch: None,
                after: None,
                timeout_secs: 5,
                include_task: false,
            },
            Some(sb.id),
        )
        .unwrap()
    });
    // Wait for Members event showing beta waiting.
    let ev_beta_wait = ev_rx.recv_timeout(TIMEOUT).unwrap();
    assert!(matches!(ev_beta_wait.event, BoardStreamEvent::Members(_)));

    // Agent-to-agent chatter (`alpha -> beta`) must produce ZERO summary traffic on BoardWatchSummary,
    // while streaming incremental MessageAppended + Receipts on BoardWatchStream!
    let p_agent = client
        .board_post(
            board.into(),
            BoardPostRequest {
                from: "alpha".into(),
                session_id: Some(sa.id.to_string()),
                to: vec!["beta".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "Agent chatter".into(),
                body: "Beta is listening.".into(),
            },
        )
        .unwrap();
    assert!(p_agent.not_waiting_recipients.is_empty());
    let _ = beta_wait.join().unwrap();

    // Drain incremental events on BoardWatchStream: MessageAppended + Receipts (+ Members when beta exits wait).
    let mut saw_append = false;
    let mut saw_receipt = false;
    for _ in 0..3 {
        let ev = ev_rx.recv_timeout(TIMEOUT).unwrap();
        match ev.event {
            BoardStreamEvent::MessageAppended(m) if m.seq == p_agent.message.seq => {
                saw_append = true;
            }
            BoardStreamEvent::Receipts(r)
                if r.iter().any(|(seq, _, _)| *seq == p_agent.message.seq) =>
            {
                saw_receipt = true;
            }
            BoardStreamEvent::Members(_) => {}
            other => panic!("unexpected event during chatter: {other:?}"),
        }
    }
    assert!(saw_append && saw_receipt);

    // Verify BoardWatchSummary received ZERO frames from agent-to-agent chatter!
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        sum_rx.try_recv().is_err(),
        "agent-to-agent chatter must emit zero frames on BoardWatchSummary"
    );

    // P1-3 incremental TaskUpdated + LifecycleChanged + MessageDeleted deltas on the SAME stream!
    client
        .board_task(
            board.into(),
            BoardTaskOp {
                to: Vec::new(),
                remove: false,
                body: Some("Streamed task".into()),
                actor: "human".into(),
                session_id: None,
                expect_rev: None,
                lock: None,
                force: false,
            },
        )
        .unwrap();
    let ev_task = ev_rx.recv_timeout(TIMEOUT).unwrap();
    assert!(matches!(
        ev_task.event,
        BoardStreamEvent::TaskUpdated { task: Some(ref t), .. } if t.body == "Streamed task"
    ));

    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::Pause,
                actor: "human".into(),
                session_id: None,
                reason: None,
            },
        )
        .unwrap();
    assert!(matches!(
        ev_rx.recv_timeout(TIMEOUT).unwrap().event,
        BoardStreamEvent::LifecycleChanged(BoardLifecycle::Paused)
    ));
    let paused_sum = sum_rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(paused_sum[0].lifecycle, BoardLifecycle::Paused);

    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::Resume,
                actor: "human".into(),
                session_id: None,
                reason: None,
            },
        )
        .unwrap();
    assert!(matches!(
        ev_rx.recv_timeout(TIMEOUT).unwrap().event,
        BoardStreamEvent::LifecycleChanged(BoardLifecycle::Active)
    ));
    let active_sum = sum_rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(active_sum[0].lifecycle, BoardLifecycle::Active);

    // `@human` mention immediately pushes human_unread=1 on BoardWatchSummary.
    let p_human = client
        .board_post(
            board.into(),
            BoardPostRequest {
                from: "alpha".into(),
                session_id: Some(sa.id.to_string()),
                to: vec!["human".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "Need human approval".into(),
                body: "Please review.".into(),
            },
        )
        .unwrap();
    assert!(matches!(
        ev_rx.recv_timeout(TIMEOUT).unwrap().event,
        BoardStreamEvent::MessageAppended(ref m) if m.seq == p_human.message.seq
    ));
    let human_sum = sum_rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(human_sum[0].human_unread, 1);
    assert_eq!(human_sum[0].latest_human_seq, p_human.message.seq);

    // Human ack drops human_unread back to 0 on BoardWatchSummary.
    client
        .board_ack(board.into(), "human".into(), 0, vec![p_human.message.seq])
        .unwrap();
    assert!(matches!(
        ev_rx.recv_timeout(TIMEOUT).unwrap().event,
        BoardStreamEvent::Receipts(_)
    ));
    let acked_sum = sum_rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(acked_sum[0].human_unread, 0);

    // P0-2 unpicked escalation: beta is NOT waiting -> after 150ms, unpicked_count becomes 1 on BoardWatchSummary!
    let p_unpicked = client
        .board_post(
            board.into(),
            BoardPostRequest {
                from: "alpha".into(),
                session_id: Some(sa.id.to_string()),
                to: vec!["beta".into()],
                reply_to: None,
                refs: Vec::new(),
                summary: "Wake up beta".into(),
                body: "Unpicked escalation test.".into(),
            },
        )
        .unwrap();
    assert_eq!(p_unpicked.not_waiting_recipients, vec!["beta"]);
    assert!(matches!(
        ev_rx.recv_timeout(TIMEOUT).unwrap().event,
        BoardStreamEvent::MessageAppended(ref m) if m.seq == p_unpicked.message.seq
    ));
    let esc_sum = sum_rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(esc_sum[0].unpicked_count, 1);

    // Deleting the unpicked message emits MessageDeleted delta AND clears unpicked_count on BoardWatchSummary!
    client
        .board_control(
            board.into(),
            BoardControlOp {
                action: BoardControlAction::DeleteMessage {
                    seq: p_unpicked.message.seq,
                },
                actor: "human".into(),
                session_id: None,
                reason: None,
            },
        )
        .unwrap();
    assert!(matches!(
        ev_rx.recv_timeout(TIMEOUT).unwrap().event,
        BoardStreamEvent::MessageDeleted(seq) if seq == p_unpicked.message.seq
    ));
    let cleared_sum = sum_rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(cleared_sum[0].unpicked_count, 0);

    // Cleanup
    stream_stop.shutdown().unwrap();
    summary_stop.shutdown().unwrap();
    let _ = ev_thread.join();
    let _ = sum_thread.join();
    client.close(sa.id).unwrap();
    client.close(sb.id).unwrap();
    let _ = client.shutdown(true);
    let _ = daemon_proc.wait();
}
