//! Unix socket server: session table, request dispatch and coalesced frame streams.
use crate::protocol::{
    self, DaemonInfo, INPUT_LIMIT, MAX_FRAME_INTERVAL_MS, MIN_FRAME_INTERVAL_MS, PROTOCOL_VERSION,
    REQUEST_LIMIT, RESPONSE_LIMIT, Request, Response, SessionId, Status,
};
use crate::session::{CreateSpec, Session};
use std::collections::HashMap;
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, sleep, sleep_until};

/// How long teardown waits for hung-up shells before killing them.
const TEARDOWN_GRACE: Duration = Duration::from_secs(2);

struct Shared {
    holder: Option<Arc<crate::holder::Pool>>,
    private: bool,
    exe: Option<std::path::PathBuf>,
    skill_path: Option<std::path::PathBuf>,
    stopping: std::sync::atomic::AtomicBool,
    outbox: crate::transfer::Outbox,
    boards: crate::board::BoardStore,
    /// Serialize allocating an address with installing it in the owning PTY.
    /// No blocking mutex is held while crossing a holder socket.
    identities: tokio::sync::Mutex<()>,
    relay: crate::relay_host::RelayHost,
    socket: std::path::PathBuf,
    sessions: Mutex<HashMap<SessionId, Arc<Session>>>,
    /// Signalled after a `shutdown` request was acknowledged.
    shutdown: Notify,
}

type State = Arc<Shared>;

/// Serves until SIGTERM, SIGINT or an accepted `shutdown` request, then ends all sessions and
/// removes the socket. SIGHUP is ignored.
pub async fn serve(path: &Path) -> io::Result<()> {
    run(path, path, false, false).await
}

pub(crate) async fn native(path: &Path, private: Option<usize>) -> io::Result<()> {
    if let Some(slot) = private {
        run(&crate::holder::path(path, slot)?, path, true, false).await
    } else {
        run(path, path, false, true).await
    }
}

async fn run(path: &Path, public: &Path, private: bool, split: bool) -> io::Result<()> {
    crate::diag::init(public, if private { "holder" } else { "daemon" });
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut child_sig = signal(SignalKind::child())?;
    crate::session::mark_sigchld_wired();
    let listener = match bind(path).await {
        Ok(l) => l,
        Err(err) => {
            crate::diag::error("server", format!("bind {} failed: {err}", path.display()));
            return Err(err);
        }
    };
    let holder = if split {
        let socket = path.to_owned();
        match blocking(move || crate::holder::ensure(&socket)).await {
            Ok(p) => Some(Arc::new(p)),
            Err(e) => {
                crate::diag::error("server", format!("holder ensure failed: {e}"));
                let _ = std::fs::remove_file(path);
                return Err(e);
            }
        }
    } else {
        None
    };
    // A crashed current holder makes the public core restart on reconnect;
    // an old generation can be forgotten without disturbing current sessions.
    // Dropping watchers never stops the sessions on surviving holders.
    let mut watchers = tokio::task::JoinSet::new();
    if let Some(pool) = &holder {
        for h in pool.all() {
            let mut stream = UnixStream::connect(&h.path).await?;
            watchers.spawn(async move {
                let _ = stream.read_u8().await;
                h.path
            });
        }
    }
    let abs_public = std::path::absolute(public)?;
    let skill_path = if private {
        None
    } else {
        crate::skill::sync_skill_file(&abs_public).ok()
    };
    let state = Arc::new(Shared {
        holder,
        private,
        exe: std::env::current_exe().ok(),
        skill_path,
        stopping: Default::default(),
        outbox: if private {
            crate::transfer::Outbox::disabled()
        } else {
            crate::transfer::Outbox::open(path)
        },
        identities: Default::default(),
        boards: if private {
            crate::board::BoardStore::disabled()
        } else {
            crate::board::BoardStore::open(path)
        },
        relay: if private {
            crate::relay_host::RelayHost::disabled()
        } else {
            crate::relay_host::RelayHost::open(path)
        },
        socket: abs_public,
        sessions: Mutex::default(),
        shutdown: Notify::new(),
    });
    let uid = nix::unistd::Uid::effective().as_raw();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                if stream.peer_cred().map(|cred| cred.uid()).ok() != Some(uid) {
                    continue;
                }
                let state = Arc::clone(&state);
                tokio::spawn(async move { let _ = handle(stream, state).await; });
            }
            // A deleted runtime directory cannot be reattached. Avoid
            // orphaning PTYs after cleanup of an isolated runtime.
            _ = sleep(Duration::from_secs(2)), if private => {
                if !path.exists() { break; }
            }
            finished = watchers.join_next(), if !watchers.is_empty() => {
                // An intentional shutdown sends the client its ACK first.
                if state.stopping.load(std::sync::atomic::Ordering::Acquire) {
                    let _ = tokio::time::timeout(TEARDOWN_GRACE,state.shutdown.notified()).await;
                    break;
                }
                let Some(Ok(path)) = finished else { continue };
                let Some(pool) = &state.holder else { continue };
                if !pool.is_live(&path) {
                    // Last-session reclamation removes only this old watcher.
                    continue;
                }
                if path == pool.current.path {
                    crate::diag::warn("server", "current pty-holder exited unexpectedly; stopping public daemon");
                    // Preserve every surviving generation for the next core.
                    state.stopping.store(true,std::sync::atomic::Ordering::Release);
                    break;
                }
                pool.forget(&path);
            }
            _ = child_sig.recv() => crate::session::notify_sigchld(),
            _ = hangup.recv() => {}
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
            _ = state.shutdown.notified() => break,
        }
    }
    if !state.stopping.load(std::sync::atomic::Ordering::Acquire)
        && let Some(holder) = state.holder.clone()
    {
        let _ = blocking(move || holder.shutdown(true)).await;
    }
    let _ = state.outbox.shutdown(true);
    state.relay.shutdown();
    drop(listener);
    let _ = std::fs::remove_file(path);
    close_all(&state).await;
    Ok(())
}

/// Hangs up every shell, waits briefly for them to exit and kills the rest.
async fn close_all(state: &Shared) {
    let closing: Vec<_> = state
        .sessions
        .lock()
        .unwrap()
        .drain()
        .map(|(_, s)| s)
        .collect();
    for session in &closing {
        session.close();
    }
    let deadline = Instant::now() + TEARDOWN_GRACE;
    while Instant::now() < deadline && !closing.iter().all(|s| s.is_reaped()) {
        sleep(Duration::from_millis(20)).await;
    }
    for session in &closing {
        session.kill_now();
    }
}

async fn bind(path: &Path) -> io::Result<UnixListener> {
    if let Some(dir) = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty() && !dir.exists())
    {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    // Serialize stale-socket recovery with bind/chmod/listen. A competing
    // launcher must not unlink a bound socket that isn't listening yet.
    use std::os::unix::fs::OpenOptionsExt;
    let guard = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(path.with_added_extension("lock"))?;
    guard
        .try_lock()
        .map_err(|_| io::Error::new(io::ErrorKind::AddrInUse, "another daemon is starting"))?;
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if UnixStream::connect(path).await.is_ok() {
            let message = format!("another daemon is listening on {}", path.display());
            return Err(io::Error::new(io::ErrorKind::AddrInUse, message));
        }
        if !meta.file_type().is_socket() {
            let message = format!("{} exists and is not a socket", path.display());
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, message));
        }
        std::fs::remove_file(path)?;
    }
    // UnixListener::bind listens immediately. Set permissions before the
    // socket accepts its first connection, even under a permissive umask.
    use nix::sys::socket::{self, AddressFamily, Backlog, SockFlag, SockType, UnixAddr};
    use std::os::fd::AsRawFd;
    let fd = socket::socket(
        AddressFamily::Unix,
        SockType::Stream,
        SockFlag::empty(),
        None,
    )?;
    nix::fcntl::fcntl(
        fd.as_raw_fd(),
        nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC),
    )?;
    socket::bind(fd.as_raw_fd(), &UnixAddr::new(path)?)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    socket::listen(&fd, Backlog::MAXCONN)?;
    let listener = std::os::unix::net::UnixListener::from(fd);
    listener.set_nonblocking(true)?;
    UnixListener::from_std(listener)
}

/// `Ok(None)` when the peer closed the connection between messages.
async fn read_raw_frame(
    reader: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0; 5];
    match reader.read_exact(&mut header).await {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        result => result?,
    };
    let (_, body_len) = protocol::raw_frame_length(header, limit)?;
    let mut raw = vec![0; 5 + body_len];
    raw[..5].copy_from_slice(&header);
    reader.read_exact(&mut raw[5..]).await?;
    Ok(Some(raw))
}

async fn write_response(
    writer: &mut (impl AsyncWrite + Unpin),
    response: &Response,
) -> io::Result<()> {
    writer
        .write_all(&protocol::encode(response, RESPONSE_LIMIT)?)
        .await
}

fn not_found(id: SessionId) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("session {id} lost"))
}

fn find(state: &Shared, id: SessionId) -> io::Result<Arc<Session>> {
    state
        .sessions
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| not_found(id))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

fn clamp_interval(ms: Option<u64>) -> Duration {
    Duration::from_millis(
        ms.unwrap_or(MIN_FRAME_INTERVAL_MS)
            .clamp(MIN_FRAME_INTERVAL_MS, MAX_FRAME_INTERVAL_MS),
    )
}

/// Roster invalidation stays off the transport thread and never opens a
/// board on behalf of a PTY. Ignore private holders with no board store.
fn terminal_changed(state: &State, workspace: Option<String>, closed: Option<SessionId>) {
    if state.private || !state.boards.has_open_boards() {
        return;
    }
    let st = state.clone();
    tokio::task::spawn_blocking(move || st.boards.terminal_changed(workspace.as_deref(), closed));
}

fn terminal_workspace(info: &crate::SessionInfo) -> String {
    info.workspace_id
        .clone()
        .unwrap_or_else(|| "default".into())
}

async fn handle(mut stream: UnixStream, state: State) -> io::Result<()> {
    if state.private {
        let Some((header, handed)) =
            crate::fd_pass::recv_first_header_or_handoff(&mut stream).await?
        else {
            return Ok(());
        };
        if header[0] == crate::fd_pass::HANDOFF_FRAME
            && let Some(client_std) = handed
        {
            let (_, body_len) = protocol::raw_frame_length(header, REQUEST_LIMIT)?;
            let mut initial_raw = vec![0; body_len];
            stream.read_exact(&mut initial_raw).await?;
            stream.write_all(&[1u8]).await?;
            drop(stream);
            client_std.set_nonblocking(true)?;
            let client_stream = UnixStream::from_std(client_std)?;
            return handle_with_first(client_stream, state, Some(initial_raw)).await;
        }
        let (_, body_len) = protocol::raw_frame_length(header, REQUEST_LIMIT)?;
        let mut first_raw = vec![0; 5 + body_len];
        first_raw[..5].copy_from_slice(&header);
        stream.read_exact(&mut first_raw[5..]).await?;
        return handle_with_first(stream, state, Some(first_raw)).await;
    }
    handle_with_first(stream, state, None).await
}

async fn handle_with_first(
    stream: UnixStream,
    state: State,
    mut first_raw: Option<Vec<u8>>,
) -> io::Result<()> {
    let (mut reader, mut writer) = stream.into_split();
    let mut pipe = None;
    while let Some(raw) = match first_raw.take() {
        Some(raw) => Some(raw),
        None => read_raw_frame(&mut reader, REQUEST_LIMIT).await?,
    } {
        if raw[0] == protocol::BINARY_INPUT_FRAME {
            let (id, bytes) = match protocol::decode_binary_input_body(&raw[5..]) {
                Ok(parsed) => parsed,
                Err(error) => {
                    write_response(&mut writer, &Response::error(&error)).await?;
                    continue;
                }
            };
            if let Some(pool) = &state.holder {
                let h = pool.owner_by_id(&id);
                if !matches!(&pipe, Some((path, _)) if path == &h.path) {
                    pipe = Some((h.path.clone(), UnixStream::connect(&h.path).await?));
                }
                let (_, upstream) = pipe.as_mut().unwrap();
                if h.protocol >= 18 {
                    upstream.write_all(&raw).await?;
                    let raw_resp = read_raw_frame(upstream, RESPONSE_LIMIT)
                        .await?
                        .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
                    writer.write_all(&raw_resp).await?;
                    continue;
                }
                let req = Request::Input {
                    id,
                    bytes: bytes.to_vec(),
                };
                let response = crate::holder::request(upstream, &req).await?;
                write_response(&mut writer, &response).await?;
                continue;
            }
            let response = match find(&state, id) {
                Ok(session) => {
                    let payload = bytes.to_vec();
                    blocking(move || session.input(&payload))
                        .await
                        .map(|()| Response::Ack)
                }
                Err(error) => Err(error),
            };
            write_response(
                &mut writer,
                &response.unwrap_or_else(|error| Response::error(&error)),
            )
            .await?;
            continue;
        }
        let request: io::Result<Request> = protocol::decode(&raw[5..]);
        let mut reclaim = None;
        if state.private
            && let Ok(req) = &request
            && !crate::holder::terminal(req)
            && !matches!(
                req,
                Request::Hello
                    | Request::Shutdown { .. }
                    | Request::SetSessionHandle { .. }
                    | Request::MuxV2
                    | Request::SnapshotGrid { .. }
            )
        {
            return Err(protocol::invalid("invalid holder request"));
        }
        let response = match request {
            Ok(Request::List { cached })
                if state.holder.as_ref().is_some_and(|p| p.has_previous()) =>
            {
                let mut sessions = Vec::new();
                for h in state.holder.as_ref().unwrap().all() {
                    let mut stream = UnixStream::connect(&h.path).await?;
                    let Response::Sessions(list) =
                        crate::holder::request(&mut stream, &Request::List { cached }).await?
                    else {
                        return Err(protocol::invalid("holder list failed"));
                    };
                    sessions.extend(list);
                }
                sessions.sort_by_key(|s| s.pid);
                Ok(Response::Sessions(sessions))
            }
            Ok(Request::CachePut { name, bytes, inbox }) => {
                if state.private {
                    Err(protocol::invalid("invalid holder request"))
                } else {
                    let socket = reader
                        .reunite(writer)
                        .map_err(io::Error::other)?
                        .into_std()?;
                    return blocking(move || crate::cache::serve_put(socket, name, bytes, inbox))
                        .await;
                }
            }
            Ok(Request::DialTcp { host, port }) => {
                if state.private {
                    Err(protocol::invalid("invalid holder request"))
                } else {
                    let clean = host.trim_start_matches('[').trim_end_matches(']');
                    if port == 0
                        || clean.is_empty()
                        || clean.len() > 255
                        || clean.chars().any(|c| c.is_control() || c.is_whitespace())
                    {
                        Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "invalid dial_tcp target",
                        ))
                    } else {
                        let connected = tokio::time::timeout(
                            Duration::from_secs(10),
                            tokio::net::TcpStream::connect((clean, port)),
                        )
                        .await
                        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))
                        .and_then(|res| res);
                        match connected {
                            Ok(mut tcp) => {
                                let _ = tcp.set_nodelay(true);
                                write_response(&mut writer, &Response::Ack).await?;
                                let mut socket =
                                    reader.reunite(writer).map_err(io::Error::other)?;
                                let _ = tokio::io::copy_bidirectional(&mut socket, &mut tcp).await;
                                return Ok(());
                            }
                            Err(err) => Err(err),
                        }
                    }
                }
            }
            Ok(Request::MuxV2) if state.holder.is_some() => {
                let pool = state.holder.as_ref().unwrap();
                if !pool.has_previous() && pool.current.protocol >= 24 {
                    let holder_path = pool.current.path.clone();
                    let client_std = reader
                        .reunite(writer)
                        .map_err(io::Error::other)?
                        .into_std()?;
                    blocking(move || crate::fd_pass::send_handoff(&holder_path, &raw, &client_std))
                        .await?;
                    return Ok(());
                }
                if !pool.has_previous() && pool.current.protocol >= 20 {
                    Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "holder predates protocol 24 mux",
                    ))
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "mux unavailable during holder transition",
                    ))
                }
            }
            Ok(Request::MuxV2) => {
                write_response(&mut writer, &Response::Ack).await?;
                return serve_mux(state, reader, writer, true).await;
            }
            Ok(Request::Mux) if state.holder.is_some() => {
                let pool = state.holder.as_ref().unwrap();
                if !pool.has_previous() && pool.current.protocol >= 20 {
                    let holder_path = pool.current.path.clone();
                    let client_std = reader
                        .reunite(writer)
                        .map_err(io::Error::other)?
                        .into_std()?;
                    blocking(move || crate::fd_pass::send_handoff(&holder_path, &raw, &client_std))
                        .await?;
                    return Ok(());
                }
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "mux unavailable during holder transition",
                ))
            }
            Ok(Request::Mux) => {
                write_response(&mut writer, &Response::Ack).await?;
                return serve_mux(state, reader, writer, false).await;
            }
            Ok(Request::SnapshotGrid { id, .. }) if state.holder.is_some() => {
                let pool = state.holder.as_ref().unwrap();
                let h = pool.owner_by_id(&id);
                if h.protocol < 24 {
                    Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "holder predates protocol 24 binary snapshot",
                    ))
                } else {
                    if !matches!(&pipe, Some((path, _)) if path == &h.path) {
                        pipe = Some((h.path.clone(), UnixStream::connect(&h.path).await?));
                    }
                    let (_, upstream) = pipe.as_mut().unwrap();
                    upstream.write_all(&raw).await?;
                    let raw_resp = read_raw_frame(upstream, RESPONSE_LIMIT)
                        .await?
                        .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
                    writer.write_all(&raw_resp).await?;
                    continue;
                }
            }
            Ok(Request::SnapshotGrid { id, offset }) => match find(&state, id) {
                Ok(session) => {
                    let frame = if offset == 0 {
                        blocking(move || {
                            #[cfg(target_os = "linux")]
                            session.refresh_cwd();
                            Ok(session.snapshot_grid(0))
                        })
                        .await
                    } else {
                        history_frame_grid(session, offset).await
                    };
                    match frame {
                        Ok(frame) => {
                            let encoded = protocol::encode_binary_snapshot_p24(&frame)?;
                            writer.write_all(&encoded).await?;
                            continue;
                        }
                        Err(error) => Err(error),
                    }
                }
                Err(error) => Err(error),
            },
            Ok(req @ Request::Create { .. }) if !state.private => {
                create_terminal(&state, req).await
            }
            Ok(mut req) if state.holder.is_some() && crate::holder::terminal(&req) => {
                let pool = state.holder.as_ref().unwrap();
                let h = pool.owner(&req);
                let closing_workspace = if let Request::Close { id } = &req
                    && state.boards.has_open_boards()
                {
                    holder_sessions(&h.path).await.ok().and_then(|sessions| {
                        sessions
                            .iter()
                            .find(|s| s.id == *id)
                            .map(terminal_workspace)
                    })
                } else {
                    None
                };
                if matches!(req, Request::Attach { .. } | Request::Observe { .. })
                    && h.protocol >= 20
                {
                    let holder_path = h.path.clone();
                    let client_std = reader
                        .reunite(writer)
                        .map_err(io::Error::other)?
                        .into_std()?;
                    blocking(move || crate::fd_pass::send_handoff(&holder_path, &raw, &client_std))
                        .await?;
                    return Ok(());
                }
                if h.protocol < 9 {
                    match &mut req {
                        Request::Palette { .. } => {
                            write_response(&mut writer, &Response::Ack).await?;
                            continue;
                        }
                        Request::History { logical, .. } => *logical = false,
                        _ => {}
                    }
                }
                let mut downgrade_observe = false;
                if h.protocol < 18
                    && let Request::Observe { delta, .. } = &mut req
                {
                    *delta = false;
                    downgrade_observe = true;
                }
                if !matches!(&pipe, Some((path, _)) if path == &h.path) {
                    pipe = Some((h.path.clone(), UnixStream::connect(&h.path).await?));
                }
                let (_, upstream) = pipe.as_mut().unwrap();
                if matches!(req, Request::Attach { .. } | Request::Observe { .. }) {
                    if downgrade_observe {
                        upstream
                            .write_all(&protocol::encode(&req, REQUEST_LIMIT)?)
                            .await?;
                    } else {
                        upstream.write_all(&raw).await?;
                    }
                    let mut socket = reader.reunite(writer).map_err(io::Error::other)?;
                    // Forward the frame stream verbatim, including credits.
                    tokio::io::copy_bidirectional(&mut socket, upstream).await?;
                    return Ok(());
                }
                if h.protocol >= 9 {
                    upstream.write_all(&raw).await?;
                    let raw_resp = read_raw_frame(upstream, RESPONSE_LIMIT)
                        .await?
                        .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
                    if let Request::Close { id } = &req
                        && matches!(
                            protocol::decode::<Response>(&raw_resp[5..]),
                            Ok(Response::Ack)
                        )
                    {
                        terminal_changed(&state, closing_workspace, Some(*id));
                        let pool = Arc::clone(pool);
                        let id = *id;
                        tokio::task::spawn_blocking(move || pool.closed(id));
                    }
                    writer.write_all(&raw_resp).await?;
                    continue;
                }
                let response = crate::holder::request(upstream, &req).await?;
                if let Request::Close { id } = &req
                    && matches!(response, Response::Ack)
                {
                    terminal_changed(&state, closing_workspace, Some(*id));
                    reclaim = Some((Arc::clone(pool), *id));
                }
                Ok(response)
            }
            Ok(req @ (Request::Offer { .. } | Request::Fetch { .. })) => {
                let socket = reader
                    .reunite(writer)
                    .map_err(io::Error::other)?
                    .into_std()?;
                return blocking(move || state.outbox.serve(socket, req)).await;
            }
            Ok(Request::MeshSend { node, name, bytes }) => {
                let socket = reader
                    .reunite(writer)
                    .map_err(io::Error::other)?
                    .into_std()?;
                return blocking(move || state.relay.serve_mesh_send(socket, node, name, bytes))
                    .await;
            }
            Ok(Request::Outbox { watch: true }) => {
                // The initial list and each change are pushed over one SSH
                // channel. An idle inbox sends no polling traffic.
                let mut updates = state.outbox.changed.subscribe();
                loop {
                    let list = Response::Files(state.outbox.list());
                    write_response(&mut writer, &list).await?;
                    tokio::select! {
                        _ = reader.read_u8() => return Ok(()),
                        _ = updates.changed() => {}
                    }
                }
            }
            Ok(Request::BoardWatch { board, revision }) => {
                use crate::board::BoardChange;
                let st = Arc::clone(&state);
                let id = board.clone();
                match blocking(move || st.boards.subscribe_live(&id)).await {
                    Ok(mut live) => {
                        // Compare under the watch cursor before parking. A change
                        // between show and watch must wake this request immediately.
                        if live.borrow_and_update().0 == revision {
                            tokio::select! {
                                _ = reader.read_u8() => return Ok(()),
                                _ = live.changed() => {}
                            }
                        }
                        let (current, change) = live.borrow_and_update().clone();
                        let change = if current != revision.wrapping_add(1) {
                            BoardChange::Refresh
                        } else if matches!(change, BoardChange::Members(_)) {
                            let sessions = list_all_sessions(&state).await;
                            let st = Arc::clone(&state);
                            BoardChange::Members(
                                blocking(move || Ok(st.boards.collect_members(&board, &sessions)))
                                    .await?,
                            )
                        } else {
                            change
                        };
                        Ok(Response::BoardChange(change))
                    }
                    Err(error) => Err(error),
                }
            }
            Ok(Request::BoardWatchStream { board, revision }) => {
                use crate::board::BoardStreamEvent;
                let st = Arc::clone(&state);
                let id = board.clone();
                let mut live = match blocking(move || st.boards.subscribe_live(&id)).await {
                    Ok(rx) => rx,
                    Err(error) => {
                        write_response(&mut writer, &Response::error(&error)).await?;
                        continue;
                    }
                };
                write_response(&mut writer, &Response::Ack).await?;
                let mut cursor = revision;
                loop {
                    let _ = live.borrow_and_update();
                    let st = Arc::clone(&state);
                    let id = board.clone();
                    let events = blocking(move || st.boards.drain_live_events(&id, cursor)).await?;
                    for mut ev in events {
                        cursor = ev.revision;
                        if matches!(ev.event, BoardStreamEvent::Members(_)) {
                            let sessions = list_all_sessions(&state).await;
                            let st = Arc::clone(&state);
                            let id = board.clone();
                            ev.event = BoardStreamEvent::Members(
                                blocking(move || Ok(st.boards.collect_members(&id, &sessions)))
                                    .await?,
                            );
                        }
                        write_response(&mut writer, &Response::BoardWatchEvent(ev)).await?;
                    }
                    if live.borrow().0 != cursor {
                        continue;
                    }
                    tokio::select! {
                        _ = reader.read_u8() => return Ok(()),
                        changed = live.changed() => {
                            if changed.is_err() {
                                return Ok(());
                            }
                        }
                    }
                }
            }
            Ok(Request::BoardWatchSummary) => {
                let mut updates = state.boards.subscribe_summary();
                let mut last: Option<Vec<crate::board::BoardSummaryEntry>> = None;
                loop {
                    let _ = updates.borrow_and_update();
                    let sessions = list_all_sessions(&state).await;
                    let st = Arc::clone(&state);
                    let current =
                        blocking(move || Ok(st.boards.collect_summaries(&sessions))).await?;
                    if last.as_ref() != Some(&current) {
                        write_response(&mut writer, &Response::BoardSummary(current.clone()))
                            .await?;
                        last = Some(current);
                    }
                    tokio::select! {
                        _ = reader.read_u8() => return Ok(()),
                        changed = updates.changed() => {
                            if changed.is_err() {
                                return Ok(());
                            }
                        }
                    }
                }
            }
            Ok(Request::BoardWait {
                board,
                wait,
                session_id,
            }) => match wait_for_board(&state, &board, wait, session_id, &mut reader).await {
                Ok(Some(resp)) => {
                    write_response(&mut writer, &resp).await?;
                    continue;
                }
                Ok(None) => return Ok(()),
                Err(error) => Err(error),
            },
            Ok(req @ (Request::Attach { id, .. } | Request::Observe { id, .. })) => {
                match find(&state, id) {
                    Ok(session) => {
                        let (interval, paced, delta) = match req {
                            Request::Attach { interval_ms, .. } => {
                                (clamp_interval(interval_ms), false, false)
                            }
                            Request::Observe { delta, .. } => (clamp_interval(None), true, delta),
                            _ => unreachable!(),
                        };
                        return stream_frames(session, interval, paced, delta, reader, writer)
                            .await;
                    }
                    Err(error) => Err(error),
                }
            }
            Ok(req @ (Request::Shutdown { .. } | Request::Retire)) => match stop(&state, req).await
            {
                Ok(()) => {
                    // Acknowledge first: the runtime and this task end once `serve` returns.
                    let result = write_response(&mut writer, &Response::Ack).await;
                    state.shutdown.notify_one();
                    return result;
                }
                Err(error) => Err(error),
            },
            Ok(request) => dispatch(&state, request).await,
            Err(error) => Err(error),
        };
        if let Some((pool, id)) = reclaim {
            // The Close is already durable. Reclaim independently of the client
            // ACK write, and never replay a mutating request after a disconnect.
            tokio::task::spawn_blocking(move || pool.closed(id));
        }
        write_response(
            &mut writer,
            &response.unwrap_or_else(|error| Response::error(&error)),
        )
        .await?;
    }
    Ok(())
}

async fn stop(state: &Shared, request: Request) -> io::Result<()> {
    use std::sync::atomic::Ordering;
    if state.stopping.swap(true, Ordering::AcqRel) {
        return Err(io::ErrorKind::ResourceBusy.into());
    }
    let result = match (state.holder.clone(), request) {
        (Some(_), Request::Retire) => state.outbox.shutdown(false),
        (Some(path), Request::Shutdown { force }) => match state.outbox.shutdown(force) {
            Err(e) => Err(e),
            Ok(()) => {
                let result = blocking(move || path.shutdown(force)).await;
                if result.is_err() {
                    state.outbox.resume();
                }
                result
            }
        },
        (None, Request::Shutdown { force }) => prepare_shutdown(state, force),
        _ => Err(io::ErrorKind::ResourceBusy.into()),
    };
    if result.is_err() {
        state.stopping.store(false, Ordering::Release);
    }
    result
}

/// Refuses while any shell is still running, unless forced. Sessions are ended by `serve`.
fn prepare_shutdown(state: &Shared, force: bool) -> io::Result<()> {
    let running = (state.sessions.lock().unwrap().values())
        .filter(|s| s.info().status == Status::Running)
        .count();
    if running > 0 && !force {
        return Err(io::Error::new(
            io::ErrorKind::ResourceBusy,
            format!("{running} session(s) still running; shut down with force to end them"),
        ));
    }
    state.outbox.shutdown(force)
}

async fn dispatch(state: &State, request: Request) -> io::Result<Response> {
    Ok(match request {
        Request::Hello => Response::Hello(DaemonInfo {
            protocol: PROTOCOL_VERSION,
            build: protocol::build_id().to_owned(),
            pid: std::process::id(),
            sessions: if let Some(pool) = &state.holder {
                let mut total = 0;
                for h in pool.all() {
                    let mut stream = UnixStream::connect(&h.path).await?;
                    let Response::Hello(info) =
                        crate::holder::request(&mut stream, &Request::Hello).await?
                    else {
                        return Err(protocol::invalid("holder handshake failed"));
                    };
                    total += info.sessions;
                }
                total
            } else {
                state.sessions.lock().unwrap().len()
            },
        }),
        Request::Outbox { watch: false } => Response::Files(state.outbox.list()),
        Request::BoardShow {
            board,
            tail,
            task_only,
            full,
            archive,
        } => {
            let board_for_members = board.clone();
            let is_live = archive.is_none() && !task_only;
            let st = state.clone();
            let mut snapshot = blocking(move || {
                st.boards
                    .show(&board, tail, task_only, full, archive.as_deref())
            })
            .await?;
            if is_live {
                let sessions = list_all_sessions(state).await;
                let st = state.clone();
                snapshot.members =
                    blocking(move || Ok(st.boards.collect_members(&board_for_members, &sessions)))
                        .await?;
            }
            Response::BoardSnapshot(snapshot)
        }
        Request::BoardRead {
            board,
            mut query,
            session_id,
        } => {
            let reader = if let Some(name) = &mut query.inbox_for {
                let sid = resolve_member(state, &board, name, session_id).await?;
                Some((name.clone(), sid))
            } else if query.archive.is_none()
                && !query.task
                && !query.index_only
                && let Some(id) = session_id
            {
                resolve_session_reader(state, &board, id).await?
            } else {
                None
            };
            let state = state.clone();
            let result = blocking(move || {
                let borrowed = reader.as_ref().map(|(name, sid)| (name.as_str(), *sid));
                state.boards.read_for(&board, &query, borrowed)
            })
            .await?;
            Response::BoardRead(result)
        }
        Request::BoardSearch { board, mut query } => {
            for name in [&mut query.from, &mut query.to].into_iter().flatten() {
                *name = crate::handles::normalize_handle_token(name).map_err(protocol::invalid)?;
            }
            let state = state.clone();
            let result = blocking(move || state.boards.search(&board, &query)).await?;
            Response::BoardSearch(result)
        }
        Request::BoardTask {
            board,
            expect_epoch,
            task,
        } => {
            let st = state.clone();
            let _guard = state.identities.lock().await;
            let sessions = if task.to.is_empty() && task.session_id.is_none() {
                Vec::new()
            } else {
                identity_sessions(state).await?
            };
            verify_session_identity(
                &board,
                &task.actor,
                task.session_id.as_deref(),
                &sessions,
                false,
            )?;
            let board_for_esc = board.clone();
            let (result, epoch) = blocking(move || {
                let res = st.boards.task_at(&board, expect_epoch, task, &sessions)?;
                let epoch = st.boards.board_epoch(&board);
                Ok((res, epoch))
            })
            .await?;
            if let Some(seq) = result.posted_seq
                && !result.not_waiting_recipients.is_empty()
            {
                arm_unpicked_escalation(
                    state,
                    board_for_esc,
                    epoch,
                    seq,
                    result.not_waiting_recipients.clone(),
                );
            }
            Response::BoardTask(result)
        }
        Request::BoardPost {
            board,
            expect_epoch,
            post,
        } => {
            let st = state.clone();
            let _guard = state.identities.lock().await;
            let sessions = identity_sessions(state).await?;
            verify_session_identity(
                &board,
                &post.from,
                post.session_id.as_deref(),
                &sessions,
                false,
            )?;
            let board_for_esc = board.clone();
            let (result, epoch) = blocking(move || {
                let mut result = st.boards.post_at(&board, expect_epoch, post, &sessions)?;
                st.boards
                    .annotate_post_roster(&board, &mut result, &sessions);
                let epoch = st.boards.board_epoch(&board);
                Ok((result, epoch))
            })
            .await?;
            if !result.not_waiting_recipients.is_empty() {
                arm_unpicked_escalation(
                    state,
                    board_for_esc,
                    epoch,
                    result.message.seq,
                    result.not_waiting_recipients.clone(),
                );
            }
            Response::BoardPosted(result)
        }
        Request::BoardAck {
            board,
            mut reader,
            session_id,
            epoch,
            seqs,
        } => {
            let session = resolve_member(state, &board, &mut reader, session_id).await?;
            let st = state.clone();
            let updated = blocking(move || {
                st.boards
                    .acknowledge_for(&board, &reader, session, epoch, &seqs)
            })
            .await?;
            Response::BoardAck(updated)
        }
        Request::BoardStatus {
            board,
            session_id,
            status,
            scope,
            branch,
        } => {
            let _guard = state.identities.lock().await;
            let sessions = identity_sessions(state).await?;
            let session = sessions
                .iter()
                .find(|s| s.id == session_id)
                .ok_or_else(|| not_found(session_id))?
                .clone();
            let cwd = session
                .cwd
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty());
            let st = state.clone();
            let (board, status, handle) = blocking(move || {
                let handle =
                    st.boards
                        .status_handle(&board, session_id, status.as_ref(), &sessions)?;
                Ok((board, status, handle))
            })
            .await?;
            let renamed = session.handle.as_deref() != Some(handle.as_str());
            if renamed || session.agent_active != status.is_some() {
                sync_handle(
                    state,
                    session_id,
                    handle.clone(),
                    session.handle_manual,
                    status.is_some(),
                )
                .await?;
            }
            let st = state.clone();
            let member = blocking(move || {
                st.boards.report_status(
                    &board,
                    session_id,
                    handle,
                    renamed,
                    crate::board::BoardStatusReport {
                        cwd,
                        status,
                        scope,
                        branch,
                    },
                )
            })
            .await?;
            Response::BoardMember(member)
        }
        Request::BoardControl {
            board,
            expect_epoch,
            mut control,
        } => {
            control.actor = crate::handles::normalize_handle_token(&control.actor)
                .map_err(protocol::invalid)?;
            // A clear/archive cannot race the two phases of publishing a report.
            let _guard = state.identities.lock().await;
            if control.session_id.is_some() {
                if matches!(
                    control.action,
                    crate::board::BoardControlAction::Clear { .. }
                        | crate::board::BoardControlAction::DeleteMessage { .. }
                        | crate::board::BoardControlAction::Archive { .. }
                        | crate::board::BoardControlAction::DeleteArchive { .. }
                ) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "agent terminals cannot run destructive board operations (clear, delete, archive); ask the human",
                    ));
                }
                if matches!(
                    control.action,
                    crate::board::BoardControlAction::SetHandle { .. }
                ) && !control.actor.eq_ignore_ascii_case("human")
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "agent terminals cannot rename handles directly; use `retty board status --agent`",
                    ));
                }
            }
            let is_set_handle = matches!(
                control.action,
                crate::board::BoardControlAction::SetHandle { .. }
            );
            let sessions = if is_set_handle || control.session_id.is_some() {
                identity_sessions(state).await?
            } else {
                Vec::new()
            };
            verify_session_identity(
                &board,
                &control.actor,
                control.session_id.as_deref(),
                &sessions,
                is_set_handle,
            )?;
            let rename = if let crate::board::BoardControlAction::SetHandle {
                target_session_id,
                handle,
            } = &mut control.action
            {
                let id = uuid::Uuid::parse_str(target_session_id.trim())
                    .map_err(|_| protocol::invalid("invalid session ID for rename"))?;
                *target_session_id = id.to_string();
                let name = crate::handles::normalize_handle(handle).map_err(protocol::invalid)?;
                let mut members = sessions.iter().filter(|s| {
                    s.status == Status::Running
                        && s.workspace_id.as_deref().unwrap_or("default") == board
                });
                if members.clone().any(|s| {
                    s.id != id
                        && s.handle
                            .as_deref()
                            .is_some_and(|h| h.eq_ignore_ascii_case(&name))
                }) {
                    return Err(protocol::invalid(
                        "handle already used by another terminal in this workspace",
                    ));
                }
                let session = members
                    .find(|s| s.id == id)
                    .ok_or_else(|| not_found(id))?
                    .clone();
                Some((session, name))
            } else {
                None
            };
            let st = state.clone();
            let result =
                blocking(move || st.boards.control_at(&board, expect_epoch, control)).await?;
            if let Some((session, name)) = rename {
                sync_handle(state, session.id, name.clone(), true, session.agent_active).await?;
                let st = state.clone();
                let board_id = result.board_id.clone();
                blocking(move || {
                    st.boards.handle_changed(&board_id, session.id, &name);
                    Ok(())
                })
                .await?;
            }
            Response::BoardControl(result)
        }
        Request::SetSessionHandle {
            id,
            handle,
            manual,
            agent_active,
        } => {
            if !state.private {
                return Err(protocol::invalid(
                    "only a private PTY holder accepts session updates",
                ));
            }
            find(state, id)?.set_handle(handle, manual, agent_active);
            Response::Ack
        }
        Request::ListDir { path } => {
            let listing = blocking(move || list_dir_blocking(path)).await?;
            Response::Dir(listing)
        }
        Request::Received { id, sha256 } => {
            let state = state.clone();
            blocking(move || state.outbox.received(id, &sha256)).await?;
            Response::Ack
        }
        Request::RelayServer {
            enable,
            listen,
            token,
        } => {
            let state = state.clone();
            let status =
                blocking(move || state.relay.configure_server(enable, listen, token)).await?;
            Response::RelayStatus(status)
        }
        Request::RelayAgent {
            server,
            node,
            token,
            target,
            remove,
        } => {
            let state = state.clone();
            let status = blocking(move || {
                state
                    .relay
                    .configure_agent(server, node, token, target, remove)
            })
            .await?;
            Response::RelayStatus(status)
        }
        Request::RelayStatus => Response::RelayStatus(state.relay.status()),
        Request::RelayPolicy {
            allow_exec,
            allow_send,
        } => {
            let state = state.clone();
            let status =
                blocking(move || state.relay.configure_policy(allow_exec, allow_send)).await?;
            Response::RelayStatus(status)
        }
        Request::MeshPeers => {
            let state = state.clone();
            let peers = blocking(move || state.relay.mesh_peers()).await?;
            Response::MeshPeers(peers)
        }
        Request::MeshExec {
            node,
            command,
            args,
            cwd,
            timeout_secs,
        } => {
            let state = state.clone();
            let result = blocking(move || {
                state
                    .relay
                    .mesh_exec(node, command, args, cwd, timeout_secs)
            })
            .await?;
            Response::MeshExec(result)
        }
        Request::Inspect { id } => Response::Busy(find(state, id)?.busy()),
        Request::List { cached } => {
            let all: Vec<_> = state.sessions.lock().unwrap().values().cloned().collect();
            let mut list = blocking(move || {
                Ok(all
                    .iter()
                    .map(|s| {
                        if !cached {
                            s.refresh_cwd();
                        }
                        s.info()
                    })
                    .collect::<Vec<_>>())
            })
            .await?;
            list.sort_by_key(|info| info.pid);
            Response::Sessions(list)
        }
        Request::Palette { id, colors } => {
            find(state, id)?.set_palette(colors);
            Response::Ack
        }
        Request::Create {
            colors,
            cwd,
            size,
            shell,
            args,
            mut env,
            scrollback,
        } => {
            // Processes inside this PTY can always use "$RETTY_CLI" send / inbox / peers / exec.
            env.push((
                "RETTY_SOCKET".into(),
                state.socket.to_string_lossy().into_owned(),
            ));
            if let Some(skill) = state.skill_path.as_ref() {
                env.push(("RETTY_SKILL".into(), skill.to_string_lossy().into_owned()));
            }
            if let Some(exe) = state.exe.as_ref() {
                env.push(("RETTY_CLI".into(), exe.to_string_lossy().into_owned()));
                if exe.file_name().is_some_and(|name| name == "daemon")
                    && let Some(dir) = exe.parent()
                {
                    let bin = dir.join("bin");
                    if bin.join("retty").is_file() {
                        let path = env
                            .iter()
                            .rev()
                            .find(|(k, _)| k == "PATH")
                            .map(|(_, v)| v.clone())
                            .or_else(|| std::env::var("PATH").ok())
                            .unwrap_or_else(|| "/usr/bin:/bin".into());
                        env.push(("PATH".into(), format!("{}:{path}", bin.display())));
                    }
                }
            }
            let session = blocking(move || {
                Session::spawn_with_colors(
                    CreateSpec {
                        cwd,
                        size,
                        shell,
                        args,
                        env,
                        scrollback,
                    },
                    colors,
                )
            })
            .await?;
            let info = session.info();
            state.sessions.lock().unwrap().insert(info.id, session);
            terminal_changed(state, Some(terminal_workspace(&info)), None);
            Response::Created(info)
        }
        Request::Input { id, bytes } => {
            if bytes.len() > INPUT_LIMIT {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "input chunk over 64 KiB",
                ));
            }
            let session = find(state, id)?;
            blocking(move || session.input(&bytes)).await?;
            Response::Ack
        }
        Request::Resize { id, size } => {
            find(state, id)?.resize(size)?;
            Response::Ack
        }
        Request::History { id, range, logical } => {
            let session = find(state, id)?;
            let lines = blocking(move || Ok(session.history(range, logical))).await?;
            Response::Lines(lines)
        }
        Request::ClearHistory { id } => {
            find(state, id)?.clear_history();
            Response::Ack
        }
        Request::Snapshot { id, offset } => {
            let session = find(state, id)?;
            let mut frame = if offset == 0 {
                blocking(move || {
                    #[cfg(target_os = "linux")]
                    session.refresh_cwd();
                    Ok(session.frame(0))
                })
                .await?
            } else {
                history_frame(session, offset).await?
            };
            filter_legacy_rgba_pictures(&mut frame.pictures);
            Response::Frame(Box::new(frame))
        }
        Request::Close { id } => {
            let session =
                (state.sessions.lock().unwrap().remove(&id)).ok_or_else(|| not_found(id))?;
            terminal_changed(state, Some(terminal_workspace(&session.info())), Some(id));
            session.close();
            Response::Ack
        }
        Request::Signal { id, signal } => {
            find(state, id)?.signal(signal);
            Response::Ack
        }
        Request::Interval { .. } | Request::Credit => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "interval is only valid on an attach connection",
            ));
        }
        Request::Attach { .. }
        | Request::Retire
        | Request::Observe { .. }
        | Request::Shutdown { .. }
        | Request::Offer { .. }
        | Request::Fetch { .. }
        | Request::MeshSend { .. }
        | Request::CachePut { .. }
        | Request::DialTcp { .. }
        | Request::Mux
        | Request::MuxV2
        | Request::SnapshotGrid { .. }
        | Request::MuxSubscribe { .. }
        | Request::MuxUnsubscribe { .. }
        | Request::MuxCredit { .. }
        | Request::MuxInterval { .. }
        | Request::BoardWait { .. }
        | Request::BoardWatch { .. }
        | Request::BoardWatchStream { .. }
        | Request::BoardWatchSummary
        | Request::Outbox { watch: true } => {
            unreachable!("handled by the connection loop")
        }
    })
}

fn verify_session_identity(
    board: &str,
    actor: &str,
    session_id: Option<&str>,
    sessions: &[crate::SessionInfo],
    allow_human_set_handle: bool,
) -> io::Result<()> {
    let Some(raw) = session_id else {
        return Ok(());
    };
    let normalized = crate::handles::normalize_handle_token(actor).map_err(protocol::invalid)?;
    if allow_human_set_handle && normalized.eq_ignore_ascii_case("human") {
        return Ok(());
    }
    let Ok(sid) = uuid::Uuid::parse_str(raw.trim()) else {
        return Ok(());
    };
    let Some(session) = sessions.iter().find(|s| {
        s.id == sid
            && s.status == Status::Running
            && s.workspace_id.as_deref().unwrap_or("default") == board
    }) else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "session is not an active terminal in this board",
        ));
    };
    let Some(handle) = session.handle.as_deref() else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "terminal session has no assigned board handle",
        ));
    };
    if !handle.eq_ignore_ascii_case(&normalized) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "session identity mismatch: this terminal is '@{handle}', cannot act as '@{normalized}'"
            ),
        ));
    }
    Ok(())
}

fn arm_unpicked_escalation(
    state: &State,
    board_id: String,
    epoch: u64,
    seq: u64,
    not_waiting: Vec<String>,
) {
    if not_waiting.is_empty() {
        return;
    }
    let delay = state.boards.unpicked_delay();
    let st = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        let _ = blocking(move || {
            st.boards
                .check_unpicked_escalation(&board_id, epoch, seq, &not_waiting);
            Ok(())
        })
        .await;
    });
}

async fn holder_sessions(path: &Path) -> io::Result<Vec<crate::SessionInfo>> {
    let mut stream = UnixStream::connect(path).await?;
    match crate::holder::request(&mut stream, &Request::List { cached: true }).await? {
        Response::Sessions(list) => Ok(list),
        _ => Err(protocol::invalid("holder list failed")),
    }
}

async fn sessions_from_holders(
    state: &State,
    require_complete: bool,
) -> io::Result<Vec<crate::SessionInfo>> {
    let sessions = if let Some(pool) = &state.holder {
        let mut all = Vec::new();
        for h in pool.all() {
            match holder_sessions(&h.path).await {
                Ok(list) => all.extend(list),
                // A retiring holder may have left the pool during this request.
                Err(err)
                    if require_complete && pool.all().iter().any(|live| live.path == h.path) =>
                {
                    return Err(err);
                }
                Err(_) => {}
            }
        }
        all
    } else {
        state
            .sessions
            .lock()
            .unwrap()
            .values()
            .map(|s| s.info())
            .collect()
    };
    Ok(sessions)
}

async fn list_all_sessions(state: &State) -> Vec<crate::SessionInfo> {
    sessions_from_holders(state, false)
        .await
        .unwrap_or_default()
}

/// Never allocate a duplicate handle from an incomplete holder list.
async fn identity_sessions(state: &State) -> io::Result<Vec<crate::SessionInfo>> {
    sessions_from_holders(state, true).await
}

async fn resolve_session_reader(
    state: &State,
    board: &str,
    id: SessionId,
) -> io::Result<Option<(String, Option<SessionId>)>> {
    let sessions = identity_sessions(state).await?;
    Ok(sessions
        .iter()
        .find(|s| {
            s.id == id
                && s.status == Status::Running
                && s.workspace_id.as_deref().unwrap_or("default") == board
        })
        .and_then(|s| s.handle.clone())
        .map(|name| (name, Some(id))))
}

async fn resolve_member(
    state: &State,
    board: &str,
    name: &mut String,
    id: Option<SessionId>,
) -> io::Result<Option<SessionId>> {
    *name = crate::handles::normalize_handle_token(name).map_err(protocol::invalid)?;
    if matches!(name.as_str(), "human" | "all" | "system") {
        return Ok(None);
    }
    let sessions = identity_sessions(state).await?;
    if let Some(id) = id {
        *name = sessions
            .iter()
            .find(|s| {
                s.id == id
                    && s.status == Status::Running
                    && s.workspace_id.as_deref().unwrap_or("default") == board
            })
            .and_then(|s| s.handle.clone())
            .ok_or_else(|| not_found(id))?;
        return Ok(Some(id));
    }
    Ok(crate::board::member_session(&sessions, board, name))
}

async fn create_terminal(state: &State, mut request: Request) -> io::Result<Response> {
    let Request::Create { env, .. } = &mut request else {
        unreachable!()
    };
    let _guard = state.identities.lock().await;
    let sessions = identity_sessions(state).await?;
    let value = |key: &str| {
        env.iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
    };
    let workspace = value("RETTY_WORKSPACE_ID").unwrap_or("default");
    let requested = value("RETTY_HANDLE")
        .or_else(|| value("RETTY_AGENT_NAME"))
        .map(crate::handles::normalize_handle)
        .transpose()
        .map_err(protocol::invalid)?;
    let manual = requested.is_some() && value("RETTY_HANDLE_MANUAL") == Some("1");
    let used: Vec<_> = sessions
        .iter()
        .filter(|s| {
            s.status == Status::Running
                && s.workspace_id.as_deref().unwrap_or("default") == workspace
        })
        .filter_map(|s| s.handle.as_deref())
        .collect();
    let handle = match requested {
        Some(name) if !used.contains(&name.as_str()) => name,
        Some(_) if manual => {
            return Err(protocol::invalid(
                "handle already used by another terminal in this workspace",
            ));
        }
        _ => crate::handles::allocate_handle(None, used),
    };
    env.retain(|(key, _)| !matches!(key.as_str(), "RETTY_HANDLE" | "RETTY_HANDLE_MANUAL"));
    env.push(("RETTY_HANDLE".into(), handle));
    env.push((
        "RETTY_HANDLE_MANUAL".into(),
        if manual { "1" } else { "0" }.into(),
    ));
    if let Some(pool) = &state.holder {
        let mut stream = UnixStream::connect(&pool.current.path).await?;
        let response = crate::holder::request(&mut stream, &request).await?;
        if let Response::Created(info) = &response {
            terminal_changed(state, Some(terminal_workspace(info)), None);
        }
        Ok(response)
    } else {
        dispatch(state, request).await
    }
}

async fn sync_handle(
    state: &State,
    id: SessionId,
    handle: String,
    manual: bool,
    agent_active: bool,
) -> io::Result<()> {
    if let Some(pool) = &state.holder {
        let h = pool.owner_by_id(&id);
        let mut stream = UnixStream::connect(&h.path).await?;
        match crate::holder::request(
            &mut stream,
            &Request::SetSessionHandle {
                id,
                handle,
                manual,
                agent_active,
            },
        )
        .await?
        {
            Response::Ack => Ok(()),
            Response::Error { code, message } => Err(io::Error::new(code.into(), message)),
            _ => Err(protocol::invalid(
                "unexpected PTY holder response to session update",
            )),
        }
    } else {
        find(state, id)?.set_handle(handle, manual, agent_active);
        Ok(())
    }
}

async fn wait_for_board(
    state: &State,
    board: &str,
    mut wait: crate::board::BoardWaitRequest,
    session_id: Option<SessionId>,
    reader: &mut OwnedReadHalf,
) -> io::Result<Option<Response>> {
    // Register against one consistent name, then release the identity lock
    // before the long wait so renames and posts can proceed immediately.
    let guard = if session_id.is_some() {
        Some(state.identities.lock().await)
    } else {
        None
    };
    let session_id = if wait.recipient == crate::board::WILDCARD_RECIPIENT {
        None
    } else if session_id.is_some() {
        resolve_member(state, board, &mut wait.recipient, session_id).await?
    } else {
        wait.recipient =
            crate::handles::normalize_handle_token(&wait.recipient).map_err(protocol::invalid)?;
        None
    };
    wait.timeout_secs = wait.timeout_secs.min(crate::board::MAX_WAIT_TIMEOUT_SECS);
    let board_owned = board.to_owned();
    let ((baseline, baseline_epoch, mut updates), _waiter_guard) = {
        let st = Arc::clone(state);
        let b = board_owned.clone();
        let w = wait.clone();
        blocking(move || {
            let cursor = st.boards.subscribe_wait(&b, &w)?;
            let waiter = st.boards.enter_waiter(&b, &w.recipient, session_id);
            Ok((cursor, waiter))
        })
        .await?
    };
    drop(guard);
    let deadline = Instant::now() + Duration::from_secs(wait.timeout_secs);
    loop {
        let polled = {
            let st = Arc::clone(state);
            let b = board_owned.clone();
            let w = wait.clone();
            blocking(move || {
                st.boards
                    .poll_wait(&b, &w, session_id, baseline, baseline_epoch)
            })
            .await?
        };
        if let Some(res) = polled {
            return Ok(Some(Response::BoardWait(res)));
        }
        if wait.timeout_secs == 0 {
            let st = Arc::clone(state);
            let b = board_owned.clone();
            let w = wait.clone();
            let res =
                blocking(move || st.boards.timeout_wait(&b, &w, baseline, baseline_epoch)).await?;
            return Ok(Some(Response::BoardWait(res)));
        }
        tokio::select! {
            biased;
            _ = reader.read_u8() => return Ok(None),
            changed = updates.changed() => {
                if changed.is_err() {
                    let st = Arc::clone(state);
                    let b = board_owned.clone();
                    let w = wait.clone();
                    let res = blocking(move || st.boards.timeout_wait(&b, &w, baseline, baseline_epoch)).await?;
                    return Ok(Some(Response::BoardWait(res)));
                }
            }
            _ = sleep_until(deadline) => {
                // Re-check once at the deadline so messages landing on the boundary are never skipped.
                let final_poll = {
                    let st = Arc::clone(state);
                    let b = board_owned.clone();
                    let w = wait.clone();
                    blocking(move || st.boards.poll_wait(&b, &w, session_id, baseline, baseline_epoch)).await?
                };
                if let Some(res) = final_poll {
                    return Ok(Some(Response::BoardWait(res)));
                }
                let st = Arc::clone(state);
                let b = board_owned.clone();
                let w = wait.clone();
                let res = blocking(move || st.boards.timeout_wait(&b, &w, baseline, baseline_epoch)).await?;
                return Ok(Some(Response::BoardWait(res)));
            }
        }
    }
}

fn list_dir_blocking(path: Option<PathBuf>) -> io::Result<crate::DirListing> {
    const MAX_DIR_ENTRIES: usize = 512;
    const MAX_SCAN_ENTRIES: usize = 4096;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/"));
    let target = match path {
        None => home,
        Some(p) => {
            let raw = p.to_string_lossy();
            if raw.chars().any(char::is_control) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid directory path",
                ));
            }
            if raw.is_empty() || raw == "~" {
                home
            } else if let Some(rest) = raw.strip_prefix("~/") {
                home.join(rest)
            } else if p.is_absolute() {
                p
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "directory path must be absolute",
                ));
            }
        }
    };
    let resolved = std::fs::canonicalize(&target)?;
    if !std::fs::metadata(&resolved)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a directory",
        ));
    }
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&resolved)? {
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.chars().any(char::is_control) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let is_dir = meta.is_dir();
        if !is_dir && !meta.is_file() {
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        entries.push(crate::DirEntryInfo {
            name,
            is_dir,
            bytes: if is_dir { 0 } else { meta.len() },
            modified,
        });
        if entries.len() >= MAX_SCAN_ENTRIES {
            break;
        }
    }
    entries.sort_by(|a, b| {
        (!a.is_dir)
            .cmp(&(!b.is_dir))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    entries.truncate(MAX_DIR_ENTRIES);
    let parent = resolved
        .parent()
        .filter(|p| *p != resolved.as_path())
        .map(Path::to_path_buf);
    Ok(crate::DirListing {
        path: resolved,
        parent,
        entries,
    })
}

async fn read_request(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<io::Result<Request>>> {
    let Some(raw) = read_raw_frame(reader, REQUEST_LIMIT).await? else {
        return Ok(None);
    };
    if raw[0] != 1 {
        return Err(protocol::invalid("unsupported IPC version"));
    }
    Ok(Some(protocol::decode(&raw[5..])))
}

/// Keep a bounded count of outstanding *complete* screens. No deltas
/// depend on an intermediate revision and PTY reads never wait for credit.
async fn read_controls(
    mut reader: OwnedReadHalf,
    interval: watch::Sender<Duration>,
    credits: Option<Arc<tokio::sync::Semaphore>>,
) {
    while let Ok(Some(Ok(request))) = read_request(&mut reader).await {
        match request {
            Request::Interval { ms } => {
                interval.send_replace(clamp_interval(Some(ms)));
            }
            Request::Credit
                if let Some(window) = &credits
                    && window.available_permits() < 2 =>
            {
                window.add_permits(1)
            }
            _ => break,
        }
    }
    if let Some(window) = credits {
        window.close();
    }
}

/// Sends the current screen, then the latest screen after each change, at most once per
/// interval. Nothing queues up behind a slow reader: the watch channel only records that
/// something changed.
async fn stream_frames(
    session: Arc<Session>,
    interval: Duration,
    paced: bool,
    delta: bool,
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
) -> io::Result<()> {
    let (interval_tx, interval_rx) = watch::channel(interval);
    let credits = paced.then(|| Arc::new(tokio::sync::Semaphore::new(2)));
    let controls = tokio::spawn(read_controls(reader, interval_tx, credits.clone()));
    let result = send_frames(session, interval_rx, credits, delta, writer).await;
    controls.abort();
    result
}

async fn history_frame(session: Arc<Session>, offset: usize) -> io::Result<crate::Frame> {
    let mut changes = session.subscribe();
    let cap = std::time::Instant::now() + Duration::from_millis(250);
    loop {
        changes.mark_unchanged();
        let target = Arc::clone(&session);
        let result = blocking(move || {
            #[cfg(target_os = "linux")]
            target.refresh_cwd();
            Ok(target.ready_frame(offset, std::time::Instant::now()))
        })
        .await?;
        let until = match result {
            Ok(frame) => return Ok(frame),
            Err(until) => until,
        };
        // The first update expires normally. A newer update may still be
        // open at the request deadline. Let the client retry instead of
        // returning half a frame or waiting indefinitely under heavy output.
        if std::time::Instant::now() >= cap && until > cap {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "scrollback redraw in progress",
            ));
        }
        tokio::select! {
            _ = sleep_until(until.min(cap).into()) => {},
            _ = changes.changed() => {},
        }
    }
}

async fn history_frame_grid(session: Arc<Session>, offset: usize) -> io::Result<crate::Frame> {
    let mut changes = session.subscribe();
    let cap = std::time::Instant::now() + Duration::from_millis(250);
    loop {
        changes.mark_unchanged();
        let target = Arc::clone(&session);
        let result = blocking(move || {
            #[cfg(target_os = "linux")]
            target.refresh_cwd();
            Ok(target.ready_snapshot_grid(offset, std::time::Instant::now()))
        })
        .await?;
        let until = match result {
            Ok(frame) => return Ok(frame),
            Err(until) => until,
        };
        if std::time::Instant::now() >= cap && until > cap {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "scrollback redraw in progress",
            ));
        }
        tokio::select! {
            _ = sleep_until(until.min(cap).into()) => {},
            _ = changes.changed() => {},
        }
    }
}

/// Legacy Protocol < 24 clients only understand raw `ImageEncoding::Rgba` bitmaps and
/// reject compressed `Png`/`Jpeg` payloads as `InvalidData`. Strip compressed pictures on
/// legacy `< 24` streams/snapshots while keeping Sixel and raw Kitty RGBA working.
fn filter_legacy_rgba_pictures(pictures: &mut Vec<crate::graphics::Picture>) {
    pictures.retain(|p| {
        p.bitmap
            .as_ref()
            .is_none_or(|b| b.format == crate::graphics::ImageEncoding::Rgba)
    });
}

/// Keep frame pacing bypassed briefly after keyboard input on default-cadence streams
/// so echoes are not caught behind a 16 ms sleep when background output arrives first.
/// Explicitly throttled attachments (`interval > MIN_FRAME_INTERVAL_MS`) keep honoring
/// their requested cadence, and flow-control credits (`Semaphore::new(2)`) still bound
/// in-flight frames.
const INPUT_WINDOW: Duration = Duration::from_millis(30);

fn interactive_echo(interval: &watch::Receiver<Duration>, session: &Session) -> bool {
    *interval.borrow() <= Duration::from_millis(MIN_FRAME_INTERVAL_MS)
        && session.in_input_window(INPUT_WINDOW)
}

async fn send_frames(
    session: Arc<Session>,
    mut interval: watch::Receiver<Duration>,
    credits: Option<Arc<tokio::sync::Semaphore>>,
    delta: bool,
    mut writer: OwnedWriteHalf,
) -> io::Result<()> {
    let mut visible = Vec::new();
    let mut inc_state = delta.then(retty_vt::IncrementalState::default);
    let mut sent_clipboard_seq = 0u64;
    let mut changes = session.subscribe();
    let mut input_rx = session.subscribe_input();
    // The first frame reports a fresh process cwd; later frames reuse it (lsof is slow).
    let refreshed = Arc::clone(&session);
    blocking(move || {
        refreshed.refresh_cwd();
        Ok(())
    })
    .await?;
    loop {
        if let Some(window) = &credits {
            let Ok(permit) = window.acquire().await else {
                return Ok(());
            };
            permit.forget();
        }
        // A saturated kernel PTY read (>= 1 KiB) is often part of a multi-read TUI
        // redraw without DEC 2026. Briefly coalesce back-to-back burst reads (<= 2 ms)
        // so mid-redraw cursor positions are not shipped as standalone frames; small
        // interactive keystroke echoes and active input windows proceed with zero delay.
        if !interactive_echo(&interval, &session)
            && session.sync_deadline().is_none()
            && session.output_burst_saturated()
        {
            let coalesce_until = Instant::now() + Duration::from_millis(2);
            while !session.is_closed()
                && !interactive_echo(&interval, &session)
                && session.sync_deadline().is_none()
                && session.output_burst_saturated()
                && Instant::now() < coalesce_until
            {
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { return Ok(()) },
                    input = input_rx.changed() => if input.is_ok() && interactive_echo(&interval, &session) { break },
                    _ = sleep_until(coalesce_until) => break,
                }
            }
        }
        // Linux has a cheap /proc cwd lookup, throttled to 500 ms on active streams.
        // On macOS the initial refresh plus OSC 7 avoids spawning lsof on each update.
        #[cfg(target_os = "linux")]
        session.refresh_cwd_throttled(Duration::from_millis(500));
        // Keep the credit while the cursor is away. A return wakes us
        // immediately. Both wake paths recheck the current update under
        // the parser lock, including updates started as a timer fired.
        let mut frame = loop {
            changes.mark_unchanged();
            if session.is_closed() {
                return Ok(());
            }
            let result = match inc_state.as_mut() {
                Some(state) => session.ready_frame_incremental(0, std::time::Instant::now(), state),
                None => session.ready_frame(0, std::time::Instant::now()),
            };
            let until = match result {
                Ok(frame) => break frame,
                Err(until) => until,
            };
            tokio::select! {
                _ = sleep_until(until.into()) => {},
                changed = changes.changed() => if changed.is_err() { return Ok(()) },
            }
        };
        // Every attachment starts with pixels. Only consecutive frames of
        // this reliable stream may refer to already delivered bitmaps.
        filter_legacy_rgba_pictures(&mut frame.pictures);
        for image in &mut frame.pictures {
            if visible.contains(&image.serial) {
                image.bitmap = None;
            }
        }
        visible.clear();
        visible.extend(frame.pictures.iter().map(|p| p.serial));
        if delta {
            if frame.incremental {
                if let Some((seq, _)) = &frame.clipboard {
                    if *seq == sent_clipboard_seq {
                        frame.clipboard = None;
                    } else {
                        sent_clipboard_seq = *seq;
                    }
                }
            } else {
                sent_clipboard_seq = frame.clipboard.as_ref().map_or(0, |(seq, _)| *seq);
            }
        }
        let exited = frame.session.status != Status::Running;
        let sent = Instant::now();
        write_response(&mut writer, &Response::Frame(Box::new(frame))).await?;
        if exited {
            return writer.shutdown().await;
        }
        // Wait for a change, then for the rest of the interval. Active input windows
        // and interval updates bypass the remaining pacing sleep.
        loop {
            tokio::select! {
                changed = changes.changed() => if changed.is_err() { return Ok(()) } else { break },
                control = interval.changed() => if control.is_err() { return Ok(()) },
            }
        }
        if interactive_echo(&interval, &session) {
            continue;
        }
        loop {
            let wait = *interval.borrow_and_update();
            tokio::select! {
                _ = sleep_until(sent + wait) => break,
                input = input_rx.changed() => {
                    if input.is_ok() && interactive_echo(&interval, &session) {
                        break;
                    }
                }
                control = interval.changed() => if control.is_err() { return Ok(()) },
            }
        }
    }
}

struct MuxSub {
    interval_tx: watch::Sender<Duration>,
    credits: Arc<tokio::sync::Semaphore>,
    task: tokio::task::JoinHandle<()>,
}

async fn serve_mux(
    state: State,
    mut reader: OwnedReadHalf,
    mut writer: OwnedWriteHalf,
    p24: bool,
) -> io::Result<()> {
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    let writer_task = tokio::spawn(async move {
        while let Some(buf) = out_rx.recv().await {
            if writer.write_all(&buf).await.is_err() {
                break;
            }
        }
        let _ = writer.shutdown().await;
    });
    let mut subs: HashMap<SessionId, MuxSub> = HashMap::new();
    while let Some(raw) = read_raw_frame(&mut reader, REQUEST_LIMIT).await? {
        if raw[0] == protocol::BINARY_MUX_CREDIT_FRAME {
            if let Ok(id) = protocol::decode_mux_credit(&raw[5..])
                && let Some(sub) = subs.get(&id)
                && sub.credits.available_permits() < 2
            {
                sub.credits.add_permits(1);
            }
            continue;
        }
        if raw[0] == protocol::BINARY_INPUT_FRAME {
            let Ok((id, bytes)) = protocol::decode_binary_input_body(&raw[5..]) else {
                continue;
            };
            let res = match find(&state, id) {
                Ok(session) => {
                    let payload = bytes.to_vec();
                    blocking(move || session.input(&payload)).await
                }
                Err(err) => Err(err),
            };
            if out_tx
                .send(protocol::encode_mux_ack(id, res.as_ref().err()))
                .await
                .is_err()
            {
                break;
            }
            continue;
        }
        let Ok(req) = protocol::decode::<Request>(&raw[5..]) else {
            break;
        };
        match req {
            Request::MuxSubscribe { id, interval_ms } => {
                if let Some(old) = subs.remove(&id) {
                    old.task.abort();
                }
                match find(&state, id) {
                    Ok(session) => {
                        let (interval_tx, interval_rx) =
                            watch::channel(clamp_interval(interval_ms));
                        let credits = Arc::new(tokio::sync::Semaphore::new(2));
                        let tx = out_tx.clone();
                        let task = tokio::spawn(send_mux_frames(
                            session,
                            id,
                            interval_rx,
                            Arc::clone(&credits),
                            tx,
                            p24,
                        ));
                        subs.insert(
                            id,
                            MuxSub {
                                interval_tx,
                                credits,
                                task,
                            },
                        );
                    }
                    Err(err) => {
                        let _ = out_tx
                            .send(protocol::encode_mux_ended(
                                id,
                                err.kind().into(),
                                &err.to_string(),
                            ))
                            .await;
                    }
                }
            }
            Request::MuxUnsubscribe { id } => {
                if let Some(old) = subs.remove(&id) {
                    old.task.abort();
                }
            }
            Request::MuxCredit { id } => {
                if let Some(sub) = subs.get(&id)
                    && sub.credits.available_permits() < 2
                {
                    sub.credits.add_permits(1);
                }
            }
            Request::MuxInterval { id, ms } => {
                if let Some(sub) = subs.get(&id) {
                    sub.interval_tx.send_replace(clamp_interval(Some(ms)));
                }
            }
            Request::Resize { id, size } => {
                let res = find(&state, id).and_then(|s| s.resize(size));
                let _ = out_tx
                    .send(protocol::encode_mux_ack(id, res.as_ref().err()))
                    .await;
            }
            Request::Palette { id, colors } => {
                let res = find(&state, id).map(|s| s.set_palette(colors));
                let _ = out_tx
                    .send(protocol::encode_mux_ack(id, res.as_ref().err()))
                    .await;
            }
            Request::ClearHistory { id } => {
                let res = find(&state, id).map(|s| s.clear_history());
                let _ = out_tx
                    .send(protocol::encode_mux_ack(id, res.as_ref().err()))
                    .await;
            }
            Request::Close { id } => {
                let res = match state.sessions.lock().unwrap().remove(&id) {
                    Some(session) => {
                        terminal_changed(
                            &state,
                            Some(terminal_workspace(&session.info())),
                            Some(id),
                        );
                        session.close();
                        Ok(())
                    }
                    None => Err(not_found(id)),
                };
                if let Some(old) = subs.remove(&id) {
                    old.task.abort();
                }
                let _ = out_tx
                    .send(protocol::encode_mux_ack(id, res.as_ref().err()))
                    .await;
            }
            _ => {}
        }
    }
    for (_, sub) in subs {
        sub.task.abort();
    }
    drop(out_tx);
    let _ = writer_task.await;
    Ok(())
}

async fn send_mux_frames(
    session: Arc<Session>,
    id: SessionId,
    mut interval: watch::Receiver<Duration>,
    credits: Arc<tokio::sync::Semaphore>,
    out_tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    p24: bool,
) {
    let mut visible = Vec::new();
    let mut grid_state = retty_vt::GridWireState::default();
    let mut delta_enc = protocol::MuxDeltaEncoder::default();
    let mut sent_clipboard_seq = 0u64;
    let mut changes = session.subscribe();
    let mut input_rx = session.subscribe_input();
    let refreshed = Arc::clone(&session);
    if blocking(move || {
        refreshed.refresh_cwd();
        Ok(())
    })
    .await
    .is_err()
    {
        return;
    }
    loop {
        let Ok(permit) = credits.acquire().await else {
            return;
        };
        permit.forget();
        if !interactive_echo(&interval, &session)
            && session.sync_deadline().is_none()
            && session.output_burst_saturated()
        {
            let coalesce_until = Instant::now() + Duration::from_millis(2);
            while !session.is_closed()
                && !interactive_echo(&interval, &session)
                && session.sync_deadline().is_none()
                && session.output_burst_saturated()
                && Instant::now() < coalesce_until
            {
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { return },
                    input = input_rx.changed() => if input.is_ok() && interactive_echo(&interval, &session) { break },
                    _ = sleep_until(coalesce_until) => break,
                }
            }
        }
        #[cfg(target_os = "linux")]
        session.refresh_cwd_throttled(Duration::from_millis(500));
        let mut frame = loop {
            changes.mark_unchanged();
            if session.is_closed() {
                let _ = out_tx
                    .send(protocol::encode_mux_ended(
                        id,
                        protocol::ErrorCode::NotFound,
                        "session closed",
                    ))
                    .await;
                return;
            }
            let ready = if p24 {
                session.ready_frame_grid_v2(0, std::time::Instant::now(), &mut grid_state)
            } else {
                session.ready_frame_grid(0, std::time::Instant::now(), &mut grid_state)
            };
            match ready {
                Ok(frame) => break frame,
                Err(until) => {
                    tokio::select! {
                        _ = sleep_until(until.into()) => {},
                        changed = changes.changed() => if changed.is_err() { return },
                    }
                }
            }
        };
        let exited = frame.session.status != Status::Running;
        let sent = Instant::now();
        let encoded = if p24 {
            let Ok(encoded) = delta_enc.encode_frame(&frame) else {
                return;
            };
            encoded
        } else {
            filter_legacy_rgba_pictures(&mut frame.pictures);
            for image in &mut frame.pictures {
                if visible.contains(&image.serial) {
                    image.bitmap = None;
                }
            }
            visible.clear();
            visible.extend(frame.pictures.iter().map(|p| p.serial));
            if frame.incremental {
                if let Some((seq, _)) = &frame.clipboard {
                    if *seq == sent_clipboard_seq {
                        frame.clipboard = None;
                    } else {
                        sent_clipboard_seq = *seq;
                    }
                }
            } else {
                sent_clipboard_seq = frame.clipboard.as_ref().map_or(0, |(seq, _)| *seq);
            }
            let Ok(encoded) = protocol::encode_binary_viewport_frame(&frame) else {
                return;
            };
            encoded
        };
        if out_tx.send(encoded).await.is_err() {
            return;
        }
        if exited {
            let _ = out_tx
                .send(protocol::encode_mux_ended(
                    id,
                    protocol::ErrorCode::NotConnected,
                    "session exited",
                ))
                .await;
            return;
        }
        loop {
            tokio::select! {
                changed = changes.changed() => if changed.is_err() { return } else { break },
                control = interval.changed() => if control.is_err() { return },
            }
        }
        if interactive_echo(&interval, &session) {
            continue;
        }
        loop {
            let wait = *interval.borrow_and_update();
            tokio::select! {
                _ = sleep_until(sent + wait) => break,
                input = input_rx.changed() => {
                    if input.is_ok() && interactive_echo(&interval, &session) {
                        break;
                    }
                }
                control = interval.changed() => if control.is_err() { return },
            }
        }
    }
}
