//! Local multi-protocol mixed proxy for Retty's "Share local network" feature.
//!
//! A single loopback listener automatically detects every incoming TCP proxy protocol
//! from its first byte:
//! - `0x05`: SOCKS5 (`CONNECT`, IPv4 / IPv6 / domain `socks5h://` & `socks5://`)
//! - `0x04`: SOCKS4 & SOCKS4a (`CONNECT`, IPv4 / domain `socks4a://` & `socks4://`)
//! - ASCII HTTP method:
//!   - `CONNECT host:port HTTP/1.x` (HTTPS / TLS / WebSocket / arbitrary TCP tunnel)
//!   - Forward HTTP requests (`GET`/`POST`/`PUT`/`DELETE`/`HEAD`/`OPTIONS`/`PATCH`/`TRACE`
//!     with absolute-form `http://host[:port]/path` or `Host:` header)
//!
//! Outbound connections can go directly through the local OS network stack (including
//! VPN / TUN interfaces) or automatically chain through any active desktop HTTP, HTTPS,
//! SOCKS5, or SOCKS4/4a system/environment proxy while respecting `NO_PROXY` rules.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::traffic::{TrafficCounters, TrafficErrorKind, TrafficSnapshot, TrafficSource};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const KEEPALIVE_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_KEEPALIVE_REQUESTS: usize = 1000;
const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MAX_CHUNK_LINE_BYTES: usize = 8 * 1024;
const SYSTEM_PROXY_CACHE_TTL: Duration = Duration::from_secs(5);
const DNS_CACHE_TTL: Duration = Duration::from_secs(30);
const DNS_CACHE_MAX_ENTRIES: usize = 512;
const HAPPY_EYEBALLS_DELAY: Duration = Duration::from_millis(250);
const MAX_HAPPY_EYEBALLS_ADDRS: usize = 6;

/// Upstream proxy protocol supported when chaining outbound traffic from the desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpstreamProxy {
    Http {
        host: String,
        port: u16,
        auth: Option<(String, String)>,
    },
    Socks5 {
        host: String,
        port: u16,
        auth: Option<(String, String)>,
        remote_dns: bool,
    },
    Socks4 {
        host: String,
        port: u16,
        remote_dns: bool,
    },
}

impl UpstreamProxy {
    /// Parses a proxy URL (`http://`, `https://`, `socks5h://`, `socks5://`, `socks://`,
    /// `socks4a://`, `socks4://`, or bare `host:port` treated as `http://`).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (scheme, rest) = match trimmed.split_once("://") {
            Some((s, r)) => (s.to_ascii_lowercase(), r),
            None => ("http".to_owned(), trimmed),
        };
        // Strip any trailing path/query (`http://127.0.0.1:7890/`).
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
        if authority.is_empty() {
            return None;
        }
        let (auth, hostport) = match authority.rsplit_once('@') {
            Some((creds, hp)) => {
                let (user, pass) = match creds.split_once(':') {
                    Some((u, p)) => (percent_decode(u), percent_decode(p)),
                    None => (percent_decode(creds), String::new()),
                };
                (Some((user, pass)), hp)
            }
            None => (None, authority),
        };
        let default_port = match scheme.as_str() {
            "http" => 8080,
            "socks5" | "socks5h" | "socks" | "socks4" | "socks4a" => 1080,
            _ => return None,
        };
        let (host, port) = parse_host_port(hostport, Some(default_port))?;
        match scheme.as_str() {
            "http" => Some(Self::Http { host, port, auth }),
            "socks5h" | "socks" => Some(Self::Socks5 {
                host,
                port,
                auth,
                remote_dns: true,
            }),
            "socks5" => Some(Self::Socks5 {
                host,
                port,
                auth,
                remote_dns: false,
            }),
            "socks4a" => Some(Self::Socks4 {
                host,
                port,
                remote_dns: true,
            }),
            "socks4" => Some(Self::Socks4 {
                host,
                port,
                remote_dns: false,
            }),
            _ => None,
        }
    }

    fn host_port(&self) -> (&str, u16) {
        match self {
            Self::Http { host, port, .. }
            | Self::Socks5 { host, port, .. }
            | Self::Socks4 { host, port, .. } => (host, *port),
        }
    }
}

/// Outbound routing policy for [`MixedProxy`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpstreamConfig {
    /// Upstream proxy for plain HTTP requests (falls back to `tunnel` if `None`).
    pub http: Option<UpstreamProxy>,
    /// Upstream proxy for `CONNECT` / HTTPS / SOCKS TCP tunnels.
    pub tunnel: Option<UpstreamProxy>,
    /// Host/suffix/CIDR patterns that bypass upstream proxies and dial directly.
    pub no_proxy: Vec<String>,
}

impl UpstreamConfig {
    /// Direct connection mode (no upstream proxy chaining).
    pub fn direct() -> Self {
        Self::default()
    }

    /// Reads upstream proxies from environment variables and (on macOS) `scutil --proxy`.
    pub fn from_system() -> Self {
        let env_get = |k: &str| {
            std::env::var(k)
                .ok()
                .or_else(|| std::env::var(k.to_ascii_lowercase()).ok())
                .filter(|v| !v.trim().is_empty())
        };
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut cfg = Self::from_env_values(
            env_get("HTTP_PROXY").as_deref(),
            env_get("HTTPS_PROXY").as_deref(),
            env_get("ALL_PROXY").as_deref(),
            env_get("NO_PROXY").as_deref(),
        );
        #[cfg(target_os = "macos")]
        if cfg.http.is_none()
            && cfg.tunnel.is_none()
            && let Ok(output) = std::process::Command::new("scutil")
                .arg("--proxy")
                .stdin(std::process::Stdio::null())
                .output()
            && output.status.success()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            cfg = parse_macos_scutil_proxy(&text);
        }
        cfg
    }

    fn from_env_values(
        http_proxy: Option<&str>,
        https_proxy: Option<&str>,
        all_proxy: Option<&str>,
        no_proxy: Option<&str>,
    ) -> Self {
        let http = http_proxy
            .and_then(UpstreamProxy::parse)
            .or_else(|| all_proxy.and_then(UpstreamProxy::parse));
        let tunnel = https_proxy
            .and_then(UpstreamProxy::parse)
            .or_else(|| all_proxy.and_then(UpstreamProxy::parse))
            .or_else(|| http.clone());
        let no_proxy = no_proxy
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            http,
            tunnel,
            no_proxy,
        }
    }

    fn select_for_tunnel(&self, host: &str, self_addr: SocketAddr) -> Option<&UpstreamProxy> {
        let proxy = self.tunnel.as_ref().or(self.http.as_ref())?;
        if self.should_bypass(host, proxy, self_addr) {
            return None;
        }
        Some(proxy)
    }

    fn select_for_http(&self, host: &str, self_addr: SocketAddr) -> Option<&UpstreamProxy> {
        let proxy = self.http.as_ref().or(self.tunnel.as_ref())?;
        if self.should_bypass(host, proxy, self_addr) {
            return None;
        }
        Some(proxy)
    }

    fn should_bypass(&self, host: &str, proxy: &UpstreamProxy, self_addr: SocketAddr) -> bool {
        // Never recurse back into our own loopback listener.
        let (phost, pport) = proxy.host_port();
        if pport == self_addr.port() && is_loopback_host(phost) {
            return true;
        }
        if is_loopback_host(host) {
            return true;
        }
        matches_no_proxy(host, &self.no_proxy)
    }
}

struct SystemProxyState {
    updated_at: Instant,
    refreshing: bool,
    config: Arc<UpstreamConfig>,
}

struct SystemProxyCache {
    state: Arc<Mutex<SystemProxyState>>,
    ttl: Duration,
    fetcher: Arc<dyn Fn() -> UpstreamConfig + Send + Sync>,
}

impl SystemProxyCache {
    fn new(
        initial: UpstreamConfig,
        ttl: Duration,
        fetcher: Arc<dyn Fn() -> UpstreamConfig + Send + Sync>,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(SystemProxyState {
                updated_at: Instant::now(),
                refreshing: false,
                config: Arc::new(initial),
            })),
            ttl,
            fetcher,
        }
    }

    fn current(&self) -> Arc<UpstreamConfig> {
        let (cached, should_refresh) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let cfg = Arc::clone(&guard.config);
            let trigger = guard.updated_at.elapsed() >= self.ttl && !guard.refreshing;
            if trigger {
                guard.refreshing = true;
            }
            (cfg, trigger)
        };
        if should_refresh {
            let state = Arc::clone(&self.state);
            let fetcher = Arc::clone(&self.fetcher);
            let spawned = thread::Builder::new()
                .name("retty-proxy-sysrefresh".into())
                .spawn(move || Self::run_refresh(&state, &*fetcher));
            if spawned.is_err() {
                Self::run_refresh(&self.state, &*self.fetcher);
            }
        }
        cached
    }

    fn run_refresh(
        state: &Mutex<SystemProxyState>,
        fetcher: &(dyn Fn() -> UpstreamConfig + Send + Sync),
    ) {
        struct ClearRefreshing<'a>(&'a Mutex<SystemProxyState>);
        impl Drop for ClearRefreshing<'_> {
            fn drop(&mut self) {
                let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
                guard.refreshing = false;
            }
        }
        let _clear = ClearRefreshing(state);
        let fresh = fetcher();
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.config = Arc::new(fresh);
        guard.updated_at = Instant::now();
    }
}

enum UpstreamSource {
    Fixed(Arc<UpstreamConfig>),
    System(SystemProxyCache),
}

impl UpstreamSource {
    fn current(&self) -> Arc<UpstreamConfig> {
        match self {
            Self::Fixed(cfg) => Arc::clone(cfg),
            Self::System(cache) => cache.current(),
        }
    }
}

/// Running local multi-protocol proxy server. Dropping or calling [`MixedProxy::stop`]
/// closes the listening socket cleanly.
pub struct MixedProxy {
    addr: SocketAddr,
    counters: Arc<TrafficCounters>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MixedProxy {
    /// Starts a mixed proxy on `127.0.0.1:0` that automatically chains through
    /// desktop environment / system proxies (when enabled) or connects directly.
    pub fn start_system() -> io::Result<Self> {
        let initial = UpstreamConfig::from_system();
        Self::start_with_source(
            "127.0.0.1:0",
            Arc::new(UpstreamSource::System(SystemProxyCache::new(
                initial,
                SYSTEM_PROXY_CACHE_TTL,
                Arc::new(UpstreamConfig::from_system),
            ))),
        )
    }

    /// Starts a mixed proxy on `listen` with a fixed [`UpstreamConfig`] (useful in tests
    /// or explicit upstream chaining).
    pub fn start_with_upstream(listen: &str, upstream: UpstreamConfig) -> io::Result<Self> {
        Self::start_with_source(listen, Arc::new(UpstreamSource::Fixed(Arc::new(upstream))))
    }

    /// Starts a mixed proxy on `127.0.0.1:0` with direct outbound connections only.
    pub fn start_direct() -> io::Result<Self> {
        Self::start_with_upstream("127.0.0.1:0", UpstreamConfig::direct())
    }

    fn start_with_source(listen: &str, upstream: Arc<UpstreamSource>) -> io::Result<Self> {
        let listener = TcpListener::bind(listen)?;
        let addr = listener.local_addr()?;
        crate::diag::info("net.proxy", format!("mixed proxy listening on {addr}"));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let counters = TrafficCounters::new(TrafficSource::ReverseShare);
        let accept_counters = Arc::clone(&counters);

        let handle = thread::Builder::new()
            .name("retty-mixed-proxy".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    match incoming {
                        Ok(stream) => {
                            crate::configure_tcp(&stream);
                            let upstream = Arc::clone(&upstream);
                            let stats = Arc::clone(&accept_counters);
                            let _ = thread::Builder::new()
                                .name("retty-proxy-conn".into())
                                .spawn(move || handle_client(stream, addr, &upstream, stats));
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            })?;

        Ok(Self {
            addr,
            counters,
            stop,
            handle: Some(handle),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn traffic(&self) -> TrafficSnapshot {
        self.counters.snapshot()
    }

    pub fn counters(&self) -> Arc<TrafficCounters> {
        Arc::clone(&self.counters)
    }

    pub fn stop(&mut self) {
        if !self.stop.swap(true, Ordering::AcqRel) {
            crate::wake_tcp_listener(self.addr);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MixedProxy {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---- Buffered Handshake & Stream Framing ---------------------------------------------------

struct BufferedConn {
    stream: TcpStream,
    buf: Vec<u8>,
    pos: usize,
}

impl BufferedConn {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            buf: Vec::with_capacity(4096),
            pos: 0,
        }
    }

    fn buffered(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    fn compact_if_needed(&mut self) {
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        } else if self.pos >= 4096 && self.pos * 2 >= self.buf.len() {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
    }

    fn fill_buf(&mut self) -> io::Result<usize> {
        self.compact_if_needed();
        let mut chunk = [0u8; 4096];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    return Ok(n);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
    }

    fn peek_byte(&mut self) -> io::Result<u8> {
        if self.buffered().is_empty() && self.fill_buf()? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "EOF before protocol byte",
            ));
        }
        Ok(self.buf[self.pos])
    }

    fn consume(&mut self, n: usize) {
        self.pos = (self.pos + n).min(self.buf.len());
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
    }

    fn read_exact_buf(&mut self, mut dst: &mut [u8]) -> io::Result<()> {
        while !dst.is_empty() {
            if !self.buffered().is_empty() {
                let avail = self.buffered().len().min(dst.len());
                dst[..avail].copy_from_slice(&self.buf[self.pos..self.pos + avail]);
                self.consume(avail);
                dst = &mut dst[avail..];
                continue;
            }
            if dst.len() <= 512 {
                if self.fill_buf()? == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "unexpected EOF",
                    ));
                }
            } else {
                self.stream.read_exact(dst)?;
                return Ok(());
            }
        }
        Ok(())
    }

    fn read_nul_string(&mut self, limit: usize) -> io::Result<String> {
        let mut scanned = 0usize;
        loop {
            let avail = self.buffered();
            if let Some(rel) = avail[scanned..].iter().position(|&b| b == 0) {
                let nul_idx = scanned + rel;
                if nul_idx > limit {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "SOCKS4 field too long",
                    ));
                }
                let raw = avail[..nul_idx].to_vec();
                self.consume(nul_idx + 1);
                return String::from_utf8(raw)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8"));
            }
            if avail.len() > limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "SOCKS4 field too long",
                ));
            }
            scanned = avail.len();
            if self.fill_buf()? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF while reading SOCKS4 field",
                ));
            }
        }
    }

    fn read_http_head(&mut self, max_bytes: usize) -> io::Result<Vec<u8>> {
        let mut scanned_rel = 0usize;
        loop {
            let avail = self.buffered();
            if let Some(end_rel) = find_header_end(avail, scanned_rel) {
                if end_rel > max_bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "HTTP header exceeds limit",
                    ));
                }
                let head = avail[..end_rel].to_vec();
                self.consume(end_rel);
                return Ok(head);
            }
            if avail.len() >= max_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "HTTP header exceeds limit",
                ));
            }
            scanned_rel = avail.len().saturating_sub(3);
            if self.fill_buf()? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF while reading HTTP header",
                ));
            }
        }
    }

    fn read_line_crlf(&mut self, max_len: usize) -> io::Result<Vec<u8>> {
        let mut scanned_rel = 0usize;
        loop {
            let avail = self.buffered();
            if let Some(pos) = avail[scanned_rel..].windows(2).position(|w| w == b"\r\n") {
                let end_rel = scanned_rel + pos + 2;
                if end_rel > max_len {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "HTTP line exceeds limit",
                    ));
                }
                let line = avail[..end_rel].to_vec();
                self.consume(end_rel);
                return Ok(line);
            }
            if avail.len() >= max_len {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "HTTP line exceeds limit",
                ));
            }
            scanned_rel = avail.len().saturating_sub(1);
            if self.fill_buf()? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF while reading HTTP line",
                ));
            }
        }
    }

    fn copy_exact_to(
        &mut self,
        dst: &mut TcpStream,
        mut remaining: u64,
        counters: &TrafficCounters,
        is_tx: bool,
    ) -> io::Result<()> {
        if remaining == 0 {
            return Ok(());
        }
        if !self.buffered().is_empty() {
            let take = (self.buffered().len() as u64).min(remaining) as usize;
            dst.write_all(&self.buf[self.pos..self.pos + take])?;
            self.consume(take);
            record_dir_bytes(counters, take as u64, is_tx);
            remaining -= take as u64;
        }
        if remaining == 0 {
            return Ok(());
        }
        if remaining <= 16 * 1024 {
            let mut small = [0u8; 16 * 1024];
            while remaining > 0 {
                let want = (remaining as usize).min(small.len());
                let n = match self.stream.read(&mut small[..want]) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "EOF during HTTP body",
                        ));
                    }
                    Ok(n) => n,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(err),
                };
                dst.write_all(&small[..n])?;
                record_dir_bytes(counters, n as u64, is_tx);
                remaining -= n as u64;
            }
        } else {
            let mut buf = crate::CopyBuf::acquire();
            while remaining > 0 {
                let want = (remaining as usize).min(buf.len());
                let n = match self.stream.read(&mut buf[..want]) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "EOF during HTTP body",
                        ));
                    }
                    Ok(n) => n,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(err),
                };
                dst.write_all(&buf[..n])?;
                record_dir_bytes(counters, n as u64, is_tx);
                remaining -= n as u64;
            }
        }
        Ok(())
    }

    fn into_parts(mut self) -> (TcpStream, Vec<u8>) {
        let tail = if self.pos == 0 {
            self.buf
        } else {
            self.buf.split_off(self.pos)
        };
        (self.stream, tail)
    }
}

fn record_dir_bytes(counters: &TrafficCounters, bytes: u64, is_tx: bool) {
    if is_tx {
        counters.record_tx(bytes);
    } else {
        counters.record_rx(bytes);
    }
}

// ---- Connection Dispatch -------------------------------------------------------------------

fn handle_client(
    client: TcpStream,
    self_addr: SocketAddr,
    upstream: &UpstreamSource,
    counters: Arc<TrafficCounters>,
) {
    let _active = counters.enter_conn();
    let _ = client.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let _ = client.set_write_timeout(Some(HANDSHAKE_TIMEOUT));

    let mut client = BufferedConn::new(client);
    let first = match client.peek_byte() {
        Ok(b) => b,
        Err(err) => {
            counters.record_io_failure(&err);
            return;
        }
    };
    match first {
        0x05 => {
            client.consume(1);
            let cfg = upstream.current();
            handle_socks5(client, self_addr, &cfg, &counters);
        }
        0x04 => {
            client.consume(1);
            let cfg = upstream.current();
            handle_socks4(client, self_addr, &cfg, &counters);
        }
        b if b.is_ascii_alphabetic() => handle_http(client, self_addr, upstream, &counters),
        _ => counters.record_failure(TrafficErrorKind::ProtocolError),
    }
}

// ---- SOCKS5 (RFC 1928) ---------------------------------------------------------------------

fn handle_socks5(
    mut client: BufferedConn,
    self_addr: SocketAddr,
    cfg: &UpstreamConfig,
    counters: &Arc<TrafficCounters>,
) {
    let mut nmethods = [0u8; 1];
    if client.read_exact_buf(&mut nmethods).is_err() {
        return;
    }
    let mut methods = vec![0u8; usize::from(nmethods[0])];
    if !methods.is_empty() && client.read_exact_buf(&mut methods).is_err() {
        return;
    }
    if !methods.contains(&0x00) {
        let _ = client.stream.write_all(&[0x05, 0xFF]);
        return;
    }
    if client.stream.write_all(&[0x05, 0x00]).is_err() {
        return;
    }

    let mut hdr = [0u8; 4];
    if client.read_exact_buf(&mut hdr).is_err() {
        return;
    }
    if hdr[0] != 0x05 {
        return;
    }
    if hdr[1] != 0x01 {
        // Only TCP CONNECT is supported over reverse TCP forwarding.
        let _ = send_socks5_reply(&mut client.stream, 0x07);
        return;
    }
    let host = match hdr[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            if client.read_exact_buf(&mut ip).is_err() {
                return;
            }
            Ipv4Addr::from(ip).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            if client.read_exact_buf(&mut len).is_err() {
                return;
            }
            let mut domain = vec![0u8; usize::from(len[0])];
            if client.read_exact_buf(&mut domain).is_err() {
                return;
            }
            let Ok(text) = String::from_utf8(domain) else {
                let _ = send_socks5_reply(&mut client.stream, 0x04);
                return;
            };
            text
        }
        0x04 => {
            let mut ip = [0u8; 16];
            if client.read_exact_buf(&mut ip).is_err() {
                return;
            }
            let v6 = Ipv6Addr::from(ip);
            match v6.to_ipv4_mapped() {
                Some(v4) => v4.to_string(),
                None => v6.to_string(),
            }
        }
        _ => {
            counters.record_failure(TrafficErrorKind::ProtocolError);
            let _ = send_socks5_reply(&mut client.stream, 0x08);
            return;
        }
    };
    let mut port_buf = [0u8; 2];
    if client.read_exact_buf(&mut port_buf).is_err() {
        return;
    }
    let port = u16::from_be_bytes(port_buf);
    if port == 0 || host.is_empty() {
        counters.record_failure(TrafficErrorKind::ProtocolError);
        let _ = send_socks5_reply(&mut client.stream, 0x04);
        return;
    }

    match dial_target(&host, port, cfg.select_for_tunnel(&host, self_addr)) {
        Ok(mut remote) => {
            let (mut client_stream, tail) = client.into_parts();
            if send_socks5_reply(&mut client_stream, 0x00).is_ok() {
                if !tail.is_empty() {
                    if remote.write_all(&tail).is_err() {
                        return;
                    }
                    counters.record_tx(tail.len() as u64);
                }
                splice_tcp(client_stream, remote, counters);
            }
        }
        Err(err) => {
            counters.record_io_failure(&err);
            crate::diag::warn(
                "net.proxy",
                format!("socks5 dial {host}:{port} failed: {err}"),
            );
            let _ = send_socks5_reply(&mut client.stream, socks5_error_code(&err));
        }
    }
}

fn send_socks5_reply(stream: &mut TcpStream, rep: u8) -> io::Result<()> {
    stream.write_all(&[0x05, rep, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
}

fn socks5_error_code(err: &io::Error) -> u8 {
    match err.kind() {
        io::ErrorKind::ConnectionRefused => 0x05,
        io::ErrorKind::HostUnreachable | io::ErrorKind::AddrNotAvailable => 0x04,
        io::ErrorKind::NetworkUnreachable => 0x03,
        io::ErrorKind::TimedOut => 0x06,
        _ => 0x01,
    }
}

// ---- SOCKS4 / SOCKS4a ----------------------------------------------------------------------

fn handle_socks4(
    mut client: BufferedConn,
    self_addr: SocketAddr,
    cfg: &UpstreamConfig,
    counters: &Arc<TrafficCounters>,
) {
    let mut hdr = [0u8; 7];
    if client.read_exact_buf(&mut hdr).is_err() {
        return;
    }
    if hdr[0] != 0x01 {
        counters.record_failure(TrafficErrorKind::ProtocolError);
        let _ = client.stream.write_all(&[0x00, 0x5B, 0, 0, 0, 0, 0, 0]);
        return;
    }
    let port = u16::from_be_bytes([hdr[1], hdr[2]]);
    let ip = [hdr[3], hdr[4], hdr[5], hdr[6]];
    if client.read_nul_string(512).is_err() {
        return;
    }
    // SOCKS4a: IP 0.0.0.x (x != 0) indicates a NUL-terminated domain follows USERID.
    let host = if ip[0] == 0 && ip[1] == 0 && ip[2] == 0 && ip[3] != 0 {
        let Ok(domain) = client.read_nul_string(512) else {
            return;
        };
        domain
    } else {
        Ipv4Addr::from(ip).to_string()
    };
    if port == 0 || host.is_empty() {
        counters.record_failure(TrafficErrorKind::ProtocolError);
        let _ = client.stream.write_all(&[0x00, 0x5B, 0, 0, 0, 0, 0, 0]);
        return;
    }

    match dial_target(&host, port, cfg.select_for_tunnel(&host, self_addr)) {
        Ok(mut remote) => {
            let (mut client_stream, tail) = client.into_parts();
            if client_stream
                .write_all(&[0x00, 0x5A, 0, 0, 0, 0, 0, 0])
                .is_ok()
            {
                if !tail.is_empty() {
                    if remote.write_all(&tail).is_err() {
                        return;
                    }
                    counters.record_tx(tail.len() as u64);
                }
                splice_tcp(client_stream, remote, counters);
            }
        }
        Err(err) => {
            counters.record_io_failure(&err);
            crate::diag::warn(
                "net.proxy",
                format!("socks4 dial {host}:{port} failed: {err}"),
            );
            let _ = client.stream.write_all(&[0x00, 0x5B, 0, 0, 0, 0, 0, 0]);
        }
    }
}

// ---- HTTP CONNECT & Plain HTTP/1.1 Forward Proxy -------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum BodyFraming {
    None,
    ContentLength(u64),
    Chunked,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ResponseFraming {
    None,
    ContentLength(u64),
    Chunked,
    UntilEof,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UpstreamKey {
    HttpProxy(String, u16),
    Target(String, u16, Option<UpstreamProxy>),
}

fn handle_http(
    mut client: BufferedConn,
    self_addr: SocketAddr,
    upstream: &UpstreamSource,
    counters: &Arc<TrafficCounters>,
) {
    let mut cached_upstream: Option<(UpstreamKey, BufferedConn)> = None;
    let mut req_count = 0usize;

    loop {
        let head_bytes = match client.read_http_head(MAX_HTTP_HEADER_BYTES) {
            Ok(h) => h,
            Err(err) => {
                // Clean client close or idle timeout between keep-alive requests is normal.
                if req_count == 0
                    || !matches!(
                        err.kind(),
                        io::ErrorKind::UnexpectedEof
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::ConnectionReset
                    )
                {
                    counters.record_failure(TrafficErrorKind::ProtocolError);
                }
                return;
            }
        };
        let Ok(head) = std::str::from_utf8(&head_bytes) else {
            counters.record_failure(TrafficErrorKind::ProtocolError);
            let _ = write_http_error(&mut client.stream, 400, "Bad Request");
            return;
        };
        let mut lines = head.split("\r\n");
        let Some(request_line) = lines.next() else {
            counters.record_failure(TrafficErrorKind::ProtocolError);
            let _ = write_http_error(&mut client.stream, 400, "Bad Request");
            return;
        };
        if request_line.contains(['\r', '\n']) {
            counters.record_failure(TrafficErrorKind::ProtocolError);
            let _ = write_http_error(&mut client.stream, 400, "Bad Request");
            return;
        }
        let mut parts = request_line.split_whitespace();
        let (Some(method), Some(target), Some(version)) =
            (parts.next(), parts.next(), parts.next())
        else {
            counters.record_failure(TrafficErrorKind::ProtocolError);
            let _ = write_http_error(&mut client.stream, 400, "Bad Request");
            return;
        };
        if parts.next().is_some() {
            counters.record_failure(TrafficErrorKind::ProtocolError);
            let _ = write_http_error(&mut client.stream, 400, "Bad Request");
            return;
        }
        if !version.starts_with("HTTP/1.") {
            counters.record_failure(TrafficErrorKind::ProtocolError);
            let _ = write_http_error(&mut client.stream, 505, "HTTP Version Not Supported");
            return;
        }

        let cfg = upstream.current();

        // HTTP CONNECT always establishes an opaque bidirectional TCP tunnel.
        if method.eq_ignore_ascii_case("CONNECT") {
            drop(cached_upstream);
            let Some((host, port)) = parse_host_port(target, None) else {
                counters.record_failure(TrafficErrorKind::ProtocolError);
                let _ = write_http_error(&mut client.stream, 400, "Bad Request");
                return;
            };
            match dial_target(&host, port, cfg.select_for_tunnel(&host, self_addr)) {
                Ok(mut remote) => {
                    let (mut client_stream, tail) = client.into_parts();
                    if client_stream
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .is_err()
                    {
                        return;
                    }
                    if !tail.is_empty() {
                        if remote.write_all(&tail).is_err() {
                            return;
                        }
                        counters.record_tx(tail.len() as u64);
                    }
                    splice_tcp(client_stream, remote, counters);
                }
                Err(err) => {
                    counters.record_io_failure(&err);
                    crate::diag::warn(
                        "net.proxy",
                        format!("connect dial {host}:{port} failed: {err}"),
                    );
                    let _ = write_http_error(&mut client.stream, 502, "Bad Gateway");
                }
            }
            return;
        }

        // Plain HTTP forward proxy (`GET http://host[:port]/path HTTP/1.1`, POST, HEAD, etc.).
        let headers: Vec<&str> = lines.filter(|l| !l.is_empty()).collect();
        if !validate_http_headers(&headers) {
            counters.record_failure(TrafficErrorKind::ProtocolError);
            let _ = write_http_error(&mut client.stream, 400, "Bad Request");
            return;
        }
        let Some((host, port, origin_path, absolute_uri)) = parse_http_target(target, &headers)
        else {
            counters.record_failure(TrafficErrorKind::ProtocolError);
            let _ = write_http_error(&mut client.stream, 400, "Bad Request");
            return;
        };

        let Ok(req_framing) = parse_request_framing(&headers) else {
            counters.record_failure(TrafficErrorKind::ProtocolError);
            let _ = write_http_error(&mut client.stream, 400, "Bad Request");
            return;
        };
        let (has_close, _has_keep_alive, hop_by_hop) = parse_connection_tokens(&headers);
        let has_upgrade_or_expect = headers.iter().any(|line| {
            let Some((k, v)) = line.split_once(':') else {
                return false;
            };
            k.eq_ignore_ascii_case("upgrade")
                || (k.eq_ignore_ascii_case("expect") && !v.trim().is_empty())
        });
        let client_wants_close = version == "HTTP/1.0"
            || has_close
            || has_upgrade_or_expect
            || req_framing == BodyFraming::Unknown;

        let upstream_choice = cfg.select_for_http(&host, self_addr);
        let (key, request_target, proxy_auth) = match upstream_choice {
            Some(UpstreamProxy::Http {
                host: phost,
                port: pport,
                auth,
            }) => (
                UpstreamKey::HttpProxy(phost.clone(), *pport),
                absolute_uri.as_str(),
                auth.as_ref(),
            ),
            other => (
                UpstreamKey::Target(host.clone(), port, other.cloned()),
                origin_path.as_str(),
                None,
            ),
        };

        // Non-keep-alive requests (HTTP/1.0, explicit `Connection: close`, Upgrade/Expect, or
        // unknown Transfer-Encoding) use `Connection: close` and hand off to raw `splice_tcp`.
        if client_wants_close {
            drop(cached_upstream);
            let remote = match dial_upstream_key(&key) {
                Ok(r) => r,
                Err(err) => {
                    counters.record_io_failure(&err);
                    crate::diag::warn(
                        "net.proxy",
                        format!("http dial {host}:{port} failed: {err}"),
                    );
                    let _ = write_http_error(&mut client.stream, 502, "Bad Gateway");
                    return;
                }
            };
            let mut remote = remote;
            let (mut client_stream, tail) = client.into_parts();
            let mut wire = build_forwarded_http_request(
                method,
                request_target,
                version,
                &headers,
                &host,
                port,
                proxy_auth,
                &hop_by_hop,
                false,
            )
            .into_bytes();
            wire.extend_from_slice(&tail);
            if let Err(err) = remote.write_all(&wire) {
                counters.record_io_failure(&err);
                let _ = write_http_error(&mut client_stream, 502, "Bad Gateway");
                return;
            }
            counters.record_tx(wire.len() as u64);
            splice_tcp(client_stream, remote, counters);
            return;
        }

        // Persistent HTTP/1.1 keep-alive path with strict request & response framing.
        req_count += 1;
        let allow_keep_alive = req_count < MAX_KEEPALIVE_REQUESTS;
        let wire = build_forwarded_http_request(
            method,
            request_target,
            version,
            &headers,
            &host,
            port,
            proxy_auth,
            &hop_by_hop,
            allow_keep_alive,
        )
        .into_bytes();

        let (mut remote, reused_upstream) = match cached_upstream.take() {
            Some((cached_key, conn)) if cached_key == key => (conn, true),
            _ => match dial_upstream_key(&key) {
                Ok(s) => (BufferedConn::new(s), false),
                Err(err) => {
                    counters.record_io_failure(&err);
                    crate::diag::warn(
                        "net.proxy",
                        format!("http dial {host}:{port} failed: {err}"),
                    );
                    let _ = write_http_error(&mut client.stream, 502, "Bad Gateway");
                    return;
                }
            },
        };

        let _ = remote.stream.set_read_timeout(Some(KEEPALIVE_IDLE_TIMEOUT));
        let _ = remote.stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));

        // Send request head + body, retrying once on a fresh upstream socket only for
        // idempotent bodyless requests when a reused idle connection was dropped by the peer.
        let resp_head = match send_and_read_response_head(
            &mut client,
            &mut remote,
            &wire,
            &req_framing,
            counters,
        ) {
            Ok(h) => h,
            Err(err)
                if reused_upstream
                    && req_framing == BodyFraming::None
                    && is_idempotent_method(method)
                    && is_reusable_conn_drop(&err) =>
            {
                let Ok(fresh) = dial_upstream_key(&key) else {
                    counters.record_io_failure(&err);
                    let _ = write_http_error(&mut client.stream, 502, "Bad Gateway");
                    return;
                };
                remote = BufferedConn::new(fresh);
                let _ = remote.stream.set_read_timeout(Some(KEEPALIVE_IDLE_TIMEOUT));
                let _ = remote.stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
                match send_and_read_response_head(
                    &mut client,
                    &mut remote,
                    &wire,
                    &req_framing,
                    counters,
                ) {
                    Ok(h) => h,
                    Err(retry_err) => {
                        counters.record_io_failure(&retry_err);
                        let _ = write_http_error(&mut client.stream, 502, "Bad Gateway");
                        return;
                    }
                }
            }
            Err(err) => {
                counters.record_io_failure(&err);
                let _ = write_http_error(&mut client.stream, 502, "Bad Gateway");
                return;
            }
        };

        let (resp_framing, server_wants_close, status_code) =
            parse_response_head(method, &resp_head);

        // Forward final response headers to client.
        if let Err(err) = client.stream.write_all(&resp_head) {
            counters.record_io_failure(&err);
            return;
        }
        counters.record_rx(resp_head.len() as u64);

        // `101 Switching Protocols` transitions to an opaque bidirectional tunnel.
        if status_code == 101 {
            let (mut client_stream, client_tail) = client.into_parts();
            let (mut remote_stream, remote_tail) = remote.into_parts();
            if !remote_tail.is_empty() {
                if client_stream.write_all(&remote_tail).is_err() {
                    return;
                }
                counters.record_rx(remote_tail.len() as u64);
            }
            if !client_tail.is_empty() {
                if remote_stream.write_all(&client_tail).is_err() {
                    return;
                }
                counters.record_tx(client_tail.len() as u64);
            }
            splice_tcp(client_stream, remote_stream, counters);
            return;
        }

        // Forward response body according to strict HTTP/1.1 framing.
        let body_res = match resp_framing {
            ResponseFraming::None => Ok(()),
            ResponseFraming::ContentLength(len) => {
                remote.copy_exact_to(&mut client.stream, len, counters, false)
            }
            ResponseFraming::Chunked => {
                forward_chunked_body(&mut remote, &mut client.stream, counters, false)
            }
            ResponseFraming::UntilEof => {
                let (mut remote_stream, remote_tail) = remote.into_parts();
                let res = (|| -> io::Result<()> {
                    if !remote_tail.is_empty() {
                        client.stream.write_all(&remote_tail)?;
                        counters.record_rx(remote_tail.len() as u64);
                    }
                    let _ = remote_stream.set_read_timeout(None);
                    let _ = client.stream.set_write_timeout(None);
                    crate::traffic::copy_counted(
                        &mut remote_stream,
                        &mut client.stream,
                        Some(counters.as_ref()),
                        false,
                    )?;
                    Ok(())
                })();
                if let Err(err) = res {
                    counters.record_io_failure(&err);
                }
                let _ = client.stream.shutdown(Shutdown::Write);
                return;
            }
        };

        if let Err(err) = body_res {
            counters.record_io_failure(&err);
            return;
        }

        if server_wants_close || !allow_keep_alive {
            let _ = client.stream.shutdown(Shutdown::Write);
            return;
        }

        // Keep both connections alive for the next HTTP/1.1 request.
        cached_upstream = Some((key, remote));
        let _ = client.stream.set_read_timeout(Some(KEEPALIVE_IDLE_TIMEOUT));
    }
}

fn dial_upstream_key(key: &UpstreamKey) -> io::Result<TcpStream> {
    match key {
        UpstreamKey::HttpProxy(phost, pport) => connect_tcp_direct(phost, *pport),
        UpstreamKey::Target(host, port, proxy) => dial_target(host, *port, proxy.as_ref()),
    }
}

fn send_and_read_response_head(
    client: &mut BufferedConn,
    remote: &mut BufferedConn,
    wire: &[u8],
    req_framing: &BodyFraming,
    counters: &TrafficCounters,
) -> io::Result<Vec<u8>> {
    remote.stream.write_all(wire)?;
    counters.record_tx(wire.len() as u64);
    match req_framing {
        BodyFraming::None => {}
        BodyFraming::ContentLength(len) => {
            client.copy_exact_to(&mut remote.stream, *len, counters, true)?;
        }
        BodyFraming::Chunked => {
            forward_chunked_body(client, &mut remote.stream, counters, true)?;
        }
        BodyFraming::Unknown => {}
    }

    // Forward any 1xx interim responses (except 101 Switching Protocols) before final response.
    loop {
        let head = remote.read_http_head(MAX_HTTP_HEADER_BYTES)?;
        let status = parse_status_code(&head);
        if (100..200).contains(&status) && status != 101 {
            client.stream.write_all(&head)?;
            counters.record_rx(head.len() as u64);
            continue;
        }
        return Ok(head);
    }
}

fn is_idempotent_method(method: &str) -> bool {
    method.eq_ignore_ascii_case("GET")
        || method.eq_ignore_ascii_case("HEAD")
        || method.eq_ignore_ascii_case("OPTIONS")
        || method.eq_ignore_ascii_case("TRACE")
        || method.eq_ignore_ascii_case("PUT")
        || method.eq_ignore_ascii_case("DELETE")
}

fn is_reusable_conn_drop(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionAborted
    )
}

fn is_http_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Validates RFC 9112 §5.1 field lines: rejects missing `:`, empty field names,
/// obs-fold leading whitespace, whitespace before `:`, and non-token field characters.
fn validate_http_headers(headers: &[&str]) -> bool {
    headers.iter().all(|line| {
        if line.contains(['\r', '\n']) {
            return false;
        }
        let Some((name, _)) = line.split_once(':') else {
            return false;
        };
        !name.is_empty() && name.bytes().all(is_http_tchar)
    })
}

fn forward_chunked_body(
    src: &mut BufferedConn,
    dst: &mut TcpStream,
    counters: &TrafficCounters,
    is_tx: bool,
) -> io::Result<()> {
    loop {
        let size_line = src.read_line_crlf(MAX_CHUNK_LINE_BYTES)?;
        let size_str = std::str::from_utf8(&size_line[..size_line.len().saturating_sub(2)])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 chunk size"))?;
        let hex_part = size_str.split_once(';').map_or(size_str, |(h, _)| h).trim();
        if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid chunk size",
            ));
        }
        let chunk_size = u64::from_str_radix(hex_part, 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid chunk size"))?;
        dst.write_all(&size_line)?;
        record_dir_bytes(counters, size_line.len() as u64, is_tx);
        if chunk_size == 0 {
            let mut trailer_bytes = 0usize;
            loop {
                let trailer = src.read_line_crlf(MAX_CHUNK_LINE_BYTES)?;
                trailer_bytes = trailer_bytes.saturating_add(trailer.len());
                if trailer_bytes > MAX_HTTP_HEADER_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "HTTP chunked trailers exceed limit",
                    ));
                }
                dst.write_all(&trailer)?;
                record_dir_bytes(counters, trailer.len() as u64, is_tx);
                if trailer == b"\r\n" {
                    return Ok(());
                }
            }
        }
        src.copy_exact_to(dst, chunk_size, counters, is_tx)?;
        let mut crlf = [0u8; 2];
        src.read_exact_buf(&mut crlf)?;
        if &crlf != b"\r\n" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing CRLF after chunk payload",
            ));
        }
        dst.write_all(&crlf)?;
        record_dir_bytes(counters, 2, is_tx);
    }
}

fn parse_connection_tokens(headers: &[&str]) -> (bool, bool, Vec<String>) {
    let mut has_close = false;
    let mut has_keep_alive = false;
    let mut hop_by_hop = Vec::new();
    for line in headers {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let is_conn = name.eq_ignore_ascii_case("connection");
        let is_proxy_conn = name.eq_ignore_ascii_case("proxy-connection");
        if !is_conn && !is_proxy_conn {
            continue;
        }
        for tok in val.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            let lower = tok.to_ascii_lowercase();
            if lower == "close" {
                has_close = true;
            } else if lower == "keep-alive" {
                has_keep_alive = true;
            } else if is_conn
                && !matches!(
                    lower.as_str(),
                    "host" | "content-length" | "transfer-encoding"
                )
            {
                hop_by_hop.push(lower);
            }
        }
    }
    (has_close, has_keep_alive, hop_by_hop)
}

fn parse_content_length_headers(headers: &[&str]) -> Result<Option<u64>, ()> {
    let mut parsed: Option<u64> = None;
    for line in headers {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        if !name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        for part in val.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(());
            }
            let len = trimmed.parse::<u64>().map_err(|_| ())?;
            match parsed {
                Some(prev) if prev != len => return Err(()),
                None => parsed = Some(len),
                _ => {}
            }
        }
    }
    Ok(parsed)
}

fn parse_transfer_encoding_headers(headers: &[&str]) -> Vec<String> {
    let mut codings = Vec::new();
    for line in headers {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        if !name.eq_ignore_ascii_case("transfer-encoding") {
            continue;
        }
        for part in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            codings.push(part.to_ascii_lowercase());
        }
    }
    codings
}

fn parse_request_framing(headers: &[&str]) -> Result<BodyFraming, ()> {
    let te = parse_transfer_encoding_headers(headers);
    let cl = parse_content_length_headers(headers)?;
    if !te.is_empty() {
        // RFC 9112 §6.3: reject requests containing both Transfer-Encoding and Content-Length.
        if cl.is_some() {
            return Err(());
        }
        let chunked_count = te.iter().filter(|c| c.as_str() == "chunked").count();
        if te.last().map(String::as_str) == Some("chunked") && chunked_count == 1 {
            return Ok(BodyFraming::Chunked);
        }
        return Ok(BodyFraming::Unknown);
    }
    Ok(match cl {
        Some(len) => BodyFraming::ContentLength(len),
        None => BodyFraming::None,
    })
}

fn parse_status_code(head_bytes: &[u8]) -> u16 {
    std::str::from_utf8(head_bytes)
        .ok()
        .and_then(|s| s.split("\r\n").next())
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0)
}

fn parse_response_head(method: &str, head_bytes: &[u8]) -> (ResponseFraming, bool, u16) {
    let Ok(head) = std::str::from_utf8(head_bytes) else {
        return (ResponseFraming::UntilEof, true, 0);
    };
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    let status = parts
        .next()
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    let headers: Vec<&str> = lines.filter(|l| !l.is_empty()).collect();
    let (has_close, has_keep_alive, _) = parse_connection_tokens(&headers);
    let malformed_headers = !validate_http_headers(&headers);
    let te = parse_transfer_encoding_headers(&headers);
    let cl = parse_content_length_headers(&headers);
    let has_cl_or_invalid_cl = !matches!(cl, Ok(None));
    // RFC 9112 §6.3: never reuse a keep-alive connection when the upstream response has
    // malformed headers, invalid Content-Length, or both Transfer-Encoding and Content-Length.
    let mut server_wants_close = has_close
        || (version == "HTTP/1.0" && !has_keep_alive)
        || malformed_headers
        || cl.is_err()
        || (!te.is_empty() && has_cl_or_invalid_cl);

    if method.eq_ignore_ascii_case("HEAD")
        || status == 204
        || status == 304
        || (100..200).contains(&status)
    {
        return (ResponseFraming::None, server_wants_close, status);
    }

    if !te.is_empty() {
        let chunked_count = te.iter().filter(|c| c.as_str() == "chunked").count();
        if te.last().map(String::as_str) == Some("chunked") && chunked_count == 1 {
            return (ResponseFraming::Chunked, server_wants_close, status);
        }
        return (ResponseFraming::UntilEof, true, status);
    }

    match cl {
        Ok(Some(len)) => (
            ResponseFraming::ContentLength(len),
            server_wants_close,
            status,
        ),
        Ok(None) | Err(()) => {
            server_wants_close = true;
            (ResponseFraming::UntilEof, server_wants_close, status)
        }
    }
}

fn find_header_end(buf: &[u8], start: usize) -> Option<usize> {
    buf.get(start..)?
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| start + pos + 4)
}

fn parse_http_target(target: &str, headers: &[&str]) -> Option<(String, u16, String, String)> {
    if let Some(rest) = target
        .strip_prefix("http://")
        .or_else(|| target.strip_prefix("HTTP://"))
    {
        let (authority, path) = match rest.find(['/', '?']) {
            Some(idx) => {
                let tail = &rest[idx..];
                let origin = if tail.starts_with('/') {
                    tail.to_owned()
                } else {
                    format!("/{tail}")
                };
                (&rest[..idx], origin)
            }
            None => (rest, "/".to_owned()),
        };
        let hostport = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
        let (host, port) = parse_host_port(hostport, Some(80))?;
        return Some((host, port, path, target.to_owned()));
    }
    if target.starts_with('/') {
        let host_hdr = headers.iter().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("host").then(|| v.trim())
        })?;
        let (host, port) = parse_host_port(host_hdr, Some(80))?;
        let abs = if port == 80 {
            format!("http://{}{}", format_host_for_url(&host), target)
        } else {
            format!("http://{}:{port}{}", format_host_for_url(&host), target)
        };
        return Some((host, port, target.to_owned(), abs));
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_forwarded_http_request(
    method: &str,
    request_target: &str,
    version: &str,
    headers: &[&str],
    host: &str,
    port: u16,
    proxy_auth: Option<&(String, String)>,
    extra_hop_by_hop: &[String],
    keep_alive: bool,
) -> String {
    let mut out = String::with_capacity(512);
    out.push_str(method);
    out.push(' ');
    out.push_str(request_target);
    out.push(' ');
    out.push_str(version);
    out.push_str("\r\n");

    let mut has_host = false;
    for line in headers {
        let Some((key, _)) = line.split_once(':') else {
            continue;
        };
        if key.eq_ignore_ascii_case("proxy-connection")
            || key.eq_ignore_ascii_case("proxy-authorization")
            || key.eq_ignore_ascii_case("connection")
            || key.eq_ignore_ascii_case("keep-alive")
            || extra_hop_by_hop.iter().any(|h| key.eq_ignore_ascii_case(h))
        {
            continue;
        }
        if key.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    if !has_host {
        let host_fmt = format_host_for_url(host);
        if port == 80 {
            out.push_str(&format!("Host: {host_fmt}\r\n"));
        } else {
            out.push_str(&format!("Host: {host_fmt}:{port}\r\n"));
        }
    }
    if let Some((user, pass)) = proxy_auth {
        let token = base64_encode(format!("{user}:{pass}").as_bytes());
        out.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
        if keep_alive {
            out.push_str("Proxy-Connection: keep-alive\r\n");
        } else {
            out.push_str("Proxy-Connection: close\r\n");
        }
    }
    if keep_alive {
        out.push_str("Connection: keep-alive\r\n\r\n");
    } else {
        out.push_str("Connection: close\r\n\r\n");
    }
    out
}

fn write_http_error(stream: &mut TcpStream, code: u16, reason: &str) -> io::Result<()> {
    let resp =
        format!("HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(resp.as_bytes())
}

// ---- TTL DNS Cache & Happy Eyeballs Outbound Dialing ---------------------------------------

struct DnsCacheEntry {
    addrs: Vec<IpAddr>,
    expires_at: Instant,
}

struct DnsCache {
    entries: Mutex<HashMap<String, DnsCacheEntry>>,
    ttl: Duration,
    max_entries: usize,
}

impl DnsCache {
    fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
            max_entries: max_entries.max(1),
        }
    }

    fn resolve_with<F>(&self, host: &str, port: u16, resolver: F) -> io::Result<Vec<SocketAddr>>
    where
        F: FnOnce(&str, u16) -> io::Result<Vec<IpAddr>>,
    {
        let trimmed = host.trim().trim_matches(['[', ']']);
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        let key = trimmed.to_ascii_lowercase();
        let now = Instant::now();
        {
            let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get(&key)
                && now < entry.expires_at
            {
                return Ok(entry
                    .addrs
                    .iter()
                    .map(|&ip| SocketAddr::new(ip, port))
                    .collect());
            }
        }

        let ips = interleave_ips(resolver(trimmed, port)?);
        if ips.is_empty() {
            return Err(io::Error::other("could not resolve target address"));
        }
        let sock_addrs: Vec<SocketAddr> = ips.iter().map(|&ip| SocketAddr::new(ip, port)).collect();

        {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            if guard.len() >= self.max_entries && !guard.contains_key(&key) {
                guard.retain(|_, v| now < v.expires_at);
                if guard.len() >= self.max_entries
                    && let Some(oldest_key) = guard
                        .iter()
                        .min_by_key(|(_, v)| v.expires_at)
                        .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                }
            }
            guard.insert(
                key,
                DnsCacheEntry {
                    addrs: ips,
                    expires_at: now + self.ttl,
                },
            );
        }
        Ok(sock_addrs)
    }

    fn promote(&self, host: &str, winner: IpAddr) {
        let trimmed = host.trim().trim_matches(['[', ']']);
        if trimmed.parse::<IpAddr>().is_ok() {
            return;
        }
        let key = trimmed.to_ascii_lowercase();
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&key)
            && let Some(idx) = entry.addrs.iter().position(|&ip| ip == winner)
            && idx > 0
        {
            entry.addrs.remove(idx);
            entry.addrs.insert(0, winner);
        }
    }
}

fn global_dns_cache() -> &'static DnsCache {
    static CACHE: OnceLock<DnsCache> = OnceLock::new();
    CACHE.get_or_init(|| DnsCache::new(DNS_CACHE_TTL, DNS_CACHE_MAX_ENTRIES))
}

fn resolve_cached_addrs(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    global_dns_cache().resolve_with(host, port, |h, p| {
        let addrs = (h, p).to_socket_addrs()?;
        Ok(addrs.map(|s| s.ip()).collect())
    })
}

/// Deduplicates IPs while interleaving IPv4 and IPv6 families so dual-stack
/// hosts alternate address families instead of stalling through a whole
/// unreachable family before trying the other (RFC 8305 Happy Eyeballs).
fn interleave_ips(ips: Vec<IpAddr>) -> Vec<IpAddr> {
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    let mut first_is_v6 = None;
    for ip in ips {
        match ip {
            IpAddr::V4(_) => {
                if first_is_v6.is_none() {
                    first_is_v6 = Some(false);
                }
                if !v4.contains(&ip) {
                    v4.push(ip);
                }
            }
            IpAddr::V6(_) => {
                if first_is_v6.is_none() {
                    first_is_v6 = Some(true);
                }
                if !v6.contains(&ip) {
                    v6.push(ip);
                }
            }
        }
    }
    let (mut primary, mut secondary) = if first_is_v6 == Some(true) {
        (v6.into_iter(), v4.into_iter())
    } else {
        (v4.into_iter(), v6.into_iter())
    };
    let mut out = Vec::new();
    loop {
        let a = primary.next();
        let b = secondary.next();
        if a.is_none() && b.is_none() {
            break;
        }
        if let Some(ip) = a {
            out.push(ip);
        }
        if let Some(ip) = b {
            out.push(ip);
        }
    }
    out
}

fn connect_happy_eyeballs(
    candidates: &[SocketAddr],
    total_timeout: Duration,
    stagger: Duration,
) -> io::Result<(TcpStream, SocketAddr)> {
    let capped = &candidates[..candidates.len().min(MAX_HAPPY_EYEBALLS_ADDRS)];
    if capped.is_empty() {
        return Err(io::Error::other("could not resolve target address"));
    }
    if capped.len() == 1 {
        let stream = TcpStream::connect_timeout(&capped[0], total_timeout)?;
        crate::configure_tcp(&stream);
        return Ok((stream, capped[0]));
    }

    let deadline = Instant::now() + total_timeout;
    let per_attempt = total_timeout.min(Duration::from_secs(5));
    let (tx, rx) = mpsc::channel::<(SocketAddr, io::Result<TcpStream>)>();

    let spawn_attempt =
        |addr: SocketAddr, tx: mpsc::Sender<(SocketAddr, io::Result<TcpStream>)>| -> bool {
            thread::Builder::new()
                .name("retty-proxy-dial".into())
                .spawn(move || {
                    let res = TcpStream::connect_timeout(&addr, per_attempt);
                    let _ = tx.send((addr, res));
                })
                .is_ok()
        };

    if !spawn_attempt(capped[0], tx.clone()) {
        let mut last_err = None;
        for &addr in capped {
            match TcpStream::connect_timeout(&addr, per_attempt) {
                Ok(stream) => {
                    crate::configure_tcp(&stream);
                    return Ok((stream, addr));
                }
                Err(err) => last_err = Some(err),
            }
        }
        return Err(
            last_err.unwrap_or_else(|| io::Error::other("could not resolve target address"))
        );
    }
    let mut in_flight = 1usize;
    let mut next_idx = 1usize;
    let mut next_launch = Instant::now() + stagger;
    let mut last_err = None;

    while in_flight > 0 || next_idx < capped.len() {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let rem_total = deadline.saturating_duration_since(now);
        let wait = if next_idx < capped.len() {
            next_launch.saturating_duration_since(now).min(rem_total)
        } else {
            rem_total
        };
        match rx.recv_timeout(wait) {
            Ok((addr, Ok(stream))) => {
                crate::configure_tcp(&stream);
                return Ok((stream, addr));
            }
            Ok((_, Err(err))) => {
                in_flight = in_flight.saturating_sub(1);
                last_err = Some(err);
                if next_idx < capped.len() {
                    if spawn_attempt(capped[next_idx], tx.clone()) {
                        in_flight += 1;
                    }
                    next_idx += 1;
                    next_launch = Instant::now() + stagger;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if next_idx < capped.len() && Instant::now() >= next_launch {
                    if spawn_attempt(capped[next_idx], tx.clone()) {
                        in_flight += 1;
                    }
                    next_idx += 1;
                    next_launch = Instant::now() + stagger;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "connect timed out")))
}

fn connect_tcp_direct(host: &str, port: u16) -> io::Result<TcpStream> {
    let candidates = resolve_cached_addrs(host, port)?;
    let (stream, winner) =
        connect_happy_eyeballs(&candidates, CONNECT_TIMEOUT, HAPPY_EYEBALLS_DELAY)?;
    if candidates.len() > 1 && candidates[0] != winner {
        global_dns_cache().promote(host, winner.ip());
    }
    Ok(stream)
}

fn dial_target(host: &str, port: u16, upstream: Option<&UpstreamProxy>) -> io::Result<TcpStream> {
    let Some(proxy) = upstream else {
        return connect_tcp_direct(host, port);
    };
    match proxy {
        UpstreamProxy::Http {
            host: phost,
            port: pport,
            auth,
        } => dial_via_http_connect(phost, *pport, auth.as_ref(), host, port),
        UpstreamProxy::Socks5 {
            host: phost,
            port: pport,
            auth,
            remote_dns,
        } => dial_via_socks5(phost, *pport, auth.as_ref(), *remote_dns, host, port),
        UpstreamProxy::Socks4 {
            host: phost,
            port: pport,
            remote_dns,
        } => dial_via_socks4(phost, *pport, *remote_dns, host, port),
    }
}

fn dial_via_http_connect(
    proxy_host: &str,
    proxy_port: u16,
    auth: Option<&(String, String)>,
    target_host: &str,
    target_port: u16,
) -> io::Result<TcpStream> {
    let mut stream = connect_tcp_direct(proxy_host, proxy_port)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;

    let authority = format_host_port(target_host, target_port);
    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some((user, pass)) = auth {
        let token = base64_encode(format!("{user}:{pass}").as_bytes());
        req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes())?;
    stream.flush()?;

    // Peek in chunks and consume only through `\r\n\r\n` so we never over-read
    // any application payload sent immediately after the proxy's `200` response.
    let mut head = Vec::with_capacity(256);
    let mut peek_buf = [0u8; 2048];
    let mut scanned_from = 0usize;
    loop {
        let remain = MAX_HTTP_HEADER_BYTES.saturating_sub(head.len());
        if remain == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "upstream HTTP proxy header too large",
            ));
        }
        let peek_cap = peek_buf.len().min(remain);
        let n = stream.peek(&mut peek_buf[..peek_cap])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "EOF reading upstream HTTP proxy response",
            ));
        }
        let prev_len = head.len();
        head.extend_from_slice(&peek_buf[..n]);
        if let Some(end) = find_header_end(&head, scanned_from) {
            let consume = end - prev_len;
            stream.read_exact(&mut peek_buf[..consume])?;
            head.truncate(end);
            break;
        }
        stream.read_exact(&mut peek_buf[..n])?;
        scanned_from = head.len().saturating_sub(3);
    }
    let status_line = std::str::from_utf8(&head)
        .ok()
        .and_then(|s| s.lines().next())
        .unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status_code) {
        return Err(io::Error::other(format!(
            "upstream HTTP proxy rejected CONNECT ({status_line})"
        )));
    }
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    Ok(stream)
}

fn dial_via_socks5(
    proxy_host: &str,
    proxy_port: u16,
    auth: Option<&(String, String)>,
    remote_dns: bool,
    target_host: &str,
    target_port: u16,
) -> io::Result<TcpStream> {
    let mut stream = connect_tcp_direct(proxy_host, proxy_port)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;

    if auth.is_some() {
        stream.write_all(&[0x05, 0x02, 0x00, 0x02])?;
    } else {
        stream.write_all(&[0x05, 0x01, 0x00])?;
    }
    stream.flush()?;

    let mut choice = [0u8; 2];
    stream.read_exact(&mut choice)?;
    if choice[0] != 0x05 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid upstream SOCKS5 greeting",
        ));
    }
    match choice[1] {
        0x00 => {}
        0x02 => {
            let Some((user, pass)) = auth else {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "upstream SOCKS5 proxy requires authentication",
                ));
            };
            if user.len() > 255 || pass.len() > 255 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "SOCKS5 credentials exceed 255 bytes",
                ));
            }
            let mut req = Vec::with_capacity(3 + user.len() + pass.len());
            req.push(0x01);
            req.push(user.len() as u8);
            req.extend_from_slice(user.as_bytes());
            req.push(pass.len() as u8);
            req.extend_from_slice(pass.as_bytes());
            stream.write_all(&req)?;
            stream.flush()?;
            let mut auth_rep = [0u8; 2];
            stream.read_exact(&mut auth_rep)?;
            if auth_rep[1] != 0x00 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "upstream SOCKS5 authentication failed",
                ));
            }
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "upstream SOCKS5 rejected auth method",
            ));
        }
    }

    let mut req = Vec::with_capacity(7 + target_host.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00]);
    if let Ok(ip) = target_host.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                req.push(0x01);
                req.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                req.push(0x04);
                req.extend_from_slice(&v6.octets());
            }
        }
    } else if remote_dns {
        if target_host.len() > 255 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "target hostname exceeds 255 bytes",
            ));
        }
        req.push(0x03);
        req.push(target_host.len() as u8);
        req.extend_from_slice(target_host.as_bytes());
    } else {
        let resolved = resolve_cached_addrs(target_host, target_port)?
            .into_iter()
            .next()
            .ok_or_else(|| io::Error::other("could not resolve target host"))?;
        match resolved.ip() {
            IpAddr::V4(v4) => {
                req.push(0x01);
                req.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                req.push(0x04);
                req.extend_from_slice(&v6.octets());
            }
        }
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    stream.write_all(&req)?;
    stream.flush()?;

    let mut rep = [0u8; 4];
    stream.read_exact(&mut rep)?;
    if rep[0] != 0x05 || rep[1] != 0x00 {
        return Err(io::Error::other(format!(
            "upstream SOCKS5 CONNECT failed (code {})",
            rep[1]
        )));
    }
    match rep[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            stream.read_exact(&mut skip)?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            stream.read_exact(&mut skip)?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len)?;
            let mut skip = vec![0u8; usize::from(len[0]) + 2];
            stream.read_exact(&mut skip)?;
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid upstream SOCKS5 address type",
            ));
        }
    }
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    Ok(stream)
}

fn dial_via_socks4(
    proxy_host: &str,
    proxy_port: u16,
    remote_dns: bool,
    target_host: &str,
    target_port: u16,
) -> io::Result<TcpStream> {
    let mut stream = connect_tcp_direct(proxy_host, proxy_port)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;

    let mut req = Vec::with_capacity(16 + target_host.len());
    req.push(0x04);
    req.push(0x01);
    req.extend_from_slice(&target_port.to_be_bytes());
    if let Ok(v4) = target_host.parse::<Ipv4Addr>() {
        req.extend_from_slice(&v4.octets());
        req.push(0x00); // empty USERID
    } else if remote_dns {
        req.extend_from_slice(&[0, 0, 0, 1]);
        req.push(0x00); // empty USERID
        req.extend_from_slice(target_host.as_bytes());
        req.push(0x00);
    } else {
        let v4 = resolve_cached_addrs(target_host, target_port)?
            .into_iter()
            .find_map(|s| match s.ip() {
                IpAddr::V4(v4) => Some(v4),
                IpAddr::V6(_) => None,
            })
            .ok_or_else(|| io::Error::other("SOCKS4 requires an IPv4 address"))?;
        req.extend_from_slice(&v4.octets());
        req.push(0x00);
    }
    stream.write_all(&req)?;
    stream.flush()?;

    let mut rep = [0u8; 8];
    stream.read_exact(&mut rep)?;
    if rep[1] != 0x5A {
        return Err(io::Error::other(format!(
            "upstream SOCKS4 CONNECT failed (code {})",
            rep[1]
        )));
    }
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    Ok(stream)
}

fn splice_tcp(a: TcpStream, b: TcpStream, counters: &Arc<TrafficCounters>) {
    crate::splice_tcp(a, b, Some(counters));
}

// ---- Parsing & Helpers ---------------------------------------------------------------------

fn parse_host_port(raw: &str, default_port: Option<u16>) -> Option<(String, u16)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        let port = if tail.is_empty() {
            default_port?
        } else {
            tail.strip_prefix(':')?.parse::<u16>().ok()?
        };
        if port == 0 {
            return None;
        }
        return Some((host.to_owned(), port));
    }
    if let Some((host, port_str)) = s.rsplit_once(':')
        && !host.contains(':')
    {
        if host.is_empty() {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        if port == 0 {
            return None;
        }
        return Some((host.to_owned(), port));
    }
    let port = default_port?;
    if port == 0 {
        return None;
    }
    Some((s.to_owned(), port))
}

fn format_host_for_url(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

fn format_host_port(host: &str, port: u16) -> String {
    format!("{}:{port}", format_host_for_url(host))
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_matches(['[', ']']);
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    h.parse::<IpAddr>().is_ok_and(|ip| match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    })
}

fn matches_no_proxy(host: &str, patterns: &[String]) -> bool {
    let h = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    let parsed_ip = h.parse::<IpAddr>().ok().map(|ip| match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        other => other,
    });
    for raw in patterns {
        let pat = raw.trim().to_ascii_lowercase();
        if pat.is_empty() {
            continue;
        }
        if pat == "*" {
            return true;
        }
        if let Some((net_str, bits_str)) = pat.split_once('/') {
            let net_str = net_str.trim_matches(['[', ']']);
            if let (Some(IpAddr::V4(ip)), Ok(net), Ok(bits)) = (
                parsed_ip,
                net_str.parse::<Ipv4Addr>(),
                bits_str.parse::<u32>(),
            ) && bits <= 32
            {
                let mask = if bits == 0 {
                    0u32
                } else {
                    !0u32 << (32 - bits)
                };
                if (u32::from(ip) & mask) == (u32::from(net) & mask) {
                    return true;
                }
                continue;
            }
            if let (Some(IpAddr::V6(ip)), Ok(net), Ok(bits)) = (
                parsed_ip,
                net_str.parse::<Ipv6Addr>(),
                bits_str.parse::<u32>(),
            ) && bits <= 128
            {
                let mask = if bits == 0 {
                    0u128
                } else {
                    !0u128 << (128 - bits)
                };
                if (u128::from(ip) & mask) == (u128::from(net) & mask) {
                    return true;
                }
                continue;
            }
        }
        let suffix = pat.trim_start_matches('*').trim_start_matches('.');
        if suffix.is_empty() {
            continue;
        }
        if h == suffix || h.ends_with(&format!(".{suffix}")) {
            return true;
        }
    }
    false
}

/// Parses macOS `scutil --proxy` output into an [`UpstreamConfig`].
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_macos_scutil_proxy(output: &str) -> UpstreamConfig {
    let mut http_enable = false;
    let mut http_host = None;
    let mut http_port = None;
    let mut https_enable = false;
    let mut https_host = None;
    let mut https_port = None;
    let mut socks_enable = false;
    let mut socks_host = None;
    let mut socks_port = None;
    let mut exceptions = Vec::new();
    let mut in_exceptions = false;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if in_exceptions {
            if line == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, val)) = line.split_once(':') {
                let val = val.trim();
                if !val.is_empty() {
                    exceptions.push(val.to_owned());
                }
            }
            continue;
        }
        if line.starts_with("ExceptionsList") && line.contains("<array>") {
            in_exceptions = true;
            continue;
        }
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "HTTPEnable" => http_enable = val == "1",
            "HTTPProxy" => http_host = (!val.is_empty()).then(|| val.to_owned()),
            "HTTPPort" => http_port = val.parse::<u16>().ok().filter(|&p| p > 0),
            "HTTPSEnable" => https_enable = val == "1",
            "HTTPSProxy" => https_host = (!val.is_empty()).then(|| val.to_owned()),
            "HTTPSPort" => https_port = val.parse::<u16>().ok().filter(|&p| p > 0),
            "SOCKSEnable" => socks_enable = val == "1",
            "SOCKSProxy" => socks_host = (!val.is_empty()).then(|| val.to_owned()),
            "SOCKSPort" => socks_port = val.parse::<u16>().ok().filter(|&p| p > 0),
            _ => {}
        }
    }

    let http_p = (http_enable)
        .then(|| {
            Some(UpstreamProxy::Http {
                host: http_host?,
                port: http_port?,
                auth: None,
            })
        })
        .flatten();
    let https_p = (https_enable)
        .then(|| {
            Some(UpstreamProxy::Http {
                host: https_host?,
                port: https_port?,
                auth: None,
            })
        })
        .flatten();
    let socks_p = (socks_enable)
        .then(|| {
            Some(UpstreamProxy::Socks5 {
                host: socks_host?,
                port: socks_port?,
                auth: None,
                remote_dns: true,
            })
        })
        .flatten();

    let http = http_p
        .clone()
        .or_else(|| socks_p.clone())
        .or_else(|| https_p.clone());
    let tunnel = https_p.or(socks_p).or(http_p);
    UpstreamConfig {
        http,
        tunnel,
        no_proxy: exceptions,
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;

    fn spawn_echo_server() -> (u16, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 256];
            let n = conn.read(&mut buf).unwrap();
            conn.write_all(b"ECHO:").unwrap();
            conn.write_all(&buf[..n]).unwrap();
            let _ = conn.shutdown(Shutdown::Write);
        });
        (port, handle)
    }

    fn spawn_http_origin() -> (u16, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (conn, _) = listener.accept().unwrap();
            let mut bconn = BufferedConn::new(conn);
            let head = bconn.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
            let mut req = String::from_utf8(head).unwrap();
            let content_len = req
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                bconn.read_exact_buf(&mut body).unwrap();
            }
            req.push_str(&String::from_utf8_lossy(&body));
            bconn
                .stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nHTTP_OK",
                )
                .unwrap();
            let _ = bconn.stream.shutdown(Shutdown::Write);
            req
        });
        (port, handle)
    }

    #[test]
    fn single_port_handles_http_connect_plain_http_socks5_and_socks4a() {
        let proxy = MixedProxy::start_direct().unwrap();
        let proxy_addr = proxy.local_addr();

        // 1. HTTP CONNECT tunnel.
        let (echo_port, echo_t) = spawn_echo_server();
        let mut c = TcpStream::connect(proxy_addr).unwrap();
        write!(
            c,
            "CONNECT 127.0.0.1:{echo_port} HTTP/1.1\r\nHost: 127.0.0.1:{echo_port}\r\n\r\n"
        )
        .unwrap();
        let mut resp = [0u8; 39];
        c.read_exact(&mut resp).unwrap();
        assert_eq!(&resp, b"HTTP/1.1 200 Connection Established\r\n\r\n");
        c.write_all(b"via-connect").unwrap();
        c.shutdown(Shutdown::Write).unwrap();
        let mut body = Vec::new();
        c.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"ECHO:via-connect");
        echo_t.join().unwrap();

        // 2. Plain HTTP forward proxy (GET with absolute URI, Proxy-Connection stripped).
        let (http_port, http_t) = spawn_http_origin();
        let mut c = TcpStream::connect(proxy_addr).unwrap();
        write!(
            c,
            "GET http://127.0.0.1:{http_port}/hello?x=1 HTTP/1.1\r\nHost: 127.0.0.1:{http_port}\r\nProxy-Connection: Keep-Alive\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        c.read_to_string(&mut resp).unwrap();
        assert!(resp.ends_with("HTTP_OK"), "resp={resp:?}");
        let origin_req = http_t.join().unwrap();
        assert!(origin_req.starts_with("GET /hello?x=1 HTTP/1.1\r\n"));
        assert!(!origin_req.to_ascii_lowercase().contains("proxy-connection"));
        assert!(
            origin_req
                .to_ascii_lowercase()
                .contains("connection: keep-alive")
        );

        // 3. SOCKS5 with domain name (socks5h).
        let (echo_port, echo_t) = spawn_echo_server();
        let mut c = TcpStream::connect(proxy_addr).unwrap();
        c.write_all(&[0x05, 0x01, 0x00]).unwrap();
        let mut greeting = [0u8; 2];
        c.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, [0x05, 0x00]);
        let mut req = vec![0x05, 0x01, 0x00, 0x03, 9];
        req.extend_from_slice(b"localhost");
        req.extend_from_slice(&echo_port.to_be_bytes());
        c.write_all(&req).unwrap();
        let mut rep = [0u8; 10];
        c.read_exact(&mut rep).unwrap();
        assert_eq!(&rep[..2], &[0x05, 0x00]);
        c.write_all(b"via-socks5h").unwrap();
        c.shutdown(Shutdown::Write).unwrap();
        let mut body = Vec::new();
        c.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"ECHO:via-socks5h");
        echo_t.join().unwrap();

        // 4. SOCKS4a with domain name.
        let (echo_port, echo_t) = spawn_echo_server();
        let mut c = TcpStream::connect(proxy_addr).unwrap();
        let mut req = vec![0x04, 0x01];
        req.extend_from_slice(&echo_port.to_be_bytes());
        req.extend_from_slice(&[0, 0, 0, 1, 0]);
        req.extend_from_slice(b"localhost\0");
        c.write_all(&req).unwrap();
        let mut rep = [0u8; 8];
        c.read_exact(&mut rep).unwrap();
        assert_eq!(&rep[..2], &[0x00, 0x5A]);
        c.write_all(b"via-socks4a").unwrap();
        c.shutdown(Shutdown::Write).unwrap();
        let mut body = Vec::new();
        c.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"ECHO:via-socks4a");
        echo_t.join().unwrap();
    }

    #[test]
    fn chains_through_upstream_http_and_socks5_proxies_and_parses_macos_scutil() {
        // Upstream proxy #1: acts as desktop Clash/Surge mixed proxy.
        let upstream_srv = MixedProxy::start_direct().unwrap();
        let up_port = upstream_srv.port();

        // Downstream proxy #2 chained via HTTP CONNECT upstream.
        let http_chain = UpstreamConfig {
            http: Some(UpstreamProxy::parse(&format!("http://127.0.0.1:{up_port}")).unwrap()),
            tunnel: Some(UpstreamProxy::parse(&format!("http://127.0.0.1:{up_port}")).unwrap()),
            no_proxy: vec![],
        };
        let (echo_port, echo_t) = spawn_echo_server();
        let mut via_http =
            dial_via_http_connect("127.0.0.1", up_port, None, "127.0.0.1", echo_port).unwrap();
        via_http.write_all(b"chained-http").unwrap();
        via_http.shutdown(Shutdown::Write).unwrap();
        let mut out = Vec::new();
        via_http.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"ECHO:chained-http");
        echo_t.join().unwrap();
        assert!(http_chain.http.is_some());

        // Chained via SOCKS5 upstream.
        let (echo_port, echo_t) = spawn_echo_server();
        let mut via_s5 =
            dial_via_socks5("127.0.0.1", up_port, None, true, "localhost", echo_port).unwrap();
        via_s5.write_all(b"chained-s5").unwrap();
        via_s5.shutdown(Shutdown::Write).unwrap();
        let mut out = Vec::new();
        via_s5.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"ECHO:chained-s5");
        echo_t.join().unwrap();

        // Chained via SOCKS4a upstream.
        let (echo_port, echo_t) = spawn_echo_server();
        let mut via_s4 =
            dial_via_socks4("127.0.0.1", up_port, true, "localhost", echo_port).unwrap();
        via_s4.write_all(b"chained-s4").unwrap();
        via_s4.shutdown(Shutdown::Write).unwrap();
        let mut out = Vec::new();
        via_s4.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"ECHO:chained-s4");
        echo_t.join().unwrap();

        // macOS `scutil --proxy` parser test.
        let scutil_sample = r#"
<dictionary> {
  ExceptionsList : <array> {
    0 : 127.0.0.1
    1 : localhost
    2 : *.local
    3 : 10.0.0.0/8
  }
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7890
  HTTPSProxy : 127.0.0.1
  SOCKSEnable : 1
  SOCKSPort : 7891
  SOCKSProxy : 127.0.0.1
}
"#;
        let parsed = parse_macos_scutil_proxy(scutil_sample);
        assert_eq!(
            parsed.http,
            Some(UpstreamProxy::Http {
                host: "127.0.0.1".into(),
                port: 7890,
                auth: None,
            })
        );
        assert_eq!(
            parsed.tunnel,
            Some(UpstreamProxy::Http {
                host: "127.0.0.1".into(),
                port: 7890,
                auth: None,
            })
        );
        assert!(matches_no_proxy("foo.local", &parsed.no_proxy));
        assert!(matches_no_proxy("10.1.2.3", &parsed.no_proxy));
        assert!(!matches_no_proxy("github.com", &parsed.no_proxy));
    }

    #[test]
    fn preserves_pipelined_post_body_and_supports_upstream_auth() {
        // 1. Pipelined HTTP POST (headers + body in one write) through MixedProxy.
        let proxy = MixedProxy::start_direct().unwrap();
        let (http_port, http_t) = spawn_http_origin();
        let mut c = TcpStream::connect(proxy.local_addr()).unwrap();
        write!(
            c,
            "POST http://127.0.0.1:{http_port}/upload HTTP/1.1\r\nHost: 127.0.0.1:{http_port}\r\nContent-Length: 11\r\n\r\nhello-world"
        )
        .unwrap();
        c.flush().unwrap();
        c.shutdown(Shutdown::Write).unwrap();
        let mut resp = String::new();
        c.read_to_string(&mut resp).unwrap();
        assert!(resp.ends_with("HTTP_OK"));
        let received = http_t.join().unwrap();
        assert!(received.starts_with("POST /upload HTTP/1.1\r\n"));
        assert!(received.ends_with("hello-world"));

        // 2. Upstream HTTP proxy Basic auth (`Proxy-Authorization: Basic ...`).
        let auth_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let auth_port = auth_listener.local_addr().unwrap().port();
        let auth_t = thread::spawn(move || {
            let (conn, _) = auth_listener.accept().unwrap();
            let mut bconn = BufferedConn::new(conn);
            let head = bconn.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
            let text = String::from_utf8(head).unwrap();
            assert!(text.starts_with("CONNECT example.com:443 HTTP/1.1\r\n"));
            let expected_tok = base64_encode(b"alice:s:ecret");
            assert!(
                text.contains(&format!("Proxy-Authorization: Basic {expected_tok}\r\n")),
                "missing Basic auth header: {text:?}"
            );
            bconn
                .stream
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .unwrap();
            bconn.stream.write_all(b"AUTH_OK").unwrap();
            let _ = bconn.stream.shutdown(Shutdown::Write);
        });
        let parsed_http =
            UpstreamProxy::parse(&format!("http://alice:s%3Aecret@127.0.0.1:{auth_port}")).unwrap();
        let mut s = dial_target("example.com", 443, Some(&parsed_http)).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"AUTH_OK");
        auth_t.join().unwrap();

        // 3. Upstream SOCKS5 RFC 1929 username/password auth.
        let s5_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let s5_port = s5_listener.local_addr().unwrap().port();
        let s5_t = thread::spawn(move || {
            let (mut conn, _) = s5_listener.accept().unwrap();
            let mut g = [0u8; 4];
            conn.read_exact(&mut g).unwrap();
            assert_eq!(g, [0x05, 0x02, 0x00, 0x02]);
            conn.write_all(&[0x05, 0x02]).unwrap();
            let mut ver_ulen = [0u8; 2];
            conn.read_exact(&mut ver_ulen).unwrap();
            assert_eq!(ver_ulen, [0x01, 3]);
            let mut user = [0u8; 3];
            conn.read_exact(&mut user).unwrap();
            assert_eq!(&user, b"bob");
            let mut plen = [0u8; 1];
            conn.read_exact(&mut plen).unwrap();
            assert_eq!(plen[0], 4);
            let mut pass = [0u8; 4];
            conn.read_exact(&mut pass).unwrap();
            assert_eq!(&pass, b"pass");
            conn.write_all(&[0x01, 0x00]).unwrap();
            let mut req_hdr = [0u8; 5];
            conn.read_exact(&mut req_hdr).unwrap();
            assert_eq!(&req_hdr[..4], &[0x05, 0x01, 0x00, 0x03]);
            let mut rest = vec![0u8; usize::from(req_hdr[4]) + 2];
            conn.read_exact(&mut rest).unwrap();
            assert_eq!(&rest[..rest.len() - 2], b"example.com");
            assert_eq!(&rest[rest.len() - 2..], &443u16.to_be_bytes());
            conn.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .unwrap();
            conn.write_all(b"S5_AUTH_OK").unwrap();
            let _ = conn.shutdown(Shutdown::Write);
        });
        let parsed_s5 =
            UpstreamProxy::parse(&format!("socks5h://bob:pass@127.0.0.1:{s5_port}")).unwrap();
        let mut s = dial_target("example.com", 443, Some(&parsed_s5)).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"S5_AUTH_OK");
        s5_t.join().unwrap();
    }

    #[test]
    fn mixed_proxy_tracks_traffic_ipv6_socks5_and_ipv6_no_proxy() {
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(is_loopback_host("::ffff:127.0.0.1"));
        assert!(matches_no_proxy("fd12:3456::9", &["fc00::/7".into()]));
        assert!(!matches_no_proxy("2606:4700::1111", &["fc00::/7".into()]));

        let proxy = MixedProxy::start_direct().unwrap();

        // 1. Trigger a clean SOCKS5 refusal and verify failure counter + sanitized error kind.
        let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);
        let mut fail_c = TcpStream::connect(proxy.local_addr()).unwrap();
        fail_c.write_all(&[0x05, 0x01, 0x00]).unwrap();
        let mut g = [0u8; 2];
        fail_c.read_exact(&mut g).unwrap();
        let mut req = vec![0x05, 0x01, 0x00, 0x01, 127, 0, 0, 1];
        req.extend_from_slice(&closed_port.to_be_bytes());
        fail_c.write_all(&req).unwrap();
        let mut rep = [0u8; 10];
        fail_c.read_exact(&mut rep).unwrap();
        assert_ne!(rep[1], 0x00);
        drop(fail_c);

        // 2. If IPv6 loopback is available, verify SOCKS5 ATYP=0x04 literal echo + byte counters.
        if let Ok(echo6) = TcpListener::bind("[::1]:0") {
            let port6 = echo6.local_addr().unwrap().port();
            let echo_t = thread::spawn(move || {
                if let Ok((mut s, _)) = echo6.accept() {
                    let mut buf = [0u8; 32];
                    if let Ok(n) = s.read(&mut buf) {
                        let _ = s.write_all(&buf[..n]);
                    }
                }
            });
            let mut c = TcpStream::connect(proxy.local_addr()).unwrap();
            c.write_all(&[0x05, 0x01, 0x00]).unwrap();
            c.read_exact(&mut g).unwrap();
            let mut req6 = vec![0x05, 0x01, 0x00, 0x04];
            req6.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
            req6.extend_from_slice(&port6.to_be_bytes());
            c.write_all(&req6).unwrap();
            c.read_exact(&mut rep).unwrap();
            assert_eq!(rep[1], 0x00);
            c.write_all(b"ipv6-socks5").unwrap();
            let mut out = [0u8; 16];
            let n = c.read(&mut out).unwrap();
            assert_eq!(&out[..n], b"ipv6-socks5");
            drop(c);
            let _ = echo_t.join();
        }

        thread::sleep(Duration::from_millis(50));
        let snap = proxy.traffic();
        assert_eq!(snap.source, TrafficSource::ReverseShare);
        assert!(snap.failed_conns >= 1);
        assert_eq!(snap.active_conns, 0);
        assert_ne!(snap.last_error, TrafficErrorKind::None);
    }

    #[test]
    fn mixed_proxy_stops_promptly_without_polling() {
        let mut proxy = MixedProxy::start_direct().unwrap();
        let started = Instant::now();
        proxy.stop();
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn http11_keepalive_reuses_connection_for_content_length_chunked_head_and_rejects_smuggling() {
        use std::sync::atomic::AtomicUsize;

        let origin_accepts = Arc::new(AtomicUsize::new(0));
        let accepts_clone = Arc::clone(&origin_accepts);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_port = listener.local_addr().unwrap().port();

        let origin_t = thread::spawn(move || {
            let (conn, _) = listener.accept().unwrap();
            accepts_clone.fetch_add(1, Ordering::Relaxed);
            let mut bconn = BufferedConn::new(conn);

            // Request 1: GET /one (Content-Length response, keep-alive)
            let h1 =
                String::from_utf8(bconn.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
            assert!(h1.starts_with("GET /one HTTP/1.1\r\n"), "h1={h1:?}");
            assert!(!h1.to_ascii_lowercase().contains("proxy-authorization"));
            assert!(!h1.to_ascii_lowercase().contains("x-secret-hop"));
            bconn
                .stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nONE")
                .unwrap();

            // Request 2: POST /two with Content-Length body -> chunked response
            let h2 =
                String::from_utf8(bconn.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
            assert!(h2.starts_with("POST /two HTTP/1.1\r\n"), "h2={h2:?}");
            let mut body2 = [0u8; 5];
            bconn.read_exact_buf(&mut body2).unwrap();
            assert_eq!(&body2, b"hello");
            bconn
                .stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nTWO\r\n0\r\n\r\n",
                )
                .unwrap();

            // Request 3: POST /three with chunked request body -> Content-Length response
            let h3 =
                String::from_utf8(bconn.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
            assert!(h3.starts_with("POST /three HTTP/1.1\r\n"), "h3={h3:?}");
            let line1 = bconn.read_line_crlf(64).unwrap();
            assert_eq!(&line1, b"5\r\n");
            let mut chunk_data = [0u8; 7];
            bconn.read_exact_buf(&mut chunk_data).unwrap();
            assert_eq!(&chunk_data, b"world\r\n");
            let line_end = bconn.read_line_crlf(64).unwrap();
            assert_eq!(&line_end, b"0\r\n");
            let trailer_end = bconn.read_line_crlf(64).unwrap();
            assert_eq!(&trailer_end, b"\r\n");
            bconn
                .stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nTHREE")
                .unwrap();

            // Request 4: HEAD /four (non-zero Content-Length header, zero-byte body!)
            let h4 =
                String::from_utf8(bconn.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
            assert!(h4.starts_with("HEAD /four HTTP/1.1\r\n"), "h4={h4:?}");
            bconn
                .stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9999\r\n\r\n")
                .unwrap();

            // Request 5: GET /five (still same persistent connection!)
            let h5 =
                String::from_utf8(bconn.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
            assert!(h5.starts_with("GET /five HTTP/1.1\r\n"), "h5={h5:?}");
            bconn
                .stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nFIVE")
                .unwrap();
            let _ = bconn.stream.shutdown(Shutdown::Write);
        });

        let mut proxy = MixedProxy::start_direct().unwrap();
        let stream = TcpStream::connect(proxy.local_addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut client = BufferedConn::new(stream);

        // 1. GET /one with hop-by-hop + Proxy-Authorization that must be stripped
        write!(
            client.stream,
            "GET http://127.0.0.1:{origin_port}/one HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nProxy-Authorization: Basic dXNlcjpwYXNz\r\nConnection: keep-alive, X-Secret-Hop\r\nX-Secret-Hop: drop-me\r\n\r\n"
        )
        .unwrap();
        let r1 = client.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
        assert!(String::from_utf8_lossy(&r1).starts_with("HTTP/1.1 200 OK"));
        let mut b1 = [0u8; 3];
        client.read_exact_buf(&mut b1).unwrap();
        assert_eq!(&b1, b"ONE");

        // 2. POST /two (Content-Length -> chunked response)
        write!(
            client.stream,
            "POST http://127.0.0.1:{origin_port}/two HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nContent-Length: 5\r\n\r\nhello"
        )
        .unwrap();
        let r2 = client.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
        assert!(String::from_utf8_lossy(&r2).contains("Transfer-Encoding: chunked"));
        let mut b2 = [0u8; 13];
        client.read_exact_buf(&mut b2).unwrap();
        assert_eq!(&b2, b"3\r\nTWO\r\n0\r\n\r\n");

        // 3. POST /three (chunked request -> Content-Length response)
        write!(
            client.stream,
            "POST http://127.0.0.1:{origin_port}/three HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nworld\r\n0\r\n\r\n"
        )
        .unwrap();
        let r3 = client.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
        assert!(String::from_utf8_lossy(&r3).starts_with("HTTP/1.1 200 OK"));
        let mut b3 = [0u8; 5];
        client.read_exact_buf(&mut b3).unwrap();
        assert_eq!(&b3, b"THREE");

        // 4. HEAD /four (must not wait for 9999 body bytes!)
        write!(
            client.stream,
            "HEAD http://127.0.0.1:{origin_port}/four HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\n\r\n"
        )
        .unwrap();
        let r4 = client.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
        assert!(String::from_utf8_lossy(&r4).contains("Content-Length: 9999"));

        // 5. GET /five on the exact same connection
        write!(
            client.stream,
            "GET http://127.0.0.1:{origin_port}/five HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\n\r\n"
        )
        .unwrap();
        let r5 = client.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
        assert!(String::from_utf8_lossy(&r5).starts_with("HTTP/1.1 200 OK"));
        let mut b5 = [0u8; 4];
        client.read_exact_buf(&mut b5).unwrap();
        assert_eq!(&b5, b"FIVE");

        origin_t.join().unwrap();
        assert_eq!(
            origin_accepts.load(Ordering::Relaxed),
            1,
            "all 5 keep-alive requests must reuse a single upstream TCP connection"
        );

        // 6. Anti-smuggling: reject request with both Transfer-Encoding and Content-Length.
        let mut smuggle = TcpStream::connect(proxy.local_addr()).unwrap();
        write!(
            smuggle,
            "POST http://127.0.0.1:{origin_port}/bad HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
        )
        .unwrap();
        let mut err_resp = String::new();
        smuggle.read_to_string(&mut err_resp).unwrap();
        assert!(
            err_resp.starts_with("HTTP/1.1 400 Bad Request"),
            "expected 400 for CL+TE smuggling attempt, got {err_resp:?}"
        );

        proxy.stop();
    }

    #[test]
    fn buffered_handshake_preserves_pipelined_payload_for_socks4a_and_connect() {
        let mut proxy = MixedProxy::start_direct().unwrap();
        let proxy_addr = proxy.local_addr();

        // 1. SOCKS4a handshake + early payload coalesced in a single write (no peek() loss).
        let (echo_port, echo_t) = spawn_echo_server();
        let mut c = TcpStream::connect(proxy_addr).unwrap();
        let mut combined = vec![0x04, 0x01];
        combined.extend_from_slice(&echo_port.to_be_bytes());
        combined.extend_from_slice(&[0, 0, 0, 1]);
        combined.extend_from_slice(b"user\0localhost\0");
        combined.extend_from_slice(b"early-s4-payload");
        c.write_all(&combined).unwrap();
        c.shutdown(Shutdown::Write).unwrap();
        let mut rep = [0u8; 8];
        c.read_exact(&mut rep).unwrap();
        assert_eq!(&rep[..2], &[0x00, 0x5A]);
        let mut out = Vec::new();
        c.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"ECHO:early-s4-payload");
        echo_t.join().unwrap();

        // 2. HTTP CONNECT + early payload coalesced in a single write.
        let (echo_port, echo_t) = spawn_echo_server();
        let mut c = TcpStream::connect(proxy_addr).unwrap();
        let combined_http = format!(
            "CONNECT 127.0.0.1:{echo_port} HTTP/1.1\r\nHost: 127.0.0.1:{echo_port}\r\n\r\nearly-connect-payload"
        );
        c.write_all(combined_http.as_bytes()).unwrap();
        c.shutdown(Shutdown::Write).unwrap();
        let mut rep = [0u8; 39];
        c.read_exact(&mut rep).unwrap();
        assert_eq!(&rep, b"HTTP/1.1 200 Connection Established\r\n\r\n");
        let mut out = Vec::new();
        c.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"ECHO:early-connect-payload");
        echo_t.join().unwrap();

        proxy.stop();
    }

    #[test]
    fn dns_cache_caches_expires_evicts_and_happy_eyeballs_connects_promptly() {
        use std::sync::atomic::AtomicUsize;

        let cache = DnsCache::new(Duration::from_millis(60), 2);
        let calls = AtomicUsize::new(0);

        // IP literals bypass DNS cache & resolver completely.
        let lit = cache
            .resolve_with("127.0.0.1", 8080, |_, _| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(vec![])
            })
            .unwrap();
        assert_eq!(lit, vec![SocketAddr::from((Ipv4Addr::LOCALHOST, 8080))]);
        assert_eq!(calls.load(Ordering::Relaxed), 0);

        // First lookup populates cache and interleaves IPv6/IPv4 families.
        let v6a = IpAddr::V6("2001:db8::1".parse().unwrap());
        let v6b = IpAddr::V6("2001:db8::2".parse().unwrap());
        let v4a = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
        let first = cache
            .resolve_with("Dual.Example", 443, |_, _| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(vec![v6a, v6b, v4a, v6a])
            })
            .unwrap();
        assert_eq!(
            first,
            vec![
                SocketAddr::new(v6a, 443),
                SocketAddr::new(v4a, 443),
                SocketAddr::new(v6b, 443),
            ]
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Second lookup (different case & port) hits cache without calling resolver.
        let second = cache
            .resolve_with("dual.example", 80, |_, _| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(vec![])
            })
            .unwrap();
        assert_eq!(second[0], SocketAddr::new(v6a, 80));
        assert_eq!(second[1], SocketAddr::new(v4a, 80));
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Promoting winning IPv4 moves it to index 0 for subsequent connections.
        cache.promote("dual.example", v4a);
        let promoted = cache
            .resolve_with("dual.example", 443, |_, _| Ok(vec![]))
            .unwrap();
        assert_eq!(promoted[0], SocketAddr::new(v4a, 443));

        // Capacity eviction at max_entries=2 keeps cache bounded.
        cache
            .resolve_with("host-a.example", 80, |_, _| Ok(vec![v4a]))
            .unwrap();
        cache
            .resolve_with("host-b.example", 80, |_, _| Ok(vec![v4a]))
            .unwrap();
        assert!(cache.entries.lock().unwrap().len() <= 2);

        // TTL expiry re-invokes resolver.
        thread::sleep(Duration::from_millis(80));
        let _ = cache
            .resolve_with("host-b.example", 80, |_, _| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(vec![v4a])
            })
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        // Happy Eyeballs falls back immediately from refused address to live listener.
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed.local_addr().unwrap();
        drop(closed);
        let live = TcpListener::bind("127.0.0.1:0").unwrap();
        let live_addr = live.local_addr().unwrap();
        let accept_t = thread::spawn(move || {
            let _ = live.accept();
        });
        let started = Instant::now();
        let (_stream, winner) = connect_happy_eyeballs(
            &[closed_addr, live_addr],
            Duration::from_secs(3),
            Duration::from_millis(250),
        )
        .unwrap();
        assert_eq!(winner, live_addr);
        assert!(started.elapsed() < Duration::from_secs(1));
        accept_t.join().unwrap();
    }

    #[test]
    fn system_proxy_cache_refreshes_outside_mutex_without_stalling_callers() {
        use std::sync::atomic::AtomicUsize;

        let refresh_count = Arc::new(AtomicUsize::new(0));
        let refresh_count_clone = Arc::clone(&refresh_count);
        let updated_proxy = UpstreamProxy::Http {
            host: "127.0.0.1".into(),
            port: 7890,
            auth: None,
        };
        let expected_proxy = updated_proxy.clone();

        let cache = Arc::new(SystemProxyCache::new(
            UpstreamConfig::direct(),
            Duration::from_millis(5),
            Arc::new(move || {
                refresh_count_clone.fetch_add(1, Ordering::Relaxed);
                thread::sleep(Duration::from_millis(120));
                UpstreamConfig {
                    http: Some(updated_proxy.clone()),
                    tunnel: Some(updated_proxy.clone()),
                    no_proxy: vec![],
                }
            }),
        ));

        // Let TTL expire so the next `current()` triggers an async refresh.
        thread::sleep(Duration::from_millis(15));
        let started = Instant::now();
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let c = Arc::clone(&cache);
                thread::spawn(move || c.current())
            })
            .collect();
        for h in handles {
            let _ = h.join().unwrap();
        }
        // None of the 8 concurrent callers should stall waiting for the 120ms refresh.
        assert!(
            started.elapsed() < Duration::from_millis(80),
            "concurrent callers stalled during refresh: {:?}",
            started.elapsed()
        );

        // Wait for the single background refresh to complete and verify new config is live.
        let deadline = Instant::now() + Duration::from_secs(2);
        while cache.current().http.as_ref() != Some(&expected_proxy) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(cache.current().http.as_ref(), Some(&expected_proxy));
        assert_eq!(refresh_count.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn http11_strict_framing_204_304_response_te_cl_bad_headers_plus_chunk_and_safe_retry() {
        use std::sync::atomic::AtomicUsize;

        // 1. Unit checks for parse_response_head on response TE+CL & invalid CL.
        let (framing, wants_close, status) = parse_response_head(
            "GET",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n",
        );
        assert_eq!(framing, ResponseFraming::Chunked);
        assert!(wants_close, "response with TE+CL must force close");
        assert_eq!(status, 200);

        let (framing, wants_close, _) = parse_response_head(
            "GET",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: nope\r\n\r\n",
        );
        assert_eq!(framing, ResponseFraming::Chunked);
        assert!(
            wants_close,
            "response with TE + invalid CL must force close"
        );

        // 2. End-to-end 204/304 keep-alive + response TE+CL forces connection close.
        let origin_accepts = Arc::new(AtomicUsize::new(0));
        let accepts_clone = Arc::clone(&origin_accepts);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_port = listener.local_addr().unwrap().port();
        let origin_t = thread::spawn(move || {
            let (conn, _) = listener.accept().unwrap();
            accepts_clone.fetch_add(1, Ordering::Relaxed);
            let mut bconn = BufferedConn::new(conn);

            // Req 1 -> 204 No Content (no body, keep-alive preserved)
            let h1 =
                String::from_utf8(bconn.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
            assert!(h1.starts_with("DELETE /item HTTP/1.1\r\n"), "h1={h1:?}");
            bconn
                .stream
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .unwrap();

            // Req 2 -> 304 Not Modified with Content-Length header (no body, keep-alive preserved)
            let h2 =
                String::from_utf8(bconn.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
            assert!(h2.starts_with("GET /cached HTTP/1.1\r\n"), "h2={h2:?}");
            bconn
                .stream
                .write_all(b"HTTP/1.1 304 Not Modified\r\nContent-Length: 42\r\n\r\n")
                .unwrap();

            // Req 3 -> response containing both TE: chunked and Content-Length (must close!)
            let h3 =
                String::from_utf8(bconn.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
            assert!(h3.starts_with("GET /ambig HTTP/1.1\r\n"), "h3={h3:?}");
            bconn
                .stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n3\r\nEND\r\n0\r\n\r\n",
                )
                .unwrap();
            // Do NOT close origin socket — verify the proxy itself forces close on the client!
            thread::sleep(Duration::from_millis(100));
        });

        let mut proxy = MixedProxy::start_direct().unwrap();
        let stream = TcpStream::connect(proxy.local_addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut client = BufferedConn::new(stream);

        write!(
            client.stream,
            "DELETE http://127.0.0.1:{origin_port}/item HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\n\r\n"
        )
        .unwrap();
        let r1 = client.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
        assert!(String::from_utf8_lossy(&r1).starts_with("HTTP/1.1 204 No Content"));

        write!(
            client.stream,
            "GET http://127.0.0.1:{origin_port}/cached HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\n\r\n"
        )
        .unwrap();
        let r2 = client.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
        assert!(String::from_utf8_lossy(&r2).starts_with("HTTP/1.1 304 Not Modified"));

        write!(
            client.stream,
            "GET http://127.0.0.1:{origin_port}/ambig HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\n\r\n"
        )
        .unwrap();
        let r3 = client.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
        assert!(String::from_utf8_lossy(&r3).starts_with("HTTP/1.1 200 OK"));
        let mut b3 = [0u8; 13];
        client.read_exact_buf(&mut b3).unwrap();
        assert_eq!(&b3, b"3\r\nEND\r\n0\r\n\r\n");
        // Proxy must close client connection after TE+CL response (EOF on next read).
        let mut eof_probe = [0u8; 1];
        assert_eq!(client.stream.read(&mut eof_probe).unwrap(), 0);
        origin_t.join().unwrap();
        assert_eq!(origin_accepts.load(Ordering::Relaxed), 1);

        // 3. Reject whitespace-before-colon, obs-fold, and missing colon with 400 Bad Request.
        let malformed_reqs = [
            format!(
                "GET http://127.0.0.1:{origin_port}/a HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nContent-Length : 0\r\n\r\n"
            ),
            format!(
                "GET http://127.0.0.1:{origin_port}/b HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nTransfer-Encoding\t: chunked\r\n\r\n"
            ),
            format!(
                "GET http://127.0.0.1:{origin_port}/c HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\n obs-fold: value\r\n\r\n"
            ),
            format!(
                "GET http://127.0.0.1:{origin_port}/d HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nMalformedHeaderWithoutColon\r\n\r\n"
            ),
        ];
        for bad in malformed_reqs {
            let mut c = TcpStream::connect(proxy.local_addr()).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            c.write_all(bad.as_bytes()).unwrap();
            let mut resp = String::new();
            c.read_to_string(&mut resp).unwrap();
            assert!(
                resp.starts_with("HTTP/1.1 400 Bad Request"),
                "expected 400 for malformed header in {bad:?}, got {resp:?}"
            );
        }

        // 4. Reject `+5` signed chunk size (RFC 9112 §7.1 requires 1*HEXDIG).
        let dummy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dummy_port = dummy_listener.local_addr().unwrap().port();
        let dummy_t = thread::spawn(move || {
            let (_conn, _) = dummy_listener.accept().unwrap();
            thread::sleep(Duration::from_millis(100));
        });
        let mut c = TcpStream::connect(proxy.local_addr()).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(
            c,
            "POST http://127.0.0.1:{dummy_port}/plus HTTP/1.1\r\nHost: 127.0.0.1:{dummy_port}\r\nTransfer-Encoding: chunked\r\n\r\n+5\r\nhello\r\n0\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        c.read_to_string(&mut resp).unwrap();
        assert!(
            resp.starts_with("HTTP/1.1 502 Bad Gateway"),
            "expected 502 for +5 chunk size, got {resp:?}"
        );
        dummy_t.join().unwrap();

        // 5. Reused upstream retry policy: non-idempotent POST must NOT retry on dropped idle conn,
        //    while idempotent GET DOES retry transparently.
        let retry_accepts = Arc::new(AtomicUsize::new(0));
        let retry_accepts_clone = Arc::clone(&retry_accepts);
        let retry_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let retry_port = retry_listener.local_addr().unwrap().port();
        let retry_t = thread::spawn(move || {
            // Conn 1 (for POST test): serve 1st GET with keep-alive, then immediately close.
            let (conn1, _) = retry_listener.accept().unwrap();
            retry_accepts_clone.fetch_add(1, Ordering::Relaxed);
            let mut b1 = BufferedConn::new(conn1);
            let _ = b1.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
            b1.stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
                .unwrap();
            drop(b1); // Drop idle keep-alive socket before POST arrives.

            // Conn 2 (for GET retry test): serve 1st GET with keep-alive, then immediately close.
            let (conn2, _) = retry_listener.accept().unwrap();
            retry_accepts_clone.fetch_add(1, Ordering::Relaxed);
            let mut b2 = BufferedConn::new(conn2);
            let _ = b2.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
            b2.stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
                .unwrap();
            drop(b2);

            // Conn 3: receives the retried idempotent GET!
            let (conn3, _) = retry_listener.accept().unwrap();
            retry_accepts_clone.fetch_add(1, Ordering::Relaxed);
            let mut b3 = BufferedConn::new(conn3);
            let h = String::from_utf8(b3.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
            assert!(h.starts_with("GET /retried HTTP/1.1\r\n"), "h={h:?}");
            b3.stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nRETRIED",
                )
                .unwrap();
        });

        // 5a. Warm connection with GET, then send bodyless POST after origin dropped idle socket.
        let s = TcpStream::connect(proxy.local_addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut c1 = BufferedConn::new(s);
        write!(
            c1.stream,
            "GET http://127.0.0.1:{retry_port}/warm1 HTTP/1.1\r\nHost: 127.0.0.1:{retry_port}\r\n\r\n"
        )
        .unwrap();
        let _ = c1.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
        let mut ok_buf = [0u8; 2];
        c1.read_exact_buf(&mut ok_buf).unwrap();
        assert_eq!(&ok_buf, b"OK");
        thread::sleep(Duration::from_millis(30));
        write!(
            c1.stream,
            "POST http://127.0.0.1:{retry_port}/no-retry HTTP/1.1\r\nHost: 127.0.0.1:{retry_port}\r\n\r\n"
        )
        .unwrap();
        let post_resp =
            String::from_utf8(c1.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
        assert!(
            post_resp.starts_with("HTTP/1.1 502 Bad Gateway"),
            "bodyless POST must not auto-retry on dropped reused socket, got {post_resp:?}"
        );
        assert_eq!(retry_accepts.load(Ordering::Relaxed), 1);

        // 5b. Warm connection with GET, then send idempotent GET after origin dropped idle socket.
        let s2 = TcpStream::connect(proxy.local_addr()).unwrap();
        s2.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut c2 = BufferedConn::new(s2);
        write!(
            c2.stream,
            "GET http://127.0.0.1:{retry_port}/warm2 HTTP/1.1\r\nHost: 127.0.0.1:{retry_port}\r\n\r\n"
        )
        .unwrap();
        let _ = c2.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap();
        c2.read_exact_buf(&mut ok_buf).unwrap();
        assert_eq!(&ok_buf, b"OK");
        thread::sleep(Duration::from_millis(30));
        write!(
            c2.stream,
            "GET http://127.0.0.1:{retry_port}/retried HTTP/1.1\r\nHost: 127.0.0.1:{retry_port}\r\n\r\n"
        )
        .unwrap();
        let get_resp =
            String::from_utf8(c2.read_http_head(MAX_HTTP_HEADER_BYTES).unwrap()).unwrap();
        assert!(
            get_resp.starts_with("HTTP/1.1 200 OK"),
            "get_resp={get_resp:?}"
        );
        let mut retried_body = [0u8; 7];
        c2.read_exact_buf(&mut retried_body).unwrap();
        assert_eq!(&retried_body, b"RETRIED");
        retry_t.join().unwrap();
        assert_eq!(retry_accepts.load(Ordering::Relaxed), 3);

        proxy.stop();
    }
}
