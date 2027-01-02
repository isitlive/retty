//! Reproducible release-mode microbenchmarks for `retty-net`.
//!
//! Run with:
//! `cargo test --release --locked -p retty-net --test perf_bench -- --ignored --nocapture --test-threads=1`

use std::hint::black_box;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use retty_net::diag::{LogLevel, emit};
use retty_net::relay::{AgentConfig, RelayAgent, RelayServer, connect_node, generate_token};
use retty_net::{ForwardManager, MixedProxy, TcpConnector};

const BULK_BYTES: usize = 100 * 1024 * 1024;
const HTTP_REQUESTS: usize = 200;
const DIAG_ITERS: usize = 100_000;

fn spawn_bulk_sink(expected_bytes: usize) -> (u16, thread::JoinHandle<usize>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let _ = conn.set_nodelay(true);
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0usize;
        while total < expected_bytes {
            match conn.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = conn.write_all(b"DONE");
        let _ = conn.shutdown(Shutdown::Write);
        total
    });
    (port, handle)
}

fn spawn_keepalive_http_origin() -> (u16, Arc<AtomicBool>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        while !flag.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_nodelay(true);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                    thread::spawn(move || {
                        let mut writer = stream.try_clone().unwrap();
                        let mut reader = BufReader::new(stream);
                        loop {
                            let mut request_line = String::new();
                            match reader.read_line(&mut request_line) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {}
                            }
                            let mut close = request_line.contains("HTTP/1.0");
                            let mut line = String::new();
                            loop {
                                line.clear();
                                match reader.read_line(&mut line) {
                                    Ok(0) | Err(_) => return,
                                    Ok(_) => {
                                        if line == "\r\n" || line == "\n" {
                                            break;
                                        }
                                        if let Some((k, v)) = line.split_once(':')
                                            && k.trim().eq_ignore_ascii_case("connection")
                                        {
                                            if v.to_ascii_lowercase().contains("close") {
                                                close = true;
                                            } else if v.to_ascii_lowercase().contains("keep-alive")
                                            {
                                                close = false;
                                            }
                                        }
                                    }
                                }
                            }
                            let conn_hdr = if close { "close" } else { "keep-alive" };
                            let body = b"hello-from-origin";
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: {conn_hdr}\r\n\r\n",
                                body.len()
                            );
                            if writer.write_all(resp.as_bytes()).is_err()
                                || writer.write_all(body).is_err()
                            {
                                break;
                            }
                            if close {
                                let _ = writer.shutdown(Shutdown::Write);
                                break;
                            }
                        }
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(_) => break,
            }
        }
    });
    (port, stop, handle)
}

fn read_one_http_response(reader: &mut BufReader<TcpStream>) -> io::Result<(usize, bool)> {
    let mut status = String::new();
    let n = reader.read_line(&mut status)?;
    if n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
    }
    let mut content_len = None;
    let mut close = false;
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse::<usize>().ok();
            } else if k.trim().eq_ignore_ascii_case("connection")
                && v.to_ascii_lowercase().contains("close")
            {
                close = true;
            }
        }
    }
    let len = content_len.unwrap_or(0);
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    Ok((len, close))
}

#[test]
#[ignore = "benchmark"]
fn bench_wave1_net_perf() {
    let chunk = vec![0x5Au8; 256 * 1024];

    // 1a. 100 MiB loopback through MixedProxy CONNECT (exercises splice_tcp + copy_counted)
    {
        let mut proxy = MixedProxy::start_direct().unwrap();
        let (sink_port, sink_t) = spawn_bulk_sink(BULK_BYTES);
        let mut client = TcpStream::connect(proxy.local_addr()).unwrap();
        client.set_nodelay(true).unwrap();
        write!(
            client,
            "CONNECT 127.0.0.1:{sink_port} HTTP/1.1\r\nHost: 127.0.0.1:{sink_port}\r\n\r\n"
        )
        .unwrap();
        let mut resp = [0u8; 39];
        client.read_exact(&mut resp).unwrap();

        let started = Instant::now();
        let mut sent = 0usize;
        while sent < BULK_BYTES {
            let n = (BULK_BYTES - sent).min(chunk.len());
            client.write_all(&chunk[..n]).unwrap();
            sent += n;
        }
        client.shutdown(Shutdown::Write).unwrap();
        let mut done = [0u8; 4];
        client.read_exact(&mut done).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(&done, b"DONE");
        assert_eq!(sink_t.join().unwrap(), BULK_BYTES);
        let mib_s = (BULK_BYTES as f64 / (1024.0 * 1024.0)) / elapsed.as_secs_f64();
        println!(
            "BENCH proxy_connect_100mib: {:.2} ms ({:.1} MiB/s)",
            elapsed.as_secs_f64() * 1000.0,
            mib_s
        );
        proxy.stop();
    }

    // 1b. 100 MiB loopback through ForwardManager (exercises forward.rs pump_up/pump_down)
    {
        let (sink_port, sink_t) = spawn_bulk_sink(BULK_BYTES);
        let mgr = ForwardManager::with_reap_interval(Duration::from_secs(60), None);
        let mapping = mgr
            .ensure("local", Arc::new(TcpConnector), "127.0.0.1", sink_port)
            .unwrap();
        let mut client = TcpStream::connect(mapping.local_addr()).unwrap();
        client.set_nodelay(true).unwrap();

        let started = Instant::now();
        let mut sent = 0usize;
        while sent < BULK_BYTES {
            let n = (BULK_BYTES - sent).min(chunk.len());
            client.write_all(&chunk[..n]).unwrap();
            sent += n;
        }
        client.shutdown(Shutdown::Write).unwrap();
        let mut done = [0u8; 4];
        client.read_exact(&mut done).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(&done, b"DONE");
        assert_eq!(sink_t.join().unwrap(), BULK_BYTES);
        let mib_s = (BULK_BYTES as f64 / (1024.0 * 1024.0)) / elapsed.as_secs_f64();
        println!(
            "BENCH forward_100mib: {:.2} ms ({:.1} MiB/s)",
            elapsed.as_secs_f64() * 1000.0,
            mib_s
        );
        mgr.shutdown();
    }

    // 1c. 100 MiB loopback through RelayServer + RelayAgent (exercises relay.rs splice_tcp)
    {
        let token = generate_token();
        let mut server = RelayServer::start("127.0.0.1:0", token.clone()).unwrap();
        let relay_addr = server.local_addr().to_string();
        let (sink_port, sink_t) = spawn_bulk_sink(BULK_BYTES);
        let mut agent = RelayAgent::start(AgentConfig::new(
            relay_addr.clone(),
            "bench-node".into(),
            token.clone(),
            format!("127.0.0.1:{sink_port}"),
        ))
        .unwrap();
        while !agent.is_connected() {
            thread::sleep(Duration::from_millis(5));
        }
        let mut client =
            connect_node(&relay_addr, "bench-node", &token, Duration::from_secs(3)).unwrap();
        let started = Instant::now();
        let mut sent = 0usize;
        while sent < BULK_BYTES {
            let n = (BULK_BYTES - sent).min(chunk.len());
            client.write_all(&chunk[..n]).unwrap();
            sent += n;
        }
        client.shutdown(Shutdown::Write).unwrap();
        let mut done = [0u8; 4];
        client.read_exact(&mut done).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(&done, b"DONE");
        assert_eq!(sink_t.join().unwrap(), BULK_BYTES);
        let mib_s = (BULK_BYTES as f64 / (1024.0 * 1024.0)) / elapsed.as_secs_f64();
        println!(
            "BENCH relay_100mib: {:.2} ms ({:.1} MiB/s)",
            elapsed.as_secs_f64() * 1000.0,
            mib_s
        );
        agent.stop();
        server.stop();
    }

    // 2. 200 plain HTTP GET req/s through MixedProxy (reusing connection if keep-alive works)
    {
        let mut proxy = MixedProxy::start_direct().unwrap();
        let (origin_port, origin_stop, origin_t) = spawn_keepalive_http_origin();
        let req_bytes = format!(
            "GET http://127.0.0.1:{origin_port}/bench HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\n\r\n"
        );
        let started = Instant::now();
        let mut conn: Option<BufReader<TcpStream>> = None;
        let mut connects = 0usize;
        for _ in 0..HTTP_REQUESTS {
            let mut reader = match conn.take() {
                Some(r) => r,
                None => {
                    connects += 1;
                    let s = TcpStream::connect(proxy.local_addr()).unwrap();
                    s.set_nodelay(true).unwrap();
                    BufReader::new(s)
                }
            };
            if reader.get_mut().write_all(req_bytes.as_bytes()).is_err() {
                connects += 1;
                let s = TcpStream::connect(proxy.local_addr()).unwrap();
                s.set_nodelay(true).unwrap();
                reader = BufReader::new(s);
                reader.get_mut().write_all(req_bytes.as_bytes()).unwrap();
            }
            match read_one_http_response(&mut reader) {
                Ok((len, close)) => {
                    assert_eq!(len, 17);
                    if !close {
                        conn = Some(reader);
                    }
                }
                Err(_) => {
                    // Peer closed idle connection; retry on fresh connection.
                    connects += 1;
                    let s = TcpStream::connect(proxy.local_addr()).unwrap();
                    s.set_nodelay(true).unwrap();
                    let mut fresh = BufReader::new(s);
                    fresh.get_mut().write_all(req_bytes.as_bytes()).unwrap();
                    let (len, close) = read_one_http_response(&mut fresh).unwrap();
                    assert_eq!(len, 17);
                    if !close {
                        conn = Some(fresh);
                    }
                }
            }
        }
        drop(conn);
        let elapsed = started.elapsed();
        let req_s = HTTP_REQUESTS as f64 / elapsed.as_secs_f64();
        println!(
            "BENCH http_200_get: {:.2} ms ({:.1} req/s, tcp_connects={connects})",
            elapsed.as_secs_f64() * 1000.0,
            req_s
        );
        proxy.stop();
        origin_stop.store(true, Ordering::Release);
        let _ = origin_t.join();
    }

    // 3. 100k dropped diag::emit ns/call
    {
        let started = Instant::now();
        for _ in 0..DIAG_ITERS {
            emit(
                black_box(LogLevel::Debug),
                black_box("bench.diag"),
                black_box("dropped diagnostic log line with token=secret"),
            );
        }
        let elapsed = started.elapsed();
        let ns_per_call = elapsed.as_nanos() as f64 / DIAG_ITERS as f64;
        println!(
            "BENCH diag_emit_100k_dropped: {:.3} ms ({:.2} ns/call)",
            elapsed.as_secs_f64() * 1000.0,
            ns_per_call
        );
    }
}
