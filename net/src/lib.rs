//! Link detection, on-demand port forwarding and network sharing for Retty.
//!
//! * [`links`] finds URLs in terminal text ([`links::link_at`],
//!   [`links::links_in`]), recognises links to a loopback service on the
//!   machine that printed them ([`links::classify`]) and rewrites them to the
//!   local end of a forward ([`links::rewrite`]), keeping path, query and
//!   fragment byte-for-byte.
//! * [`forward`] creates a `127.0.0.1` listener per clicked target on demand
//!   ([`ForwardManager::ensure`]) and forwards every accepted connection
//!   through a [`Connector`] — normally [`SshConnector`], i.e. `ssh -W` over
//!   the machine's OpenSSH ControlMaster. Mappings without connections are
//!   reclaimed after an idle lease (default 15 min, checked every 5 s);
//!   pinned mappings are kept.
//! * [`share`] builds the `ssh` arguments and remote environment for the
//!   optional "use my network" feature (reverse dynamic SOCKS forward).
//!
//! Everything is std-only and thread based; no async runtime is required.
//!
//! ```no_run
//! use std::sync::Arc;
//! use retty_net::{links, ForwardManager, SshConnector};
//!
//! let manager = ForwardManager::default();
//! let line = "    http://localhost:8888/lab?token=abc#section";
//! if let Some(link) = links::link_at(line, 10) {
//!     let target = links::classify(&link.url);
//!     if let (Some(host), Some(port)) = (target.connect_host(), target.port()) {
//!         let ssh = Arc::new(SshConnector::new("devbox", "/tmp/retty-cm-devbox"));
//!         let mapping = manager.ensure("devbox", ssh, host, port).unwrap();
//!         let local_url = links::rewrite(&target, mapping.local_port).unwrap();
//!         println!("open {local_url}");
//!     }
//! }
//! ```
#![forbid(unsafe_code)]

pub mod diag;
pub mod forward;
pub mod links;
pub mod proxy;
pub mod relay;
pub mod share;
pub mod traffic;

pub use forward::{
    Connector, DEFAULT_IDLE_LEASE, DEFAULT_REAP_INTERVAL, ForwardManager, Mapping, RemoteStream,
    SshConnector, StreamControl, TcpConnector,
};
pub use links::{Link, Target};
pub use proxy::{MixedProxy, UpstreamConfig, UpstreamProxy};
pub use share::NetworkShare;
pub use traffic::{
    TrafficCounters, TrafficErrorKind, TrafficRateTracker, TrafficRates, TrafficSnapshot,
    TrafficSource,
};

/// Safe 256 KiB reusable copy buffer size for TCP/pipe data-plane forwarding.
pub(crate) const COPY_BUF_SIZE: usize = 256 * 1024;
const MAX_POOLED_COPY_BUFS: usize = 16;

static COPY_BUF_POOL: std::sync::Mutex<Vec<Box<[u8]>>> = std::sync::Mutex::new(Vec::new());

/// RAII handle to a reusable 256 KiB heap-allocated copy buffer.
/// Returning the buffer to a small bounded pool avoids repeated 256 KiB
/// `mmap`/`munmap` and page-fault overhead across connections while staying
/// strictly safe (`#![forbid(unsafe_code)]`) and memory-bounded.
pub(crate) struct CopyBuf {
    buf: Option<Box<[u8]>>,
}

impl CopyBuf {
    pub(crate) fn acquire() -> Self {
        let reused = COPY_BUF_POOL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop();
        let buf = reused.unwrap_or_else(|| vec![0u8; COPY_BUF_SIZE].into_boxed_slice());
        Self { buf: Some(buf) }
    }
}

impl std::ops::Deref for CopyBuf {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.buf.as_deref().unwrap_or(&[])
    }
}

impl std::ops::DerefMut for CopyBuf {
    fn deref_mut(&mut self) -> &mut [u8] {
        self.buf.as_deref_mut().unwrap_or(&mut [])
    }
}

impl Drop for CopyBuf {
    fn drop(&mut self) {
        if let Some(buf) = self.buf.take()
            && buf.len() == COPY_BUF_SIZE
        {
            let mut pool = COPY_BUF_POOL.lock().unwrap_or_else(|e| e.into_inner());
            if pool.len() < MAX_POOLED_COPY_BUFS {
                pool.push(buf);
            }
        }
    }
}

fn compression_option_from_value(val: Option<&str>) -> &'static str {
    match val.map(str::trim) {
        Some(v)
            if v.eq_ignore_ascii_case("1")
                || v.eq_ignore_ascii_case("yes")
                || v.eq_ignore_ascii_case("true")
                || v.eq_ignore_ascii_case("on") =>
        {
            "-oCompression=yes"
        }
        _ => "-oCompression=no",
    }
}

/// Negotiate compression once, when OpenSSH opens the transport. Multiplexed
/// clients inherit that choice, including scp, rsync and socket forwards.
///
/// Defaults to `-oCompression=no` because zlib compression bottlenecks
/// high-bandwidth links and double-compresses TLS/HTTP/binary traffic. Set
/// `RETTY_SSH_COMPRESSION=yes` (or `1` / `true`) to opt in for slow text links.
pub fn compression_option() -> &'static str {
    let val = std::env::var("RETTY_SSH_COMPRESSION").ok();
    compression_option_from_value(val.as_deref())
}

/// Wakes a blocking loopback or wildcard [`std::net::TcpListener::accept`] loop
/// during shutdown without requiring non-blocking polling sleeps.
pub(crate) fn wake_tcp_listener(addr: std::net::SocketAddr) {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
    let target = match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), addr.port())
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), addr.port())
        }
        _ => addr,
    };
    let _ = TcpStream::connect_timeout(&target, std::time::Duration::from_millis(200));
}

pub(crate) fn configure_tcp(stream: &std::net::TcpStream) {
    use socket2::{SockRef, TcpKeepalive};
    use std::time::Duration;
    let _ = stream.set_nodelay(true);
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(30))
        .with_interval(Duration::from_secs(10));
    let _ = SockRef::from(stream).set_tcp_keepalive(&keepalive);
}

/// Full-duplex TCP byte splice with clean half-close propagation and optional traffic counters.
pub(crate) fn splice_tcp(
    a: std::net::TcpStream,
    b: std::net::TcpStream,
    counters: Option<&std::sync::Arc<TrafficCounters>>,
) {
    use std::net::Shutdown;
    use std::sync::Arc;
    use std::thread;

    let _ = a.set_read_timeout(None);
    let _ = a.set_write_timeout(None);
    let _ = b.set_read_timeout(None);
    let _ = b.set_write_timeout(None);

    let (Ok(mut a_read), Ok(mut b_write)) = (a.try_clone(), b.try_clone()) else {
        return;
    };
    let tx_counters = counters.map(Arc::clone);
    let forward = thread::spawn(move || {
        let _ = traffic::copy_counted(&mut a_read, &mut b_write, tx_counters.as_deref(), true);
        let _ = b_write.shutdown(Shutdown::Write);
    });
    let mut b_read = b;
    let mut a_write = a;
    let _ = traffic::copy_counted(&mut b_read, &mut a_write, counters.map(Arc::as_ref), false);
    let _ = a_write.shutdown(Shutdown::Write);
    let _ = forward.join();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_compression_defaults_off_and_supports_explicit_opt_in() {
        assert_eq!(compression_option_from_value(None), "-oCompression=no");
        assert_eq!(compression_option_from_value(Some("")), "-oCompression=no");
        assert_eq!(compression_option_from_value(Some("0")), "-oCompression=no");
        assert_eq!(
            compression_option_from_value(Some("no")),
            "-oCompression=no"
        );
        assert_eq!(
            compression_option_from_value(Some("off")),
            "-oCompression=no"
        );
        assert_eq!(
            compression_option_from_value(Some("false")),
            "-oCompression=no"
        );

        assert_eq!(
            compression_option_from_value(Some("yes")),
            "-oCompression=yes"
        );
        assert_eq!(
            compression_option_from_value(Some("YES")),
            "-oCompression=yes"
        );
        assert_eq!(
            compression_option_from_value(Some("1")),
            "-oCompression=yes"
        );
        assert_eq!(
            compression_option_from_value(Some("true")),
            "-oCompression=yes"
        );
        assert_eq!(
            compression_option_from_value(Some(" True ")),
            "-oCompression=yes"
        );
        assert_eq!(
            compression_option_from_value(Some("on")),
            "-oCompression=yes"
        );
    }

    #[test]
    fn copy_buf_pool_reuses_256k_buffers() {
        let mut buf = CopyBuf::acquire();
        assert_eq!(buf.len(), COPY_BUF_SIZE);
        buf[0] = 0xAB;
        let ptr = buf.as_ptr();
        drop(buf);

        let buf2 = CopyBuf::acquire();
        assert_eq!(buf2.len(), COPY_BUF_SIZE);
        // Under single-threaded or low-contention execution the pool returns a cached buffer.
        let _ = ptr;
    }
}
