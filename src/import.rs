//! Discover explicit OpenSSH aliases without executing Match/ProxyCommand or copying secrets.
//! Use the alias, explicit HostName, User and opt-in IdentityFile hints. Port and proxy policy belong to Retty.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::config::{AppConfig, Machine, home_dir};
use crate::terminal::{SharedWaker, wake};
use rune::TextEdit;
use std::sync::mpsc;

pub const PAGE_SIZE: usize = 40;
pub const FILTER_AT: usize = 8;

pub(super) struct Discovery(mpsc::Receiver<Result<Source, String>>);

pub struct Candidate {
    pub machine: Machine,
    pub selected: bool,
    /// Staged separately so edits never change the current search results.
    pub user: TextEdit,
    pub address: TextEdit,
    pub provider: Option<&'static str>,
}

#[derive(Default)]
pub struct ImportForm {
    pub input: TextEdit,
    pub pasting: bool,
    pub rows: Vec<Candidate>,
    pub summary: String,
    pub direct: bool,
    pub previewed: String,
    pub filter: TextEdit,
    pub show_filtered: bool,
    pub key_options: Option<usize>,
    pub limit: usize,
    pub(super) pending: Option<Discovery>,
}

impl ImportForm {
    fn add(&mut self, config: &AppConfig, machines: Vec<Machine>, skipped: usize) {
        self.filter = TextEdit::default();
        self.limit = PAGE_SIZE;
        self.show_filtered = false;
        self.key_options = None;
        let mut aliases: HashSet<_> = config
            .machines
            .iter()
            .filter_map(|m| m.ssh_alias.as_ref().or(m.host.as_ref()))
            .map(|name| name.to_ascii_lowercase())
            .collect();
        let endpoint = |m: &Machine| {
            (
                m.host.as_deref().unwrap_or_default().to_ascii_lowercase(),
                m.user.clone(),
            )
        };
        let saved_manual_endpoints: HashSet<_> = config
            .machines
            .iter()
            .filter(|m| !m.is_local() && m.ssh_alias.is_none() && m.host.is_some())
            .map(endpoint)
            .collect();
        let address = |m: &Machine| {
            (
                m.host.as_deref().unwrap_or_default().to_ascii_lowercase(),
                m.user.clone(),
                m.port,
            )
        };
        let mut seen: HashSet<_> = config.machines.iter().map(address).collect();
        let total = machines.len();
        self.rows = machines
            .into_iter()
            .filter(|m| {
                if let Some(alias) = &m.ssh_alias {
                    let unique_alias = aliases.insert(alias.to_ascii_lowercase());
                    unique_alias && !saved_manual_endpoints.contains(&endpoint(m))
                } else {
                    seen.insert(address(m))
                }
            })
            .map(|machine| {
                let provider = provider(&machine);
                let user = TextEdit::new(machine.user.as_deref().unwrap_or_default());
                let address = TextEdit::new(machine.host.as_deref().unwrap_or_default());
                Candidate {
                    machine,
                    user,
                    address,
                    selected: provider.is_none(),
                    provider,
                }
            })
            .collect();
        self.summary = tr!(
            "import.summary",
            ready = self.rows.len(),
            duplicates = total - self.rows.len(),
            skipped = skipped
        );
    }

    pub fn toggle_providers(&mut self) {
        self.show_filtered = !self.show_filtered;
        self.limit = PAGE_SIZE;
        self.key_options = None;
        if !self.show_filtered {
            for row in self.rows.iter_mut().filter(|r| r.provider.is_some()) {
                row.selected = false;
            }
        }
    }

    /// Validate the entire selection before inserting even one server.
    pub fn prepare(&mut self) -> bool {
        for row in self.rows.iter_mut().filter(|row| row.selected) {
            if row.machine.ssh_alias.is_some() {
                let user = row.user.text.trim();
                if !user.is_empty() && !valid_user(user) {
                    self.summary = tr!("import.userError", name = &row.machine.name);
                    return false;
                }
                let address = row.address.text.trim();
                if !valid_host(address) {
                    self.summary = tr!("import.addressError", name = &row.machine.name);
                    return false;
                }
                row.machine.user = (!user.is_empty()).then(|| user.to_owned());
                row.machine.host = Some(address.to_owned());
                row.machine.identity_file = row
                    .machine
                    .identity_file
                    .as_ref()
                    .and_then(|path| identity_path(path.to_str()?));
            }
        }
        true
    }

    pub fn load(&mut self, base: PathBuf, waker: SharedWaker) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(Discovery(rx));
        self.rows.clear();
        self.key_options = None;
        self.input = TextEdit::default();
        self.previewed.clear();
        self.summary = tr!("import.loading").into();
        std::thread::spawn(move || {
            let path = base.join("config");
            let mut source = Source::default();
            let result = source
                .read(&base, &path, 0)
                .map(|()| source)
                .map_err(|e| tr!("import.readError", path = path.display(), error = e));
            if tx.send(result).is_ok() {
                wake(&waker);
            }
        });
    }

    /// Best-effort read of `~/.ssh/config` aliases for the Connect Omnibox worker thread.
    pub fn discover_ssh_hosts(base: PathBuf) -> Vec<Machine> {
        let path = base.join("config");
        let mut source = Source::default();
        if source.read(&base, &path, 0).is_ok() {
            source
                .hosts
                .into_iter()
                .filter(|m| provider(m).is_none())
                .collect()
        } else {
            Vec::new()
        }
    }

    pub fn poll(&mut self, config: &AppConfig) -> bool {
        let Some(job) = &self.pending else {
            return false;
        };
        if !self.input.text.is_empty() {
            // Pasted addresses take precedence even if discovery finishes late.
            self.pending = None;
            self.summary = tr!("import.previewHint").into();
            return true;
        }
        let result = match job.0.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err(tr!("import.interrupted").into()),
        };
        self.pending = None;
        match result {
            Ok(source) => self.add(config, source.hosts, source.skipped),
            Err(reason) => self.summary = reason,
        }
        true
    }

    pub fn matching(&self) -> impl Iterator<Item = (usize, &Candidate)> {
        let query = self.filter.text.trim().to_lowercase();
        self.rows.iter().enumerate().filter(move |(_, c)| {
            (self.show_filtered || c.provider.is_none())
                && (query.is_empty()
                    || c.machine.name.to_lowercase().contains(&query)
                    || c.machine
                        .host
                        .as_deref()
                        .is_some_and(|h| h.to_lowercase().contains(&query))
                    || c.machine
                        .user
                        .as_deref()
                        .is_some_and(|u| u.to_lowercase().contains(&query)))
        })
    }

    pub fn select_results(&mut self) {
        let rows: HashSet<usize> = self.matching().map(|(i, _)| i).collect();
        let filtered = !self.filter.text.trim().is_empty();
        let select = filtered || rows.iter().any(|&i| !self.rows[i].selected);
        for (i, row) in self.rows.iter_mut().enumerate() {
            if rows.contains(&i) {
                row.selected = select;
            } else if filtered {
                row.selected = false;
            }
        }
    }

    pub fn parse(&mut self, config: &AppConfig) {
        self.pending = None;
        self.previewed.clone_from(&self.input.text);
        let input = &self.input.text;
        if input.len() > 1024 * 1024
            || input.contains('\0')
            || input
                .lines()
                .any(|l| l.contains("-----BEGIN ") && l.contains("PRIVATE KEY-----"))
        {
            self.rows.clear();
            self.summary = tr!("import.invalidSource").to_owned();
            return;
        }
        if input
            .lines()
            .any(|line| directive(line).is_some_and(|(k, _)| k.eq_ignore_ascii_case("Host")))
        {
            let mut source = Source::default();
            source.parse(input, None, 0);
            self.add(config, source.hosts, source.skipped);
            return;
        }
        let mut hosts = Vec::new();
        let mut skipped = 0;
        for line in self
            .input
            .text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
        {
            match parse_address(line) {
                Some(m) if hosts.len() < 1024 => hosts.push(m),
                _ => skipped += 1,
            }
        }
        self.add(config, hosts, skipped);
    }
}

pub fn valid_host(host: &str) -> bool {
    if host.contains(':') {
        let (address, scope) = host.split_once('%').unwrap_or((host, ""));
        return address.parse::<std::net::Ipv6Addr>().is_ok()
            && (!host.contains('%') || valid_user(scope));
    }
    valid_user(host) && host.len() <= 255
}

pub fn valid_user(user: &str) -> bool {
    !user.is_empty()
        && !user.starts_with('-')
        && user
            .chars()
            .all(|c| c.is_alphanumeric() || "._-+".contains(c))
}

/// Validates an OpenSSH `-J` / `ProxyJump` hop specification (`[user@]host[:port][,...]`).
pub fn valid_proxy_jump(jump: &str) -> bool {
    !jump.is_empty()
        && jump.len() <= 512
        && !jump.chars().any(|c| c.is_whitespace() || c.is_control())
        && jump.split(',').all(|hop| {
            if hop.is_empty() || hop.starts_with('-') {
                return false;
            }
            let (user, rest) = match hop.split_once('@') {
                Some((u, r)) => (Some(u), r),
                None => (None, hop),
            };
            if user.is_some_and(|u| !valid_user(u)) {
                return false;
            }
            let host = if let Some(bracketed) = rest.strip_prefix('[') {
                let Some((addr, after)) = bracketed.split_once(']') else {
                    return false;
                };
                if let Some(port) = after.strip_prefix(':') {
                    if !port.parse::<u16>().is_ok_and(|p| p > 0) {
                        return false;
                    }
                } else if !after.is_empty() {
                    return false;
                }
                addr
            } else if let Some((h, port)) = rest.rsplit_once(':')
                && !h.contains(':')
            {
                if !port.parse::<u16>().is_ok_and(|p| p > 0) {
                    return false;
                }
                h
            } else {
                rest
            };
            valid_host(host)
        })
}

pub fn expand_home(path: &Path) -> PathBuf {
    path.strip_prefix("~")
        .map(|rest| home_dir().join(rest))
        .unwrap_or_else(|_| path.into())
}

/// Accept only destinations, never arbitrary ssh flags or remote commands.
pub(crate) fn parse_address(line: &str) -> Option<Machine> {
    let mut parts = line.split_whitespace();
    let mut addr = parts.next()?;
    let mut port = None;
    if addr == "ssh" {
        addr = parts.next()?;
        if let Some(number) = addr.strip_prefix("-p") {
            let number = if number.is_empty() {
                parts.next()?
            } else {
                number
            };
            port = Some(number.parse::<u16>().ok()?);
            addr = parts.next()?;
        }
    }
    if parts.next().is_some() {
        return None;
    }
    let addr = addr
        .strip_prefix("ssh://")
        .unwrap_or(addr)
        .trim_end_matches('/');
    let (user, host) = match addr.split_once('@') {
        Some((u, h)) if valid_user(u) => (Some(u.to_owned()), h),
        Some(_) => return None,
        None => (None, addr),
    };
    let (host, extra) = if let Some(bracket) = host.strip_prefix('[') {
        let (ipv6, tail) = bracket.split_once(']')?;
        if !ipv6.contains(':') || !valid_host(ipv6) {
            return None;
        }
        (
            ipv6,
            if tail.is_empty() {
                None
            } else {
                Some(tail.strip_prefix(':')?)
            },
        )
    } else if host.matches(':').count() == 1 {
        let (host, number) = host.split_once(':')?;
        (host, Some(number))
    } else {
        (host, None)
    };
    if let Some(number) = extra {
        if port.is_some() {
            return None;
        }
        port = Some(number.parse().ok()?);
    }
    if !valid_host(host) || port == Some(0) {
        return None;
    }
    let display = match port {
        Some(p) if extra.is_none() => format!("{addr}:{p}"),
        _ => addr.to_owned(),
    };
    let mut machine = Machine::ssh(&display, host);
    machine.port = port;
    machine.user = user;
    Some(machine)
}

pub fn same_destination(saved: &Machine, incoming: &Machine) -> bool {
    if saved.is_local() || incoming.is_local() {
        return false;
    }
    if let Some(alias) = incoming.ssh_alias.as_ref() {
        let alias_match = saved
            .ssh_alias
            .as_ref()
            .or(saved.host.as_ref())
            .is_some_and(|a| a.eq_ignore_ascii_case(alias));
        if alias_match {
            return true;
        }
        return saved.ssh_alias.is_none()
            && saved
                .host
                .as_deref()
                .zip(incoming.host.as_deref())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            && saved.user == incoming.user
            && (incoming.port.is_none()
                || saved.port.unwrap_or(22) == incoming.port.unwrap_or(22));
    }
    saved.destination() == incoming.destination()
        && saved.port.unwrap_or(22) == incoming.port.unwrap_or(22)
}

fn provider(machine: &Machine) -> Option<&'static str> {
    let alias = machine.ssh_alias.as_ref()?;
    let host = machine
        .host
        .as_deref()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let bare = host.eq_ignore_ascii_case(alias.trim_end_matches('.'));
    match host.as_str() {
        "github.com" | "ssh.github.com" => Some("GitHub"),
        "gitlab.com" | "altssh.gitlab.com" => Some("GitLab"),
        "bitbucket.org" | "altssh.bitbucket.org" => Some("Bitbucket"),
        "gitee.com" => Some("Gitee"),
        "github" if bare => Some("GitHub"),
        "gitlab" if bare => Some("GitLab"),
        "bitbucket" if bare => Some("Bitbucket"),
        "gitee" if bare => Some("Gitee"),
        _ => None,
    }
}

/// Only local, literal paths. SSH tokens and environment expansions from an
/// imported file are never evaluated and no private key is opened here.
pub fn identity_path(raw: &str) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.len() > 4096
        || raw.contains(['%', '$'])
        || raw.chars().any(char::is_control)
        || raw.contains("PRIVATE KEY-----")
    {
        return None;
    }
    let path = Path::new(raw);
    if !path.is_absolute() && !raw.starts_with("~/") {
        return None;
    }
    Some(expand_home(path))
}

fn directive(line: &str) -> Option<(&str, &str)> {
    let (key, args) = line
        .trim()
        .split_once(|c: char| c.is_whitespace() || c == '=')?;
    Some((key, args.trim_start().trim_start_matches('=').trim_start()))
}

#[derive(Default)]
struct Source {
    visited: HashSet<PathBuf>,
    hosts: Vec<Machine>,
    by_alias: std::collections::HashMap<String, usize>,
    resolved: HashSet<usize>,
    resolved_user: HashSet<usize>,
    skipped: usize,
    bytes: usize,
}

impl Source {
    fn read(&mut self, base: &Path, path: &Path, depth: usize) -> std::io::Result<()> {
        if depth > 12 || self.visited.len() >= 128 || !self.visited.insert(path.canonicalize()?) {
            self.skipped += 1;
            return Ok(());
        }
        let meta = path.metadata()?;
        if !meta.is_file()
            || meta.len() > 1024 * 1024
            || self.bytes + meta.len() as usize > 8 * 1024 * 1024
        {
            return Err(std::io::Error::other(tr!("import.fileType")));
        }
        let contents = std::fs::read_to_string(path)?;
        self.bytes += contents.len();
        self.parse(&contents, Some(base), depth);
        Ok(())
    }

    // A pasted document is always parsed in isolation. Only explicit discovery
    // from disk follows Includes, bounded above and with cycles suppressed.
    fn parse(&mut self, contents: &str, base: Option<&Path>, depth: usize) {
        let mut active = Vec::new();
        let mut conditional = false;
        for line in contents.lines() {
            let Some((key, tail)) = directive(line) else {
                continue;
            };
            match key.to_ascii_lowercase().as_str() {
                "match" => {
                    active.clear();
                    conditional = true;
                }
                "host" => {
                    conditional = false;
                    active.clear();
                    for alias in words(tail) {
                        if !valid_host(&alias) || alias.contains("..") || alias.starts_with('.') {
                            self.skipped += 1;
                            continue;
                        }
                        let lower = alias.to_ascii_lowercase();
                        let index = if let Some(index) = self.by_alias.get(&lower) {
                            *index
                        } else {
                            if self.hosts.len() >= 1024 {
                                self.skipped += 1;
                                continue;
                            }
                            let index = self.hosts.len();
                            let mut m = Machine::ssh(&alias, &alias);
                            m.ssh_alias = Some(alias);
                            self.hosts.push(m);
                            self.by_alias.insert(lower, index);
                            index
                        };
                        if !active.contains(&index) {
                            active.push(index);
                        }
                    }
                }
                "include" if !conditional => {
                    let Some(base) = base else { continue };
                    for token in words(tail) {
                        if token.contains("**")
                            || token.contains(['%', '$'])
                            || self.visited.len() >= 128
                        {
                            self.skipped += 1;
                            continue;
                        }
                        let pattern = base.join(expand_home(Path::new(&token)));
                        if let Ok(paths) = glob::glob(&pattern.to_string_lossy()) {
                            for included in paths.flatten().take(128) {
                                if self.read(base, &included, depth + 1).is_err() {
                                    self.skipped += 1;
                                }
                            }
                        }
                    }
                }
                "hostname" | "user" | "identityfile" if !active.is_empty() => {
                    let args = words(tail);
                    let [raw] = args.as_slice() else { continue };
                    if key.eq_ignore_ascii_case("hostname") {
                        let host = raw
                            .strip_prefix('[')
                            .and_then(|v| v.strip_suffix(']'))
                            .unwrap_or(raw);
                        if !valid_host(host) || host.contains("..") {
                            continue;
                        }
                        for &i in &active {
                            if self.resolved.insert(i) {
                                self.hosts[i].host = Some(host.to_owned());
                            }
                        }
                    } else if key.eq_ignore_ascii_case("user") {
                        if !valid_user(raw) {
                            continue;
                        }
                        for &i in &active {
                            if self.resolved_user.insert(i) {
                                self.hosts[i].user = Some(raw.to_owned());
                            }
                        }
                    } else if identity_path(raw).is_some() {
                        let path = PathBuf::from(raw);
                        for &i in &active {
                            let hints = &mut self.hosts[i].identity_hints;
                            if hints.len() < 6 && !hints.contains(&path) {
                                hints.push(path.clone());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn words(line: &str) -> Vec<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_destinations_only() {
        let host = parse_address("ssh://alice@[2001:db8::1]:2201/").unwrap();
        assert_eq!(host.host.as_deref(), Some("2001:db8::1"));
        assert_eq!(host.user.as_deref(), Some("alice"));
        assert_eq!(host.port, Some(2201));
        assert_eq!(
            parse_address("ssh -p 2022 user@gpu").unwrap().port,
            Some(2022)
        );
        let compact = parse_address("ssh -p2202 dev@host").unwrap();
        assert_eq!(compact.port, Some(2202));
        assert_eq!(compact.name, "dev@host:2202");
        assert_eq!(
            parse_address("ssh://[fe80::1%eth0]:2022")
                .unwrap()
                .host
                .as_deref(),
            Some("fe80::1%eth0")
        );
        for rejected in [
            "[host]:2222",
            "[fe80::1%]:22",
            "-o",
            "user@-i",
            "x:0",
            "x:99999",
            "ssh x ls",
            "u:pass@host",
            "ssh -o foo x",
            "x;cmd",
            "a@b@c",
            "x:",
            "ssh://x/path",
        ] {
            assert!(parse_address(rejected).is_none(), "{rejected}");
        }
    }

    #[test]
    fn late_ssh_config_results_do_not_replace_pasted_addresses() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config"), "Host from-disk").unwrap();
        let mut form = ImportForm::default();
        form.load(dir.path().into(), Default::default());
        let config = AppConfig::default();
        form.input = TextEdit::new("ssh -p 2222 dev@pasted");
        assert!(form.poll(&config));
        form.parse(&config);
        assert!(!form.poll(&config));
        assert_eq!(form.rows.len(), 1);
        assert_eq!(form.rows[0].machine.name, "dev@pasted:2222");
    }

    #[test]
    fn config_is_a_suggestion_not_a_login_policy() {
        let cfg = AppConfig::default();
        let mut form = ImportForm {
            input: TextEdit::new(
                r#"Host example staging
HostName 192.0.2.10
Port 2200
User someone
ProxyJump bastion
ProxyCommand placeholder
IdentityFile "~/.ssh/example key"
IdentityFile %d/.ssh/ignored
IdentityFile ~/.ssh/example2
IdentityFile ~/.ssh/example2
Match exec "false"
 HostName github.com
 IdentityFile /ignored
Host gh-work
 HostName ssh.github.com
Host GitLab.COM.
Host github
Host gitlab-runner
 HostName gitlab.internal
Host *
 IdentityFile ~/.ssh/ignored
Include ~/.ssh/more"#,
            ),
            ..Default::default()
        };
        form.parse(&cfg);
        assert_eq!(form.rows.len(), 6);
        assert_eq!(
            form.matching()
                .map(|(_, c)| c.machine.name.as_str())
                .collect::<Vec<_>>(),
            ["example", "staging", "gitlab-runner"]
        );
        assert!(form.rows[2..5].iter().all(|c| !c.selected));
        form.select_results();
        assert!(form.rows.iter().all(|c| !c.selected));
        form.select_results();
        assert_eq!(form.rows.iter().filter(|c| c.selected).count(), 3);
        form.show_filtered = true;
        assert_eq!(form.matching().count(), 6);
        form.filter = TextEdit::new("192.0.2.");
        assert_eq!(form.matching().count(), 2);
        let machine = &form.rows[0].machine;
        assert_eq!(machine.ssh_alias.as_deref(), Some("example"));
        assert_eq!(machine.user.as_deref(), Some("someone"));
        assert_eq!(machine.destination().as_deref(), Some("someone@192.0.2.10"));
        assert_eq!(
            machine.identity_hints,
            [
                PathBuf::from("~/.ssh/example key"),
                PathBuf::from("~/.ssh/example2")
            ]
        );
        assert!(
            machine.identity_file.is_none()
                && machine.port.is_none()
                && machine.proxy_jump.is_none()
        );
        let command = machine.target().launch(Path::new("/"), &[], &[]);
        assert!(command.args.windows(2).any(|args| args == ["-F", "none"]));
        assert!(!command.args.contains(&"-i".to_string()));
        assert_eq!(
            crate::latency::Endpoint::machine(machine),
            Some(crate::latency::Endpoint::Direct("192.0.2.10".into(), 22))
        );
    }

    #[test]
    fn ssh_config_user_follows_first_match_and_rejects_tokens() {
        let cfg = AppConfig::default();
        let mut form = ImportForm {
            input: TextEdit::new(
                "Host first\n  HostName 192.0.2.11\n  User alice\n  User bob\n\
Host token-user\n  HostName 192.0.2.12\n  User %r\n\
Host bad-flag\n  HostName 192.0.2.13\n  User -oProxyCommand=bad\n\
Host eq-user\n  HostName=192.0.2.14\n  User=deploy\n",
            ),
            ..Default::default()
        };
        form.parse(&cfg);
        assert_eq!(form.rows.len(), 4);
        assert_eq!(form.rows[0].machine.user.as_deref(), Some("alice"));
        assert_eq!(form.rows[0].user.text, "alice");
        assert!(form.rows[1].machine.user.is_none());
        assert!(form.rows[2].machine.user.is_none());
        assert_eq!(form.rows[3].machine.user.as_deref(), Some("deploy"));

        form.rows[0].user = TextEdit::new("-bad");
        assert!(!form.prepare());
        form.rows[0].user = TextEdit::new("carol");
        assert!(form.prepare());
        assert_eq!(form.rows[0].machine.user.as_deref(), Some("carol"));
    }

    #[test]
    fn imported_keys_inherit_without_mutating_saved_credentials_or_reusing_control_sockets() {
        let mut cfg = AppConfig::default();
        let mut machine = Machine::ssh("lab", "lab.example");
        let id = machine.id.clone();
        let key = |name: &str| PathBuf::from(format!("/keys/{name}"));
        let legacy = machine.control_path();
        machine.ssh_alias = Some("lab".into());
        assert_ne!(legacy, machine.control_path());
        let inherited = crate::config::Route::new("LAN", "192.0.2.5");
        let mut alternate = crate::config::Route::new("WAN", "server.example");
        alternate.identity_file = Some(key("wan"));
        alternate.port = Some(2222);
        machine.unified_routes = true;
        machine.routes = vec![inherited, alternate];
        cfg.upsert_machine(machine.clone());
        cfg.default_identity_file = Some(key("shared"));
        let effective = cfg.connection_machine(&id).unwrap();
        assert!(cfg.machine(&id).unwrap().identity_file.is_none());
        let routes = effective.all_routes();
        assert_eq!(routes[0].identity_file, Some(key("shared")));
        let wan = effective.with_route(&routes[1]);
        assert_eq!(wan.identity_file, Some(key("wan")));
        assert_eq!(wan.destination().as_deref(), Some("server.example"));
        assert_ne!(effective.control_path(), wan.control_path());
        assert_eq!(wan.port, Some(2222));
        machine.identity_file = Some(key("lab"));
        cfg.upsert_machine(machine);
        let updated = cfg.connection_machine(&id).unwrap();
        assert_ne!(updated.control_path(), effective.control_path());
        assert_eq!(updated.all_routes()[0].identity_file, Some(key("lab")));
        assert_eq!(updated.all_routes()[1].identity_file, Some(key("wan")));
        assert!(
            cfg.connection_machine("local")
                .unwrap()
                .identity_file
                .is_none()
        );
        let args = updated.target().launch(Path::new("/"), &[], &[]).args;
        assert!(args.windows(2).any(|w| w == ["-i", "/keys/lab"]));
        assert!(args.contains(&"-oIdentitiesOnly=yes".into()));
    }

    #[test]
    fn config_deduplicates_preserves_aliases_and_limits_include_cycles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::write(path.join("config"),"Host * !skip *.example\nHost = gpu GPU a # note\n HostName real\nInclude \"hosts dir/*.conf\"\nMatch exec \"false\"").unwrap();
        std::fs::create_dir(path.join("hosts dir")).unwrap();
        std::fs::write(
            path.join("hosts dir/dev.conf"),
            "Include config\nhOsT=dev \"db\"\n",
        )
        .unwrap();
        let mut cfg = AppConfig::default();
        cfg.upsert_machine(Machine::ssh("old", "a"));
        let mut form = ImportForm::default();
        form.load(path.into(), Default::default());
        let start = std::time::Instant::now();
        while !form.poll(&cfg) {
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(
            form.rows
                .iter()
                .map(|c| c.machine.name.as_str())
                .collect::<Vec<_>>(),
            ["gpu", "dev", "db"]
        );
        assert_eq!(form.rows[0].machine.ssh_alias.as_deref(), Some("gpu"));
        assert_eq!(form.rows[0].machine.destination().unwrap(), "real");
    }
}
