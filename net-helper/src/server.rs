//! Linux Unix domain socket RPC server for `retty-net-helper`.
//!
//! Security boundaries:
//! - Authenticates every connecting client via kernel `SO_PEERCRED` (`uid`, `pid`).
//! - Verifies `/proc/<target_pid>/status` real UID matches the caller's `SO_PEERCRED.uid`
//!   (unless caller is root `uid == 0`) so no user can attach another user's process.
//! - Scopes every cgroup directory strictly under `<cgroup_root>/session-<uid>-<session_id>`.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, RawFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use crate::bpf_maps::{BpfBackend, CgroupCfg, RETTY_CG_FLAG_BLOCK_IPV6, TakeOrigDst};
use crate::protocol::{
    BINARY_LOOKUP_MAGIC, BINARY_LOOKUP_REQ_LEN, BINARY_STATUS_ERROR, BINARY_STATUS_FORBIDDEN,
    BINARY_STATUS_NOT_FOUND, HELPER_PROTOCOL_VERSION, HelperRequest, HelperResponse,
    MAX_RPC_LINE_BYTES, build_id, decode_binary_lookup_req, encode_binary_lookup_err,
    encode_binary_lookup_ok, valid_session_id,
};

#[derive(Clone, Copy, Debug)]
struct PeerCred {
    uid: u32,
}

fn peer_cred(stream: &UnixStream) -> io::Result<PeerCred> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(PeerCred { uid: cred.uid })
}

/// Reads the real UID of `pid` from `/proc/<pid>/status`.
fn process_real_uid(pid: u32) -> io::Result<u32> {
    let content = fs::read_to_string(format!("/proc/{pid}/status"))?;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("Uid:")
            && let Some(first) = rest.split_whitespace().next()
            && let Ok(uid) = first.parse::<u32>()
        {
            return Ok(uid);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("cannot determine Uid for pid {pid}"),
    ))
}

/// Collects live descendant PIDs of `root_pid` owned by `owner_uid` (or any UID when `owner_uid == 0`).
/// Capped at 2048 PIDs to stay bounded under fork-heavy workloads.
fn collect_descendants(root_pid: u32, owner_uid: u32) -> Vec<u32> {
    let mut children_by_ppid: HashMap<u32, Vec<u32>> = HashMap::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == root_pid {
            continue;
        }
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some((_, after)) = stat.rsplit_once(')') else {
            continue;
        };
        // Fields after `)`: state, ppid, ...
        let mut fields = after.split_whitespace();
        let _state = fields.next();
        let Some(ppid) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        children_by_ppid.entry(ppid).or_default().push(pid);
    }
    let mut out = Vec::new();
    let mut stack = vec![root_pid];
    while let Some(cur) = stack.pop() {
        let Some(kids) = children_by_ppid.get(&cur) else {
            continue;
        };
        for &kid in kids {
            if out.len() >= 2048 {
                return out;
            }
            if owner_uid == 0 || process_real_uid(kid).is_ok_and(|u| u == owner_uid) {
                out.push(kid);
                stack.push(kid);
            }
        }
    }
    out
}

pub const INHERITED_LISTENER_FD_ENV: &str = "RETTY_NET_HELPER_INHERIT_FD";

#[derive(Clone, Debug)]
pub struct ExecSpec {
    pub exe: PathBuf,
    pub args: Vec<OsString>,
}

struct WakePipe {
    read_fd: RawFd,
    write_fd: RawFd,
}

impl WakePipe {
    fn new() -> io::Result<Self> {
        let mut fds = [-1 as libc::c_int; 2];
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            read_fd: fds[0],
            write_fd: fds[1],
        })
    }

    fn wake(&self) {
        let byte = [1u8; 1];
        unsafe {
            let _ = libc::write(self.write_fd, byte.as_ptr() as *const libc::c_void, 1);
        }
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            let rc = unsafe {
                libc::read(
                    self.read_fd,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if rc <= 0 {
                break;
            }
        }
    }
}

impl Drop for WakePipe {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.read_fd);
            libc::close(self.write_fd);
        }
    }
}

struct RpcFlightGuard<'a> {
    state: &'a Mutex<ReloadSync>,
    cv: &'a Condvar,
}

impl<'a> RpcFlightGuard<'a> {
    fn new(state: &'a Mutex<ReloadSync>, cv: &'a Condvar) -> Self {
        state.lock().unwrap().active_ops += 1;
        Self { state, cv }
    }
}

impl Drop for RpcFlightGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.state.lock().unwrap();
        guard.active_ops = guard.active_ops.saturating_sub(1);
        if guard.active_ops == 0 {
            self.cv.notify_all();
        }
    }
}

#[derive(Default)]
struct ReloadSync {
    running: bool,
    reload_requested: bool,
    active_ops: usize,
    active_stop: Option<Arc<AtomicBool>>,
}

/// Claims a listening Unix domain socket FD inherited across an in-place `execve` reload.
pub fn take_inherited_listener() -> Option<UnixListener> {
    let raw = std::env::var_os(INHERITED_LISTENER_FD_ENV);
    // Clear immediately before spawning background threads so child tools never inherit it.
    unsafe {
        std::env::remove_var(INHERITED_LISTENER_FD_ENV);
    }
    parse_inherited_listener_str(raw.as_ref().and_then(|s| s.to_str()))
}

fn parse_inherited_listener_str(raw: Option<&str>) -> Option<UnixListener> {
    let fd: RawFd = raw?.parse().ok()?;
    if fd < 3 {
        return None;
    }
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut stat) } != 0 {
        return None;
    }
    if (stat.st_mode & libc::S_IFMT) != libc::S_IFSOCK {
        return None;
    }
    let mut addr: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut addr_len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    if unsafe {
        libc::getsockname(
            fd,
            (&mut addr as *mut libc::sockaddr_storage).cast::<libc::sockaddr>(),
            &mut addr_len,
        )
    } != 0
        || addr.ss_family != libc::AF_UNIX as libc::sa_family_t
    {
        return None;
    }
    let mut listening: libc::c_int = 0;
    let mut opt_len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ACCEPTCONN,
            (&mut listening as *mut libc::c_int).cast::<libc::c_void>(),
            &mut opt_len,
        )
    } != 0
        || listening == 0
    {
        return None;
    }
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return None;
    }
    let _ = unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
    let listener = unsafe { UnixListener::from_raw_fd(fd) };
    if listener.set_nonblocking(true).is_err() {
        return None;
    }
    Some(listener)
}

fn recover_sessions_from_cgroup_root(cgroup_root: &Path) -> HashMap<(u32, String), SessionEntry> {
    let mut out = HashMap::new();
    let Ok(entries) = fs::read_dir(cgroup_root) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(rest) = name.strip_prefix("session-") else {
            continue;
        };
        let Some((uid_str, session_id)) = rest.split_once('-') else {
            continue;
        };
        let Ok(uid) = uid_str.parse::<u32>() else {
            continue;
        };
        if !valid_session_id(session_id) {
            continue;
        }
        if let Ok(meta) = fs::metadata(&path)
            && meta.is_dir()
        {
            out.insert(
                (uid, session_id.to_owned()),
                SessionEntry {
                    cgroup_dir: path,
                    cgroup_id: meta.ino(),
                },
            );
        }
    }
    out
}

struct SessionEntry {
    cgroup_dir: PathBuf,
    cgroup_id: u64,
}

/// Shared state for `retty-net-helper serve`.
pub struct HelperServer {
    socket_path: PathBuf,
    cgroup_root: PathBuf,
    write_cgroup_procs: bool,
    backend: Arc<dyn BpfBackend>,
    sessions: Mutex<HashMap<(u32, String), SessionEntry>>,
    hot_reload_enabled: AtomicBool,
    reload_sync: Mutex<ReloadSync>,
    reload_cv: Condvar,
    wake_pipe: Option<WakePipe>,
}

impl HelperServer {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(
        socket_path: PathBuf,
        cgroup_root: PathBuf,
        write_cgroup_procs: bool,
        backend: Arc<dyn BpfBackend>,
    ) -> Self {
        Self::new_with_recovery(
            socket_path,
            cgroup_root,
            write_cgroup_procs,
            write_cgroup_procs,
            backend,
        )
    }

    pub fn new_with_recovery(
        socket_path: PathBuf,
        cgroup_root: PathBuf,
        write_cgroup_procs: bool,
        recover_sessions: bool,
        backend: Arc<dyn BpfBackend>,
    ) -> Self {
        let sessions = if recover_sessions {
            recover_sessions_from_cgroup_root(&cgroup_root)
        } else {
            HashMap::new()
        };
        Self {
            socket_path,
            cgroup_root,
            write_cgroup_procs,
            backend,
            sessions: Mutex::new(sessions),
            hot_reload_enabled: AtomicBool::new(false),
            reload_sync: Mutex::new(ReloadSync::default()),
            reload_cv: Condvar::new(),
            wake_pipe: WakePipe::new().ok(),
        }
    }

    /// Binds `socket_path` and serves requests until `stop` becomes `true`.
    #[cfg(test)]
    pub fn run(self: Arc<Self>, stop: Arc<AtomicBool>) -> io::Result<()> {
        self.run_with_reload(stop, None, None)
    }

    /// Serves requests (optionally reusing an inherited Unix listener across in-place reload)
    /// and executes `reexec` seamlessly when [`HelperRequest::Reload`] is authorized.
    pub fn run_with_reload(
        self: Arc<Self>,
        stop: Arc<AtomicBool>,
        inherited_listener: Option<UnixListener>,
        reexec: Option<ExecSpec>,
    ) -> io::Result<()> {
        if let Some(parent) = self.socket_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir_all(&self.cgroup_root)?;

        let listener = if let Some(existing) = inherited_listener {
            crate::diag::info(
                "server",
                &format!(
                    "reloaded in-place on {} (ebpf_ready={}, ipv6_ready={})",
                    self.socket_path.display(),
                    self.backend.is_ready(),
                    self.backend.is_ipv6_ready()
                ),
            );
            existing
        } else {
            let _ = fs::remove_file(&self.socket_path);
            let listener = UnixListener::bind(&self.socket_path)?;
            crate::diag::info(
                "server",
                &format!(
                    "listening on {} (ebpf_ready={}, ipv6_ready={})",
                    self.socket_path.display(),
                    self.backend.is_ready(),
                    self.backend.is_ipv6_ready()
                ),
            );
            // Allow local unprivileged users to reach the socket; every RPC is authenticated
            // individually via kernel `SO_PEERCRED` + `/proc/<pid>` ownership checks.
            let _ = fs::set_permissions(&self.socket_path, fs::Permissions::from_mode(0o666));
            listener.set_nonblocking(true)?;
            listener
        };

        self.hot_reload_enabled
            .store(reexec.is_some(), Ordering::Release);
        {
            let mut sync = self.reload_sync.lock().unwrap();
            sync.reload_requested = false;
            sync.running = true;
            sync.active_stop = Some(Arc::clone(&stop));
        }

        let wake_fd = self.wake_pipe.as_ref().map(|p| p.read_fd).unwrap_or(-1);
        let mut pfds = [
            libc::pollfd {
                fd: listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let nfds: libc::nfds_t = if wake_fd >= 0 { 2 } else { 1 };

        while !stop.load(Ordering::Acquire) {
            let ready = unsafe { libc::poll(pfds.as_mut_ptr(), nfds, 200) };
            if ready < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if wake_fd >= 0
                && (pfds[1].revents & libc::POLLIN) != 0
                && let Some(pipe) = &self.wake_pipe
            {
                pipe.drain();
            }
            if stop.load(Ordering::Acquire) {
                break;
            }
            if ready == 0 || (pfds[0].revents & libc::POLLIN) == 0 {
                continue;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    let srv = Arc::clone(&self);
                    let stop_flag = Arc::clone(&stop);
                    let _ = thread::Builder::new()
                        .name("retty-net-helper-rpc".into())
                        .spawn(move || {
                            let _ = srv.handle_client(stream, &stop_flag);
                        });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(_) => break,
            }
        }

        let do_reload = {
            let mut sync = self.reload_sync.lock().unwrap();
            sync.running = false;
            sync.active_stop = None;
            self.reload_cv.notify_all();
            sync.reload_requested
        };

        if do_reload && let Some(spec) = reexec {
            let guard = self.reload_sync.lock().unwrap();
            let _ =
                self.reload_cv
                    .wait_timeout_while(guard, std::time::Duration::from_secs(2), |s| {
                        s.active_ops > 0
                    });
            let raw_fd = listener.into_raw_fd();
            let flags = unsafe { libc::fcntl(raw_fd, libc::F_GETFD) };
            if flags >= 0 {
                let _ = unsafe { libc::fcntl(raw_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) };
            }
            let err = Command::new(&spec.exe)
                .args(&spec.args)
                .env(INHERITED_LISTENER_FD_ENV, raw_fd.to_string())
                .exec();
            // `exec()` only returns on error: restore CLOEXEC and clean up so systemd restarts cleanly.
            if flags >= 0 {
                let _ = unsafe { libc::fcntl(raw_fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
            }
            drop(unsafe { UnixListener::from_raw_fd(raw_fd) });
            self.cleanup_all();
            let _ = fs::remove_file(&self.socket_path);
            return Err(err);
        }

        {
            let guard = self.reload_sync.lock().unwrap();
            let _ = self.reload_cv.wait_timeout_while(
                guard,
                std::time::Duration::from_millis(250),
                |s| s.active_ops > 0,
            );
        }

        // Clean up all session cgroups & socket file cleanly on exit.
        self.cleanup_all();
        let _ = fs::remove_file(&self.socket_path);
        Ok(())
    }

    fn handle_client(&self, mut stream: UnixStream, stop: &AtomicBool) -> io::Result<()> {
        let _ = stream.set_nonblocking(false);
        let timeout = Some(std::time::Duration::from_secs(2));
        let _ = stream.set_read_timeout(timeout);
        let _ = stream.set_write_timeout(timeout);
        let cred = peer_cred(&stream)?;
        let flight = RpcFlightGuard::new(&self.reload_sync, &self.reload_cv);
        let mut first = [0u8; 1];
        match stream.read_exact(&mut first) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        }
        if first[0] == BINARY_LOOKUP_MAGIC {
            drop(flight);
            return self.serve_binary_lookups(stream, cred, first[0], stop);
        }
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut tail = Vec::new();
        reader
            .by_ref()
            .take(MAX_RPC_LINE_BYTES.saturating_sub(1) as u64)
            .read_until(b'\n', &mut tail)?;
        let mut raw = Vec::with_capacity(1 + tail.len());
        raw.push(first[0]);
        raw.extend_from_slice(&tail);
        let line = String::from_utf8_lossy(&raw);
        let response = match serde_json::from_str::<HelperRequest>(line.trim()) {
            Ok(req) => self.dispatch(cred, req),
            Err(err) => HelperResponse::Error {
                message: format!("invalid request: {err}"),
            },
        };
        let encoded = serde_json::to_string(&response)
            .unwrap_or_else(|_| r#"{"status":"error","message":"encode failed"}"#.to_owned());
        stream.write_all(encoded.as_bytes())?;
        stream.write_all(b"\n")?;
        stream.flush()
    }

    fn serve_binary_lookups(
        &self,
        mut stream: UnixStream,
        cred: PeerCred,
        first_byte: u8,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
        let mut req_buf = [0u8; BINARY_LOOKUP_REQ_LEN];
        req_buf[0] = first_byte;
        stream.read_exact(&mut req_buf[1..])?;
        loop {
            {
                let _op = RpcFlightGuard::new(&self.reload_sync, &self.reload_cv);
                let reply = match decode_binary_lookup_req(req_buf) {
                    Some((client_port, family)) => {
                        match self.lookup_orig_dst(cred, client_port, family) {
                            Ok(TakeOrigDst::Allowed(addr, cgroup_id)) => {
                                encode_binary_lookup_ok(addr, cgroup_id)
                            }
                            Ok(TakeOrigDst::Forbidden) => {
                                encode_binary_lookup_err(BINARY_STATUS_FORBIDDEN)
                            }
                            Ok(TakeOrigDst::NotFound) => {
                                encode_binary_lookup_err(BINARY_STATUS_NOT_FOUND)
                            }
                            Err(_) => encode_binary_lookup_err(BINARY_STATUS_ERROR),
                        }
                    }
                    None => encode_binary_lookup_err(BINARY_STATUS_ERROR),
                };
                stream.write_all(&reply)?;
                stream.flush()?;
            }

            loop {
                if stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                match stream.read_exact(&mut req_buf) {
                    Ok(()) => break,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                    Err(e) => return Err(e),
                }
            }
        }
    }

    fn lookup_orig_dst(
        &self,
        cred: PeerCred,
        client_port: u16,
        family: Option<u8>,
    ) -> io::Result<TakeOrigDst> {
        let sessions = &self.sessions;
        self.backend
            .take_orig_dst_if(family, client_port, &mut |cgroup_id| {
                cred.uid == 0
                    || sessions.lock().is_ok_and(|map| {
                        !map.iter().any(|((owner_uid, _), entry)| {
                            entry.cgroup_id == cgroup_id && *owner_uid != cred.uid
                        })
                    })
            })
    }

    fn dispatch(&self, cred: PeerCred, req: HelperRequest) -> HelperResponse {
        match req {
            HelperRequest::Ping => HelperResponse::Pong {
                protocol: Some(HELPER_PROTOCOL_VERSION),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                build: build_id().to_owned(),
                ebpf_ready: self.backend.is_ready(),
                ipv6_ready: self.backend.is_ipv6_ready(),
                binary_lookup: true,
                hot_reload: self.hot_reload_enabled.load(Ordering::Acquire),
                cgroup_root: self.cgroup_root.display().to_string(),
            },
            HelperRequest::AttachSession {
                session_id,
                pid,
                bridge_port,
                dns_port,
                bridge6_port,
                dns6_port,
                block_ipv6,
            } => self.attach_session(
                cred,
                session_id,
                pid,
                bridge_port,
                dns_port,
                bridge6_port,
                dns6_port,
                block_ipv6,
            ),
            HelperRequest::DetachSession { session_id } => self.detach_session(cred, session_id),
            HelperRequest::LookupOrigDst {
                client_port,
                family,
            } => match self.lookup_orig_dst(cred, client_port, family) {
                Ok(TakeOrigDst::Allowed(addr, cgroup_id)) => HelperResponse::OrigDst {
                    ip: addr.ip().to_string(),
                    port: addr.port(),
                    cgroup_id,
                },
                Ok(TakeOrigDst::Forbidden) => HelperResponse::Error {
                    message: "orig_dst belongs to another uid".into(),
                },
                Ok(TakeOrigDst::NotFound) => HelperResponse::Error {
                    message: format!("no original destination for port {client_port}"),
                },
                Err(err) => HelperResponse::Error {
                    message: err.to_string(),
                },
            },
            HelperRequest::Reload => self.handle_reload(cred),
        }
    }

    fn handle_reload(&self, cred: PeerCred) -> HelperResponse {
        if cred.uid != 0 {
            return HelperResponse::Error {
                message: "reload requires root".into(),
            };
        }
        if !self.hot_reload_enabled.load(Ordering::Acquire) {
            return HelperResponse::Error {
                message: "hot reload unavailable in this server mode".into(),
            };
        }
        let guard = {
            let mut sync = self.reload_sync.lock().unwrap();
            sync.reload_requested = true;
            if let Some(stop) = sync.active_stop.as_ref() {
                stop.store(true, Ordering::Release);
            }
            if let Some(pipe) = &self.wake_pipe {
                pipe.wake();
            }
            sync
        };
        let _ = self
            .reload_cv
            .wait_timeout_while(guard, std::time::Duration::from_secs(2), |s| s.running);
        HelperResponse::Reloading
    }

    #[allow(clippy::too_many_arguments)]
    fn attach_session(
        &self,
        cred: PeerCred,
        session_id: String,
        pid: u32,
        bridge_port: u16,
        dns_port: u16,
        bridge6_port: u16,
        dns6_port: u16,
        block_ipv6: bool,
    ) -> HelperResponse {
        if !valid_session_id(&session_id) || pid == 0 || bridge_port == 0 {
            return HelperResponse::Error {
                message: "invalid session_id, pid, or bridge_port".into(),
            };
        }
        if cred.uid != 0 {
            match process_real_uid(pid) {
                Ok(target_uid) if target_uid == cred.uid => {}
                Ok(_) => {
                    return HelperResponse::Error {
                        message: format!("pid {pid} is not owned by caller uid {}", cred.uid),
                    };
                }
                Err(err) => {
                    return HelperResponse::Error {
                        message: err.to_string(),
                    };
                }
            }
        }

        let dir = self
            .cgroup_root
            .join(format!("session-{}-{session_id}", cred.uid));
        if let Err(err) = fs::create_dir_all(&dir) {
            return HelperResponse::Error {
                message: format!("create cgroup {}: {err}", dir.display()),
            };
        }
        let cgroup_id = match fs::metadata(&dir) {
            Ok(meta) => meta.ino(),
            Err(err) => {
                return HelperResponse::Error {
                    message: format!("stat cgroup {}: {err}", dir.display()),
                };
            }
        };

        let ipv6_active = self.backend.is_ipv6_ready() && bridge6_port != 0;
        let flags = if block_ipv6 && !ipv6_active {
            RETTY_CG_FLAG_BLOCK_IPV6
        } else {
            0
        };
        let cfg = CgroupCfg {
            bridge_port,
            dns_port,
            bridge6_port: if ipv6_active { bridge6_port } else { 0 },
            dns6_port: if ipv6_active { dns6_port } else { 0 },
            flags,
            _pad: 0,
        };
        if let Err(err) = self.backend.upsert_cgroup(cgroup_id, cfg) {
            crate::diag::warn(
                "server",
                &format!("upsert_cgroup {cgroup_id} failed: {err}"),
            );
            let _ = fs::remove_dir(&dir);
            return HelperResponse::Error {
                message: format!("update cgroup_cfg map: {err}"),
            };
        }

        if self.write_cgroup_procs {
            if let Err(err) = fs::write(dir.join("cgroup.procs"), format!("{pid}\n")) {
                crate::diag::warn(
                    "server",
                    &format!("attach pid {pid} to {} failed: {err}", dir.display()),
                );
                let _ = self.backend.delete_cgroup(cgroup_id);
                let _ = fs::remove_dir(&dir);
                return HelperResponse::Error {
                    message: format!("attach pid {pid} to {}: {err}", dir.display()),
                };
            }
            // Best-effort hot-attach live descendant processes (for already-running shells).
            for child_pid in collect_descendants(pid, cred.uid) {
                let _ = fs::write(dir.join("cgroup.procs"), format!("{child_pid}\n"));
            }
        }

        self.sessions.lock().unwrap().insert(
            (cred.uid, session_id),
            SessionEntry {
                cgroup_dir: dir,
                cgroup_id,
            },
        );
        HelperResponse::Attached {
            cgroup_id,
            ipv6_active,
        }
    }

    fn detach_session(&self, cred: PeerCred, session_id: String) -> HelperResponse {
        if !valid_session_id(&session_id) {
            return HelperResponse::Error {
                message: "invalid session_id".into(),
            };
        }
        if let Some(entry) = self
            .sessions
            .lock()
            .unwrap()
            .remove(&(cred.uid, session_id))
        {
            let _ = self.backend.delete_cgroup(entry.cgroup_id);
            if self.write_cgroup_procs {
                let detached = self.cgroup_root.join("detached");
                let _ = fs::create_dir_all(&detached);
                if let Ok(procs) = fs::read_to_string(entry.cgroup_dir.join("cgroup.procs")) {
                    for line in procs.lines() {
                        let pid = line.trim();
                        if !pid.is_empty() {
                            let _ = fs::write(detached.join("cgroup.procs"), format!("{pid}\n"));
                        }
                    }
                }
            }
            let _ = fs::remove_dir(&entry.cgroup_dir);
        }
        HelperResponse::Detached
    }

    fn cleanup_all(&self) {
        let entries: Vec<SessionEntry> = self
            .sessions
            .lock()
            .unwrap()
            .drain()
            .map(|(_, v)| v)
            .collect();
        for entry in entries {
            let _ = self.backend.delete_cgroup(entry.cgroup_id);
            let _ = fs::remove_dir(&entry.cgroup_dir);
        }
    }
}

/// Sends one blocking JSON-line RPC to `socket_path` (used by `status` and tests).
pub fn rpc_call(socket_path: &Path, req: &HelperRequest) -> io::Result<HelperResponse> {
    let mut stream = UnixStream::connect(socket_path)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(std::time::Duration::from_secs(2)))?;
    let mut payload = serde_json::to_string(req).map_err(io::Error::other)?;
    payload.push('\n');
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    reader.read_line(&mut line)?;
    serde_json::from_str(line.trim()).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bpf_maps::MockBpfBackend;
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};

    #[test]
    fn unix_socket_rpc_enforces_peercred_dual_stack_and_manages_session_cgroups() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("helper.sock");
        let cg_root = dir.path().join("retty.slice");
        let backend = Arc::new(MockBpfBackend::default());
        backend.insert_orig_dst(
            54321,
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(198, 18, 0, 7), 443)),
            101,
        );
        backend.insert_orig_dst(
            54321,
            SocketAddr::V6(SocketAddrV6::new(
                "2001:2:0:7e77::7".parse::<Ipv6Addr>().unwrap(),
                443,
                0,
                0,
            )),
            202,
        );

        let stop = Arc::new(AtomicBool::new(false));
        let server = Arc::new(HelperServer::new(
            sock.clone(),
            cg_root.clone(),
            false,
            Arc::clone(&backend) as _,
        ));
        let run_srv = Arc::clone(&server);
        let run_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let _ = run_srv.run(run_stop);
        });

        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }

        // 1. Ping reports build fingerprint, ebpf_ready, and ipv6_ready.
        let pong = rpc_call(&sock, &HelperRequest::Ping).unwrap();
        assert_eq!(
            pong,
            HelperResponse::Pong {
                protocol: Some(HELPER_PROTOCOL_VERSION),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                build: build_id().to_owned(),
                ebpf_ready: true,
                ipv6_ready: true,
                binary_lookup: true,
                hot_reload: false,
                cgroup_root: cg_root.display().to_string(),
            }
        );

        // 2. Attach our own process succeeds and populates dual-stack cgroup_cfg.
        let my_pid = std::process::id();
        let att = rpc_call(
            &sock,
            &HelperRequest::AttachSession {
                session_id: "test-sess-1".into(),
                pid: my_pid,
                bridge_port: 41000,
                dns_port: 41001,
                bridge6_port: 41002,
                dns6_port: 41003,
                block_ipv6: true,
            },
        )
        .unwrap();
        let (cg_id, ipv6_active) = match att {
            HelperResponse::Attached {
                cgroup_id,
                ipv6_active,
            } => (cgroup_id, ipv6_active),
            other => panic!("expected Attached, got {other:?}"),
        };
        assert!(ipv6_active);
        assert_eq!(
            backend.cgroups.lock().unwrap().get(&cg_id),
            Some(&CgroupCfg {
                bridge_port: 41000,
                dns_port: 41001,
                bridge6_port: 41002,
                dns6_port: 41003,
                flags: 0,
                _pad: 0,
            })
        );

        // 3. Attaching a foreign-owned or nonexistent PID is rejected cleanly.
        let my_uid = unsafe { libc::geteuid() };
        if my_uid != 0 && process_real_uid(1).is_ok_and(|uid| uid != my_uid) {
            let err = rpc_call(
                &sock,
                &HelperRequest::AttachSession {
                    session_id: "hijack".into(),
                    pid: 1,
                    bridge_port: 41000,
                    dns_port: 41001,
                    bridge6_port: 0,
                    dns6_port: 0,
                    block_ipv6: false,
                },
            )
            .unwrap();
            assert!(matches!(err, HelperResponse::Error { .. }));
        }
        let missing = rpc_call(
            &sock,
            &HelperRequest::AttachSession {
                session_id: "missing-pid".into(),
                pid: u32::MAX,
                bridge_port: 41000,
                dns_port: 41001,
                bridge6_port: 0,
                dns6_port: 0,
                block_ipv6: false,
            },
        )
        .unwrap();
        assert!(matches!(missing, HelperResponse::Error { .. }));

        // 4. LookupOrigDst distinguishes IPv4 and IPv6 on identical ephemeral port.
        let dst4 = rpc_call(
            &sock,
            &HelperRequest::LookupOrigDst {
                client_port: 54321,
                family: Some(4),
            },
        )
        .unwrap();
        assert_eq!(
            dst4,
            HelperResponse::OrigDst {
                ip: "198.18.0.7".into(),
                port: 443,
                cgroup_id: 101,
            }
        );
        let dst6 = rpc_call(
            &sock,
            &HelperRequest::LookupOrigDst {
                client_port: 54321,
                family: Some(6),
            },
        )
        .unwrap();
        assert_eq!(
            dst6,
            HelperResponse::OrigDst {
                ip: "2001:2:0:7e77::7".into(),
                port: 443,
                cgroup_id: 202,
            }
        );
        let second = rpc_call(
            &sock,
            &HelperRequest::LookupOrigDst {
                client_port: 54321,
                family: None,
            },
        )
        .unwrap();
        assert!(matches!(second, HelperResponse::Error { .. }));

        // 5. Detach cleans up cgroup_cfg entry and session directory.
        let det = rpc_call(
            &sock,
            &HelperRequest::DetachSession {
                session_id: "test-sess-1".into(),
            },
        )
        .unwrap();
        assert_eq!(det, HelperResponse::Detached);
        assert!(!backend.cgroups.lock().unwrap().contains_key(&cg_id));

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }

    #[test]
    fn lookup_orig_dst_checks_owner_before_deleting_and_accepts_legacy_families() {
        let backend = Arc::new(MockBpfBackend::default());
        let dir = tempfile::tempdir().unwrap();
        let cg_root = dir.path().join("cg");
        std::fs::create_dir_all(&cg_root).unwrap();
        let server = HelperServer::new(dir.path().join("h.sock"), cg_root, false, backend.clone());

        backend.insert_orig_dst(55000, "198.18.0.9:443".parse().unwrap(), 777);
        backend.insert_orig_dst(55000, "[2001:2:0:7e77::9]:443".parse().unwrap(), 888);
        server.sessions.lock().unwrap().insert(
            (1000, "other".into()),
            SessionEntry {
                cgroup_id: 777,
                cgroup_dir: dir.path().join("other"),
            },
        );

        // Unauthorized foreign UID must be rejected WITHOUT deleting the entry.
        let denied = server.dispatch(
            PeerCred { uid: 2000 },
            HelperRequest::LookupOrigDst {
                client_port: 55000,
                family: Some(2),
            },
        );
        assert!(matches!(denied, HelperResponse::Error { .. }));

        // Real owner (using legacy Linux AF_INET=2) still retrieves the untouched entry.
        let ok4 = server.dispatch(
            PeerCred { uid: 1000 },
            HelperRequest::LookupOrigDst {
                client_port: 55000,
                family: Some(2),
            },
        );
        assert_eq!(
            ok4,
            HelperResponse::OrigDst {
                ip: "198.18.0.9".into(),
                port: 443,
                cgroup_id: 777,
            }
        );

        // Legacy Linux AF_INET6=10 resolves IPv6 cleanly without colliding with IPv4.
        let ok6 = server.dispatch(
            PeerCred { uid: 1000 },
            HelperRequest::LookupOrigDst {
                client_port: 55000,
                family: Some(10),
            },
        );
        assert_eq!(
            ok6,
            HelperResponse::OrigDst {
                ip: "2001:2:0:7e77::9".into(),
                port: 443,
                cgroup_id: 888,
            }
        );
    }

    #[test]
    fn persistent_binary_lookup_handles_multiple_requests_and_uid_isolation() {
        use crate::protocol::{
            BINARY_LOOKUP_RESP_LEN, decode_binary_lookup_resp, encode_binary_lookup_req,
        };

        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("bin-helper.sock");
        let cg_root = dir.path().join("retty.slice");
        let backend = Arc::new(MockBpfBackend::default());
        let my_uid = unsafe { libc::geteuid() };
        backend.insert_orig_dst(41001, "198.18.0.11:443".parse().unwrap(), 11);
        backend.insert_orig_dst(41001, "[2001:2:0:7e77::11]:8443".parse().unwrap(), 12);
        backend.insert_orig_dst(41002, "198.18.0.12:80".parse().unwrap(), 99);

        let stop = Arc::new(AtomicBool::new(false));
        let server = Arc::new(HelperServer::new(
            sock.clone(),
            cg_root,
            false,
            Arc::clone(&backend) as _,
        ));
        if my_uid != 0 {
            server.sessions.lock().unwrap().insert(
                (my_uid.wrapping_add(1), "foreign".into()),
                SessionEntry {
                    cgroup_id: 99,
                    cgroup_dir: dir.path().join("foreign"),
                },
            );
        }
        let run_srv = Arc::clone(&server);
        let run_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let _ = run_srv.run(run_stop);
        });
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }

        let mut stream = UnixStream::connect(&sock).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut roundtrip = |port: u16, fam: Option<u8>| {
            stream
                .write_all(&encode_binary_lookup_req(port, fam))
                .unwrap();
            stream.flush().unwrap();
            let mut resp = [0u8; BINARY_LOOKUP_RESP_LEN];
            stream.read_exact(&mut resp).unwrap();
            decode_binary_lookup_resp(resp)
        };

        assert_eq!(
            roundtrip(41001, Some(4)).unwrap(),
            ("198.18.0.11:443".parse().unwrap(), 11)
        );
        assert_eq!(
            roundtrip(41001, Some(6)).unwrap(),
            ("[2001:2:0:7e77::11]:8443".parse().unwrap(), 12)
        );
        assert_eq!(roundtrip(41001, Some(4)), Err(BINARY_STATUS_NOT_FOUND));
        if my_uid != 0 {
            assert_eq!(roundtrip(41002, Some(4)), Err(BINARY_STATUS_FORBIDDEN));
        }

        drop(stream);
        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }

    #[test]
    fn reload_requires_root_and_session_recovery_restores_uid_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let cg_root = dir.path().join("retty.slice");
        let s1 = cg_root.join("session-1000-abc_123");
        let bad_name = cg_root.join("session-1000-bad name");
        let bad_uid = cg_root.join("session-notauid-abc");
        let detached = cg_root.join("detached");
        fs::create_dir_all(&s1).unwrap();
        fs::create_dir_all(&bad_name).unwrap();
        fs::create_dir_all(&bad_uid).unwrap();
        fs::create_dir_all(&detached).unwrap();

        let backend = Arc::new(MockBpfBackend::default());
        let server = HelperServer::new(dir.path().join("h.sock"), cg_root, true, backend.clone());
        let expected_cg_id = fs::metadata(&s1).unwrap().ino();
        {
            let sessions = server.sessions.lock().unwrap();
            let entry = sessions
                .get(&(1000, "abc_123".into()))
                .expect("recovered active session");
            assert_eq!(entry.cgroup_id, expected_cg_id);
            assert_eq!(sessions.len(), 1);
        }

        // Non-root Reload RPC must be rejected immediately.
        let denied = server.dispatch(PeerCred { uid: 1000 }, HelperRequest::Reload);
        assert!(matches!(denied, HelperResponse::Error { .. }));
        // Even root Reload is rejected when no ReexecConfig was supplied.
        let disabled = server.dispatch(PeerCred { uid: 0 }, HelperRequest::Reload);
        assert!(matches!(disabled, HelperResponse::Error { .. }));

        // Recovered UID ownership protects LookupOrigDst from other UIDs.
        backend.insert_orig_dst(44000, "198.18.0.21:443".parse().unwrap(), expected_cg_id);
        let forbidden = server.dispatch(
            PeerCred { uid: 2000 },
            HelperRequest::LookupOrigDst {
                client_port: 44000,
                family: Some(4),
            },
        );
        assert!(matches!(forbidden, HelperResponse::Error { .. }));

        let allowed = server.dispatch(
            PeerCred { uid: 1000 },
            HelperRequest::LookupOrigDst {
                client_port: 44000,
                family: Some(4),
            },
        );
        assert_eq!(
            allowed,
            HelperResponse::OrigDst {
                ip: "198.18.0.21".into(),
                port: 443,
                cgroup_id: expected_cg_id,
            }
        );

        // Recovered session detaches cleanly on DetachSession.
        let det = server.dispatch(
            PeerCred { uid: 1000 },
            HelperRequest::DetachSession {
                session_id: "abc_123".into(),
            },
        );
        assert_eq!(det, HelperResponse::Detached);
        assert!(!s1.exists());
    }

    #[test]
    fn inherited_listener_fd_validates_sockets_and_rejects_non_sockets() {
        assert!(parse_inherited_listener_str(None).is_none());
        assert!(parse_inherited_listener_str(Some("0")).is_none());
        assert!(parse_inherited_listener_str(Some("2")).is_none());
        assert!(parse_inherited_listener_str(Some("not-an-fd")).is_none());

        // Regular file FD must be rejected (`S_ISSOCK` guard).
        let file = tempfile::tempfile().unwrap();
        let file_fd = file.as_raw_fd().to_string();
        assert!(parse_inherited_listener_str(Some(&file_fd)).is_none());

        // Non-listening UnixStream socket must be rejected (`SO_ACCEPTCONN` guard).
        let (stream_a, _stream_b) = UnixStream::pair().unwrap();
        let stream_fd = stream_a.as_raw_fd().to_string();
        assert!(parse_inherited_listener_str(Some(&stream_fd)).is_none());

        // Bound UnixListener FD is reclaimed cleanly with FD_CLOEXEC restored.
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("inherit.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let raw_fd = listener.into_raw_fd();
        let fd_str = raw_fd.to_string();
        let claimed = parse_inherited_listener_str(Some(&fd_str)).expect("claim socket fd");
        let flags = unsafe { libc::fcntl(claimed.as_raw_fd(), libc::F_GETFD) };
        assert_ne!(flags & libc::FD_CLOEXEC, 0);
        drop(claimed);
    }
}
