//! Non-blocking machine connections. A shared lock serializes bootstrap and SSH
//! changes per machine, never on the Rune thread. No input is queued during login.
mod components;
mod direct;
mod disconnect;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};

use crate::app::AppState;
use crate::config::{Machine, WorkPage};
use crate::deploy::Connection;
use crate::terminal::{SessionStatus, SharedWaker, TerminalSession, wake};
use retty_daemon::{CreateSpec, SessionId, Size};

/// A boolean alone cannot distinguish two requests separated by a quick off/on.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct ShareRequest {
    revision: u64,
    enabled: bool,
}

impl ShareRequest {
    fn next(&mut self, enabled: bool) -> Self {
        self.revision = self.revision.wrapping_add(1);
        self.enabled = enabled;
        *self
    }
}

#[derive(Clone)]
struct PublishedHost {
    control: PathBuf,
    socket: PathBuf,
    description: String,
    home: PathBuf,
    route_id: String,
    route_label: String,
    daemon_build: Option<String>,
    daemon_protocol: Option<u32>,
    daemon_pid: Option<u32>,
    daemon_sessions: Option<usize>,
    platform_os: &'static str,
    platform_arch: &'static str,
}

impl PublishedHost {
    fn from_connection(connection: &Connection) -> Self {
        let info = connection.link.info.as_ref();
        Self {
            control: connection.control(),
            socket: connection.socket(),
            description: connection.description.clone(),
            home: connection.home.clone(),
            route_id: connection.route_id.clone(),
            route_label: connection.route_label.clone(),
            daemon_build: info.map(|i| i.build.clone()),
            daemon_protocol: info.map(|i| i.protocol),
            daemon_pid: info.map(|i| i.pid),
            daemon_sessions: info.map(|i| i.sessions),
            platform_os: connection.platform_os,
            platform_arch: connection.platform_arch,
        }
    }
}

// The UI reads published metadata only. Opening another tab must not hide
// a live master or make a link fall back to a different SSH connection.
struct Host {
    connection: Mutex<Option<Connection>>,
    published: Mutex<Option<PublishedHost>>,
    share: Mutex<ShareRequest>,
    shared_port: AtomicU16,
    share_generation: AtomicU64,
    share_traffic: Mutex<Option<Arc<retty_net::TrafficCounters>>>,
    connection_revision: AtomicU64,
    syncing: AtomicBool,
    logout_risk: AtomicBool,
    warn_logout: AtomicBool,
}

type Shared = Arc<Host>;

struct PreparedHost {
    link: crate::remote::DaemonLink,
    home: PathBuf,
    share_error: Option<(ShareRequest, String)>,
}

impl Host {
    fn new(share: bool) -> Shared {
        Arc::new(Self {
            connection: Mutex::new(None),
            published: Mutex::new(None),
            share: Mutex::new(ShareRequest {
                revision: 0,
                enabled: share,
            }),
            shared_port: AtomicU16::new(0),
            share_generation: AtomicU64::new(0),
            share_traffic: Mutex::new(None),
            connection_revision: AtomicU64::new(0),
            syncing: AtomicBool::new(false),
            logout_risk: Default::default(),
            warn_logout: Default::default(),
        })
    }

    fn publish_share(&self, conn: &Connection) {
        let next_port = conn.shared_port().unwrap_or(0);
        let prev_port = self.shared_port.swap(next_port, Ordering::AcqRel);
        if next_port != 0 && prev_port != next_port {
            self.share_generation.fetch_add(1, Ordering::AcqRel);
        }
        *self.share_traffic.lock().unwrap() = conn.share_traffic_counters();
    }

    fn clear_share(&self) {
        self.shared_port.store(0, Ordering::Release);
        *self.share_traffic.lock().unwrap() = None;
    }

    /// Inbox-only connections reuse the same machine lease, without opening
    /// a PTY, executing page initialization, or starting a new network share.
    fn prepare(
        &self,
        machine: &Machine,
        terminal: bool,
        share_proxy: &Mutex<Option<Arc<retty_net::MixedProxy>>>,
        progress: impl Fn(&str),
        check: impl Fn() -> Result<(), &'static str>,
    ) -> Result<PreparedHost, String> {
        let mut slot = self
            .connection
            .lock()
            .map_err(|_| tr!("host.interrupted"))?;
        check()?;
        // Force a round trip through both OpenSSH and the daemon. A master
        // process and its Unix socket can survive after the network is gone.
        let ready = slot.as_mut().is_some_and(|c| c.probe().is_ok());
        let mut machine = machine.clone();
        let share_req = *self.share.lock().unwrap();
        machine.share_network = terminal && share_req.enabled;
        let mut share_error: Option<(ShareRequest, String)> = None;
        if !ready {
            self.clear_share();
            *self.published.lock().unwrap() = None;
            *slot = None;
            check()?;
            let proxy = machine
                .network_share()
                .and_then(|_| Hosts::ensure_share_proxy(share_proxy).ok());
            let mut connection = Connection::connect_with_proxy(&machine, proxy, &progress)?;
            share_error = connection.take_share_error().map(|err| (share_req, err));
            let risk = connection.logout_risk();
            self.logout_risk.store(risk, Ordering::Release);
            self.warn_logout.store(risk, Ordering::Release);
            *self.published.lock().unwrap() = Some(PublishedHost::from_connection(&connection));
            *slot = Some(connection);
            self.connection_revision.fetch_add(1, Ordering::AcqRel);
        }
        let conn = slot.as_mut().unwrap();
        if terminal {
            if !machine.share_network {
                let _ = conn.share_with_proxy(None, None);
            } else if conn.shared_port().is_none() && share_error.is_none() {
                let proxy = Hosts::ensure_share_proxy(share_proxy).ok();
                if let Err(err) = conn.share_with_proxy(machine.network_share(), proxy) {
                    share_error = Some((share_req, err));
                }
            }
            self.publish_share(conn);
        }
        let link = conn.link.clone();
        let home = conn.home.clone();
        drop(slot);
        check()?;
        Ok(PreparedHost {
            link,
            home,
            share_error,
        })
    }

    /// Run on a recovery worker. Return the connection generation alongside
    /// the result so a late failure cannot tear down its replacement.
    fn probe(&self) -> (u64, Result<(), String>) {
        let revision = self.connection_revision.load(Ordering::Acquire);
        let result = (|| {
            let mut slot = self
                .connection
                .lock()
                .map_err(|_| tr!("host.interrupted"))?;
            let result = slot
                .as_mut()
                .ok_or_else(|| tr!("host.interrupted").into())
                .and_then(Connection::probe);
            if result.is_err() {
                self.clear_share();
                *self.published.lock().unwrap() = None;
                *slot = None;
            }
            result
        })();
        (revision, result)
    }
}

// A newly created shell has no durable owner until the GUI accepts it. If
// disconnect or cancellation wins, close only that shell, never an old PTY.
struct Opened {
    session: Option<Box<TerminalSession>>,
    daemon_handle: Option<String>,
    daemon_handle_manual: bool,
    created: bool,
    run_init: bool,
    share_error: Option<(ShareRequest, String)>,
}

impl Drop for Opened {
    fn drop(&mut self) {
        if self.created
            && let Some(session) = self.session.as_mut()
        {
            session.terminate();
        }
    }
}

struct Discovered {
    socket: PathBuf,
    sessions: Vec<(SessionId, Option<String>, bool, Box<TerminalSession>)>,
}

struct RouteSwitched {
    route_label: String,
    socket: PathBuf,
    sessions: Vec<(usize, Box<TerminalSession>)>,
    previous: Option<Connection>,
}

enum Event {
    Progress(String),
    Ready(Opened),
    Missing,
    Inbox(Result<PathBuf, String>),
    Discovered(Discovered),
    RouteSwitched(Box<RouteSwitched>),
    RouteSwitchFailed {
        route_label: String,
        error: String,
    },
    RelayProvisioned {
        ok: bool,
        message: String,
    },
    DaemonUpgraded {
        reinstalled: bool,
        result: Result<(String, crate::core::host_lifecycle::HostIdentity), String>,
    },
    DaemonUninstalled(Result<(), String>),
    Health {
        probe: u64,
        connection: u64,
        result: Result<(), String>,
    },
    Failed(String),
    Share {
        requested: ShareRequest,
        error: Option<String>,
    },
    Components(components::ComponentsEvent),
}

struct Update {
    host: String,
    source: Shared,
    id: usize,
    request: Weak<()>,
    event: Event,
}

pub struct Hosts {
    direct: HashMap<String, direct::DirectShare>,
    /// Shared desktop-side mixed proxy reused across retries and hosts so OpenSSH's
    /// ControlMaster never retains a stale `permitted_opens` target after a refused `-O forward`.
    share_proxy: Arc<Mutex<Option<Arc<retty_net::MixedProxy>>>>,
    last_share_errors: HashMap<String, String>,
    last_host_errors: HashMap<String, String>,
    entries: HashMap<String, Shared>,
    pending: HashMap<usize, Arc<()>>,
    discovery: HashMap<String, Arc<()>>,
    route_switches: HashMap<String, (String, Arc<()>)>,
    upgrading: HashSet<String>,
    startup_reconcile: HashSet<String>,
    tx: mpsc::Sender<Update>,
    rx: mpsc::Receiver<Update>,
}

impl Default for Hosts {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            direct: HashMap::new(),
            share_proxy: Arc::new(Mutex::new(None)),
            last_share_errors: HashMap::new(),
            last_host_errors: HashMap::new(),
            entries: HashMap::new(),
            pending: HashMap::new(),
            discovery: HashMap::new(),
            route_switches: HashMap::new(),
            upgrading: HashSet::new(),
            startup_reconcile: HashSet::new(),
            tx,
            rx,
        }
    }
}

impl Hosts {
    pub(super) fn ensure_share_proxy(
        slot: &Mutex<Option<Arc<retty_net::MixedProxy>>>,
    ) -> std::io::Result<Arc<retty_net::MixedProxy>> {
        let mut guard = slot.lock().unwrap();
        if let Some(proxy) = guard.as_ref() {
            return Ok(Arc::clone(proxy));
        }
        let proxy = Arc::new(retty_net::MixedProxy::start_system()?);
        *guard = Some(Arc::clone(&proxy));
        Ok(proxy)
    }

    pub fn network(&self, host: &str) -> Option<Arc<dyn retty_net::Connector>> {
        self.entries.get(host).map(|h| {
            Arc::new(components::Network(Arc::downgrade(h))) as Arc<dyn retty_net::Connector>
        })
    }

    pub fn logout_risk(&self, host: &str) -> bool {
        self.entries
            .get(host)
            .is_some_and(|h| h.logout_risk.load(Ordering::Acquire))
    }

    fn published<T>(&self, host: &str, f: impl FnOnce(&PublishedHost) -> Option<T>) -> Option<T> {
        let guard = self.entries.get(host)?.published.lock().ok()?;
        f(guard.as_ref()?)
    }

    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn preview_connected(&mut self, id: &str) {
        // Exercise the normal connected UI without starting a daemon or transport.
        let host = Host::new(false);
        *host.published.lock().unwrap() = Some(PublishedHost {
            control: PathBuf::new(),
            socket: PathBuf::new(),
            description: String::new(),
            home: "/home/alice".into(),
            route_id: crate::config::PRIMARY_ROUTE_ID.into(),
            route_label: String::new(),
            daemon_build: None,
            daemon_pid: None,
            daemon_protocol: None,
            daemon_sessions: None,
            platform_os: "linux",
            platform_arch: "x86_64",
        });
        self.entries.insert(id.to_owned(), host);
    }

    #[cfg(test)]
    pub fn preview_connected_daemon(&mut self, id: &str) {
        let host = Host::new(true);
        *host.published.lock().unwrap() = Some(PublishedHost {
            control: PathBuf::new(),
            socket: PathBuf::new(),
            description: "linux · x86_64".into(),
            home: "/home/alice".into(),
            route_id: crate::config::PRIMARY_ROUTE_ID.into(),
            route_label: String::new(),
            daemon_build: Some(retty_daemon::build_id().into()),
            daemon_pid: Some(4242),
            daemon_protocol: Some(retty_daemon::PROTOCOL_VERSION),
            daemon_sessions: Some(2),
            platform_os: "linux",
            platform_arch: "x86_64",
        });
        self.entries.insert(id.to_owned(), host);
    }

    pub fn connected(&self, host: &str) -> bool {
        self.published(host, |_| Some(())).is_some()
    }

    pub fn control(&self, host: &str) -> Option<PathBuf> {
        self.published(host, |p| Some(p.control.clone()))
    }

    pub fn label(&self, host: &str) -> Option<String> {
        self.published(host, |p| Some(p.description.clone()))
    }

    pub fn daemon_summary_raw(
        &self,
        host: &str,
    ) -> Option<(u32, u32, usize, &'static str, &'static str)> {
        self.published(host, |p| {
            Some((
                p.daemon_protocol?,
                p.daemon_pid?,
                p.daemon_sessions.unwrap_or(0),
                p.platform_os,
                p.platform_arch,
            ))
        })
    }

    pub fn is_upgrading(&self, host: &str) -> bool {
        self.upgrading.contains(host)
    }

    pub fn home(&self, host: &str) -> Option<PathBuf> {
        self.published(host, |p| Some(p.home.clone()))
    }

    pub fn route_id(&self, host: &str) -> Option<String> {
        self.published(host, |p| Some(p.route_id.clone()))
    }

    pub fn route_label(&self, host: &str) -> Option<String> {
        self.published(host, |p| Some(p.route_label.clone()))
    }

    pub fn last_share_error_for(&self, host: &str) -> Option<&str> {
        self.last_share_errors.get(host).map(String::as_str)
    }

    pub fn clear_share_error(&mut self, host: &str) {
        self.last_share_errors.remove(host);
    }

    pub fn last_host_error_for(&self, host: &str) -> Option<&str> {
        self.last_host_errors.get(host).map(String::as_str)
    }

    pub fn clear_host_error(&mut self, host: &str) {
        self.last_host_errors.remove(host);
    }

    #[cfg(test)]
    pub fn set_share_error_for_test(&mut self, host: &str, error: impl Into<String>) {
        self.last_share_errors.insert(host.to_owned(), error.into());
    }

    #[cfg(test)]
    pub fn set_host_error_for_test(&mut self, host: &str, error: impl Into<String>) {
        self.last_host_errors.insert(host.to_owned(), error.into());
    }

    pub fn switching_route(&self, host: &str) -> Option<&str> {
        self.route_switches
            .get(host)
            .map(|(route_id, _)| route_id.as_str())
    }

    pub fn shared_port(&self, host: &str) -> Option<u16> {
        if let Some(plain) = self.direct.get(host) {
            return plain.port;
        }
        let port = self.entries.get(host)?.shared_port.load(Ordering::Acquire);
        (port != 0).then_some(port)
    }

    pub fn share_generation(&self, host: &str) -> u64 {
        if let Some(plain) = self.direct.get(host) {
            return plain.generation;
        }
        self.entries
            .get(host)
            .map_or(0, |e| e.share_generation.load(Ordering::Acquire))
    }

    pub fn share_traffic(&self, host: &str) -> Option<retty_net::TrafficSnapshot> {
        if self.direct.contains_key(host) {
            return self.share_proxy.lock().ok()?.as_ref().map(|p| p.traffic());
        }
        self.entries
            .get(host)?
            .share_traffic
            .lock()
            .ok()?
            .as_ref()
            .map(|c| c.snapshot())
    }

    pub fn has_connections(&self) -> bool {
        self.entries
            .values()
            .any(|entry| entry.published.lock().is_ok_and(|s| s.is_some()))
    }

    // A control process can exit even with no visible terminal. Never wait on an SSH
    // operation here, nor destroy the connection from the UI thread.
    pub fn expire_disconnected(&self) -> bool {
        let mut changed = false;
        for source in self.entries.values() {
            if let Ok(mut lock) = source.connection.try_lock()
                && let Some(connection) = lock.as_mut()
            {
                connection.check_network();
                if !connection.alive() {
                    source.clear_share();
                    changed |= source.published.lock().unwrap().take().is_some();
                } else if connection.shared_port().is_none() {
                    let was = source.shared_port.swap(0, Ordering::AcqRel);
                    if was != 0 {
                        *source.share_traffic.lock().unwrap() = None;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    pub fn syncing(&self, host: &str) -> bool {
        self.entries
            .get(host)
            .is_some_and(|h| h.syncing.load(Ordering::Acquire))
    }

    pub fn cancel(&mut self, id: usize) {
        self.pending.remove(&id);
    }

    /// Coalesced by `Recovery`: at most one probe for a machine at a time.
    pub(crate) fn probe(&self, host: &str, probe: u64, waker: SharedWaker) -> bool {
        let Some(source) = self.entries.get(host).cloned() else {
            return false;
        };
        let tx = self.tx.clone();
        let host = host.to_owned();
        std::thread::spawn(move || {
            let (connection, result) = source.probe();
            let _ = tx.send(Update {
                host,
                source,
                id: 0,
                request: Weak::new(),
                event: Event::Health {
                    probe,
                    connection,
                    result,
                },
            });
            wake(&waker);
        });
        true
    }
}

struct Request {
    colors: crate::queries::Colors,
    scrollback_lines: usize,
    id: usize,
    page: WorkPage,
    machine: Machine,
    handle: Option<String>,
    handle_manual: bool,
    size: (u16, u16),
    cwd: PathBuf,
    previous: Option<SessionId>,
    recovering: bool,
    initialize: bool,
    inherit: Option<SessionId>,
    pending: Weak<()>,
    waker: SharedWaker,
}

impl Request {
    fn open(
        &self,
        source: &Shared,
        share_proxy: &Mutex<Option<Arc<retty_net::MixedProxy>>>,
        progress: impl Fn(&str),
    ) -> Result<Option<Opened>, String> {
        let check_pending = || {
            self.pending
                .upgrade()
                .map(|_| ())
                .ok_or(tr!("host.cancelled"))
        };
        let PreparedHost {
            link,
            home,
            share_error,
        } = source.prepare(&self.machine, true, share_proxy, &progress, check_pending)?;
        let mut machine = self.machine.clone();
        machine.share_network = source.share.lock().unwrap().enabled;
        let mut client = link.client()?;
        let existing = if let Some(previous) = self.previous {
            progress(tr!("host.resume"));
            let list = client.list().map_err(|e| tr!("host.list", error = e))?;
            list.into_iter().find(|i| i.id == previous)
        } else {
            None
        };
        if self.recovering && existing.is_none() {
            return Ok(None);
        }
        let created = existing.is_none();
        let info = if let Some(info) = existing {
            info
        } else {
            check_pending()?;
            progress(tr!("host.creating"));
            // A plain shell does not necessarily emit OSC 7. Its cached
            // prompt directory may still be the original working directory.
            let inherited = if let Some(parent) = self.inherit {
                client
                    .list()
                    .map_err(|e| tr!("host.cwd", error = e))?
                    .into_iter()
                    .find(|i| i.id == parent)
                    .and_then(|i| i.cwd)
            } else {
                None
            };
            let cwd = inherited
                .unwrap_or_else(|| home.join(self.cwd.strip_prefix("~").unwrap_or(&self.cwd)));
            check_pending()?;
            let live_port = source.shared_port.load(Ordering::Acquire);
            let share_gen = source.share_generation.load(Ordering::Acquire);
            let mut env = if live_port != 0 {
                machine.network_share_env_for_port(live_port, share_gen)
            } else {
                Vec::new()
            };
            env.push(("TERM_PROGRAM".into(), "Retty".into()));
            env.push(("RETTY_WORKSPACE_ID".into(), self.page.id.clone()));
            env.push(("RETTY_WORKSPACE_NAME".into(), self.page.name.clone()));
            if let Some(handle) = self.handle.as_deref() {
                env.push(("RETTY_HANDLE".into(), handle.to_owned()));
                env.push((
                    "RETTY_HANDLE_MANUAL".into(),
                    if self.handle_manual { "1" } else { "0" }.into(),
                ));
                if !self.page.env.contains_key("RETTY_AGENT_NAME") {
                    env.push(("RETTY_AGENT_NAME".into(), handle.to_owned()));
                }
            }
            env.extend(self.page.env.iter().map(|(k, v)| (k.clone(), v.clone())));
            client
                .create_with_colors(
                    CreateSpec {
                        cwd: Some(cwd),
                        size: Size {
                            rows: self.size.0.clamp(2, 200),
                            cols: self.size.1.clamp(10, 400),
                        },
                        shell: None,
                        args: Vec::new(),
                        env,
                        scrollback: (link.supports_scrollback()
                            && self.scrollback_lines != crate::config::DEFAULT_SCROLLBACK_LINES)
                            .then_some(self.scrollback_lines),
                    },
                    link.modern().then_some(self.colors),
                )
                .map_err(|e| tr!("host.create", error = e))?
        };
        let session = TerminalSession::from_daemon(
            self.id,
            self.page.id.clone(),
            info.initial_cwd.clone(),
            self.machine.target().display_name(),
            (info.size.rows, info.size.cols),
            info.pid,
            true,
            |waker| link.open_guarded(&info, waker, source.clone()),
            self.waker.clone(),
        );
        let mut session = match session {
            Ok(session) => session,
            Err(e) => {
                if created {
                    link.close(info.id);
                }
                return Err(e);
            }
        };
        session.hosted_remote = true;
        session.seed_daemon_identity(info.handle.clone(), info.handle_manual, info.agent_active);
        Ok(Some(Opened {
            session: Some(Box::new(session)),
            daemon_handle: info.handle.clone(),
            daemon_handle_manual: info.handle_manual,
            created,
            run_init: created && self.initialize,
            share_error,
        }))
    }
}

impl AppState {
    pub fn connect_remote(&mut self, id: usize) {
        self.connect_remote_from(id, None, true);
    }

    pub(crate) fn connect_remote_from(
        &mut self,
        id: usize,
        inherit: Option<SessionId>,
        initialize: bool,
    ) {
        self.connect_mode(id, inherit, false, initialize);
    }

    pub(crate) fn recover_remote(&mut self, id: usize) {
        self.connect_mode(id, None, true, false);
    }

    fn connect_mode(
        &mut self,
        id: usize,
        inherit: Option<SessionId>,
        recovering: bool,
        initialize: bool,
    ) {
        let (page_id, size, cwd, previous) = {
            let Some(session) = self.session(id) else {
                return;
            };
            if !session.hosted_remote || matches!(session.status(), SessionStatus::Connecting(_)) {
                return;
            }
            (
                session.page_id.clone(),
                session.size(),
                session.cwd.clone(),
                session.daemon_id(),
            )
        };
        let Some(page) = self.config.page(&page_id).cloned() else {
            return;
        };
        let Some(machine) = self.config.connection_machine(&page.machine_id) else {
            return;
        };
        let host = machine.id.clone();
        let handle = self.terminal_handle(id).map(str::to_owned);
        let handle_manual = self.terminal_handle_manual(id);
        let pending = Arc::new(());
        let request = Request {
            colors: self.terminal_colors(),
            scrollback_lines: self.config.scrollback_lines,
            pending: Arc::downgrade(&pending),
            id,
            page,
            machine,
            handle,
            handle_manual,
            size,
            cwd,
            previous,
            recovering,
            initialize,
            inherit,
            waker: self.wake.clone(),
        };
        self.session_mut(id)
            .unwrap()
            .disconnect(SessionStatus::Connecting(tr!("host.connecting").into()));
        self.hosts.pending.insert(id, pending);
        let source = self
            .hosts
            .entries
            .entry(host.clone())
            .or_insert_with(|| Host::new(request.machine.share_network))
            .clone();
        let tx = self.hosts.tx.clone();
        let share_proxy = Arc::clone(&self.hosts.share_proxy);
        let result = std::thread::Builder::new()
            .name(format!("retty-connect-{id}"))
            .spawn(move || {
                let send = |event| {
                    let _ = tx.send(Update {
                        host: host.clone(),
                        source: source.clone(),
                        id,
                        request: request.pending.clone(),
                        event,
                    });
                    wake(&request.waker);
                };
                match request.open(&source, &share_proxy, |message| {
                    send(Event::Progress(message.into()))
                }) {
                    Ok(Some(opened)) => send(Event::Ready(opened)),
                    Ok(None) => send(Event::Missing),
                    Err(error) => send(Event::Failed(error)),
                }
            });
        if let Err(e) = result {
            self.hosts.cancel(id);
            self.session_mut(id)
                .unwrap()
                .disconnect(SessionStatus::Lost(e.to_string()));
        }
    }

    /// Connect one explicitly selected server while staying in the inbox.
    pub fn sync_inbox(&mut self, host: &str) {
        if !self.inbox.watching(host) {
            self.connect_control(host);
        }
    }

    /// Connect the daemon for a machine's home, network and files without creating a PTY.
    pub(crate) fn connect_control(&mut self, host: &str) {
        let Some(machine) = self.config.connection_machine(host) else {
            return;
        };
        if machine.is_local() || !machine.remote_daemon {
            return;
        }
        let source = self
            .hosts
            .entries
            .entry(host.to_owned())
            .or_insert_with(|| Host::new(machine.share_network))
            .clone();
        if source.syncing.swap(true, Ordering::AcqRel) {
            return;
        }
        let tx = self.hosts.tx.clone();
        let waker = self.wake.clone();
        let share_proxy = Arc::clone(&self.hosts.share_proxy);
        std::thread::spawn(move || {
            let result = source
                .prepare(&machine, false, &share_proxy, |_| {}, || Ok(()))
                .map(|prepared| prepared.link.socket);
            let _ = tx.send(Update {
                host: machine.id,
                source,
                id: 0,
                request: Weak::new(),
                event: Event::Inbox(result),
            });
            wake(&waker);
        });
    }

    /// Make-Before-Break live route switch (or explicit route connect when offline).
    /// Builds the replacement SSH tunnel in the background, verifies it reaches the
    /// exact same running `retty-daemon`, pre-attaches all active terminals, and swaps
    /// atomically without closing any tab or dropping scrollback.
    pub fn switch_route(&mut self, host: &str, route_id: &str) {
        let Some(machine) = self.config.connection_machine(host) else {
            return;
        };
        if machine.is_local() {
            return;
        }
        if !machine.remote_daemon {
            self.warn(tr!("route.needsDaemon"));
            return;
        }
        let Some(target_route) = machine.route_by_id(route_id) else {
            return;
        };
        if self.hosts.connected(host)
            && self.hosts.route_id(host).as_deref() == Some(target_route.id.as_str())
        {
            return;
        }
        let source = self
            .hosts
            .entries
            .entry(host.to_owned())
            .or_insert_with(|| Host::new(machine.share_network))
            .clone();
        let token = Arc::new(());
        let request = Arc::downgrade(&token);
        self.hosts
            .route_switches
            .insert(host.to_owned(), (target_route.id.clone(), token));
        let tracked: Vec<(usize, String, SessionId)> = self
            .sessions
            .iter()
            .filter(|s| {
                s.hosted_remote
                    && (s.alive()
                        || matches!(s.status(), SessionStatus::Dormant | SessionStatus::Lost(_)))
                    && self
                        .config
                        .page(&s.page_id)
                        .is_some_and(|p| p.machine_id == host)
            })
            .filter_map(|s| Some((s.id, s.page_id.clone(), s.daemon_id()?)))
            .collect();
        let route_label = target_route.display_label(&crate::i18n::APP);
        let tx = self.hosts.tx.clone();
        let waker = self.wake.clone();
        let share_proxy = Arc::clone(&self.hosts.share_proxy);
        let host_id = host.to_owned();
        let _ = std::thread::Builder::new()
            .name(format!("retty-switch-{host_id}"))
            .spawn(move || {
                let fail = |error: String| {
                    let _ = tx.send(Update {
                        host: host_id.clone(),
                        source: Arc::clone(&source),
                        id: 0,
                        request: request.clone(),
                        event: Event::RouteSwitchFailed {
                            route_label: route_label.clone(),
                            error,
                        },
                    });
                    wake(&waker);
                };
                if request.upgrade().is_none() {
                    return;
                }
                // Defer reverse-SOCKS binding until the atomic swap below so
                // dialing the new tunnel never collides with old_conn's listen port.
                let mut dial_machine = machine.clone();
                dial_machine.share_network = false;
                let mut new_conn =
                    match Connection::connect_route(&dial_machine, &target_route, |_| {}) {
                        Ok(conn) => conn,
                        Err(error) => {
                            fail(error);
                            return;
                        }
                    };
                if request.upgrade().is_none() {
                    return;
                }
                let remote_sessions = match new_conn.link.sessions() {
                    Ok(list) => list,
                    Err(error) => {
                        fail(error);
                        return;
                    }
                };
                // Verify same host / same daemon before touching the live connection.
                let mismatch = {
                    let mut slot = source.connection.lock().unwrap();
                    if let Some(old_conn) = slot.as_mut()
                        && old_conn.alive()
                    {
                        let same_info = match (&old_conn.link.info, &new_conn.link.info) {
                            (Some(old), Some(new)) => {
                                old.pid == new.pid
                                    && old.build == new.build
                                    && old_conn.home == new_conn.home
                            }
                            _ => false,
                        };
                        let all_tracked_present = tracked
                            .iter()
                            .all(|(_, _, sid)| remote_sessions.iter().any(|info| info.id == *sid));
                        !(same_info && all_tracked_present)
                    } else {
                        false
                    }
                };
                if mismatch {
                    fail(tr!("route.mismatch").into());
                    return;
                }
                let share_enabled = source.share.lock().unwrap().enabled;
                // Pre-attach every tracked session on the new tunnel before swapping.
                let mut reattached = Vec::new();
                for (local_id, page_id, sid) in &tracked {
                    let Some(info) = remote_sessions.iter().find(|info| info.id == *sid) else {
                        continue;
                    };
                    let Ok(mut session) = TerminalSession::from_daemon(
                        *local_id,
                        page_id.clone(),
                        info.initial_cwd.clone(),
                        machine.target().display_name(),
                        (info.size.rows, info.size.cols),
                        info.pid,
                        true,
                        |waker| new_conn.link.open_guarded(info, waker, Arc::clone(&source)),
                        waker.clone(),
                    ) else {
                        continue;
                    };
                    session.hosted_remote = true;
                    reattached.push((*local_id, Box::new(session)));
                }
                let socket = new_conn.link.socket.clone();
                let swapped = {
                    let mut slot = source.connection.lock().unwrap();
                    if request.upgrade().is_none() {
                        None
                    } else {
                        // Hand off the reverse SOCKS listener before dropping the
                        // old master so the remote listen port is freed cleanly
                        // while terminal streams stay alive until UI reattach.
                        if share_enabled {
                            if let Some(old_conn) = slot.as_mut() {
                                let _ = old_conn.share(None);
                            }
                            let mut share_machine = machine.clone();
                            share_machine.share_network = true;
                            let proxy = Hosts::ensure_share_proxy(&share_proxy).ok();
                            let _ = new_conn.share_with_proxy(share_machine.network_share(), proxy);
                        }
                        let risk = new_conn.logout_risk();
                        source.logout_risk.store(risk, Ordering::Release);
                        source.publish_share(&new_conn);
                        *source.published.lock().unwrap() =
                            Some(PublishedHost::from_connection(&new_conn));
                        let previous = slot.replace(new_conn);
                        source.connection_revision.fetch_add(1, Ordering::AcqRel);
                        Some(previous)
                    }
                };
                let Some(previous) = swapped else {
                    return;
                };
                let _ = tx.send(Update {
                    host: host_id,
                    source,
                    id: 0,
                    request,
                    event: Event::RouteSwitched(Box::new(RouteSwitched {
                        route_label,
                        socket,
                        sessions: reattached,
                        previous,
                    })),
                });
                wake(&waker);
            });
    }

    /// Auto-provisions the built-in relay inside the Jump Server's `retty-daemon`
    /// (and, if the target intranet host is currently connected, inside the target's
    /// `retty-daemon` as well) so neither machine needs manual foreground relay commands.
    pub fn provision_jump_relay(
        &mut self,
        target_host_id: &str,
        jump_machine_id: &str,
        relay: &crate::config::RelayRoute,
    ) {
        let Some(jump_machine) = self.config.connection_machine(jump_machine_id) else {
            return;
        };
        if jump_machine.is_local() || !jump_machine.remote_daemon || !relay.is_valid() {
            return;
        }
        let jump_name = jump_machine.name.clone();
        let jump_source = self
            .hosts
            .entries
            .entry(jump_machine.id.clone())
            .or_insert_with(|| Host::new(jump_machine.share_network))
            .clone();
        let target_source = self.hosts.entries.get(target_host_id).cloned();
        let listen_port = relay
            .server
            .rsplit_once(':')
            .and_then(|(_, p)| p.parse::<u16>().ok())
            .unwrap_or(retty_net::relay::DEFAULT_RELAY_PORT);
        let listen = format!("0.0.0.0:{listen_port}");
        let relay = relay.clone();
        let tx = self.hosts.tx.clone();
        let waker = self.wake.clone();
        let host_id = target_host_id.to_owned();

        let _ = std::thread::Builder::new()
            .name("retty-relay-provision".into())
            .spawn(move || {
                let notify = |ok: bool, message: String| {
                    let _ = tx.send(Update {
                        host: host_id.clone(),
                        source: Arc::clone(&jump_source),
                        id: 0,
                        request: Weak::new(),
                        event: Event::RelayProvisioned { ok, message },
                    });
                    wake(&waker);
                };

                // 1. Enable the built-in Jump Relay Server inside the jump machine's daemon.
                let jump_result: Result<(), String> = (|| {
                    let existing_socket = {
                        let mut slot = jump_source.connection.lock().unwrap();
                        slot.as_mut()
                            .and_then(|c| c.alive().then(|| c.link.socket.clone()))
                    };
                    if let Some(socket) = existing_socket {
                        let mut client =
                            retty_daemon::Client::connect(&socket).map_err(|e| e.to_string())?;
                        client
                            .set_relay_server(true, Some(listen.clone()), Some(relay.token.clone()))
                            .map_err(|e| e.to_string())?;
                        return Ok(());
                    }
                    let conn = Connection::connect(&jump_machine, |_| {})?;
                    let mut client = conn.link.client()?;
                    client
                        .set_relay_server(true, Some(listen.clone()), Some(relay.token.clone()))
                        .map_err(|e| e.to_string())?;
                    Ok(())
                })();

                if let Err(error) = jump_result {
                    notify(
                        false,
                        tr!(
                            "machine.relayProvisionFailed",
                            jump = jump_name,
                            error = error
                        ),
                    );
                    return;
                }

                // 2. If the target intranet host is currently connected in Retty,
                // immediately persist & start its outbound mirror agent inside its daemon too.
                let target_ok = target_source
                    .and_then(|src| {
                        let mut slot = src.connection.lock().unwrap();
                        slot.as_mut()
                            .and_then(|c| c.alive().then(|| c.link.socket.clone()))
                    })
                    .is_some_and(|socket| {
                        retty_daemon::Client::connect(&socket)
                            .and_then(|mut client| {
                                client.set_relay_agent(
                                    relay.server.clone(),
                                    relay.node.clone(),
                                    relay.token.clone(),
                                    None,
                                    false,
                                )
                            })
                            .is_ok()
                    });

                let message = if target_ok {
                    tr!("machine.relayProvisionBoth", jump = jump_name)
                } else {
                    tr!("machine.relayProvisionJumpOnly", jump = jump_name)
                };
                notify(true, message);
            });
    }

    pub(crate) fn upgrade_remote_daemon(&mut self, host: &str) {
        self.deploy_remote_daemon(host, false);
    }

    pub(crate) fn reinstall_remote_daemon(&mut self, host: &str) {
        self.deploy_remote_daemon(host, true);
    }

    fn deploy_remote_daemon(&mut self, host: &str, force_upload: bool) {
        if self.hosts.upgrading.contains(host)
            || self
                .net_ui
                .component_reports
                .get(host)
                .is_some_and(|r| r.uninstalling_daemon)
        {
            return;
        }
        let Some(source) = self.hosts.entries.get(host).cloned() else {
            return;
        };
        self.hosts.upgrading.insert(host.to_owned());
        self.net_ui
            .component_reports
            .entry(host.to_owned())
            .or_default()
            .daemon_busy = true;
        let host = host.to_owned();
        let tx = self.hosts.tx.clone();
        let waker = self.wake.clone();
        let _ = std::thread::Builder::new()
            .name(format!("retty-upgrade-{host}"))
            .spawn(move || {
                let result = (|| {
                    let mut slot = source
                        .connection
                        .lock()
                        .map_err(|_| tr!("host.interrupted").to_owned())?;
                    let conn = slot
                        .as_mut()
                        .ok_or_else(|| tr!("session.disconnected").to_owned())?;
                    let info = if force_upload {
                        conn.reinstall_daemon()?
                    } else {
                        conn.upgrade_daemon()?
                    };
                    let identity = crate::core::host_lifecycle::HostIdentity {
                        socket: conn.link.socket.clone(),
                        daemon_pid: Some(info.pid),
                        daemon_protocol: Some(info.protocol),
                        daemon_build: Some(info.build.clone()),
                    };
                    *source.published.lock().unwrap() = Some(PublishedHost::from_connection(conn));
                    Ok((format!("p{}", info.protocol), identity))
                })();
                let _ = tx.send(Update {
                    host,
                    source,
                    id: 0,
                    request: Weak::new(),
                    event: Event::DaemonUpgraded {
                        reinstalled: force_upload,
                        result,
                    },
                });
                wake(&waker);
            });
    }

    pub(crate) fn uninstall_remote_daemon(&mut self, host: &str) {
        let Some(machine) = self.config.connection_machine(host) else {
            return;
        };
        if machine.is_local() || !machine.remote_daemon || self.hosts.upgrading.contains(host) {
            return;
        }
        let report = self
            .net_ui
            .component_reports
            .entry(host.to_owned())
            .or_default();
        if report.uninstalling_daemon {
            return;
        }
        report.uninstalling_daemon = true;
        report.error = None;
        self.cancel_host_recovery(host);
        let source = self
            .hosts
            .entries
            .get(host)
            .cloned()
            .unwrap_or_else(|| Host::new(machine.share_network));
        let host = host.to_owned();
        let tx = self.hosts.tx.clone();
        let waker = self.wake.clone();
        let _ = std::thread::Builder::new()
            .name(format!("retty-uninstall-daemon-{host}"))
            .spawn(move || {
                let result = if let Ok(mut slot) = source.connection.lock()
                    && let Some(conn) = slot.as_mut()
                    && conn.alive()
                {
                    let res = conn.uninstall_remote_daemon();
                    if res.is_ok() {
                        source.clear_share();
                        *source.published.lock().unwrap() = None;
                        *slot = None;
                    }
                    res
                } else {
                    crate::deploy::uninstall_remote_daemon_standalone(&machine)
                };
                let _ = tx.send(Update {
                    host,
                    source,
                    id: 0,
                    request: Weak::new(),
                    event: Event::DaemonUninstalled(result),
                });
                wake(&waker);
            });
    }

    fn remote_host_identity(
        &self,
        host: &str,
        socket: PathBuf,
    ) -> crate::core::host_lifecycle::HostIdentity {
        let published = self
            .hosts
            .entries
            .get(host)
            .and_then(|entry| entry.published.lock().ok()?.clone());
        crate::core::host_lifecycle::HostIdentity {
            socket,
            daemon_pid: published.as_ref().and_then(|p| p.daemon_pid),
            daemon_protocol: published.as_ref().and_then(|p| p.daemon_protocol),
            daemon_build: published.and_then(|p| p.daemon_build),
        }
    }

    pub fn resume_page(&mut self) {
        let tabs = self
            .current_view()
            .map(|view| view.tabs.clone())
            .unwrap_or_default();
        for id in tabs {
            if self
                .session(id)
                .is_some_and(|s| matches!(s.status(), SessionStatus::Dormant))
            {
                self.connect_remote(id);
            }
        }
    }

    /// Recover existing hosted sessions without stealing focus. A bulk SSH import
    /// alone is not permission to contact every alias at the next launch.
    pub fn discover_remote_daemons(&mut self) {
        const MAX_WORKERS: usize = 4;

        let candidates: Vec<Machine> = self
            .config
            .machines
            .iter()
            .filter(|m| !m.is_local() && m.remote_daemon && m.destination().is_some())
            .filter(|m| m.ssh_alias.is_none() || self.config.pages_of(&m.id).next().is_some())
            .map(|m| self.config.effective_machine(m))
            .collect();
        if candidates.is_empty() {
            return;
        }
        let mut jobs = VecDeque::new();
        for machine in candidates {
            let host = machine.id.clone();
            let active_now = self.hosts.connected(&host)
                || self.sessions.iter().any(|s| {
                    s.hosted_remote
                        && (s.alive() || matches!(s.status(), SessionStatus::Connecting(_)))
                        && self
                            .config
                            .page(&s.page_id)
                            .is_some_and(|p| p.machine_id == host)
                });
            if active_now {
                // The active startup page is already opening this host; reconcile
                // any other dormant pages or unclaimed daemon sessions once ready.
                self.hosts.startup_reconcile.insert(host);
                continue;
            }
            let source = self
                .hosts
                .entries
                .entry(host.clone())
                .or_insert_with(|| Host::new(machine.share_network))
                .clone();
            let token = Arc::new(());
            let weak = Arc::downgrade(&token);
            self.hosts.discovery.insert(host.clone(), token);
            jobs.push_back((host, machine, source, weak));
        }
        if jobs.is_empty() {
            return;
        }
        let workers = jobs.len().min(MAX_WORKERS);
        let queue = Arc::new(Mutex::new(jobs));
        for worker in 0..workers {
            let queue = Arc::clone(&queue);
            let tx = self.hosts.tx.clone();
            let waker = self.wake.clone();
            let share_proxy = Arc::clone(&self.hosts.share_proxy);
            let _ = std::thread::Builder::new()
                .name(format!("retty-discover-{worker}"))
                .spawn(move || {
                    loop {
                        let next = queue.lock().unwrap().pop_front();
                        let Some((host, machine, source, request)) = next else {
                            break;
                        };
                        if request.upgrade().is_none() {
                            continue;
                        }
                        let Ok(Some(mut connection)) = Connection::probe_existing(&machine) else {
                            continue;
                        };
                        if request.upgrade().is_none() {
                            continue;
                        }
                        let has_running = connection.link.sessions().is_ok_and(|list| {
                            list.iter()
                                .any(|info| info.status == retty_daemon::Status::Running)
                        });
                        let has_outbox = connection
                            .link
                            .client()
                            .ok()
                            .and_then(|mut c| c.outbox().ok())
                            .is_some_and(|items| !items.is_empty());
                        if !has_running && !has_outbox {
                            continue;
                        }
                        let link = {
                            let Ok(mut slot) = source.connection.lock() else {
                                continue;
                            };
                            if request.upgrade().is_none() {
                                continue;
                            }
                            if slot.is_none() {
                                let risk = connection.logout_risk();
                                source.logout_risk.store(risk, Ordering::Release);
                                *source.published.lock().unwrap() =
                                    Some(PublishedHost::from_connection(&connection));
                                let share_enabled = source.share.lock().unwrap().enabled;
                                if share_enabled && has_running {
                                    let proxy = Hosts::ensure_share_proxy(&share_proxy).ok();
                                    let _ =
                                        connection.share_with_proxy(machine.network_share(), proxy);
                                    source.publish_share(&connection);
                                }
                                let link = connection.link.clone();
                                *slot = Some(connection);
                                source.connection_revision.fetch_add(1, Ordering::AcqRel);
                                link
                            } else {
                                slot.as_ref().unwrap().link.clone()
                            }
                        };
                        if request.upgrade().is_none() {
                            continue;
                        }
                        if let Ok(Some(discovered)) =
                            discover_from_link(&link, &machine, &source, &waker)
                        {
                            let _ = tx.send(Update {
                                host,
                                source,
                                id: 0,
                                request,
                                event: Event::Discovered(discovered),
                            });
                            wake(&waker);
                        }
                    }
                });
        }
    }

    fn reconcile_connected_host(&mut self, host: &str, source: Shared) {
        let Some(machine) = self
            .config
            .connection_machine(host)
            .filter(|m| !m.is_local() && m.remote_daemon)
        else {
            return;
        };
        let token = Arc::new(());
        let request = Arc::downgrade(&token);
        self.hosts.discovery.insert(host.to_owned(), token);
        let tx = self.hosts.tx.clone();
        let waker = self.wake.clone();
        let host = host.to_owned();
        let _ = std::thread::Builder::new()
            .name("retty-reconcile".into())
            .spawn(move || {
                let link = {
                    let Ok(slot) = source.connection.lock() else {
                        return;
                    };
                    slot.as_ref().map(|c| c.link.clone())
                };
                let Some(link) = link else {
                    return;
                };
                if request.upgrade().is_none() {
                    return;
                }
                if let Ok(Some(discovered)) = discover_from_link(&link, &machine, &source, &waker) {
                    let _ = tx.send(Update {
                        host,
                        source,
                        id: 0,
                        request,
                        event: Event::Discovered(discovered),
                    });
                    wake(&waker);
                }
            });
    }

    fn apply_discovered(&mut self, host: &str, discovered: Discovered) {
        let Some(machine) = self
            .config
            .connection_machine(host)
            .filter(|m| !m.is_local() && m.remote_daemon)
        else {
            return;
        };
        let identity = self.remote_host_identity(host, discovered.socket);
        self.apply_host_lifecycle(crate::core::host_lifecycle::HostEvent::Attach {
            host: host.to_owned(),
            machine_name: machine.name.clone(),
            identity,
        });
        let mut attached: HashSet<SessionId> = self
            .sessions
            .iter()
            .filter(|s| {
                s.hosted_remote
                    && (s.alive() || matches!(s.status(), SessionStatus::Connecting(_)))
                    && self
                        .config
                        .page(&s.page_id)
                        .is_some_and(|p| p.machine_id == host)
            })
            .filter_map(TerminalSession::daemon_id)
            .collect();
        let mut modified = false;
        for (daemon_id, daemon_handle, daemon_handle_manual, mut fresh) in discovered.sessions {
            if !attached.insert(daemon_id) {
                continue;
            }
            if let Some(existing_id) = self
                .sessions
                .iter()
                .find(|s| {
                    s.hosted_remote
                        && s.daemon_id() == Some(daemon_id)
                        && self
                            .config
                            .page(&s.page_id)
                            .is_some_and(|p| p.machine_id == host)
                })
                .map(|s| s.id)
                && let Some(slot) = self.session_mut(existing_id)
            {
                let page_id = slot.page_id.clone();
                fresh.id = slot.id;
                fresh.page_id = page_id.clone();
                slot.reattach(*fresh);
                if let Some(handle) = daemon_handle
                    .as_deref()
                    .and_then(|h| crate::handles::normalize_handle(h).ok())
                    && let Some(view) = self.pages.get_mut(&page_id)
                {
                    let meta = view.tab_meta.entry(existing_id).or_default();
                    if meta.handle.is_none() || !meta.handle_manual {
                        meta.handle = Some(handle);
                    }
                    if daemon_handle_manual {
                        meta.handle_manual = true;
                    }
                }
                self.notify_session_removed(existing_id);
                self.reattaching_notify_seed.insert(existing_id);
                if self.focused_id() == Some(existing_id) {
                    self.focus_requested = true;
                }
                modified = true;
                continue;
            }
            let root_id = match self
                .config
                .pages
                .iter()
                .find(|p| p.machine_id == host && p.is_root())
                .map(|p| p.id.clone())
            {
                Some(id) => id,
                None => {
                    let page = WorkPage::default_for(&machine);
                    let id = page.id.clone();
                    self.config.pages.push(page);
                    id
                }
            };
            let assigned_from_daemon = daemon_handle
                .as_deref()
                .and_then(|h| crate::handles::normalize_handle(h).ok())
                .filter(|candidate| {
                    !self.pages.get(&root_id).is_some_and(|view| {
                        view.tab_meta.values().any(|meta| {
                            meta.handle
                                .as_deref()
                                .is_some_and(|h| h.eq_ignore_ascii_case(candidate))
                        })
                    })
                });
            let (assigned_handle, assigned_manual) = match assigned_from_daemon {
                Some(handle) => (handle, daemon_handle_manual),
                None => (self.allocate_page_handle(&root_id), false),
            };
            let new_id = self.next_id;
            self.next_id += 1;
            fresh.id = new_id;
            fresh.page_id = root_id.clone();
            self.sessions.push(*fresh);
            let view = self.pages.entry(root_id).or_default();
            let meta = view.tab_meta.entry(new_id).or_default();
            meta.handle = Some(assigned_handle);
            meta.handle_manual = assigned_manual;
            view.tabs.push(new_id);
            view.active.get_or_insert(new_id);
            modified = true;
        }
        if modified {
            self.save();
        }
    }

    pub(crate) fn retry_share(&mut self, host: &str) {
        if let Some(previous) = self.hosts.last_share_errors.remove(host)
            && self.notice.as_deref() == Some(previous.as_str())
        {
            self.notice = None;
        }
        self.clear_host_errors(host, Some("share"));
    }

    fn share_failed(&mut self, host: &str, requested: bool, error: String) {
        if let Some(machine) = self.config.machines.iter_mut().find(|m| m.id == host)
            && machine.share_network == requested
        {
            machine.share_network = !requested;
            self.hosts
                .last_share_errors
                .insert(host.to_owned(), error.clone());
            self.warn_for(Some(host), "share", error);
            self.save();
        }
    }

    fn token_matches(request: &Weak<()>, token: &Arc<()>) -> bool {
        request
            .upgrade()
            .is_some_and(|req| Arc::ptr_eq(&req, token))
    }

    pub fn poll_hosts(&mut self) -> bool {
        let mut changed = false;
        while let Ok(Update {
            host,
            source,
            id,
            request,
            event,
        }) = self.hosts.rx.try_recv()
        {
            let source_matches = self
                .hosts
                .entries
                .get(&host)
                .is_some_and(|entry| Arc::ptr_eq(entry, &source));
            let allow_detached_uninstall = matches!(event, Event::DaemonUninstalled(_))
                && !self.hosts.entries.contains_key(&host);
            if !source_matches && !allow_detached_uninstall {
                continue;
            }
            changed = true;
            match event {
                Event::Inbox(result) => {
                    source.syncing.store(false, Ordering::Release);
                    if let Some(machine) = self.config.machine(&host) {
                        let machine_name = machine.name.clone();
                        match result {
                            Ok(socket) => {
                                self.hosts.last_host_errors.remove(&host);
                                self.clear_host_errors(&host, Some("host"));
                                let identity = self.remote_host_identity(&host, socket);
                                self.apply_host_lifecycle(
                                    crate::core::host_lifecycle::HostEvent::Attach {
                                        host: host.clone(),
                                        machine_name,
                                        identity,
                                    },
                                );
                                if self.inspected_machine() == Some(host.as_str()) {
                                    self.probe_remote_components(&host);
                                }
                            }
                            Err(error) => {
                                let msg =
                                    tr!("host.connectError", name = machine_name, error = error);
                                self.hosts
                                    .last_host_errors
                                    .insert(host.clone(), msg.clone());
                                self.warn_for(Some(&host), "host", msg);
                            }
                        }
                    }
                }
                Event::Components(comp_event) => {
                    self.handle_components_event(&host, &source, comp_event);
                }
                Event::Share { requested, error } => {
                    let current = *source.share.lock().unwrap();
                    match error {
                        Some(error)
                            if current == requested
                                && self
                                    .config
                                    .machine(&host)
                                    .is_some_and(|m| m.share_network == requested.enabled) =>
                        {
                            source.share.lock().unwrap().next(!requested.enabled);
                            self.share_failed(&host, requested.enabled, error);
                        }
                        None if current == requested && requested.enabled => {
                            self.hosts.clear_share_error(&host);
                            self.clear_host_errors(&host, Some("share"));
                            crate::debug_log::log(
                                retty_net::diag::LogLevel::Info,
                                "share",
                                format!("[host={host}] network share enabled"),
                            );
                        }
                        _ => {}
                    }
                }
                Event::DaemonUpgraded {
                    reinstalled,
                    result,
                } => {
                    self.hosts.upgrading.remove(&host);
                    if let Some(report) = self.net_ui.component_reports.get_mut(&host) {
                        report.daemon_busy = false;
                    }
                    match result {
                        Ok((protocol, identity)) => {
                            self.hosts.last_host_errors.remove(&host);
                            self.clear_host_errors(&host, Some("daemon"));
                            if let Some(machine) = self.config.machine(&host) {
                                let machine_name = machine.name.clone();
                                self.apply_host_lifecycle(
                                    crate::core::host_lifecycle::HostEvent::DaemonUpgraded {
                                        host: host.clone(),
                                        machine_name,
                                        identity,
                                    },
                                );
                            }
                            self.probe_remote_components(&host);
                            let msg = if reinstalled {
                                tr!("components.daemonReinstalled", protocol = protocol)
                            } else {
                                tr!("daemon.upgraded", protocol = protocol)
                            };
                            self.acknowledge(msg);
                        }
                        Err(error) => {
                            self.hosts
                                .last_host_errors
                                .insert(host.clone(), error.clone());
                            self.warn_for(Some(&host), "daemon", error);
                        }
                    }
                }
                Event::DaemonUninstalled(result) => {
                    if let Some(report) = self.net_ui.component_reports.get_mut(&host) {
                        report.uninstalling_daemon = false;
                    }
                    match result {
                        Ok(()) => {
                            self.finish_remote_daemon_uninstall(&host);
                        }
                        Err(error) => {
                            self.hosts
                                .last_host_errors
                                .insert(host.clone(), error.clone());
                            self.warn_for(Some(&host), "daemon", error);
                        }
                    }
                }
                Event::RouteSwitched(switched) => {
                    let valid = self
                        .hosts
                        .route_switches
                        .get(&host)
                        .is_some_and(|(_, token)| Self::token_matches(&request, token));
                    if valid {
                        self.hosts.route_switches.remove(&host);
                        self.net_ui.invalidate_host(&host);
                        self.cancel_host_recovery(&host);
                        let mut handled = HashSet::new();
                        for (local_id, fresh) in switched.sessions {
                            handled.insert(local_id);
                            if let Some(slot) = self.session_mut(local_id) {
                                let saved_scroll = slot.scroll_offset();
                                slot.reattach(*fresh);
                                if saved_scroll > 0 {
                                    slot.scroll_to(saved_scroll);
                                }
                                if self.focused_id() == Some(local_id) {
                                    self.focus_requested = true;
                                }
                            }
                            self.notify_session_removed(local_id);
                            self.reattaching_notify_seed.insert(local_id);
                        }
                        // Also resume any dormant/lost tabs on this host over the newly established tunnel.
                        let pending_tabs: Vec<usize> = self
                            .sessions
                            .iter()
                            .filter(|s| {
                                !handled.contains(&s.id)
                                    && s.hosted_remote
                                    && matches!(
                                        s.status(),
                                        SessionStatus::Dormant | SessionStatus::Lost(_)
                                    )
                                    && self
                                        .config
                                        .page(&s.page_id)
                                        .is_some_and(|p| p.machine_id == host)
                            })
                            .map(|s| s.id)
                            .collect();
                        for tab_id in pending_tabs {
                            self.connect_remote(tab_id);
                        }
                        if let Some(machine) = self.config.machine(&host) {
                            let machine_name = machine.name.clone();
                            let identity = self.remote_host_identity(&host, switched.socket);
                            self.apply_host_lifecycle(
                                crate::core::host_lifecycle::HostEvent::RouteSwitched {
                                    host: host.clone(),
                                    machine_name: machine_name.clone(),
                                    identity,
                                },
                            );
                            self.acknowledge(tr!(
                                "route.switched",
                                name = machine_name,
                                route = switched.route_label
                            ));
                            self.hosts.last_host_errors.remove(&host);
                            self.clear_host_errors(&host, Some("route"));
                            self.clear_host_errors(&host, Some("host"));
                            if self.inspected_machine() == Some(host.as_str()) {
                                self.probe_remote_components(&host);
                            }
                        }
                    }
                    if let Some(previous) = switched.previous {
                        // Tear down the replaced SSH master off the UI thread after
                        // every live terminal has already reattached to the new socket.
                        let _ = std::thread::Builder::new()
                            .name("retty-route-close".into())
                            .spawn(move || drop(previous));
                    }
                }
                Event::RouteSwitchFailed { route_label, error } => {
                    let valid = self
                        .hosts
                        .route_switches
                        .get(&host)
                        .is_some_and(|(_, token)| Self::token_matches(&request, token));
                    if valid {
                        self.hosts.route_switches.remove(&host);
                        let msg = tr!("route.switchFailed", route = route_label, error = error);
                        self.hosts
                            .last_host_errors
                            .insert(host.clone(), msg.clone());
                        self.warn_for(Some(&host), "route", msg);
                    }
                }
                Event::RelayProvisioned { ok, message } => {
                    if ok {
                        self.hosts.last_host_errors.remove(&host);
                        self.clear_host_errors(&host, Some("relay"));
                        self.acknowledge(message);
                    } else {
                        self.hosts
                            .last_host_errors
                            .insert(host.clone(), message.clone());
                        self.warn_for(Some(&host), "relay", message);
                    }
                }
                Event::Discovered(discovered) => {
                    let valid = self
                        .hosts
                        .discovery
                        .get(&host)
                        .is_some_and(|token| Self::token_matches(&request, token));
                    if valid {
                        self.hosts.discovery.remove(&host);
                        self.apply_discovered(&host, discovered);
                    }
                }
                Event::Health {
                    probe,
                    connection,
                    result,
                } => {
                    let current = source.connection_revision.load(Ordering::Acquire) == connection;
                    self.finish_probe(&host, probe, current, result);
                }
                session_event @ (Event::Progress(_)
                | Event::Missing
                | Event::Failed(_)
                | Event::Ready(_)) => {
                    let valid_request = self
                        .hosts
                        .pending
                        .get(&id)
                        .is_some_and(|pending| Self::token_matches(&request, pending));
                    if !valid_request {
                        continue;
                    }
                    if !matches!(session_event, Event::Progress(_)) {
                        self.hosts.cancel(id);
                    }
                    let Some(slot) = self.session_mut(id) else {
                        continue;
                    };
                    match session_event {
                        Event::Progress(message) => {
                            slot.disconnect(SessionStatus::Connecting(message))
                        }
                        Event::Missing => {
                            slot.disconnect(SessionStatus::Missing);
                            if self.config.auto_rebuild_missing_remote
                                && !self.auto_rebuilt_remote.contains(&id)
                                && let Some(new_id) =
                                    self.rebuild_missing_remote_terminal(id, false)
                            {
                                self.auto_rebuilt_remote.insert(new_id);
                            }
                        }
                        Event::Failed(e) => {
                            crate::debug_log::log(
                                retty_net::diag::LogLevel::Warn,
                                "host.session",
                                format!("[host={host}] [session={id}] failed: {e}"),
                            );
                            slot.disconnect(SessionStatus::Lost(e.clone()));
                            self.hosts.last_host_errors.insert(host.clone(), e);
                        }
                        Event::Ready(mut opened) => {
                            let rebuilt = opened.created && slot.daemon_id().is_some();
                            let created = opened.created;
                            let page_id = slot.page_id.clone();
                            slot.reattach(*opened.session.take().unwrap());
                            let socket = slot.daemon().map(|s| s.socket.clone());
                            let net_info = slot
                                .daemon()
                                .and_then(|d| d.network())
                                .map(crate::network_state::TerminalNetworkInfo::from);
                            if let Some(handle) = opened
                                .daemon_handle
                                .take()
                                .as_deref()
                                .and_then(|h| crate::handles::normalize_handle(h).ok())
                                && let Some(view) = self.pages.get_mut(&page_id)
                            {
                                let meta = view.tab_meta.entry(id).or_default();
                                if meta.handle.is_none() || !meta.handle_manual {
                                    meta.handle = Some(handle);
                                }
                                if opened.daemon_handle_manual {
                                    meta.handle_manual = true;
                                }
                            }
                            self.hosts.last_host_errors.remove(&host);
                            self.clear_host_errors(&host, Some("host"));
                            if let Some((requested, error)) = opened.share_error.take() {
                                let current = *source.share.lock().unwrap();
                                if current == requested && requested.enabled {
                                    source.share.lock().unwrap().next(false);
                                    self.share_failed(&host, true, error);
                                }
                            }
                            if let Some(net_info) = net_info {
                                self.net_ui.session_meta.insert(
                                    id,
                                    crate::network_state::CachedTerminalNet { info: net_info },
                                );
                            }
                            if rebuilt {
                                self.reset_terminal_paste(id);
                                self.selections.remove(&id);
                                self.bells_seen.remove(&id);
                                #[cfg(unix)]
                                self.signals_seen.remove(&id);
                                self.notify_session_removed(id);
                            }
                            if let Some(socket) = socket
                                && let Some(machine) = self.config.machine(&host)
                            {
                                let machine_name = machine.name.clone();
                                let identity = self.remote_host_identity(&host, socket);
                                self.apply_host_lifecycle(
                                    crate::core::host_lifecycle::HostEvent::Attach {
                                        host: host.clone(),
                                        machine_name,
                                        identity,
                                    },
                                );
                                if self.inspected_machine() == Some(host.as_str()) {
                                    self.probe_remote_components(&host);
                                }
                            }
                            if opened.run_init
                                && let Some(session) = self.session(id)
                                && let Some(page) = self.config.page(&session.page_id)
                            {
                                for command in page.init.iter().filter(|cmd| !cmd.trim().is_empty())
                                {
                                    session.send(format!("{}\r", command.trim_end()));
                                }
                            }
                            if !created {
                                // Attached to a surviving remote PTY: never offer a stale reboot resume prompt
                                // or replay offline status transitions as fresh alerts.
                                self.pending_resumes.remove(&id);
                                self.auto_rebuilt_remote.remove(&id);
                                self.notify_session_removed(id);
                                self.reattaching_notify_seed.insert(id);
                            } else if self.config.auto_resume_sessions {
                                self.run_pending_resume(id);
                            }
                            if rebuilt {
                                self.acknowledge(tr!("host.recreated"));
                            }
                            if source.warn_logout.swap(false, Ordering::AcqRel) {
                                self.warn(tr!("host.logout"));
                            }
                            if self.focused_id() == Some(id) {
                                self.focus_requested = true;
                            }
                            if self.hosts.startup_reconcile.remove(&host) {
                                self.reconcile_connected_host(&host, source.clone());
                            }
                            self.save();
                        }
                        _ => unreachable!(),
                    }
                }
            }
        }
        changed
    }
}

fn discover_from_link(
    link: &crate::remote::DaemonLink,
    machine: &Machine,
    source: &Shared,
    waker: &SharedWaker,
) -> Result<Option<Discovered>, String> {
    let running: Vec<_> = link
        .sessions()?
        .into_iter()
        .filter(|info| info.status == retty_daemon::Status::Running)
        .collect();
    let has_outbox = link
        .client()
        .ok()
        .and_then(|mut c| c.outbox().ok())
        .is_some_and(|items| !items.is_empty());
    if running.is_empty() && !has_outbox {
        return Ok(None);
    }
    let display = machine.target().display_name();
    let mut sessions = Vec::with_capacity(running.len());
    for info in running {
        if let Ok(mut session) = TerminalSession::from_daemon(
            0,
            String::new(),
            info.initial_cwd.clone(),
            display.clone(),
            (info.size.rows, info.size.cols),
            info.pid,
            true,
            |waker| link.open_guarded(&info, waker, source.clone()),
            waker.clone(),
        ) {
            session.hosted_remote = true;
            session.seed_daemon_identity(
                info.handle.clone(),
                info.handle_manual,
                info.agent_active,
            );
            sessions.push((
                info.id,
                info.handle.clone(),
                info.handle_manual,
                Box::new(session),
            ));
        }
    }
    if sessions.is_empty() && !has_outbox {
        return Ok(None);
    }
    Ok(Some(Discovered {
        socket: link.socket.clone(),
        sessions,
    }))
}
