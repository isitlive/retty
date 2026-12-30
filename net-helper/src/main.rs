//! Optional, isolated Linux cgroup v2 eBPF transparent network helper (`retty-net-helper`).
//!
//! Commands:
//! - `retty-net-helper serve [--socket PATH] [--cgroup-root PATH] [--bpf-obj PATH] [--mock-bpf]`
//! - `retty-net-helper install` (requires root; compiles, restarts & health-checks systemd helper)
//! - `retty-net-helper uninstall` (requires root; removes systemd unit & pinned BPF state)
//! - `retty-net-helper status [--json] [--socket PATH]`
//! - `retty-net-helper --version`

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod protocol;

#[cfg(target_os = "linux")]
mod bpf_maps;
#[cfg(target_os = "linux")]
mod diag;
#[cfg(target_os = "linux")]
mod install;
#[cfg(target_os = "linux")]
mod server;

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("retty-net-helper is only supported on Linux (cgroup v2 eBPF).");
    std::process::exit(2);
}

#[cfg(target_os = "linux")]
fn main() {
    diag::init_from_env();
    if let Err(err) = run_linux() {
        eprintln!("retty-net-helper: {err}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
fn run_linux() -> std::io::Result<()> {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use bpf_maps::{BpfBackend, KernelBpfBackend, MockBpfBackend};
    use protocol::{
        DEFAULT_BPF_OBJ_PATH, DEFAULT_BPF_PIN_DIR, DEFAULT_CGROUP_ROOT, DEFAULT_HELPER_SOCKET,
        build_id,
    };
    use server::{ExecSpec, HelperServer, take_inherited_listener};

    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        eprintln!(
            "usage: retty-net-helper <serve|install|uninstall|status|--version> [options]\n\
             \n\
             Optional Linux cgroup v2 eBPF transparent network driver for Retty.\n\
             Never changes global iptables or /etc/resolv.conf; scoped to {DEFAULT_CGROUP_ROOT}."
        );
        return Ok(());
    };

    match cmd.as_str() {
        "--version" | "-V" | "version" => {
            println!(
                "retty-net-helper {} ({})",
                env!("CARGO_PKG_VERSION"),
                build_id()
            );
            Ok(())
        }
        "install" => install::install(),
        "uninstall" => install::uninstall(),
        "status" => {
            let mut json = false;
            let mut socket = PathBuf::from(DEFAULT_HELPER_SOCKET);
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--json" => json = true,
                    "--socket" => {
                        socket = PathBuf::from(args.next().ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "--socket requires a path",
                            )
                        })?);
                    }
                    other => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!("unknown status flag: {other}"),
                        ));
                    }
                }
            }
            let st = install::probe_status(&socket);
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&st).map_err(std::io::Error::other)?
                );
            } else {
                println!("protocol: p{}", st.expected_protocol);
                if let Some(rp) = st.running_protocol {
                    println!("running_protocol: p{rp}");
                }
                let caps = protocol::helper_capability_tags(
                    st.ebpf_ready,
                    st.ipv6_ready,
                    st.binary_lookup,
                    st.hot_reload,
                );
                println!(
                    "capabilities: {}",
                    if caps.is_empty() {
                        "none".to_owned()
                    } else {
                        caps.join(",")
                    }
                );
                println!("ebpf_ready: {}", st.ebpf_ready);
                println!("ipv6_ready: {}", st.ipv6_ready);
                println!("binary_lookup: {}", st.binary_lookup);
                println!("hot_reload: {}", st.hot_reload);
                println!("helper_running: {}", st.helper_running);
                println!("cgroup_v2: {}", st.cgroup_v2);
                println!("bpf_fs: {}", st.bpf_fs);
                println!("socket: {}", st.socket_path);
                if let Some(reason) = st.reason {
                    println!("reason: {reason}");
                }
            }
            Ok(())
        }
        "serve" => {
            let mut socket = PathBuf::from(DEFAULT_HELPER_SOCKET);
            let mut cgroup_root = PathBuf::from(DEFAULT_CGROUP_ROOT);
            let mut bpf_obj = PathBuf::from(DEFAULT_BPF_OBJ_PATH);
            let mut pin_dir = PathBuf::from(DEFAULT_BPF_PIN_DIR);
            let mut mock_bpf = false;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--socket" => {
                        socket = PathBuf::from(args.next().ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "--socket requires a path",
                            )
                        })?);
                    }
                    "--cgroup-root" => {
                        cgroup_root = PathBuf::from(args.next().ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "--cgroup-root requires a path",
                            )
                        })?);
                    }
                    "--bpf-obj" => {
                        bpf_obj = PathBuf::from(args.next().ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "--bpf-obj requires a path",
                            )
                        })?);
                    }
                    "--pin-dir" => {
                        pin_dir = PathBuf::from(args.next().ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "--pin-dir requires a path",
                            )
                        })?);
                    }
                    "--mock-bpf" => mock_bpf = true,
                    other => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            format!("unknown serve flag: {other}"),
                        ));
                    }
                }
            }

            let mut inherited_listener = take_inherited_listener();
            let bpf_stamp = socket.with_file_name(".retty-loaded-bpf.o");
            let (backend, maps_preserved): (Arc<dyn BpfBackend>, bool) = if mock_bpf {
                (
                    Arc::new(MockBpfBackend::default()),
                    inherited_listener.is_some(),
                )
            } else {
                let (loaded, preserved) = KernelBpfBackend::load_or_reuse(
                    &bpf_obj,
                    &pin_dir,
                    &cgroup_root,
                    Some(&bpf_stamp),
                    inherited_listener.is_some(),
                )?;
                (Arc::new(loaded), preserved)
            };
            if inherited_listener.is_some() && !maps_preserved {
                // Kernel maps were wiped during clean-load fallback; rebind on a fresh inode
                // so connected daemons detect the reset and re-register active sessions.
                inherited_listener = None;
            }
            let exe = std::env::args_os()
                .next()
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| PathBuf::from("/usr/local/bin/retty-net-helper"));
            let exec_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
            let stop = Arc::new(AtomicBool::new(false));
            install_stop_signal_handlers();
            let stop_poll = Arc::clone(&stop);
            let watcher = std::thread::Builder::new()
                .name("retty-net-helper-sig".into())
                .spawn(move || {
                    while !stop_poll.load(std::sync::atomic::Ordering::Relaxed) {
                        if SHUTDOWN_REQUESTED.load(std::sync::atomic::Ordering::Acquire) {
                            stop_poll.store(true, std::sync::atomic::Ordering::Release);
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                })?;
            let server = Arc::new(HelperServer::new_with_recovery(
                socket,
                cgroup_root,
                !mock_bpf,
                !mock_bpf && maps_preserved,
                backend,
            ));
            let result = server.run_with_reload(
                Arc::clone(&stop),
                inherited_listener,
                Some(ExecSpec {
                    exe,
                    args: exec_args,
                }),
            );
            stop.store(true, std::sync::atomic::Ordering::Release);
            let _ = watcher.join();
            result
        }
        other => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "unknown subcommand '{other}' (expected serve|install|uninstall|status|--version)"
            ),
        )),
    }
}

#[cfg(target_os = "linux")]
static SHUTDOWN_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "linux")]
extern "C" fn handle_stop_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, std::sync::atomic::Ordering::Release);
}

#[cfg(target_os = "linux")]
fn install_stop_signal_handlers() {
    SHUTDOWN_REQUESTED.store(false, std::sync::atomic::Ordering::Release);
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_stop_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_stop_signal as *const () as libc::sighandler_t,
        );
    }
}
