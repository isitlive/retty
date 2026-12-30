use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn write_payload_table(
    out_file: &Path,
    payload_dir: &Path,
    entries: &[(&str, &str)],
) -> io::Result<()> {
    let mut generated = File::create(out_file)?;
    for &(constant, name) in entries {
        let path = payload_dir.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        if path.is_file() {
            let path = path.canonicalize()?;
            writeln!(
                generated,
                "pub static {constant}: &[u8] = include_bytes!({path:?});"
            )?;
        } else {
            writeln!(generated, "pub static {constant}: &[u8] = &[];")?;
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    rune_i18n::codegen::generate(Path::new("i18n"), &out)?;

    // Build server binaries before the desktop, then carry the Linux payloads
    // inside the desktop itself. A copied release executable must not lose the
    // ability to deploy merely because its former sibling directory is absent.
    println!("cargo:rerun-if-env-changed=RETTY_DAEMON_PAYLOAD_DIR");
    println!("cargo:rerun-if-env-changed=RETTY_HELPER_PAYLOAD_DIR");
    println!("cargo:rerun-if-env-changed=CARGO_TARGET_DIR");
    let target =
        PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()));

    let daemon_payloads = std::env::var_os("RETTY_DAEMON_PAYLOAD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.join("release/daemons"));
    write_payload_table(
        &out.join("daemon_payloads.rs"),
        &daemon_payloads,
        &[
            ("LINUX_X86_64", "retty-daemon-linux-x86_64"),
            ("LINUX_AARCH64", "retty-daemon-linux-aarch64"),
        ],
    )?;

    let helper_payloads = std::env::var_os("RETTY_HELPER_PAYLOAD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.join("release/helpers"));
    write_payload_table(
        &out.join("helper_payloads.rs"),
        &helper_payloads,
        &[
            ("LINUX_X86_64", "retty-net-helper-linux-x86_64"),
            ("LINUX_AARCH64", "retty-net-helper-linux-aarch64"),
        ],
    )?;
    Ok(())
}
