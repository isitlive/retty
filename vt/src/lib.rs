#![forbid(unsafe_code)]

//! Retty's terminal emulation layer, backed by `alacritty_terminal`.

mod callbacks;
mod cell;
mod format;
mod parser;
mod perform;
mod screen;

pub use callbacks::Callbacks;
pub use cell::{Cell, Color};
pub use format::IncrementalState;
pub use parser::Parser;
pub use screen::{CursorStyle, MouseProtocolEncoding, MouseProtocolMode, Screen};

/// Terminal display width of `text` in grid columns, using the same Unicode width table as the VT
/// parser.
#[must_use]
pub fn display_width(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

/// Recognizes standard terminal desktop-notification sequences (`OSC 9`, `OSC 777`, `OSC 99`)
/// as typed attention events without allowing untrusted terminal text into UI chrome.
#[must_use]
pub fn is_osc_notification(params: &[&[u8]]) -> bool {
    match params {
        // iTerm2 / Codex / Claude Code / Gemini CLI / OpenCode `OSC 9;<msg>` (excluding `OSC 9;4;...` progress).
        [b"9", first, ..] => *first != b"4" && !first.is_empty(),
        // urxvt / Ghostty / Claude Code / Gemini CLI `OSC 777;notify;<title>;<body>`.
        [b"777", kind, ..] => kind.eq_ignore_ascii_case(b"notify"),
        // Kitty notification protocol `OSC 99;<meta>;<body>` (ignore capability queries and intermediate chunks).
        [b"99", meta, ..] => {
            !meta.is_empty()
                && !meta
                    .split(|&b| b == b':')
                    .any(|kv| kv == b"d=0" || kv == b"p=?")
        }
        _ => false,
    }
}

/// Decodes an OSC 7 `file://host/path` URL (host may be empty) or bare absolute path.
#[must_use]
pub fn osc7_path(value: &[u8]) -> Option<std::path::PathBuf> {
    let path = match value.strip_prefix(b"file://") {
        Some(rest) => &rest[rest.iter().position(|&b| b == b'/')?..],
        None if value.starts_with(b"/") => value,
        None => return None,
    };
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut decoded = Vec::with_capacity(path.len());
    let mut i = 0;
    while i < path.len() {
        if path[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                path.get(i + 1).copied().and_then(hex),
                path.get(i + 2).copied().and_then(hex),
            )
        {
            decoded.push(hi << 4 | lo);
            i += 3;
        } else {
            decoded.push(path[i]);
            i += 1;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(std::path::PathBuf::from(std::ffi::OsString::from_vec(
            decoded,
        )))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(decoded)
            .ok()
            .map(std::path::PathBuf::from)
    }
}
