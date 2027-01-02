#![forbid(unsafe_code)]

//! Retty's terminal emulation layer, backed by `alacritty_terminal`.

mod callbacks;
mod cell;
mod format;
mod grid_wire;
mod parser;
mod perform;
mod screen;

pub use callbacks::Callbacks;
pub use cell::{Cell, CellRef, Color};
pub use format::IncrementalState;
pub use grid_wire::GridWireState;
pub use parser::Parser;
pub use screen::{
    CursorStyle, MouseProtocolEncoding, MouseProtocolMode, RowCells, Screen, ScrollDelta,
};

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

/// Decodes standard base64 (optional padding, ignores ASCII whitespace).
#[must_use]
pub fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let val = |b: u8| -> Option<u32> {
        Some(match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let cleaned: Vec<u8> = input
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let stripped = cleaned
        .strip_suffix(b"==")
        .or_else(|| cleaned.strip_suffix(b"="))
        .unwrap_or(&cleaned);
    if stripped.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(stripped.len() * 3 / 4);
    for chunk in stripped.chunks(4) {
        let mut acc = 0u32;
        for (i, &b) in chunk.iter().enumerate() {
            acc |= val(b)? << (18 - 6 * i);
        }
        let bytes = [(acc >> 16) as u8, (acc >> 8) as u8, acc as u8];
        out.extend_from_slice(&bytes[..chunk.len().saturating_sub(1)]);
    }
    Some(out)
}

#[cfg(test)]
mod base64_tests {
    use super::decode_base64;

    #[test]
    fn decodes_standard_and_unpadded_base64_and_rejects_invalid() {
        assert_eq!(decode_base64(b"aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
        assert_eq!(decode_base64(b"aGk=").unwrap(), b"hi");
        assert_eq!(decode_base64(b"aGk=\n").unwrap(), b"hi");
        assert_eq!(decode_base64(b"aGk").unwrap(), b"hi");
        assert_eq!(decode_base64(b"").unwrap(), b"");
        assert_eq!(decode_base64(b"aGVs\r\n bG8=").unwrap(), b"hello");
        assert_eq!(decode_base64(b"5Lit5paH").unwrap(), "中文".as_bytes());
        assert!(decode_base64(b"a*b=").is_none());
        assert!(decode_base64(b"a").is_none());
    }
}
