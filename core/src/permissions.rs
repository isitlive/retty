//! Pure, zero-I/O control-plane state machine for post-install and in-settings
//! OS permission checks (`PermissionsCore`).
//!
//! Design invariants:
//! - Zero filesystem, process, thread, wall-clock, or UI dependencies.
//! - Every asynchronous OS probe or folder authorization request carries a
//!   monotonically increasing `probe_id` version fence; stale callbacks are
//!   silently dropped.
//! - Derived views (`effective_status`, `is_ready`, `pending_count`) are
//!   computed on demand so no duplicated mutable state can drift.

/// Target operating system determining which permission checks apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionPlatform {
    MacOs,
    Linux,
    Windows,
}

/// Individual OS permission or directory access item presented in the checklist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PermissionId {
    /// macOS Full Disk Access (`Privacy_AllFiles`). Covers every protected folder.
    FullDiskAccess,
    /// macOS `~/Desktop` (`NSDesktopFolderUsageDescription`).
    Desktop,
    /// macOS `~/Documents` (`NSDocumentsFolderUsageDescription`).
    Documents,
    /// `~/Downloads` (macOS TCC + default file inbox save folder across OSes).
    Downloads,
    /// macOS 15+ Local Network (`NSLocalNetworkUsageDescription`) for LAN SSH.
    LocalNetwork,
    /// Non-macOS local Retty config directory read/write health.
    ConfigDir,
    /// Non-macOS `~/.ssh` readability check (missing directory is not an error).
    SshDir,
}

impl PermissionId {
    pub const fn is_macos_folder(self) -> bool {
        matches!(self, Self::Desktop | Self::Documents | Self::Downloads)
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::FullDiskAccess => "full-disk-access",
            Self::Desktop => "desktop",
            Self::Documents => "documents",
            Self::Downloads => "downloads",
            Self::LocalNetwork => "local-network",
            Self::ConfigDir => "config-dir",
            Self::SshDir => "ssh-dir",
        }
    }
}

/// Concrete macOS System Settings Privacy & Security pane to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPane {
    FullDiskAccess,
    FilesAndFolders,
    LocalNetwork,
}

/// Stored raw status for one permission item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionStatus {
    /// Not yet probed (avoids prematurely triggering macOS TCC dialogs).
    NotChecked,
    /// An async OS probe or interactive system prompt is currently in flight.
    Checking,
    /// Access verified.
    Granted,
    /// Automatically satisfied because Full Disk Access is granted (derived).
    CoveredByFullDisk,
    /// Requires enabling a toggle in OS System Settings (e.g. Full Disk Access).
    NeedsSettings,
    /// Explicitly denied by the OS (`PermissionDenied`); user must re-enable in Settings.
    Denied,
    /// Managed solely in OS System Settings (no preflight status API exists).
    OptionalManaged,
    /// Target directory does not exist on this system; does not block readiness.
    Unavailable,
}

impl PermissionStatus {
    pub const fn is_satisfied(self) -> bool {
        matches!(
            self,
            Self::Granted | Self::CoveredByFullDisk | Self::Unavailable
        )
    }
}

/// Result reported by the Desktop Shell worker for a single probed path/item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeOutcome {
    Granted,
    Denied,
    NeedsSettings,
    Unavailable,
}

impl ProbeOutcome {
    pub const fn into_status(self) -> PermissionStatus {
        match self {
            Self::Granted => PermissionStatus::Granted,
            Self::Denied => PermissionStatus::Denied,
            Self::NeedsSettings => PermissionStatus::NeedsSettings,
            Self::Unavailable => PermissionStatus::Unavailable,
        }
    }
}

/// Snapshot returned by a silent (zero-popup) background probe.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SilentProbeSnapshot {
    pub items: Vec<(PermissionId, ProbeOutcome)>,
}

/// Pure side effects returned by [`PermissionsCore`] for the Desktop Shell to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionEffect {
    /// Run a non-interactive probe on a background thread (never triggers OS popups).
    /// `recheck_folders` only includes macOS folders already determined (`Granted` / `Denied`)
    /// so returning from System Settings refreshes them without triggering new dialogs.
    RunSilentProbe {
        probe_id: u64,
        recheck_folders: Vec<PermissionId>,
    },
    /// Sequentially trigger interactive folder probes (`fs::read_dir`) on a background thread.
    RequestFolders {
        probe_id: u64,
        targets: Vec<PermissionId>,
    },
    /// Open the corresponding macOS System Settings privacy pane.
    OpenSystemSettings(SettingsPane),
    /// Open the post-install permissions onboarding overlay.
    OpenOnboarding,
    /// Persist `permissions_checked_version = Some(current_version)` via DeskDB.
    MarkCheckedForVersion(String),
    /// Close the permissions overlay (returning to Settings if opened from there).
    ClosePanel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemState {
    id: PermissionId,
    raw: PermissionStatus,
}

/// Pure state machine driving post-install permission onboarding and Settings checks.
#[derive(Clone, Debug)]
pub struct PermissionsCore {
    platform: PermissionPlatform,
    current_version: String,
    checked_version: Option<String>,
    /// True until startup probe either opens onboarding or silently records readiness.
    startup_pending: bool,
    panel_open: bool,
    probe_id: u64,
    active_folder_probe: Option<u64>,
    items: Vec<ItemState>,
}

impl PermissionsCore {
    pub fn new(
        platform: PermissionPlatform,
        current_version: impl Into<String>,
        checked_version: Option<String>,
    ) -> Self {
        let current_version = current_version.into();
        let startup_pending = platform == PermissionPlatform::MacOs
            && checked_version.as_deref() != Some(current_version.as_str());
        let items = match platform {
            PermissionPlatform::MacOs => vec![
                ItemState {
                    id: PermissionId::FullDiskAccess,
                    raw: PermissionStatus::NotChecked,
                },
                ItemState {
                    id: PermissionId::Desktop,
                    raw: PermissionStatus::NotChecked,
                },
                ItemState {
                    id: PermissionId::Documents,
                    raw: PermissionStatus::NotChecked,
                },
                ItemState {
                    id: PermissionId::Downloads,
                    raw: PermissionStatus::NotChecked,
                },
                ItemState {
                    id: PermissionId::LocalNetwork,
                    raw: PermissionStatus::OptionalManaged,
                },
            ],
            PermissionPlatform::Linux | PermissionPlatform::Windows => vec![
                ItemState {
                    id: PermissionId::ConfigDir,
                    raw: PermissionStatus::NotChecked,
                },
                ItemState {
                    id: PermissionId::Downloads,
                    raw: PermissionStatus::NotChecked,
                },
                ItemState {
                    id: PermissionId::SshDir,
                    raw: PermissionStatus::NotChecked,
                },
            ],
        };
        Self {
            platform,
            current_version,
            checked_version,
            startup_pending,
            panel_open: false,
            probe_id: 0,
            active_folder_probe: None,
            items,
        }
    }

    pub fn platform(&self) -> PermissionPlatform {
        self.platform
    }

    pub fn current_version(&self) -> &str {
        &self.current_version
    }

    pub fn probe_id(&self) -> u64 {
        self.probe_id
    }

    pub fn set_panel_open(&mut self, open: bool) {
        self.panel_open = open;
    }

    pub fn items(&self) -> Vec<(PermissionId, PermissionStatus)> {
        self.items
            .iter()
            .map(|item| (item.id, self.effective_status(item.id)))
            .collect()
    }

    pub fn effective_status(&self, id: PermissionId) -> PermissionStatus {
        let fda_granted =
            self.raw_status(PermissionId::FullDiskAccess) == PermissionStatus::Granted;
        let raw = self.raw_status(id);
        if id.is_macos_folder() && fda_granted && raw != PermissionStatus::Unavailable {
            return if raw == PermissionStatus::Granted {
                PermissionStatus::Granted
            } else {
                PermissionStatus::CoveredByFullDisk
            };
        }
        raw
    }

    fn raw_status(&self, id: PermissionId) -> PermissionStatus {
        self.items
            .iter()
            .find(|item| item.id == id)
            .map_or(PermissionStatus::Unavailable, |item| item.raw)
    }

    fn set_raw(&mut self, id: PermissionId, status: PermissionStatus) {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.raw = status;
        }
    }

    /// True when every required folder/directory permission is satisfied.
    pub fn is_ready(&self) -> bool {
        match self.platform {
            PermissionPlatform::MacOs => {
                if self.raw_status(PermissionId::FullDiskAccess) == PermissionStatus::Granted {
                    return true;
                }
                [
                    PermissionId::Desktop,
                    PermissionId::Documents,
                    PermissionId::Downloads,
                ]
                .into_iter()
                .all(|id| self.effective_status(id).is_satisfied())
            }
            PermissionPlatform::Linux | PermissionPlatform::Windows => self
                .items
                .iter()
                .all(|item| self.effective_status(item.id).is_satisfied()),
        }
    }

    /// Number of actionable folder/directory permissions still not satisfied.
    pub fn pending_count(&self) -> usize {
        match self.platform {
            PermissionPlatform::MacOs => {
                if self.raw_status(PermissionId::FullDiskAccess) == PermissionStatus::Granted {
                    return 0;
                }
                [
                    PermissionId::Desktop,
                    PermissionId::Documents,
                    PermissionId::Downloads,
                ]
                .into_iter()
                .filter(|&id| !self.effective_status(id).is_satisfied())
                .count()
            }
            PermissionPlatform::Linux | PermissionPlatform::Windows => self
                .items
                .iter()
                .filter(|item| !self.effective_status(item.id).is_satisfied())
                .count(),
        }
    }

    /// True while any silent probe or interactive OS permission dialog is in flight.
    pub fn busy(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.raw == PermissionStatus::Checking)
    }

    /// Folders eligible for one-click interactive authorization on macOS.
    pub fn requestable_folders(&self) -> Vec<PermissionId> {
        if self.platform != PermissionPlatform::MacOs {
            return Vec::new();
        }
        [
            PermissionId::Desktop,
            PermissionId::Documents,
            PermissionId::Downloads,
        ]
        .into_iter()
        .filter(|&id| {
            matches!(
                self.effective_status(id),
                PermissionStatus::NotChecked | PermissionStatus::Checking
            )
        })
        .collect()
    }

    /// Starts a zero-popup probe of OS permission state.
    pub fn start_silent_probe(&mut self) -> Vec<PermissionEffect> {
        if self.active_folder_probe.is_some() {
            // Do not interrupt an interactive macOS folder prompt in flight.
            return Vec::new();
        }
        self.probe_id = self.probe_id.wrapping_add(1);
        let recheck_folders = match self.platform {
            PermissionPlatform::MacOs => {
                if self.raw_status(PermissionId::FullDiskAccess) == PermissionStatus::NotChecked {
                    self.set_raw(PermissionId::FullDiskAccess, PermissionStatus::Checking);
                }
                self.items
                    .iter()
                    .filter(|item| {
                        item.id.is_macos_folder()
                            && matches!(
                                item.raw,
                                PermissionStatus::Granted | PermissionStatus::Denied
                            )
                    })
                    .map(|item| item.id)
                    .collect()
            }
            PermissionPlatform::Linux | PermissionPlatform::Windows => {
                for item in &mut self.items {
                    item.raw = PermissionStatus::Checking;
                }
                Vec::new()
            }
        };
        vec![PermissionEffect::RunSilentProbe {
            probe_id: self.probe_id,
            recheck_folders,
        }]
    }

    /// Applies results of a silent probe, dropping stale probe IDs.
    pub fn on_silent_probe_finished(
        &mut self,
        probe_id: u64,
        snapshot: SilentProbeSnapshot,
    ) -> Vec<PermissionEffect> {
        if probe_id != self.probe_id {
            return Vec::new();
        }
        for (id, outcome) in snapshot.items {
            self.set_raw(id, outcome.into_status());
        }
        let mut effects = Vec::new();
        if self.startup_pending {
            self.startup_pending = false;
            if self.is_ready() {
                self.checked_version = Some(self.current_version.clone());
                effects.push(PermissionEffect::MarkCheckedForVersion(
                    self.current_version.clone(),
                ));
            } else if self.platform == PermissionPlatform::MacOs {
                self.panel_open = true;
                effects.push(PermissionEffect::OpenOnboarding);
            }
        } else if self.is_ready()
            && self.checked_version.as_deref() != Some(self.current_version.as_str())
        {
            self.checked_version = Some(self.current_version.clone());
            effects.push(PermissionEffect::MarkCheckedForVersion(
                self.current_version.clone(),
            ));
        }
        effects
    }

    /// Requests a single permission item (triggers macOS dialog or opens System Settings).
    pub fn request_one(&mut self, id: PermissionId) -> Vec<PermissionEffect> {
        match id {
            PermissionId::FullDiskAccess => {
                vec![PermissionEffect::OpenSystemSettings(
                    SettingsPane::FullDiskAccess,
                )]
            }
            PermissionId::LocalNetwork => {
                vec![PermissionEffect::OpenSystemSettings(
                    SettingsPane::LocalNetwork,
                )]
            }
            PermissionId::Desktop | PermissionId::Documents | PermissionId::Downloads
                if self.platform == PermissionPlatform::MacOs =>
            {
                match self.effective_status(id) {
                    PermissionStatus::Granted
                    | PermissionStatus::CoveredByFullDisk
                    | PermissionStatus::Unavailable => Vec::new(),
                    PermissionStatus::Denied | PermissionStatus::NeedsSettings => {
                        vec![PermissionEffect::OpenSystemSettings(
                            SettingsPane::FilesAndFolders,
                        )]
                    }
                    PermissionStatus::NotChecked
                    | PermissionStatus::Checking
                    | PermissionStatus::OptionalManaged => {
                        self.probe_id = self.probe_id.wrapping_add(1);
                        self.active_folder_probe = Some(self.probe_id);
                        self.set_raw(id, PermissionStatus::Checking);
                        vec![PermissionEffect::RequestFolders {
                            probe_id: self.probe_id,
                            targets: vec![id],
                        }]
                    }
                }
            }
            _ => self.start_silent_probe(),
        }
    }

    /// Requests all remaining macOS folder permissions sequentially in one flow,
    /// or opens System Settings if any folder was previously denied.
    pub fn request_all_folders(&mut self) -> Vec<PermissionEffect> {
        if self.platform != PermissionPlatform::MacOs {
            return self.start_silent_probe();
        }
        if self.is_ready() {
            return Vec::new();
        }
        let targets: Vec<PermissionId> = [
            PermissionId::Desktop,
            PermissionId::Documents,
            PermissionId::Downloads,
        ]
        .into_iter()
        .filter(|&id| {
            matches!(
                self.effective_status(id),
                PermissionStatus::NotChecked | PermissionStatus::Checking
            )
        })
        .collect();
        if targets.is_empty() {
            // Remaining unsatisfied folders were explicitly denied by the user earlier.
            return vec![PermissionEffect::OpenSystemSettings(
                SettingsPane::FilesAndFolders,
            )];
        }
        self.probe_id = self.probe_id.wrapping_add(1);
        self.active_folder_probe = Some(self.probe_id);
        for &id in &targets {
            self.set_raw(id, PermissionStatus::Checking);
        }
        vec![PermissionEffect::RequestFolders {
            probe_id: self.probe_id,
            targets,
        }]
    }

    /// Re-checks FDA silently and re-probes any previously checked/denied macOS folders
    /// (on macOS, if a folder was granted in System Settings, `read_dir` succeeds silently).
    pub fn recheck_all(&mut self) -> Vec<PermissionEffect> {
        self.active_folder_probe = None;
        if self.platform != PermissionPlatform::MacOs {
            return self.start_silent_probe();
        }
        self.probe_id = self.probe_id.wrapping_add(1);
        self.set_raw(PermissionId::FullDiskAccess, PermissionStatus::Checking);
        let recheck_folders = self
            .items
            .iter()
            .filter(|item| {
                item.id.is_macos_folder()
                    && matches!(
                        item.raw,
                        PermissionStatus::Granted | PermissionStatus::Denied
                    )
            })
            .map(|item| item.id)
            .collect();
        vec![PermissionEffect::RunSilentProbe {
            probe_id: self.probe_id,
            recheck_folders,
        }]
    }

    /// Streams one folder's result during a sequential authorization batch.
    pub fn on_folder_result(
        &mut self,
        probe_id: u64,
        id: PermissionId,
        outcome: ProbeOutcome,
    ) -> Vec<PermissionEffect> {
        if probe_id != self.probe_id {
            return Vec::new();
        }
        self.set_raw(id, outcome.into_status());
        let mut effects = Vec::new();
        if self.is_ready() && self.checked_version.as_deref() != Some(self.current_version.as_str())
        {
            self.checked_version = Some(self.current_version.clone());
            effects.push(PermissionEffect::MarkCheckedForVersion(
                self.current_version.clone(),
            ));
        }
        effects
    }

    /// Marks the active sequential folder batch complete.
    pub fn on_folder_batch_finished(&mut self, probe_id: u64) {
        if self.active_folder_probe == Some(probe_id) {
            self.active_folder_probe = None;
        }
        if probe_id == self.probe_id {
            for item in &mut self.items {
                if item.raw == PermissionStatus::Checking {
                    item.raw = PermissionStatus::NotChecked;
                }
            }
        }
    }

    /// Re-probes silently when the window regains focus (e.g. returning from macOS System Settings).
    pub fn on_window_focused(&mut self) -> Vec<PermissionEffect> {
        if !self.panel_open || self.active_folder_probe.is_some() {
            return Vec::new();
        }
        self.start_silent_probe()
    }

    /// Completes or defers the permissions check for the installed version and closes the panel.
    pub fn dismiss(&mut self) -> Vec<PermissionEffect> {
        self.startup_pending = false;
        self.panel_open = false;
        let mut effects = Vec::new();
        if self.checked_version.as_deref() != Some(self.current_version.as_str()) {
            self.checked_version = Some(self.current_version.clone());
            effects.push(PermissionEffect::MarkCheckedForVersion(
                self.current_version.clone(),
            ));
        }
        effects.push(PermissionEffect::ClosePanel);
        effects
    }

    /// Opens the permissions check manually (from Settings or app menu) and refreshes state.
    pub fn open_manual(&mut self) -> Vec<PermissionEffect> {
        self.startup_pending = false;
        self.panel_open = true;
        self.start_silent_probe()
    }

    /// Helper for deterministic preview scenes or tests that want an explicit state snapshot.
    pub fn apply_preview_states(&mut self, states: &[(PermissionId, PermissionStatus)]) {
        self.probe_id = self.probe_id.wrapping_add(1);
        self.startup_pending = false;
        self.active_folder_probe = None;
        for &(id, status) in states {
            self.set_raw(id, status);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_macos_install_opens_onboarding_when_full_disk_access_missing() {
        let mut core = PermissionsCore::new(PermissionPlatform::MacOs, "2.2.3", None);
        let effects = core.start_silent_probe();
        assert_eq!(
            effects,
            vec![PermissionEffect::RunSilentProbe {
                probe_id: 1,
                recheck_folders: vec![],
            }]
        );
        assert!(!core.is_ready());
        assert_eq!(core.pending_count(), 3);

        let effects = core.on_silent_probe_finished(
            1,
            SilentProbeSnapshot {
                items: vec![(PermissionId::FullDiskAccess, ProbeOutcome::NeedsSettings)],
            },
        );
        assert_eq!(effects, vec![PermissionEffect::OpenOnboarding]);
        assert_eq!(
            core.effective_status(PermissionId::FullDiskAccess),
            PermissionStatus::NeedsSettings
        );
        assert_eq!(
            core.effective_status(PermissionId::Desktop),
            PermissionStatus::NotChecked
        );
    }

    #[test]
    fn fresh_macos_install_stays_silent_when_full_disk_access_already_granted() {
        let mut core = PermissionsCore::new(PermissionPlatform::MacOs, "2.2.3", None);
        let _ = core.start_silent_probe();
        let effects = core.on_silent_probe_finished(
            1,
            SilentProbeSnapshot {
                items: vec![(PermissionId::FullDiskAccess, ProbeOutcome::Granted)],
            },
        );
        assert_eq!(
            effects,
            vec![PermissionEffect::MarkCheckedForVersion("2.2.3".into())]
        );
        assert!(core.is_ready());
        assert_eq!(core.pending_count(), 0);
        assert_eq!(
            core.effective_status(PermissionId::Desktop),
            PermissionStatus::CoveredByFullDisk
        );
        assert_eq!(
            core.effective_status(PermissionId::Documents),
            PermissionStatus::CoveredByFullDisk
        );
        assert_eq!(
            core.effective_status(PermissionId::Downloads),
            PermissionStatus::CoveredByFullDisk
        );
    }

    #[test]
    fn upgrade_rechecks_when_version_changes_and_skips_for_same_version() {
        // Same version already checked -> never auto-opens onboarding.
        let mut same =
            PermissionsCore::new(PermissionPlatform::MacOs, "2.2.3", Some("2.2.3".into()));
        let _ = same.start_silent_probe();
        let effects = same.on_silent_probe_finished(
            1,
            SilentProbeSnapshot {
                items: vec![(PermissionId::FullDiskAccess, ProbeOutcome::NeedsSettings)],
            },
        );
        assert!(effects.is_empty());

        // Upgraded version -> auto-opens onboarding when FDA is missing.
        let mut upgraded =
            PermissionsCore::new(PermissionPlatform::MacOs, "2.2.4", Some("2.2.3".into()));
        let _ = upgraded.start_silent_probe();
        let effects = upgraded.on_silent_probe_finished(
            1,
            SilentProbeSnapshot {
                items: vec![(PermissionId::FullDiskAccess, ProbeOutcome::NeedsSettings)],
            },
        );
        assert_eq!(effects, vec![PermissionEffect::OpenOnboarding]);
    }

    #[test]
    fn sequential_folder_grant_handles_mixed_outcomes_and_stale_probe_fence() {
        let mut core = PermissionsCore::new(PermissionPlatform::MacOs, "2.2.3", None);
        let _ = core.start_silent_probe();
        let _ = core.on_silent_probe_finished(
            1,
            SilentProbeSnapshot {
                items: vec![(PermissionId::FullDiskAccess, ProbeOutcome::NeedsSettings)],
            },
        );

        let effects = core.request_all_folders();
        assert_eq!(
            effects,
            vec![PermissionEffect::RequestFolders {
                probe_id: 2,
                targets: vec![
                    PermissionId::Desktop,
                    PermissionId::Documents,
                    PermissionId::Downloads,
                ],
            }]
        );
        assert!(core.busy());

        // Stale probe callback (probe_id=1) must be silently dropped.
        assert!(
            core.on_folder_result(1, PermissionId::Desktop, ProbeOutcome::Denied)
                .is_empty()
        );
        assert_eq!(
            core.effective_status(PermissionId::Desktop),
            PermissionStatus::Checking
        );

        // Live results stream in one by one.
        assert!(
            core.on_folder_result(2, PermissionId::Desktop, ProbeOutcome::Granted)
                .is_empty()
        );
        assert!(
            core.on_folder_result(2, PermissionId::Documents, ProbeOutcome::Denied)
                .is_empty()
        );
        assert!(
            core.on_folder_result(2, PermissionId::Downloads, ProbeOutcome::Granted)
                .is_empty()
        );
        core.on_folder_batch_finished(2);
        assert!(!core.busy());
        assert!(!core.is_ready());
        assert_eq!(core.pending_count(), 1);

        // Requesting a denied folder opens macOS Files & Folders System Settings.
        assert_eq!(
            core.request_one(PermissionId::Documents),
            vec![PermissionEffect::OpenSystemSettings(
                SettingsPane::FilesAndFolders
            )]
        );
        // Requesting all remaining when only denied folders remain opens Settings.
        assert_eq!(
            core.request_all_folders(),
            vec![PermissionEffect::OpenSystemSettings(
                SettingsPane::FilesAndFolders
            )]
        );

        // Returning from System Settings after enabling Full Disk Access resolves everything live.
        let focus_effects = core.on_window_focused();
        assert_eq!(
            focus_effects,
            vec![PermissionEffect::RunSilentProbe {
                probe_id: 3,
                recheck_folders: vec![
                    PermissionId::Desktop,
                    PermissionId::Documents,
                    PermissionId::Downloads,
                ],
            }]
        );
        let done = core.on_silent_probe_finished(
            3,
            SilentProbeSnapshot {
                items: vec![(PermissionId::FullDiskAccess, ProbeOutcome::Granted)],
            },
        );
        assert_eq!(
            done,
            vec![PermissionEffect::MarkCheckedForVersion("2.2.3".into())]
        );
        assert!(core.is_ready());
        assert_eq!(core.pending_count(), 0);
        assert_eq!(
            core.effective_status(PermissionId::Documents),
            PermissionStatus::CoveredByFullDisk
        );
    }

    #[test]
    fn linux_and_windows_never_auto_open_onboarding_and_report_dir_health() {
        for platform in [PermissionPlatform::Linux, PermissionPlatform::Windows] {
            let mut core = PermissionsCore::new(platform, "2.2.3", None);
            let effects = core.start_silent_probe();
            assert_eq!(
                effects,
                vec![PermissionEffect::RunSilentProbe {
                    probe_id: 1,
                    recheck_folders: vec![],
                }]
            );
            let after = core.on_silent_probe_finished(
                1,
                SilentProbeSnapshot {
                    items: vec![
                        (PermissionId::ConfigDir, ProbeOutcome::Granted),
                        (PermissionId::Downloads, ProbeOutcome::Granted),
                        (PermissionId::SshDir, ProbeOutcome::Unavailable),
                    ],
                },
            );
            assert!(
                !after.contains(&PermissionEffect::OpenOnboarding),
                "non-macOS platforms must not auto-open macOS onboarding"
            );
            assert!(core.is_ready());
            assert_eq!(core.pending_count(), 0);
        }
    }
}
