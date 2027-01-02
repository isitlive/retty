//! Local session daemon for Retty: owns PTYs and terminal state so shells outlive the GUI.
//! The client is blocking; run its calls and frame reads off the UI thread.
#![deny(unsafe_code)]
#![cfg(unix)]

#[macro_use]
mod protocol;
pub mod board;
mod board_cli;
pub mod cache;
mod cli;
mod client;
pub use cli::{FILE_HELP, file_cli, relay_cli};
mod diag;
mod events;
mod fd_pass;
mod flow_control;
pub mod graphics;
pub mod handles;
mod holder;
pub mod hyperlinks;
pub mod locale;
mod mesh;
pub mod program;
pub mod queries;
mod relay_host;
mod server;
mod session;
pub mod shell;
pub mod skill;
mod transfer;

pub use board::{
    BoardActivity, BoardChange, BoardControlAction, BoardControlOp, BoardControlResult,
    BoardLifecycle, BoardMember, BoardMemberStatus, BoardMessage, BoardMessageHit,
    BoardMessageView, BoardPostRequest, BoardPostedResult, BoardReadQuery, BoardReadResult,
    BoardSearchQuery, BoardSearchResult, BoardSearchScope, BoardSnapshot, BoardStreamEvent,
    BoardSummaryEntry, BoardTask, BoardTaskHit, BoardTaskOp, BoardTaskResult, BoardWaitReason,
    BoardWaitRequest, BoardWaitResult, BoardWatchEvent, render_board_markdown,
};
pub use handles::{
    DEFAULT_HANDLE_PREFIX, allocate_handle, handle_matches_preferred, normalize_handle,
    normalize_handle_token,
};
pub use transfer::{MAX_FILE_SIZE, Transfer, TransferId};

pub use client::{
    AttachOptions, Attachment, BoardSubscription, BoardSummarySubscription, Client,
    FileSubscription, MuxEvent, MuxReader, MuxWriter, ShutdownHandle,
};
pub use mesh::{MeshExecResult, MeshPeer, MeshPolicy, MeshSendResult};
pub use protocol::{
    ActualNetDriver, DaemonInfo, DirEntryInfo, DirListing, Frame, PROTOCOL_VERSION,
    RequestedNetMode, SessionCapabilities, SessionId, SessionInfo, SessionNetCapability,
    SessionNetHealth, SessionNetworkInfo, SessionSignal, Size, Status, TextRange, build_id,
    fuzz_wire_frame, short_build_id,
};
pub use relay_host::{RelayAgentStatus, RelayStatus};
pub use server::serve;
pub use session::{CreateSpec, process_cwd};
use std::io;
use std::path::{Path, PathBuf};

/// Creates `path` (and parents) with mode `0o700`, rejects symlinks or foreign
/// owners, and repairs overly permissive modes back to `0o700`.
pub(crate) fn ensure_private_dir(path: &Path) -> io::Result<()> {
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
    {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.uid() != nix::unistd::Uid::effective().as_raw() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is not a private directory owned by this user",
                path.display()
            ),
        ));
    }
    if meta.mode() & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Each OS user gets a private directory. An explicit path is useful for isolated tests.
pub fn socket_path() -> io::Result<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("retty"))
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".retty"))
        })
        .ok_or_else(|| io::Error::other("set HOME or XDG_RUNTIME_DIR, or provide --socket"))?;
    Ok(base.join("daemon.sock"))
}

/// Runs [`serve`] on a new multi-threaded runtime until SIGTERM or SIGINT. Used by `retty --daemon`.
pub fn run_blocking(path: &Path) -> io::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(serve(path))
}

/// Native launchers support a second process. Library embedders can still
/// use run_blocking without having to implement a private argv contract.
pub fn run_service(path: &Path, holder: bool) -> io::Result<()> {
    run_native(path, holder.then_some(0))
}

fn run_native(path: &Path, holder: Option<usize>) -> io::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(server::native(path, holder))
}
