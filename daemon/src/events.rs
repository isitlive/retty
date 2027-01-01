//! Terminal requests that `retty-vt` reports through callbacks: title, OSC 7 cwd, OSC 52,
//! OSC 133 command boundaries, bell.
use std::path::PathBuf;

/// Larger OSC 52 writes are ignored: every frame repeats the latest one.
pub(crate) const CLIPBOARD_LIMIT: usize = 1024 * 1024;

#[derive(Default)]
pub(crate) struct Events {
    pub(crate) graphics: crate::graphics::Graphics,
    pub(crate) links: crate::hyperlinks::Links,
    pub(crate) replies: crate::queries::Replies,
    pub(crate) title: String,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) clipboard: Option<(u64, String)>,
    pub(crate) bell: u64,
    pub(crate) program: crate::program::Reports,
    pub(crate) shell: crate::shell::Commands,
}

impl retty_vt::Callbacks for Events {
    fn audible_bell(&mut self, _: &mut retty_vt::Screen) {
        self.bell += 1;
    }

    fn set_window_title(&mut self, _: &mut retty_vt::Screen, title: &[u8]) {
        self.title = String::from_utf8_lossy(title).into_owned();
    }

    fn copy_to_clipboard(&mut self, _: &mut retty_vt::Screen, _ty: &[u8], data: &[u8]) {
        let Some(bytes) = base64_decode(data) else {
            return;
        };
        if bytes.is_empty() || bytes.len() > CLIPBOARD_LIMIT {
            return;
        }
        let seq = self.clipboard.as_ref().map_or(0, |(seq, _)| *seq) + 1;
        self.clipboard = Some((seq, String::from_utf8_lossy(&bytes).into_owned()));
    }

    fn paste_from_clipboard(&mut self, _: &mut retty_vt::Screen, _ty: &[u8]) {
        // Clipboard reads are deliberately never answered.
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut retty_vt::Screen,
        a: Option<u8>,
        b: Option<u8>,
        params: &[&[u16]],
        op: char,
    ) {
        self.replies.csi(screen, a, b, params, op);
    }

    fn unhandled_dcs(&mut self, screen: &mut retty_vt::Screen, kind: u8, data: &[u8]) {
        self.replies.dcs(screen, kind, data);
    }

    fn on_scroll(&mut self, alternate_screen: bool) {
        self.shell.scroll(alternate_screen);
        self.graphics.scroll(alternate_screen, 1);
    }

    fn clear_display(&mut self, alternate: bool) {
        self.graphics.clear(alternate);
    }

    fn kitty_graphics(&mut self, screen: &mut retty_vt::Screen, data: &[u8]) {
        self.graphics.kitty(screen, data, &mut self.replies);
    }

    fn sixel(&mut self, screen: &mut retty_vt::Screen, params: &[u16], data: &[u8]) {
        self.graphics.sixel(screen, params, data);
    }

    fn osc_cancelled(&mut self, screen: &mut retty_vt::Screen) {
        self.links.cancel(screen);
    }

    fn unhandled_osc(&mut self, screen: &mut retty_vt::Screen, params: &[&[u8]]) {
        self.graphics.osc(screen, params);
        self.links.osc(screen, params);
        self.replies.osc(params);
        self.program.osc(params);
        if self.program.take_query() {
            self.replies.status(crate::program::REPLY);
        }
        self.shell.osc(screen, params);
        if retty_vt::is_osc_notification(params) {
            self.bell += 1;
        }
        if let [b"7", rest @ ..] = params
            && let Some(path) = retty_vt::osc7_path(&rest.join(&b';'))
        {
            self.cwd = Some(path);
        }
    }
}

/// Standard alphabet; padding optional; ignores ASCII whitespace; `None` on invalid bytes.
pub(crate) fn base64_decode(input: &[u8]) -> Option<Vec<u8>> {
    retty_vt::decode_base64(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use retty_vt::Parser;

    #[test]
    fn decoders() {
        assert_eq!(base64_decode(b"aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
        assert_eq!(base64_decode(b"aGk=").unwrap(), b"hi");
        assert_eq!(base64_decode(b"aGk=\n").unwrap(), b"hi");
        assert_eq!(base64_decode(b"aGk").unwrap(), b"hi");
        assert_eq!(base64_decode(b"").unwrap(), b"");
        assert_eq!(base64_decode(b"aGVs\r\n bG8=").unwrap(), b"hello");
        assert_eq!(
            base64_decode("5L2g5aW9".as_bytes()).unwrap(),
            "你好".as_bytes()
        );
        assert!(base64_decode(b"a*b=").is_none());

        assert_eq!(
            retty_vt::osc7_path(b"file://host/tmp/a%20b").unwrap(),
            PathBuf::from("/tmp/a b")
        );
        assert_eq!(
            retty_vt::osc7_path(b"file:///x/%e4%bd%a0").unwrap(),
            PathBuf::from("/x/你")
        );
        assert_eq!(
            retty_vt::osc7_path(b"file:///bad%zz%2").unwrap(),
            PathBuf::from("/bad%zz%2")
        );
        assert_eq!(
            retty_vt::osc7_path(b"/plain").unwrap(),
            PathBuf::from("/plain")
        );
        assert!(retty_vt::osc7_path(b"file://hostonly").is_none());
        assert!(retty_vt::osc7_path(b"relative").is_none());
    }

    #[test]
    fn callbacks_record_requests() {
        let mut parser = Parser::new_with_callbacks(
            5.try_into().unwrap(),
            20.try_into().unwrap(),
            0,
            Events::default(),
        );
        parser.process(b"\x1b]7;file://h/tmp/a%20b;c\x07x\x07\x07");
        parser.process(b"\x1b]52;c;aGVsbG8=\x07\x1b]52;c;d29ybGQ=\x1b\\");
        parser.process(b"\x1b]52;c;\x07");
        parser.process(b"\x1b]2;T\x07");
        let events = parser.callbacks();
        assert_eq!(events.cwd.as_deref(), Some("/tmp/a b;c".as_ref()));
        assert_eq!(events.clipboard, Some((2, "world".into())));
        parser.process(b"\x1b]52;c;aGVs\n bG8=\x07");
        assert_eq!(parser.callbacks().clipboard, Some((3, "hello".into())));
        let events = parser.callbacks();
        assert_eq!(events.bell, 2, "BEL that ends an OSC is not a bell");
        assert_eq!(events.title, "T");

        // OSC 9;4 progress updates `program` state without incrementing `bell`.
        parser.process(b"\x1b]9;4;4;0\x1b\\");
        assert_eq!(
            parser.callbacks().program.current().map(|(_, s)| s),
            Some(crate::program::State::Blocked)
        );
        assert_eq!(parser.callbacks().bell, 2);

        // Standard terminal notification sequences (`OSC 9`, `OSC 777`, `OSC 99`) count as attention.
        parser.process(b"\x1b]9;Approval needed\x07");
        parser.process(b"\x1b]777;notify;Agent;Done\x1b\\");
        // Kitty intermediate chunk (`d=0`) and capability query (`p=?`) do not ring; final chunk does.
        parser.process(b"\x1b]99;i=1:p=?;\x1b\\");
        parser.process(b"\x1b]99;i=1:d=0:p=title;Title\x1b\\");
        parser.process(b"\x1b]99;i=1:d=1:p=body;Body\x1b\\");
        assert_eq!(parser.callbacks().bell, 5);
    }

    #[test]
    fn callbacks_record_shell_commands_and_ignore_clipboard_reads() {
        let mut parser = Parser::new_with_callbacks(
            5.try_into().unwrap(),
            20.try_into().unwrap(),
            10,
            Events::default(),
        );
        parser.process(b"\x1b]52;c;?\x07");
        assert!(parser.callbacks_mut().replies.take().is_empty());
        parser.process(
            b"\x1b]133;A\x07prompt$ \x1b]133;B\x07secret\r\n\x1b]133;C\x07ok\r\n\x1b]133;D;17\x07",
        );
        let state = parser.callbacks().shell.state().unwrap();
        assert_eq!(state.commands.len(), 1);
        let command = state.commands[0];
        assert_eq!(
            command.prompt,
            crate::shell::Position { line: 0, column: 0 }
        );
        assert_eq!(command.exit_code, Some(17));
        assert_eq!(
            command.end,
            Some(crate::shell::Position { line: 2, column: 0 })
        );
        assert!(!serde_json::to_string(&state).unwrap().contains("secret"));
    }

    #[test]
    fn osc_7501_query_replies_in_fifo_order_before_da1_and_rate_limits() {
        let mut p = Parser::new_with_callbacks(
            5.try_into().unwrap(),
            20.try_into().unwrap(),
            0,
            Events::default(),
        );
        // Single-chunk DA1-fenced probe (BEL terminator): OSC 7501 reply must precede DA1.
        crate::queries::Replies::process(&mut p, b"\x1b[>0q\x1b[?u\x1b]7501;?\x07\x1b[c", |e| {
            &mut e.replies
        });
        let mut expected =
            format!("\x1bP>|retty {}\x1b\\\x1b[?0u", env!("CARGO_PKG_VERSION")).into_bytes();
        expected.extend_from_slice(crate::program::REPLY);
        expected.extend_from_slice(b"\x1b[?1;0c");
        assert_eq!(p.callbacks_mut().replies.take(), expected);

        // Duplicate queries in the same chunk obey the 250ms rate limit and still precede DA1.
        let mut dup = Parser::new_with_callbacks(
            5.try_into().unwrap(),
            20.try_into().unwrap(),
            0,
            Events::default(),
        );
        crate::queries::Replies::process(
            &mut dup,
            b"\x1b]7501;?\x07\x1b]7501;?\x1b\\\x1b[c",
            |e| &mut e.replies,
        );
        let mut once = crate::program::REPLY.to_vec();
        once.extend_from_slice(b"\x1b[?1;0c");
        assert_eq!(dup.callbacks_mut().replies.take(), once);

        // Split-chunk BEL and ST probes preserve FIFO order across chunk boundaries.
        for (first, second) in [
            (&b"\x1b[>0q\x1b[?u\x1b]7501;"[..], &b"?\x07\x1b[c"[..]),
            (&b"\x1b[>0q\x1b[?u\x1b]7501;?\x1b"[..], &b"\\\x1b[c"[..]),
        ] {
            let mut split = Parser::new_with_callbacks(
                5.try_into().unwrap(),
                20.try_into().unwrap(),
                0,
                Events::default(),
            );
            crate::queries::Replies::process(&mut split, first, |e| &mut e.replies);
            let mut combined = split.callbacks_mut().replies.take();
            crate::queries::Replies::process(&mut split, second, |e| &mut e.replies);
            combined.extend_from_slice(&split.callbacks_mut().replies.take());
            assert_eq!(combined, expected);
        }

        // 8192-byte reply buffer cap is respected even when an inline 7501 query fires.
        let mut capped = Parser::new_with_callbacks(
            5.try_into().unwrap(),
            20.try_into().unwrap(),
            0,
            Events::default(),
        );
        let pad = vec![b'x'; 8180];
        capped.callbacks_mut().replies.status(&pad);
        crate::queries::Replies::process(&mut capped, b"\x1b]7501;?\x07", |e| &mut e.replies);
        let out = capped.callbacks_mut().replies.take();
        assert_eq!(out.len(), 8180);
    }
}
