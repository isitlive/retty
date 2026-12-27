//! Architecture purity, single-writer persistence, modal isolation, and real daemon contracts.

use super::*;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TermFrame {
    alive: bool,
    instance: u64,
    input_version: u64,
}

fn term_frame(state: &AppState, id: usize) -> TermFrame {
    let s = state.session(id).expect("terminal must exist");
    TermFrame {
        alive: s.alive(),
        instance: s.instance(),
        input_version: s.input_version(),
    }
}

fn strip_cfg_test_tail(source: &str) -> &str {
    for (idx, _) in source.match_indices("\n#[cfg(test)]") {
        let tail = &source[idx + 1..];
        if tail.starts_with("#[cfg(test)]\nmod tests")
            || tail.starts_with("#[cfg(test)]\r\nmod tests")
            || tail.starts_with("#[cfg(test)]\npub")
        {
            return &source[..idx];
        }
    }
    source
}

fn non_comment_code_lines(source: &str) -> Vec<(usize, &str)> {
    source
        .lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let trimmed = line.trim();
            (!trimmed.starts_with("//")).then_some((i + 1, line))
        })
        .collect()
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn architecture_purity_single_writer_and_zero_vendor_guardrails() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    // 1. `retty-core` (`core/src/`): strictly zero I/O, zero threads, zero wall clock, zero UI/daemon.
    let mut core_files = Vec::new();
    collect_rs_files(&root.join("core/src"), &mut core_files);
    assert!(!core_files.is_empty());
    let core_forbidden = [
        "std::fs",
        "std::{fs",
        "std::net",
        "std::process",
        "std::thread",
        "Instant::now",
        "SystemTime::now",
        "std::time::Instant",
        "std::time::SystemTime",
        "tokio::",
        "rune::",
        "portable_pty::",
        "retty_daemon::",
    ];
    for file in &core_files {
        if file.file_name().and_then(|n| n.to_str()) == Some("contracts.rs") {
            continue;
        }
        let rel = file.strip_prefix(root).unwrap().to_string_lossy();
        let raw = std::fs::read_to_string(file).unwrap();
        for (line_no, line) in non_comment_code_lines(strip_cfg_test_tail(&raw)) {
            for forbidden in core_forbidden {
                assert!(
                    !line.contains(forbidden),
                    "[CORE-PURITY FAIL] {rel}:{line_no}: forbidden `{forbidden}` in `{}`",
                    line.trim()
                );
            }
        }
    }

    // 2. Rune UI (`src/ui/`): zero direct disk/network/daemon I/O or thread spawning.
    let mut ui_files = Vec::new();
    collect_rs_files(&root.join("src/ui"), &mut ui_files);
    assert!(!ui_files.is_empty());
    let ui_forbidden = [
        "std::fs::write",
        "std::fs::remove_file",
        "std::fs::OpenOptions",
        "std::net::",
        "std::process::Command",
        "std::thread::spawn",
        "retty_daemon::Client",
    ];
    for file in &ui_files {
        let rel = file.strip_prefix(root).unwrap().to_string_lossy();
        let raw = std::fs::read_to_string(file).unwrap();
        for (line_no, line) in non_comment_code_lines(strip_cfg_test_tail(&raw)) {
            for forbidden in ui_forbidden {
                assert!(
                    !line.contains(forbidden),
                    "[UI-PURITY FAIL] {rel}:{line_no}: forbidden `{forbidden}` in `{}`",
                    line.trim()
                );
            }
        }
    }

    // 3. DeskDB single-writer discipline.
    let mut src_files = Vec::new();
    collect_rs_files(&root.join("src"), &mut src_files);
    for file in &src_files {
        let rel = file
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel.starts_with("src/tests/") || rel == "src/tests.rs" || rel == "src/inbox/tests.rs" {
            continue;
        }
        let raw = std::fs::read_to_string(file).unwrap();
        for (line_no, line) in non_comment_code_lines(strip_cfg_test_tail(&raw)) {
            assert!(
                !((line.contains("\"config.json\"") || line.contains("\"state.json\""))
                    && rel != "src/storage.rs"),
                "[SINGLE-WRITER FAIL] {rel}:{line_no}: config.json/state.json outside src/storage.rs"
            );
            assert!(
                !(line.contains("\"sent.json\"")
                    && rel != "src/inbox/outgoing.rs"
                    && rel != "src/inbox/changes.rs"),
                "[SINGLE-WRITER FAIL] {rel}:{line_no}: sent.json outside inbox single writers"
            );
            assert!(
                !(line.contains("\"receipt.json\"") && rel != "src/inbox/disk.rs"),
                "[SINGLE-WRITER FAIL] {rel}:{line_no}: receipt.json outside src/inbox/disk.rs"
            );
            assert!(
                !(line.contains("write_json(")
                    && rel != "src/config.rs"
                    && rel != "src/inbox/changes.rs"),
                "[SINGLE-WRITER FAIL] {rel}:{line_no}: unregistered write_json( caller"
            );
        }
    }

    // 4. Daemon zero-vendor guardrail and DaemonDB single-writer discipline.
    let mut daemon_files = Vec::new();
    collect_rs_files(&root.join("daemon/src"), &mut daemon_files);
    let daemon_forbidden = [
        "ANTIGRAVITY_",
        "CLAUDE_CODE_",
        "CODEX_SUBAGENT",
        "SYSTEM_MESSAGE",
        "inspect_transcript_role",
        "transcript_role_from_hook",
        "is_subagent_transcript_step0",
        "\"agents.json\"",
        "\"PREFS.md\"",
    ];
    for file in &daemon_files {
        let rel = file
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let raw = std::fs::read_to_string(file).unwrap();
        for (line_no, line) in non_comment_code_lines(strip_cfg_test_tail(&raw)) {
            for forbidden in daemon_forbidden {
                assert!(
                    !line.contains(forbidden),
                    "[DAEMON-GUARDRAIL FAIL] {rel}:{line_no}: forbidden `{forbidden}`"
                );
            }
            assert!(
                !(line.contains("\"note.json\"") && rel != "daemon/src/notes.rs"),
                "[SINGLE-WRITER FAIL] {rel}:{line_no}: note.json outside daemon/src/notes.rs"
            );
            assert!(
                !(line.contains("\"transfer.json\"") && rel != "daemon/src/transfer.rs"),
                "[SINGLE-WRITER FAIL] {rel}:{line_no}: transfer.json outside daemon/src/transfer.rs"
            );
        }
    }
}

#[test]
fn corrupted_config_json_stays_untouched_on_disk() {
    let broken_dir = tempfile::tempdir().unwrap();
    let corrupt_config_bytes = b"{ this is intentionally malformed config json";
    let config_path = broken_dir.path().join("config.json");
    std::fs::write(&config_path, corrupt_config_bytes).unwrap();

    {
        let mut state = AppState::open(broken_dir.path().to_path_buf(), || Ok(None));
        assert!(state.notice.as_ref().is_some_and(|n| n.warning));
        state.config.notify_hud = !state.config.notify_hud;
        state.sync_notify_policy();
        let mut rt = runtime(state);
        rt.frame(0.0);
        rt.frame(0.2);
    }
    assert_eq!(std::fs::read(&config_path).unwrap(), corrupt_config_bytes);
}

#[test]
fn workspace_modal_and_stacked_overlays_enforce_zero_pty_leakage() {
    let mut state = state_with_terminal();
    let t1 = state.focused_id().unwrap();
    state.add_terminal();
    let t2 = state.focused_id().unwrap();
    state.activate_terminal(t1);
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.frame(0.2);

    // Stacked: Search + ToolsDrawer + ConfirmClose block typing/pasting and unwind top-down.
    rt.update(|s, tx| s.open_search(tx));
    rt.state.toggle_tools();
    rt.state.closing = crate::manage::CloseRequest::new(&rt.state, t1);
    rt.frame(0.1);
    assert!(rt.state.has_blocking_overlay());
    assert!(!rt.state.can_paste(t1));

    let t1_before = term_frame(&rt.state, t1);
    let t2_before = term_frame(&rt.state, t2);
    rt.key(KeyEvent::from(Key::Text("a".into())));
    rt.paste("echo MUST_NOT_LEAK\nline2\n");
    rt.frame(0.1);
    assert_eq!(term_frame(&rt.state, t1), t1_before);
    assert_eq!(term_frame(&rt.state, t2), t2_before);

    let mut unwind_steps = 0usize;
    while rt.state.has_blocking_overlay() {
        unwind_steps += 1;
        assert!(unwind_steps <= 6, "stacked overlays failed to unwind");
        rt.key(KeyEvent::from(Key::Escape));
        rt.frame(0.1);
        assert_eq!(term_frame(&rt.state, t1), t1_before);
        assert_eq!(term_frame(&rt.state, t2), t2_before);
    }
    assert!(unwind_steps >= 2);
}

#[cfg(unix)]
#[test]
fn shell_daemon_osc_quarantine_upgrade_generation_and_canvas_isolation() {
    use crate::core::host_lifecycle::{HostEvent, HostIdentity};
    use crate::core::notify::{AlertKind, SessionActivity};

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("daemon.sock");
    let srv_sock = sock.clone();
    let mut server = Some(std::thread::spawn(move || {
        let _ = retty_daemon::run_blocking(&srv_sock);
    }));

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
    rt.frame(0.3);

    let s1 = rt.state.session(t1).unwrap().daemon_id().unwrap();
    let s2 = rt.state.session(t2).unwrap().daemon_id().unwrap();
    let mut client = retty_daemon::Client::connect(&sock).unwrap();

    // 1. Real PTY OSC 9;4 Working -> Blocked + hostile OSC 777/9 quarantine.
    client.input(s2, b"printf '\\033]9;4;1;45\\007'\r").unwrap();
    assert!(wait(&mut rt, |s| s.session_activity(t2)
        == SessionActivity::Working));
    client
        .input(
            s2,
            b"printf '\\033]9;4;4;45\\007\\007\\033]777;notify;EVIL_TITLE;EVIL_BODY\\007\\033]9;EVIL_OSC9\\007'\r",
        )
        .unwrap();
    assert!(wait(&mut rt, |s| {
        s.notify_core
            .active_alerts()
            .iter()
            .any(|a| a.session_id == t2 && a.kind == AlertKind::Blocked)
    }));
    for alert in rt.state.notify_core.active_alerts() {
        let serialized = format!("{} {}", alert.machine_name, alert.tab_title);
        for forbidden in ["EVIL_TITLE", "EVIL_BODY", "EVIL_OSC9"] {
            assert!(!serialized.contains(forbidden));
        }
    }

    // 2. Stateless Canvas note targets ONLY s1 without polluting sibling s2.
    retty_daemon::Client::post_note(&sock, "Arch".into(), Some(s1), "# Report", &mut []).unwrap();
    assert!(wait(&mut rt, |s| {
        s.scratchpad
            .canvas(t1)
            .active()
            .is_some_and(|a| a.title == "Arch")
    }));
    assert!(rt.state.scratchpad.canvas(t2).artifacts.is_empty());

    // 3. Same-socket daemon restart advances HostLifecycleCore generation and restores Notes watch.
    let local_host = rt
        .state
        .config
        .machines
        .iter()
        .find(|m| m.is_local())
        .unwrap()
        .id
        .clone();
    let gen_v1 = rt
        .state
        .host_lifecycle
        .generation(&local_host)
        .unwrap()
        .generation;
    client.shutdown(true).unwrap();
    let _ = server.take().unwrap().join();
    let srv_sock_2 = sock.clone();
    let server2 = std::thread::spawn(move || {
        let _ = retty_daemon::run_blocking(&srv_sock_2);
    });
    let mut client2 = loop {
        if let Ok(c) = retty_daemon::Client::connect(&sock) {
            break c;
        }
        thread::sleep(Duration::from_millis(15));
    };
    let info_v2 = client2.hello().unwrap();
    rt.state.apply_host_lifecycle(HostEvent::DaemonUpgraded {
        host: local_host.clone(),
        machine_name: "Local".into(),
        identity: HostIdentity {
            socket: sock.clone(),
            daemon_pid: Some(info_v2.pid),
            daemon_protocol: Some(info_v2.protocol),
            daemon_build: Some(format!("{}+upgraded", info_v2.build)),
        },
    });
    assert!(
        rt.state
            .host_lifecycle
            .generation(&local_host)
            .unwrap()
            .generation
            > gen_v1
    );
    retty_daemon::Client::post_note(&sock, "Post-Upgrade".into(), None, "after restart", &mut [])
        .unwrap();
    assert!(wait(&mut rt, |s| {
        s.focused_id().is_some_and(|id| {
            s.scratchpad
                .canvas(id)
                .artifacts
                .iter()
                .any(|a| a.title == "Post-Upgrade")
        })
    }));
    let _ = client2.shutdown(true);
    let _ = server2.join();
}
