//! Live OpenSSH command preview, lightweight SSH connection testing, and
//! opt-in `~/.ssh/config` block synchronization.
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::config::{Machine, RelayRoute, Route, home_dir};
use crate::import::{identity_path, parse_address, valid_host, valid_proxy_jump, valid_user};
use crate::manage::MachineForm;

const TEST_CONNECT_TIMEOUT_SECS: u64 = 6;
const TEST_WALL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewField {
    ConfigMode,
    User,
    Host,
    Port,
    Identity,
    ProxyJump,
    Relay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewOrigin {
    StandaloneConfig,
    ServerUser,
    ChannelUser,
    ImplicitLocalUser,
    QuickAddress,
    ChannelHost,
    ChannelPort,
    ServerPort,
    ChannelKey,
    ServerKey,
    DefaultKey,
    ChannelJump,
    ChannelRelay,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshPreviewPart {
    pub field: PreviewField,
    pub origin: PreviewOrigin,
    pub text: String,
    pub focus_key: Option<String>,
    pub implicit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshCommandPreview {
    pub parts: Vec<SshPreviewPart>,
    pub copy_command: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionTestState {
    Testing {
        probe_id: u64,
        fingerprint: String,
    },
    Passed {
        elapsed_ms: u32,
        fingerprint: String,
    },
    Failed {
        error: String,
        fingerprint: String,
    },
}

impl ConnectionTestState {
    pub fn fingerprint(&self) -> &str {
        match self {
            Self::Testing { fingerprint, .. }
            | Self::Passed { fingerprint, .. }
            | Self::Failed { fingerprint, .. } => fingerprint,
        }
    }
}

pub struct ConnectionTestDone {
    pub machine_id: String,
    pub probe_id: u64,
    pub fingerprint: String,
    pub result: Result<u32, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshConfigEntry {
    pub alias: String,
    pub host_name: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<PathBuf>,
    pub proxy_jump: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpsertOutcome {
    Added,
    Updated,
}

pub fn local_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "user".to_owned())
}

pub fn display_key_path(path: &Path) -> String {
    let home = home_dir();
    if let Ok(rest) = path.strip_prefix(&home) {
        if rest.as_os_str().is_empty() {
            "~".to_owned()
        } else {
            format!("~/{}", rest.display())
        }
    } else {
        path.display().to_string()
    }
}

fn quote_shell_arg(raw: &str) -> String {
    if raw.is_empty() {
        return "''".to_owned();
    }
    if raw.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(c, '/' | '.' | '_' | '-' | ':' | '@' | '~' | '+' | '=')
    }) {
        return raw.to_owned();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return format!("~/'{}'", rest.replace('\'', "'\\''"));
    }
    format!("'{}'", raw.replace('\'', "'\\''"))
}

fn quote_ssh_config_value(raw: &str) -> String {
    if raw.chars().any(|c| c.is_whitespace() || c == '"') {
        format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        raw.to_owned()
    }
}

struct DraftPreviewTarget {
    host: String,
    host_origin: PreviewOrigin,
    host_focus: String,
    user: Option<(String, PreviewOrigin, String)>,
    port: Option<(u16, PreviewOrigin, String)>,
    identity: Option<(PathBuf, PreviewOrigin, String)>,
    proxy_jump: Option<(String, String)>,
    relay: Option<(String, String, String)>,
}

fn resolve_draft_target(
    form: &MachineForm,
    default_key: Option<&Path>,
    inline_editor: bool,
) -> Option<DraftPreviewTarget> {
    let user_focus = if inline_editor {
        "server-user"
    } else {
        "form-field-2"
    };
    let port_focus = if inline_editor {
        "server-port"
    } else {
        "form-field-3"
    };
    let key_focus = if inline_editor {
        "server-key"
    } else {
        "form-field-4"
    };

    let form_user = {
        let raw = form.fields[2].text.trim();
        (!raw.is_empty()).then(|| raw.to_owned())
    };
    let form_port = form.fields[3]
        .text
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|&p| p > 0);
    let form_key = {
        let raw = form.fields[4].text.trim();
        (!raw.is_empty()).then(|| identity_path(raw).unwrap_or_else(|| PathBuf::from(raw)))
    };

    if form.id.is_none() {
        let raw_quick = form.fields[1].text.trim();
        if !raw_quick.is_empty() {
            if let Some(parsed) = parse_address(raw_quick)
                && let Some(host) = parsed.host
            {
                let user = form_user
                    .map(|u| (u, PreviewOrigin::ServerUser, user_focus.to_owned()))
                    .or_else(|| {
                        parsed
                            .user
                            .map(|u| (u, PreviewOrigin::QuickAddress, "form-field-1".to_owned()))
                    });
                let port = form_port
                    .map(|p| (p, PreviewOrigin::ServerPort, port_focus.to_owned()))
                    .or_else(|| {
                        parsed
                            .port
                            .map(|p| (p, PreviewOrigin::QuickAddress, "form-field-1".to_owned()))
                    });
                let identity = form_key
                    .map(|k| (k, PreviewOrigin::ServerKey, key_focus.to_owned()))
                    .or_else(|| {
                        default_key.map(|k| {
                            (
                                k.to_path_buf(),
                                PreviewOrigin::DefaultKey,
                                "default-key-path".to_owned(),
                            )
                        })
                    });
                return Some(DraftPreviewTarget {
                    host,
                    host_origin: PreviewOrigin::QuickAddress,
                    host_focus: "form-field-1".to_owned(),
                    user,
                    port,
                    identity,
                    proxy_jump: None,
                    relay: None,
                });
            }
            return None;
        }
    }

    for (idx, draft) in form.routes.iter().enumerate() {
        if draft.is_relay {
            let server = draft.relay_server.text.trim();
            let node = draft.relay_node.text.trim();
            if server.is_empty() && node.is_empty() {
                continue;
            }
            let host = if !node.is_empty() {
                node.to_owned()
            } else {
                server.to_owned()
            };
            let user = form_user.map(|u| (u, PreviewOrigin::ServerUser, user_focus.to_owned()));
            let identity = draft
                .identity_file
                .clone()
                .map(|k| {
                    (
                        k,
                        PreviewOrigin::ChannelKey,
                        format!("choose-route-key-{idx}"),
                    )
                })
                .or_else(|| form_key.map(|k| (k, PreviewOrigin::ServerKey, key_focus.to_owned())))
                .or_else(|| {
                    default_key.map(|k| {
                        (
                            k.to_path_buf(),
                            PreviewOrigin::DefaultKey,
                            "default-key-path".to_owned(),
                        )
                    })
                });
            return Some(DraftPreviewTarget {
                host,
                host_origin: PreviewOrigin::ChannelRelay,
                host_focus: format!("route-field-{idx}-HostOrServer"),
                user,
                port: form_port.map(|p| (p, PreviewOrigin::ServerPort, port_focus.to_owned())),
                identity,
                proxy_jump: None,
                relay: Some((
                    server.to_owned(),
                    node.to_owned(),
                    format!("route-field-{idx}-HostOrServer"),
                )),
            });
        }
        let raw_host = draft.host.text.trim();
        if raw_host.is_empty() {
            continue;
        }
        if let Some((server, node, _)) = retty_net::relay::parse_relay_uri(raw_host) {
            let user = form_user.map(|u| (u, PreviewOrigin::ServerUser, user_focus.to_owned()));
            let identity = draft
                .identity_file
                .clone()
                .map(|k| {
                    (
                        k,
                        PreviewOrigin::ChannelKey,
                        format!("choose-route-key-{idx}"),
                    )
                })
                .or_else(|| form_key.map(|k| (k, PreviewOrigin::ServerKey, key_focus.to_owned())))
                .or_else(|| {
                    default_key.map(|k| {
                        (
                            k.to_path_buf(),
                            PreviewOrigin::DefaultKey,
                            "default-key-path".to_owned(),
                        )
                    })
                });
            return Some(DraftPreviewTarget {
                host: node.clone(),
                host_origin: PreviewOrigin::ChannelRelay,
                host_focus: format!("route-field-{idx}-HostOrServer"),
                user,
                port: form_port.map(|p| (p, PreviewOrigin::ServerPort, port_focus.to_owned())),
                identity,
                proxy_jump: None,
                relay: Some((server, node, format!("route-field-{idx}-HostOrServer"))),
            });
        }
        let (host, parsed_user, parsed_port) = if let Some(parsed) = parse_address(raw_host)
            && let Some(h) = parsed.host
        {
            (h, parsed.user, parsed.port)
        } else {
            (raw_host.to_owned(), None, None)
        };
        let route_port = draft
            .port
            .text
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0);
        let user = parsed_user
            .map(|u| {
                (
                    u,
                    PreviewOrigin::ChannelUser,
                    format!("route-field-{idx}-HostOrServer"),
                )
            })
            .or_else(|| form_user.map(|u| (u, PreviewOrigin::ServerUser, user_focus.to_owned())));
        let port = route_port
            .map(|p| {
                (
                    p,
                    PreviewOrigin::ChannelPort,
                    format!("route-field-{idx}-PortOrNode"),
                )
            })
            .or_else(|| {
                parsed_port.map(|p| {
                    (
                        p,
                        PreviewOrigin::ChannelPort,
                        format!("route-field-{idx}-HostOrServer"),
                    )
                })
            })
            .or_else(|| form_port.map(|p| (p, PreviewOrigin::ServerPort, port_focus.to_owned())));
        let identity = draft
            .identity_file
            .clone()
            .map(|k| {
                (
                    k,
                    PreviewOrigin::ChannelKey,
                    format!("choose-route-key-{idx}"),
                )
            })
            .or_else(|| form_key.map(|k| (k, PreviewOrigin::ServerKey, key_focus.to_owned())))
            .or_else(|| {
                default_key.map(|k| {
                    (
                        k.to_path_buf(),
                        PreviewOrigin::DefaultKey,
                        "default-key-path".to_owned(),
                    )
                })
            });
        let raw_jump = draft.proxy_jump.text.trim();
        let proxy_jump = (!raw_jump.is_empty()).then(|| {
            (
                raw_jump.to_owned(),
                format!("route-field-{idx}-JumpOrToken"),
            )
        });
        return Some(DraftPreviewTarget {
            host,
            host_origin: PreviewOrigin::ChannelHost,
            host_focus: format!("route-field-{idx}-HostOrServer"),
            user,
            port,
            identity,
            proxy_jump,
            relay: None,
        });
    }
    None
}

/// Computes the live, equivalent OpenSSH command preview and per-segment origins
/// directly from the current form draft (never stored as duplicated state).
pub fn preview_ssh_command(
    form: &MachineForm,
    default_key: Option<&Path>,
    local_user: &str,
    inline_editor: bool,
) -> Option<SshCommandPreview> {
    let target = resolve_draft_target(form, default_key, inline_editor)?;
    let mut parts = Vec::new();
    let mut cmd_tokens = vec!["ssh".to_owned()];

    if form.ssh_alias.is_some() {
        parts.push(SshPreviewPart {
            field: PreviewField::ConfigMode,
            origin: PreviewOrigin::StandaloneConfig,
            text: "-F none".to_owned(),
            focus_key: None,
            implicit: false,
        });
        cmd_tokens.push("-F".to_owned());
        cmd_tokens.push("none".to_owned());
    }

    if let Some((port, origin, focus)) = target.port
        && port != 22
    {
        parts.push(SshPreviewPart {
            field: PreviewField::Port,
            origin,
            text: format!("-p {port}"),
            focus_key: Some(focus),
            implicit: false,
        });
        cmd_tokens.push("-p".to_owned());
        cmd_tokens.push(port.to_string());
    }

    if let Some((path, origin, focus)) = target.identity {
        let shown = display_key_path(&path);
        parts.push(SshPreviewPart {
            field: PreviewField::Identity,
            origin,
            text: format!("-i {}", quote_shell_arg(&shown)),
            focus_key: Some(focus),
            implicit: false,
        });
        cmd_tokens.push("-oIdentitiesOnly=yes".to_owned());
        cmd_tokens.push("-i".to_owned());
        cmd_tokens.push(quote_shell_arg(&shown));
    }

    if let Some((jump, focus)) = target.proxy_jump {
        parts.push(SshPreviewPart {
            field: PreviewField::ProxyJump,
            origin: PreviewOrigin::ChannelJump,
            text: format!("-J {}", quote_shell_arg(&jump)),
            focus_key: Some(focus),
            implicit: false,
        });
        cmd_tokens.push("-J".to_owned());
        cmd_tokens.push(quote_shell_arg(&jump));
    } else if let Some((server, node, focus)) = target.relay {
        let relay_cmd = format!(
            "retty relay connect --server {} --node {}",
            quote_shell_arg(&server),
            quote_shell_arg(&node)
        );
        parts.push(SshPreviewPart {
            field: PreviewField::Relay,
            origin: PreviewOrigin::ChannelRelay,
            text: format!("-o ProxyCommand={}", quote_shell_arg(&relay_cmd)),
            focus_key: Some(focus),
            implicit: false,
        });
        cmd_tokens.push("-o".to_owned());
        cmd_tokens.push(format!("ProxyCommand={}", quote_shell_arg(&relay_cmd)));
    }

    let destination = match target.user {
        Some((user, origin, focus)) => {
            let dest = format!("{user}@{}", target.host);
            parts.push(SshPreviewPart {
                field: PreviewField::User,
                origin,
                text: user,
                focus_key: Some(focus),
                implicit: false,
            });
            dest
        }
        None => {
            parts.push(SshPreviewPart {
                field: PreviewField::User,
                origin: PreviewOrigin::ImplicitLocalUser,
                text: local_user.to_owned(),
                focus_key: Some(if inline_editor {
                    "server-user".to_owned()
                } else {
                    "form-field-2".to_owned()
                }),
                implicit: true,
            });
            target.host.clone()
        }
    };

    parts.push(SshPreviewPart {
        field: PreviewField::Host,
        origin: target.host_origin,
        text: target.host,
        focus_key: Some(target.host_focus),
        implicit: false,
    });
    cmd_tokens.push(quote_shell_arg(&destination));

    Some(SshCommandPreview {
        parts,
        copy_command: cmd_tokens.join(" "),
    })
}

/// Builds a temporary effective [`Machine`] from a [`MachineForm`] draft without
/// mutating saved configuration, suitable for connection testing or `~/.ssh/config` preview.
pub fn machine_from_form(
    form: &MachineForm,
    default_key: Option<&Path>,
) -> Result<Machine, String> {
    let value = |i: usize| form.fields[i].text.trim().to_owned();
    let is_new = form.id.is_none();
    let raw_quick = value(1);
    let quick = if is_new && !raw_quick.is_empty() {
        Some(parse_address(&raw_quick).ok_or_else(|| tr!("machine.badCommand").to_owned())?)
    } else {
        None
    };

    let form_user = value(2);
    if !form_user.is_empty() && !valid_user(&form_user) {
        return Err(tr!("form.separate").to_owned());
    }
    let form_port = match value(3) {
        t if t.is_empty() => None,
        t => Some(
            t.parse::<u16>()
                .ok()
                .filter(|&p| p > 0)
                .ok_or_else(|| tr!("form.portRange").to_owned())?,
        ),
    };
    let form_key = match value(4) {
        t if t.is_empty() => None,
        t => Some(identity_path(&t).ok_or_else(|| tr!("machine.badKey").to_owned())?),
    };

    let mut routes = Vec::new();
    if let Some(parsed) = &quick
        && let Some(host) = parsed.host.clone()
    {
        routes.push(Route {
            id: crate::config::PRIMARY_ROUTE_ID.to_owned(),
            label: String::new(),
            host,
            user: None,
            port: None,
            identity_file: None,
            proxy_jump: None,
            relay: None,
        });
    }

    for draft in &form.routes {
        if draft.is_relay {
            let raw_server = draft.relay_server.text.trim();
            let raw_node = draft.relay_node.text.trim();
            let raw_token = draft.relay_token.text.trim();
            if raw_server.is_empty() && raw_node.is_empty() && raw_token.is_empty() {
                continue;
            }
            let server = retty_net::relay::normalize_server_addr(raw_server)
                .filter(|s| retty_net::relay::valid_server_addr(s))
                .ok_or_else(|| tr!("machine.relayBadServer", server = raw_server))?;
            if !retty_net::relay::valid_node_id(raw_node) {
                return Err(tr!("machine.relayBadNode", node = raw_node));
            }
            if raw_token.is_empty() {
                return Err(tr!("machine.relayTokenRequired").to_owned());
            }
            routes.push(Route {
                id: draft.id.clone(),
                label: draft.label.text.trim().to_owned(),
                host: String::new(),
                user: None,
                port: None,
                identity_file: draft.identity_file.clone(),
                proxy_jump: None,
                relay: Some(RelayRoute {
                    jump_machine_id: draft.jump_machine_id.clone(),
                    server,
                    node: raw_node.to_owned(),
                    token: raw_token.to_owned(),
                }),
            });
            continue;
        }
        let raw_host = draft.host.text.trim();
        let raw_port = draft.port.text.trim();
        let raw_jump = draft.proxy_jump.text.trim();
        if raw_host.is_empty() && raw_port.is_empty() && raw_jump.is_empty() {
            continue;
        }
        if let Some((server, node, token)) = retty_net::relay::parse_relay_uri(raw_host) {
            routes.push(Route {
                id: draft.id.clone(),
                label: draft.label.text.trim().to_owned(),
                host: String::new(),
                user: None,
                port: None,
                identity_file: draft.identity_file.clone(),
                proxy_jump: None,
                relay: Some(RelayRoute {
                    jump_machine_id: None,
                    server,
                    node,
                    token,
                }),
            });
            continue;
        }
        let parsed =
            parse_address(raw_host).ok_or_else(|| tr!("machine.routeBadHost", host = raw_host))?;
        let host = parsed
            .host
            .filter(|h| valid_host(h))
            .ok_or_else(|| tr!("machine.routeBadHost", host = raw_host))?;
        let port = match raw_port {
            "" => parsed.port,
            text => {
                let p = text
                    .parse::<u16>()
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or_else(|| tr!("machine.routeBadPort").to_owned())?;
                if parsed.port.is_some() && parsed.port != Some(p) {
                    return Err(tr!("machine.conflict").to_owned());
                }
                Some(p)
            }
        };
        let proxy_jump = if raw_jump.is_empty() {
            None
        } else if valid_proxy_jump(raw_jump) {
            Some(raw_jump.to_owned())
        } else {
            return Err(tr!("machine.routeBadJump", jump = raw_jump));
        };
        routes.push(Route {
            id: draft.id.clone(),
            label: draft.label.text.trim().to_owned(),
            host,
            user: parsed.user,
            port,
            identity_file: draft.identity_file.clone(),
            proxy_jump,
            relay: None,
        });
    }

    if routes.is_empty() {
        return Err(tr!("machine.routeRequired").to_owned());
    }

    let primary_host = routes
        .iter()
        .find_map(|r| (!r.host.is_empty()).then(|| r.host.clone()))
        .or_else(|| {
            routes
                .iter()
                .find_map(|r| r.relay.as_ref().map(|rel| rel.node.clone()))
        })
        .unwrap_or_default();
    let name = match value(0) {
        n if n.is_empty() => primary_host.clone(),
        n => n,
    };

    let mut machine = Machine::ssh(&name, &primary_host);
    if let Some(id) = &form.id {
        machine.id = id.clone();
    }
    machine.ssh_alias = form.ssh_alias.clone();
    machine.user = (!form_user.is_empty())
        .then_some(form_user)
        .or_else(|| quick.as_ref().and_then(|m| m.user.clone()));
    machine.port = form_port.or_else(|| quick.as_ref().and_then(|m| m.port));
    machine.identity_file = form_key.or_else(|| default_key.map(Path::to_path_buf));
    machine.proxy_jump = routes.first().and_then(|r| r.proxy_jump.clone());
    machine.relay = routes.first().and_then(|r| r.relay.clone());
    machine.routes = routes;
    machine.unified_routes = true;
    machine.route_policy = form.route_policy;
    machine.remote_daemon = form.remote_daemon;
    machine.share_network = form.share_network;
    Ok(machine)
}

/// Stable connection signature for invalidating stale connection test results
/// whenever the user edits any endpoint-affecting field.
pub fn machine_test_fingerprint(machine: &Machine, default_key: Option<&Path>) -> String {
    let mut effective = machine.clone();
    if effective.identity_file.is_none() {
        effective.identity_file = default_key.map(Path::to_path_buf);
    }
    let primary = effective.primary_transport();
    format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        primary.ssh_alias.is_some(),
        primary.host,
        primary.user,
        primary.port.unwrap_or(22),
        primary.identity_file,
        primary.proxy_jump,
        primary.relay.as_ref().map(|r| (&r.server, &r.node)),
    )
}

pub fn draft_test_fingerprint(form: &MachineForm, default_key: Option<&Path>) -> String {
    match machine_from_form(form, default_key) {
        Ok(m) => machine_test_fingerprint(&m, default_key),
        Err(_) => format!(
            "invalid|{:?}|{}|{}|{}|{}|{:?}",
            form.ssh_alias,
            form.fields[1].text.trim(),
            form.fields[2].text.trim(),
            form.fields[3].text.trim(),
            form.fields[4].text.trim(),
            form.routes.first().map(|r| (
                r.host.text.trim(),
                r.port.text.trim(),
                r.proxy_jump.text.trim()
            )),
        ),
    }
}

/// Lightweight, non-interactive SSH connectivity and authentication check.
/// Does not open a terminal session, install a daemon, or touch ControlMaster sockets.
pub fn run_ssh_connection_test(machine: &Machine) -> Result<u32, String> {
    let primary = machine.primary_transport();
    let destination = primary
        .destination()
        .ok_or_else(|| tr!("ssh.invalid").to_owned())?;

    let mut cmd = Command::new("ssh");
    if primary.ssh_alias.is_some() {
        cmd.args(["-F", "none"]);
        #[cfg(test)]
        if let Some(config) = std::env::var_os("RETTY_TEST_SSH_CONFIG") {
            let known_hosts = Path::new(&config).with_file_name("known_hosts");
            cmd.arg(format!("-oUserKnownHostsFile={}", known_hosts.display()))
                .args([
                    "-oGlobalKnownHostsFile=/dev/null",
                    "-oStrictHostKeyChecking=yes",
                ]);
        }
    } else {
        #[cfg(test)]
        if let Some(config) = std::env::var_os("RETTY_TEST_SSH_CONFIG") {
            cmd.arg("-F").arg(config);
        }
    }

    cmd.args([
        "-T",
        "-oBatchMode=yes",
        &format!("-oConnectTimeout={TEST_CONNECT_TIMEOUT_SECS}"),
        "-oConnectionAttempts=1",
        "-oNumberOfPasswordPrompts=0",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oForwardX11=no",
        "-oControlMaster=no",
        "-oControlPath=none",
    ]);

    if let Some(port) = primary.port {
        cmd.arg("-p").arg(port.to_string());
    }
    if let Some(path) = &primary.identity_file {
        cmd.arg("-oIdentitiesOnly=yes").arg("-i").arg(path);
    }
    if let Some(relay) = &primary.relay {
        #[cfg(unix)]
        if let Some(proxy_cmd) = crate::deploy::relay_proxy_command(relay) {
            cmd.arg(format!("-oProxyCommand={proxy_cmd}"));
            cmd.env("RETTY_RELAY_TOKEN", &relay.token);
        } else {
            return Err(tr!("machine.relayBadServer", server = &relay.server));
        }
        #[cfg(not(unix))]
        {
            let _ = relay;
            return Err(tr!("servers.testFailed").to_owned());
        }
    } else if let Some(jump) = primary
        .proxy_jump
        .as_deref()
        .filter(|j| valid_proxy_jump(j))
    {
        cmd.arg("-J").arg(jump);
    }

    cmd.args(["--", &destination, "true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let started = Instant::now();
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut stderr = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = stderr.take() {
            let _ = pipe.take(8192).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = started + TEST_WALL_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    };

    let err_text = stderr_handle.join().unwrap_or_default();
    match status {
        Some(s) if s.success() => {
            let elapsed = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
            Ok(elapsed.max(1))
        }
        Some(s) => Err(concise_ssh_error(&err_text, s.code())),
        None => Err(tr!("servers.testTimeout").to_owned()),
    }
}

fn concise_ssh_error(stderr: &str, code: Option<i32>) -> String {
    for line in stderr.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.starts_with("**") || line.starts_with("Warning: Permanently added") {
            continue;
        }
        let cleaned = line.strip_prefix("ssh: ").unwrap_or(line);
        let max = 140;
        if cleaned.chars().count() > max {
            let truncated: String = cleaned.chars().take(max).collect();
            return format!("{truncated}…");
        }
        return cleaned.to_owned();
    }
    match code {
        Some(c) => format!("ssh exited with status {c}"),
        None => tr!("servers.testFailed").to_owned(),
    }
}

impl SshConfigEntry {
    pub fn from_machine(machine: &Machine) -> Option<Self> {
        let primary = machine.primary_transport();
        if primary.relay.is_some() {
            return None;
        }
        let host_name = primary
            .host
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty() && valid_host(h))?
            .to_owned();
        let alias = preferred_ssh_alias(machine, &host_name)?;
        let user = primary
            .user
            .as_deref()
            .map(str::trim)
            .filter(|u| valid_user(u))
            .map(str::to_owned);
        let port = primary.port.filter(|&p| p > 0);
        let identity_file = primary
            .identity_file
            .as_ref()
            .and_then(|p| p.to_str())
            .and_then(identity_path);
        let proxy_jump = primary
            .proxy_jump
            .as_deref()
            .map(str::trim)
            .filter(|j| valid_proxy_jump(j))
            .map(str::to_owned);
        Some(Self {
            alias,
            host_name,
            user,
            port,
            identity_file,
            proxy_jump,
        })
    }

    pub fn render_block(&self) -> String {
        let mut lines = vec![
            format!("Host {}", self.alias),
            format!("    HostName {}", self.host_name),
        ];
        if let Some(user) = &self.user {
            lines.push(format!("    User {user}"));
        }
        if let Some(port) = self.port
            && port != 22
        {
            lines.push(format!("    Port {port}"));
        }
        if let Some(path) = &self.identity_file {
            let shown = display_key_path(path);
            lines.push(format!(
                "    IdentityFile {}",
                quote_ssh_config_value(&shown)
            ));
        }
        if let Some(jump) = &self.proxy_jump {
            lines.push(format!("    ProxyJump {jump}"));
        }
        lines.join("\n")
    }
}

pub fn valid_ssh_alias(raw: &str) -> bool {
    let raw = raw.trim();
    valid_host(raw) && !raw.contains("..") && !raw.starts_with('.') && !raw.contains(':')
}

fn preferred_ssh_alias(machine: &Machine, fallback_host: &str) -> Option<String> {
    if let Some(alias) = machine
        .ssh_alias
        .as_deref()
        .map(str::trim)
        .filter(|a| valid_ssh_alias(a))
    {
        return Some(alias.to_owned());
    }
    let name = machine.name.trim();
    if valid_ssh_alias(name) {
        return Some(name.to_owned());
    }
    let sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "._-+".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches(|c| c == '-' || c == '.');
    if !trimmed.is_empty() && valid_ssh_alias(trimmed) {
        return Some(trimmed.to_owned());
    }
    valid_ssh_alias(fallback_host).then(|| fallback_host.to_owned())
}

fn parse_directive(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (key, args) = trimmed.split_once(|c: char| c.is_whitespace() || c == '=')?;
    Some((key, args.trim_start().trim_start_matches('=').trim_start()))
}

fn split_words(line: &str) -> Vec<String> {
    let mut token = String::new();
    let mut tokens = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    for c in line.chars() {
        if escaped {
            token.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '"' | '\'') {
            quote = Some(c);
        } else if quote.is_none() && c == '#' {
            break;
        } else if quote.is_none() && c.is_whitespace() {
            if !token.is_empty() {
                tokens.push(std::mem::take(&mut token));
            }
        } else {
            token.push(c);
        }
    }
    if quote.is_none() && !escaped && !token.is_empty() {
        tokens.push(token);
    }
    tokens
}

pub fn has_ssh_config_alias(contents: &str, alias: &str) -> bool {
    let mut conditional = false;
    for line in contents.lines() {
        let Some((key, tail)) = parse_directive(line) else {
            continue;
        };
        if key.eq_ignore_ascii_case("match") {
            conditional = true;
        } else if key.eq_ignore_ascii_case("host") {
            conditional = false;
            if split_words(tail)
                .iter()
                .any(|w| w.eq_ignore_ascii_case(alias))
            {
                return true;
            }
        } else if conditional {
            continue;
        }
    }
    false
}

/// Inserts or updates `entry` in an OpenSSH config document while preserving
/// unrelated `Host` / `Match` / `Include` blocks, comments, and unmanaged directives.
pub fn upsert_ssh_config_content(
    existing: &str,
    entry: &SshConfigEntry,
) -> (String, UpsertOutcome) {
    let lines: Vec<&str> = existing.lines().collect();
    let mut conditional = false;
    let mut exact_block: Option<(usize, usize)> = None;
    let mut multi_host_line: Option<usize> = None;

    let mut i = 0;
    while i < lines.len() {
        if let Some((key, tail)) = parse_directive(lines[i]) {
            if key.eq_ignore_ascii_case("match") {
                conditional = true;
            } else if key.eq_ignore_ascii_case("host") {
                conditional = false;
                let aliases = split_words(tail);
                if aliases.len() == 1 && aliases[0].eq_ignore_ascii_case(&entry.alias) {
                    let mut end = i + 1;
                    while end < lines.len() {
                        if let Some((k, _)) = parse_directive(lines[end])
                            && (k.eq_ignore_ascii_case("host")
                                || k.eq_ignore_ascii_case("match")
                                || (k.eq_ignore_ascii_case("include")
                                    && !lines[end].starts_with([' ', '\t'])))
                        {
                            break;
                        }
                        end += 1;
                    }
                    // Keep trailing blank lines outside the replaced block.
                    while end > i + 1 && lines[end - 1].trim().is_empty() {
                        end -= 1;
                    }
                    exact_block = Some((i, end));
                    break;
                } else if multi_host_line.is_none()
                    && aliases.iter().any(|a| a.eq_ignore_ascii_case(&entry.alias))
                {
                    multi_host_line = Some(i);
                }
            } else if conditional {
                i += 1;
                continue;
            }
        }
        i += 1;
    }

    let managed_lines = |indent: &str| -> Vec<String> {
        let mut out = vec![format!("{indent}HostName {}", entry.host_name)];
        if let Some(user) = &entry.user {
            out.push(format!("{indent}User {user}"));
        }
        if let Some(port) = entry.port
            && port != 22
        {
            out.push(format!("{indent}Port {port}"));
        }
        if let Some(path) = &entry.identity_file {
            let shown = display_key_path(path);
            out.push(format!(
                "{indent}IdentityFile {}",
                quote_ssh_config_value(&shown)
            ));
        }
        if let Some(jump) = &entry.proxy_jump {
            out.push(format!("{indent}ProxyJump {jump}"));
        }
        out
    };

    if let Some((start, end)) = exact_block {
        let indent = lines[start + 1..end]
            .iter()
            .find_map(|l| {
                if l.trim().is_empty() || l.trim_start().starts_with('#') {
                    return None;
                }
                let ws_len = l.len() - l.trim_start().len();
                (ws_len > 0).then(|| &l[..ws_len])
            })
            .unwrap_or("    ");

        let mut preserved = Vec::new();
        for &line in &lines[start + 1..end] {
            let is_managed = parse_directive(line).is_some_and(|(k, _)| {
                k.eq_ignore_ascii_case("hostname")
                    || k.eq_ignore_ascii_case("user")
                    || k.eq_ignore_ascii_case("port")
                    || k.eq_ignore_ascii_case("identityfile")
                    || k.eq_ignore_ascii_case("proxyjump")
            });
            if !is_managed {
                preserved.push(line.to_owned());
            }
        }

        let mut out = Vec::with_capacity(lines.len() + 6);
        for &l in &lines[..start] {
            out.push(l.to_owned());
        }
        out.push(lines[start].to_owned());
        out.extend(managed_lines(indent));
        out.extend(preserved);
        for &l in &lines[end..] {
            out.push(l.to_owned());
        }
        let mut rendered = out.join("\n");
        rendered.push('\n');
        return (rendered, UpsertOutcome::Updated);
    }

    if let Some(pos) = multi_host_line {
        let mut out = Vec::with_capacity(lines.len() + 8);
        for &l in &lines[..pos] {
            out.push(l.to_owned());
        }
        if !out.is_empty() && !out.last().is_some_and(|l| l.trim().is_empty()) {
            out.push(String::new());
        }
        for l in entry.render_block().lines() {
            out.push(l.to_owned());
        }
        out.push(String::new());
        for &l in &lines[pos..] {
            out.push(l.to_owned());
        }
        let mut rendered = out.join("\n");
        rendered.push('\n');
        return (rendered, UpsertOutcome::Updated);
    }

    let mut out = existing.trim_end_matches(['\r', '\n']).to_owned();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&entry.render_block());
    out.push('\n');
    (out, UpsertOutcome::Added)
}

pub fn ssh_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(config) = std::env::var_os("RETTY_TEST_SSH_CONFIG")
        && let Some(parent) = Path::new(&config).parent()
    {
        return parent.to_path_buf();
    }
    home_dir().join(".ssh")
}

/// Atomically writes or updates a `Host` block in `<ssh_dir>/config` with
/// private `0600` permissions on Unix.
pub fn write_ssh_config_entry(ssh_dir: &Path, entry: &SshConfigEntry) -> io::Result<UpsertOutcome> {
    let existed = ssh_dir.exists();
    std::fs::create_dir_all(ssh_dir)?;
    #[cfg(unix)]
    if !existed {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(ssh_dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = existed;

    let path = ssh_dir.join("config");
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let (updated, outcome) = upsert_ssh_config_content(&existing, entry);

    // Unique 0600 temporary sibling prevents symlink traversal and partial writes.
    let mut file = tempfile::NamedTempFile::new_in(ssh_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(updated.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(&path).map_err(|e| e.error)?;
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(ssh_dir) {
        let _ = dir.sync_all();
    }
    Ok(outcome)
}

pub fn ssh_config_has_alias_on_disk(ssh_dir: &Path, alias: &str) -> bool {
    let path = ssh_dir.join("config");
    std::fs::read_to_string(path).is_ok_and(|contents| has_ssh_config_alias(&contents, alias))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RoutePolicy;
    use crate::manage::RouteDraft;
    use rune::TextEdit;

    fn sample_form() -> MachineForm {
        MachineForm {
            ssh_alias: Some("gpu".into()),
            details: false,
            id: Some("machine-1".into()),
            fields: [
                TextEdit::new("gpu"),
                TextEdit::new("192.0.2.10"),
                TextEdit::new("ubuntu"),
                TextEdit::new("2222"),
                TextEdit::new(""),
                TextEdit::new(""),
                TextEdit::new(""),
            ],
            routes: vec![RouteDraft {
                id: "primary".into(),
                is_relay: false,
                jump_machine_id: None,
                label: TextEdit::new("LAN"),
                host: TextEdit::new("192.0.2.10"),
                port: TextEdit::new(""),
                proxy_jump: TextEdit::new("bastion"),
                relay_server: TextEdit::default(),
                relay_node: TextEdit::default(),
                relay_token: TextEdit::default(),
                identity_file: Some(PathBuf::from("/keys/id_ed25519")),
            }],
            route_policy: RoutePolicy::Priority,
            advanced: true,
            remote_daemon: true,
            share_network: false,
            sync_ssh_config: false,
            ssh_config_exists: false,
            error: None,
        }
    }

    #[test]
    fn preview_tracks_origins_and_implicit_local_user() {
        let form = sample_form();
        let preview = preview_ssh_command(&form, None, "alice", true).unwrap();
        assert_eq!(
            preview.copy_command,
            "ssh -F none -p 2222 -oIdentitiesOnly=yes -i /keys/id_ed25519 -J bastion ubuntu@192.0.2.10"
        );
        assert!(preview.parts.iter().any(|p| {
            p.field == PreviewField::ConfigMode && p.origin == PreviewOrigin::StandaloneConfig
        }));
        assert!(preview.parts.iter().any(|p| {
            p.field == PreviewField::User
                && p.origin == PreviewOrigin::ServerUser
                && p.text == "ubuntu"
                && !p.implicit
        }));
        assert!(preview.parts.iter().any(|p| {
            p.field == PreviewField::Identity && p.origin == PreviewOrigin::ChannelKey
        }));

        // Clearing explicit user surfaces the implicit local fallback user in the preview.
        let mut implicit = sample_form();
        implicit.fields[2] = TextEdit::default();
        let preview = preview_ssh_command(&implicit, None, "alice", true).unwrap();
        assert!(preview.copy_command.ends_with(" 192.0.2.10"));
        let user_part = preview
            .parts
            .iter()
            .find(|p| p.field == PreviewField::User)
            .unwrap();
        assert!(user_part.implicit);
        assert_eq!(user_part.origin, PreviewOrigin::ImplicitLocalUser);
        assert_eq!(user_part.text, "alice");
    }

    #[test]
    fn ssh_config_upsert_updates_in_place_and_preserves_unmanaged_options() {
        let initial = "\
# Personal SSH hosts
Host demo
    HostName 192.0.2.1
    User old
    ServerAliveInterval 60
    ProxyCommand nc -X 5 -x 127.0.0.1:6153 %h %p

Host other
    HostName 192.0.2.99
    User root
";
        let entry = SshConfigEntry {
            alias: "demo".into(),
            host_name: "192.0.2.10".into(),
            user: Some("ubuntu".into()),
            port: Some(2222),
            identity_file: Some(crate::import::expand_home(Path::new("~/.ssh/id_ed25519"))),
            proxy_jump: None,
        };
        let (updated, outcome) = upsert_ssh_config_content(initial, &entry);
        assert_eq!(outcome, UpsertOutcome::Updated);
        assert!(updated.contains("HostName 192.0.2.10"));
        assert!(updated.contains("User ubuntu"));
        assert!(updated.contains("Port 2222"));
        assert!(updated.contains("IdentityFile ~/.ssh/id_ed25519"));
        assert!(updated.contains("ServerAliveInterval 60"));
        assert!(updated.contains("ProxyCommand nc -X 5 -x 127.0.0.1:6153 %h %p"));
        assert!(updated.contains("Host other\n    HostName 192.0.2.99\n    User root"));
        assert!(!updated.contains("User old"));
    }

    #[test]
    fn ssh_config_upsert_does_not_clobber_multi_alias_siblings() {
        let initial = "Host demo staging\n    HostName 192.0.2.1\n    User old\n";
        let entry = SshConfigEntry {
            alias: "demo".into(),
            host_name: "192.0.2.10".into(),
            user: Some("ubuntu".into()),
            port: None,
            identity_file: None,
            proxy_jump: None,
        };
        let (updated, outcome) = upsert_ssh_config_content(initial, &entry);
        assert_eq!(outcome, UpsertOutcome::Updated);
        let demo_pos = updated.find("Host demo\n").unwrap();
        let multi_pos = updated.find("Host demo staging\n").unwrap();
        assert!(demo_pos < multi_pos);
    }

    #[test]
    fn write_ssh_config_entry_is_atomic_and_round_trips_with_import() {
        let dir = tempfile::tempdir().unwrap();
        let mut machine = Machine::ssh("gpu-box", "192.0.2.20");
        machine.user = Some("ubuntu".into());
        machine.port = Some(2200);
        let entry = SshConfigEntry::from_machine(&machine).unwrap();
        let outcome = write_ssh_config_entry(dir.path(), &entry).unwrap();
        assert_eq!(outcome, UpsertOutcome::Added);

        let contents = std::fs::read_to_string(dir.path().join("config")).unwrap();
        assert!(contents.contains("Host gpu-box"));
        assert!(contents.contains("HostName 192.0.2.20"));
        assert!(contents.contains("User ubuntu"));
        assert!(contents.contains("Port 2200"));

        // Re-importing with the same config.json must recognize it as already saved (0 new rows).
        let mut cfg = crate::config::AppConfig::default();
        cfg.upsert_machine(machine);
        let mut form = crate::import::ImportForm {
            input: TextEdit::new(contents),
            ..Default::default()
        };
        form.parse(&cfg);
        assert!(form.rows.is_empty(), "round-tripped host must deduplicate");
    }

    #[test]
    fn concise_ssh_error_skips_pq_warning_banners() {
        let stderr = "** WARNING: connection is not using a post-quantum key exchange algorithm.\n\
** This session may be vulnerable.\n\
alice@192.0.2.10: Permission denied (publickey).\n";
        assert_eq!(
            concise_ssh_error(stderr, Some(255)),
            "alice@192.0.2.10: Permission denied (publickey)."
        );
    }
}
