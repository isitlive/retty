//! Desktop Shell OS permission probes, interactive macOS folder prompt runner,
//! and macOS System Settings deep links for [`crate::core::permissions::PermissionsCore`].

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use crate::app::{AppState, Panel};
use crate::config::{config_dir, home_dir};
use crate::core::permissions::{
    PermissionEffect, PermissionId, PermissionPlatform, PermissionsCore, ProbeOutcome,
    SettingsPane, SilentProbeSnapshot,
};
use crate::terminal::{SharedWaker, wake};

pub const fn current_platform() -> PermissionPlatform {
    #[cfg(target_os = "macos")]
    {
        PermissionPlatform::MacOs
    }
    #[cfg(target_os = "windows")]
    {
        PermissionPlatform::Windows
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        PermissionPlatform::Linux
    }
}

pub enum WorkerEvent {
    SilentProbeFinished {
        probe_id: u64,
        snapshot: SilentProbeSnapshot,
    },
    FolderResult {
        probe_id: u64,
        id: PermissionId,
        outcome: ProbeOutcome,
    },
    FolderBatchFinished {
        probe_id: u64,
    },
}

/// Holds the pure [`PermissionsCore`] alongside its background probe channel.
pub struct PermissionsRuntime {
    pub core: PermissionsCore,
    tx: mpsc::Sender<WorkerEvent>,
    rx: mpsc::Receiver<WorkerEvent>,
    waker: SharedWaker,
}

impl PermissionsRuntime {
    pub fn new(
        platform: PermissionPlatform,
        current_version: impl Into<String>,
        checked_version: Option<String>,
        waker: SharedWaker,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            core: PermissionsCore::new(platform, current_version, checked_version),
            tx,
            rx,
            waker,
        }
    }

    pub fn set_waker(&mut self, waker: SharedWaker) {
        self.waker = waker;
    }

    /// Drains any completed background probe messages and feeds them back into [`PermissionsCore`].
    pub fn drain(&mut self) -> (bool, Vec<PermissionEffect>) {
        let mut changed = false;
        let mut effects = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            changed = true;
            match msg {
                WorkerEvent::SilentProbeFinished { probe_id, snapshot } => {
                    effects.extend(self.core.on_silent_probe_finished(probe_id, snapshot));
                }
                WorkerEvent::FolderResult {
                    probe_id,
                    id,
                    outcome,
                } => {
                    effects.extend(self.core.on_folder_result(probe_id, id, outcome));
                }
                WorkerEvent::FolderBatchFinished { probe_id } => {
                    self.core.on_folder_batch_finished(probe_id);
                }
            }
        }
        (changed, effects)
    }

    /// Spawns a non-interactive probe thread (never triggers OS permission dialogs).
    pub fn spawn_silent_probe(
        &self,
        probe_id: u64,
        recheck_folders: Vec<PermissionId>,
        download_dir: Option<PathBuf>,
    ) {
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let platform = self.core.platform();
        std::thread::Builder::new()
            .name("retty-perm-probe".into())
            .spawn(move || {
                let snapshot =
                    run_silent_probe(platform, &recheck_folders, download_dir.as_deref());
                let _ = tx.send(WorkerEvent::SilentProbeFinished { probe_id, snapshot });
                wake(&waker);
            })
            .ok();
    }

    /// Sequentially triggers interactive folder access checks so macOS displays
    /// one clean permission dialog at a time and updates each row immediately.
    pub fn spawn_folder_requests(
        &self,
        probe_id: u64,
        targets: Vec<PermissionId>,
        download_dir: Option<PathBuf>,
    ) {
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::Builder::new()
            .name("retty-perm-request".into())
            .spawn(move || {
                for id in targets {
                    let outcome = probe_folder_target(id, download_dir.as_deref());
                    let _ = tx.send(WorkerEvent::FolderResult {
                        probe_id,
                        id,
                        outcome,
                    });
                    wake(&waker);
                }
                let _ = tx.send(WorkerEvent::FolderBatchFinished { probe_id });
                wake(&waker);
            })
            .ok();
    }
}

/// Resolves the enclosing `Retty.app` bundle on macOS (or current executable fallback).
pub fn app_bundle_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    #[cfg(target_os = "macos")]
    {
        for ancestor in exe.ancestors() {
            if ancestor.extension().and_then(|ext| ext.to_str()) == Some("app") {
                return Some(ancestor.to_path_buf());
            }
        }
    }
    Some(exe)
}

/// Opens the requested macOS System Settings Privacy & Security pane directly.
pub fn open_system_settings(pane: SettingsPane) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let url = match pane {
            SettingsPane::FullDiskAccess => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"
            }
            SettingsPane::FilesAndFolders => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"
            }
            SettingsPane::LocalNetwork => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork"
            }
        };
        std::process::Command::new("/usr/bin/open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pane;
        Ok(())
    }
}

/// Returns the user-facing display path for a permission item.
pub fn item_path_display(id: PermissionId, custom_download_dir: Option<&Path>) -> Option<String> {
    match id {
        PermissionId::FullDiskAccess | PermissionId::LocalNetwork => None,
        PermissionId::Desktop => Some("~/Desktop".to_owned()),
        PermissionId::Documents => Some("~/Documents".to_owned()),
        PermissionId::Downloads => Some(match custom_download_dir {
            Some(dir) => dir.to_string_lossy().into_owned(),
            None => "~/Downloads".to_owned(),
        }),
        PermissionId::ConfigDir => Some(config_dir().to_string_lossy().into_owned()),
        PermissionId::SshDir => Some("~/.ssh".to_owned()),
    }
}

fn folder_path(id: PermissionId, custom_download_dir: Option<&Path>) -> Option<PathBuf> {
    let home = home_dir();
    match id {
        PermissionId::Desktop => Some(home.join("Desktop")),
        PermissionId::Documents => Some(home.join("Documents")),
        PermissionId::Downloads => Some(
            custom_download_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(|| home.join("Downloads")),
        ),
        PermissionId::ConfigDir => Some(config_dir()),
        PermissionId::SshDir => Some(home.join(".ssh")),
        PermissionId::FullDiskAccess | PermissionId::LocalNetwork => None,
    }
}

fn probe_directory_read(path: &Path) -> ProbeOutcome {
    match fs::read_dir(path) {
        Ok(mut entries) => {
            // Touch one entry to ensure macOS TCC evaluates directory listing.
            let _ = entries.next();
            ProbeOutcome::Granted
        }
        Err(err) if err.kind() == ErrorKind::NotFound => ProbeOutcome::Unavailable,
        Err(err) if err.kind() == ErrorKind::PermissionDenied => ProbeOutcome::Denied,
        Err(_) => ProbeOutcome::Denied,
    }
}

fn probe_folder_target(id: PermissionId, custom_download_dir: Option<&Path>) -> ProbeOutcome {
    let Some(path) = folder_path(id, custom_download_dir) else {
        return ProbeOutcome::Unavailable;
    };
    probe_directory_read(&path)
}

#[cfg(target_os = "macos")]
fn probe_macos_full_disk_access() -> ProbeOutcome {
    let home = home_dir();
    // Read-only probe against strictly Full-Disk-Access-gated TCC canary paths.
    // macOS never displays an interactive popup for these paths: `Ok` means Full Disk
    // Access is enabled; `PermissionDenied` means it is not yet enabled.
    let canaries = [
        home.join("Library/Application Support/com.apple.TCC/TCC.db"),
        PathBuf::from("/Library/Application Support/com.apple.TCC/TCC.db"),
        home.join("Library/Safari/Bookmarks.plist"),
    ];
    for path in canaries {
        match fs::File::open(&path) {
            Ok(_) => return ProbeOutcome::Granted,
            Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                return ProbeOutcome::NeedsSettings;
            }
            Err(_) => continue,
        }
    }
    ProbeOutcome::NeedsSettings
}

fn run_silent_probe(
    platform: PermissionPlatform,
    recheck_folders: &[PermissionId],
    custom_download_dir: Option<&Path>,
) -> SilentProbeSnapshot {
    let mut items = Vec::new();
    match platform {
        PermissionPlatform::MacOs => {
            #[cfg(target_os = "macos")]
            let fda = probe_macos_full_disk_access();
            #[cfg(not(target_os = "macos"))]
            let fda = ProbeOutcome::NeedsSettings;
            items.push((PermissionId::FullDiskAccess, fda));
            if fda == ProbeOutcome::Granted {
                // Full Disk Access is enabled, so probing folders never shows popups.
                for id in [
                    PermissionId::Desktop,
                    PermissionId::Documents,
                    PermissionId::Downloads,
                ] {
                    items.push((id, probe_folder_target(id, custom_download_dir)));
                }
            } else {
                for &id in recheck_folders {
                    items.push((id, probe_folder_target(id, custom_download_dir)));
                }
            }
        }
        PermissionPlatform::Linux | PermissionPlatform::Windows => {
            let cfg_dir = config_dir();
            let cfg_outcome = if cfg_dir.exists() {
                probe_directory_read(&cfg_dir)
            } else if cfg_dir
                .parent()
                .is_some_and(|parent| probe_directory_read(parent) == ProbeOutcome::Granted)
            {
                ProbeOutcome::Granted
            } else {
                ProbeOutcome::Denied
            };
            items.push((PermissionId::ConfigDir, cfg_outcome));
            items.push((
                PermissionId::Downloads,
                probe_folder_target(PermissionId::Downloads, custom_download_dir),
            ));
            items.push((
                PermissionId::SshDir,
                probe_folder_target(PermissionId::SshDir, custom_download_dir),
            ));
        }
    }
    SilentProbeSnapshot { items }
}

impl AppState {
    #[cfg(target_os = "macos")]
    pub fn start_permissions_startup_probe(&mut self) {
        let effects = self.permissions.core.start_silent_probe();
        self.apply_permission_effects(effects);
    }

    pub fn open_permissions(&mut self, onboarding: bool) {
        if onboarding {
            self.begin_panel();
            self.panel = Panel::Permissions { onboarding: true };
            let effects = self.permissions.core.open_manual();
            self.apply_permission_effects(effects);
        } else {
            if !matches!(self.panel, Panel::Settings(_)) {
                self.open_settings();
            }
            self.settings_tab(crate::manage::SettingsTab::Permissions);
        }
    }

    pub fn request_permission(&mut self, id: PermissionId) {
        let effects = self.permissions.core.request_one(id);
        self.apply_permission_effects(effects);
    }

    pub fn request_all_folder_permissions(&mut self) {
        let effects = self.permissions.core.request_all_folders();
        self.apply_permission_effects(effects);
    }

    pub fn recheck_permissions(&mut self) {
        let effects = self.permissions.core.recheck_all();
        self.apply_permission_effects(effects);
    }

    pub fn reveal_app_bundle(&mut self, tx: &mut rune::Tx) {
        let Some(path) = app_bundle_path() else {
            return;
        };
        if let Err(error) = tx.reveal_path(path) {
            self.warn(tr!("file.revealError", error = error));
        }
    }

    pub fn permissions_window_focused(&mut self) {
        let effects = self.permissions.core.on_window_focused();
        self.apply_permission_effects(effects);
    }

    pub(crate) fn poll_permissions(&mut self) -> bool {
        let (changed, effects) = self.permissions.drain();
        if !effects.is_empty() {
            self.apply_permission_effects(effects);
            return true;
        }
        changed
    }

    pub(crate) fn apply_permission_effects(&mut self, effects: Vec<PermissionEffect>) {
        self.run_permission_effects(effects, true);
    }

    pub(crate) fn apply_permission_effects_without_close(
        &mut self,
        effects: Vec<PermissionEffect>,
    ) {
        self.run_permission_effects(effects, false);
    }

    fn run_permission_effects(&mut self, effects: Vec<PermissionEffect>, allow_close: bool) {
        for effect in effects {
            match effect {
                PermissionEffect::RunSilentProbe {
                    probe_id,
                    recheck_folders,
                } => {
                    self.permissions.spawn_silent_probe(
                        probe_id,
                        recheck_folders,
                        self.config.download_dir.clone(),
                    );
                }
                PermissionEffect::RequestFolders { probe_id, targets } => {
                    self.permissions.spawn_folder_requests(
                        probe_id,
                        targets,
                        self.config.download_dir.clone(),
                    );
                }
                PermissionEffect::OpenSystemSettings(pane) => {
                    if let Err(error) = open_system_settings(pane) {
                        self.warn(tr!("permissions.openSettingsError", error = error));
                    }
                }
                PermissionEffect::OpenOnboarding => {
                    if matches!(self.panel, Panel::None)
                        && self.confirm_delete.is_none()
                        && self.closing.is_none()
                    {
                        self.begin_panel();
                        self.panel = Panel::Permissions { onboarding: true };
                    }
                }
                PermissionEffect::MarkCheckedForVersion(version) => {
                    if self.config.permissions_checked_version.as_deref() != Some(version.as_str())
                    {
                        self.config.permissions_checked_version = Some(version);
                        self.save();
                    }
                }
                PermissionEffect::ClosePanel
                    if allow_close && matches!(self.panel, Panel::Permissions { .. }) =>
                {
                    self.dismiss_panel();
                }
                PermissionEffect::ClosePanel => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_directory_read_distinguishes_existing_and_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(probe_directory_read(dir.path()), ProbeOutcome::Granted);
        assert_eq!(
            probe_directory_read(&dir.path().join("does-not-exist")),
            ProbeOutcome::Unavailable
        );
    }

    #[test]
    fn non_macos_silent_probe_reports_config_downloads_and_ssh() {
        let snap = run_silent_probe(PermissionPlatform::Linux, &[], None);
        assert!(
            snap.items
                .iter()
                .any(|(id, _)| *id == PermissionId::ConfigDir)
        );
        assert!(
            snap.items
                .iter()
                .any(|(id, _)| *id == PermissionId::Downloads)
        );
        assert!(snap.items.iter().any(|(id, _)| *id == PermissionId::SshDir));
    }
}
