//! Blocking client built on `std` only, so the GUI can call it from plain threads.
use crate::protocol::{
    BINARY_VIEWPORT_FRAME, DaemonInfo, Frame, INPUT_LIMIT, MUX_ACK_FRAME, MUX_ENDED_FRAME,
    REQUEST_LIMIT, RESPONSE_LIMIT, Request, Response, SessionId, SessionInfo, Size,
    decode_binary_viewport_frame, decode_mux_ack, decode_mux_ended, encode_binary_input,
    raw_frame_length, read_message, write_message,
};
use crate::session::CreateSpec;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// Options for [`Client::attach_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachOptions {
    /// Minimum time between frames. The daemon clamps it to 16 ms ..= 5 s. Use a long interval
    /// for terminals that are not visible.
    pub min_interval: Duration,
}

impl Default for AttachOptions {
    fn default() -> Self {
        Self {
            min_interval: Duration::from_millis(16),
        }
    }
}

fn interval_ms(interval: Duration) -> u64 {
    interval.as_millis().try_into().unwrap_or(u64::MAX)
}

fn send_interval(mut stream: &UnixStream, interval: Duration) -> io::Result<()> {
    let request = Request::Interval {
        ms: interval_ms(interval),
    };
    write_message(&mut stream, &request, REQUEST_LIMIT)
}

/// A control connection. Calls are sequential request/response pairs.
#[derive(Debug)]
pub struct Client {
    stream: UnixStream,
}

fn unexpected(response: Response) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("unexpected response: {response:?}"),
    )
}

fn check(response: Response) -> io::Result<Response> {
    match response {
        Response::Error { code, message } => Err(io::Error::new(code.into(), message)),
        response => Ok(response),
    }
}

impl Client {
    pub fn connect(path: &Path) -> io::Result<Client> {
        let stream = UnixStream::connect(path)?;
        stream.set_read_timeout(Some(Duration::from_secs(15)))?;
        stream.set_write_timeout(Some(Duration::from_secs(15)))?;
        Ok(Client { stream })
    }

    fn call(&mut self, request: &Request) -> io::Result<Response> {
        write_message(&mut self.stream, request, REQUEST_LIMIT)?;
        check(read_message(&mut self.stream, RESPONSE_LIMIT)?)
    }

    fn ack(&mut self, request: &Request) -> io::Result<()> {
        match self.call(request)? {
            Response::Ack => Ok(()),
            other => Err(unexpected(other)),
        }
    }

    /// Request a core upgrade, preserving the private holder.
    pub fn retire(&mut self) -> io::Result<()> {
        self.ack(&Request::Retire)
    }

    /// Query the foreground process group at close time (protocol 7).
    pub fn busy(&mut self, id: SessionId) -> io::Result<bool> {
        match self.call(&Request::Inspect { id })? {
            Response::Busy(value) => Ok(value),
            other => Err(unexpected(other)),
        }
    }

    pub fn list(&mut self) -> io::Result<Vec<SessionInfo>> {
        self.list_sessions(false)
    }

    pub(crate) fn list_cached(&mut self) -> io::Result<Vec<SessionInfo>> {
        self.list_sessions(true)
    }

    fn list_sessions(&mut self, cached: bool) -> io::Result<Vec<SessionInfo>> {
        match self.call(&Request::List { cached })? {
            Response::Sessions(list) => {
                for session in &list {
                    session.size.validate()?;
                }
                Ok(list)
            }
            other => Err(unexpected(other)),
        }
    }

    pub fn create(&mut self, spec: CreateSpec) -> io::Result<SessionInfo> {
        self.create_with_colors(spec, None)
    }

    pub fn create_with_colors(
        &mut self,
        spec: CreateSpec,
        colors: Option<crate::queries::Colors>,
    ) -> io::Result<SessionInfo> {
        let CreateSpec {
            cwd,
            size,
            shell,
            args,
            env,
            scrollback,
        } = spec;
        match self.call(&Request::Create {
            colors,
            cwd,
            size,
            shell,
            args,
            env,
            scrollback,
        })? {
            Response::Created(info) => {
                info.size.validate()?;
                Ok(info)
            }
            other => Err(unexpected(other)),
        }
    }

    /// Sends input in chunks of at most 64 KiB. Nothing is resent after an error.
    pub fn input(&mut self, id: SessionId, bytes: &[u8]) -> io::Result<()> {
        bytes.chunks(INPUT_LIMIT).try_for_each(|chunk| {
            self.ack(&Request::Input {
                id,
                bytes: chunk.to_vec(),
            })
        })
    }

    /// Change the palette used for subsequent color queries.
    pub fn set_palette(&mut self, id: SessionId, colors: crate::queries::Colors) -> io::Result<()> {
        self.ack(&Request::Palette { id, colors })
    }

    pub fn resize(&mut self, id: SessionId, size: Size) -> io::Result<()> {
        self.ack(&Request::Resize { id, size })
    }

    /// `offset` is the number of scrollback rows to scroll the viewport up by.
    pub fn snapshot(&mut self, id: SessionId, offset: usize) -> io::Result<Frame> {
        let mut frame = checked_frame(self.call(&Request::Snapshot { id, offset })?, id)?;
        crate::graphics::hydrate(&mut frame.pictures, &[])?;
        Ok(frame)
    }

    /// Read text in display order, including scrollback, with optional inclusive endpoints.
    pub fn history(
        &mut self,
        id: SessionId,
        range: Option<crate::TextRange>,
    ) -> io::Result<Vec<String>> {
        self.history_text(id, range, false)
    }

    pub fn history_text(
        &mut self,
        id: SessionId,
        range: Option<crate::TextRange>,
        logical: bool,
    ) -> io::Result<Vec<String>> {
        match self.call(&Request::History { id, range, logical })? {
            Response::Lines(lines) => Ok(lines),
            other => Err(unexpected(other)),
        }
    }

    pub fn clear_history(&mut self, id: SessionId) -> io::Result<()> {
        self.ack(&Request::ClearHistory { id })
    }

    /// Ends the shell (SIGHUP, then SIGKILL after a grace period) and forgets the session.
    pub fn close(&mut self, id: SessionId) -> io::Result<()> {
        self.ack(&Request::Close { id })
    }

    /// Sends a graceful POSIX signal (`SIGTERM`/`SIGHUP`/`SIGINT`) without forced SIGKILL.
    pub fn signal(&mut self, id: SessionId, signal: crate::SessionSignal) -> io::Result<()> {
        self.ack(&Request::Signal { id, signal })
    }

    /// Version handshake. Daemons older than protocol 2 answer with an error (unknown request):
    /// treat any error as incompatible.
    pub fn hello(&mut self) -> io::Result<DaemonInfo> {
        match self.call(&Request::Hello)? {
            Response::Hello(info) => Ok(info),
            other => Err(unexpected(other)),
        }
    }

    /// Stops the daemon after ending all sessions and removing its socket. While any shell is
    /// still running this fails with `ResourceBusy` unless `force` is set.
    pub fn shutdown(&mut self, force: bool) -> io::Result<()> {
        self.ack(&Request::Shutdown { force })
    }

    /// Configures this daemon's built-in jump/relay server listener (persisted in `relay.json`).
    pub fn set_relay_server(
        &mut self,
        enable: bool,
        listen: Option<String>,
        token: Option<String>,
    ) -> io::Result<crate::RelayStatus> {
        match self.call(&Request::RelayServer {
            enable,
            listen,
            token,
        })? {
            Response::RelayStatus(status) => Ok(status),
            other => Err(unexpected(other)),
        }
    }

    /// Registers or removes an outbound mirror agent hosted inside this daemon.
    pub fn set_relay_agent(
        &mut self,
        server: String,
        node: String,
        token: String,
        target: Option<String>,
        remove: bool,
    ) -> io::Result<crate::RelayStatus> {
        match self.call(&Request::RelayAgent {
            server,
            node,
            token,
            target,
            remove,
        })? {
            Response::RelayStatus(status) => Ok(status),
            other => Err(unexpected(other)),
        }
    }

    /// Queries the daemon's built-in jump/relay server and outbound agent status.
    pub fn relay_status(&mut self) -> io::Result<crate::RelayStatus> {
        match self.call(&Request::RelayStatus)? {
            Response::RelayStatus(status) => Ok(status),
            other => Err(unexpected(other)),
        }
    }

    /// Updates this daemon's persisted mesh security policy (`allow_exec`, `allow_send`).
    pub fn set_relay_policy(
        &mut self,
        allow_exec: Option<bool>,
        allow_send: Option<bool>,
    ) -> io::Result<crate::RelayStatus> {
        match self.call(&Request::RelayPolicy {
            allow_exec,
            allow_send,
        })? {
            Response::RelayStatus(status) => Ok(status),
            other => Err(unexpected(other)),
        }
    }

    /// Lists online daemon peers reachable through connected relay hubs or this daemon's local hub.
    pub fn mesh_peers(&mut self) -> io::Result<Vec<crate::MeshPeer>> {
        match self.call(&Request::MeshPeers)? {
            Response::MeshPeers(peers) => Ok(peers),
            other => Err(unexpected(other)),
        }
    }

    /// Executes a command directly on a remote peer's `retty-daemon` via relay hub (no SSH).
    pub fn mesh_exec(
        &mut self,
        node: String,
        command: String,
        args: Vec<String>,
        cwd: Option<std::path::PathBuf>,
        timeout_secs: Option<u64>,
    ) -> io::Result<crate::MeshExecResult> {
        let clamped = crate::mesh::clamp_timeout_secs(timeout_secs);
        let _ = self
            .stream
            .set_read_timeout(Some(Duration::from_secs(clamped.saturating_add(30))));
        let res = self.call(&Request::MeshExec {
            node,
            command,
            args,
            cwd,
            timeout_secs: Some(clamped),
        });
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(15)));
        match res? {
            Response::MeshExec(out) => Ok(out),
            other => Err(unexpected(other)),
        }
    }

    pub fn board_show(
        &mut self,
        board: String,
        tail: Option<usize>,
        task_only: bool,
        full: bool,
    ) -> io::Result<crate::BoardSnapshot> {
        self.board_show_archive(board, tail, task_only, full, None)
    }

    pub fn board_show_archive(
        &mut self,
        board: String,
        tail: Option<usize>,
        task_only: bool,
        full: bool,
        archive: Option<String>,
    ) -> io::Result<crate::BoardSnapshot> {
        match self.call(&Request::BoardShow {
            board,
            tail,
            task_only,
            full,
            archive,
        })? {
            Response::BoardSnapshot(snap) => Ok(snap),
            other => Err(unexpected(other)),
        }
    }

    /// Fetches a complete board snapshot (the task and all messages without truncation),
    /// optionally targeting an immutable archive snapshot.
    pub fn board_export_snapshot(
        &mut self,
        board: String,
        archive: Option<String>,
    ) -> io::Result<crate::BoardSnapshot> {
        // Bound each scan to the initial tail. Concurrent appends can be
        // picked up by the next watch. Never splice together different rounds
        // or silently export a partial history after a concurrent deletion.
        for _ in 0..3 {
            let mut snap =
                self.board_show_archive(board.clone(), Some(0), false, false, archive.clone())?;
            let mut cursor = 0;
            snap.messages.clear();
            // Silent task saves advance the wait cursor without creating a post.
            while snap.messages.len() < snap.total_messages {
                let page = self.board_read(
                    board.clone(),
                    crate::BoardReadQuery {
                        after: Some(cursor),
                        archive: archive.clone(),
                        limit: Some(crate::board::MAX_QUERY_LIMIT),
                        ..Default::default()
                    },
                )?;
                if page.epoch != snap.epoch {
                    break;
                }
                let previous = cursor;
                for message in page
                    .messages
                    .into_iter()
                    .take_while(|m| m.seq <= snap.latest_seq)
                {
                    cursor = message.seq;
                    snap.messages.push(message);
                }
                if cursor <= previous || !page.has_more {
                    break;
                }
            }
            if snap.messages.len() == snap.total_messages {
                return Ok(snap);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "board changed during export, retry the operation",
        ))
    }

    pub fn board_read(
        &mut self,
        board: String,
        query: crate::BoardReadQuery,
    ) -> io::Result<crate::BoardReadResult> {
        self.board_read_for_session(board, query, None)
    }

    pub fn board_read_for_session(
        &mut self,
        board: String,
        query: crate::BoardReadQuery,
        session_id: Option<SessionId>,
    ) -> io::Result<crate::BoardReadResult> {
        match self.call(&Request::BoardRead {
            board,
            query,
            session_id,
        })? {
            Response::BoardRead(res) => Ok(res),
            other => Err(unexpected(other)),
        }
    }

    pub fn board_search(
        &mut self,
        board: String,
        query: crate::BoardSearchQuery,
    ) -> io::Result<crate::BoardSearchResult> {
        match self.call(&Request::BoardSearch { board, query })? {
            Response::BoardSearch(res) => Ok(res),
            other => Err(unexpected(other)),
        }
    }

    pub fn board_task(
        &mut self,
        board: String,
        task: crate::BoardTaskOp,
    ) -> io::Result<crate::BoardTaskResult> {
        self.board_task_at(board, None, task)
    }

    /// Reject a stale edit if the board has been cleared or archived.
    pub fn board_task_at(
        &mut self,
        board: String,
        expect_epoch: Option<u64>,
        task: crate::BoardTaskOp,
    ) -> io::Result<crate::BoardTaskResult> {
        match self.call(&Request::BoardTask {
            board,
            expect_epoch,
            task,
        })? {
            Response::BoardTask(res) => Ok(res),
            other => Err(unexpected(other)),
        }
    }

    pub fn board_post(
        &mut self,
        board: String,
        post: crate::BoardPostRequest,
    ) -> io::Result<crate::BoardPostedResult> {
        self.board_post_at(board, None, post)
    }

    /// Reject a stale edit if the board has been cleared or archived.
    pub fn board_post_at(
        &mut self,
        board: String,
        expect_epoch: Option<u64>,
        post: crate::BoardPostRequest,
    ) -> io::Result<crate::BoardPostedResult> {
        match self.call(&Request::BoardPost {
            board,
            expect_epoch,
            post,
        })? {
            Response::BoardPosted(res) => Ok(res),
            other => Err(unexpected(other)),
        }
    }

    pub fn board_wait(
        &mut self,
        board: String,
        wait: crate::BoardWaitRequest,
    ) -> io::Result<crate::BoardWaitResult> {
        self.board_wait_for_session(board, wait, None)
    }

    /// Follow a terminal through renames. Explicitly watching a different address
    /// or the complete public timeline leaves the subscription name-based.
    pub fn board_wait_for_session(
        &mut self,
        board: String,
        mut wait: crate::BoardWaitRequest,
        session_id: Option<crate::SessionId>,
    ) -> io::Result<crate::BoardWaitResult> {
        wait.timeout_secs = wait.timeout_secs.min(crate::board::MAX_WAIT_TIMEOUT_SECS);
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(
            wait.timeout_secs.saturating_add(15),
        )));
        let res = self.call(&Request::BoardWait {
            board,
            wait,
            session_id,
        });
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(15)));
        match res? {
            Response::BoardWait(out) => Ok(out),
            other => Err(unexpected(other)),
        }
    }

    /// Mark explicit message numbers in a single round as read. Already read,
    /// self-authored, and unrelated posts never count as new acknowledgements.
    pub fn board_ack(
        &mut self,
        board: String,
        reader: String,
        epoch: u64,
        seqs: Vec<u64>,
    ) -> io::Result<Vec<u64>> {
        self.board_ack_for_session(board, reader, None, epoch, seqs)
    }

    pub fn board_ack_for_session(
        &mut self,
        board: String,
        reader: String,
        session_id: Option<SessionId>,
        epoch: u64,
        seqs: Vec<u64>,
    ) -> io::Result<Vec<u64>> {
        match self.call(&Request::BoardAck {
            board,
            session_id,
            reader,
            epoch,
            seqs,
        })? {
            Response::BoardAck(updated) => Ok(updated),
            other => Err(unexpected(other)),
        }
    }

    pub fn board_status(
        &mut self,
        board: String,
        session_id: SessionId,
        status: Option<crate::BoardMemberStatus>,
    ) -> io::Result<crate::BoardMember> {
        self.board_status_with_context(board, session_id, status, None, None)
    }

    pub fn board_status_with_context(
        &mut self,
        board: String,
        session_id: SessionId,
        status: Option<crate::BoardMemberStatus>,
        scope: Option<String>,
        branch: Option<String>,
    ) -> io::Result<crate::BoardMember> {
        match self.call(&Request::BoardStatus {
            board,
            session_id,
            status,
            scope,
            branch,
        })? {
            Response::BoardMember(member) => Ok(member),
            other => Err(unexpected(other)),
        }
    }

    /// Park until either content or the roster changes. Only use a revision
    /// advertised by a live snapshot. Closing the handle cancels this request.
    pub fn board_watch(&mut self, board: String, revision: u64) -> io::Result<crate::BoardChange> {
        self.stream.set_read_timeout(None)?;
        let result = self
            .call(&Request::BoardWatch { board, revision })
            .and_then(|response| match response {
                Response::BoardChange(change) => Ok(change),
                Response::Ack => Ok(crate::BoardChange::Refresh),
                other => Err(unexpected(other)),
            });
        self.stream
            .set_read_timeout(Some(Duration::from_secs(15)))?;
        result
    }

    pub fn board_control(
        &mut self,
        board: String,
        control: crate::BoardControlOp,
    ) -> io::Result<crate::BoardControlResult> {
        self.board_control_at(board, None, control)
    }

    /// Reject a stale edit if the board has been cleared or archived.
    pub fn board_control_at(
        &mut self,
        board: String,
        expect_epoch: Option<u64>,
        control: crate::BoardControlOp,
    ) -> io::Result<crate::BoardControlResult> {
        match self.call(&Request::BoardControl {
            board,
            expect_epoch,
            control,
        })? {
            Response::BoardControl(res) => Ok(res),
            other => Err(unexpected(other)),
        }
    }

    /// Streams an already-open regular file directly to a peer daemon via relay hub (no SSH).
    pub fn mesh_send_file(
        path: &Path,
        node: String,
        name: String,
        file: &mut std::fs::File,
    ) -> io::Result<crate::MeshSendResult> {
        use std::io::{Read, Seek};
        crate::Transfer::check_name(&name)?;
        let bytes = crate::Transfer::input_size(file)?;
        file.rewind()?;
        let mut client = Self::connect(path)?;
        client
            .stream
            .set_read_timeout(Some(Duration::from_secs(60)))?;
        client
            .stream
            .set_write_timeout(Some(Duration::from_secs(60)))?;
        client.ack(&Request::MeshSend { node, name, bytes })?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut remaining = bytes;
        while remaining > 0 {
            let want = (remaining as usize).min(buf.len());
            let n = file.read(&mut buf[..want])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "source changed while sending",
                ));
            }
            use std::io::Write;
            client.stream.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
        match check(read_message(&mut client.stream, RESPONSE_LIMIT)?)? {
            Response::MeshSent(result) => Ok(result),
            other => Err(unexpected(other)),
        }
    }

    /// Opens a dedicated connection that streams frames. Unknown ids fail with `NotFound`.
    pub fn attach(path: &Path, id: SessionId) -> io::Result<Attachment> {
        Self::attach_with(path, id, AttachOptions::default())
    }

    /// Like [`Client::attach`] with a custom minimum frame interval.
    pub fn attach_with(
        path: &Path,
        id: SessionId,
        options: AttachOptions,
    ) -> io::Result<Attachment> {
        let interval_ms =
            (options != AttachOptions::default()).then(|| interval_ms(options.min_interval));
        Self::subscribe(path, id, Request::Attach { id, interval_ms }, false)
    }

    /// Protocol 7 paced read-only stream. Consuming a viewport returns one
    /// unit of credit. No resize or input is implicit in following a session.
    pub fn observe(path: &Path, id: SessionId) -> io::Result<Attachment> {
        Self::subscribe(path, id, Request::Observe { id, delta: false }, true)
    }

    /// Protocol 18 paced read-only stream emitting row-level incremental VT diffs
    /// and eliding repeated OSC 52 clipboard payloads on incremental frames.
    pub fn observe_delta(path: &Path, id: SessionId) -> io::Result<Attachment> {
        Self::subscribe(path, id, Request::Observe { id, delta: true }, true)
    }

    fn subscribe(
        path: &Path,
        id: SessionId,
        request: Request,
        paced: bool,
    ) -> io::Result<Attachment> {
        let mut stream = Self::connect(path)?.stream;
        write_message(&mut stream, &request, REQUEST_LIMIT)?;
        let first = read_frame(&mut stream, id)?;
        // An idle terminal can legitimately produce no frames for hours.
        stream.set_read_timeout(None)?;
        Ok(Attachment {
            id,
            stream,
            pictures: Vec::new(),
            pending: Some(first),
            paced,
            writes: Default::default(),
        })
    }
}

fn read_frame(stream: &mut UnixStream, id: SessionId) -> io::Result<Frame> {
    checked_frame(check(read_message(stream, RESPONSE_LIMIT)?)?, id)
}

fn checked_frame(response: Response, id: SessionId) -> io::Result<Frame> {
    match response {
        Response::Frame(frame) => {
            frame.session.size.validate()?;
            if frame.session.id != id {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "wrong session in frame",
                ));
            }
            if frame.history_rows > crate::session::MAX_SCROLLBACK
                || frame.offset > frame.history_rows
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid history offset",
                ));
            }
            Ok(*frame)
        }
        other => Err(unexpected(other)),
    }
}

/// A frame subscription. Dropping it only ends the subscription, never the session.
#[derive(Debug)]
pub struct Attachment {
    id: SessionId,
    stream: UnixStream,
    pictures: Vec<crate::graphics::Picture>,
    pending: Option<Frame>,
    paced: bool,
    writes: Arc<Mutex<()>>,
}

impl Attachment {
    pub fn id(&self) -> SessionId {
        self.id
    }

    /// Blocks for the next frame. The first is a full snapshot; later ones are the latest screen
    /// after a change. After the final `Status::Exited` frame, or a `Close`, this returns
    /// `UnexpectedEof`.
    pub fn recv(&mut self) -> io::Result<Frame> {
        let mut frame = match self.pending.take() {
            Some(frame) => frame,
            None => read_frame(&mut self.stream, self.id)?,
        };
        crate::graphics::hydrate(&mut frame.pictures, &self.pictures)?;
        self.pictures.clone_from(&frame.pictures);
        if self.paced && frame.session.status == crate::Status::Running {
            let _guard = self.writes.lock().unwrap();
            // The last frame can already be in flight after the peer closed.
            let _ = write_message(&mut self.stream, &Request::Credit, REQUEST_LIMIT);
        }
        Ok(frame)
    }

    /// Unblocks a pending or future `recv` on this attachment.
    pub fn shutdown(&self) -> io::Result<()> {
        self.stream.shutdown(Shutdown::Both)
    }

    /// A handle another thread can use to unblock `recv` while this attachment is borrowed.
    pub fn shutdown_handle(&self) -> io::Result<ShutdownHandle> {
        Ok(ShutdownHandle(
            self.stream.try_clone()?,
            self.writes.clone(),
        ))
    }

    /// Changes the minimum frame interval (clamped by the daemon to 16 ms ..= 5 s) without
    /// re-attaching. Daemons older than protocol 2 end the stream instead.
    pub fn set_interval(&mut self, interval: Duration) -> io::Result<()> {
        let _guard = self.writes.lock().unwrap();
        send_interval(&self.stream, interval)
    }
}

/// Controls an [`Attachment`] from another thread, e.g. while `recv` blocks.
#[derive(Debug)]
pub struct ShutdownHandle(UnixStream, Arc<Mutex<()>>);

impl ShutdownHandle {
    pub fn shutdown(&self) -> io::Result<()> {
        self.0.shutdown(Shutdown::Both)
    }

    /// Same as [`Attachment::set_interval`].
    pub fn set_interval(&self, interval: Duration) -> io::Result<()> {
        let _guard = self.1.lock().unwrap();
        send_interval(&self.0, interval)
    }
}

/// A connection used only for receiving outbox changes, including the initial snapshot.
pub struct FileSubscription(UnixStream);

fn files(response: Response) -> io::Result<Vec<crate::Transfer>> {
    let Response::Files(items) = response else {
        return Err(unexpected(response));
    };
    if items.len() > crate::transfer::MAX_ENTRIES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "too many queued files",
        ));
    }
    for item in &items {
        item.validate()?;
    }
    Ok(items)
}

impl FileSubscription {
    pub fn recv(&mut self) -> io::Result<Vec<crate::Transfer>> {
        files(check(read_message(&mut self.0, RESPONSE_LIMIT)?)?)
    }
    pub fn shutdown_handle(&self) -> io::Result<ShutdownHandle> {
        Ok(ShutdownHandle(self.0.try_clone()?, Default::default()))
    }
}

/// A persistent connection streaming incremental [`crate::BoardWatchEvent`] deltas for one board.
pub struct BoardSubscription(UnixStream);

impl BoardSubscription {
    pub fn recv(&mut self) -> io::Result<crate::BoardWatchEvent> {
        match check(read_message(&mut self.0, RESPONSE_LIMIT)?)? {
            Response::BoardWatchEvent(event) => Ok(event),
            other => Err(unexpected(other)),
        }
    }

    pub fn shutdown_handle(&self) -> io::Result<ShutdownHandle> {
        Ok(ShutdownHandle(self.0.try_clone()?, Default::default()))
    }
}

/// A persistent connection streaming host-wide [`crate::BoardSummaryEntry`] updates.
pub struct BoardSummarySubscription(UnixStream);

impl BoardSummarySubscription {
    pub fn recv(&mut self) -> io::Result<Vec<crate::BoardSummaryEntry>> {
        match check(read_message(&mut self.0, RESPONSE_LIMIT)?)? {
            Response::BoardSummary(entries) => Ok(entries),
            other => Err(unexpected(other)),
        }
    }

    pub fn shutdown_handle(&self) -> io::Result<ShutdownHandle> {
        Ok(ShutdownHandle(self.0.try_clone()?, Default::default()))
    }
}

impl Client {
    pub fn board_watch_stream(
        path: &Path,
        board: String,
        revision: u64,
    ) -> io::Result<BoardSubscription> {
        let mut client = Self::connect(path)?;
        client.ack(&Request::BoardWatchStream { board, revision })?;
        client.stream.set_read_timeout(None)?;
        Ok(BoardSubscription(client.stream))
    }

    pub fn board_watch_summary(path: &Path) -> io::Result<BoardSummarySubscription> {
        let mut client = Self::connect(path)?;
        write_message(
            &mut client.stream,
            &Request::BoardWatchSummary,
            REQUEST_LIMIT,
        )?;
        client.stream.set_read_timeout(None)?;
        Ok(BoardSummarySubscription(client.stream))
    }

    pub fn subscribe_files(path: &Path) -> io::Result<FileSubscription> {
        let mut client = Self::connect(path)?;
        write_message(
            &mut client.stream,
            &Request::Outbox { watch: true },
            REQUEST_LIMIT,
        )?;
        client.stream.set_read_timeout(None)?;
        Ok(FileSubscription(client.stream))
    }

    pub fn outbox(&mut self) -> io::Result<Vec<crate::Transfer>> {
        files(self.call(&Request::Outbox { watch: false })?)
    }

    /// Lists subdirectories and regular files on the daemon host (read-only).
    pub fn list_dir(&mut self, path: Option<&Path>) -> io::Result<crate::DirListing> {
        match self.call(&Request::ListDir {
            path: path.map(Path::to_path_buf),
        })? {
            Response::Dir(listing) => Ok(listing),
            other => Err(unexpected(other)),
        }
    }

    /// Submit an already-open regular file. Only the basename crosses the wire.
    pub fn send_file(
        path: &Path,
        name: String,
        file: &mut std::fs::File,
    ) -> io::Result<crate::Transfer> {
        use std::io::{Read, Seek};
        crate::Transfer::check_name(&name)?;
        let bytes = crate::Transfer::input_size(file)?;
        file.rewind()?;
        let mut client = Self::connect(path)?;
        client
            .stream
            .set_read_timeout(Some(Duration::from_secs(60)))?;
        client
            .stream
            .set_write_timeout(Some(Duration::from_secs(60)))?;
        client.ack(&Request::Offer { name, bytes })?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut remaining = bytes;
        while remaining > 0 {
            let want = (remaining as usize).min(buf.len());
            let n = file.read(&mut buf[..want])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "source changed while sending",
                ));
            }
            use std::io::Write;
            client.stream.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
        match check(read_message(&mut client.stream, RESPONSE_LIMIT)?)? {
            Response::Queued(item) => {
                item.validate()?;
                Ok(item)
            }
            other => Err(unexpected(other)),
        }
    }

    /// Stream a bounded suffix to a caller-supplied sink. An interrupted
    /// receiver can reconnect with the length it wrote so far.
    pub fn fetch_file(
        path: &Path,
        expected: &crate::Transfer,
        offset: u64,
        write: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        Self::connect(path)?.download(expected, offset, write)
    }

    /// Allows a view to interrupt a board watch or download, independent of the
    /// terminal or outbox subscription on the same machine.
    pub fn shutdown_handle(&self) -> io::Result<ShutdownHandle> {
        Ok(ShutdownHandle(self.stream.try_clone()?, Default::default()))
    }

    /// A transfer consumes this connection. Other requests remain independent.
    pub fn download(
        mut self,
        expected: &crate::Transfer,
        offset: u64,
        write: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        expected.validate()?;
        if offset > expected.bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "resume offset exceeds file length",
            ));
        }
        let remaining = expected.bytes - offset;
        let paced = remaining > crate::flow_control::INITIAL && self.hello()?.protocol >= 5;
        let started = std::time::Instant::now();
        let reply = self.call(&Request::Fetch {
            id: expected.id,
            offset,
            paced,
        })?;
        let rtt = paced.then(|| started.elapsed());
        if !matches!(reply, Response::Queued(ref item) if item == expected) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "queued file identity changed",
            ));
        }
        let result = crate::flow_control::receive(&mut self.stream, remaining, rtt, write);
        if result.is_err() {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }
        result
    }

    pub fn received(&mut self, item: &crate::Transfer) -> io::Result<()> {
        self.ack(&Request::Received {
            id: item.id,
            sha256: item.sha256.clone(),
        })
    }

    /// Opens a bidirectional TCP tunnel to `host:port` through the daemon host.
    pub fn dial_tcp(path: &Path, host: &str, port: u16) -> io::Result<UnixStream> {
        let mut client = Self::connect(path)?;
        let timeout = Some(Duration::from_secs(10));
        client.stream.set_read_timeout(timeout)?;
        client.stream.set_write_timeout(timeout)?;
        client.ack(&Request::DialTcp {
            host: host.to_owned(),
            port,
        })?;
        client.stream.set_read_timeout(None)?;
        client.stream.set_write_timeout(None)?;
        Ok(client.stream)
    }

    /// Streams a file directly over `daemon.sock` into `~/.retty/{cache|inbox}/<uuid>/<name>`
    /// with a trailing 32-byte raw SHA-256 verification digest.
    pub fn put_cache<R: std::io::Read>(
        path: &Path,
        name: &str,
        bytes: u64,
        inbox: bool,
        reader: &mut R,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> io::Result<std::path::PathBuf> {
        use sha2::{Digest, Sha256};
        use std::io::Write;
        use std::sync::atomic::Ordering;

        crate::Transfer::check_name(name)?;
        if bytes > crate::MAX_FILE_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "file exceeds 4 GiB",
            ));
        }
        let mut client = Self::connect(path)?;
        client
            .stream
            .set_read_timeout(Some(Duration::from_secs(60)))?;
        client
            .stream
            .set_write_timeout(Some(Duration::from_secs(60)))?;
        client.ack(&Request::CachePut {
            name: name.to_owned(),
            bytes,
            inbox,
        })?;
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut remaining = bytes;
        while remaining > 0 {
            if cancel.load(Ordering::Acquire) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let want = (remaining as usize).min(buf.len());
            let n = reader.read(&mut buf[..want])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "source truncated during cache upload",
                ));
            }
            client.stream.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
            remaining -= n as u64;
        }
        let digest = hash.finalize();
        client.stream.write_all(digest.as_slice())?;
        client.stream.flush()?;
        match check(read_message(&mut client.stream, RESPONSE_LIMIT)?)? {
            Response::CachePath(target) => Ok(target),
            other => Err(unexpected(other)),
        }
    }
}

/// One ordered control stream, up to four requests awaiting ACK. The writer
/// runs off the window thread and the reader never replays failed input.
pub struct Pipeline {
    stream: UnixStream,
    pending: mpsc::SyncSender<Option<Instant>>,
    reader: std::thread::JoinHandle<io::Result<()>>,
    binary_input: bool,
}

impl Client {
    pub fn pipeline(self, abort: Option<ShutdownHandle>) -> io::Result<Pipeline> {
        self.pipeline_with_options(false, abort, |_| {})
    }

    /// Opens an ordered control pipeline, optionally framing `input()` as
    /// raw binary packets (`0x82`) without JSON byte-array encoding. `on_ack`
    /// runs on the ACK reader thread and must not block or re-enter this pipeline.
    pub fn pipeline_with_options(
        self,
        binary_input: bool,
        abort: Option<ShutdownHandle>,
        mut on_ack: impl FnMut(Duration) + Send + 'static,
    ) -> io::Result<Pipeline> {
        let mut rx = self.stream.try_clone()?;
        let (pending, tasks) = mpsc::sync_channel::<Option<Instant>>(3);
        let reader = std::thread::Builder::new()
            .name("retty-control-acks".into())
            .spawn(move || {
                for submitted in tasks {
                    let ack = read_message(&mut rx, RESPONSE_LIMIT).and_then(check);
                    if !matches!(ack, Ok(Response::Ack)) {
                        let _ = rx.shutdown(Shutdown::Both);
                        if let Some(handle) = abort {
                            let _ = handle.shutdown();
                        }
                        return Err(match ack {
                            Ok(other) => unexpected(other),
                            Err(error) => error,
                        });
                    }
                    if let Some(started) = submitted {
                        on_ack(started.elapsed());
                    }
                }
                Ok(())
            })?;
        Ok(Pipeline {
            stream: self.stream,
            pending,
            reader,
            binary_input,
        })
    }
}

impl Pipeline {
    fn submit(&mut self, request: Request) -> io::Result<()> {
        self.pending
            .send(matches!(&request, Request::Input { .. }).then(Instant::now))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        if let Err(error) = write_message(&mut self.stream, &request, REQUEST_LIMIT) {
            let _ = self.stream.shutdown(Shutdown::Both);
            return Err(error);
        }
        Ok(())
    }
    pub fn input(&mut self, id: SessionId, bytes: &[u8]) -> io::Result<()> {
        if !self.binary_input {
            return bytes.chunks(INPUT_LIMIT).try_for_each(|chunk| {
                self.submit(Request::Input {
                    id,
                    bytes: chunk.to_vec(),
                })
            });
        }
        use std::io::Write;
        bytes.chunks(INPUT_LIMIT).try_for_each(|chunk| {
            self.pending
                .send(Some(Instant::now()))
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
            let frame = encode_binary_input(id, chunk)?;
            if let Err(error) = self.stream.write_all(&frame) {
                let _ = self.stream.shutdown(Shutdown::Both);
                return Err(error);
            }
            Ok(())
        })
    }
    pub fn resize(&mut self, id: SessionId, size: Size) -> io::Result<()> {
        self.submit(Request::Resize { id, size })
    }
    pub fn close(&mut self, id: SessionId) -> io::Result<()> {
        self.submit(Request::Close { id })
    }
    pub fn clear_history(&mut self, id: SessionId) -> io::Result<()> {
        self.submit(Request::ClearHistory { id })
    }
    pub fn set_palette(&mut self, id: SessionId, colors: crate::queries::Colors) -> io::Result<()> {
        self.submit(Request::Palette { id, colors })
    }
    pub fn finish(self) -> io::Result<()> {
        drop(self.pending);
        self.reader
            .join()
            .map_err(|_| io::Error::other("control reader failed"))?
    }
}

/// Incoming event on a Protocol 20 multiplexed host connection.
#[derive(Debug)]
pub enum MuxEvent {
    Frame(Box<Frame>),
    Ack {
        id: SessionId,
        error: Option<io::Error>,
    },
    Ended {
        id: SessionId,
        error: io::Error,
    },
}

/// Write half of a Protocol 20 multiplexed host connection.
pub struct MuxWriter(UnixStream);

/// Read half of a Protocol 20 multiplexed host connection.
pub struct MuxReader {
    stream: UnixStream,
    pictures: std::collections::HashMap<SessionId, Vec<crate::graphics::Picture>>,
}

impl Client {
    /// Opens a Protocol 20 multiplexed host connection (handed off directly to `pty-holder`
    /// via `SCM_RIGHTS` when no legacy holder transition is active).
    pub fn open_mux(path: &Path) -> io::Result<(MuxWriter, MuxReader)> {
        let mut client = Self::connect(path)?;
        client.ack(&Request::Mux)?;
        client.stream.set_read_timeout(None)?;
        client.stream.set_write_timeout(None)?;
        let reader_stream = client.stream.try_clone()?;
        Ok((
            MuxWriter(client.stream),
            MuxReader {
                stream: reader_stream,
                pictures: std::collections::HashMap::new(),
            },
        ))
    }
}

impl MuxWriter {
    pub fn subscribe(&mut self, id: SessionId, interval_ms: Option<u64>) -> io::Result<()> {
        write_message(
            &mut self.0,
            &Request::MuxSubscribe { id, interval_ms },
            REQUEST_LIMIT,
        )
    }

    pub fn unsubscribe(&mut self, id: SessionId) -> io::Result<()> {
        write_message(&mut self.0, &Request::MuxUnsubscribe { id }, REQUEST_LIMIT)
    }

    pub fn credit(&mut self, id: SessionId) -> io::Result<()> {
        write_message(&mut self.0, &Request::MuxCredit { id }, REQUEST_LIMIT)
    }

    pub fn set_interval(&mut self, id: SessionId, interval: Duration) -> io::Result<()> {
        write_message(
            &mut self.0,
            &Request::MuxInterval {
                id,
                ms: interval_ms(interval),
            },
            REQUEST_LIMIT,
        )
    }

    pub fn input(&mut self, id: SessionId, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        bytes.chunks(INPUT_LIMIT).try_for_each(|chunk| {
            let frame = encode_binary_input(id, chunk)?;
            self.0.write_all(&frame)
        })
    }

    pub fn resize(&mut self, id: SessionId, size: Size) -> io::Result<()> {
        write_message(&mut self.0, &Request::Resize { id, size }, REQUEST_LIMIT)
    }

    pub fn set_palette(&mut self, id: SessionId, colors: crate::queries::Colors) -> io::Result<()> {
        write_message(&mut self.0, &Request::Palette { id, colors }, REQUEST_LIMIT)
    }

    pub fn clear_history(&mut self, id: SessionId) -> io::Result<()> {
        write_message(&mut self.0, &Request::ClearHistory { id }, REQUEST_LIMIT)
    }

    pub fn close(&mut self, id: SessionId) -> io::Result<()> {
        write_message(&mut self.0, &Request::Close { id }, REQUEST_LIMIT)
    }

    pub fn shutdown(&self) -> io::Result<()> {
        self.0.shutdown(Shutdown::Both)
    }

    pub fn shutdown_write(&self) -> io::Result<()> {
        self.0.shutdown(Shutdown::Write)
    }
}

impl MuxReader {
    pub fn recv(&mut self) -> io::Result<MuxEvent> {
        use std::io::Read;
        let mut header = [0u8; 5];
        self.stream.read_exact(&mut header)?;
        let (tag, len) = raw_frame_length(header, RESPONSE_LIMIT)?;
        let mut body = vec![0u8; len];
        self.stream.read_exact(&mut body)?;
        match tag {
            BINARY_VIEWPORT_FRAME => {
                let mut frame = decode_binary_viewport_frame(&body)?;
                frame.session.size.validate()?;
                if frame.history_rows > crate::session::MAX_SCROLLBACK
                    || frame.offset > frame.history_rows
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid history offset",
                    ));
                }
                let prev = self.pictures.entry(frame.session.id).or_default();
                crate::graphics::hydrate(&mut frame.pictures, prev)?;
                prev.clone_from(&frame.pictures);
                Ok(MuxEvent::Frame(Box::new(frame)))
            }
            MUX_ACK_FRAME => {
                let (id, error) = decode_mux_ack(&body)?;
                Ok(MuxEvent::Ack { id, error })
            }
            MUX_ENDED_FRAME => {
                let (id, error) = decode_mux_ended(&body)?;
                self.pictures.remove(&id);
                Ok(MuxEvent::Ended { id, error })
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected mux frame tag",
            )),
        }
    }
}
