//! Local fixtures for the screenshot renderer. Never start remote transports.
use super::*;

/// Named starting states for `retty --snap out.png --scene NAME` previews.
pub(super) type Scene = (&'static str, fn(&mut AppState));

pub(super) const SCENES: &[Scene] = &[
    ("split", |state| state.open_right()),
    ("pages", |state| {
        let machine = state.config.active_page().machine_id.clone();
        state.new_page(&machine);
        state.new_page(&machine);
    }),
    ("tools", |state| {
        let mut machine = config::Machine::ssh("GPU", "gpu.example.com");
        machine.share_network = true;
        state.config.upsert_machine(machine);
        state.tools_open = true;
    }),
    ("home", |state| state.connect_machine("local")),
    ("overview", |state| state.open_switcher()),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("workspace", |s| {
        workspace::setup(s);
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("server-home", |s| {
        let id = workspace::setup(s);
        s.connect_machine(&id);
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("network", |s| {
        let id = workspace::setup(s);
        s.machine_tools(&id);
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("network-details", |s| {
        let id = workspace::setup(s);
        s.hosts.preview_connected(&id);
        s.machine_tools(&id);
        s.net_ui.details_open = true;
        s.preview_traffic(
            &id,
            retty_net::TrafficSnapshot {
                source: retty_net::TrafficSource::ReverseShare,
                active_conns: 1,
                total_conns: 209,
                failed_conns: 0,
                tx_bytes: 865_792,
                rx_bytes: 13_526_630,
                idle_for: None,
                last_error: retty_net::TrafficErrorKind::None,
            },
            retty_net::TrafficRates {
                tx_bytes_per_sec: 0,
                rx_bytes_per_sec: 0,
            },
        );
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("files", workspace::files),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("desktop-zh", |s| {
        workspace::desktop(s, i18n::Language::Chinese)
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("overview-en", |s| {
        workspace::desktop(s, i18n::Language::English);
        s.open_switcher();
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("overview-zh", |s| {
        workspace::desktop(s, i18n::Language::Chinese);
        s.open_switcher();
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("notifications", |s| {
        workspace::desktop(s, i18n::Language::Chinese);
        s.open_notifications();
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("notifications-mixed", |s| {
        workspace::desktop(s, i18n::Language::Chinese);
        s.inbox.entries.push(crate::inbox::Entry {
            phase: crate::inbox::Phase::Received,
            unread: true,
            record: crate::inbox::Record {
                host: "local".into(),
                machine: "Build 01".into(),
                file: retty_daemon::Transfer {
                    id: retty_daemon::TransferId::new_v4(),
                    name: "report.pdf".into(),
                    bytes: 42_000,
                    sha256: "a".repeat(64),
                    created_at: 1,
                },
                received_at: Some(1),
            },
        });
        s.inbox.sent.push(crate::inbox::Dispatch {
            id: retty_daemon::TransferId::new_v4(),
            name: "weights.bin".into(),
            machine: "Build 01".into(),
            status: crate::inbox::Delivery::Failed("connection reset".into()),
            time: 1,
            host: "local".into(),
            bytes: 1024,
            source: None,
            cancel: None,
            speed: None,
        });
        s.open_notifications();
    }),
    ("servers", |state| directory(state, 2)),
    ("servers-100", |state| directory(state, 100)),
    ("servers-500", |state| directory(state, 500)),
    ("import-ssh", import_ssh),
    ("appearance-zh", |s| {
        chinese(s);
        s.open_settings();
    }),
    ("permissions-zh", |s| {
        chinese(s);
        preview_macos_permissions(s);
    }),
    ("permissions-en", |s| {
        s.config.appearance.language = i18n::Language::English;
        #[cfg(not(test))]
        s.config.appearance.language.apply();
        preview_macos_permissions(s);
    }),
    ("shortcuts-zh", |s| {
        chinese(s);
        s.open_settings();
        s.settings_tab(manage::SettingsTab::Shortcuts);
    }),
    ("about-zh", |s| {
        chinese(s);
        s.open_about();
    }),
    ("home-zh", |s| {
        chinese(s);
        s.connect_machine("local");
    }),
    ("machine", |state| state.open_machine_form(None)),
    ("about", |state| state.open_about()),
    ("settings", |state| state.open_settings()),
    #[cfg(unix)]
    ("inbox", |state| state.open_inbox()),
    ("import", |state| {
        let mut form = import::ImportForm {
            input: rune::TextEdit::new(
                "dev@build.local:2222
ssh gpu-01
ops@staging",
            ),
            ..Default::default()
        };
        form.parse(&state.config);
        state.panel = app::Panel::Import(Box::new(form));
    }),
];

fn chinese(state: &mut AppState) {
    state.config.appearance.language = i18n::Language::Chinese;
    #[cfg(not(test))]
    state.config.appearance.language.apply();
}

fn preview_macos_permissions(state: &mut AppState) {
    use crate::core::permissions::{PermissionId, PermissionPlatform, PermissionStatus};
    state.permissions = crate::permissions::PermissionsRuntime::new(
        PermissionPlatform::MacOs,
        env!("CARGO_PKG_VERSION"),
        None,
        state.wake.clone(),
    );
    state.permissions.core.apply_preview_states(&[
        (
            PermissionId::FullDiskAccess,
            PermissionStatus::NeedsSettings,
        ),
        (PermissionId::Desktop, PermissionStatus::Granted),
        (PermissionId::Documents, PermissionStatus::NotChecked),
        (PermissionId::Downloads, PermissionStatus::Denied),
        (
            PermissionId::LocalNetwork,
            PermissionStatus::OptionalManaged,
        ),
    ]);
    state.permissions.core.set_panel_open(true);
    state.panel = app::Panel::Permissions { onboarding: true };
}

fn directory(state: &mut AppState, count: usize) {
    chinese(state);
    state.config.default_identity_file = Some("~/.ssh/id_ed25519".into());
    let mut build = config::Machine::ssh("Build 01", "10.0.0.18");
    build.user = Some("deploy".into());
    build.unified_routes = true;
    for (name, address, port) in [("LAN", "10.0.0.18", 22), ("WAN", "build.example.net", 2222)] {
        build.routes.push(config::Route {
            id: name.to_owned(),
            label: name.to_owned(),
            host: address.to_owned(),
            port: Some(port),
            user: None,
            identity_file: None,
            proxy_jump: None,
            relay: None,
        });
    }
    state.config.upsert_machine(build);
    let mut lab = config::Machine::ssh("Lab", "lab.example.net");
    lab.user = Some("alice".into());
    state.config.upsert_machine(lab);
    for i in 3..=count {
        let role = ["API", "Edge", "DB", "Web", "Worker", "Proxy"][(i - 3) % 6];
        let mut m = config::Machine::ssh(
            &format!("{role} {i:03}"),
            &format!("{}-{i:03}.example.net", role.to_lowercase()),
        );
        m.user = Some(if i % 3 == 0 { "deploy" } else { "ops" }.into());
        state.config.upsert_machine(m);
    }
    state.open_servers_settings();
}

fn import_ssh(state: &mut AppState) {
    chinese(state);
    state.open_servers_settings();
    let mut form = import::ImportForm {
        input: rune::TextEdit::new(
            "Host staging
  HostName staging.example.net
  IdentityFile ~/.ssh/staging
Host gpu-02
  HostName 10.32.0.42
Host gitlab-runner
  HostName runner.lan
  IdentityFile ~/.ssh/runner
Host github.com gitlab.com bitbucket.org",
        ),
        ..Default::default()
    };
    form.parse(&state.config);
    if let app::Panel::Settings(parent) =
        std::mem::replace(&mut state.panel, app::Panel::Import(Box::new(form)))
    {
        state.settings_parent = Some(parent);
    }
}

#[cfg(all(unix, any(test, feature = "tooling")))]
mod workspace {
    use super::*;
    use crate::latency::{Endpoint, Observation, Reading, Service};
    use std::time::{Duration, Instant};

    pub(super) fn setup(s: &mut AppState) -> String {
        chinese(s);
        let mut lab = config::Machine::ssh("Lab", "lab.example.net");
        lab.user = Some("alice".into());
        let host = lab.id.clone();
        let now = Instant::now();
        let history = [
            81, 72, 65, 82, 79, 67, 65, 74, 68, 93, 84, 73, 76, 72, 63, 68, 64, 67, 70, 95, 86, 72,
            67, 76,
        ];
        s.probes.insert_for_test(
            Endpoint::machine(&lab).unwrap(),
            Service::Ssh,
            history
                .iter()
                .enumerate()
                .map(|(i, ms)| Observation {
                    at: now
                        .checked_sub(Duration::from_secs(((history.len() - 1 - i) * 2) as u64))
                        .unwrap_or(now),
                    reading: Reading::Timed(Duration::from_millis(*ms)),
                })
                .collect(),
        );
        s.config.upsert_machine(lab);
        let page = add_page(
            s,
            &host,
            "Retty",
            "~/project",
            &[
                ("review", BLOCKED),
                (
                    "release",
                    "\x1b[38;2;111;217;190m~ \x1b[38;2;149;186;248m❯ \x1b[0m",
                ),
            ],
            1,
        );
        s.config.active_page_id = page;
        s.sidebar_open = true;
        host
    }

    const BLOCKED: &str = "\x1b]7501;state=blocked:kind=question\x07";

    fn add_page(
        s: &mut AppState,
        host: &str,
        title: &str,
        dir: &str,
        tabs: &[(&str, &str)],
        selected: usize,
    ) -> String {
        let mut page = config::WorkPage::new(title, s.config.machine(host).unwrap());
        page.cwd = dir.into();
        let id = page.id.clone();
        s.config.pages.push(page);
        let view = s.pages.entry(id.clone()).or_default();
        for &(name, output) in tabs {
            let tab = s.next_id;
            s.next_id += 1;
            let session =
                terminal::TerminalSession::preview(tab, id.clone(), name, dir, output.as_bytes());
            s.sessions.push(session);
            view.tabs.push(tab);
            view.tab_meta.entry(tab).or_default().title = Some(name.to_owned());
        }
        view.active = Some(view.tabs[selected]);
        id
    }

    // Feed the same VT parser as real sessions, so screenshots exercise font
    // shaping, split sizing, activity signals, tab titles and the actual grid.
    pub(super) fn desktop(s: &mut AppState, language: i18n::Language) {
        use crate::core::notify::{AlertItem, AlertKind};
        s.config.appearance.language = language;
        #[cfg(not(test))]
        language.apply();
        let zh = language == i18n::Language::Chinese;
        let prompt = "\x1b[38;2;111;217;190m~/dev/retty \x1b[38;2;172;159;255m main  \x1b[38;2;149;186;248m❯ \x1b[0m";
        let shell = format!(
            "{prompt}cargo check --workspace\r\n\
             \x1b[32m    Checking\x1b[0m retty-core v2.1.0\r\n\
             \x1b[32m    Checking\x1b[0m retty-vt v2.1.0\r\n\
             \x1b[32m    Checking\x1b[0m retty-net v2.1.0\r\n\
             \x1b[32m    Checking\x1b[0m retty-daemon v2.1.0\r\n\
             \x1b[32m    Checking\x1b[0m retty v2.1.0\r\n\
             \x1b[32m    Finished\x1b[0m `dev` profile in 2.83s\r\n\r\n\
             {prompt}git status --short\r\n\
             \x20\x1b[33mM\x1b[0m src/ui/sidebar.rs\r\n\
             \x20\x1b[33mM\x1b[0m src/ui/tabs.rs\r\n\r\n{prompt}"
        );
        let docs = format!(
            "\x1b]7501;state=working\x07{prompt}pnpm docs:dev\r\n\r\n\
             \x1b[32m  vitepress\x1b[0m  v1.6.4\r\n\r\n\
             \x1b[32m  ➜\x1b[0m  Local:   \x1b[36mhttp://localhost:5173/\x1b[0m\r\n\
             \x1b[32m  ➜\x1b[0m  Network: use --host to expose\r\n\r\n\
             \x1b[90m14:26:09\x1b[0m  page reload  index.md\r\n\
             \x1b[90m14:26:18\x1b[0m  page reload  guide/start.md\r\n\
             \x1b[90m14:27:32\x1b[0m  hmr update   theme/style.css\r\n"
        );
        let selected = add_page(
            s,
            "local",
            "Retty",
            "~/dev/retty",
            &[
                ("editor", ""),
                ("workspace", &shell),
                ("docs", &docs),
                ("git log", ""),
                ("bench", ""),
            ],
            1,
        );
        let page = s.pages.get_mut(&selected).unwrap();
        page.groups.push(crate::split::Group::new(
            page.tabs[1..=2].to_vec(),
            page.tabs[1],
            Default::default(),
        ));
        let rune = add_page(
            s,
            "local",
            "Rune",
            "~/dev/rune",
            &[("examples", ""), ("build", "\x1b]7501;state=error\x07")],
            0,
        );
        let mut build = config::Machine::ssh("Build 01", "10.0.0.18");
        build.user = Some("deploy".into());
        let host = build.id.clone();
        s.probes.insert_for_test(
            Endpoint::machine(&build).unwrap(),
            Service::Ssh,
            vec![Observation {
                at: Instant::now(),
                reading: Reading::Timed(Duration::from_millis(24)),
            }],
        );
        s.config.upsert_machine(build);
        let releases = add_page(
            s,
            &host,
            if zh { "版本发布" } else { "Releases" },
            "~/release",
            &[("review", BLOCKED), ("release", "")],
            0,
        );
        let performance = add_page(
            s,
            &host,
            if zh { "性能评测" } else { "Benchmarks" },
            "/var/tmp",
            &[("metrics", "\x1b]7501;state=done\x07")],
            0,
        );
        s.config.active_page_id = selected;
        let now = Instant::now();
        for (id, page, tab, kind, age) in [
            (1, performance, 0, AlertKind::Done, 360),
            (2, rune, 1, AlertKind::Error, 115),
            (3, releases, 0, AlertKind::Blocked, 9),
        ] {
            let view = &s.pages[&page];
            let session_id = view.tabs[tab];
            let machine = &s.config.page(&page).unwrap().machine_id;
            let alert = AlertItem {
                id,
                session_id,
                page_id: page.clone(),
                machine_name: s
                    .config
                    .machine(machine)
                    .unwrap()
                    .display_name(&i18n::APP)
                    .to_owned(),
                tab_title: view.tab_meta[&session_id].title.clone().unwrap(),
                kind,
                created_at: 0.,
                expires_at: 15.,
            };
            s.notify_center.record_alerts(
                &[alert],
                now.checked_sub(Duration::from_secs(age)).unwrap_or(now),
            );
        }
        s.notify_center.mark_read(1);
    }

    pub(super) fn files(s: &mut AppState) {
        let host = setup(s);
        s.open_inbox();
        s.hosts.preview_connected(&host);
        s.tools_machine = Some(host.clone());
        s.inbox.fetch_host = Some(host.clone());
        s.inbox.fetch_open = true;
        let entries = [
            ("assets", 0),
            ("docs", 0),
            ("src", 0),
            ("Cargo.toml", 3740),
            ("README.md", 6529),
            ("release.tar.gz", 8140512),
        ]
        .into_iter()
        .map(|(name, bytes)| retty_daemon::DirEntryInfo {
            name: name.into(),
            is_dir: bytes == 0,
            bytes,
            modified: 1,
        })
        .collect();
        s.inbox.browser = Some(crate::inbox::RemoteBrowser {
            host,
            path: "/home/alice/project".into(),
            parent: Some("/home/alice".into()),
            entries,
            selected: Default::default(),
            filter: Default::default(),
            loading: false,
            error: None,
            request_id: 1,
        });
    }
}
