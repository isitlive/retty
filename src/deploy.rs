//! A machine owns an OpenSSH master for trusted terminal and file traffic,
//! plus a lazy one for network forwarding. Their stdin is a lifetime lease:
//! even if the GUI dies, EOF ends the remote cat and releases our forwards.
//! Only the remote, per-user daemon and its PTYs are meant to survive.
use crate::config::{Machine, PRIMARY_ROUTE_ID, ResolvedRoute, RoutePolicy};
use crate::import::{valid_host, valid_user};
use crate::latency::RouteProbe;
use crate::remote::DaemonLink;
use retty_daemon::{DaemonInfo, PROTOCOL_VERSION};
use retty_net::share::{NetworkShare, shell_quote};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

const UPLOAD_BUF: usize = 256 * 1024;

type Result<T> = std::result::Result<T, String>;
const TIMEOUT: Duration = Duration::from_secs(25);

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/daemon_payloads.rs"));
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RemoteComponentsProbe {
    pub platform_os: String,
    pub cli_ready: bool,
    pub skill_ready: bool,
    pub sessions_count: Option<usize>,
    pub relay: Option<retty_daemon::RelayStatus>,
}

/// A payload either stays on disk or is streamed directly from static bytes
/// linked into the desktop, without copying through a local temporary file.
enum DaemonPayload {
    File(PathBuf),
    Embedded(&'static [u8]),
}

impl DaemonPayload {
    fn sha256(&self) -> io::Result<String> {
        match self {
            Self::Embedded(bytes) => Ok(format!("{:x}", Sha256::digest(bytes))),
            Self::File(path) => {
                let mut file = File::open(path)?;
                let mut sha = Sha256::new();
                let mut buf = vec![0u8; UPLOAD_BUF];
                loop {
                    let n = match file.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(e),
                    };
                    sha.update(&buf[..n]);
                }
                Ok(format!("{:x}", sha.finalize()))
            }
        }
    }

    fn write_to(&self, mut writer: impl Write, compress: bool) -> io::Result<()> {
        match (self, compress) {
            (Self::Embedded(bytes), true) => retty_daemon::cache::stream_gzip(*bytes, writer),
            (Self::Embedded(bytes), false) => {
                for chunk in bytes.chunks(UPLOAD_BUF) {
                    writer.write_all(chunk)?;
                }
                writer.flush()
            }
            (Self::File(path), true) => {
                let file = File::open(path)?;
                retty_daemon::cache::stream_gzip(file, writer)
            }
            (Self::File(path), false) => {
                let mut file = File::open(path)?;
                let mut out = BufWriter::with_capacity(UPLOAD_BUF, writer);
                let mut buf = vec![0u8; UPLOAD_BUF];
                loop {
                    let n = match file.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(e),
                    };
                    out.write_all(&buf[..n])?;
                }
                out.flush()
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DaemonState {
    Current,
    Upgrade,
    Install,
}

/// Observe the process behind the forwarded socket, not just the file on disk.
/// A missing payload must not make an already compatible service unusable.
fn daemon_state(info: Option<&DaemonInfo>) -> DaemonState {
    match info {
        Some(info)
            if info.build == retty_daemon::build_id() && info.protocol == PROTOCOL_VERSION =>
        {
            DaemonState::Current
        }
        Some(info) if info.compatible() => DaemonState::Upgrade,
        _ => DaemonState::Install,
    }
}

#[derive(Debug, PartialEq)]
struct Platform {
    os: &'static str,
    arch: &'static str,
}

/// `cargo run` places the desktop in `debug/` while release payloads live in
/// `release/daemons/`. Keep development runs on the same automatic deployment
/// path as the packaged application, including non-native Linux servers.
#[cfg(debug_assertions)]
fn development_payload(dir: &Path, name: &str) -> Option<PathBuf> {
    dir.ancestors()
        .take(3)
        .map(|ancestor| ancestor.join("release/daemons").join(name))
        .find(|path| path.is_file())
}

impl Platform {
    fn parse(os: &str, arch: &str) -> Result<Self> {
        let unsupported = || tr!("deploy.unsupported", os = os, arch = arch);
        Ok(Self {
            os: match os {
                "Linux" => "linux",
                "Darwin" => "macos",
                _ => return Err(unsupported()),
            },
            arch: match arch {
                "x86_64" | "amd64" => "x86_64",
                "arm64" | "aarch64" => "aarch64",
                _ => return Err(unsupported()),
            },
        })
    }

    fn binary(&self) -> Result<Option<DaemonPayload>> {
        let exe = std::env::current_exe().map_err(err)?;
        let dir = exe.parent().ok_or(tr!("deploy.binaryFolder"))?;
        let name = format!("retty-daemon-{}-{}", self.os, self.arch);
        let mut paths = Vec::new();
        if let Some(dir) = std::env::var_os("RETTY_DAEMON_DIR") {
            paths.push(PathBuf::from(dir).join(&name));
        }
        paths.push(dir.join("daemons").join(&name));
        paths.push(crate::config::config_dir().join("daemons").join(&name));
        if self.os == std::env::consts::OS && self.arch == std::env::consts::ARCH {
            paths.push(dir.join("retty-daemon"));
        }
        #[cfg(debug_assertions)]
        paths.extend(development_payload(dir, &name));
        #[cfg(test)]
        if self.os == std::env::consts::OS && self.arch == std::env::consts::ARCH {
            paths.extend(dir.ancestors().take(5).map(|p| p.join("retty-daemon")));
        }
        if let Some(path) = paths.into_iter().find(|path| path.is_file()) {
            return Ok(Some(DaemonPayload::File(path)));
        }
        let bytes = match (self.os, self.arch) {
            ("linux", "x86_64") => embedded::LINUX_X86_64,
            ("linux", "aarch64") => embedded::LINUX_AARCH64,
            _ => &[],
        };
        Ok((!bytes.is_empty()).then_some(DaemonPayload::Embedded(bytes)))
    }
}

/// Whether this desktop build can supply a daemon binary for `(os, arch)`.
pub(crate) fn has_payload_for(os: &str, arch: &str) -> bool {
    let os = match os {
        "linux" | "Linux" => "Linux",
        "macos" | "Darwin" => "Darwin",
        _ => return false,
    };
    Platform::parse(os, arch)
        .and_then(|platform| platform.binary())
        .is_ok_and(|payload| payload.is_some())
}

fn err(e: io::Error) -> String {
    e.to_string()
}

/// Authentication and host identity failures need an explicit user action.
/// Do not keep reconnecting a failed login on a short transport timer.
pub(crate) fn needs_login(error: &str) -> bool {
    let text = error.to_ascii_lowercase();
    [
        "permission denied",
        "host key verification failed",
        "remote host identification has changed",
        "too many authentication failures",
        "sign_and_send_pubkey",
        "no supported authentication methods",
    ]
    .iter()
    .any(|s| text.contains(s))
}

/// Validates a comma-separated OpenSSH ProxyJump (`-J`) specification.
pub(crate) fn valid_proxy_jump(jump: &str) -> bool {
    crate::import::valid_proxy_jump(jump)
}

/// Orders route indices according to `policy` and lightweight pre-probe results.
/// Reachable/proxied routes always come ahead of clearly unreachable routes so
/// failover never stalls behind a dead LAN address.
pub(crate) fn rank_routes(
    routes: &[ResolvedRoute],
    probes: &[RouteProbe],
    policy: RoutePolicy,
) -> Vec<usize> {
    let mut reachable: Vec<(usize, Duration)> = Vec::new();
    let mut proxied: Vec<usize> = Vec::new();
    let mut unavailable: Vec<usize> = Vec::new();
    for (idx, _) in routes.iter().enumerate() {
        match probes.get(idx).copied().unwrap_or(RouteProbe::Proxied) {
            RouteProbe::Reachable(rtt) => reachable.push((idx, rtt)),
            RouteProbe::Proxied => proxied.push(idx),
            RouteProbe::Unavailable => unavailable.push(idx),
        }
    }
    match policy {
        RoutePolicy::Priority => {
            let mut active: Vec<usize> = reachable
                .into_iter()
                .map(|(i, _)| i)
                .chain(proxied)
                .collect();
            active.sort_unstable();
            active.extend(unavailable);
            active
        }
        RoutePolicy::Fastest => {
            reachable.sort_by_key(|&(idx, rtt)| (rtt, idx));
            let mut ordered: Vec<usize> = reachable.into_iter().map(|(i, _)| i).collect();
            ordered.extend(proxied);
            ordered.extend(unavailable);
            ordered
        }
    }
}

fn parallel_probe_routes(routes: &[ResolvedRoute]) -> Vec<RouteProbe> {
    const MAX_CONCURRENT: usize = 8;
    let count = routes.len().min(MAX_CONCURRENT);
    let mut handles = Vec::with_capacity(count);
    for route in routes.iter().take(count) {
        let route = route.clone();
        handles.push(std::thread::spawn(move || {
            crate::latency::probe_route(&route)
        }));
    }
    let mut probes = Vec::with_capacity(routes.len());
    for handle in handles {
        probes.push(handle.join().unwrap_or(RouteProbe::Proxied));
    }
    while probes.len() < routes.len() {
        probes.push(RouteProbe::Proxied);
    }
    probes
}

fn ssh(machine: &Machine, control: &Path) -> Command {
    ssh_with_timeout(machine, control, 12)
}

fn relay_proxy_command(relay: &crate::config::RelayRoute) -> Option<String> {
    if !relay.is_valid() {
        return None;
    }
    let exe = {
        #[cfg(test)]
        {
            std::env::var_os("RETTY_TEST_RELAY_BIN")
                .map(std::path::PathBuf::from)
                .or_else(|| std::env::current_exe().ok())
        }
        #[cfg(not(test))]
        {
            std::env::current_exe().ok()
        }
    }?;
    let exe_str = exe.to_str()?;
    Some(format!(
        "{} relay connect --server {} --node {}",
        shell_quote(exe_str),
        relay.server,
        relay.node
    ))
}

fn ssh_with_timeout(machine: &Machine, control: &Path, connect_timeout_secs: u64) -> Command {
    let mut cmd = Command::new("ssh");
    if machine.ssh_alias.is_some() {
        cmd.args(["-F", "none"]);
        #[cfg(test)]
        if let Some(config) = std::env::var_os("RETTY_TEST_SSH_CONFIG") {
            let known_hosts = std::path::Path::new(&config).with_file_name("known_hosts");
            cmd.arg(format!("-oUserKnownHostsFile={}", known_hosts.display()))
                .args([
                    "-oGlobalKnownHostsFile=/dev/null",
                    "-oStrictHostKeyChecking=yes",
                ]);
        }
    } else {
        #[cfg(test)]
        if let Some(config) = std::env::var_os("RETTY_TEST_SSH_CONFIG") {
            cmd.arg("-F").arg(config);
        }
    }
    cmd.arg("-S").arg(control).args([
        "-T",
        retty_net::compression_option(),
        "-oBatchMode=yes",
        &format!("-oConnectTimeout={connect_timeout_secs}"),
        "-oServerAliveInterval=15",
        "-oServerAliveCountMax=3",
        "-oControlPersist=no",
        "-oRemoteCommand=none",
        "-oForwardAgent=no",
        "-oForwardX11=no",
    ]);
    if let Some(port) = machine.port {
        cmd.arg("-p").arg(port.to_string());
    }
    if let Some(path) = &machine.identity_file {
        cmd.arg("-oIdentitiesOnly=yes").arg("-i").arg(path);
    }
    if let Some(relay) = &machine.relay
        && let Some(proxy_cmd) = relay_proxy_command(relay)
    {
        cmd.args([
            "-oProxyJump=none".to_owned(),
            format!("-oProxyCommand={proxy_cmd}"),
        ]);
        cmd.env("RETTY_RELAY_TOKEN", &relay.token);
    } else if let Some(jump) = machine
        .proxy_jump
        .as_deref()
        .filter(|j| valid_proxy_jump(j))
    {
        cmd.arg("-J").arg(jump);
    }
    cmd
}

fn log_text(file: &mut File) -> String {
    let mut buf = Vec::new();
    let _ = file.rewind();
    let _ = file.take(4096).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf)
        .trim()
        .replace(['\r', '\n'], " ")
}

pub(crate) fn run(cmd: Command, stdin: Stdio, timeout: Duration) -> Result<String> {
    run_inner(cmd, stdin, timeout, None)
}

/// Upload cancellation also stops the local rsync/scp/ssh child. Existing
/// deployment callers keep the original non-cancellable wait behaviour.
pub(crate) fn run_cancellable(
    cmd: Command,
    stdin: Stdio,
    timeout: Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String> {
    run_inner(cmd, stdin, timeout, Some(cancel))
}

fn run_inner(
    mut cmd: Command,
    stdin: Stdio,
    timeout: Duration,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<String> {
    let mut output = tempfile::tempfile().map_err(err)?;
    let mut errors = tempfile::tempfile().map_err(err)?;
    let mut child = cmd
        .stdin(stdin)
        .stdout(output.try_clone().map_err(err)?)
        .stderr(errors.try_clone().map_err(err)?)
        .spawn()
        .map_err(err)?;
    let status = if let Some(cancel) = cancel {
        let started = Instant::now();
        loop {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(tr!("upload.cancelled").into());
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break Ok(None);
            }
            match child.wait_timeout(remaining.min(Duration::from_millis(50))) {
                Ok(Some(status)) => break Ok(Some(status)),
                Ok(None) => {}
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(err(error));
                }
            }
        }
    } else {
        child.wait_timeout(timeout).map_err(err)
    };
    match status? {
        None => {
            let _ = child.kill();
            let _ = child.wait();
            Err(tr!("deploy.timeout").into())
        }
        Some(status) if !status.success() => {
            let detail = log_text(&mut errors);
            if detail.is_empty() {
                Err(format!("SSH {status}"))
            } else {
                Err(format!("SSH {status} · {detail}"))
            }
        }
        _ => Ok(log_text(&mut output)),
    }
}

/// An explicit -O operation only talks to this existing master. Read no other
/// SSH config and never start an additional connection or login prompt.
pub(crate) fn plain_forward(control: &Path, share: NetworkShare, enable: bool) -> Result<()> {
    let mut cmd = Command::new("ssh");
    cmd.args(["-F", "/dev/null", "-S"])
        .arg(control)
        .args(share.control_args(enable))
        .args(["--", "localhost"]);
    run(cmd, Stdio::null(), TIMEOUT).map(|_| ())
}

fn parse_master_probe(text: &str) -> Option<(&str, &str, &str, bool, bool, bool)> {
    let (_, tail) = text.split_once("\nRETTY\t")?;
    let (line, _) = tail.split_once('\n')?;
    match line.split('\t').collect::<Vec<_>>().as_slice() {
        [os, arch, home, risk, bin_ok, gz] => Some((
            os,
            arch,
            home,
            *risk == "logout",
            *bin_ok == "1",
            *gz == "1",
        )),
        [os, arch, home, risk, bin_ok] => {
            Some((os, arch, home, *risk == "logout", *bin_ok == "1", false))
        }
        [os, arch, home, risk] => Some((os, arch, home, *risk == "logout", false, false)),
        _ => None,
    }
}

struct Master {
    child: Child,
    dir: tempfile::TempDir,
    machine: Machine,
    destination: String,
    logout_risk: Arc<AtomicBool>,
    remote_bin_ready: bool,
    remote_has_gzip: bool,
}

impl Drop for Master {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Master {
    fn control(&self) -> PathBuf {
        self.dir.path().join("cm")
    }
    fn command(&self) -> Command {
        ssh(&self.machine, &self.control())
    }

    fn start(machine: &Machine) -> Result<(Self, Platform, PathBuf)> {
        Self::start_with_timeout(machine, 12, TIMEOUT)
    }

    /// Lightweight secondary SSH master used solely for reverse/forward network
    /// channels (`-O forward`, `-W`). Skips platform/busctl probing completely.
    fn start_network(machine: &Machine) -> Result<Self> {
        #[cfg(test)]
        if std::env::var_os("RETTY_TEST_SSH_CONFIG").is_none() {
            return Err(tr!("deploy.testDisabled").into());
        }
        if !machine.host.as_deref().is_some_and(valid_host)
            || machine.user.as_deref().is_some_and(|u| !valid_user(u))
        {
            return Err(tr!("deploy.invalidHost").into());
        }
        let destination = machine.destination().ok_or(tr!("deploy.destination"))?;
        let dir = tempfile::Builder::new()
            .prefix("retty-")
            .tempdir_in("/tmp")
            .map_err(err)?;
        let mut errors = tempfile::tempfile().map_err(err)?;
        let mut cmd = ssh_with_timeout(machine, &dir.path().join("cm"), 12);
        let script = "printf '\\nRETTY_NET\\n'; exec >/dev/null; exec cat >/dev/null";
        let mut child = cmd
            .args(["-M", "-oClearAllForwardings=yes", "--", &destination])
            .arg(format!("sh -c {}", shell_quote(script)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(errors.try_clone().map_err(err)?)
            .spawn()
            .map_err(|e| tr!("deploy.spawn", error = e))?;
        let stdout = child.stdout.take().ok_or(tr!("deploy.probeTimeout"))?;
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("retty-ssh-net-probe".into())
            .spawn(move || {
                let mut reader = stdout;
                let mut buf = Vec::with_capacity(64);
                let mut chunk = [0u8; 64];
                loop {
                    match reader.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            let take = n.min(4096usize.saturating_sub(buf.len()));
                            buf.extend_from_slice(&chunk[..take]);
                            if String::from_utf8_lossy(&buf).contains("\nRETTY_NET\n") {
                                let _ = ready_tx.send(true);
                                return;
                            }
                            if buf.len() >= 4096 {
                                break;
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                let _ = ready_tx.send(false);
            })
            .map_err(err)?;
        let mut master = Self {
            child,
            dir,
            destination,
            logout_risk: Arc::new(AtomicBool::new(false)),
            remote_bin_ready: false,
            remote_has_gzip: false,
            machine: machine.clone(),
        };
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if master.child.try_wait().map_err(err)?.is_some() {
                if ready_rx.try_recv().ok() == Some(true) {
                    return Ok(master);
                }
                return Err(tr!("deploy.signIn", error = log_text(&mut errors)));
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250));
            if wait.is_zero() {
                return Err(tr!("deploy.probeTimeout").into());
            }
            match ready_rx.recv_timeout(wait) {
                Ok(true) => return Ok(master),
                Ok(false) => {
                    if master.child.try_wait().map_err(err)?.is_some() {
                        return Err(tr!("deploy.signIn", error = log_text(&mut errors)));
                    }
                    return Err(tr!("deploy.probeTimeout").into());
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(tr!("deploy.signIn", error = log_text(&mut errors)));
                }
            }
        }
    }

    fn start_with_timeout(
        machine: &Machine,
        connect_timeout_secs: u64,
        probe_timeout: Duration,
    ) -> Result<(Self, Platform, PathBuf)> {
        #[cfg(test)]
        if std::env::var_os("RETTY_TEST_SSH_CONFIG").is_none() {
            return Err(tr!("deploy.testDisabled").into());
        }
        if !machine.host.as_deref().is_some_and(valid_host)
            || machine.user.as_deref().is_some_and(|u| !valid_user(u))
        {
            return Err(tr!("deploy.invalidHost").into());
        }
        let destination = machine.destination().ok_or(tr!("deploy.destination"))?;
        let dir = tempfile::Builder::new()
            .prefix("retty-")
            .tempdir_in("/tmp")
            .map_err(err)?;
        let mut errors = tempfile::tempfile().map_err(err)?;
        let mut cmd = ssh_with_timeout(machine, &dir.path().join("cm"), connect_timeout_secs);
        // Emit the RETTY probe line immediately without blocking on D-Bus/logind.
        // The optional KillUserProcesses check runs after the probe line and reports
        // asynchronously before stdout closes, so slow or missing D-Bus never stalls connect.
        let script = r#"bin_ok=0
if test -x "$HOME/.retty/remote/daemon" && test ! -L "$HOME/.retty/remote/bin" && test -L "$HOME/.retty/remote/bin/retty"; then
    bin_ok=1
fi
gz=0
if command -v gzip >/dev/null 2>&1; then
    gz=1
fi
printf '\nRETTY\t%s\t%s\t%s\tunknown\t%s\t%s\n' "$(uname -s)" "$(uname -m)" "$HOME" "$bin_ok" "$gz"
if test -r /proc/self/cgroup && grep -q '/session-[^/]*[.]scope' /proc/self/cgroup &&
    command -v busctl >/dev/null 2>&1 &&
    test "$(busctl --timeout=1s get-property org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager KillUserProcesses 2>/dev/null)" = 'b true'; then
    printf 'RETTY_RISK\tlogout\n'
fi
exec >/dev/null
exec cat >/dev/null"#;
        let mut child = cmd
            .args(["-M", "-oClearAllForwardings=yes", "--", &destination])
            .arg(format!("sh -c {}", shell_quote(script)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(errors.try_clone().map_err(err)?)
            .spawn()
            .map_err(|e| tr!("deploy.spawn", error = e))?;
        let stdout = child.stdout.take().ok_or(tr!("deploy.probeTimeout"))?;
        let logout_risk = Arc::new(AtomicBool::new(false));
        let risk_flag = Arc::clone(&logout_risk);
        let (probe_tx, probe_rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("retty-ssh-probe".into())
            .spawn(move || {
                let mut reader = stdout;
                let mut buf = Vec::with_capacity(512);
                let mut chunk = [0u8; 512];
                let mut sent_probe = false;
                loop {
                    match reader.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            let take = n.min(65536usize.saturating_sub(buf.len()));
                            buf.extend_from_slice(&chunk[..take]);
                            let text = String::from_utf8_lossy(&buf);
                            if !sent_probe
                                && let Some((_, tail)) = text.split_once("\nRETTY\t")
                                && tail.contains('\n')
                            {
                                let _ = probe_tx.send(text.as_ref().to_owned());
                                sent_probe = true;
                            }
                            if sent_probe {
                                if text.contains("RETTY_RISK\tlogout") {
                                    risk_flag.store(true, Ordering::Release);
                                    return;
                                }
                                if buf.len() >= 65536 {
                                    return;
                                }
                            } else if buf.len() >= 65536 {
                                break;
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                if !sent_probe {
                    let _ = probe_tx.send(String::from_utf8_lossy(&buf).into_owned());
                }
            })
            .map_err(err)?;
        let mut master = Self {
            child,
            dir,
            destination,
            logout_risk,
            remote_bin_ready: false,
            remote_has_gzip: false,
            machine: machine.clone(),
        };
        let deadline = Instant::now() + probe_timeout;
        loop {
            if master.child.try_wait().map_err(err)?.is_some() {
                let text = probe_rx.try_recv().unwrap_or_default();
                if let Some((os, arch, home, risk, bin_ok, has_gzip)) = parse_master_probe(&text) {
                    if risk {
                        master.logout_risk.store(true, Ordering::Release);
                    }
                    master.remote_bin_ready = bin_ok;
                    master.remote_has_gzip = has_gzip;
                    let platform = Platform::parse(os, arch)?;
                    let base = PathBuf::from(home).join(".retty/remote");
                    return Ok((master, platform, base));
                }
                return Err(tr!("deploy.signIn", error = log_text(&mut errors)));
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250));
            if wait.is_zero() {
                return Err(tr!("deploy.probeTimeout").into());
            }
            match probe_rx.recv_timeout(wait) {
                Ok(text) => {
                    if let Some((os, arch, home, risk, bin_ok, has_gzip)) =
                        parse_master_probe(&text)
                    {
                        if risk {
                            master.logout_risk.store(true, Ordering::Release);
                        }
                        master.remote_bin_ready = bin_ok;
                        master.remote_has_gzip = has_gzip;
                        let platform = Platform::parse(os, arch)?;
                        let base = PathBuf::from(home).join(".retty/remote");
                        return Ok((master, platform, base));
                    }
                    if master.child.try_wait().map_err(err)?.is_some() {
                        return Err(tr!("deploy.signIn", error = log_text(&mut errors)));
                    }
                    return Err(tr!("deploy.probeTimeout").into());
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(tr!("deploy.signIn", error = log_text(&mut errors)));
                }
            }
        }
    }

    fn script(&self, script: &str, upload: Option<File>) -> Result<String> {
        let mut cmd = self.command();
        cmd.args(["-oClearAllForwardings=yes", "--", &self.destination])
            .arg(format!("sh -c {}", shell_quote(script)));
        let timeout = if upload.is_some() {
            Duration::from_secs(180)
        } else {
            TIMEOUT
        };
        run(
            cmd,
            upload.map(Stdio::from).unwrap_or_else(Stdio::null),
            timeout,
        )
    }

    /// Streams `payload` directly into SSH stdin (optionally gzip-compressed),
    /// eliminating local temporary file copies for embedded daemon binaries.
    fn script_upload(
        &self,
        script: &str,
        payload: &DaemonPayload,
        compress: bool,
    ) -> Result<String> {
        let mut cmd = self.command();
        cmd.args(["-oClearAllForwardings=yes", "--", &self.destination])
            .arg(format!("sh -c {}", shell_quote(script)));
        let mut output = tempfile::tempfile().map_err(err)?;
        let mut errors = tempfile::tempfile().map_err(err)?;
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(output.try_clone().map_err(err)?)
            .stderr(errors.try_clone().map_err(err)?)
            .spawn()
            .map_err(err)?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "missing ssh stdin".to_owned())?;
        std::thread::scope(|scope| {
            let writer = scope.spawn(move || payload.write_to(stdin, compress));
            let wait = child.wait_timeout(Duration::from_secs(180)).map_err(err);
            let status = match wait {
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Err(tr!("deploy.timeout").into())
                }
                Ok(Some(status)) => Ok(status),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Err(error)
                }
            };
            let write_res = writer
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("upload thread panicked")));
            match status {
                Err(e) => Err(e),
                Ok(s) if !s.success() => {
                    let detail = log_text(&mut errors);
                    if detail.is_empty() {
                        Err(format!("SSH {s}"))
                    } else {
                        Err(format!("SSH {s} · {detail}"))
                    }
                }
                Ok(_) => {
                    write_res.map_err(err)?;
                    Ok(log_text(&mut output))
                }
            }
        })
    }

    fn open_forwarded_socket(&self, base: &Path) -> Result<PathBuf> {
        let socket = base.join("daemon.sock");
        // Reserve two bytes for the private PTY socket suffix (.h).
        let remote = socket
            .to_str()
            .filter(|p| {
                p.starts_with('/') && !p.contains([':', '%', '\n', '\r']) && p.len() + 2 < 104
            })
            .ok_or(tr!("deploy.socket"))?;
        let local = self.dir.path().join("daemon.sock");
        self.forward(&[
            "-O".into(),
            "forward".into(),
            "-L".into(),
            format!("{}:{remote}", local.display()),
        ])?;
        Ok(local)
    }

    fn forward(&self, args: &[String]) -> Result<()> {
        let mut cmd = self.command();
        cmd.args(args).args(["--", &self.destination]);
        run(cmd, Stdio::null(), TIMEOUT).map(|_| ())
    }

    /// Reconcile the selected payload with the observed process. Verify uploaded
    /// bytes and the executable before atomic replacement, never a live PTY.
    fn install(
        &self,
        base: &Path,
        platform: &Platform,
        state: DaemonState,
        force_upload: bool,
        progress: &impl Fn(&str),
    ) -> Result<()> {
        let setup = format!(
            r#"set -eu
umask 077
d={}
mkdir -p "$d"
test ! -L "$d"
chmod 700 "$d"
cd "$d"
digest() {{
  if command -v sha256sum >/dev/null; then sha256sum "$1"
  elif command -v shasum >/dev/null; then shasum -a 256 "$1"
  else echo 'sha256sum / shasum unavailable' >&2; exit 1; fi
}}
"#,
            shell_quote(&base.to_string_lossy())
        );
        let mut ensure = true;
        if let Some(payload) = platform.binary()? {
            if state == DaemonState::Upgrade {
                progress(tr!("deploy.upgrade"));
            }
            let digest = payload.sha256().map_err(err)?;
            let matches_digest = if force_upload {
                false
            } else {
                let current = self.script(
                    &format!("{setup}if test -x ./daemon; then digest ./daemon; fi"),
                    None,
                )?;
                current.split_whitespace().next() == Some(&digest)
            };
            if !matches_digest {
                progress(tr!("deploy.upload"));
                let compress = self.remote_has_gzip;
                let receive_cmd = if compress {
                    r#"gzip -dc >"$tmp""#
                } else {
                    r#"cat >"$tmp""#
                };
                let install = format!(
                    r#"{setup}
tmp=$(mktemp ./upload.XXXXXXXX)
trap 'rm -f "$tmp"' EXIT
{receive_cmd}
hash=$(digest "$tmp")
test "${{hash%% *}}" = {digest} || {{ echo 'SHA-256 mismatch' >&2; exit 1; }}
chmod 700 "$tmp"
test "$("$tmp" --version)" = {} || {{ echo 'incompatible daemon binary' >&2; exit 1; }}
mv -f "$tmp" ./daemon
"#,
                    shell_quote(retty_daemon::build_id())
                );
                self.script_upload(&install, &payload, compress)
                    .map_err(|e| tr!("deploy.install", error = e))?;
            }
        } else if state == DaemonState::Install {
            // With no running compatible service, an existing current binary is
            // still sufficient to recover without a locally bundled payload.
            let installed = self.script(
                &format!("{setup}if test -x ./daemon; then ./daemon --version; fi"),
                None,
            )?;
            if installed != retty_daemon::build_id() {
                return Err(tr!(
                    "deploy.payload",
                    os = platform.os,
                    arch = platform.arch
                ));
            }
        } else {
            // A healthy or compatible live daemon is authoritative. Do not
            // reject it merely because this desktop lacks a matching payload.
            progress(tr!("deploy.reuse"));
            ensure = false;
        }
        if ensure {
            progress(tr!("deploy.start"));
        }
        let ensure_flag = if force_upload {
            "--ensure --restart"
        } else {
            "--ensure"
        };
        let start = if !ensure {
            ":".to_owned()
        } else if crate::debug_log::is_file_logging_enabled()
            || crate::debug_log::env_debug_active()
        {
            format!(r#"RETTY_LOG=debug exec ./daemon {ensure_flag} "$d/daemon.sock""#)
        } else {
            format!(r#"exec ./daemon {ensure_flag} "$d/daemon.sock""#)
        };
        let refresh_links = if force_upload {
            r#"for name in retty retty-daemon; do
    ln -sf ../daemon "bin/$name"
done
./daemon skill --output "$d/SKILL.md" >/dev/null 2>&1 || true"#
        } else {
            r#"for name in retty retty-daemon; do
    if test ! -e "bin/$name" && test ! -L "bin/$name"; then
        ln -s ../daemon "bin/$name"
    fi
done"#
        };
        self.script(
            &format!(
                r#"{setup}
mkdir -p bin
test ! -L bin
chmod 700 bin
{refresh_links}
{start}"#
            ),
            None,
        )?;
        Ok(())
    }
}

// Give every loopback machine a separate install and outbox so that a failed
// offline-delivery assertion can never leak its queued files to the next test.
#[cfg(test)]
pub(crate) fn test_install_dir(machine: &Machine) -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("RETTY_TEST_REMOTE_DIR")?);
    Some(root.join(&machine.id))
}

pub struct Connection {
    master: Master,
    network: Option<Master>,
    pub link: DaemonLink,
    pub home: PathBuf,
    base: PathBuf,
    local_socket: PathBuf,
    pub platform_os: &'static str,
    pub platform_arch: &'static str,
    pub description: String,
    pub route_id: String,
    pub route_label: String,
    shared: Option<NetworkShare>,
    share_proxy: Option<std::sync::Arc<retty_net::MixedProxy>>,
    last_share_error: Option<String>,
}

impl Connection {
    pub fn connect(machine: &Machine, progress: impl Fn(&str)) -> Result<Self> {
        Self::connect_with_proxy(machine, None, progress)
    }

    pub fn connect_with_proxy(
        machine: &Machine,
        shared_proxy: Option<std::sync::Arc<retty_net::MixedProxy>>,
        progress: impl Fn(&str),
    ) -> Result<Self> {
        Self::connect_with_route(machine, None, shared_proxy, progress)
    }

    /// Connects explicitly through one chosen route (no fallback), used by
    /// manual route switching and route-pinned connects.
    pub fn connect_route(
        machine: &Machine,
        route: &ResolvedRoute,
        progress: impl Fn(&str),
    ) -> Result<Self> {
        Self::connect_with_route(machine, Some(route), None, progress)
    }

    fn connect_with_route(
        machine: &Machine,
        explicit: Option<&ResolvedRoute>,
        shared_proxy: Option<std::sync::Arc<retty_net::MixedProxy>>,
        progress: impl Fn(&str),
    ) -> Result<Self> {
        if let Some(route) = explicit {
            return Self::connect_single(machine, route, shared_proxy, &progress);
        }
        let routes = machine.all_routes();
        if routes.len() <= 1 {
            let route = routes.into_iter().next().unwrap_or_else(|| ResolvedRoute {
                independent: machine.ssh_alias.is_some(),
                id: PRIMARY_ROUTE_ID.to_owned(),
                label: String::new(),
                host: machine.host.clone().unwrap_or_default(),
                user: machine.user.clone(),
                port: machine.port,
                identity_file: machine.identity_file.clone(),
                proxy_jump: machine.proxy_jump.clone(),
                relay: machine.relay.clone(),
            });
            return Self::connect_single(machine, &route, shared_proxy, &progress);
        }
        progress(tr!("deploy.probeRoutes"));
        let probes = parallel_probe_routes(&routes);
        let order = rank_routes(&routes, &probes, machine.route_policy);
        let mut last_error = None;
        for idx in order {
            let route = &routes[idx];
            let label = route.display_label(&crate::i18n::APP);
            progress(&tr!("deploy.probeRoute", route = label));
            match Self::connect_single(machine, route, shared_proxy.clone(), &progress) {
                Ok(conn) => return Ok(conn),
                Err(error) if needs_login(&error) => return Err(error),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| tr!("deploy.destination").into()))
    }

    fn from_parts(
        master: Master,
        link: DaemonLink,
        home: PathBuf,
        base: PathBuf,
        local_socket: PathBuf,
        platform: &Platform,
        route: &ResolvedRoute,
    ) -> Result<Self> {
        let info = link
            .info
            .as_ref()
            .filter(|i| i.compatible())
            .ok_or(tr!("deploy.handshake"))?;
        let description = format!(
            "{} · {} · daemon {}",
            platform.os, platform.arch, info.build
        );
        Ok(Self {
            master,
            network: None,
            link,
            home,
            base,
            local_socket,
            platform_os: platform.os,
            platform_arch: platform.arch,
            description,
            route_id: route.id.clone(),
            route_label: route.display_label(&crate::i18n::APP),
            shared: None,
            share_proxy: None,
            last_share_error: None,
        })
    }

    fn connect_single(
        machine: &Machine,
        route: &ResolvedRoute,
        shared_proxy: Option<std::sync::Arc<retty_net::MixedProxy>>,
        progress: &impl Fn(&str),
    ) -> Result<Self> {
        let routed = machine.with_route(route);
        let net_share = routed.network_share();
        // Start the secondary SSH network master in parallel with the primary
        // master when share_network is enabled, collapsing 2x serial SSH RTTs to 1x.
        let net_master_handle = net_share
            .is_some()
            .then(|| {
                let routed_net = routed.clone();
                std::thread::Builder::new()
                    .name("retty-ssh-net-master".into())
                    .spawn(move || Master::start_network(&routed_net))
                    .ok()
            })
            .flatten();
        progress(tr!("deploy.probe"));
        let (master, platform, base) = Master::start(&routed)?;
        let home = base
            .parent()
            .and_then(Path::parent)
            .ok_or(tr!("deploy.home"))?
            .to_owned();
        let using_default_base = {
            #[cfg(test)]
            {
                test_install_dir(&routed).is_none()
            }
            #[cfg(not(test))]
            {
                true
            }
        };
        #[cfg(test)]
        let base = test_install_dir(&routed).unwrap_or(base);
        progress(tr!("deploy.version"));
        // Open the channel first so deployment decisions use the real remote
        // process state rather than assuming that a file means a healthy daemon.
        let local = master.open_forwarded_socket(&base)?;
        let running = DaemonLink::connect(local.clone()).ok();
        let state = daemon_state(running.as_ref().and_then(|link| link.info.as_ref()));
        let link = if state == DaemonState::Current
            && master.remote_bin_ready
            && using_default_base
            && let Some(link) = running.filter(|l| l.info.as_ref().is_some_and(|i| i.compatible()))
        {
            progress(tr!("deploy.tunnel"));
            link
        } else {
            master.install(&base, &platform, state, false, progress)?;
            progress(tr!("deploy.tunnel"));
            DaemonLink::connect(local.clone())?
        };
        let mut connection = Self::from_parts(master, link, home, base, local, &platform, route)?;
        if let Some(handle) = net_master_handle
            && let Ok(Ok(net_master)) = handle.join()
        {
            connection.network = Some(net_master);
        }
        if let Err(error) = connection.share_with_proxy(net_share, shared_proxy) {
            connection.last_share_error = Some(error);
        }
        Ok(connection)
    }

    /// Read-only startup probe: connects to an already-running compatible remote
    /// daemon without uploading binaries, creating directories, starting a new
    /// daemon, or prompting for interactive authentication.
    pub fn probe_existing(machine: &Machine) -> Result<Option<Self>> {
        let routes = machine.all_routes();
        if routes.len() <= 1 {
            let Some(route) = routes.into_iter().next() else {
                return Ok(None);
            };
            return Self::probe_existing_route(machine, &route);
        }
        let probes = parallel_probe_routes(&routes);
        let order = rank_routes(&routes, &probes, machine.route_policy);
        for idx in order {
            if probes[idx] == RouteProbe::Unavailable {
                continue;
            }
            match Self::probe_existing_route(machine, &routes[idx]) {
                Ok(Some(conn)) => return Ok(Some(conn)),
                Ok(None) => return Ok(None),
                Err(error) if needs_login(&error) => return Err(error),
                Err(_) => continue,
            }
        }
        Ok(None)
    }

    fn probe_existing_route(machine: &Machine, route: &ResolvedRoute) -> Result<Option<Self>> {
        let routed = machine.with_route(route);
        let (master, platform, base) =
            Master::start_with_timeout(&routed, 5, Duration::from_secs(10))?;
        let home = base
            .parent()
            .and_then(Path::parent)
            .ok_or(tr!("deploy.home"))?
            .to_owned();
        #[cfg(test)]
        let base = test_install_dir(&routed).unwrap_or(base);
        let local = master.open_forwarded_socket(&base)?;
        let Ok(mut link) = DaemonLink::connect(local.clone()) else {
            return Ok(None);
        };
        if !link.info.as_ref().is_some_and(|i| i.compatible()) {
            return Ok(None);
        }
        // Automatically upgrade an outdated compatible remote daemon on startup when
        // this desktop carries a matching payload; live PTYs survive via `retire()`.
        if daemon_state(link.info.as_ref()) == DaemonState::Upgrade
            && platform.binary().ok().flatten().is_some()
            && master
                .install(&base, &platform, DaemonState::Upgrade, false, &|_| {})
                .is_ok()
            && let Ok(upgraded) = DaemonLink::connect(local.clone())
            && upgraded.info.as_ref().is_some_and(|i| i.compatible())
        {
            link = upgraded;
        }
        Ok(Self::from_parts(master, link, home, base, local, &platform, route).ok())
    }

    /// Non-destructively upgrades the remote daemon over the active SSH master.
    /// Live PTYs remain running in their holder while the public daemon restarts on the new build.
    pub fn upgrade_daemon(&mut self) -> Result<DaemonInfo> {
        self.deploy_daemon(false)
    }

    /// Force-reinstalls the remote daemon binary over the active SSH master and refreshes
    /// the public daemon without terminating live PTYs in their holder.
    pub fn reinstall_daemon(&mut self) -> Result<DaemonInfo> {
        self.deploy_daemon(true)
    }

    fn deploy_daemon(&mut self, force_upload: bool) -> Result<DaemonInfo> {
        let platform = Platform {
            os: self.platform_os,
            arch: self.platform_arch,
        };
        if platform.binary()?.is_none() {
            return Err(tr!(
                "deploy.payload",
                os = platform.os,
                arch = platform.arch
            ));
        }
        self.master.install(
            &self.base,
            &platform,
            DaemonState::Upgrade,
            force_upload,
            &|_| {},
        )?;
        let link = DaemonLink::connect(self.local_socket.clone())?;
        let info = link
            .info
            .clone()
            .filter(|i| i.compatible())
            .ok_or_else(|| tr!("deploy.handshake").to_owned())?;
        self.description = format!(
            "{} · {} · daemon {}",
            platform.os, platform.arch, info.build
        );
        self.link = link;
        Ok(info)
    }

    pub fn logout_risk(&self) -> bool {
        self.master.logout_risk.load(Ordering::Acquire)
    }

    /// OpenSSH compression dictionaries span channels. Do not mix web
    /// responses and reverse SOCKS traffic with terminal/clipboard bytes.
    /// This is called only on a connection worker, never from the UI.
    fn network(&mut self) -> Result<&Master> {
        self.check_network();
        if self.network.is_none() {
            let network = Master::start_network(&self.master.machine)?;
            self.network = Some(network);
        }
        Ok(self.network.as_ref().unwrap())
    }

    pub fn check_network(&mut self) {
        if self
            .network
            .as_mut()
            .is_some_and(|m| !matches!(m.child.try_wait(), Ok(None)))
        {
            self.network = None;
            self.shared = None;
            self.share_proxy = None;
            self.last_share_error = None;
        }
    }

    pub fn forward_stream(&mut self, host: &str, port: u16) -> io::Result<retty_net::RemoteStream> {
        let master = self.network().map_err(io::Error::other)?;
        let mut cmd = master.command();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let target = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        // Never let a dead control socket fall back to a fresh login.
        let child = cmd
            .args([
                "-oProxyCommand=false",
                "-oExitOnForwardFailure=yes",
                "-W",
                &target,
                "--",
                &master.destination,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        retty_net::RemoteStream::from_child(child)
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.master.child.try_wait(), Ok(None))
    }

    /// Validate a fresh daemon channel over the existing SSH master. Called only on
    /// connection/recovery workers; `alive` remains the cheap UI-thread check.
    /// Skipping a separate `ssh -O check` avoids a redundant subprocess spawn per probe.
    pub fn probe(&mut self) -> Result<()> {
        if !self.alive() {
            return Err(tr!("host.interrupted").into());
        }
        self.link
            .client()?
            .hello()
            .and_then(|hello| {
                if hello.compatible() {
                    Ok(())
                } else {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "incompatible daemon",
                    ))
                }
            })
            .map_err(|e| tr!("daemon.unreachable", error = e))
    }

    pub fn control(&self) -> PathBuf {
        self.master.control()
    }

    pub fn socket(&self) -> PathBuf {
        self.local_socket.clone()
    }

    pub fn share_traffic_counters(&self) -> Option<std::sync::Arc<retty_net::TrafficCounters>> {
        self.share_proxy.as_ref().map(|p| p.counters())
    }

    /// Probes Retty cloud components on the connected remote host (daemon binary,
    /// `retty` CLI/SKILL companion files, live session and relay counts).
    pub(crate) fn probe_remote_components(&self) -> Result<RemoteComponentsProbe> {
        let mut sessions_count = self.link.info.as_ref().map(|i| i.sessions);
        let mut relay = None;
        if let Ok(mut client) = self.link.client() {
            if let Ok(list) = client.list() {
                sessions_count = Some(list.len());
            }
            if let Ok(status) = client.relay_status() {
                relay = Some(status);
            }
        }
        let base_q = shell_quote(&self.base.to_string_lossy());
        let files_out = self.master.script(
            &format!(
                r#"set -u
d={base_q}
cli=0; skill=0
if test -x "$d/bin/retty"; then cli=1; fi
if test -s "$d/SKILL.md"; then skill=1; fi
printf 'RETTY_FILES=%s,%s\n' "$cli" "$skill""#
            ),
            None,
        )?;
        let mut cli_ready = false;
        let mut skill_ready = false;
        if let Some((_, tail)) = files_out.split_once("RETTY_FILES=")
            && let Some(line) = tail.split_whitespace().next()
        {
            let mut parts = line.split(',');
            cli_ready = parts.next() == Some("1");
            skill_ready = parts.next() == Some("1");
        }
        Ok(RemoteComponentsProbe {
            platform_os: self.platform_os.to_owned(),
            cli_ready,
            skill_ready,
            sessions_count,
            relay,
        })
    }

    /// Shuts down the active daemon (if running) and removes Retty daemon files under `self.base`.
    pub(crate) fn uninstall_remote_daemon(&mut self) -> Result<()> {
        if let Ok(mut client) = self.link.client() {
            if let Ok(list) = client.list() {
                for info in list {
                    let _ = client.close(info.id);
                }
            }
            let _ = client.shutdown(true);
        }
        remove_remote_daemon_dir(&self.master, &self.base)
    }
    /// A setting is only a request. Report a port once OpenSSH has acknowledged the forward.
    pub fn shared_port(&self) -> Option<u16> {
        self.shared.map(|s| s.remote_port)
    }
    pub fn take_share_error(&mut self) -> Option<String> {
        self.last_share_error.take()
    }
    pub fn share(&mut self, next: Option<NetworkShare>) -> Result<()> {
        self.share_with_proxy(next, None)
    }

    pub fn share_with_proxy(
        &mut self,
        next: Option<NetworkShare>,
        proxy: Option<std::sync::Arc<retty_net::MixedProxy>>,
    ) -> Result<()> {
        self.check_network();
        match (next, self.shared) {
            (None, None) => return Ok(()),
            (Some(req), Some(cur))
                if cur.remote_port == req.remote_port
                    || share_port_candidates(req.remote_port).contains(&cur.remote_port) =>
            {
                return Ok(());
            }
            _ => {}
        }
        if let Some(previous) = self.shared {
            self.network()?.forward(&previous.control_args(false))?;
            self.shared = None;
        }
        if let Some(mut share) = next {
            if share.local_proxy_port.is_none() {
                if let Some(p) = proxy {
                    self.share_proxy = Some(p);
                } else if self.share_proxy.is_none() {
                    let p = std::sync::Arc::new(
                        retty_net::MixedProxy::start_system()
                            .map_err(|e| tr!("deploy.share", error = e))?,
                    );
                    self.share_proxy = Some(p);
                }
                share.local_proxy_port = self.share_proxy.as_ref().map(|p| p.port());
            }
            let preferred = share.remote_port;
            let mut first_error = None;
            let mut bound = None;
            for candidate in share_port_candidates(preferred) {
                share.remote_port = candidate;
                match self.network()?.forward(&share.control_args(true)) {
                    Ok(()) => {
                        bound = Some(share);
                        break;
                    }
                    Err(e) => {
                        let retryable = is_port_forward_retryable(&e);
                        if first_error.is_none() {
                            first_error = Some(e);
                        }
                        if !retryable {
                            break;
                        }
                    }
                }
            }
            let Some(bound_share) = bound else {
                let err = first_error.unwrap_or_else(|| "port forwarding failed".into());
                crate::debug_log::log(
                    retty_net::diag::LogLevel::Warn,
                    "deploy.share",
                    format!(
                        "ssh reverse forward failed for {} (preferred_port={}): {err}",
                        self.description, preferred
                    ),
                );
                return Err(tr!("deploy.share", error = err));
            };
            if bound_share.remote_port != preferred {
                crate::debug_log::log(
                    retty_net::diag::LogLevel::Info,
                    "deploy.share",
                    format!(
                        "ssh reverse forward for {} fell back from busy port {} to {}",
                        self.description, preferred, bound_share.remote_port
                    ),
                );
            } else {
                crate::debug_log::log(
                    retty_net::diag::LogLevel::Info,
                    "deploy.share",
                    format!(
                        "ssh reverse forward active for {} (remote_port={}, local_proxy_port={:?})",
                        self.description, bound_share.remote_port, bound_share.local_proxy_port
                    ),
                );
            }
            self.last_share_error = None;
            self.shared = Some(bound_share);
        }
        Ok(())
    }
}

fn share_port_candidates(preferred: u16) -> Vec<u16> {
    use retty_net::share::SHARE_PORT_RANGE;
    let mut out = vec![preferred];
    if preferred != 0 && SHARE_PORT_RANGE.contains(&preferred) {
        let span = u64::from(SHARE_PORT_RANGE.end - SHARE_PORT_RANGE.start);
        let base = u64::from(preferred - SHARE_PORT_RANGE.start);
        for offset in 1..=5u64 {
            out.push(SHARE_PORT_RANGE.start + ((base + offset) % span) as u16);
        }
    }
    out
}

fn is_port_forward_retryable(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    let non_retryable = [
        "administratively prohibited",
        "forwarding disabled",
        "allowtcpforwarding",
        "permission denied",
        "timed out",
        "timeout",
        "connection closed",
        "connection reset",
        "broken pipe",
        "control socket",
        "master running",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    !non_retryable
}

fn remove_remote_daemon_dir(master: &Master, base: &Path) -> Result<()> {
    let base_q = shell_quote(&base.to_string_lossy());
    master.script(
        &format!(
            r#"set -eu
d={base_q}
if test -d "$d" && test ! -L "$d"; then
    cd "$d"
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        test ! -e daemon.sock && break
        sleep 0.1
    done
    rm -rf daemon daemon.sock daemon.sock.* daemon.log daemon.log.* bin SKILL.md net-helper net-helper.* logs cache outbox received notes relay.json upload.* .upload*
    cd /
    rmdir "$d" 2>/dev/null || true
fi"#
        ),
        None,
    )?;
    Ok(())
}

/// Uninstalls the remote `retty-daemon` installation cleanly even when the host is
/// currently detached/disconnected, gracefully shutting down any live daemon on
/// `daemon.sock` before removing files under `~/.retty/remote`.
pub(crate) fn uninstall_remote_daemon_standalone(machine: &Machine) -> Result<()> {
    let routes = machine.all_routes();
    let targets: Vec<ResolvedRoute> = if routes.is_empty() {
        vec![ResolvedRoute {
            independent: machine.ssh_alias.is_some(),
            id: PRIMARY_ROUTE_ID.to_owned(),
            label: String::new(),
            host: machine.host.clone().unwrap_or_default(),
            user: machine.user.clone(),
            port: machine.port,
            identity_file: machine.identity_file.clone(),
            proxy_jump: machine.proxy_jump.clone(),
            relay: machine.relay.clone(),
        }]
    } else {
        routes
    };
    let mut last_error = None;
    for route in targets {
        let routed = machine.with_route(&route);
        match Master::start(&routed) {
            Ok((master, _platform, base)) => {
                #[cfg(test)]
                let base = test_install_dir(&routed).unwrap_or(base);
                if let Ok(local) = master.open_forwarded_socket(&base)
                    && let Ok(link) = DaemonLink::connect(local)
                    && let Ok(mut client) = link.client()
                {
                    if let Ok(list) = client.list() {
                        for info in list {
                            let _ = client.close(info.id);
                        }
                    }
                    let _ = client.shutdown(true);
                }
                return remove_remote_daemon_dir(&master, &base);
            }
            Err(error) if needs_login(&error) => return Err(error),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| tr!("deploy.destination").into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_transport_failures_auto_retry() {
        assert!(needs_login("user@box: Permission denied (publickey)."));
        assert!(needs_login("Host key verification failed."));
        assert!(!needs_login("Connection reset by peer"));
    }

    #[test]
    fn selects_only_compatible_binaries() {
        assert_eq!(Platform::parse("Darwin", "arm64").unwrap().arch, "aarch64");
        assert_eq!(Platform::parse("Linux", "amd64").unwrap().arch, "x86_64");
        assert!(Platform::parse("Linux", "armv7l").is_err());
        assert!(Platform::parse("FreeBSD", "x86_64").is_err());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn development_runs_find_release_payloads() {
        let temp = tempfile::tempdir().unwrap();
        let name = "retty-daemon-linux-x86_64";
        let payload = temp.path().join("target/release/daemons").join(name);
        std::fs::create_dir_all(payload.parent().unwrap()).unwrap();
        File::create(&payload).unwrap();

        assert_eq!(
            development_payload(&temp.path().join("target/debug"), name),
            Some(payload.clone())
        );
        assert_eq!(
            development_payload(&temp.path().join("target/debug/deps"), name),
            Some(payload)
        );
    }

    #[test]
    fn deployment_follows_live_daemon_state() {
        let current = DaemonInfo {
            protocol: PROTOCOL_VERSION,
            build: retty_daemon::build_id().into(),
            pid: 10,
            sessions: 0,
        };
        assert_eq!(daemon_state(Some(&current)), DaemonState::Current);

        let previous = DaemonInfo {
            protocol: PROTOCOL_VERSION,
            build: "0.1.0+protocol.5+previous".into(),
            ..current
        };
        assert_eq!(daemon_state(Some(&previous)), DaemonState::Upgrade);

        let legacy = DaemonInfo {
            protocol: 1,
            ..previous
        };
        assert_eq!(daemon_state(Some(&legacy)), DaemonState::Install);
        assert_eq!(daemon_state(None), DaemonState::Install);
    }

    #[test]
    fn parse_master_probe_supports_gzip_capability_and_legacy_formats() {
        assert_eq!(
            parse_master_probe("banner\nRETTY\tLinux\tx86_64\t/home/u\tunknown\t1\t1\n"),
            Some(("Linux", "x86_64", "/home/u", false, true, true))
        );
        assert_eq!(
            parse_master_probe("\nRETTY\tDarwin\tarm64\t/Users/u\tlogout\t1\n"),
            Some(("Darwin", "arm64", "/Users/u", true, true, false))
        );
        assert_eq!(
            parse_master_probe("\nRETTY\tLinux\taarch64\t/root\tunknown\n"),
            Some(("Linux", "aarch64", "/root", false, false, false))
        );
    }

    #[test]
    fn embedded_payload_hashes_and_streams_without_tempfile() {
        let payload = DaemonPayload::Embedded(b"retty-embedded-daemon-payload-test-bytes");
        let digest = payload.sha256().unwrap();
        assert_eq!(
            digest,
            format!(
                "{:x}",
                Sha256::digest(b"retty-embedded-daemon-payload-test-bytes")
            )
        );
        let mut raw = Vec::new();
        payload.write_to(&mut raw, false).unwrap();
        assert_eq!(raw, b"retty-embedded-daemon-payload-test-bytes");
        let mut gz = Vec::new();
        payload.write_to(&mut gz, true).unwrap();
        assert_eq!(&gz[..2], &[0x1f, 0x8b], "expected gzip magic header");
    }
}

#[cfg(test)]
mod ssh_tests {
    use super::*;
    use retty_daemon::{Client, CreateSpec};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Ok(mut c) = Client::connect(&self.0.join("daemon.sock")) {
                let _ = c.shutdown(true);
            }
        }
    }

    #[test]
    #[ignore = "isolated OpenSSH server via scripts/test-ssh.sh"]
    fn loopback_ssh_install_reconnect() {
        let machine = Machine::ssh("test", "retty-test");
        let base = test_install_dir(&machine).unwrap();
        let _guard = Cleanup(base.clone());
        let report = |s: &str| eprintln!("{s}");
        let mut first = Connection::connect(&machine, report).unwrap();
        let path = base.join("daemon");
        let original = path.metadata().unwrap();
        assert_eq!(original.permissions().mode() & 0o777, 0o700);
        assert!(first.alive());
        let mut c = first.link.client().unwrap();
        let hello = c.hello().unwrap();
        let session = c
            .create(CreateSpec {
                shell: Some("/bin/sh".into()),
                ..Default::default()
            })
            .unwrap();
        c.input(session.id, b"export KEEP=48\r").unwrap();
        drop(c);
        drop(first);
        let mut second = Connection::connect(&machine, report).unwrap();
        assert_eq!(
            original.ino(),
            path.metadata().unwrap().ino(),
            "unchanged binary must not be uploaded"
        );
        let mut c = second.link.client().unwrap();
        assert_eq!(c.hello().unwrap().pid, hello.pid);
        assert_eq!(c.list().unwrap()[0].id, session.id);
        c.input(session.id, b"echo ALIVE_$((KEEP+3))\r").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !c.snapshot(session.id, 0).unwrap().vt.contains("ALIVE_51") {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(30));
        }
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert!(second.network.is_none());
        second.share(Some(NetworkShare::new(port))).unwrap();
        assert_ne!(second.control(), second.network.as_ref().unwrap().control());
        let mut socks = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        socks
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        std::io::Write::write_all(&mut socks, &[5, 1, 0]).unwrap();
        let mut reply = [0; 2];
        socks.read_exact(&mut reply).unwrap();
        assert_eq!(reply, [5, 0]);
        drop(socks);

        // Verify the exact same SSH reverse-forwarded port also serves HTTP CONNECT
        // (for pip, npm, apt, wget, node, go, etc.) and SOCKS4a.
        let echo_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let echo_port = echo_listener.local_addr().unwrap().port();
        let echo_t = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut conn, _) = echo_listener.accept().unwrap();
                let mut buf = [0u8; 32];
                let n = conn.read(&mut buf).unwrap();
                std::io::Write::write_all(&mut conn, b"OK:").unwrap();
                std::io::Write::write_all(&mut conn, &buf[..n]).unwrap();
                let _ = conn.shutdown(std::net::Shutdown::Write);
            }
        });
        let mut http_conn = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        http_conn
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        std::io::Write::write_all(
            &mut http_conn,
            format!(
                "CONNECT 127.0.0.1:{echo_port} HTTP/1.1\r\nHost: 127.0.0.1:{echo_port}\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let mut ok_head = [0u8; 39];
        http_conn.read_exact(&mut ok_head).unwrap();
        assert_eq!(&ok_head, b"HTTP/1.1 200 Connection Established\r\n\r\n");
        std::io::Write::write_all(&mut http_conn, b"http-ssh").unwrap();
        http_conn.shutdown(std::net::Shutdown::Write).unwrap();
        let mut got = Vec::new();
        http_conn.read_to_end(&mut got).unwrap();
        assert_eq!(got, b"OK:http-ssh");

        let mut s4 = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s4.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut req4 = vec![4u8, 1];
        req4.extend_from_slice(&echo_port.to_be_bytes());
        req4.extend_from_slice(&[0, 0, 0, 1, 0]);
        req4.extend_from_slice(b"localhost\0");
        std::io::Write::write_all(&mut s4, &req4).unwrap();
        let mut rep4 = [0u8; 8];
        s4.read_exact(&mut rep4).unwrap();
        assert_eq!(&rep4[..2], &[0, 0x5A]);
        std::io::Write::write_all(&mut s4, b"s4a-ssh").unwrap();
        s4.shutdown(std::net::Shutdown::Write).unwrap();
        let mut got4 = Vec::new();
        s4.read_to_end(&mut got4).unwrap();
        assert_eq!(got4, b"OK:s4a-ssh");
        echo_t.join().unwrap();

        second.share(None).unwrap();
        c.close(session.id).unwrap();
        assert!(c.list().unwrap().is_empty());
        c.shutdown(false).unwrap();
    }

    #[test]
    fn rank_routes_respects_priority_and_fastest_policies() {
        use crate::config::{PRIMARY_ROUTE_ID, ResolvedRoute, RoutePolicy};
        use crate::latency::RouteProbe;

        let route = |id: &str| ResolvedRoute {
            independent: false,
            id: id.into(),
            label: id.into(),
            host: "example.invalid".into(),
            user: None,
            port: None,
            identity_file: None,
            proxy_jump: None,
            relay: None,
        };
        let routes = vec![
            route(PRIMARY_ROUTE_ID),
            route("lan"),
            route("ts"),
            route("jump"),
        ];
        let probes = vec![
            RouteProbe::Unavailable,
            RouteProbe::Reachable(Duration::from_millis(45)),
            RouteProbe::Reachable(Duration::from_millis(8)),
            RouteProbe::Proxied,
        ];

        // Priority keeps configured order among reachable/proxied routes, pushing unavailable last.
        assert_eq!(
            rank_routes(&routes, &probes, RoutePolicy::Priority),
            vec![1, 2, 3, 0]
        );

        // Fastest sorts reachable routes by ascending RTT, then proxied, then unavailable.
        assert_eq!(
            rank_routes(&routes, &probes, RoutePolicy::Fastest),
            vec![2, 1, 3, 0]
        );

        // If a proxied route precedes a reachable route, Priority still preserves configured order.
        let probes_proxied_first = vec![
            RouteProbe::Proxied,
            RouteProbe::Reachable(Duration::from_millis(5)),
            RouteProbe::Unavailable,
            RouteProbe::Reachable(Duration::from_millis(2)),
        ];
        assert_eq!(
            rank_routes(&routes, &probes_proxied_first, RoutePolicy::Priority),
            vec![0, 1, 3, 2]
        );
        assert_eq!(
            rank_routes(&routes, &probes_proxied_first, RoutePolicy::Fastest),
            vec![3, 1, 0, 2]
        );
    }

    #[test]
    fn valid_proxy_jump_accepts_hops_and_rejects_injection() {
        assert!(valid_proxy_jump("bastion.example.com"));
        assert!(valid_proxy_jump("ops@bastion.example.com:2222"));
        assert!(valid_proxy_jump("jump1,alice@10.0.0.2:2200,[fd00::1]:22"));
        assert!(!valid_proxy_jump(""));
        assert!(!valid_proxy_jump("-oProxyCommand=id"));
        assert!(!valid_proxy_jump("jump1,-oProxyCommand=id"));
        assert!(!valid_proxy_jump("bastion.example.com;id"));
        assert!(!valid_proxy_jump("bastion example.com"));
        assert!(!valid_proxy_jump("bastion:0"));
        assert!(!valid_proxy_jump("jump1,"));
    }

    #[test]
    fn share_port_candidates_and_permission_detection() {
        let ports = share_port_candidates(29998);
        assert_eq!(ports, vec![29998, 29999, 20000, 20001, 20002, 20003]);
        assert!(!is_port_forward_retryable(
            "SSH exit status: 255 · administratively prohibited"
        ));
        assert!(!is_port_forward_retryable("SSH operation timed out"));
        assert!(is_port_forward_retryable(
            "SSH exit status: 255 · Error: remote port forwarding failed for listen port 24567"
        ));
    }
}
