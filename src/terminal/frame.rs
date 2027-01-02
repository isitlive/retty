//! Daemon frame consumption, incremental in-place replay, and clipboard baseline tracking.

#[cfg(unix)]
use std::num::NonZeroU16;

use super::TerminalSession;
#[cfg(unix)]
use super::{Backend, DrainBudget, SessionStatus};

#[cfg(unix)]
impl TerminalSession {
    pub(super) fn note_frame_clipboard(&mut self, clipboard: &Option<(u64, String)>) {
        if !self.clipboard_baseline_pending {
            return;
        }
        self.clipboard_baseline_pending = false;
        if let Some((seq, _)) = clipboard {
            self.clipboard_seen = self.clipboard_seen.max(*seq);
        }
    }

    fn sync_session_identity(&mut self, info: &retty_daemon::SessionInfo) -> bool {
        let normalized = info
            .handle
            .as_deref()
            .and_then(|h| crate::handles::normalize_handle(h).ok());
        let handle_changed = normalized.is_some() && self.daemon_handle != normalized;
        let manual_changed = self.daemon_handle_manual != info.handle_manual;
        let agent_changed = self.daemon_agent_active != info.agent_active;
        if handle_changed {
            self.daemon_handle = normalized;
        }
        self.daemon_handle_manual = info.handle_manual;
        self.daemon_agent_active = info.agent_active;
        handle_changed || manual_changed || agent_changed
    }

    pub(super) fn consume_live_frame(&mut self, frame: &retty_daemon::Frame, b: &mut DrainBudget) {
        if frame.session.revision < self.live_revision {
            return;
        }
        if self.scroll == 0 || frame.history_rows == 0 || frame.alternate_screen {
            let diverged = self.live_diverged || self.scroll > 0 || self.displayed_scroll > 0;
            (self.scroll, self.displayed_scroll) = (0, 0);
            if frame.incremental && diverged {
                if let Backend::Daemon(d) = &mut self.backend
                    && d.viewport_pending_offset() != Some(0)
                {
                    d.scroll(0);
                }
                return;
            }
            if let Some(d) = self.daemon() {
                d.invalidate_viewport();
            }
            b.remaining = b
                .remaining
                .saturating_sub(frame.vt.len().max(frame.grid_patch.len()));
            self.apply_frame(frame);
            return;
        }
        if frame.incremental {
            self.live_diverged = true;
        }
        if frame.session.revision >= self.history_revision {
            let added = frame.history_rows.saturating_sub(self.history);
            self.history_revision = frame.session.revision;
            self.history = frame.history_rows;
            self.scroll = self.scroll.saturating_add(added).min(self.history);
            self.displayed_scroll = self
                .displayed_scroll
                .saturating_add(added)
                .min(self.history);
        }
        self.note_frame_clipboard(&frame.clipboard);
        let identity_changed = self.sync_session_identity(&frame.session);
        let t = self.parser.callbacks_mut();
        if identity_changed {
            t.title_revision = t.title_revision.wrapping_add(1);
        }
        (t.bell, t.program) = (frame.bell, frame.program);
        if !(frame.incremental && frame.clipboard.is_none()) {
            t.clipboard.clone_from(&frame.clipboard);
        }
        if !(frame.incremental && frame.shell.is_none()) {
            t.shell = crate::shell::Commands::restore(frame.shell.clone());
        }
    }

    pub(super) fn apply_frame(&mut self, frame: &retty_daemon::Frame) {
        if frame.offset == 0 {
            if frame.session.revision < self.live_revision {
                return;
            }
            self.live_revision = frame.session.revision;
        }
        self.capabilities = frame.session.capabilities;
        self.capabilities.hyperlinks |= !frame.links.is_empty();
        self.capabilities.graphics |= !frame.pictures.is_empty();
        self.note_frame_clipboard(&frame.clipboard);
        let size = frame.session.size;
        let (rows, cols) = (
            NonZeroU16::new(size.rows).unwrap(),
            NonZeroU16::new(size.cols).unwrap(),
        );
        if self.parser.screen().size().1.get() != size.cols {
            self.command_generation = self.command_generation.wrapping_add(1);
        }
        let prev_title = self.parser.callbacks().title.clone();
        let prev_cwd = self.parser.callbacks().cwd.clone();
        let prev_title_rev = self.parser.callbacks().title_revision;
        let prev_clipboard = self.parser.callbacks().clipboard.clone();
        let identity_changed = if frame.offset == 0 {
            self.sync_session_identity(&frame.session)
        } else {
            false
        };
        if !frame.grid_patch.is_empty() {
            if frame.incremental && self.live_diverged {
                if let Backend::Daemon(d) = &mut self.backend
                    && d.viewport_pending_offset() != Some(0)
                {
                    d.scroll(0);
                }
                return;
            }
            match self
                .parser
                .screen_mut()
                .apply_viewport_patch(&frame.grid_patch)
            {
                Ok(inc) => {
                    if !inc {
                        self.live_diverged = frame.offset > 0;
                    }
                }
                Err(_) => {
                    self.live_diverged = true;
                    if let Backend::Daemon(d) = &mut self.backend
                        && d.viewport_pending_offset() != Some(0)
                    {
                        d.scroll(0);
                    }
                    return;
                }
            }
        } else if frame.incremental
            && !self.live_diverged
            && frame.offset == 0
            && self.parser.screen().size() == (rows, cols)
            && self.parser.screen().alternate_screen() == frame.alternate_screen
        {
            self.parser.process(frame.vt.as_bytes());
        } else if frame.incremental {
            self.live_diverged = true;
            if let Backend::Daemon(d) = &mut self.backend
                && d.viewport_pending_offset() != Some(0)
            {
                d.scroll(0);
            }
            return;
        } else {
            self.live_diverged = frame.offset > 0;
            self.parser.reset_for_frame(rows, cols);
            if frame.alternate_screen {
                self.parser.process(b"\x1b[?1049h");
            }
            self.parser.process(frame.vt.as_bytes());
        }
        let (screen, tracker) = self.parser.screen_and_callbacks_mut();
        tracker.links.restore_on(screen, &frame.links);
        self.pictures.remote.clone_from(&frame.pictures);
        let next_title = (!frame.title.is_empty()).then_some(frame.title.as_str());
        if tracker.title.as_deref() != next_title {
            tracker.title = next_title.map(str::to_owned);
        }
        tracker.cwd = if self.remote && !self.hosted_remote {
            frame.cwd.clone()
        } else {
            frame.cwd.clone().or_else(|| frame.session.cwd.clone())
        };
        tracker.title_revision =
            if tracker.title != prev_title || tracker.cwd != prev_cwd || identity_changed {
                prev_title_rev.wrapping_add(1)
            } else {
                prev_title_rev
            };
        tracker.clipboard = if frame.incremental && frame.clipboard.is_none() {
            prev_clipboard
        } else {
            frame.clipboard.clone()
        };
        (tracker.bell, tracker.program) = (frame.bell, frame.program);
        if !((frame.incremental || frame.offset > 0) && frame.shell.is_none()) {
            tracker.shell = crate::shell::Commands::restore(frame.shell.clone());
        }
        if frame.session.revision >= self.history_revision {
            (self.history_revision, self.history) = (frame.session.revision, frame.history_rows);
        }
        match &frame.session.status {
            retty_daemon::Status::Running => self.diagnostic = None,
            retty_daemon::Status::Exited { code, signal } => {
                self.diagnostic = Some(crate::diagnostics::ConnectionDiagnostic::process_exit(
                    self.remote,
                    Some(*code),
                    signal.as_deref(),
                ));
                self.status = SessionStatus::Exited(Some(*code));
            }
            retty_daemon::Status::Failed(_) => {
                self.diagnostic = Some(crate::diagnostics::ConnectionDiagnostic::new(
                    crate::diagnostics::ConnectionStage::ProcessExit,
                ));
            }
        }
    }
}

impl TerminalSession {
    /// Zero-syscall cached working directory (OSC 7 if reported, else initial `cwd`).
    pub fn cached_cwd(&self) -> std::path::PathBuf {
        self.parser
            .callbacks()
            .cwd
            .clone()
            .unwrap_or_else(|| self.cwd.clone())
    }

    /// Current working directory: OSC 7 if reported, else (local) shell process cwd.
    pub fn current_cwd(&self) -> Option<std::path::PathBuf> {
        #[cfg(target_os = "linux")]
        if !self.remote
            && self.alive()
            && let Some(cwd) = self.pid.and_then(retty_daemon::process_cwd)
        {
            return Some(cwd);
        }
        if let Some(cwd) = &self.parser.callbacks().cwd {
            return Some(cwd.clone());
        }
        #[cfg(unix)]
        if !self.remote
            && let Some(pid) = self.pid
        {
            return retty_daemon::process_cwd(pid);
        }
        None
    }
}
