//! Atomic Unix portable-bundle replacement and rollback covering `retty`,
//! `retty-daemon`, and `daemons/`.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::Path;

use super::replace_file_atomic;

fn copy_dir_files(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst).map_err(|e| format!("create backup dir {}: {e}", dst.display()))?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_file()
            && let Some(name) = path.file_name()
        {
            fs::copy(&path, dst.join(name))
                .map_err(|e| format!("backup {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn sync_payload_dir(staged_dir: &Path, target_dir: &Path) -> Result<(), String> {
    if !staged_dir.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(target_dir).map_err(|e| format!("create {}: {e}", target_dir.display()))?;
    let mut expected: HashSet<OsString> = HashSet::new();
    for entry in fs::read_dir(staged_dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_file()
            && let Some(name) = path.file_name()
        {
            replace_file_atomic(&path, &target_dir.join(name))?;
            expected.insert(name.to_os_string());
        }
    }
    // Remove stale payloads from prior releases so an updated desktop never
    // leaves obsolete daemon binaries behind.
    if target_dir.is_dir() {
        for entry in fs::read_dir(target_dir).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.is_file()
                && let Some(name) = path.file_name()
                && !expected.contains(name)
            {
                fs::remove_file(&path)
                    .map_err(|e| format!("remove stale {}: {e}", path.display()))?;
            }
        }
    }
    Ok(())
}

fn restore_payload_dir(backup_dir: &Path, target_dir: &Path, existed: bool) {
    if !existed {
        let _ = fs::remove_dir_all(target_dir);
        return;
    }
    if backup_dir.is_dir() {
        let _ = sync_payload_dir(backup_dir, target_dir);
    }
}

pub(super) fn atomic_replace_unix_portable(
    target_dir: &Path,
    staged_root: &Path,
    stage: &Path,
) -> Result<(), String> {
    let backup_root = stage.join("backup");
    fs::create_dir_all(&backup_root).map_err(|e| format!("create backup root: {e}"))?;

    let bins = ["retty", "retty-daemon"];
    let mut bin_existed = [false; 2];
    for (idx, name) in bins.iter().enumerate() {
        let src = target_dir.join(name);
        if src.is_file() {
            bin_existed[idx] = true;
            fs::copy(&src, backup_root.join(name))
                .map_err(|e| format!("backup current {name}: {e}"))?;
        }
    }

    let daemons_existed = target_dir.join("daemons").is_dir();
    copy_dir_files(&target_dir.join("daemons"), &backup_root.join("daemons"))?;

    let apply = || -> Result<(), String> {
        replace_file_atomic(&staged_root.join("retty"), &target_dir.join("retty"))?;
        let staged_daemon = staged_root.join("retty-daemon");
        if staged_daemon.is_file() {
            replace_file_atomic(&staged_daemon, &target_dir.join("retty-daemon"))?;
        }
        sync_payload_dir(&staged_root.join("daemons"), &target_dir.join("daemons"))?;
        Ok(())
    };

    if let Err(err) = apply() {
        for (idx, name) in bins.iter().enumerate() {
            let dest = target_dir.join(name);
            let backup = backup_root.join(name);
            if bin_existed[idx] && backup.is_file() {
                let _ = replace_file_atomic(&backup, &dest);
            } else if !bin_existed[idx] {
                let _ = fs::remove_file(&dest);
            }
        }
        restore_payload_dir(
            &backup_root.join("daemons"),
            &target_dir.join("daemons"),
            daemons_existed,
        );
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_update_replaces_daemons_removes_stale_and_rolls_back_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("install");
        let staged = dir.path().join("staged");
        let stage = dir.path().join("work");
        fs::create_dir_all(target.join("daemons")).unwrap();
        fs::create_dir_all(staged.join("daemons")).unwrap();
        fs::create_dir_all(&stage).unwrap();

        // Populate old release including a stale daemon payload.
        fs::write(target.join("retty"), b"old-retty").unwrap();
        fs::write(target.join("retty-daemon"), b"old-daemon").unwrap();
        fs::write(target.join("daemons/retty-daemon-linux-x86_64"), b"old-d64").unwrap();
        fs::write(target.join("daemons/stale-old-daemon"), b"stale").unwrap();

        // Populate new release.
        fs::write(staged.join("retty"), b"new-retty").unwrap();
        fs::write(staged.join("retty-daemon"), b"new-daemon").unwrap();
        fs::write(staged.join("daemons/retty-daemon-linux-x86_64"), b"new-d64").unwrap();
        fs::write(
            staged.join("daemons/retty-daemon-linux-aarch64"),
            b"new-da64",
        )
        .unwrap();

        atomic_replace_unix_portable(&target, &staged, &stage).unwrap();

        assert_eq!(fs::read(target.join("retty")).unwrap(), b"new-retty");
        assert_eq!(
            fs::read(target.join("retty-daemon")).unwrap(),
            b"new-daemon"
        );
        assert_eq!(
            fs::read(target.join("daemons/retty-daemon-linux-x86_64")).unwrap(),
            b"new-d64"
        );
        assert_eq!(
            fs::read(target.join("daemons/retty-daemon-linux-aarch64")).unwrap(),
            b"new-da64"
        );
        assert!(
            !target.join("daemons/stale-old-daemon").exists(),
            "stale daemon payload must be removed after update"
        );

        // Simulate a failed mid-update (unwritable daemon destination).
        let bad_staged = dir.path().join("bad-staged");
        let stage2 = dir.path().join("work2");
        fs::create_dir_all(bad_staged.join("daemons")).unwrap();
        fs::create_dir_all(&stage2).unwrap();
        fs::write(bad_staged.join("retty"), b"broken-retty").unwrap();
        let blocked = target.join("daemons/block-dir");
        fs::create_dir_all(&blocked).unwrap();
        fs::write(bad_staged.join("daemons/block-dir"), b"file-vs-dir").unwrap();

        assert!(atomic_replace_unix_portable(&target, &bad_staged, &stage2).is_err());
        // Rollback must restore previous `retty` and previous daemons intact!
        assert_eq!(fs::read(target.join("retty")).unwrap(), b"new-retty");
        assert_eq!(
            fs::read(target.join("daemons/retty-daemon-linux-x86_64")).unwrap(),
            b"new-d64"
        );
    }
}
