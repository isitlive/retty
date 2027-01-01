//! Receive files over the existing machine tunnel, independently of terminal
//! input and the current work page. A host streams at most one file at a time.
mod changes;
mod disk;
mod launch;
mod outgoing;
pub use outgoing::{Delivery, Dispatch, SendDraft};

use changes::{Change, Changes};

use crate::terminal::{SharedWaker, wake};
use retty_daemon::{Client, ShutdownHandle, Transfer, TransferId};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub const AUTO_BYTES: u64 = 128 * 1024 * 1024;
pub const PAGE_SIZE: usize = 40;
const AUTO_TOTAL: u64 = 1024 * 1024 * 1024;
pub(super) const SMALL_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct StagingPull {
    pub id: u64,
    pub machine: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub(crate) enum DirSource {
    Daemon(PathBuf),
    Local,
}

#[derive(Clone, Debug)]
pub struct RemoteBrowser {
    pub host: String,
    pub path: PathBuf,
    pub parent: Option<PathBuf>,
    pub entries: Vec<retty_daemon::DirEntryInfo>,
    pub selected: HashSet<PathBuf>,
    pub filter: rune::TextEdit,
    pub loading: bool,
    pub error: Option<String>,
    pub request_id: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InboxNotificationSummary {
    pub unread_received: usize,
    pub failed_downloads: usize,
    pub failed_uploads: usize,
    pub pending_decisions: usize,
    /// Still listed in the tray, but do not need a decision in the top bar.
    paused_or_offline: usize,
}

impl InboxNotificationSummary {
    pub fn incoming_badge_count(&self) -> usize {
        self.unread_received + self.failed_downloads + self.pending_decisions
    }

    pub fn total(&self) -> usize {
        self.incoming_badge_count() + self.failed_uploads + self.paused_or_offline
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransferSummary {
    pub downloading: usize,
    pub uploading: usize,
    pub staging: usize,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub speed: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub file: Transfer,
    pub host: String,
    pub machine: String,
    pub received_at: Option<u64>,
}

impl Record {
    /// Receipts retain the machine name recorded at the time of transfer.
    /// Only translate the default local label, never a remote user's alias.
    pub fn sender_name(&self, messages: &rune_i18n::I18n) -> &str {
        if self.host == "local" {
            crate::i18n::default_label(&self.machine, messages, "machine.local")
        } else {
            &self.machine
        }
    }

    fn dir(&self, root: &Path) -> PathBuf {
        root.join(self.file.id.to_string())
    }
    pub fn path(&self, root: &Path) -> PathBuf {
        self.dir(root).join("files").join(&self.file.name)
    }
    pub fn age(&self) -> String {
        let Some(t) = self.received_at else {
            return String::new();
        };
        match disk::now().saturating_sub(t) {
            0..60 => tr!("time.now").into(),
            s @ 60..3600 => tr!("time.minutes", count = s / 60),
            s @ 3600..86400 => plural!("time.hours", s / 3600),
            s => plural!("time.days", s / 86400),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Offline,
    Waiting,
    Queued,
    Receiving(u64),
    Paused(u64),
    Failed(String),
    Received,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClearRequest {
    Received(Vec<TransferId>),
    Pending(Vec<TransferId>),
}

impl ClearRequest {
    pub fn len(&self) -> usize {
        match self {
            Self::Received(ids) | Self::Pending(ids) => ids.len(),
        }
    }
}

pub struct Entry {
    pub record: Record,
    pub phase: Phase,
    pub unread: bool,
}

#[derive(Default)]
struct Stop {
    cancelled: AtomicBool,
    stream: Mutex<Option<ShutdownHandle>>,
}

impl Stop {
    fn active(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire)
    }

    fn check(&self) -> io::Result<()> {
        if self.active() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr!("inbox.paused"),
            ))
        }
    }

    fn register(&self, handle: ShutdownHandle) -> io::Result<()> {
        let mut stream = self.stream.lock().unwrap();
        self.check()?;
        *stream = Some(handle);
        Ok(())
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(stream) = self.stream.lock().unwrap().take() {
            let _ = stream.shutdown();
        }
    }
}

#[derive(Default)]
struct Speed {
    // Record deltas only. The first report can include gigabytes from a
    // previous download and must not count toward this connection's rate.
    last: Option<(Instant, u64)>,
    bytes_per_second: Option<u64>,
}

impl Speed {
    fn record(&mut self, now: Instant, bytes: u64) {
        let (start, previous) = *self.last.get_or_insert((now, bytes));
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= Duration::from_millis(500) {
            let measured = (bytes.saturating_sub(previous) as f64 / elapsed.as_secs_f64()) as u64;
            self.bytes_per_second = Some(
                self.bytes_per_second
                    .map_or(measured, |old| (old + measured) / 2),
            );
            self.last = Some((now, bytes));
        }
    }
}

struct Download {
    id: TransferId,
    stop: Arc<Stop>,
    speed: Speed,
}

struct Source {
    socket: PathBuf,
    machine: String,
    stop: Arc<Stop>,
    active: Option<Download>,
    listed: HashSet<TransferId>,
    confirming: HashSet<TransferId>,
}

impl Drop for Source {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(download) = &self.active {
            download.stop.cancel();
        }
    }
}

// One queued update per download even if the window has been asleep for hours.
type LatestProgress = Arc<Mutex<Option<u64>>>;

enum Event {
    Sent(TransferId, Result<String, String>),
    SendProgress(TransferId, u64, Option<u64>),
    SentBatch {
        failed: usize,
    },
    DirListed {
        request_id: u64,
        host: String,
        result: Result<retty_daemon::DirListing, String>,
    },
    ExportedMany {
        count: usize,
        failed: usize,
        folder: PathBuf,
    },
    Offers(Vec<Transfer>),
    Offline(String),
    Progress(TransferId, LatestProgress),
    Complete(TransferId, io::Result<Record>),
    Missing(TransferId),
    Unconfirmed(TransferId, String),
    Removed {
        id: TransferId,
        partial: bool,
        result: io::Result<()>,
    },
    RemovedMany {
        removed: Vec<(TransferId, bool)>,
        failed: Vec<(TransferId, String)>,
    },
    Exported(TransferId, PathBuf),
    AutoExported(PathBuf),
    PathReady(TransferId, rune::PathAction),
    Notice(String),
}

#[derive(Clone)]
struct Sender {
    tx: mpsc::Sender<(String, Arc<Stop>, Event)>,
    host: String,
    stop: Arc<Stop>,
    waker: SharedWaker,
    progress_visible: Arc<AtomicBool>,
}

impl Sender {
    // A lost reply is safe to retry: Received is idempotent. Recheck the
    // receipt before every delayed attempt because the desktop copy may
    // have been edited or moved since the original verified write.
    fn confirm(&self, socket: &Path, root: &Path, record: &Record, fresh: bool) {
        let mut delays = [0, 250, 750].into_iter();
        while let Some(delay) = delays.next() {
            if delay > 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            if !self.stop.active() {
                return;
            }
            if (!fresh || delay > 0)
                && let Err(e) = disk::verify(root, record)
            {
                if e.kind() == io::ErrorKind::NotFound {
                    self.emit(Event::Missing(record.file.id));
                } else {
                    self.emit(Event::Notice(tr!(
                        "inbox.verifyFailed",
                        name = record.file.name,
                        error = e
                    )));
                }
                return;
            }
            match Client::connect(socket).and_then(|mut c| c.received(&record.file)) {
                Ok(()) => return,
                Err(e) if delays.len() == 0 || e.kind() == io::ErrorKind::InvalidData => {
                    self.emit(Event::Unconfirmed(record.file.id, e.to_string()));
                    return;
                }
                Err(_) => {}
            }
        }
    }

    fn progress(&self, id: TransferId, latest: &LatestProgress, bytes: u64) {
        if latest.lock().unwrap().replace(bytes).is_none() {
            self.emit(Event::Progress(id, latest.clone()));
        }
    }

    fn emit(&self, event: Event) {
        let progress = matches!(event, Event::Progress(..));
        if self
            .tx
            .send((self.host.clone(), self.stop.clone(), event))
            .is_ok()
            && (!progress || self.progress_visible.load(Ordering::Relaxed))
        {
            wake(&self.waker);
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub enum Filter {
    All,
    Unread,
    Pending,
    Sent,
}

/// A retry can turn a failed download into an unread receipt with the same id.
/// Only acknowledge the notification the user actually saw.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FileNotice {
    Received(TransferId),
    DownloadFailed(TransferId),
    UploadFailed(TransferId),
}

struct Catalog {
    sent: Vec<Dispatch>,
    sent_blocked: bool,
    entries: Vec<Entry>,
    paused: HashMap<TransferId, u64>,
}

impl Catalog {
    fn read(root: &Path) -> Self {
        let mut paused = HashMap::new();
        let entries = disk::list(root)
            .into_iter()
            .map(|record| {
                let received = record.received_at.is_some();
                let unread = received && !record.dir(root).join("read").exists();
                if !received && let Some(n) = disk::paused(root, &record) {
                    paused.insert(record.file.id, n);
                }
                Entry {
                    record,
                    unread,
                    phase: if received {
                        Phase::Received
                    } else {
                        Phase::Offline
                    },
                }
            })
            .collect();
        let (sent, sent_blocked) = outgoing::load(root);
        Self {
            entries,
            paused,
            sent,
            sent_blocked,
        }
    }
}

pub struct Inbox {
    loading: Option<mpsc::Receiver<Catalog>>,
    pub root: PathBuf,
    pub entries: Vec<Entry>,
    pub sent: Vec<Dispatch>,
    pub(super) sent_blocked: bool,
    pub confirmation: Option<String>,
    pub confirm_remove: Option<TransferId>,
    pub confirm_clear: Option<ClearRequest>,
    removing: HashSet<TransferId>,
    paused: HashMap<TransferId, u64>,
    acknowledged_failures: HashSet<FileNotice>,
    /// Rows that entered the viewport during this visit to transfer history.
    viewed: HashSet<FileNotice>,
    changes: Option<Changes>,
    pub filter: Filter,
    /// Optional machine filter applied across both received and sent transfer histories.
    pub machine_filter: Option<String>,
    pub search_open: bool,
    pub fetch_open: bool,
    pub path_open: bool,
    pub file_picker_id: u64,
    pub drop_host: Option<String>,
    pub fetch_path: rune::TextEdit,
    pub fetch_host: Option<String>,
    pub fetch_error: Option<String>,
    pub send_draft: Option<SendDraft>,
    pub drop_hover: bool,
    pub selected: HashSet<TransferId>,
    pub staging_pulls: Vec<StagingPull>,
    next_staging_id: u64,
    pub browser: Option<RemoteBrowser>,
    next_browse_id: u64,
    pub auto_save_dir: Option<PathBuf>,
    pub actions: Option<TransferId>,
    pub query: rune::TextEdit,
    pub limit: usize,
    sources: HashMap<String, Source>,
    schedule: bool,
    auto: bool,
    pending_chime: Option<crate::core::notify::AlertKind>,
    newly_offered: Vec<TransferId>,
    tx: mpsc::Sender<(String, Arc<Stop>, Event)>,
    rx: mpsc::Receiver<(String, Arc<Stop>, Event)>,
    waker: SharedWaker,
    progress_visible: Arc<AtomicBool>,
}

impl Inbox {
    pub fn new(root: PathBuf, waker: SharedWaker) -> Self {
        let (tx, rx) = mpsc::channel();
        let loading = (!root.as_os_str().is_empty()).then(|| {
            let (done, result) = mpsc::channel();
            let path = root.clone();
            let waker = waker.clone();
            std::thread::spawn(move || {
                if done.send(Catalog::read(&path)).is_ok() {
                    wake(&waker);
                }
            });
            result
        });
        Self {
            root,
            waker,
            progress_visible: Arc::default(),
            entries: Vec::new(),
            sent: Vec::new(),
            sent_blocked: false,
            confirmation: None,
            loading,
            tx,
            rx,
            sources: HashMap::new(),
            schedule: false,
            auto: false,
            pending_chime: None,
            newly_offered: Vec::new(),
            confirm_remove: None,
            confirm_clear: None,
            paused: HashMap::new(),
            acknowledged_failures: HashSet::new(),
            viewed: HashSet::new(),
            removing: HashSet::new(),
            changes: None,
            filter: Filter::All,
            machine_filter: None,
            search_open: false,
            fetch_open: false,
            path_open: false,
            file_picker_id: 0,
            drop_host: None,
            fetch_path: rune::TextEdit::new(""),
            fetch_host: None,
            fetch_error: None,
            send_draft: None,
            drop_hover: false,
            selected: HashSet::new(),
            staging_pulls: Vec::new(),
            next_staging_id: 1,
            browser: None,
            next_browse_id: 1,
            auto_save_dir: None,
            actions: None,
            query: rune::TextEdit::new(""),
            limit: PAGE_SIZE,
        }
    }

    pub fn set_visible(&self, visible: bool) {
        self.progress_visible.store(
            visible && matches!(self.filter, Filter::All | Filter::Pending),
            Ordering::Relaxed,
        );
    }

    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }

    pub fn select(&mut self, filter: Filter) {
        if self.filter != filter {
            // Changing direction leaves the current history. Narrowing the
            // same list (e.g. to unread) must not empty it under the user.
            let incoming = |f| matches!(f, Filter::All | Filter::Unread);
            if incoming(self.filter) != incoming(filter) {
                self.finish_history_visit();
            } else {
                self.viewed.clear();
            }
        }
        self.filter = filter;
        self.actions = None;
        self.clear_confirmations();
        self.limit = PAGE_SIZE;
    }

    pub fn select_machine_filter(&mut self, machine_key: Option<String>) {
        if self.machine_filter != machine_key {
            self.viewed.clear();
        }
        self.machine_filter = machine_key;
        self.actions = None;
        self.clear_confirmations();
        self.limit = PAGE_SIZE;
    }

    pub fn toggle_machine_filter(&mut self, machine_key: String) {
        if self.machine_filter.as_deref() == Some(machine_key.as_str()) {
            self.select_machine_filter(None);
        } else {
            self.select_machine_filter(Some(machine_key));
        }
    }

    pub fn machine_key(host: &str, machine: &str) -> String {
        let host = host.trim();
        if !host.is_empty() {
            host.to_owned()
        } else {
            format!("name:{}", machine.trim().to_lowercase())
        }
    }

    pub(super) fn matches_machine_filter(&self, host: &str, machine: &str) -> bool {
        let Some(filter) = self.machine_filter.as_deref() else {
            return true;
        };
        if Self::machine_key(host, machine) == filter {
            return true;
        }
        // Legacy sent receipts saved without `host` still carry the machine label.
        host.trim().is_empty() && filter.eq_ignore_ascii_case(machine.trim())
    }

    /// Distinct machines present across both received and sent transfer histories,
    /// ordered deterministically (Local first, configured machine order, then historical).
    pub fn transfer_machines(
        &self,
        config: &crate::config::AppConfig,
        messages: &rune_i18n::I18n,
    ) -> Vec<(String, String)> {
        let mut labels: HashMap<String, String> = HashMap::new();
        for entry in &self.entries {
            let key = Self::machine_key(&entry.record.host, &entry.record.machine);
            labels.entry(key).or_insert_with(|| {
                config
                    .machine(&entry.record.host)
                    .map(|m| m.display_name(messages).to_owned())
                    .unwrap_or_else(|| entry.record.sender_name(messages).to_owned())
            });
        }
        for item in &self.sent {
            let key = Self::machine_key(&item.host, &item.machine);
            labels.entry(key).or_insert_with(|| {
                config
                    .machine(&item.host)
                    .map(|m| m.display_name(messages).to_owned())
                    .unwrap_or_else(|| {
                        if item.host == "local" {
                            crate::i18n::default_label(&item.machine, messages, "machine.local")
                                .to_owned()
                        } else {
                            item.machine.clone()
                        }
                    })
            });
        }
        if let Some(active) = &self.machine_filter {
            labels.entry(active.clone()).or_insert_with(|| {
                config
                    .machine(active)
                    .map(|m| m.display_name(messages).to_owned())
                    .unwrap_or_else(|| active.strip_prefix("name:").unwrap_or(active).to_owned())
            });
        }

        let mut out = Vec::with_capacity(labels.len());
        if let Some(label) = labels.remove("local") {
            out.push(("local".to_owned(), label));
        }
        for machine in &config.machines {
            if let Some(label) = labels.remove(&machine.id) {
                out.push((machine.id.clone(), label));
            }
        }
        let mut rest: Vec<(String, String)> = labels.into_iter().collect();
        rest.sort_by(|a, b| {
            a.1.to_lowercase()
                .cmp(&b.1.to_lowercase())
                .then(a.0.cmp(&b.0))
        });
        out.extend(rest);
        out
    }

    pub fn clear_search(&mut self) {
        self.query = rune::TextEdit::new("");
        self.clear_confirmations();
        self.limit = PAGE_SIZE;
    }

    pub fn confirming(&self) -> bool {
        self.confirm_remove.is_some() || self.confirm_clear.is_some()
    }

    pub fn clear_confirmations(&mut self) {
        self.confirm_remove = None;
        self.confirm_clear = None;
    }

    pub fn matching(&self) -> impl Iterator<Item = &Entry> {
        let query = self.query.text.trim().to_lowercase();
        // Agents return the full UUID. Accept the short prefix displayed
        // beside a receipt too, without matching IDs on one-letter searches.
        let check_id = (4..=36).contains(&query.len())
            && query.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        self.entries.iter().filter(move |entry| {
            (match self.filter {
                Filter::All => true,
                Filter::Unread => entry.unread,
                Filter::Pending => entry.phase != Phase::Received,
                Filter::Sent => false,
            }) && self.matches_machine_filter(&entry.record.host, &entry.record.machine)
                && (query.is_empty()
                    || entry.record.file.name.to_lowercase().contains(&query)
                    || entry
                        .record
                        .sender_name(&crate::i18n::APP)
                        .to_lowercase()
                        .contains(&query)
                    || (check_id && entry.record.file.id.to_string().starts_with(&query)))
        })
    }

    pub(crate) fn queue_chime(&mut self, kind: crate::core::notify::AlertKind) {
        self.pending_chime = self.pending_chime.max(Some(kind));
    }

    pub(crate) fn take_chime(&mut self) -> Option<crate::core::notify::AlertKind> {
        self.pending_chime.take()
    }

    #[cfg(test)]
    pub fn unread(&self) -> usize {
        self.entries.iter().filter(|e| e.unread).count()
    }

    #[cfg(test)]
    pub fn incoming_pending(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.phase != Phase::Received)
            .count()
            + self.staging_pulls.len()
    }

    #[cfg(test)]
    pub fn uploading_count(&self) -> usize {
        self.sent
            .iter()
            .filter(|e| matches!(e.status, Delivery::Sending { .. }))
            .count()
    }

    #[cfg(test)]
    pub fn pending(&self) -> usize {
        self.uploading_count() + self.incoming_pending()
    }

    /// Derived breakdown of file notifications for the header and tray:
    /// - `unread_received`: newly received files already on disk (mark-read safe)
    /// - `failed_downloads` / `failed_uploads`: unacknowledged transfer failures (mark-read clears alert, preserves retry record)
    /// - `pending_decisions`: offers awaiting the user's decision
    pub fn notification_summary(&self) -> InboxNotificationSummary {
        let mut summary = InboxNotificationSummary::default();
        for entry in &self.entries {
            match entry.phase {
                Phase::Waiting => summary.pending_decisions += 1,
                Phase::Offline | Phase::Paused(_) => summary.paused_or_offline += 1,
                _ => match self.incoming_notice(entry) {
                    Some(FileNotice::Received(_)) => summary.unread_received += 1,
                    Some(FileNotice::DownloadFailed(_)) => summary.failed_downloads += 1,
                    _ => {}
                },
            }
        }
        summary.failed_uploads = self
            .sent
            .iter()
            .filter_map(|item| self.outgoing_notice(item))
            .count();
        summary
    }

    // The live progress control already owns active jobs. The bell is for
    // new receipts, unacknowledged failures, and jobs that require a decision.
    #[cfg(test)]
    pub fn incoming_attention(&self) -> usize {
        let s = self.notification_summary();
        s.total() - s.failed_uploads
    }

    #[cfg(test)]
    pub fn failed_uploads(&self) -> usize {
        self.sent
            .iter()
            .filter(|e| matches!(e.status, Delivery::Failed(_)))
            .count()
    }

    pub fn notification_count(&self) -> usize {
        self.notification_summary().total()
    }

    pub fn has_active_transfer(&self) -> bool {
        !self.staging_pulls.is_empty()
            || self
                .entries
                .iter()
                .any(|e| matches!(e.phase, Phase::Receiving(_) | Phase::Queued))
            || self
                .sent
                .iter()
                .any(|d| matches!(d.status, Delivery::Sending { .. }))
    }

    #[cfg(test)]
    pub fn active_transfer_summary(&self) -> Option<TransferSummary> {
        let mut summary = TransferSummary {
            staging: self.staging_pulls.len(),
            ..Default::default()
        };
        for entry in &self.entries {
            if let Phase::Receiving(done) = entry.phase {
                summary.downloading += 1;
                summary.done_bytes = summary.done_bytes.saturating_add(done);
                summary.total_bytes = summary.total_bytes.saturating_add(entry.record.file.bytes);
                if let Some(rate) = self.speed(&entry.record) {
                    summary.speed = summary.speed.saturating_add(rate);
                }
            }
        }
        for dispatch in &self.sent {
            if let Delivery::Sending { sent, total } = dispatch.status {
                summary.uploading += 1;
                summary.done_bytes = summary.done_bytes.saturating_add(sent);
                summary.total_bytes = summary.total_bytes.saturating_add(total);
                if let Some(rate) = dispatch.speed {
                    summary.speed = summary.speed.saturating_add(rate);
                }
            }
        }
        (summary.downloading > 0 || summary.uploading > 0 || summary.staging > 0).then_some(summary)
    }

    pub fn begin_staging_pull(&mut self, machine: &str, name: &str) -> u64 {
        let id = self.next_staging_id;
        self.next_staging_id += 1;
        self.staging_pulls.insert(
            0,
            StagingPull {
                id,
                machine: machine.to_owned(),
                name: name.to_owned(),
            },
        );
        id
    }

    pub fn finish_staging_pull(&mut self, id: u64) {
        self.staging_pulls.retain(|p| p.id != id);
    }

    pub fn begin_browse(&mut self, host: &str, initial_path: PathBuf) -> u64 {
        let request_id = self.next_browse_id;
        self.next_browse_id += 1;
        let selected = self
            .browser
            .as_mut()
            .filter(|b| b.host == host)
            .map(|b| std::mem::take(&mut b.selected))
            .unwrap_or_default();
        self.browser = Some(RemoteBrowser {
            host: host.to_owned(),
            path: initial_path,
            parent: None,
            entries: Vec::new(),
            selected,
            filter: rune::TextEdit::new(""),
            loading: true,
            error: None,
            request_id,
        });
        request_id
    }

    pub(crate) fn spawn_dir_list(
        &self,
        request_id: u64,
        host: String,
        source: DirSource,
        path: Option<PathBuf>,
    ) {
        let sender = self.sender("", Arc::default());
        std::thread::Builder::new()
            .name("retty-dir-list".into())
            .spawn(move || {
                let result = match source {
                    DirSource::Daemon(sock) => Client::connect(&sock)
                        .and_then(|mut c| c.list_dir(path.as_deref()))
                        .map_err(|e| e.to_string()),
                    DirSource::Local => local_list_dir(path).map_err(|e| e.to_string()),
                };
                sender.emit(Event::DirListed {
                    request_id,
                    host,
                    result,
                });
            })
            .ok();
    }

    pub fn toggle_selected(&mut self, id: TransferId) {
        if !self.selected.remove(&id) {
            self.selected.insert(id);
        }
    }

    pub fn clear_selected(&mut self) {
        self.selected.clear();
    }

    pub fn selected_received_ids(&self) -> Vec<TransferId> {
        self.entries
            .iter()
            .filter(|e| e.phase == Phase::Received && self.selected.contains(&e.record.file.id))
            .map(|e| e.record.file.id)
            .collect()
    }

    pub fn pending_acceptable_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| {
                self.sources.contains_key(&e.record.host)
                    && matches!(
                        e.phase,
                        Phase::Waiting | Phase::Failed(_) | Phase::Paused(_)
                    )
            })
            .count()
    }

    pub fn accept_all(&mut self) -> usize {
        let mut count = 0usize;
        for entry in &mut self.entries {
            if self.sources.contains_key(&entry.record.host)
                && matches!(
                    entry.phase,
                    Phase::Waiting | Phase::Failed(_) | Phase::Paused(_)
                )
            {
                entry.phase = Phase::Queued;
                self.paused.remove(&entry.record.file.id);
                let record = entry.record.clone();
                if let Some(changes) = &self.changes {
                    changes.enqueue(Change::Pause(record, false));
                }
                count += 1;
            }
        }
        if count > 0 {
            self.schedule = true;
        }
        count
    }

    fn sender(&self, host: &str, stop: Arc<Stop>) -> Sender {
        Sender {
            tx: self.tx.clone(),
            host: host.to_owned(),
            stop,
            waker: self.waker.clone(),
            progress_visible: self.progress_visible.clone(),
        }
    }

    pub fn speed(&self, file: &Record) -> Option<u64> {
        self.sources
            .get(&file.host)?
            .active
            .as_ref()
            .filter(|d| d.id == file.file.id)?
            .speed
            .bytes_per_second
    }

    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn preview_set_download_speed(
        &mut self,
        host: &str,
        machine: &str,
        id: TransferId,
        bytes_per_second: u64,
    ) {
        let stop = Arc::new(Stop::default());
        self.sources.insert(
            host.to_owned(),
            Source {
                socket: PathBuf::new(),
                machine: machine.to_owned(),
                stop: stop.clone(),
                active: Some(Download {
                    id,
                    stop,
                    speed: Speed {
                        last: None,
                        bytes_per_second: Some(bytes_per_second),
                    },
                }),
                listed: HashSet::from([id]),
                confirming: HashSet::new(),
            },
        );
    }

    pub fn watching(&self, host: &str) -> bool {
        self.sources.contains_key(host)
    }

    pub fn watch(&mut self, host: &str, machine: &str, socket: PathBuf, force_restart: bool) {
        if self.root.as_os_str().is_empty()
            || (!force_restart && self.sources.get(host).is_some_and(|s| s.socket == socket))
        {
            return;
        }
        self.disconnect(host);
        let stop = Arc::new(Stop::default());
        let sender = self.sender(host, stop.clone());
        self.sources.insert(
            host.into(),
            Source {
                socket: socket.clone(),
                machine: machine.into(),
                stop: stop.clone(),
                active: None,
                listed: HashSet::new(),
                confirming: HashSet::new(),
            },
        );
        std::thread::spawn(move || {
            // The terminal can stay alive when only its subscription channel
            // drops. Try the existing tunnel again before asking for a login.
            let mut failures = 0;
            while stop.active() {
                let start = Instant::now();
                let result = (|| -> io::Result<()> {
                    let mut files = Client::subscribe_files(&socket)?;
                    stop.register(files.shutdown_handle()?)?;
                    while stop.active() {
                        sender.emit(Event::Offers(files.recv()?));
                    }
                    Ok(())
                })();
                stop.stream.lock().unwrap().take();
                let Err(e) = result else { break };
                if !stop.active() {
                    break;
                }
                if start.elapsed() > Duration::from_secs(30) {
                    failures = 0;
                }
                failures += 1;
                if failures >= 3 || !socket.exists() {
                    sender.emit(Event::Offline(e.to_string()));
                    break;
                }
                std::thread::sleep(Duration::from_millis(250 * failures));
            }
        });
    }

    pub fn disconnect(&mut self, host: &str) {
        self.sources.remove(host);
        self.schedule = true;
        for entry in &mut self.entries {
            if entry.record.host == host && entry.phase != Phase::Received {
                entry.phase = Phase::Offline;
            }
        }
    }

    fn find(&mut self, id: TransferId) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.record.file.id == id)
    }

    fn enqueue(&mut self, change: Change) {
        if self.changes.is_none() {
            self.changes = Some(Changes::new(
                self.root.clone(),
                self.sender("", Arc::default()),
            ));
        }
        self.changes.as_ref().unwrap().enqueue(change);
    }

    fn cleanup(&mut self, records: Vec<Record>) {
        if !records.is_empty() {
            for record in &records {
                self.paused.remove(&record.file.id);
            }
            self.enqueue(Change::Discard(records));
        }
    }

    fn offers(&mut self, host: &str, items: Vec<Transfer>) {
        self.schedule = true;
        let source = self.sources.get_mut(host).unwrap();
        source.listed = items.iter().map(|item| item.id).collect();
        source.confirming.retain(|id| source.listed.contains(id));
        if let Some(download) = &source.active
            && !source.listed.contains(&download.id)
        {
            download.stop.cancel();
        }
        let mut stale = Vec::new();
        self.entries.retain(|e| {
            let keep = e.record.host != host
                || e.phase == Phase::Received
                || source.listed.contains(&e.record.file.id)
                || source
                    .active
                    .as_ref()
                    .is_some_and(|d| d.id == e.record.file.id);
            if !keep {
                if self.confirm_remove == Some(e.record.file.id) {
                    self.confirm_remove = None;
                }
                stale.push(e.record.clone());
            }
            keep
        });
        let mut delivered = Vec::new();
        for item in items {
            if let Some(e) = self
                .entries
                .iter_mut()
                .find(|e| e.record.file.id == item.id)
            {
                if e.record.file != item {
                    continue;
                }
                if e.phase == Phase::Received {
                    // The app may have quit just after writing the local receipt.
                    if source.confirming.insert(item.id) {
                        delivered.push(e.record.clone());
                    }
                } else if e.phase == Phase::Offline {
                    // A deleted and re-imported machine has a new local id.
                    // Only adopt an inactive partial with identical metadata,
                    // including the immutable transfer id and content digest.
                    e.record.host = host.into();
                    e.record.machine.clone_from(&source.machine);
                    if self.confirm_remove == Some(item.id) {
                        self.confirm_remove = None;
                    }
                    e.phase = self
                        .paused
                        .get(&e.record.file.id)
                        .copied()
                        .map(Phase::Paused)
                        .unwrap_or(Phase::Waiting);
                }
                continue;
            }
            let id = item.id;
            let record = Record {
                host: host.into(),
                machine: source.machine.clone(),
                file: item,
                received_at: None,
            };
            self.entries.insert(
                0,
                Entry {
                    record,
                    phase: Phase::Waiting,
                    unread: false,
                },
            );
            self.newly_offered.push(id);
        }
        if !delivered.is_empty() {
            let socket = source.socket.clone();
            let stop = source.stop.clone();
            let root = self.root.clone();
            let sender = self.sender(host, stop);
            std::thread::spawn(move || {
                for record in delivered {
                    if !sender.stop.active() {
                        break;
                    }
                    sender.confirm(&socket, &root, &record, false);
                }
            });
        }
        self.cleanup(stale);
    }

    pub fn pause(&mut self, id: TransferId) {
        let Some(entry) = self.entries.iter_mut().find(|e| e.record.file.id == id) else {
            return;
        };
        let Phase::Receiving(n) = entry.phase else {
            return;
        };
        let Some(download) = self
            .sources
            .get(&entry.record.host)
            .and_then(|s| s.active.as_ref())
            .filter(|d| d.id == id)
        else {
            return;
        };
        download.stop.cancel();
        entry.phase = Phase::Paused(n);
        self.paused.insert(id, n);
        let record = entry.record.clone();
        self.enqueue(Change::Pause(record, true));
    }

    pub fn accept(&mut self, id: TransferId) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.record.file.id == id)
            && matches!(
                entry.phase,
                Phase::Waiting | Phase::Failed(_) | Phase::Paused(_)
            )
        {
            entry.phase = Phase::Queued;
            self.schedule = true;
            if self.paused.remove(&id).is_some() {
                let record = entry.record.clone();
                self.enqueue(Change::Pause(record, false));
            }
        }
    }

    fn next_index(&self, host: &str, auto: bool) -> Option<usize> {
        // The list displays newest first. Give explicit accepts priority, and
        // let small files jump ahead of multi-gigabyte transfers so reports never
        // stall behind a bulk download.
        let small_queued = self.entries.iter().rposition(|e| {
            e.record.host == host
                && e.phase == Phase::Queued
                && !self.removing(e.record.file.id)
                && e.record.file.bytes <= SMALL_FILE_BYTES
        });
        let queued = small_queued.or_else(|| {
            self.entries.iter().rposition(|e| {
                e.record.host == host
                    && e.phase == Phase::Queued
                    && !self.removing(e.record.file.id)
            })
        });
        if queued.is_some() || !auto {
            return queued;
        }
        let used = self
            .entries
            .iter()
            .filter(|e| matches!(e.phase, Phase::Received | Phase::Receiving(_)))
            .map(|e| e.record.file.bytes)
            .sum::<u64>();
        let small_waiting = self.entries.iter().rposition(|e| {
            e.record.host == host
                && e.phase == Phase::Waiting
                && !self.removing(e.record.file.id)
                && e.record.file.bytes <= SMALL_FILE_BYTES
                && used + e.record.file.bytes <= AUTO_TOTAL
        });
        small_waiting.or_else(|| {
            self.entries.iter().rposition(|e| {
                e.record.host == host
                    && e.phase == Phase::Waiting
                    && !self.removing(e.record.file.id)
                    && e.record.file.bytes <= AUTO_BYTES
                    && used + e.record.file.bytes <= AUTO_TOTAL
            })
        })
    }

    fn start(&mut self, host: &str, auto: bool) -> bool {
        let source = &self.sources[host];
        if source.active.is_some() || source.socket.as_os_str().is_empty() {
            return false;
        }
        let next = self.next_index(host, auto);
        let Some(index) = next else { return false };
        let entry = &mut self.entries[index];
        entry.phase = Phase::Receiving(0);
        let record = entry.record.clone();
        let id = record.file.id;
        let sender = self.sender(host, source.stop.clone());
        let socket = source.socket.clone();
        let root = self.root.clone();
        let stop = Arc::new(Stop::default());
        self.sources.get_mut(host).unwrap().active = Some(Download {
            id,
            speed: Speed::default(),
            stop: stop.clone(),
        });
        std::thread::spawn(move || {
            let mut last = Instant::now();
            let mut initial = true;
            let latest = LatestProgress::default();
            let result = disk::receive(&stop, &socket, &root, record.clone(), |bytes| {
                stop.check()?;
                let resumed = bytes > 0 && std::mem::take(&mut initial);
                if resumed
                    || bytes == record.file.bytes
                    || last.elapsed() >= Duration::from_millis(100)
                {
                    last = Instant::now();
                    sender.progress(id, &latest, bytes);
                }
                Ok(())
            });
            if !stop.active() && result.is_err() {
                // The on-screen byte count can trail the partial by one progress interval.
                sender.progress(id, &latest, disk::partial_size(&root, &record));
            }
            let received = result.is_ok();
            sender.emit(Event::Complete(id, result));
            if received {
                sender.confirm(&socket, &root, &record, true);
            }
        });
        true
    }

    pub fn poll_window(
        &mut self,
        auto: bool,
        notice: &mut Option<String>,
        tx: &mut rune::Tx,
    ) -> bool {
        let mut changed = false;
        // Apply the existing receipts and pause markers first. While the disk
        // scan runs, the initial snapshot and new offers wait in the channel.
        if let Some(loading) = &self.loading {
            match loading.try_recv() {
                Ok(catalog) => {
                    self.sent.extend(catalog.sent);
                    self.sent_blocked = catalog.sent_blocked;
                    self.entries = catalog.entries;
                    self.paused = catalog.paused;
                }
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(mpsc::TryRecvError::Disconnected) => {
                    *notice = Some(tr!("inbox.readFailed").into());
                }
            }
            self.loading = None;
            changed = true;
        }
        let mut sent_changed = false;
        while let Ok((host, stop, event)) = self.rx.try_recv() {
            if let Event::SendProgress(id, sent, speed) = event {
                if let Some(record) = self.sent.iter_mut().find(|r| r.id == id)
                    && let Delivery::Sending { total, .. } = record.status
                {
                    record.status = Delivery::Sending { sent, total };
                    if speed.is_some() {
                        record.speed = speed;
                    }
                }
                changed = true;
                continue;
            }
            if let Event::Sent(id, result) = event {
                self.complete_dispatch(id, result);
                sent_changed = true;
                changed = true;
                continue;
            }
            if let Event::DirListed {
                request_id,
                host,
                result,
            } = event
            {
                if let Some(browser) = self.browser.as_mut()
                    && browser.request_id == request_id
                    && browser.host == host
                {
                    browser.loading = false;
                    match result {
                        Ok(listing) => {
                            browser.path = listing.path;
                            browser.parent = listing.parent;
                            browser.entries = listing.entries;
                            browser.filter = rune::TextEdit::new("");
                            browser.error = None;
                        }
                        Err(err) => {
                            browser.error = Some(err);
                        }
                    }
                    changed = true;
                }
                continue;
            }
            if let Event::ExportedMany {
                count,
                failed,
                folder,
            } = event
            {
                if failed > 0 {
                    *notice = Some(tr!(
                        "inbox.exportManyPartial",
                        count = count,
                        failed = failed
                    ));
                } else if count > 0 {
                    self.confirmation = Some(tr!(
                        "inbox.exportManyDone",
                        count = count,
                        path = folder.display()
                    ));
                }
                changed = true;
                continue;
            }
            if let Event::SentBatch { failed } = event {
                if failed == 0 {
                    self.confirmation = Some(tr!("upload.sent").into());
                } else {
                    *notice = Some(plural!("upload.failed", failed));
                }
                changed = true;
                continue;
            }
            if let Event::Removed {
                id,
                partial,
                result,
            } = event
            {
                self.removing.remove(&id);
                self.schedule = true;
                if let Err(e) = result {
                    *notice = Some(tr!("inbox.removeFailed", error = e));
                } else {
                    self.apply_removed(id, partial);
                }
                changed = true;
                continue;
            }
            if let Event::RemovedMany { removed, failed } = event {
                self.schedule = true;
                let removed_count = removed.len();
                for (id, partial) in removed {
                    self.removing.remove(&id);
                    self.apply_removed(id, partial);
                }
                let mut first_error = None;
                for (id, err) in failed {
                    self.removing.remove(&id);
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
                if let Some(error) = first_error {
                    *notice = Some(tr!("inbox.removeFailed", error = error));
                } else if removed_count > 0 {
                    self.confirmation = Some(plural!("inbox.clearedFiles", removed_count));
                }
                changed = true;
                continue;
            }
            if let Event::PathReady(id, action) = event {
                if let Err(error) = self.dispatch_path(id, action, tx) {
                    *notice = Some(error);
                }
                changed = true;
                continue;
            }
            if let Event::Exported(id, target) = event {
                self.mark_read(id);
                self.confirmation = Some(tr!("inbox.saved", path = target.display()));
                changed = true;
                continue;
            }
            if let Event::AutoExported(target) = event {
                self.confirmation = Some(tr!("inbox.saved", path = target.display()));
                changed = true;
                continue;
            }
            if let Event::Notice(message) = event {
                *notice = Some(message);
                changed = true;
                continue;
            }
            let current = self
                .sources
                .get(&host)
                .is_some_and(|s| Arc::ptr_eq(&s.stop, &stop));
            if !current && !matches!(event, Event::Complete(_, Ok(_))) {
                continue;
            }
            changed |= !matches!(event, Event::Progress(..))
                || self.progress_visible.load(Ordering::Relaxed);
            match event {
                Event::Offers(items) => self.offers(&host, items),
                Event::Progress(id, latest) => {
                    let Some(bytes) = latest.lock().unwrap().take() else {
                        continue;
                    };
                    if let Some(download) =
                        self.sources.get_mut(&host).and_then(|s| s.active.as_mut())
                        && download.id == id
                    {
                        download.speed.record(Instant::now(), bytes);
                    }
                    if let Some(entry) = self.entries.iter_mut().find(|e| e.record.file.id == id) {
                        match entry.phase {
                            Phase::Receiving(_) => entry.phase = Phase::Receiving(bytes),
                            Phase::Paused(_) => {
                                entry.phase = Phase::Paused(bytes);
                                self.paused.insert(id, bytes);
                            }
                            _ => {}
                        }
                    }
                }
                Event::Unconfirmed(id, error) => {
                    // A new snapshot, even on this same connection, can
                    // now retry a receipt whose ACK channel went away.
                    let source = self.sources.get_mut(&host).unwrap();
                    if source.confirming.remove(&id) && source.listed.contains(&id) {
                        *notice = Some(tr!("inbox.awaitingAck", error = error));
                    }
                }
                Event::Missing(id) => {
                    let source = &self.sources[&host];
                    if source.listed.contains(&id)
                        && let Some(e) = self.entries.iter_mut().find(|e| e.record.file.id == id)
                        && e.phase == Phase::Received
                    {
                        // A re-imported machine may have a new local ID.
                        e.record.host.clone_from(&host);
                        e.record.machine.clone_from(&source.machine);
                        e.phase = Phase::Failed(tr!("inbox.missingCopy").into());
                        e.unread = false;
                        self.acknowledged_failures
                            .remove(&FileNotice::DownloadFailed(id));
                        self.viewed.remove(&FileNotice::DownloadFailed(id));
                        self.queue_chime(crate::core::notify::AlertKind::Error);
                    }
                }
                Event::Complete(id, result) => {
                    self.schedule = true;
                    if current {
                        let source = self.sources.get_mut(&host).unwrap();
                        source.active = None;
                        if result.is_ok() && source.listed.contains(&id) {
                            source.confirming.insert(id);
                        }
                    }
                    match result {
                        Ok(record) => {
                            self.paused.remove(&id);
                            self.acknowledged_failures
                                .remove(&FileNotice::DownloadFailed(id));
                            self.viewed.remove(&FileNotice::Received(id));
                            self.entries.retain(|e| e.record.file.id != id);
                            let auto_dir = self.auto_save_dir.clone();
                            let source_path = record.path(&self.root);
                            let file_name = record.file.name.clone();
                            self.entries.insert(
                                0,
                                Entry {
                                    record,
                                    phase: Phase::Received,
                                    unread: true,
                                },
                            );
                            self.queue_chime(crate::core::notify::AlertKind::Done);
                            if let Some(dir) = auto_dir {
                                let sender = self.sender("", Arc::default());
                                std::thread::Builder::new()
                                    .name("retty-auto-export".into())
                                    .spawn(move || {
                                        match disk::export_to_dir(&source_path, &dir, &file_name) {
                                            Ok(target) => sender.emit(Event::AutoExported(target)),
                                            Err(e) => sender.emit(Event::Notice(tr!(
                                                "inbox.exportFailed",
                                                error = e
                                            ))),
                                        }
                                    })
                                    .ok();
                            }
                        }
                        Err(error) => {
                            if !self.sources[&host].listed.contains(&id) {
                                if let Some(index) = self.entries.iter().position(|e| {
                                    e.record.file.id == id && e.phase != Phase::Received
                                }) {
                                    let stale = self.entries.remove(index);
                                    self.cleanup(vec![stale.record]);
                                }
                            } else if let Some(e) =
                                self.entries.iter_mut().find(|e| e.record.file.id == id)
                            {
                                // A rapid resume may already be queued.
                                if matches!(e.phase, Phase::Receiving(_)) {
                                    e.phase = Phase::Failed(error.to_string());
                                    self.acknowledged_failures
                                        .remove(&FileNotice::DownloadFailed(id));
                                    self.viewed.remove(&FileNotice::DownloadFailed(id));
                                    self.queue_chime(crate::core::notify::AlertKind::Error);
                                }
                            }
                        }
                    }
                }
                Event::Offline(error) => {
                    let name = &self.sources[&host].machine;
                    *notice = Some(tr!("inbox.offline", name = name, error = error));
                    self.disconnect(&host);
                }
                Event::Notice(_)
                | Event::Sent(..)
                | Event::SendProgress(..)
                | Event::SentBatch { .. }
                | Event::DirListed { .. }
                | Event::ExportedMany { .. }
                | Event::PathReady(..)
                | Event::Exported(_, _)
                | Event::AutoExported(_)
                | Event::Removed { .. }
                | Event::RemovedMany { .. } => unreachable!(),
            }
        }
        if sent_changed {
            self.save_dispatches();
        }
        if std::mem::take(&mut self.schedule) || auto != self.auto {
            self.auto = auto;
            for host in self.sources.keys().cloned().collect::<Vec<_>>() {
                changed |= self.start(&host, auto);
            }
        }
        if !self.newly_offered.is_empty() {
            let offered = std::mem::take(&mut self.newly_offered);
            let awaits_approval = offered.into_iter().any(|id| {
                self.entries
                    .iter()
                    .any(|e| e.record.file.id == id && e.phase == Phase::Waiting)
            });
            if awaits_approval {
                self.queue_chime(crate::core::notify::AlertKind::Blocked);
            }
        }
        changed
    }

    pub fn mark_read(&mut self, id: TransferId) {
        if let Some(e) = self.find(id)
            && e.unread
        {
            e.unread = false;
            self.enqueue(Change::Read(vec![id]));
        }
    }

    /// Apply only the receipts included in the original action.
    pub fn mark_read_batch(&mut self, displayed: &[TransferId]) {
        if displayed.is_empty() {
            return;
        }
        let targets: HashSet<_> = displayed.iter().copied().collect();
        let mut ids = Vec::new();
        for entry in &mut self.entries {
            let id = entry.record.file.id;
            if entry.phase == Phase::Received && entry.unread && targets.contains(&id) {
                entry.unread = false;
                ids.push(id);
            }
        }
        if !ids.is_empty() {
            self.enqueue(Change::Read(ids));
        }
    }

    pub(crate) fn incoming_notice(&self, entry: &Entry) -> Option<FileNotice> {
        let id = entry.record.file.id;
        if self.removing(id) {
            return None;
        }
        match entry.phase {
            Phase::Received if entry.unread => Some(FileNotice::Received(id)),
            Phase::Failed(_)
                if !self
                    .acknowledged_failures
                    .contains(&FileNotice::DownloadFailed(id)) =>
            {
                Some(FileNotice::DownloadFailed(id))
            }
            _ => None,
        }
    }

    pub(crate) fn outgoing_notice(&self, item: &Dispatch) -> Option<FileNotice> {
        (matches!(item.status, Delivery::Failed(_))
            && !self
                .acknowledged_failures
                .contains(&FileNotice::UploadFailed(item.id)))
        .then_some(FileNotice::UploadFailed(item.id))
    }

    /// The explicit action covers the current direction and search, including
    /// matches beyond the first page. It never accepts a pending transfer.
    pub(crate) fn read_targets(&self) -> HashSet<FileNotice> {
        match self.filter {
            Filter::All | Filter::Unread => self
                .matching()
                .filter_map(|entry| self.incoming_notice(entry))
                .collect(),
            Filter::Sent => self
                .matching_sent()
                .filter_map(|item| self.outgoing_notice(item))
                .collect(),
            Filter::Pending => HashSet::new(),
        }
    }

    pub(crate) fn mark_notices_read(&mut self, targets: &HashSet<FileNotice>) {
        if targets.is_empty() {
            return;
        }
        let mut receipts = Vec::new();
        // Revalidate the captured set against the current filter and transfer states.
        for notice in self.read_targets().intersection(targets) {
            match *notice {
                FileNotice::Received(id) => receipts.push(id),
                FileNotice::DownloadFailed(_) | FileNotice::UploadFailed(_) => {
                    self.acknowledged_failures.insert(*notice);
                }
            }
        }
        self.mark_read_batch(&receipts);
    }

    pub(crate) fn note_viewed(&mut self, notice: FileNotice) {
        self.viewed.insert(notice);
    }

    pub(crate) fn finish_history_visit(&mut self) {
        let viewed = std::mem::take(&mut self.viewed);
        if self.query.text.trim().is_empty() && !self.fetch_open && self.send_draft.is_none() {
            self.mark_notices_read(&viewed);
        }
    }

    fn apply_removed(&mut self, id: TransferId, partial: bool) {
        self.paused.remove(&id);
        self.acknowledged_failures
            .remove(&FileNotice::DownloadFailed(id));
        if partial {
            // If a new offer arrived during cleanup, leave it available.
            self.entries.retain_mut(|entry| {
                if entry.record.file.id != id {
                    return true;
                }
                if matches!(entry.phase, Phase::Paused(_)) {
                    entry.phase = Phase::Waiting;
                }
                entry.phase != Phase::Offline
            });
        } else {
            self.entries.retain(|e| e.record.file.id != id);
        }
    }

    pub fn removing(&self, id: TransferId) -> bool {
        self.removing.contains(&id)
    }

    pub fn clearable_received(&self) -> usize {
        self.matching()
            .filter(|e| e.phase == Phase::Received && !self.removing(e.record.file.id))
            .count()
    }

    pub fn clearable_pending(&self) -> usize {
        self.matching()
            .filter(|e| self.is_pending_removable(e) && !self.removing(e.record.file.id))
            .count()
    }

    fn is_pending_removable(&self, e: &Entry) -> bool {
        matches!(
            e.phase,
            Phase::Waiting | Phase::Paused(_) | Phase::Failed(_) | Phase::Queued
        ) || (e.phase == Phase::Offline && e.record.received_at.is_none())
    }

    // Repeating the request (e.g. a double click) must never authorize deletion.
    pub fn request_remove(&mut self, id: TransferId) {
        if self.removable(id).is_some() {
            self.confirm_clear = None;
            self.confirm_remove = Some(id);
        }
    }

    pub fn request_clear_received(&mut self) {
        let ids: Vec<TransferId> = self
            .matching()
            .filter(|e| e.phase == Phase::Received && !self.removing(e.record.file.id))
            .map(|e| e.record.file.id)
            .collect();
        if !ids.is_empty() {
            self.actions = None;
            self.confirm_remove = None;
            self.confirm_clear = Some(ClearRequest::Received(ids));
        }
    }

    pub fn request_clear_sent(&mut self) {
        let ids: Vec<TransferId> = self
            .matching_sent()
            .filter(|e| !matches!(e.status, Delivery::Sending { .. }))
            .map(|e| e.id)
            .collect();
        if !ids.is_empty() {
            self.actions = None;
            self.confirm_remove = None;
            self.confirm_clear = None;
            let count = self.remove_sent_ids(&ids);
            if count > 0 {
                self.confirmation = Some(plural!("inbox.clearedSent", count));
            }
        }
    }

    pub fn request_clear_pending(&mut self) {
        let ids: Vec<TransferId> = self
            .matching()
            .filter(|e| self.is_pending_removable(e) && !self.removing(e.record.file.id))
            .map(|e| e.record.file.id)
            .collect();
        if !ids.is_empty() {
            self.actions = None;
            self.confirm_remove = None;
            self.confirm_clear = Some(ClearRequest::Pending(ids));
        }
    }

    fn removable(&self, id: TransferId) -> Option<&Entry> {
        self.entries.iter().find(|e| {
            e.record.file.id == id && (e.phase == Phase::Received || self.is_pending_removable(e))
        })
    }

    fn cancel_offers(&self, jobs: Vec<(Record, Option<PathBuf>)>, batch: bool) {
        let root = self.root.clone();
        let sender = self.sender("", Arc::default());
        std::thread::Builder::new()
            .name("retty-inbox-cancel".into())
            .spawn(move || {
                let mut removed = Vec::with_capacity(jobs.len());
                let mut failed = Vec::new();
                for (record, socket) in jobs {
                    let id = record.file.id;
                    let (partial, result) = if let Some(socket) = socket {
                        let ack =
                            Client::connect(&socket).and_then(|mut c| c.received(&record.file));
                        match ack {
                            Ok(()) => (false, disk::discard_partial(&root, &record)),
                            Err(e) => (false, Err(e)),
                        }
                    } else {
                        (true, disk::discard_partial(&root, &record))
                    };
                    if batch {
                        match result {
                            Ok(()) => removed.push((id, partial)),
                            Err(e) => failed.push((id, e.to_string())),
                        }
                    } else {
                        sender.emit(Event::Removed {
                            id,
                            partial,
                            result,
                        });
                    }
                }
                if batch {
                    sender.emit(Event::RemovedMany { removed, failed });
                }
            })
            .ok();
    }

    pub fn finish_remove(&mut self) {
        if let Some(id) = self.confirm_remove.take() {
            let Some((record, online_pending)) = self.removable(id).map(|e| {
                (
                    e.record.clone(),
                    matches!(
                        e.phase,
                        Phase::Waiting | Phase::Paused(_) | Phase::Failed(_) | Phase::Queued
                    ),
                )
            }) else {
                return;
            };
            if !self.removing.insert(id) {
                return;
            }
            if online_pending {
                let socket = self.sources.get(&record.host).map(|s| s.socket.clone());
                self.cancel_offers(vec![(record, socket)], false);
            } else {
                self.enqueue(Change::Remove(record));
            }
            return;
        }
        let Some(clear) = self.confirm_clear.take() else {
            return;
        };
        match clear {
            ClearRequest::Received(ids) => {
                let mut records = Vec::new();
                for id in ids {
                    if let Some(record) = self
                        .entries
                        .iter()
                        .find(|e| e.record.file.id == id && e.phase == Phase::Received)
                        .map(|e| e.record.clone())
                        && self.removing.insert(id)
                    {
                        records.push(record);
                    }
                }
                if !records.is_empty() {
                    self.enqueue(Change::RemoveMany(records));
                }
            }
            ClearRequest::Pending(ids) => {
                let mut offline = Vec::new();
                let mut online = Vec::new();
                for id in ids {
                    let Some((record, is_online)) = self
                        .entries
                        .iter()
                        .find(|e| e.record.file.id == id && self.is_pending_removable(e))
                        .map(|e| {
                            (
                                e.record.clone(),
                                matches!(
                                    e.phase,
                                    Phase::Waiting
                                        | Phase::Paused(_)
                                        | Phase::Failed(_)
                                        | Phase::Queued
                                ),
                            )
                        })
                    else {
                        continue;
                    };
                    if !self.removing.insert(id) {
                        continue;
                    }
                    if is_online {
                        let socket = self.sources.get(&record.host).map(|s| s.socket.clone());
                        online.push((record, socket));
                    } else {
                        offline.push(record);
                    }
                }
                if !offline.is_empty() {
                    self.enqueue(Change::RemoveMany(offline));
                }
                if !online.is_empty() {
                    self.cancel_offers(online, true);
                }
            }
        }
    }

    pub fn export(&mut self, id: TransferId, source: PathBuf, target: PathBuf) {
        let sender = self.sender("", Arc::default());
        std::thread::spawn(move || {
            sender.emit(match disk::export(&source, &target) {
                Ok(()) => Event::Exported(id, target),
                Err(e) => Event::Notice(tr!("inbox.exportFailed", error = e)),
            });
        });
    }

    pub fn export_many(&mut self, ids: Vec<TransferId>, folder: PathBuf) {
        let jobs: Vec<(PathBuf, String)> = ids
            .into_iter()
            .filter_map(|id| {
                let entry = self
                    .entries
                    .iter()
                    .find(|e| e.record.file.id == id && e.phase == Phase::Received)?;
                Some((
                    entry.record.path(&self.root),
                    entry.record.file.name.clone(),
                ))
            })
            .collect();
        if jobs.is_empty() {
            return;
        }
        self.clear_selected();
        let sender = self.sender("", Arc::default());
        std::thread::Builder::new()
            .name("retty-export-many".into())
            .spawn(move || {
                let mut count = 0usize;
                let mut failed = 0usize;
                for (source, name) in jobs {
                    match disk::export_to_dir(&source, &folder, &name) {
                        Ok(_) => count += 1,
                        Err(_) => failed += 1,
                    }
                }
                sender.emit(Event::ExportedMany {
                    count,
                    failed,
                    folder,
                });
            })
            .ok();
    }
}

fn local_list_dir(path: Option<PathBuf>) -> io::Result<retty_daemon::DirListing> {
    const MAX_DIR_ENTRIES: usize = 512;
    const MAX_SCAN_ENTRIES: usize = 4096;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/"));
    let target = match path {
        None => home,
        Some(p) if p.as_os_str().is_empty() || p == Path::new("~") => home,
        Some(p) => {
            if let Some(rest) = p.to_str().and_then(|s| s.strip_prefix("~/")) {
                home.join(rest)
            } else if p.is_absolute() {
                p
            } else {
                home.join(p)
            }
        }
    };
    let resolved = std::fs::canonicalize(&target)?;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&resolved)? {
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.chars().any(char::is_control) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let is_dir = meta.is_dir();
        if !is_dir && !meta.is_file() {
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        entries.push(retty_daemon::DirEntryInfo {
            name,
            is_dir,
            bytes: if is_dir { 0 } else { meta.len() },
            modified,
        });
        if entries.len() >= MAX_SCAN_ENTRIES {
            break;
        }
    }
    entries.sort_by(|a, b| {
        (!a.is_dir)
            .cmp(&(!b.is_dir))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    entries.truncate(MAX_DIR_ENTRIES);
    let parent = resolved
        .parent()
        .filter(|p| *p != resolved.as_path())
        .map(Path::to_path_buf);
    Ok(retty_daemon::DirListing {
        path: resolved,
        parent,
        entries,
    })
}

#[cfg(test)]
mod tests;
