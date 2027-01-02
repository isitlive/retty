//! Desktop uploads. Clipboard files expire separately from files explicitly
//! addressed to the agent. No partial file is ever listed by `retty inbox`.
use crate::{MAX_FILE_SIZE, Transfer, TransferId};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const TTL: Duration = Duration::from_secs(24 * 60 * 60);
const CACHE_LIMIT: u64 = 2 * MAX_FILE_SIZE;
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);
const IO_BUF: usize = 256 * 1024;

#[derive(Clone, Copy)]
struct DirState {
    last_sweep: Instant,
    used_bytes: u64,
}

fn dir_tracker() -> &'static Mutex<HashMap<PathBuf, DirState>> {
    static TRACKER: OnceLock<Mutex<HashMap<PathBuf, DirState>>> = OnceLock::new();
    TRACKER.get_or_init(|| Mutex::new(HashMap::new()))
}

fn needs_sweep(dir: &Path, now: Instant) -> bool {
    let tracker = dir_tracker().lock().unwrap();
    tracker
        .get(dir)
        .is_none_or(|state| now.saturating_duration_since(state.last_sweep) >= SWEEP_INTERVAL)
}

fn check_cache_quota(
    dir: &Path,
    bytes: u64,
    now_instant: Instant,
    now_sys: SystemTime,
) -> io::Result<u64> {
    let cached = {
        let tracker = dir_tracker().lock().unwrap();
        tracker.get(dir).copied()
    };
    if let Some(state) = cached
        && now_instant.saturating_duration_since(state.last_sweep) < SWEEP_INTERVAL
        && state.used_bytes.saturating_add(bytes) <= CACHE_LIMIT
    {
        return Ok(state.used_bytes);
    }
    let used = scan(dir, true, now_sys)?
        .iter()
        .fold(0u64, |n, f| n.saturating_add(f.bytes));
    dir_tracker().lock().unwrap().insert(
        dir.to_path_buf(),
        DirState {
            last_sweep: now_instant,
            used_bytes: used,
        },
    );
    if used.saturating_add(bytes) > CACHE_LIMIT {
        return Err(invalid("Retty cache is full"));
    }
    Ok(used)
}

fn record_cache_added(dir: &Path, base_used: u64, added: u64, now: Instant) {
    let mut tracker = dir_tracker().lock().unwrap();
    let entry = tracker.entry(dir.to_path_buf()).or_insert(DirState {
        last_sweep: now,
        used_bytes: base_used,
    });
    entry.used_bytes = base_used.saturating_add(added);
}

/// Streams `reader` gzip-compressed (`Compression::fast`) into `writer` with 256 KiB buffering.
pub fn stream_gzip(mut reader: impl Read, writer: impl Write) -> io::Result<()> {
    let mut encoder = flate2::write::GzEncoder::new(
        BufWriter::with_capacity(IO_BUF, writer),
        flate2::Compression::fast(),
    );
    let mut buf = vec![0u8; IO_BUF];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        encoder.write_all(&buf[..n])?;
    }
    let mut inner = encoder.finish()?;
    inner.flush()
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

fn root() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.to_str().is_some_and(|s| !s.chars().any(char::is_control)))
        .ok_or_else(|| invalid("set HOME to an absolute UTF-8 path"))?;
    let root = home.join(".retty");
    crate::ensure_private_dir(&root)?;
    Ok(root)
}

#[derive(Serialize)]
pub(crate) struct Delivery {
    id: TransferId,
    pub path: PathBuf,
    pub bytes: u64,
    received_at: u64,
}

// Only Retty-owned UUID directories are candidates for expiration. Ignore
// links and foreign children. Don't recursively delete arbitrary directories.
fn scan(dir: &Path, expire: bool, now: SystemTime) -> io::Result<Vec<Delivery>> {
    let mut result = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(id) = entry.file_name().to_string_lossy().parse::<TransferId>() else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let created = entry.metadata()?.modified()?;
        let stale = expire && now.duration_since(created).is_ok_and(|age| age > TTL);
        for file in fs::read_dir(entry.path())? {
            let file = file?;
            if !file.file_type()?.is_file() {
                continue;
            }
            if stale {
                fs::remove_file(file.path())?;
                continue;
            }
            if file
                .file_name()
                .to_str()
                .is_some_and(|name| Transfer::check_name(name).is_ok())
            {
                result.push(Delivery {
                    id,
                    path: file.path(),
                    bytes: file.metadata()?.len(),
                    received_at: created
                        .duration_since(SystemTime::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs(),
                });
            }
        }
        if stale {
            let _ = fs::remove_dir(entry.path());
        }
    }
    Ok(result)
}

pub(crate) fn inbox() -> io::Result<Vec<Delivery>> {
    let dir = root()?.join("inbox");
    crate::ensure_private_dir(&dir)?;
    let mut list = scan(&dir, false, SystemTime::now())?;
    list.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.received_at));
    Ok(list)
}

/// Upload tools receive a generated ASCII leaf, never the original filename.
pub(crate) fn stage() -> io::Result<PathBuf> {
    stage_in(&root()?)
}

fn stage_in(base: &Path) -> io::Result<PathBuf> {
    let dir = base.join("staging");
    crate::ensure_private_dir(&dir)?;
    let now = Instant::now();
    if needs_sweep(&dir, now) {
        let lock = File::open(&dir)?;
        lock.lock()?;
        if needs_sweep(&dir, Instant::now()) {
            scan(&dir, true, SystemTime::now())?;
            dir_tracker().lock().unwrap().insert(
                dir.clone(),
                DirState {
                    last_sweep: Instant::now(),
                    used_bytes: 0,
                },
            );
        }
    }
    let dest = dir.join(TransferId::new_v4().to_string());
    fs::DirBuilder::new().mode(0o700).create(&dest)?;
    Ok(dest.join("upload"))
}

fn staged_file(base: &Path, id: TransferId) -> io::Result<PathBuf> {
    let parent = base.join("staging");
    crate::ensure_private_dir(&parent)?;
    let dir = parent.join(id.to_string());
    if !dir.symlink_metadata()?.is_dir() {
        return Err(invalid("invalid staging directory"));
    }
    Ok(dir.join("upload"))
}

pub(crate) fn discard(id: TransferId) -> io::Result<()> {
    let path = staged_file(&root()?, id)?;
    match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    fs::remove_dir(path.parent().unwrap())
}

pub fn put(name: &str, input: impl Read) -> io::Result<PathBuf> {
    store(&root()?, name, false, input, None, None)
}

/// Local desktop delivery uses the same inbox as the installed agent CLI.
pub fn deliver(name: &str, source: File) -> io::Result<PathBuf> {
    Transfer::input_size(&source)?;
    store(&root()?, name, true, source, None, None)
}

pub(crate) fn receive(
    name: &str,
    inbox: bool,
    from: Option<TransferId>,
    sha256: Option<&str>,
) -> io::Result<PathBuf> {
    store(&root()?, name, inbox, io::stdin().lock(), from, sha256)
}

fn publish_staged(
    base: &Path,
    path: &Path,
    name: &str,
    bytes: u64,
    inbox: bool,
) -> io::Result<PathBuf> {
    let dir = base.join(if inbox { "inbox" } else { "cache" });
    crate::ensure_private_dir(&dir)?;
    let _lock = if !inbox {
        let lock = File::open(&dir)?;
        lock.lock()?;
        Some(lock)
    } else {
        None
    };
    let now = Instant::now();
    let base_used = if !inbox {
        Some(check_cache_quota(&dir, bytes, now, SystemTime::now())?)
    } else {
        None
    };
    let dest = dir.join(TransferId::new_v4().to_string());
    fs::DirBuilder::new().mode(0o700).create(&dest)?;
    let target = dest.join(name);
    if let Err(e) = fs::rename(path, &target) {
        let _ = fs::remove_dir(dest);
        return Err(e);
    }
    if let Some(used) = base_used {
        record_cache_added(&dir, used, bytes, now);
    }
    Ok(target)
}

/// Streams a file directly over `daemon.sock` into `~/.retty/{cache|inbox}/<uuid>/<name>`.
/// After `Response::Ack`, reads exact `bytes` followed by a 32-byte raw SHA-256 digest.
pub(crate) fn serve_put(
    mut stream: std::os::unix::net::UnixStream,
    name: String,
    bytes: u64,
    inbox: bool,
) -> io::Result<()> {
    use crate::protocol::{RESPONSE_LIMIT, Response, write_message};

    stream.set_nonblocking(false)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    if let Err(err) = Transfer::check_name(&name).and_then(|()| {
        if bytes > MAX_FILE_SIZE {
            Err(invalid("file exceeds 4 GiB"))
        } else {
            Ok(())
        }
    }) {
        return write_message(&mut stream, &Response::error(&err), RESPONSE_LIMIT);
    }

    let base = match root() {
        Ok(base) => base,
        Err(err) => return write_message(&mut stream, &Response::error(&err), RESPONSE_LIMIT),
    };
    let path = match stage_in(&base) {
        Ok(path) => path,
        Err(err) => return write_message(&mut stream, &Response::error(&err), RESPONSE_LIMIT),
    };
    let staging = path.parent().unwrap().to_path_buf();

    let result = (|| -> io::Result<PathBuf> {
        write_message(&mut stream, &Response::Ack, RESPONSE_LIMIT)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let mut writer = BufWriter::with_capacity(IO_BUF, file);
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; IO_BUF.min(bytes as usize).max(1)];
        let mut remaining = bytes;
        while remaining > 0 {
            let want = (remaining as usize).min(buf.len());
            let n = match stream.read(&mut buf[..want]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated cache upload stream",
                    ));
                }
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            writer.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
            remaining -= n as u64;
        }
        let mut expected_digest = [0u8; 32];
        stream.read_exact(&mut expected_digest)?;
        let actual_digest = hash.finalize();
        if actual_digest.as_slice() != expected_digest {
            return Err(invalid("upload SHA-256 mismatch"));
        }
        let file = writer.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        drop(file);
        publish_staged(&base, &path, &name, bytes, inbox)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&path);
    }
    let _ = fs::remove_dir(&staging);

    match result {
        Ok(target) => write_message(&mut stream, &Response::CachePath(target), RESPONSE_LIMIT),
        Err(err) => write_message(&mut stream, &Response::error(&err), RESPONSE_LIMIT),
    }
}

fn store(
    base: &Path,
    name: &str,
    inbox: bool,
    mut input: impl Read,
    from: Option<TransferId>,
    sha256: Option<&str>,
) -> io::Result<PathBuf> {
    Transfer::check_name(name)?;
    if from.is_some() && sha256.is_none() {
        return Err(invalid("a staged file requires --sha256"));
    }
    let path = match from {
        Some(id) => staged_file(base, id)?,
        None => stage_in(base)?,
    };
    let staging = path.parent().unwrap();
    let result = (|| {
        let mut file = if from.is_some() {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                .open(&path)?;
            if file.metadata()?.nlink() != 1 {
                return Err(invalid("expected a private file"));
            }
            Transfer::input_size(&file)?;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
            file
        } else {
            use std::io::Seek;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            let mut writer = BufWriter::with_capacity(IO_BUF, file);
            let mut buf = vec![0u8; IO_BUF];
            let mut written = 0u64;
            loop {
                let n = match input.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                };
                written = written.saturating_add(n as u64);
                if written > MAX_FILE_SIZE {
                    return Err(invalid("file exceeds 4 GiB"));
                }
                writer.write_all(&buf[..n])?;
            }
            let mut file = writer.into_inner().map_err(|e| e.into_error())?;
            file.rewind()?;
            file
        };
        let bytes = Transfer::input_size(&file)?;
        if let Some(expected) = sha256 {
            let mut hash = Sha256::new();
            let mut buf = vec![0u8; IO_BUF.min(bytes as usize).max(1)];
            let mut hashed = 0u64;
            loop {
                let n = match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                };
                hash.update(&buf[..n]);
                hashed += n as u64;
            }
            if hashed != bytes || format!("{:x}", hash.finalize()) != expected {
                return Err(invalid("upload SHA-256 mismatch"));
            }
        }
        file.sync_all()?;
        drop(file);
        publish_staged(base, &path, name, bytes, inbox)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&path);
    }
    let _ = fs::remove_dir(staging);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_cache_expires_only_its_own_files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = store(tmp.path(), "image '1'.png", false, &b"png"[..], None, None).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"png");
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        let dir = tmp.path().join("cache");
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
        let foreign = dir.join("notes");
        fs::create_dir(&foreign).unwrap();
        fs::write(foreign.join("keep"), "test").unwrap();
        scan(&dir, true, SystemTime::now() + TTL + Duration::from_secs(1)).unwrap();
        assert!(!path.exists());
        assert!(foreign.join("keep").exists());
        assert!(store(tmp.path(), "../escape", false, io::empty(), None, None).is_err());
    }

    #[test]
    fn unverified_uploads_and_links_cannot_be_published() {
        let tmp = tempfile::tempdir().unwrap();
        let file = stage_in(tmp.path()).unwrap();
        let id = file
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        fs::write(&file, b"truncated").unwrap();
        assert!(store(tmp.path(), "a", true, io::empty(), Some(id), Some("bad")).is_err());
        assert!(!file.exists());
        assert!(!tmp.path().join("inbox").exists());
        std::os::unix::fs::symlink(tmp.path(), tmp.path().join("cache")).unwrap();
        assert!(store(tmp.path(), "x", false, io::empty(), None, None).is_err());
    }

    #[test]
    fn cache_tracks_used_bytes_incrementally_and_throttles_sweeps() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("cache");
        let payload_a = vec![b'a'; 4096];
        let payload_b = vec![b'b'; 8192];

        let p1 = store(tmp.path(), "a.bin", false, payload_a.as_slice(), None, None).unwrap();
        assert_eq!(fs::read(&p1).unwrap().len(), 4096);
        let tracked_after_first = dir_tracker()
            .lock()
            .unwrap()
            .get(&cache_dir)
            .copied()
            .expect("cache dir should be tracked after first upload");
        assert_eq!(tracked_after_first.used_bytes, 4096);
        let first_sweep = tracked_after_first.last_sweep;

        // Second upload within SWEEP_INTERVAL updates used_bytes incrementally without rescanning.
        let p2 = store(tmp.path(), "b.bin", false, payload_b.as_slice(), None, None).unwrap();
        assert_eq!(fs::read(&p2).unwrap().len(), 8192);
        let tracked_after_second = dir_tracker()
            .lock()
            .unwrap()
            .get(&cache_dir)
            .copied()
            .unwrap();
        assert_eq!(tracked_after_second.used_bytes, 4096 + 8192);
        assert_eq!(
            tracked_after_second.last_sweep, first_sweep,
            "cache sweep should be throttled within 60s"
        );

        // If tracked bytes approach CACHE_LIMIT, quota check forces a fresh rescan.
        dir_tracker().lock().unwrap().insert(
            cache_dir.clone(),
            DirState {
                last_sweep: first_sweep,
                used_bytes: CACHE_LIMIT,
            },
        );
        let p3 = store(tmp.path(), "c.bin", false, &b"ok"[..], None, None).unwrap();
        assert_eq!(fs::read(&p3).unwrap(), b"ok");
        let tracked_after_rescan = dir_tracker()
            .lock()
            .unwrap()
            .get(&cache_dir)
            .copied()
            .unwrap();
        assert_eq!(tracked_after_rescan.used_bytes, 4096 + 8192 + 2);
    }

    #[test]
    fn stream_gzip_round_trips_payload() {
        use flate2::read::GzDecoder;
        let original: Vec<u8> = (0..200_000usize).map(|i| (i % 251) as u8).collect();
        let mut compressed = Vec::new();
        stream_gzip(original.as_slice(), &mut compressed).unwrap();
        assert!(compressed.len() < original.len());
        let mut decoded = Vec::new();
        GzDecoder::new(compressed.as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, original);
    }
}
