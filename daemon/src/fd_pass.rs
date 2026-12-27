//! Audited `SCM_RIGHTS` file-descriptor handoff between public `retty-daemon`
//! and `pty-holder`, eliminating the `copy_bidirectional` middleman hop while
//! preserving rolling hot-upgrades.

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::socket::{ControlMessage, ControlMessageOwned, MsgFlags, UnixAddr, recvmsg, sendmsg};
use std::io::{self, IoSlice, IoSliceMut, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, Interest};
use tokio::net::UnixStream;

/// Frame tag sent by public `retty-daemon` to `pty-holder` alongside one `SCM_RIGHTS` client FD.
pub(crate) const HANDOFF_FRAME: u8 = 0x86;

#[allow(unsafe_code)]
fn wrap_received_fd(fd: RawFd) -> io::Result<StdUnixStream> {
    let _ = fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC));
    // SAFETY: `fd` was just delivered to this process by the kernel via `SCM_RIGHTS`
    // and has not been wrapped by any other owner.
    Ok(unsafe { StdUnixStream::from_raw_fd(fd) })
}

/// Hands a live client `UnixStream` and its initial framed request directly to `holder_path`.
/// Waits for a 1-byte ACK before returning so the public daemon never drops the FD prematurely.
pub(crate) fn send_handoff(
    holder_path: &Path,
    initial_raw: &[u8],
    client: &StdUnixStream,
) -> io::Result<()> {
    let len = u32::try_from(initial_raw.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "handoff request too large"))?;
    let mut ctrl = StdUnixStream::connect(holder_path)?;
    let timeout = Some(Duration::from_secs(5));
    ctrl.set_read_timeout(timeout)?;
    ctrl.set_write_timeout(timeout)?;

    let mut header = [HANDOFF_FRAME, 0, 0, 0, 0];
    header[1..5].copy_from_slice(&len.to_be_bytes());
    let iov = [IoSlice::new(&header)];
    let fds = [client.as_raw_fd()];
    let cmsg = [ControlMessage::ScmRights(&fds)];
    loop {
        match sendmsg::<UnixAddr>(ctrl.as_raw_fd(), &iov, &cmsg, MsgFlags::empty(), None) {
            Ok(5) => break,
            Ok(n) if n > 0 => {
                ctrl.write_all(&header[n..])?;
                break;
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "short sendmsg during handoff",
                ));
            }
            Err(nix::errno::Errno::EINTR) => continue,
            Err(err) => return Err(io::Error::from(err)),
        }
    }
    ctrl.write_all(initial_raw)?;
    ctrl.flush()?;
    let mut ack = [0u8; 1];
    ctrl.read_exact(&mut ack)?;
    if ack[0] != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "holder rejected FD handoff",
        ));
    }
    Ok(())
}

fn recv_header_chunk(fd: RawFd) -> io::Result<(usize, [u8; 5], Option<StdUnixStream>)> {
    let mut header = [0u8; 5];
    let mut cmsg_buf = nix::cmsg_space!([RawFd; 1]);
    #[cfg(target_os = "linux")]
    let flags = MsgFlags::MSG_CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = MsgFlags::empty();

    let mut iov = [IoSliceMut::new(&mut header)];
    let msg =
        recvmsg::<UnixAddr>(fd, &mut iov, Some(&mut cmsg_buf), flags).map_err(io::Error::from)?;
    let n = msg.bytes;
    let mut received = None;
    for cmsg in msg.cmsgs() {
        if let ControlMessageOwned::ScmRights(fds) = cmsg {
            for rfd in fds {
                if received.is_none() {
                    received = Some(wrap_received_fd(rfd)?);
                } else {
                    let _ = nix::unistd::close(rfd);
                }
            }
        }
    }
    Ok((n, header, received))
}

/// Reads the first 5-byte frame header on a private holder socket, capturing any
/// attached `SCM_RIGHTS` client stream delivered via [`send_handoff`].
pub(crate) async fn recv_first_header_or_handoff(
    stream: &mut UnixStream,
) -> io::Result<Option<([u8; 5], Option<StdUnixStream>)>> {
    let (n, mut header, handed) = loop {
        stream.readable().await?;
        match stream.try_io(Interest::READABLE, || recv_header_chunk(stream.as_raw_fd())) {
            Ok(res) => break res,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    };
    if n == 0 {
        if let Some(fd) = handed {
            drop(fd);
        }
        return Ok(None);
    }
    if n < 5 {
        stream.read_exact(&mut header[n..]).await?;
    }
    Ok(Some((header, handed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn scm_rights_transfers_live_stream_after_sender_drops_copy() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("handoff.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let (mut peer, client) = StdUnixStream::pair().unwrap();
        let payload = b"initial-req";
        let sender = std::thread::spawn(move || {
            send_handoff(&sock, payload, &client).unwrap();
            drop(client);
        });

        let (ctrl_std, _) = listener.accept().unwrap();
        ctrl_std.set_nonblocking(true).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        let handed = rt.block_on(async {
            let mut ctrl = UnixStream::from_std(ctrl_std).unwrap();
            let (header, handed) = recv_first_header_or_handoff(&mut ctrl)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(header[0], HANDOFF_FRAME);
            let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
            let mut init = vec![0u8; len];
            ctrl.read_exact(&mut init).await.unwrap();
            assert_eq!(&init, payload);
            use tokio::io::AsyncWriteExt;
            ctrl.write_all(&[1u8]).await.unwrap();
            handed.unwrap()
        });
        sender.join().unwrap();

        let mut handed = handed;
        handed.set_nonblocking(false).unwrap();
        handed.write_all(b"ping").unwrap();
        let mut buf = [0u8; 4];
        peer.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping");
        peer.write_all(b"pong").unwrap();
        handed.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"pong");
    }
}
