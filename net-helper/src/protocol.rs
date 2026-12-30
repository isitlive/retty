//! Minimal JSON-line Unix domain socket RPC protocol between unprivileged
//! `retty-daemon` and the optional Linux privileged `retty-net-helper`.

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

pub const DEFAULT_HELPER_SOCKET: &str = "/run/retty-net-helper/helper.sock";
pub const DEFAULT_CGROUP_ROOT: &str = "/sys/fs/cgroup/retty.slice";
pub const DEFAULT_BPF_PIN_DIR: &str = "/sys/fs/bpf/retty_net";
pub const DEFAULT_BPF_OBJ_PATH: &str = "/usr/lib/retty-net-helper/retty_cgroup_redirect.o";

/// Helper wire protocol & eBPF ABI generation.
/// Bumped only when RPC or kernel BPF contracts break backwards compatibility.
macro_rules! helper_protocol_version {
    () => {
        2
    };
}

pub const HELPER_PROTOCOL_VERSION: u32 = helper_protocol_version!();

/// Protocol-tagged build identity (`<semver>+helper.<proto>`).
///
/// Decoupled from unrelated source changes so Retty desktop and `retty-daemon`
/// upgrades reuse installed helpers seamlessly without reinstalling or restarting.
pub fn build_id() -> &'static str {
    concat!(
        env!("CARGO_PKG_VERSION"),
        "+helper.",
        helper_protocol_version!()
    )
}

/// Parses numeric protocol generation `N` from `<semver>+helper.<N>[+<legacy_hash>]`.
pub fn helper_protocol_version(build: &str) -> Option<u32> {
    let tail = build.split_once("+helper.")?.1;
    let num = tail.split(['+', '.', '-']).next()?;
    (!num.is_empty()).then(|| num.parse::<u32>().ok()).flatten()
}

/// Resolves the active helper protocol generation from an explicit `protocol`
/// field first, falling back to `+helper.<N>` in the legacy `build` tag.
pub fn effective_helper_protocol(protocol: Option<u32>, build: &str) -> Option<u32> {
    protocol.or_else(|| helper_protocol_version(build))
}

/// Formats a compact comma-separated capability summary from booleans.
pub fn helper_capability_tags(
    ebpf_ready: bool,
    ipv6_ready: bool,
    binary_lookup: bool,
    hot_reload: bool,
) -> Vec<&'static str> {
    let mut caps = Vec::new();
    if ebpf_ready {
        caps.push("ebpf");
    }
    if ipv6_ready {
        caps.push("ipv6");
    }
    if binary_lookup {
        caps.push("binary_lookup");
    }
    if hot_reload {
        caps.push("hot_reload");
    }
    caps
}

/// Maximum accepted JSON-line request length (bytes) to defend against memory exhaustion.
pub const MAX_RPC_LINE_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HelperRequest {
    Ping,
    AttachSession {
        session_id: String,
        pid: u32,
        bridge_port: u16,
        dns_port: u16,
        #[serde(default)]
        bridge6_port: u16,
        #[serde(default)]
        dns6_port: u16,
        #[serde(default)]
        block_ipv6: bool,
    },
    DetachSession {
        session_id: String,
    },
    LookupOrigDst {
        client_port: u16,
        #[serde(default)]
        family: Option<u8>,
    },
    /// Privileged (`uid == 0`) in-place `execve` reload keeping active eBPF maps,
    /// session cgroups, and the bound Unix listener FD across upgrades.
    Reload,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum HelperResponse {
    Pong {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<u32>,
        #[serde(default)]
        version: String,
        #[serde(default)]
        build: String,
        ebpf_ready: bool,
        #[serde(default)]
        ipv6_ready: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        binary_lookup: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        hot_reload: bool,
        cgroup_root: String,
    },
    Attached {
        cgroup_id: u64,
        #[serde(default)]
        ipv6_active: bool,
    },
    Detached,
    OrigDst {
        ip: String,
        port: u16,
        #[serde(default)]
        cgroup_id: u64,
    },
    Reloading,
    Error {
        message: String,
    },
}

pub const FAMILY_IPV4: u8 = 4;
pub const FAMILY_IPV6: u8 = 6;
/// Legacy Linux AF_INET / AF_INET6 wire values accepted defensively by helper.
pub const AF_INET_LEGACY: u8 = 2;
pub const AF_INET6_LEGACY: u8 = 10;

/// Normalizes a wire address family byte (`4`/`2` -> IPv4, `6`/`10` -> IPv6).
pub fn normalize_family(family: Option<u8>) -> Option<u8> {
    match family {
        Some(FAMILY_IPV4 | AF_INET_LEGACY) => Some(FAMILY_IPV4),
        Some(FAMILY_IPV6 | AF_INET6_LEGACY) => Some(FAMILY_IPV6),
        _ => None,
    }
}

pub const BINARY_LOOKUP_MAGIC: u8 = 0xB1;
pub const BINARY_LOOKUP_REQ_LEN: usize = 4;
pub const BINARY_LOOKUP_RESP_LEN: usize = 29;

pub const BINARY_STATUS_OK_V4: u8 = 0;
pub const BINARY_STATUS_OK_V6: u8 = 1;
pub const BINARY_STATUS_NOT_FOUND: u8 = 2;
pub const BINARY_STATUS_FORBIDDEN: u8 = 3;
pub const BINARY_STATUS_ERROR: u8 = 4;

#[allow(dead_code)]
pub fn encode_binary_lookup_req(
    client_port: u16,
    family: Option<u8>,
) -> [u8; BINARY_LOOKUP_REQ_LEN] {
    let fam = normalize_family(family).unwrap_or(0);
    let [hi, lo] = client_port.to_be_bytes();
    [BINARY_LOOKUP_MAGIC, fam, hi, lo]
}

pub fn decode_binary_lookup_req(buf: [u8; BINARY_LOOKUP_REQ_LEN]) -> Option<(u16, Option<u8>)> {
    if buf[0] != BINARY_LOOKUP_MAGIC {
        return None;
    }
    let family = match buf[1] {
        0 => None,
        f => Some(normalize_family(Some(f))?),
    };
    Some((u16::from_be_bytes([buf[2], buf[3]]), family))
}

pub fn encode_binary_lookup_ok(addr: SocketAddr, cgroup_id: u64) -> [u8; BINARY_LOOKUP_RESP_LEN] {
    let mut out = [0u8; BINARY_LOOKUP_RESP_LEN];
    match addr.ip() {
        IpAddr::V4(v4) => {
            out[0] = BINARY_STATUS_OK_V4;
            out[1..5].copy_from_slice(&v4.octets());
        }
        IpAddr::V6(v6) => {
            out[0] = BINARY_STATUS_OK_V6;
            out[1..17].copy_from_slice(&v6.octets());
        }
    }
    out[17..19].copy_from_slice(&addr.port().to_be_bytes());
    out[19..27].copy_from_slice(&cgroup_id.to_be_bytes());
    out
}

pub fn encode_binary_lookup_err(status: u8) -> [u8; BINARY_LOOKUP_RESP_LEN] {
    let mut out = [0u8; BINARY_LOOKUP_RESP_LEN];
    out[0] = status;
    out
}

#[allow(dead_code)]
pub fn decode_binary_lookup_resp(
    buf: [u8; BINARY_LOOKUP_RESP_LEN],
) -> Result<(SocketAddr, u64), u8> {
    let port = u16::from_be_bytes([buf[17], buf[18]]);
    let cgroup_id = u64::from_be_bytes(buf[19..27].try_into().unwrap());
    match buf[0] {
        BINARY_STATUS_OK_V4 => {
            let octets: [u8; 4] = buf[1..5].try_into().unwrap();
            Ok((
                SocketAddr::new(IpAddr::V4(Ipv4Addr::from(octets)), port),
                cgroup_id,
            ))
        }
        BINARY_STATUS_OK_V6 => {
            let octets: [u8; 16] = buf[1..17].try_into().unwrap();
            Ok((
                SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port),
                cgroup_id,
            ))
        }
        status => Err(status),
    }
}

/// Validates a session ID before embedding it in a cgroup leaf directory name.
pub fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_id_validation_blocks_path_traversal_and_empty_ids() {
        assert!(valid_session_id("550e8400-e29b-41d4-a716-446655440000"));
        assert!(valid_session_id("sess_1"));
        assert!(!valid_session_id(""));
        assert!(!valid_session_id("../etc"));
        assert!(!valid_session_id("a/b"));
        assert!(!valid_session_id("a b"));
        assert!(!valid_session_id(&"x".repeat(65)));
    }

    #[test]
    fn rpc_messages_round_trip_json_and_remain_backwards_compatible() {
        let req = HelperRequest::AttachSession {
            session_id: "sess-1".into(),
            pid: 1234,
            bridge_port: 41000,
            dns_port: 41001,
            bridge6_port: 41002,
            dns6_port: 41003,
            block_ipv6: false,
        };
        let wire = serde_json::to_string(&req).unwrap();
        assert_eq!(serde_json::from_str::<HelperRequest>(&wire).unwrap(), req);

        // Older v1 AttachSession JSON without IPv6 fields still decodes cleanly.
        let legacy = r#"{"op":"attach_session","session_id":"s1","pid":42,"bridge_port":41000,"dns_port":41001}"#;
        let parsed: HelperRequest = serde_json::from_str(legacy).unwrap();
        assert_eq!(
            parsed,
            HelperRequest::AttachSession {
                session_id: "s1".into(),
                pid: 42,
                bridge_port: 41000,
                dns_port: 41001,
                bridge6_port: 0,
                dns6_port: 0,
                block_ipv6: false,
            }
        );

        let resp = HelperResponse::OrigDst {
            ip: "2001:2:0:7e77::1".into(),
            port: 443,
            cgroup_id: 99,
        };
        let rwire = serde_json::to_string(&resp).unwrap();
        assert_eq!(
            serde_json::from_str::<HelperResponse>(&rwire).unwrap(),
            resp
        );
        assert!(build_id().ends_with("+helper.2"));
        assert_eq!(helper_protocol_version(build_id()), Some(2));
        assert_eq!(
            helper_protocol_version("2.4.0+helper.2+f45eaed74663ca34"),
            Some(2)
        );
        assert_eq!(helper_protocol_version("1.0.0+helper.1+old"), Some(1));
        assert_eq!(helper_protocol_version("1.0.0"), None);
    }
}
