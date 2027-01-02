#![forbid(unsafe_code)]

#[cfg(unix)]
fn main() -> std::io::Result<()> {
    use std::io::Error;
    if retty_daemon::file_cli(std::env::args_os().skip(1))? {
        return Ok(());
    }
    if retty_daemon::relay_cli(std::env::args_os().skip(1), ensure)? {
        return Ok(());
    }
    if retty_net::relay::run_cli(std::env::args_os().skip(1))? {
        return Ok(());
    }
    let mut args = std::env::args_os().skip(1);
    let path = match (args.next(), args.next(), args.next(), args.next()) {
        (None, None, None, None) => retty_daemon::socket_path()?,
        (Some(flag), Some(path), None, None) if flag == "--socket" => path.into(),
        (Some(flag), Some(path), None, None) if flag == "--ensure" => {
            return ensure_with(path.as_ref(), false);
        }
        (Some(flag), Some(opt), Some(path), None) if flag == "--ensure" && opt == "--restart" => {
            return ensure_with(path.as_ref(), true);
        }
        (Some(flag), None, None, None) if flag == "--version" || flag == "-V" => {
            println!("{}", retty_daemon::build_id());
            return Ok(());
        }
        (Some(flag), None, None, None) if flag == "--help" || flag == "-h" => {
            println!("Usage: retty-daemon [--socket PATH | --ensure [--restart] PATH | --version]");
            println!();
            println!("{}", retty_daemon::FILE_HELP);
            println!();
            println!("{}", retty_net::relay::RELAY_HELP);
            return Ok(());
        }
        _ => {
            return Err(Error::other(
                "usage: retty-daemon [--socket PATH | --ensure [--restart] PATH | --version | --help]",
            ));
        }
    };
    retty_daemon::run_service(&path, false)
}

/// Invoked through SSH. Never replace a live or unknown server behind a user's back.
/// Return only after hello succeeds, with no child inheriting the SSH channel's descriptors.
#[cfg(unix)]
fn ensure(socket: &std::path::Path) -> std::io::Result<()> {
    ensure_with(socket, false)
}

#[cfg(unix)]
struct StartupBackoff {
    next_ms: u64,
    max_ms: u64,
}

#[cfg(unix)]
impl StartupBackoff {
    fn new() -> Self {
        Self {
            next_ms: 1,
            max_ms: 16,
        }
    }

    fn next_delay(&mut self) -> std::time::Duration {
        let delay = std::time::Duration::from_millis(self.next_ms);
        self.next_ms = self.next_ms.saturating_mul(2).min(self.max_ms);
        delay
    }

    fn sleep(&mut self) {
        std::thread::sleep(self.next_delay());
    }
}

#[cfg(unix)]
fn ensure_with(socket: &std::path::Path, force_restart: bool) -> std::io::Result<()> {
    use retty_daemon::{Client, PROTOCOL_VERSION, build_id};
    use std::io::{Error, ErrorKind};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(6);
    match Client::connect(socket) {
        Ok(mut client) => {
            // Protocol 1 predates hello but still understands list/shutdown.
            // A failed handshake alone must not prevent a safe idle upgrade.
            let info = match client.hello() {
                Ok(info) => Some(info),
                Err(e) if matches!(e.kind(), ErrorKind::InvalidInput | ErrorKind::InvalidData) => {
                    None
                }
                Err(e) => return Err(e),
            };
            if !force_restart
                && info.as_ref().is_some_and(|info| {
                    info.build == build_id() && info.protocol == PROTOCOL_VERSION
                })
            {
                return Ok(());
            }
            let stop = if info
                .as_ref()
                .is_some_and(|i| i.supports_retire() && i.sessions > 0)
            {
                client.retire()
            } else {
                client.shutdown(false)
            };
            if let Err(e) = stop {
                if e.kind() == ErrorKind::ResourceBusy
                    && info.as_ref().is_some_and(|info| info.compatible())
                {
                    // The new binary is already on disk. Keep this compatible
                    // process and its sessions; a later connection can upgrade it.
                    return Ok(());
                }
                let build = info
                    .map(|info| info.build)
                    .unwrap_or_else(|| "legacy".into());
                return Err(Error::other(format!(
                    "daemon {build} has active sessions or cannot stop: {e}"
                )));
            }
            let mut stop_backoff = StartupBackoff::new();
            while socket.exists() && Instant::now() < deadline {
                stop_backoff.sleep();
            }
            if socket.exists() {
                return Err(Error::other("waiting for previous daemon to stop"));
            }
        }
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {}
        Err(e) => return Err(e),
    }
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--socket")
        .arg(socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let mut start_backoff = StartupBackoff::new();
    loop {
        if let Ok(mut client) = Client::connect(socket) {
            let hello = client.hello()?;
            if hello.build == build_id() && hello.protocol == PROTOCOL_VERSION {
                return Ok(());
            }
            return Err(Error::other(format!(
                "unexpected daemon build after startup: {}",
                hello.build
            )));
        }
        if let Some(status) = child.try_wait()? {
            let detail = retty_net::diag::read_tail_lines(&socket.with_file_name("daemon.log"), 4)
                .into_iter()
                .rev()
                .find(|l| l.contains("[ERROR]") || l.contains("[WARN]"));
            return Err(Error::other(match detail {
                Some(line) => format!("daemon startup failed ({status}): {line}"),
                None => format!("daemon startup failed ({status})"),
            }));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let detail = retty_net::diag::read_tail_lines(&socket.with_file_name("daemon.log"), 4)
                .into_iter()
                .rev()
                .find(|l| l.contains("[ERROR]") || l.contains("[WARN]"));
            return Err(Error::other(match detail {
                Some(line) => format!("daemon startup timed out: {line}"),
                None => "daemon startup timed out".into(),
            }));
        }
        start_backoff.sleep();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::StartupBackoff;
    use std::time::Duration;

    #[test]
    fn ensure_startup_backoff_ramps_1_2_4_8_16_ms() {
        let mut backoff = StartupBackoff::new();
        let seq: Vec<Duration> = (0..7).map(|_| backoff.next_delay()).collect();
        assert_eq!(
            seq,
            vec![
                Duration::from_millis(1),
                Duration::from_millis(2),
                Duration::from_millis(4),
                Duration::from_millis(8),
                Duration::from_millis(16),
                Duration::from_millis(16),
                Duration::from_millis(16),
            ]
        );
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("Retty daemon currently requires Unix sockets and a Unix PTY");
    std::process::exit(1);
}
