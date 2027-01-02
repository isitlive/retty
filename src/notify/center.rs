//! In-memory notification center retaining recent alerts beyond the transient floating HUD.
//!
//! `NotifyCore` owns edge-triggered alerting, cooldowns, and the 3-card floating HUD window;
//! `NotificationCenter` archives every emitted alert so bursts (>3) and expired cards are never
//! silently lost when inspecting the Overview or jumping to the next terminal.

use std::time::Instant;

#[cfg(any(test, feature = "tooling"))]
use crate::core::notify::AlertItem;
use crate::core::notify::{AlertKind, AlertTarget, BoardAlertReason, NotifyAlert, NotifyAlertKind};

pub const MAX_NOTIFICATION_HISTORY: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationRecord {
    pub id: u64,
    pub target: AlertTarget,
    /// Backing terminal session ID for `AlertTarget::Session` records (0 for board records).
    pub session_id: usize,
    pub page_id: String,
    pub machine_name: String,
    pub tab_title: String,
    pub kind: AlertKind,
    pub unified_kind: NotifyAlertKind,
    pub board_reason: Option<BoardAlertReason>,
    pub human_unread: usize,
    pub unpicked_count: usize,
    pub received_at: Instant,
    pub unread: bool,
}

#[derive(Default)]
pub struct NotificationCenter {
    records: Vec<NotificationRecord>,
    last_recorded_id: u64,
}

impl NotificationCenter {
    pub fn records(&self) -> &[NotificationRecord] {
        &self.records
    }

    #[cfg(test)]
    pub fn unread_count(&self) -> usize {
        self.records.iter().filter(|r| r.unread).count()
    }

    /// Unread archived notifications not currently visible in the HUD.
    #[cfg(test)]
    pub fn hidden_unread<'a>(
        &'a self,
        visible_alerts: &'a [AlertItem],
    ) -> impl Iterator<Item = &'a NotificationRecord> {
        self.records
            .iter()
            .filter(move |r| r.unread && !visible_alerts.iter().any(|a| a.id == r.id))
    }

    #[cfg(test)]
    pub fn hidden_unread_count(&self, visible_alerts: &[AlertItem]) -> usize {
        self.hidden_unread(visible_alerts).count()
    }

    /// Unread archived notifications not currently visible in the unified HUD.
    pub fn hidden_unread_unified<'a>(
        &'a self,
        visible_alerts: &'a [NotifyAlert],
    ) -> impl Iterator<Item = &'a NotificationRecord> {
        self.records
            .iter()
            .filter(move |r| r.unread && !visible_alerts.iter().any(|a| a.id == r.id))
    }

    pub fn hidden_unread_unified_count(&self, visible_alerts: &[NotifyAlert]) -> usize {
        self.hidden_unread_unified(visible_alerts).count()
    }

    pub fn find(&self, id: u64) -> Option<&NotificationRecord> {
        self.records.iter().find(|r| r.id == id)
    }

    /// Ingests newly emitted session alerts (monotonic IDs) in chronological order, newest first.
    #[cfg(any(test, feature = "tooling"))]
    pub fn record_alerts(&mut self, alerts: &[AlertItem], now: Instant) -> bool {
        let unified: Vec<NotifyAlert> = alerts
            .iter()
            .map(|item| NotifyAlert {
                id: item.id,
                target: item.target(),
                page_id: item.page_id.clone(),
                machine_name: item.machine_name.clone(),
                title: item.tab_title.clone(),
                kind: NotifyAlertKind::from(item.kind),
                board_reason: None,
                human_unread: 0,
                unpicked_count: 0,
                created_at: item.created_at,
                expires_at: item.expires_at,
            })
            .collect();
        self.record_unified_alerts(&unified, now)
    }

    /// Ingests newly emitted unified session + board alerts in chronological order, newest first.
    pub fn record_unified_alerts(&mut self, alerts: &[NotifyAlert], now: Instant) -> bool {
        let mut fresh: Vec<&NotifyAlert> = alerts
            .iter()
            .filter(|item| item.id > self.last_recorded_id)
            .collect();
        if fresh.is_empty() {
            return false;
        }
        fresh.sort_by_key(|item| item.id);
        for item in fresh {
            self.last_recorded_id = self.last_recorded_id.max(item.id);
            let single_line_title = item
                .title
                .lines()
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned();
            // Keep one live unread entry per target+kind so repeated status flips stay tidy
            // while preserving distinct older history once read.
            if let Some(pos) = self
                .records
                .iter()
                .position(|r| r.unread && r.target == item.target && r.unified_kind == item.kind)
            {
                self.records.remove(pos);
            }
            let session_id = match item.target {
                AlertTarget::Session(sid) => sid,
                AlertTarget::Board { .. } => 0,
            };
            self.records.insert(
                0,
                NotificationRecord {
                    id: item.id,
                    target: item.target.clone(),
                    session_id,
                    page_id: item.page_id.clone(),
                    machine_name: item.machine_name.clone(),
                    tab_title: single_line_title,
                    kind: item.kind.chime_kind(),
                    unified_kind: item.kind,
                    board_reason: item.board_reason,
                    human_unread: item.human_unread,
                    unpicked_count: item.unpicked_count,
                    received_at: now,
                    unread: true,
                },
            );
        }
        if self.records.len() > MAX_NOTIFICATION_HISTORY {
            self.records.truncate(MAX_NOTIFICATION_HISTORY);
        }
        true
    }

    pub fn mark_read(&mut self, id: u64) -> bool {
        let mut changed = false;
        for record in &mut self.records {
            if record.id == id && record.unread {
                record.unread = false;
                changed = true;
            }
        }
        changed
    }

    pub fn mark_session_read(&mut self, session_id: usize) -> bool {
        let mut changed = false;
        for record in &mut self.records {
            if record.target == AlertTarget::Session(session_id) && record.unread {
                record.unread = false;
                changed = true;
            }
        }
        changed
    }

    pub fn mark_board_read(&mut self, page_id: &str) -> bool {
        let mut changed = false;
        for record in &mut self.records {
            if matches!(&record.target, AlertTarget::Board { page_id: pid } if pid == page_id)
                && record.unread
            {
                record.unread = false;
                changed = true;
            }
        }
        changed
    }

    #[cfg(test)]
    pub fn mark_all_read(&mut self) -> bool {
        let mut changed = false;
        for record in &mut self.records {
            if record.unread {
                record.unread = false;
                changed = true;
            }
        }
        changed
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    pub fn remove_session(&mut self, session_id: usize) -> bool {
        let before = self.records.len();
        self.records
            .retain(|r| r.target != AlertTarget::Session(session_id));
        self.records.len() != before
    }

    pub fn remove_board(&mut self, page_id: &str) -> bool {
        let before = self.records.len();
        self.records.retain(
            |r| !matches!(&r.target, AlertTarget::Board { page_id: pid } if pid == page_id),
        );
        self.records.len() != before
    }

    /// Retains only live terminal session records; never drops `AlertTarget::Board` records.
    pub fn retain_sessions(&mut self, alive: impl Fn(usize) -> bool) -> bool {
        let before = self.records.len();
        self.records.retain(|r| match r.target {
            AlertTarget::Session(sid) => alive(sid),
            AlertTarget::Board { .. } => true,
        });
        self.records.len() != before
    }

    /// Retains only board records whose workspace page still exists.
    pub fn retain_boards(&mut self, exists: impl Fn(&str) -> bool) -> bool {
        let before = self.records.len();
        self.records.retain(|r| match &r.target {
            AlertTarget::Board { page_id } => exists(page_id),
            AlertTarget::Session(_) => true,
        });
        self.records.len() != before
    }

    #[cfg(test)]
    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.records.len();
        self.records.retain(|r| r.id != id);
        self.records.len() != before
    }

    #[cfg(test)]
    pub fn clear(&mut self) -> bool {
        if self.records.is_empty() {
            return false;
        }
        self.records.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(id: u64, session_id: usize, kind: AlertKind) -> AlertItem {
        AlertItem {
            id,
            session_id,
            page_id: "page-1".into(),
            machine_name: "gpu".into(),
            tab_title: format!("tab-{session_id}\n/home/hw/project"),
            kind,
            created_at: id as f64,
            expires_at: id as f64 + 6.0,
        }
    }

    #[test]
    fn retains_burst_beyond_hud_limit_and_tracks_hidden_unread() {
        let now = Instant::now();
        let mut center = NotificationCenter::default();
        for i in 1..=5u64 {
            center.record_alerts(&[alert(i, i as usize, AlertKind::Done)], now);
        }
        assert_eq!(center.records().len(), 5);
        assert_eq!(center.unread_count(), 5);
        // Subtitle newlines stripped to clean single-line tab title.
        assert_eq!(center.records()[0].tab_title, "tab-5");

        // Suppose only the 3 newest are visible on HUD -> 2 hidden unread.
        let visible = vec![
            alert(5, 5, AlertKind::Done),
            alert(4, 4, AlertKind::Done),
            alert(3, 3, AlertKind::Done),
        ];
        assert_eq!(center.hidden_unread_count(&visible), 2);

        assert!(center.mark_session_read(2));
        assert_eq!(center.unread_count(), 4);
        assert_eq!(center.hidden_unread_count(&visible), 1);

        assert!(center.mark_all_read());
        assert_eq!(center.unread_count(), 0);
        assert_eq!(center.records().len(), 5);

        assert!(center.remove(3));
        assert_eq!(center.records().len(), 4);
        assert!(center.remove_session(2));
        assert_eq!(center.records().len(), 3);
        assert!(!center.remove_session(2));
        assert!(center.clear());
        assert!(center.records().is_empty());
    }
}
