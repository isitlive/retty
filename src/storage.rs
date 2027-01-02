//! Atomically persist only the latest complete workspace. fsync may take seconds on
//! slow volumes, so the Rune thread only replaces a pending value and signals the writer.
use crate::config::{AppConfig, RuntimeState};
use crate::terminal::{SharedWaker, wake};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

type Pending = Arc<Mutex<Option<(AppConfig, RuntimeState)>>>;

pub struct Storage {
    pub initial: RuntimeState,
    pending: Pending,
    signal: Option<mpsc::SyncSender<()>>,
    worker: Option<JoinHandle<()>>,
    errors: mpsc::Receiver<String>,
}

impl Storage {
    pub fn open(dir: &Path, waker: SharedWaker) -> Result<(AppConfig, Self), String> {
        let config_path = dir.join("config.json");
        let state_path = dir.join("state.json");
        let config = AppConfig::load_from(&config_path)
            .map_err(|e| tr!("config.read", path = config_path.display(), error = e))?;
        let initial = RuntimeState::load_from(&state_path)
            .map_err(|e| tr!("config.read", path = state_path.display(), error = e))?;
        let (signal, rx) = mpsc::sync_channel(1);
        let (report, errors) = mpsc::channel();
        let pending: Pending = Arc::default();
        let queue = pending.clone();
        let initial_config = config.clone();
        let initial_state = initial.clone();
        let worker = thread::Builder::new()
            .name("retty-save".into())
            .spawn(move || {
                let mut previous = Some((initial_config, initial_state));
                while rx.recv().is_ok() {
                    let Some((config, state)) = queue.lock().unwrap().take() else {
                        continue;
                    };
                    let result = (|| {
                        if previous.as_ref().is_none_or(|(c, _)| c != &config) {
                            config.save(&config_path)?;
                        }
                        if previous.as_ref().is_none_or(|(_, s)| s != &state) {
                            state.save(&state_path)?;
                        }
                        std::io::Result::Ok(())
                    })();
                    if let Err(e) = result {
                        previous = None;
                        let _ = report.send(tr!("config.save", error = e));
                        wake(&waker);
                    } else {
                        previous = Some((config, state));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok((
            config,
            Self {
                initial,
                pending,
                signal: Some(signal),
                worker: Some(worker),
                errors,
            },
        ))
    }

    pub fn save(&self, config: &AppConfig, state: RuntimeState) {
        *self.pending.lock().unwrap() = Some((config.clone(), state));
        if let Some(tx) = &self.signal {
            let _ = tx.try_send(());
        }
    }
    pub fn error(&self) -> Option<String> {
        self.errors.try_iter().last()
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        drop(self.signal.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn unchanged_open_and_save_performs_zero_disk_writes() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.json");
        let state_path = dir.path().join("state.json");

        // Fresh empty directory: open + save unchanged default does 0 writes.
        {
            let (cfg, storage) = Storage::open(dir.path(), Arc::new(Mutex::new(None))).unwrap();
            storage.save(&cfg, storage.initial.clone());
        }
        assert!(
            !config_path.exists(),
            "unchanged startup must not write config.json"
        );
        assert!(
            !state_path.exists(),
            "unchanged startup must not write state.json"
        );

        // Pre-existing valid files: open + save unchanged leaves both files untouched (same inode/mtime).
        let mut initial_cfg = AppConfig::default();
        initial_cfg.repair();
        initial_cfg.save(&config_path).unwrap();
        let initial_state = RuntimeState::default();
        initial_state.save(&state_path).unwrap();

        #[cfg(unix)]
        let (cfg_ino_before, state_ino_before) = {
            use std::os::unix::fs::MetadataExt;
            (
                std::fs::metadata(&config_path).unwrap().ino(),
                std::fs::metadata(&state_path).unwrap().ino(),
            )
        };
        let cfg_mtime_before = std::fs::metadata(&config_path).unwrap().modified().unwrap();
        let state_mtime_before = std::fs::metadata(&state_path).unwrap().modified().unwrap();

        {
            let (cfg, storage) = Storage::open(dir.path(), Arc::new(Mutex::new(None))).unwrap();
            storage.save(&cfg, storage.initial.clone());
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                std::fs::metadata(&config_path).unwrap().ino(),
                cfg_ino_before,
                "config.json must not be atomically replaced when unchanged"
            );
            assert_eq!(
                std::fs::metadata(&state_path).unwrap().ino(),
                state_ino_before,
                "state.json must not be atomically replaced when unchanged"
            );
        }
        assert_eq!(
            std::fs::metadata(&config_path).unwrap().modified().unwrap(),
            cfg_mtime_before
        );
        assert_eq!(
            std::fs::metadata(&state_path).unwrap().modified().unwrap(),
            state_mtime_before
        );

        // Mutating only config writes config.json without rewriting state.json.
        {
            let (mut cfg, storage) = Storage::open(dir.path(), Arc::new(Mutex::new(None))).unwrap();
            cfg.notify_hud = !cfg.notify_hud;
            storage.save(&cfg, storage.initial.clone());
        }
        let reloaded = AppConfig::load_from(&config_path).unwrap();
        assert_eq!(reloaded.notify_hud, !initial_cfg.notify_hud);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                std::fs::metadata(&state_path).unwrap().ino(),
                state_ino_before,
                "unchanged state.json must not be rewritten when only config changed"
            );
        }
    }

    #[test]
    fn corrupt_files_still_fail_open_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.json");
        std::fs::write(&config_path, b"{corrupt").unwrap();
        let err = Storage::open(dir.path(), Arc::new(Mutex::new(None)));
        assert!(err.is_err());
        assert_eq!(std::fs::read(&config_path).unwrap(), b"{corrupt");
    }
}
