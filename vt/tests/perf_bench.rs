use std::hint::black_box;
use std::num::NonZeroU16;
use std::time::Instant;

use retty_vt::{GridWireState, Parser};

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v).unwrap()
}

fn make_ascii_stream(target_bytes: usize) -> Vec<u8> {
    let line =
        b"2026-01-02T15:30:55Z INFO retty::worker processed batch=1024 latency=0.42ms ok\r\n";
    let mut buf = Vec::with_capacity(target_bytes + line.len());
    while buf.len() < target_bytes {
        buf.extend_from_slice(line);
    }
    buf
}

fn make_cjk_emoji_stream(target_bytes: usize) -> Vec<u8> {
    let line =
        "终端性能基准测试：中文字符混合 ASCII 12345 与组合符号 e\u{0301} 和表情 🚀👨‍👩‍👧‍👦 状态正常\r\n"
            .as_bytes();
    let mut buf = Vec::with_capacity(target_bytes + line.len());
    while buf.len() < target_bytes {
        buf.extend_from_slice(line);
    }
    buf
}

#[test]
#[ignore]
fn bench_vt_perf_suite() {
    // 1. Plain ASCII 80x24, sb=10k (64 KiB chunks)
    {
        let payload = make_ascii_stream(16 * 1024 * 1024);
        let mut p = Parser::new(nz(24), nz(80), 10_000);
        // Warmup
        for chunk in payload[..256 * 1024].chunks(64 * 1024) {
            p.process(chunk);
        }
        let mut p = Parser::new(nz(24), nz(80), 10_000);
        let t0 = Instant::now();
        for chunk in payload.chunks(64 * 1024) {
            p.process(chunk);
        }
        let dt = t0.elapsed();
        black_box(p.screen().cursor_position());
        let mb_s = (payload.len() as f64 / (1024.0 * 1024.0)) / dt.as_secs_f64();
        println!(
            "plain_ascii_80x24_sb10k: {mb_s:.2} MB/s ({:.2} ns/B, total {:.2} ms)",
            dt.as_nanos() as f64 / payload.len() as f64,
            dt.as_secs_f64() * 1000.0
        );
    }

    // 2. CJK + Emoji + Combining 120x40 (DEC 2027 OFF vs ON)
    for dec2027 in [false, true] {
        let payload = make_cjk_emoji_stream(8 * 1024 * 1024);
        let mut p = Parser::new(nz(40), nz(120), 10_000);
        if dec2027 {
            p.process(b"\x1b[?2027h");
        }
        let t0 = Instant::now();
        for chunk in payload.chunks(64 * 1024) {
            p.process(chunk);
        }
        let dt = t0.elapsed();
        black_box(p.screen().cursor_position());
        let mb_s = (payload.len() as f64 / (1024.0 * 1024.0)) / dt.as_secs_f64();
        let label = if dec2027 { "dec2027_on" } else { "dec2027_off" };
        println!(
            "cjk_emoji_120x40_{label}: {mb_s:.2} MB/s ({:.2} ns/B, total {:.2} ms)",
            dt.as_nanos() as f64 / payload.len() as f64,
            dt.as_secs_f64() * 1000.0
        );
    }

    // 3. Resize reflow 120x40 -> 80x40 (10k scrollback)
    {
        let mut line = Vec::new();
        for i in 0..10_040 {
            use std::io::Write as _;
            write!(
                line,
                "row={i:05} alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon!\r\n"
            )
            .unwrap();
        }
        // Measure median of 5 runs
        let mut times_ms = Vec::new();
        for _ in 0..5 {
            let mut p = Parser::new(nz(40), nz(120), 10_000);
            p.process(&line);
            assert_eq!(p.screen().scrollback_len(), 10_000);
            let t0 = Instant::now();
            p.set_size(nz(40), nz(80));
            let dt = t0.elapsed();
            assert_eq!(p.screen().scrollback_len(), 10_000);
            black_box(p.screen().cursor_position());
            times_ms.push(dt.as_secs_f64() * 1000.0);
        }
        times_ms.sort_by(|a, b| a.total_cmp(b));
        println!(
            "resize_120_to_80_sb10k_full: median {:.3} ms (all: {times_ms:.3?})",
            times_ms[2]
        );
    }

    // 3b. Resize reflow 120x40 -> 80x40 with blank bottom rows (triggers absorb path!)
    {
        let mut line = Vec::new();
        for i in 0..10_040 {
            use std::io::Write as _;
            write!(
                line,
                "row={i:05} alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon!\r\n"
            )
            .unwrap();
        }
        // Move cursor to row 20 and clear below so bottom 20 rows are blank
        line.extend_from_slice(b"\x1b[20;1H\x1b[J");
        let mut times_ms = Vec::new();
        for _ in 0..5 {
            let mut p = Parser::new(nz(40), nz(120), 10_000);
            p.process(&line);
            assert_eq!(p.screen().scrollback_len(), 10_000);
            let t0 = Instant::now();
            p.set_size(nz(40), nz(80));
            let dt = t0.elapsed();
            assert_eq!(p.screen().scrollback_len(), 10_000);
            black_box(p.screen().cursor_position());
            times_ms.push(dt.as_secs_f64() * 1000.0);
        }
        times_ms.sort_by(|a, b| a.total_cmp(b));
        println!(
            "resize_120_to_80_sb10k_blank_bottom: median {:.3} ms (all: {times_ms:.3?})",
            times_ms[2]
        );
    }

    // 4. GridWire 240x80 1-row dirty (encode + apply)
    {
        let mut src = Parser::new(nz(80), nz(240), 1000);
        for r in 0..80 {
            let s = format!(
                "\x1b[{};1Hline {r:02}: the quick brown fox jumps over the lazy dog 0123456789 abcdefghijklmnopqrstuvwxyz",
                r + 1
            );
            src.process(s.as_bytes());
        }
        let mut dst = Parser::new(nz(80), nz(240), 0);
        let mut state = GridWireState::default();
        let (full, _) = src.screen().encode_viewport_patch(Some(&mut state));
        dst.screen_mut().apply_viewport_patch(&full).unwrap();

        let iters = 2000usize;
        let mut encode_ns = 0u128;
        let mut apply_ns = 0u128;
        let mut last_bytes = 0usize;
        for i in 0..iters {
            let msg = format!("\x1b[40;1Htick={i:06} status=ok");
            src.process(msg.as_bytes());
            let t0 = Instant::now();
            let (patch, inc) = src.screen().encode_viewport_patch(Some(&mut state));
            let t1 = Instant::now();
            assert!(inc);
            dst.screen_mut().apply_viewport_patch(&patch).unwrap();
            let t2 = Instant::now();
            encode_ns += (t1 - t0).as_nanos();
            apply_ns += (t2 - t1).as_nanos();
            last_bytes = patch.len();
        }
        println!(
            "grid_wire_240x80_1row_dirty_v1: encode {:.2} us, apply {:.2} us, total {:.2} us, bytes {}",
            encode_ns as f64 / iters as f64 / 1000.0,
            apply_ns as f64 / iters as f64 / 1000.0,
            (encode_ns + apply_ns) as f64 / iters as f64 / 1000.0,
            last_bytes
        );
    }

    // 5. GridWire 240x80 1-line scroll (encode + apply)
    {
        let mut src = Parser::new(nz(80), nz(240), 1000);
        for r in 0..80 {
            let s = format!(
                "line {r:03}: the quick brown fox jumps over the lazy dog 0123456789 abcdefghijklmnopqrstuvwxyz\r\n"
            );
            src.process(s.as_bytes());
        }
        let mut dst = Parser::new(nz(80), nz(240), 0);
        let mut state = GridWireState::default();
        let (full, _) = src.screen().encode_viewport_patch(Some(&mut state));
        dst.screen_mut().apply_viewport_patch(&full).unwrap();

        let iters = 1000usize;
        let mut encode_ns = 0u128;
        let mut apply_ns = 0u128;
        let mut last_bytes = 0usize;
        for i in 0..iters {
            let msg = format!(
                "scroll {i:05}: the quick brown fox jumps over the lazy dog 0123456789\r\n"
            );
            src.process(msg.as_bytes());
            let t0 = Instant::now();
            let (patch, inc) = src.screen().encode_viewport_patch(Some(&mut state));
            let t1 = Instant::now();
            assert!(inc);
            dst.screen_mut().apply_viewport_patch(&patch).unwrap();
            let t2 = Instant::now();
            encode_ns += (t1 - t0).as_nanos();
            apply_ns += (t2 - t1).as_nanos();
            last_bytes = patch.len();
        }
        println!(
            "grid_wire_240x80_1line_scroll_v1: encode {:.2} us, apply {:.2} us, total {:.2} us, bytes {}",
            encode_ns as f64 / iters as f64 / 1000.0,
            apply_ns as f64 / iters as f64 / 1000.0,
            (encode_ns + apply_ns) as f64 / iters as f64 / 1000.0,
            last_bytes
        );
    }

    // 6. GridWire v2 (OP_SCROLL) 240x80 1-line scroll (encode + apply)
    {
        let mut src = Parser::new(nz(80), nz(240), 1000);
        for r in 0..80 {
            let s = format!(
                "line {r:03}: the quick brown fox jumps over the lazy dog 0123456789 abcdefghijklmnopqrstuvwxyz\r\n"
            );
            src.process(s.as_bytes());
        }
        let mut dst = Parser::new(nz(80), nz(240), 0);
        let mut state = GridWireState::default();
        let (full, _) = src.screen().encode_viewport_patch_v2(Some(&mut state));
        dst.screen_mut().apply_viewport_patch(&full).unwrap();

        let iters = 2000usize;
        let mut encode_ns = 0u128;
        let mut apply_ns = 0u128;
        let mut last_bytes = 0usize;
        for i in 0..iters {
            let msg = format!(
                "scroll {i:05}: the quick brown fox jumps over the lazy dog 0123456789\r\n"
            );
            src.process(msg.as_bytes());
            let t0 = Instant::now();
            let (patch, inc) = src.screen().encode_viewport_patch_v2(Some(&mut state));
            let t1 = Instant::now();
            assert!(inc);
            dst.screen_mut().apply_viewport_patch(&patch).unwrap();
            let t2 = Instant::now();
            encode_ns += (t1 - t0).as_nanos();
            apply_ns += (t2 - t1).as_nanos();
            last_bytes = patch.len();
        }
        println!(
            "grid_wire_240x80_1line_scroll_v2: encode {:.2} us, apply {:.2} us, total {:.2} us, bytes {}",
            encode_ns as f64 / iters as f64 / 1000.0,
            apply_ns as f64 / iters as f64 / 1000.0,
            (encode_ns + apply_ns) as f64 / iters as f64 / 1000.0,
            last_bytes
        );
    }
}
