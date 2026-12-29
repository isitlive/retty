//! The desktop keeps only delivery receipts. Selected source paths are held by
//! the worker for the duration of the send, never written to the catalog.
use super::*;
use crate::{AppState, upload::Target};
use std::io::Read;

const HISTORY: usize = 256;

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Delivery {
    #[serde(skip)]
    Sending {
        sent: u64,
        total: u64,
    },
    #[serde(skip)]
    Failed(String),
    Sent(String),
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Dispatch {
    pub id: TransferId,
    pub name: String,
    pub machine: String,
    pub status: Delivery,
    pub time: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bytes: u64,
    #[serde(skip)]
    pub source: Option<PathBuf>,
    #[serde(skip)]
    pub cancel: Option<crate::upload::Cancellation>,
    #[serde(skip)]
    pub speed: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct StagedFile {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SendDraft {
    pub files: Vec<StagedFile>,
    pub targets: HashSet<String>,
}

pub(super) fn load(root: &Path) -> (Vec<Dispatch>, bool) {
    if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return (Vec::new(), false);
    }
    let path = root.join("sent.json");
    let file = match disk::open_regular(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return (Vec::new(), false),
        Err(_) => return (Vec::new(), true),
    };
    let records: Vec<Dispatch> = match serde_json::from_reader(file.take(4 * 1024 * 1024)) {
        Ok(records) => records,
        Err(_) => return (Vec::new(), true),
    };
    let valid = records
        .into_iter()
        .filter(|record| {
            let Delivery::Sent(path) = &record.status else {
                return false;
            };
            Transfer::check_name(&record.name).is_ok()
                && Path::new(path).is_absolute()
                && !path.chars().any(char::is_control)
        })
        .take(HISTORY)
        .collect();
    (valid, false)
}

impl AppState {
    fn connected_send_hosts(&self) -> Vec<String> {
        self.config
            .machines
            .iter()
            .filter(|m| m.is_local() || (m.remote_daemon && self.hosts.connected(&m.id)))
            .map(|m| m.id.clone())
            .collect()
    }

    /// Opens the system multi-file picker FIRST, then stages the selection into
    /// `Inbox::send_draft` so the user can choose one or more target machines.
    pub fn pick_files_to_send(&mut self, preselect_host: Option<String>, tx: &mut rune::Tx) {
        self.inbox.file_picker_id = self.inbox.file_picker_id.wrapping_add(1);
        let picker_id = self.inbox.file_picker_id;
        let title = tr!("upload.chooseFiles").to_owned();
        tx.open_files(
            rune::FileDialogOptions {
                title,
                confirm_label: Some(tr!("upload.nextSelectTargets").to_owned()),
                add_to_recent: false,
                ..Default::default()
            },
            move |state: &mut Self, selection, _| {
                if picker_id != state.inbox.file_picker_id {
                    return;
                }
                let paths = match selection {
                    Ok(Some(paths)) if !paths.is_empty() => paths,
                    Err(error) => {
                        state.warn(tr!("file.dialogError", error = format_args!("{error:?}")));
                        return;
                    }
                    _ => return,
                };
                state.stage_files_for_send(paths, preselect_host);
            },
        );
    }

    /// Opens the right-drawer Send sheet directly without forcing a blocking
    /// file picker dialog. Users can drop files, pick files in batches, or
    /// toggle target machines in either order.
    pub fn open_send_draft(&mut self, preselect_host: Option<String>) {
        let keep_anchor = self.inbox_open();
        let saved_machine = keep_anchor.then(|| self.tools_machine.clone()).flatten();
        self.inbox.fetch_open = false;
        self.inbox.fetch_error = None;
        let connected = self.connected_send_hosts();
        let active_id = self.current_machine_id().to_owned();
        let draft = self.inbox.send_draft.get_or_insert_with(SendDraft::default);
        if let Some(host) = preselect_host {
            // An explicitly addressed drop must never fall through to another machine.
            draft.targets.clear();
            if connected.contains(&host) {
                draft.targets.insert(host);
            }
        } else if draft.targets.is_empty() {
            if connected.contains(&active_id) {
                draft.targets.insert(active_id);
            } else if let Some(first) = connected.first() {
                draft.targets.insert(first.clone());
            }
        }
        self.open_inbox();
        self.tools_machine = saved_machine;
    }

    /// Validates regular local files and populates/extends `send_draft`, opening the
    /// Inbox drawer directly to the target-selection sheet.
    pub fn stage_files_for_send(&mut self, paths: Vec<PathBuf>, preselect_host: Option<String>) {
        if paths.is_empty() {
            return;
        }
        let keep_anchor = self.inbox_open();
        let saved_machine = keep_anchor.then(|| self.tools_machine.clone()).flatten();
        if let Some(host) = preselect_host.as_ref()
            && let Some(draft) = self.inbox.send_draft.as_ref()
            && !draft.files.is_empty()
            && (draft.targets.len() != 1 || !draft.targets.contains(host))
        {
            self.open_inbox();
            self.tools_machine = saved_machine;
            self.warn(tr!("upload.finishDraft"));
            return;
        }
        let mut staged = Vec::new();
        let mut rejected = 0usize;
        for path in paths {
            let Some(name) = path
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| Transfer::check_name(s).is_ok())
                .map(str::to_owned)
            else {
                rejected += 1;
                continue;
            };
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                rejected += 1;
                continue;
            };
            if !meta.is_file() || meta.len() > retty_daemon::MAX_FILE_SIZE {
                rejected += 1;
                continue;
            }
            staged.push(StagedFile {
                path,
                name,
                bytes: meta.len(),
            });
        }
        if staged.is_empty() {
            self.warn(tr!("upload.invalidFile"));
            return;
        }
        if rejected > 0 {
            self.warn(tr!("upload.skippedInvalid", count = rejected));
        }
        let connected = self.connected_send_hosts();
        let active_id = self.current_machine_id().to_owned();
        let mut too_many = false;
        let draft = self.inbox.send_draft.get_or_insert_with(SendDraft::default);
        for file in staged {
            if !draft
                .files
                .iter()
                .any(|existing| existing.path == file.path)
            {
                if draft.files.len() >= 256 {
                    too_many = true;
                    break;
                }
                draft.files.push(file);
            }
        }
        if let Some(host) = preselect_host {
            // An explicitly addressed drop must never fall through to another machine.
            draft.targets.clear();
            if connected.contains(&host) {
                draft.targets.insert(host);
            }
        } else if draft.targets.is_empty() {
            if connected.contains(&active_id) {
                draft.targets.insert(active_id);
            } else if let Some(first) = connected.first() {
                draft.targets.insert(first.clone());
            }
        }
        if too_many {
            self.warn(tr!("upload.tooMany"));
        }
        self.inbox.fetch_open = false;
        self.inbox.fetch_error = None;
        self.open_inbox();
        self.tools_machine = saved_machine;
    }

    /// Stages verified received receipts into `send_draft` to forward from one machine
    /// to one or more other connected machines in two clicks.
    pub fn forward_received_to_send(&mut self, ids: Vec<TransferId>) {
        if ids.is_empty() {
            return;
        }
        let mut paths = Vec::new();
        let mut source_hosts = HashSet::new();
        for id in ids {
            if let Some(entry) = self
                .inbox
                .entries
                .iter()
                .find(|e| e.record.file.id == id && e.phase == Phase::Received)
            {
                let path = entry.record.path(&self.inbox.root);
                if path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    source_hosts.insert(entry.record.host.clone());
                    paths.push(path);
                }
            }
        }
        if paths.is_empty() {
            self.warn(tr!("inbox.moved"));
            return;
        }
        let connected = self.connected_send_hosts();
        let preferred = connected
            .iter()
            .find(|id| !source_hosts.contains(*id))
            .cloned();
        self.inbox.clear_selected();
        self.inbox.send_draft = None;
        self.stage_files_for_send(paths, preferred);
    }

    pub fn commit_send_draft(&mut self) {
        let Some(draft) = self.inbox.send_draft.clone() else {
            return;
        };
        if draft.files.is_empty() || draft.targets.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = draft.files.iter().map(|f| f.path.clone()).collect();
        let mut targets: Vec<String> = draft.targets.into_iter().collect();
        targets.sort();
        let mut launched = 0usize;
        let mut first_error = None;
        let messages = self.appearance().language.messages();
        for host_id in targets {
            let Some(machine) = self.config.machine(&host_id).cloned() else {
                continue;
            };
            let name = machine.display_name(messages).to_owned();
            let target = if machine.is_local() {
                None
            } else {
                match Target::with_socket(
                    &machine,
                    self.hosts.control(&host_id),
                    self.hosts.socket(&host_id),
                ) {
                    Ok(target) => Some(target),
                    Err(err) => {
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                        continue;
                    }
                }
            };
            match self
                .inbox
                .send_files_with_meta(&host_id, &name, target, paths.clone())
            {
                Ok(()) => launched += 1,
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        if launched > 0 {
            self.inbox.send_draft = None;
        }
        if let Some(err) = first_error {
            self.warn(err);
        }
    }

    pub fn retry_dispatch(&mut self, id: TransferId) {
        let Some((host_id, source)) = self
            .inbox
            .sent
            .iter()
            .find(|r| r.id == id && matches!(r.status, Delivery::Failed(_)))
            .and_then(|r| Some((r.host.clone(), r.source.clone()?)))
        else {
            self.warn(tr!("upload.invalidFile"));
            return;
        };
        let Some(machine) = self.config.machine(&host_id).cloned() else {
            self.warn(tr!("upload.disconnected"));
            return;
        };
        let name = machine
            .display_name(self.appearance().language.messages())
            .to_owned();
        let target = if machine.is_local() {
            None
        } else {
            match Target::with_socket(
                &machine,
                self.hosts.control(&host_id),
                self.hosts.socket(&host_id),
            ) {
                Ok(t) => Some(t),
                Err(e) => {
                    self.warn(e);
                    return;
                }
            }
        };
        self.inbox.acknowledged_failures.remove(&id);
        self.inbox.sent.retain(|r| r.id != id);
        if let Err(err) = self
            .inbox
            .send_files_with_meta(&host_id, &name, target, vec![source])
        {
            self.warn(err);
        }
    }

    /// Capture the exact machine and SSH master *before* entering the system
    /// picker. A tab switch or a reconnection must not redirect the selection.
    pub fn pick_delivery(&mut self, host: &str, tx: &mut rune::Tx) {
        let Some(machine) = self.config.machine(host).cloned() else {
            return;
        };
        let name = machine
            .display_name(self.appearance().language.messages())
            .to_owned();
        let control = self.hosts.control(host);
        let socket = self.hosts.socket(host);
        tx.open_files(
            rune::FileDialogOptions {
                title: tr!("upload.choose", name = name),
                confirm_label: Some(tr!("upload.send").to_owned()),
                add_to_recent: false,
                ..Default::default()
            },
            move |state: &mut Self, selection, _| {
                let paths = match selection {
                    Ok(Some(paths)) if !paths.is_empty() => paths,
                    Err(error) => {
                        state.warn(tr!("file.dialogError", error = format_args!("{error:?}")));
                        return;
                    }
                    _ => return,
                };
                if state.config.machine(&machine.id) != Some(&machine)
                    || state.hosts.control(&machine.id) != control
                    || state.hosts.socket(&machine.id) != socket
                {
                    state.warn(tr!("upload.disconnected"));
                    return;
                }
                let target = if machine.is_local() {
                    None
                } else {
                    match Target::with_socket(&machine, control, socket) {
                        Ok(target) => Some(target),
                        Err(e) => {
                            state.warn(e);
                            return;
                        }
                    }
                };
                if let Err(issue) =
                    state
                        .inbox
                        .send_files_with_meta(&machine.id, &name, target, paths)
                {
                    state.warn(issue);
                }
            },
        );
    }
}

impl Inbox {
    pub(crate) fn send_files_with_meta(
        &mut self,
        host_id: &str,
        machine: &str,
        target: Option<Target>,
        files: Vec<PathBuf>,
    ) -> Result<(), String> {
        if files.is_empty() {
            return Ok(());
        }
        if files.len() > 256 {
            return Err(tr!("upload.tooMany").into());
        }
        let mut items = Vec::new();
        for path in files {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| Transfer::check_name(s).is_ok())
                .ok_or(tr!("upload.invalidFile"))?
                .to_owned();
            let total = std::fs::symlink_metadata(&path)
                .ok()
                .filter(|m| m.is_file())
                .map_or(0, |m| m.len());
            let id = TransferId::new_v4();
            let cancel = crate::upload::Cancellation::default();
            items.push((
                Dispatch {
                    id,
                    name: name.clone(),
                    machine: machine.to_owned(),
                    status: Delivery::Sending { sent: 0, total },
                    time: disk::now(),
                    host: host_id.to_owned(),
                    bytes: total,
                    source: Some(path.clone()),
                    cancel: Some(cancel.clone()),
                    speed: None,
                },
                (id, name, path, total, cancel),
            ));
        }
        // Small files jump ahead of large uploads, matching download scheduling.
        items.sort_by_key(|(dispatch, _)| dispatch.bytes > SMALL_FILE_BYTES);
        let (pending, jobs): (Vec<_>, Vec<_>) = items.into_iter().unzip();
        let sender = self.sender("", Arc::default());
        std::thread::Builder::new()
            .name("retty-delivery".into())
            .spawn(move || {
                let mut failed = 0;
                for (id, name, source, total, cancel) in jobs {
                    let mut speed = Speed::default();
                    let result = match &target {
                        Some(target) => target
                            .send_file_with_progress(&source, true, &cancel, |sent| {
                                speed.record(Instant::now(), sent);
                                sender.emit(Event::SendProgress(id, sent, speed.bytes_per_second));
                            })
                            .map(|(path, _)| path),
                        None => (|| {
                            cancel.check()?;
                            let file = disk::open_regular(&source).map_err(|e| e.to_string())?;
                            let path = retty_daemon::cache::deliver(&name, file)
                                .map_err(|e| e.to_string())?;
                            sender.emit(Event::SendProgress(id, total, None));
                            Ok(path.to_string_lossy().into_owned())
                        })(),
                    };
                    failed += usize::from(result.is_err());
                    sender.emit(Event::Sent(id, result));
                }
                sender.emit(Event::SentBatch { failed });
            })
            .map_err(|e| e.to_string())?;
        self.sent.splice(0..0, pending);
        self.clear_search();
        self.search_open = false;
        self.select(Filter::Sent);
        Ok(())
    }

    pub fn cancel_dispatch(&mut self, id: TransferId) {
        if let Some(record) = self.sent.iter().find(|r| r.id == id)
            && let Some(cancel) = &record.cancel
        {
            cancel.cancel();
        }
    }

    pub(super) fn complete_dispatch(&mut self, id: TransferId, result: Result<String, String>) {
        if let Some(record) = self.sent.iter_mut().find(|record| record.id == id) {
            record.cancel = None;
            record.speed = None;
            self.acknowledged_failures.remove(&id);
            let failed = result.is_err();
            record.status = match result {
                Ok(path) => {
                    record.source = None;
                    Delivery::Sent(path)
                }
                Err(e) => Delivery::Failed(e),
            };
            record.time = disk::now();
            if failed {
                self.queue_chime(crate::core::notify::AlertKind::Error);
            }
        }
    }

    pub(super) fn save_dispatches(&mut self) {
        let (mut sent, mut failed) = (0, 0);
        self.sent.retain(|entry| match entry.status {
            Delivery::Sending { .. } => true,
            Delivery::Sent(_) => {
                sent += 1;
                sent <= HISTORY
            }
            Delivery::Failed(_) => {
                failed += 1;
                failed <= HISTORY
            }
        });
        if !self.root.as_os_str().is_empty() && !self.sent_blocked && self.loading.is_none() {
            let records = self
                .sent
                .iter()
                .filter(|entry| matches!(entry.status, Delivery::Sent(_)))
                .cloned()
                .collect();
            self.enqueue(Change::Sent(records));
        }
    }

    pub fn matching_sent(&self) -> impl Iterator<Item = &Dispatch> {
        let query = self.query.text.trim().to_lowercase();
        self.sent.iter().filter(move |record| {
            (self.filter != Filter::Pending || matches!(record.status, Delivery::Sending { .. }))
                && (query.is_empty()
                    || record.name.to_lowercase().contains(&query)
                    || record.machine.to_lowercase().contains(&query))
        })
    }

    pub fn clearable_sent(&self) -> usize {
        self.matching_sent()
            .filter(|record| !matches!(record.status, Delivery::Sending { .. }))
            .count()
    }

    pub fn remove_sent(&mut self, id: TransferId) -> bool {
        let before = self.sent.len();
        self.sent
            .retain(|record| record.id != id || matches!(record.status, Delivery::Sending { .. }));
        if self.sent.len() == before {
            return false;
        }
        self.acknowledged_failures.remove(&id);
        self.save_dispatches();
        true
    }

    pub fn remove_sent_ids(&mut self, ids: &[TransferId]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let before = self.sent.len();
        self.sent.retain(|record| {
            matches!(record.status, Delivery::Sending { .. }) || !ids.contains(&record.id)
        });
        let removed = before.saturating_sub(self.sent.len());
        if removed > 0 {
            for id in ids {
                self.acknowledged_failures.remove(id);
            }
            self.save_dispatches();
        }
        removed
    }
}
