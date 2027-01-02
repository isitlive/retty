//! Single multiplexed framed host connection (`Request::Mux`).
//!
//! Collapses per-tab sockets & threads from `4 threads + 3 sockets / tab` down to
//! `2 threads + 1 socket / host` while carrying binary dirty-row `ViewportGrid` frames
//! and `0x82` raw binary input directly from `pty-holder`.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::time::{Duration, Instant};

use retty_daemon::{Frame, MuxEvent, SessionId, SessionInfo, Size, Status};

struct MuxStreamWriter {
    stream: UnixStream,
    p24: bool,
}

impl MuxStreamWriter {
    fn subscribe(&mut self, id: SessionId, interval_ms: Option<u64>) -> io::Result<()> {
        Frame::write_mux_subscribe(&mut self.stream, id, interval_ms)
    }

    fn unsubscribe(&mut self, id: SessionId) -> io::Result<()> {
        Frame::write_mux_unsubscribe(&mut self.stream, id)
    }

    fn credit(&mut self, id: SessionId) -> io::Result<()> {
        Frame::write_mux_credit(&mut self.stream, id, self.p24)
    }

    fn set_interval(&mut self, id: SessionId, interval: Duration) -> io::Result<()> {
        let ms = interval.as_millis().try_into().unwrap_or(u64::MAX);
        Frame::write_mux_interval(&mut self.stream, id, ms)
    }

    fn input(&mut self, id: SessionId, bytes: &[u8]) -> io::Result<()> {
        Frame::write_mux_input(&mut self.stream, id, bytes)
    }

    fn resize(&mut self, id: SessionId, size: Size) -> io::Result<()> {
        Frame::write_mux_resize(&mut self.stream, id, size)
    }

    fn set_palette(&mut self, id: SessionId, colors: crate::queries::Colors) -> io::Result<()> {
        Frame::write_mux_palette(&mut self.stream, id, colors)
    }

    fn clear_history(&mut self, id: SessionId) -> io::Result<()> {
        Frame::write_mux_clear_history(&mut self.stream, id)
    }

    fn close(&mut self, id: SessionId) -> io::Result<()> {
        Frame::write_mux_close(&mut self.stream, id)
    }

    fn shutdown(&self) -> io::Result<()> {
        self.stream.shutdown(Shutdown::Both)
    }

    fn shutdown_write(&self) -> io::Result<()> {
        self.stream.shutdown(Shutdown::Write)
    }
}

struct MuxStreamReader {
    stream: UnixStream,
    cache: HashMap<SessionId, Frame>,
}

impl MuxStreamReader {
    fn recv(&mut self) -> io::Result<MuxEvent> {
        Frame::read_mux_event(&mut self.stream, &mut self.cache, true)
    }
}

use super::{DaemonMailbox, DaemonSession, SessionTransport, SharedPacing, ended_status};
use crate::terminal::SharedWaker;

static NEXT_SUB_ID: AtomicU64 = AtomicU64::new(1);

fn next_sub_id() -> u64 {
    NEXT_SUB_ID.fetch_add(1, Ordering::Relaxed)
}

pub(super) enum MuxCmd {
    Subscribe {
        id: SessionId,
    },
    Unsubscribe {
        id: SessionId,
        sub_id: u64,
    },
    Credit {
        id: SessionId,
    },
    Interval {
        id: SessionId,
        duration: Duration,
    },
    Input {
        id: SessionId,
        sub_id: u64,
        bytes: Vec<u8>,
    },
    Resize {
        id: SessionId,
        sub_id: u64,
        size: Size,
    },
    Palette {
        id: SessionId,
        sub_id: u64,
        colors: crate::queries::Colors,
    },
    Clear {
        id: SessionId,
        sub_id: u64,
    },
    Close {
        id: SessionId,
        sub_id: u64,
    },
}

struct MuxSlot {
    sub_id: u64,
    mailbox: Arc<DaemonMailbox>,
    pacing: SharedPacing,
    waker: SharedWaker,
    _lease: Box<dyn Any + Send>,
}

struct MuxSessionEntry {
    slots: Vec<MuxSlot>,
    ack_owners: VecDeque<(u64, Option<Instant>)>,
    last_status: Status,
}

struct HostMux {
    socket: PathBuf,
    alive: AtomicBool,
    tx: mpsc::Sender<MuxCmd>,
    sessions: Mutex<HashMap<SessionId, MuxSessionEntry>>,
}

static MUX_POOL: OnceLock<Mutex<HashMap<PathBuf, Weak<HostMux>>>> = OnceLock::new();

fn pool() -> &'static Mutex<HashMap<PathBuf, Weak<HostMux>>> {
    MUX_POOL.get_or_init(Default::default)
}

fn remove_from_pool(mux: &Arc<HostMux>) {
    let mut map = pool().lock().unwrap_or_else(|e| e.into_inner());
    if map
        .get(&mux.socket)
        .is_some_and(|w| w.as_ptr() == Arc::as_ptr(mux))
    {
        map.remove(&mux.socket);
    }
}

fn build_session(
    socket: &Path,
    info: &SessionInfo,
    waker: SharedWaker,
    mailbox: Arc<DaemonMailbox>,
    pacing: SharedPacing,
    tx: mpsc::Sender<MuxCmd>,
    sub_id: u64,
) -> DaemonSession {
    DaemonSession {
        modern: info.capabilities.logical_history,
        capabilities: info.capabilities,
        network: info.network.clone(),
        palette: None,
        id: info.id,
        socket: socket.to_path_buf(),
        transport: SessionTransport::Mux { tx, sub_id },
        mailbox,
        pacing: Some(pacing),
        viewport: None,
        waker,
    }
}

fn take_slot(
    sessions: &mut HashMap<SessionId, MuxSessionEntry>,
    id: SessionId,
    sub_id: u64,
) -> Option<MuxSlot> {
    let entry = sessions.get_mut(&id)?;
    let pos = entry.slots.iter().position(|s| s.sub_id == sub_id)?;
    let slot = entry.slots.remove(pos);
    if entry.slots.is_empty() {
        sessions.remove(&id);
    }
    Some(slot)
}

fn try_attach_existing(
    mux: &Arc<HostMux>,
    info: &SessionInfo,
    waker: &SharedWaker,
    lease: Box<dyn Any + Send>,
) -> Result<DaemonSession, Box<dyn Any + Send>> {
    if !mux.alive.load(Ordering::Acquire) {
        return Err(lease);
    }
    let id = info.id;
    let sub_id = next_sub_id();
    let mailbox = Arc::new(DaemonMailbox::default());
    let pacing = SharedPacing::new_mux(id, mux.tx.clone(), Instant::now());
    let slot = MuxSlot {
        sub_id,
        mailbox: Arc::clone(&mailbox),
        pacing: pacing.clone(),
        waker: Arc::clone(waker),
        _lease: lease,
    };
    {
        let mut sessions = mux.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if !mux.alive.load(Ordering::Acquire) {
            return Err(slot._lease);
        }
        sessions
            .entry(id)
            .or_insert_with(|| MuxSessionEntry {
                slots: Vec::new(),
                ack_owners: VecDeque::new(),
                last_status: Status::Running,
            })
            .slots
            .push(slot);
    }
    if mux.tx.send(MuxCmd::Subscribe { id }).is_err() {
        let mut sessions = mux.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let recovered = take_slot(&mut sessions, id, sub_id)
            .map(|s| s._lease)
            .unwrap_or_else(|| Box::new(()));
        return Err(recovered);
    }
    Ok(build_session(
        &mux.socket,
        info,
        Arc::clone(waker),
        mailbox,
        pacing,
        mux.tx.clone(),
        sub_id,
    ))
}

fn spawn_mux(
    socket: &Path,
    info: &SessionInfo,
    waker: SharedWaker,
    lease: Box<dyn Any + Send>,
) -> Result<DaemonSession, (io::Error, Box<dyn Any + Send>)> {
    let (writer_stream, reader_stream, p24) = match Frame::open_mux_v24(socket) {
        Ok(triple) => triple,
        Err(err) => return Err((err, lease)),
    };
    let mut writer = MuxStreamWriter {
        stream: writer_stream,
        p24,
    };
    let mut reader = MuxStreamReader {
        stream: reader_stream,
        cache: HashMap::new(),
    };
    let (tx, rx) = mpsc::channel::<MuxCmd>();
    let id = info.id;
    let sub_id = next_sub_id();
    let mailbox = Arc::new(DaemonMailbox::default());
    let pacing = SharedPacing::new_mux(id, tx.clone(), Instant::now());

    let mut initial_sessions = HashMap::new();
    initial_sessions.insert(
        id,
        MuxSessionEntry {
            slots: vec![MuxSlot {
                sub_id,
                mailbox: Arc::clone(&mailbox),
                pacing: pacing.clone(),
                waker: Arc::clone(&waker),
                _lease: lease,
            }],
            ack_owners: VecDeque::new(),
            last_status: Status::Running,
        },
    );

    let mux = Arc::new(HostMux {
        socket: socket.to_path_buf(),
        alive: AtomicBool::new(true),
        tx: tx.clone(),
        sessions: Mutex::new(initial_sessions),
    });

    // Writer thread: drains commands, coalesces Input chunks per subscriber, tracks ACK order.
    let tx_mux = Arc::clone(&mux);
    let tx_spawn = std::thread::Builder::new()
        .name("retty-mux-tx".into())
        .spawn(move || {
            let mut next = None;
            while let Some(cmd) = next.take().or_else(|| rx.recv().ok()) {
                let res = match cmd {
                    MuxCmd::Subscribe { id } => writer.subscribe(id, None),
                    MuxCmd::Unsubscribe { id, sub_id } => {
                        let (last_for_session, empty) = {
                            let mut sessions =
                                tx_mux.sessions.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = take_slot(&mut sessions, id, sub_id);
                            (!sessions.contains_key(&id), sessions.is_empty())
                        };
                        let r = if last_for_session {
                            writer.unsubscribe(id)
                        } else {
                            Ok(())
                        };
                        if empty {
                            tx_mux.alive.store(false, Ordering::Release);
                            remove_from_pool(&tx_mux);
                            // Half-close write side so preceding Close/Unsubscribe frames flush
                            // cleanly over SSH streamlocal before the socket is torn down.
                            let _ = writer.shutdown_write();
                            break;
                        }
                        r
                    }
                    MuxCmd::Credit { id } => writer.credit(id),
                    MuxCmd::Interval { id, duration } => writer.set_interval(id, duration),
                    MuxCmd::Input {
                        id,
                        sub_id,
                        mut bytes,
                    } => {
                        while bytes.len() < 65536
                            && let Ok(following) = rx.try_recv()
                        {
                            if let MuxCmd::Input {
                                id: fid,
                                sub_id: fsub,
                                bytes: ref more,
                            } = following
                                && fid == id
                                && fsub == sub_id
                            {
                                bytes.extend_from_slice(more);
                            } else {
                                next = Some(following);
                                break;
                            }
                        }
                        let pacing = {
                            let mut sessions =
                                tx_mux.sessions.lock().unwrap_or_else(|e| e.into_inner());
                            sessions.get_mut(&id).and_then(|entry| {
                                entry.ack_owners.push_back((sub_id, Some(Instant::now())));
                                entry
                                    .slots
                                    .iter()
                                    .find(|s| s.sub_id == sub_id)
                                    .map(|s| s.pacing.clone())
                            })
                        };
                        if let Some(pacing) = pacing {
                            pacing.input_started();
                        }
                        writer.input(id, &bytes)
                    }
                    MuxCmd::Resize {
                        id,
                        sub_id,
                        mut size,
                    } => {
                        while let Ok(following) = rx.try_recv() {
                            if let MuxCmd::Resize {
                                id: fid,
                                sub_id: fsub,
                                size: newer,
                            } = following
                                && fid == id
                                && fsub == sub_id
                            {
                                size = newer;
                            } else {
                                next = Some(following);
                                break;
                            }
                        }
                        if let Some(entry) = tx_mux
                            .sessions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get_mut(&id)
                        {
                            entry.ack_owners.push_back((sub_id, None));
                        }
                        writer.resize(id, size)
                    }
                    MuxCmd::Palette { id, sub_id, colors } => {
                        if let Some(entry) = tx_mux
                            .sessions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get_mut(&id)
                        {
                            entry.ack_owners.push_back((sub_id, None));
                        }
                        writer.set_palette(id, colors)
                    }
                    MuxCmd::Clear { id, sub_id } => {
                        if let Some(entry) = tx_mux
                            .sessions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get_mut(&id)
                        {
                            entry.ack_owners.push_back((sub_id, None));
                        }
                        writer.clear_history(id)
                    }
                    MuxCmd::Close { id, sub_id } => {
                        if let Some(entry) = tx_mux
                            .sessions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get_mut(&id)
                        {
                            entry.ack_owners.push_back((sub_id, None));
                        }
                        writer.close(id)
                    }
                };
                if res.is_err() {
                    tx_mux.alive.store(false, Ordering::Release);
                    remove_from_pool(&tx_mux);
                    let _ = writer.shutdown();
                    break;
                }
            }
        });
    if let Err(err) = tx_spawn {
        let mut sessions = mux.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let lease = take_slot(&mut sessions, id, sub_id)
            .map(|s| s._lease)
            .unwrap_or_else(|| Box::new(()));
        return Err((err, lease));
    }

    // Reader thread: dispatches frames/ACKs/endings to all subscribed slots.
    let rx_mux = Arc::clone(&mux);
    let rx_spawn = std::thread::Builder::new()
        .name("retty-mux-rx".into())
        .spawn(move || {
            let err = loop {
                match reader.recv() {
                    Ok(MuxEvent::Frame(frame)) => {
                        let frame = *frame;
                        let fid = frame.session.id;
                        let running = frame.session.status == Status::Running;
                        let incremental = frame.incremental;
                        let targets: Vec<_> = {
                            let mut sessions =
                                rx_mux.sessions.lock().unwrap_or_else(|e| e.into_inner());
                            sessions
                                .get_mut(&fid)
                                .map(|entry| {
                                    entry.last_status = frame.session.status.clone();
                                    entry
                                        .slots
                                        .iter()
                                        .map(|s| (Arc::clone(&s.mailbox), Arc::clone(&s.waker)))
                                        .collect()
                                })
                                .unwrap_or_default()
                        };
                        let mut any_ok = false;
                        if targets.len() == 1 {
                            let (mailbox, waker) = &targets[0];
                            let (ok, _) = mailbox.offer((frame, Instant::now()), incremental);
                            any_ok |= ok;
                            crate::terminal::wake(waker);
                        } else if !targets.is_empty() {
                            let now = Instant::now();
                            for (mailbox, waker) in &targets {
                                let (ok, _) = mailbox.offer((frame.clone(), now), incremental);
                                any_ok |= ok;
                                crate::terminal::wake(waker);
                            }
                        }
                        if any_ok && running {
                            let _ = rx_mux.tx.send(MuxCmd::Credit { id: fid });
                        }
                    }
                    Ok(MuxEvent::Ack { id, error }) => {
                        let mut to_close = Vec::new();
                        {
                            let mut sessions =
                                rx_mux.sessions.lock().unwrap_or_else(|e| e.into_inner());
                            let acked = sessions.get_mut(&id).and_then(|entry| {
                                let (sub_id, started) = entry.ack_owners.pop_front()?;
                                let pacing = started.and_then(|t| {
                                    entry
                                        .slots
                                        .iter()
                                        .find(|s| s.sub_id == sub_id)
                                        .map(|s| (s.pacing.clone(), t))
                                });
                                Some((sub_id, pacing, entry.last_status.clone()))
                            });
                            if let Some((sub_id, pacing, last_status)) = acked {
                                if let Some((p, started)) = pacing {
                                    p.input_acked(started.elapsed());
                                }
                                if let Some(err) = error {
                                    let status = ended_status(&last_status, &err);
                                    if err.kind() == io::ErrorKind::NotFound {
                                        if let Some(entry) = sessions.remove(&id) {
                                            for slot in entry.slots {
                                                to_close.push((slot, status.clone()));
                                            }
                                        }
                                    } else if let Some(slot) = take_slot(&mut sessions, id, sub_id)
                                    {
                                        to_close.push((slot, status));
                                    }
                                }
                            }
                        }
                        for (slot, status) in to_close {
                            slot.mailbox.close_with(Some(status));
                            crate::terminal::wake(&slot.waker);
                        }
                    }
                    Ok(MuxEvent::Ended { id, error }) => {
                        let removed = rx_mux
                            .sessions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        if let Some(entry) = removed {
                            let status = ended_status(&entry.last_status, &error);
                            for slot in entry.slots {
                                slot.mailbox.close_with(Some(status.clone()));
                                crate::terminal::wake(&slot.waker);
                            }
                        }
                    }
                    Err(err) => break err,
                }
            };
            rx_mux.alive.store(false, Ordering::Release);
            remove_from_pool(&rx_mux);
            let remaining: Vec<MuxSessionEntry> = rx_mux
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain()
                .map(|(_, e)| e)
                .collect();
            for entry in remaining {
                let status = ended_status(&entry.last_status, &err);
                for slot in entry.slots {
                    slot.mailbox.close_with(Some(status.clone()));
                    crate::terminal::wake(&slot.waker);
                }
            }
        });
    if let Err(err) = rx_spawn {
        mux.alive.store(false, Ordering::Release);
        let mut sessions = mux.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let lease = take_slot(&mut sessions, id, sub_id)
            .map(|s| s._lease)
            .unwrap_or_else(|| Box::new(()));
        return Err((err, lease));
    }

    if tx.send(MuxCmd::Subscribe { id }).is_err() {
        mux.alive.store(false, Ordering::Release);
        let mut sessions = mux.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let lease = take_slot(&mut sessions, id, sub_id)
            .map(|s| s._lease)
            .unwrap_or_else(|| Box::new(()));
        return Err((io::Error::from(io::ErrorKind::BrokenPipe), lease));
    }

    pool()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(socket.to_path_buf(), Arc::downgrade(&mux));

    Ok(build_session(
        socket, info, waker, mailbox, pacing, tx, sub_id,
    ))
}

/// Attaches `info.id` to the host's shared `HostMux` (starting one if needed).
/// On failure, returns the caller's `lease` intact so `open_guarded` can fall back cleanly.
pub(super) fn open_mux_session(
    socket: &Path,
    info: &SessionInfo,
    waker: SharedWaker,
    lease: Box<dyn Any + Send>,
) -> Result<DaemonSession, (io::Error, Box<dyn Any + Send>)> {
    let existing = pool()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(socket)
        .and_then(Weak::upgrade);
    let lease = if let Some(mux) = existing {
        match try_attach_existing(&mux, info, &waker, lease) {
            Ok(session) => return Ok(session),
            Err(recovered) => {
                remove_from_pool(&mux);
                recovered
            }
        }
    } else {
        lease
    };
    spawn_mux(socket, info, waker, lease)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    fn read_frame(stream: &mut std::os::unix::net::UnixStream) -> io::Result<(u8, Vec<u8>)> {
        let mut hdr = [0u8; 5];
        stream.read_exact(&mut hdr)?;
        let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body)?;
        Ok((hdr[0], body))
    }

    fn write_json_ack(stream: &mut std::os::unix::net::UnixStream) -> io::Result<()> {
        let body = br#""ack""#;
        let mut buf = Vec::with_capacity(5 + body.len());
        buf.push(1);
        buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
        buf.extend_from_slice(body);
        stream.write_all(&buf)
    }

    fn write_mux_ack(stream: &mut std::os::unix::net::UnixStream, id: SessionId) -> io::Result<()> {
        let mut buf = Vec::with_capacity(25);
        buf.push(0x84);
        buf.extend_from_slice(&20u32.to_be_bytes());
        buf.extend_from_slice(id.as_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        stream.write_all(&buf)
    }

    #[test]
    fn duplicate_attach_and_drop_keeps_original_mux_session_alive() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let id = SessionId::new_v4();
        let unsubscribed = Arc::new(AtomicBool::new(false));
        let echoed_after_drop = Arc::new(AtomicBool::new(false));
        let unsub_flag = Arc::clone(&unsubscribed);
        let echo_flag = Arc::clone(&echoed_after_drop);

        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let (tag, body) = read_frame(&mut conn).unwrap();
            assert_eq!(tag, 1);
            let handshake = std::str::from_utf8(&body).unwrap();
            assert!(handshake.contains("\"mux_v2\"") || handshake.contains("\"mux\""));
            write_json_ack(&mut conn).unwrap();

            while let Ok((tag, body)) = read_frame(&mut conn) {
                if tag == 0x82 {
                    assert!(body.ends_with(b"SURVIVED_DUP_DROP"));
                    echo_flag.store(true, Ordering::Release);
                    write_mux_ack(&mut conn, id).unwrap();
                    break;
                }
                if std::str::from_utf8(&body)
                    .unwrap_or("")
                    .contains("mux_unsubscribe")
                {
                    unsub_flag.store(true, Ordering::Release);
                }
            }
        });

        let info = SessionInfo {
            id,
            pid: std::process::id(),
            shell: PathBuf::from("/bin/sh"),
            args: Vec::new(),
            initial_cwd: dir.path().to_path_buf(),
            size: Size { rows: 24, cols: 80 },
            status: Status::Running,
            revision: 1,
            cwd: None,
            capabilities: retty_daemon::SessionCapabilities::default(),
            network: None,
            handle: None,
            handle_manual: false,
            agent_active: false,
            workspace_id: None,
        };
        let waker: SharedWaker = Arc::new(Mutex::new(None));
        let first = open_mux_session(&socket, &info, Arc::clone(&waker), Box::new(())).unwrap();
        let second = open_mux_session(&socket, &info, Arc::clone(&waker), Box::new(())).unwrap();
        drop(second);
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !unsubscribed.load(Ordering::Acquire),
            "dropping a duplicate subscriber must not send MuxUnsubscribe"
        );
        first.input(b"SURVIVED_DUP_DROP".to_vec());
        server.join().unwrap();
        assert!(echoed_after_drop.load(Ordering::Acquire));
        drop(first);
    }

    #[test]
    fn legacy_p23_mux_fallback_sends_json_credit_and_p24_sends_binary_0x87_credit() {
        let dir = tempfile::tempdir().unwrap();
        let id = SessionId::new_v4();
        let info = SessionInfo {
            id,
            pid: std::process::id(),
            shell: PathBuf::from("/bin/sh"),
            args: Vec::new(),
            initial_cwd: dir.path().to_path_buf(),
            size: Size { rows: 4, cols: 20 },
            status: Status::Running,
            revision: 1,
            cwd: None,
            capabilities: retty_daemon::SessionCapabilities::CURRENT,
            network: None,
            handle: None,
            handle_manual: false,
            agent_active: false,
            workspace_id: None,
        };

        // 1. Mock Protocol 23 daemon: rejects `mux_v2` with InvalidData, accepts legacy `mux`,
        //    emits v1 `0x83` frame, and expects JSON `mux_credit`.
        let p23_sock = dir.path().join("p23.sock");
        let p23_listener = UnixListener::bind(&p23_sock).unwrap();
        let p23_info = info.clone();
        let p23_srv = std::thread::spawn(move || {
            let (mut conn, _) = p23_listener.accept().unwrap();
            let (tag, body) = read_frame(&mut conn).unwrap();
            assert_eq!(tag, 1);
            assert!(std::str::from_utf8(&body).unwrap().contains("\"mux_v2\""));
            let err = br#"{"error":{"code":"invalid_data","message":"unknown variant `mux_v2`"}}"#;
            let mut resp = vec![1];
            resp.extend_from_slice(&(err.len() as u32).to_be_bytes());
            resp.extend_from_slice(err);
            conn.write_all(&resp).unwrap();

            let (tag, body) = read_frame(&mut conn).unwrap();
            assert_eq!(tag, 1);
            assert!(std::str::from_utf8(&body).unwrap().contains("\"mux\""));
            write_json_ack(&mut conn).unwrap();

            let (tag, body) = read_frame(&mut conn).unwrap();
            assert_eq!(tag, 1);
            assert!(
                std::str::from_utf8(&body)
                    .unwrap()
                    .contains("mux_subscribe")
            );

            // Send one legacy v1 `0x83` frame.
            let mut parser =
                retty_vt::Parser::new(4u16.try_into().unwrap(), 20u16.try_into().unwrap(), 0);
            parser.process(b"legacy-p23");
            let (patch, _) = parser.screen().encode_viewport_patch(None);
            let frame = Frame {
                session: p23_info,
                offset: 0,
                history_rows: 0,
                alternate_screen: false,
                title: String::new(),
                application_cursor: false,
                bracketed_paste: false,
                vt: String::new(),
                incremental: false,
                grid_patch: patch,
                links: Vec::new(),
                pictures: Vec::new(),
                cwd: None,
                clipboard: None,
                bell: 0,
                program: None,
                shell: None,
            };
            let meta = serde_json::to_vec(&frame).unwrap();
            let total = 4 + meta.len() + frame.grid_patch.len();
            let mut v1 = Vec::with_capacity(5 + total);
            v1.push(0x83);
            v1.extend_from_slice(&(total as u32).to_be_bytes());
            v1.extend_from_slice(&(meta.len() as u32).to_be_bytes());
            v1.extend_from_slice(&meta);
            v1.extend_from_slice(&frame.grid_patch);
            conn.write_all(&v1).unwrap();

            // Client MUST send legacy JSON MuxCredit (tag == 1), NOT binary 0x87.
            let (credit_tag, credit_body) = read_frame(&mut conn).unwrap();
            assert_eq!(credit_tag, 1);
            assert!(
                std::str::from_utf8(&credit_body)
                    .unwrap()
                    .contains("\"mux_credit\"")
            );
        });

        let waker: SharedWaker = Arc::new(Mutex::new(None));
        let p23_sess =
            open_mux_session(&p23_sock, &info, Arc::clone(&waker), Box::new(())).unwrap();
        p23_srv.join().unwrap();
        drop(p23_sess);

        // 2. Mock Protocol 24 daemon: accepts `mux_v2`, emits P24 `0x83` frame,
        //    and expects 21-byte binary `0x87` credit.
        let p24_sock = dir.path().join("p24.sock");
        let p24_listener = UnixListener::bind(&p24_sock).unwrap();
        let p24_info = info.clone();
        let p24_srv = std::thread::spawn(move || {
            let (mut conn, _) = p24_listener.accept().unwrap();
            let (tag, body) = read_frame(&mut conn).unwrap();
            assert_eq!(tag, 1);
            assert!(std::str::from_utf8(&body).unwrap().contains("\"mux_v2\""));
            write_json_ack(&mut conn).unwrap();

            let (tag, body) = read_frame(&mut conn).unwrap();
            assert_eq!(tag, 1);
            assert!(
                std::str::from_utf8(&body)
                    .unwrap()
                    .contains("mux_subscribe")
            );

            // Send one minimal P24 baseline `0x83` frame.
            let mut parser =
                retty_vt::Parser::new(4u16.try_into().unwrap(), 20u16.try_into().unwrap(), 0);
            parser.process(b"hello-p24");
            let (patch, _) = parser.screen().encode_viewport_patch_v2(None);
            let delta = serde_json::json!({ "session": p24_info });
            let delta_bytes = serde_json::to_vec(&delta).unwrap();
            let total = 31 + 4 + delta_bytes.len() + patch.len();
            let mut p24 = Vec::with_capacity(5 + total);
            p24.push(0x83);
            p24.extend_from_slice(&(total as u32).to_be_bytes());
            p24.push(0x24);
            p24.extend_from_slice(id.as_bytes());
            p24.extend_from_slice(&1u64.to_be_bytes());
            p24.extend_from_slice(&0u32.to_be_bytes());
            // HAS_DELTA_META (0x0040) | RESET_STATE (0x0100)
            p24.extend_from_slice(&0x0140u16.to_be_bytes());
            p24.extend_from_slice(&(delta_bytes.len() as u32).to_be_bytes());
            p24.extend_from_slice(&delta_bytes);
            p24.extend_from_slice(&patch);
            conn.write_all(&p24).unwrap();

            // Client MUST send 21-byte binary 0x87 MuxCredit.
            let (credit_tag, credit_body) = read_frame(&mut conn).unwrap();
            assert_eq!(credit_tag, 0x87);
            assert_eq!(credit_body.len(), 16);
            assert_eq!(credit_body.as_slice(), id.as_bytes());
        });

        let p24_sess =
            open_mux_session(&p24_sock, &info, Arc::clone(&waker), Box::new(())).unwrap();
        p24_srv.join().unwrap();
        drop(p24_sess);
    }
}
