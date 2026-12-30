//! Minimal, dependency-free diagnostics for `retty-net-helper`.

#![cfg(target_os = "linux")]

use std::sync::atomic::{AtomicBool, Ordering};

static VERBOSE: AtomicBool = AtomicBool::new(false);

pub fn init_from_env() {
    let verbose = std::env::var("RETTY_LOG").ok().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "debug" | "info" | "trace" | "1" | "true" | "yes" | "on"
        )
    }) || std::env::var("RETTY_DEBUG").ok().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on" | "debug"
        )
    });
    VERBOSE.store(verbose, Ordering::Release);
}

fn sanitize(msg: &str) -> String {
    let mut out: String = msg
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\t') {
                ' '
            } else if c.is_control() {
                '?'
            } else {
                c
            }
        })
        .collect();
    if out.len() > 1024 {
        let mut end = 1024;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push('…');
    }
    out
}

pub fn warn(component: &str, msg: &str) {
    eprintln!("[WARN] [retty-net-helper/{component}] {}", sanitize(msg));
}

pub fn info(component: &str, msg: &str) {
    if VERBOSE.load(Ordering::Acquire) {
        eprintln!("[INFO] [retty-net-helper/{component}] {}", sanitize(msg));
    }
}
