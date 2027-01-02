//! File and terminal channels share one SSH connection. A continuously
//! writable file stream can queue seconds of data in front of a keystroke.
//! The receiver grants small amounts of credit based on the measured link.
//! Each grant is an unsigned 32-bit network-order byte count.
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

const BLOCK: u64 = 16 * 1024;
const IO_BUF: usize = 256 * 1024;
pub(crate) const INITIAL: u64 = 8 * BLOCK;
/// Maximum size of a single 4-byte wire credit message emitted by the receiver,
/// kept at 2 MiB so older daemons still accept pipelined credit grants up to `MAX`.
const LEGACY_MAX_GRANT: u64 = 2 * 1024 * 1024;
const MAX: u64 = 32 * 1024 * 1024;

fn write_grant(stream: &mut impl Write, mut grant: u64) -> io::Result<()> {
    let mut wire = [0u8; 4 * ((MAX / LEGACY_MAX_GRANT) as usize + 1)];
    let mut len = 0usize;
    while grant > 0 {
        let piece = grant.min(LEGACY_MAX_GRANT);
        wire[len..len + 4].copy_from_slice(&(piece as u32).to_be_bytes());
        len += 4;
        grant -= piece;
    }
    stream.write_all(&wire[..len])
}

fn copy_exact(
    data: &mut impl Read,
    stream: &mut impl Write,
    mut bytes: u64,
    buf: &mut [u8],
) -> io::Result<()> {
    while bytes > 0 {
        let want = (bytes as usize).min(buf.len());
        let n = match data.read(&mut buf[..want]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "incomplete queued file",
                ));
            }
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        stream.write_all(&buf[..n])?;
        bytes -= n as u64;
    }
    Ok(())
}

pub(crate) fn send(
    mut data: impl Read,
    stream: &mut (impl Read + Write),
    mut remaining: u64,
    paced: bool,
) -> io::Result<()> {
    let mut buf = vec![0u8; IO_BUF.min(remaining as usize).max(1)];
    while remaining != 0 {
        let bytes = if paced {
            let mut header = [0; 4];
            stream.read_exact(&mut header)?;
            let grant = u32::from_be_bytes(header) as u64;
            if grant == 0 || grant > MAX || grant > remaining {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid download credit",
                ));
            }
            grant
        } else {
            remaining
        };
        copy_exact(&mut data, stream, bytes, &mut buf)?;
        remaining -= bytes;
    }
    Ok(())
}

// Aim for a bandwidth-delay product plus a short scheduling margin, in
// integral blocks. During slow-start, when the delivered bytes per RTT fill
// the current credit window (window-limited rather than link-limited), double
// the window exponentially up to `MAX` instead of being self-throttled by the
// previous window size. Once link-limited, track the measured BDP cleanly.
fn next_window(
    previous: u64,
    rtt: Duration,
    elapsed: Duration,
    bytes: u64,
    slow_start: bool,
) -> (u64, bool) {
    let rtt = rtt.clamp(Duration::from_millis(1), Duration::from_secs(1));
    let elapsed_secs = elapsed.as_secs_f64().max(1e-6);
    let span = rtt + Duration::from_millis(15);
    let target = (bytes as f64 * span.as_secs_f64() / elapsed_secs) as u64;
    let delivered_per_rtt = (bytes as f64 * rtt.as_secs_f64() / elapsed_secs) as u64;
    let cap = MAX.min(previous.saturating_mul(2));
    if slow_start {
        if delivered_per_rtt >= previous.saturating_mul(3) / 4 {
            let next = cap.max(2 * BLOCK).next_multiple_of(BLOCK).min(MAX);
            return (next, next < MAX);
        }
        let next = target
            .clamp(2 * BLOCK, cap)
            .next_multiple_of(BLOCK)
            .min(MAX);
        return (next, false);
    }
    if target >= previous.saturating_mul(5) / 4 {
        let next = cap.max(2 * BLOCK).next_multiple_of(BLOCK).min(MAX);
        return (next, next < MAX);
    }
    let next = target
        .clamp(2 * BLOCK, cap)
        .next_multiple_of(BLOCK)
        .min(MAX);
    (next, false)
}

#[cfg(test)]
fn window(previous: u64, rtt: Duration, elapsed: Duration, bytes: u64) -> u64 {
    next_window(previous, rtt, elapsed, bytes, true).0
}

pub(crate) fn receive(
    stream: &mut (impl Read + Write),
    mut remaining: u64,
    rtt: Option<Duration>,
    mut write: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut buf = vec![0u8; IO_BUF.min(remaining as usize).max(1)];
    let mut limit = INITIAL;
    let mut slow_start = true;
    let mut delivered = 0u64;
    let mut granted = 0u64;
    let mut round_end = 0u64;
    let mut round_start_delivered = 0u64;
    let mut round_start = Instant::now();
    while remaining > 0 {
        let max_read = if let Some(rtt) = rtt {
            let sample_timeout = rtt
                .saturating_mul(2)
                .clamp(Duration::from_millis(150), Duration::from_millis(1500));
            let round_bytes = delivered.saturating_sub(round_start_delivered);
            let elapsed = round_start.elapsed();
            if round_end > 0
                && (delivered >= round_end || (round_bytes > 0 && elapsed >= sample_timeout))
            {
                let (next, next_ss) = next_window(limit, rtt, elapsed, round_bytes, slow_start);
                limit = next;
                slow_start = next_ss;
                round_start_delivered = delivered;
                round_start = Instant::now();
                round_end = 0;
            }
            let mut outstanding = granted.saturating_sub(delivered);
            let grant = limit.min(remaining).saturating_sub(outstanding);
            // Batch control messages on fast links. Never wait for bytes
            // that the server has not been granted permission to send.
            if grant > 0 && (outstanding == 0 || round_end == 0 || grant >= (limit / 16).max(BLOCK))
            {
                write_grant(stream, grant)?;
                granted += grant;
                outstanding += grant;
                if round_end == 0 {
                    round_end = granted;
                    round_start_delivered = delivered;
                    round_start = Instant::now();
                }
            } else if round_end == 0 && outstanding > 0 {
                round_end = granted;
                round_start_delivered = delivered;
                round_start = Instant::now();
            }
            remaining.min(outstanding).min(buf.len() as u64) as usize
        } else {
            remaining.min(buf.len() as u64) as usize
        };
        let n = match stream.read(&mut buf[..max_read]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected eof during download",
                ));
            }
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        write(&buf[..n])?;
        remaining -= n as u64;
        if rtt.is_some() {
            delivered += n as u64;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    #[test]
    fn credit_limits_apply_to_each_chunk_and_a_short_final_block() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let seconds = Some(Duration::from_secs(3));
        client.set_read_timeout(seconds).unwrap();
        server.set_read_timeout(seconds).unwrap();
        let count = 2 * MAX + 17;
        let writer =
            std::thread::spawn(move || send(io::repeat(47), &mut server, count, true).unwrap());
        let mut total = 0;
        receive(
            &mut client,
            count,
            Some(Duration::from_millis(60)),
            |chunk| {
                total += chunk.len() as u64;
                assert!(chunk.iter().all(|b| *b == 47));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(total, count);
        writer.join().unwrap();
    }

    #[test]
    fn sender_stops_at_the_advertised_length_and_refuses_invalid_grants() {
        for credit in [0, 11, MAX + 1] {
            let mut stream = io::Cursor::new((credit as u32).to_be_bytes().to_vec());
            let e = send(io::repeat(0), &mut stream, 10, true).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData);
            assert_eq!(stream.into_inner().len(), 4);
        }
        let mut stream = io::Cursor::new(Vec::new());
        send(&b"first-second"[..], &mut stream, 5, false).unwrap();
        assert_eq!(stream.into_inner(), b"first");
        let mut stream = io::Cursor::new(Vec::new());
        assert_eq!(
            send(&b"x"[..], &mut stream, 7, false).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn window_tracks_link_speed_without_unbounded_growth() {
        let adjust = |prior, bytes| {
            window(
                prior,
                Duration::from_millis(60),
                Duration::from_millis(250),
                bytes,
            )
        };
        assert!(adjust(INITIAL, 512 * 1024) > INITIAL);
        assert_eq!(adjust(INITIAL, BLOCK), 2 * BLOCK);
        assert_eq!(adjust(INITIAL, 64 * MAX), 2 * INITIAL);
        assert_eq!(adjust(MAX, 64 * MAX), MAX);
    }

    #[test]
    fn slow_start_ramps_exponentially_to_at_least_16_mib_at_wan_rtts() {
        for rtt_ms in [50u64, 150u64] {
            let rtt = Duration::from_millis(rtt_ms);
            let mut limit = INITIAL;
            let mut slow_start = true;
            let mut rounds = 0usize;
            while limit < 16 * 1024 * 1024 && rounds < 16 {
                // Simulate a high-BDP link delivering one full credit window per RTT.
                let (next, next_ss) = next_window(limit, rtt, rtt, limit, slow_start);
                assert_eq!(next, (limit * 2).min(MAX), "rtt={rtt_ms}ms round={rounds}");
                limit = next;
                slow_start = next_ss;
                rounds += 1;
            }
            assert!(
                limit >= 16 * 1024 * 1024,
                "rtt={rtt_ms}ms failed to reach >=16 MiB (got {limit})"
            );
            assert!(rounds <= 8, "rtt={rtt_ms}ms took too many rounds: {rounds}");
            // One more RTT reaches full MAX (32 MiB).
            let (next, _) = next_window(limit, rtt, rtt, limit, slow_start);
            assert_eq!(next, MAX);
        }
    }

    #[test]
    fn bandwidth_limited_link_exits_slow_start_and_tracks_bdp() {
        let rtt = Duration::from_millis(50);
        // 10 MB/s link => ~500 KB per 50ms RTT, ~650 KB BDP with 15ms margin.
        let bytes_per_rtt = 500 * 1024;
        let mut limit = INITIAL;
        let mut slow_start = true;
        for _ in 0..8 {
            let delivered = limit.min(bytes_per_rtt);
            (limit, slow_start) = next_window(limit, rtt, rtt, delivered, slow_start);
        }
        assert!(
            !slow_start,
            "should exit slow start once bottleneck is reached"
        );
        assert!(
            (512 * 1024..=1024 * 1024).contains(&limit),
            "expected steady window near BDP+margin (~650 KiB), got {limit}"
        );
    }

    #[test]
    fn write_grant_splits_large_windows_into_legacy_compatible_frames() {
        let mut wire = Vec::new();
        let grant = 5 * 1024 * 1024 + BLOCK;
        write_grant(&mut wire, grant).unwrap();
        assert_eq!(wire.len(), 12);
        let (chunks, remainder) = wire.as_chunks::<4>();
        assert!(remainder.is_empty());
        let parts: Vec<u64> = chunks
            .iter()
            .map(|c| u32::from_be_bytes(*c) as u64)
            .collect();
        assert_eq!(
            parts,
            vec![LEGACY_MAX_GRANT, LEGACY_MAX_GRANT, 1024 * 1024 + BLOCK]
        );
        assert_eq!(parts.iter().sum::<u64>(), grant);
    }
}
