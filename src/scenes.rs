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
        let id = machine.id.clone();
        state.config.upsert_machine(machine);
        state.inspect_machine_in_overview(&id);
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
    ("board-zh", workspace::board),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("board-en", |s| {
        workspace::board(s);
        s.config.appearance.language = i18n::Language::English;
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("task-zh", |s| {
        workspace::board(s);
        s.board_ui.section = crate::board::BoardSection::Task;
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("assign-zh", |s| {
        workspace::board(s);
        s.board_edit_task();
        s.board_choose_assignee("review01");
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("setup-zh", |s| {
        workspace::board(s);
        s.board_ui.section = crate::board::BoardSection::Setup;
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("members-zh", |s| {
        workspace::board(s);
        s.board_ui.section = crate::board::BoardSection::Members;
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("reply-zh", |s| {
        workspace::board(s);
        s.board_set_message_expanded(6, true);
        s.board_reply_to(6, "review01");
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("desktop-zh", |s| {
        workspace::desktop(s, i18n::Language::Chinese)
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("vertical-zh", |s| {
        workspace::desktop(s, i18n::Language::Chinese);
        s.config.tab_bar_layout = config::TabBarLayout::Vertical;
        let page = s.pages.get_mut(&s.config.active_page_id).unwrap();
        page.groups.clear();
        for (&id, (handle, agent_active)) in page.tabs.iter().zip([
            ("claudecode01", true),
            ("antigravity01", true),
            ("codex01", true),
            ("term01", false),
            ("term02", false),
            ("term03", false),
        ]) {
            page.tab_meta.entry(id).or_default().handle = Some(handle.into());
            if let Some(session) = s.sessions.iter_mut().find(|sess| sess.id == id) {
                session.seed_daemon_identity(Some(handle.into()), false, agent_active);
            }
        }
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("history-zh", |s| {
        workspace::desktop(s, i18n::Language::Chinese);
        s.open_inbox();
    }),
    #[cfg(all(unix, any(test, feature = "tooling")))]
    ("notice-zh", |s| {
        workspace::desktop(s, i18n::Language::Chinese);
        let id = s
            .config
            .machines
            .iter()
            .find(|m| m.name == "Build 01")
            .expect("preview build machine")
            .id
            .clone();
        s.warn_for(
            Some(&id),
            "share",
            "代理连接超时，请检查本机代理是否正在运行。",
        );
        for _ in 0..3 {
            s.warn_for(
                Some(&id),
                "forward",
                "本地端口 8080 已被占用。请关闭占用该端口的进程，或选择其他端口。",
            );
        }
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
    ("help-zh", |s| {
        chinese(s);
        s.open_help_settings();
    }),
    ("help-en", |s| {
        s.config.appearance.language = i18n::Language::English;
        #[cfg(not(test))]
        s.config.appearance.language.apply();
        s.open_help_settings();
    }),
    ("connect-zh", |s| {
        directory(s, 4);
        s.open_switcher();
        s.open_connection_picker();
    }),
    ("servers", |state| directory(state, 2)),
    ("servers-100", |state| directory(state, 100)),
    ("servers-500", |state| directory(state, 500)),
    ("import-ssh", import_ssh),
    ("appearance-zh", |s| {
        chinese(s);
        s.open_settings();
    }),
    #[cfg(any(target_os = "macos", test))]
    ("permissions-zh", |s| {
        chinese(s);
        preview_macos_permissions(s);
    }),
    #[cfg(any(target_os = "macos", test))]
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
        state.ensure_control_surface();
        let mut form = import::ImportForm {
            input: rune::TextEdit::new(
                "dev@build.local:2222
ssh gpu-01
ops@staging",
            ),
            ..Default::default()
        };
        form.parse(&state.config);
        state.control_modal = Some(app::ControlModal::Import(Box::new(form)));
    }),
];

fn chinese(state: &mut AppState) {
    state.config.appearance.language = i18n::Language::Chinese;
    #[cfg(not(test))]
    state.config.appearance.language.apply();
}

#[cfg(any(target_os = "macos", test))]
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
    state.control_modal = Some(app::ControlModal::Import(Box::new(form)));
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

    // Feed the same VT parser as real sessions, so screenshots and interactive previews exercise
    // font shaping, split sizing, activity signals, port-forward errors, and Chrome-style transfers.
    pub(super) fn desktop(s: &mut AppState, language: i18n::Language) {
        use crate::core::notify::{AlertItem, AlertKind};
        use crate::inbox::{Delivery, Dispatch, Entry, Phase as FilePhase, Record};
        use retty_daemon::{Transfer, TransferId};
        use retty_net::forward::Mapping;

        s.config.appearance.language = language;
        #[cfg(not(test))]
        language.apply();
        let zh = language == i18n::Language::Chinese;
        let now = Instant::now();
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1_760_000_000, |d| d.as_secs());

        let prompt = "\x1b[38;2;111;217;190m~/dev/retty \x1b[38;2;172;159;255m main  \x1b[38;2;149;186;248m❯ \x1b[0m";
        let editor_out = format!(
            "{prompt}git diff --stat\r\n\
             \x20src/ui/tools.rs    | 142 ++++++++++++++++++++++-------\r\n\
             \x20src/ui/inbox.rs    | 168 ++++++++++++++++++++++-------------\r\n\
             \x20src/ui/tabs.rs     | 214 +++++++++++++++++++++++++++++++++++++++\r\n\
             \x20src/ui/switcher.rs |  56 ++++++++++--\r\n\
             \x204 files changed, 488 insertions(+), 92 deletions(-)\r\n\r\n{prompt}"
        );
        let shell = format!(
            "{prompt}cargo check --workspace\r\n\
             \x1b[32m    Checking\x1b[0m retty-core v2.5.0\r\n\
             \x1b[32m    Checking\x1b[0m retty-vt v2.5.0\r\n\
             \x1b[32m    Checking\x1b[0m retty-net v2.5.0\r\n\
             \x1b[32m    Checking\x1b[0m retty-daemon v2.5.0\r\n\
             \x1b[32m    Checking\x1b[0m retty v2.5.0\r\n\
             \x1b[32m    Finished\x1b[0m `dev` profile in 2.41s\r\n\r\n\
             {prompt}git status --short\r\n\
             \x20\x1b[33mM\x1b[0m src/ui/tools.rs\r\n\
             \x20\x1b[33mM\x1b[0m src/ui/tabs.rs\r\n\
             \x20\x1b[33mM\x1b[0m src/ui/inbox.rs\r\n\r\n{prompt}"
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
        let git_log = format!(
            "{prompt}git log --oneline -n 6\r\n\
             \x1b[33m9f2a4c1\x1b[0m feat(ui): split composer & tab drag-to-split\r\n\
             \x1b[33m6c1e8b0\x1b[0m feat(files): chrome-style download progress cards\r\n\
             \x1b[33m4b7d2e9\x1b[0m fix(overview): inspector resize limiter with red stop feedback\r\n\
             \x1b[33m2a5f0c3\x1b[0m refactor(ui): redesign port forward cards and inline error strip\r\n\
             \x1b[33m1e9b4a7\x1b[0m chore: remove scratchpad canvas & markdown deps\r\n\r\n{prompt}"
        );
        let build_err = format!(
            "\x1b]7501;state=error\x07{prompt}cargo test --test integration\r\n\
             \x1b[31merror[E0499]\x1b[0m: cannot borrow `*conn` as mutable more than once at a time\r\n\
             \x1b[36m  --> \x1b[0msrc/relay.rs:184:18\r\n\
             \x1b[36m   |\x1b[0m\r\n\
             \x1b[36m182|\x1b[0m     let reader = conn.reader_mut();\r\n\
             \x1b[36m   |\x1b[0m                  ---- first mutable borrow occurs here\r\n\
             \x1b[36m184|\x1b[0m     conn.flush_frame()?;\r\n\
             \x1b[36m   |\x1b[0m     ^^^^ second mutable borrow occurs here\r\n\r\n\
             \x1b[31merror\x1b[0m: test failed, exited with code 101\r\n{prompt}"
        );
        let deploy_blocked = format!(
            "{BLOCKED}{prompt}./scripts/release.sh v2.5.0\r\n\
             \x1b[33m⚠\x1b[0m  {}\r\n\
             {} [y/N]: ",
            if zh {
                "即将推送构建产物至生产环境节点 Build 01 (10.0.0.18)"
            } else {
                "Ready to push release artifacts to Build 01 (10.0.0.18)"
            },
            if zh {
                "确认继续发布吗？"
            } else {
                "Proceed with production deploy?"
            }
        );

        let selected = add_page(
            s,
            "local",
            "Retty",
            "~/dev/retty",
            &[
                ("editor", &editor_out),
                ("workspace", &shell),
                ("docs", &docs),
                ("git log", &git_log),
                ("build", &build_err),
                ("deploy", &deploy_blocked),
            ],
            1,
        );
        let page = s.pages.get_mut(&selected).unwrap();
        // Multi-page split showcase inside ONE Workspace (`Retty` has 6 named terminals):
        // - Standalone tab: `editor` (ready to drag onto any pane edge or outer perimeter)
        // - Split Page 1 (2 panes, side-by-side): `workspace | docs`
        // - Split Page 2 (3 panes, LeftMain 左大右二): `build | (git log / deploy)`
        page.groups.push(crate::split::Group::from_preset(
            page.tabs[1..=2].to_vec(),
            page.tabs[1],
            crate::split::SplitPreset::Columns,
        ));
        page.groups.push(crate::split::Group::from_preset(
            vec![page.tabs[4], page.tabs[3], page.tabs[5]],
            page.tabs[4],
            crate::split::SplitPreset::LeftMain,
        ));
        let rune = add_page(
            s,
            "local",
            "Rune",
            "~/dev/rune",
            &[
                ("examples", ""),
                (
                    "build",
                    "\x1b]7501;state=error\x07\x1b[31merror\x1b[0m: metal pipeline validation failed (shader bind group mismatch)\r\n",
                ),
            ],
            0,
        );

        // Local machine port forwards (healthy pinned + errored local forward).
        s.forwards.insert_preview_mapping(Mapping {
            id: 0,
            machine_id: "local".into(),
            remote_host: "127.0.0.1".into(),
            remote_port: 8080,
            local_port: 3000,
            active_connections: 0,
            total_connections: 4,
            failed_connections: 0,
            tx_bytes: 0,
            rx_bytes: 0,
            last_used: now.checked_sub(Duration::from_secs(45)).unwrap_or(now),
            pinned: true,
            last_error: None,
        });
        s.forwards.insert_preview_mapping(Mapping {
            id: 0,
            machine_id: "local".into(),
            remote_host: "127.0.0.1".into(),
            remote_port: 15432,
            local_port: 5432,
            active_connections: 0,
            total_connections: 3,
            failed_connections: 3,
            tx_bytes: 0,
            rx_bytes: 0,
            last_used: now.checked_sub(Duration::from_secs(12)).unwrap_or(now),
            pinned: false,
            last_error: Some(if zh {
                "本地转发目标 127.0.0.1:15432 拒绝连接（Connection refused），请确认对应服务正在监听。".into()
            } else {
                "Local forward target 127.0.0.1:15432 refused connection (Connection refused). Verify the service is listening.".into()
            }),
        });

        // Remote 1: Build 01 — connected, multi-route (LAN + WAN), healthy latency, shared network, 3 port forwards, acts as Jump host.
        let mut build = config::Machine::ssh("Build 01", "10.0.0.18");
        build.user = Some("deploy".into());
        build.share_network = true;
        build.remote_daemon = true;
        build.routes.push(config::Route {
            id: "wan".into(),
            label: "WAN".into(),
            host: "build.example.net".into(),
            user: Some("deploy".into()),
            port: Some(2222),
            identity_file: None,
            proxy_jump: None,
            relay: None,
        });
        let host = build.id.clone();
        let build_rtts = [
            26, 24, 29, 25, 22, 23, 27, 31, 25, 24, 23, 26, 28, 24, 22, 25, 27, 24, 23, 25, 29, 24,
            23, 24,
        ];
        s.probes.insert_for_test(
            Endpoint::machine(&build).unwrap(),
            Service::Ssh,
            build_rtts
                .iter()
                .enumerate()
                .map(|(i, ms)| Observation {
                    at: now
                        .checked_sub(Duration::from_secs(((build_rtts.len() - 1 - i) * 2) as u64))
                        .unwrap_or(now),
                    reading: Reading::Timed(Duration::from_millis(*ms)),
                })
                .collect(),
        );
        s.config.upsert_machine(build);
        s.hosts.preview_connected(&host);
        s.preview_traffic(
            &host,
            retty_net::TrafficSnapshot {
                source: retty_net::TrafficSource::ReverseShare,
                active_conns: 4,
                total_conns: 186,
                failed_conns: 1,
                tx_bytes: 1_420_000,
                rx_bytes: 28_640_000,
                idle_for: None,
                last_error: retty_net::TrafficErrorKind::None,
            },
            retty_net::TrafficRates {
                tx_bytes_per_sec: 48_000,
                rx_bytes_per_sec: 612_000,
            },
        );
        // Build 01 forwards: 1) Active + pinned, 2) Quiet idle, 3) Errored forward!
        s.forwards.insert_preview_mapping(Mapping {
            id: 0,
            machine_id: host.clone(),
            remote_host: "127.0.0.1".into(),
            remote_port: 5173,
            local_port: 5173,
            active_connections: 3,
            total_connections: 18,
            failed_connections: 0,
            tx_bytes: 2_840_000,
            rx_bytes: 19_400_000,
            last_used: now,
            pinned: true,
            last_error: None,
        });
        s.forwards.insert_preview_mapping(Mapping {
            id: 0,
            machine_id: host.clone(),
            remote_host: "127.0.0.1".into(),
            remote_port: 5432,
            local_port: 5432,
            active_connections: 0,
            total_connections: 0,
            failed_connections: 0,
            tx_bytes: 0,
            rx_bytes: 0,
            last_used: now.checked_sub(Duration::from_secs(180)).unwrap_or(now),
            pinned: false,
            last_error: None,
        });
        s.forwards.insert_preview_mapping(Mapping {
            id: 0,
            machine_id: host.clone(),
            remote_host: "127.0.0.1".into(),
            remote_port: 8080,
            local_port: 8080,
            active_connections: 0,
            total_connections: 5,
            failed_connections: 4,
            tx_bytes: 12_400,
            rx_bytes: 0,
            last_used: now.checked_sub(Duration::from_secs(8)).unwrap_or(now),
            pinned: true,
            last_error: Some(if zh {
                "远端 127.0.0.1:8080 拒绝连接（channel 3: open failed: connect failed: Connection refused）".into()
            } else {
                "Remote 127.0.0.1:8080 refused connection (channel 3: open failed: connect failed: Connection refused)".into()
            }),
        });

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

        // Remote 2: GPU Lab — higher latency warning, active training + CUDA OOM error terminal + timed-out forward.
        let mut gpu = config::Machine::ssh("GPU Lab", "gpu-lab.internal");
        gpu.user = Some("ml".into());
        gpu.share_network = true;
        gpu.remote_daemon = true;
        let gpu_host = gpu.id.clone();
        let gpu_rtts = [
            148, 162, 155, 174, 189, 166, 158, 192, 178, 164, 181, 170, 159, 184, 196, 172, 165,
            179, 188, 176, 168, 182, 190, 186,
        ];
        s.probes.insert_for_test(
            Endpoint::machine(&gpu).unwrap(),
            Service::Ssh,
            gpu_rtts
                .iter()
                .enumerate()
                .map(|(i, ms)| Observation {
                    at: now
                        .checked_sub(Duration::from_secs(((gpu_rtts.len() - 1 - i) * 2) as u64))
                        .unwrap_or(now),
                    reading: Reading::Timed(Duration::from_millis(*ms)),
                })
                .collect(),
        );
        s.config.upsert_machine(gpu);
        s.hosts.preview_connected(&gpu_host);
        s.forwards.insert_preview_mapping(Mapping {
            id: 0,
            machine_id: gpu_host.clone(),
            remote_host: "127.0.0.1".into(),
            remote_port: 6006,
            local_port: 6006,
            active_connections: 0,
            total_connections: 2,
            failed_connections: 2,
            tx_bytes: 0,
            rx_bytes: 0,
            last_used: now.checked_sub(Duration::from_secs(24)).unwrap_or(now),
            pinned: false,
            last_error: Some(if zh {
                "连接远端 TensorBoard (127.0.0.1:6006) 超时（Timed out after 10s）".into()
            } else {
                "Timed out connecting to remote TensorBoard 127.0.0.1:6006 after 10s".into()
            }),
        });
        let gpu_train = add_page(
            s,
            &gpu_host,
            if zh { "模型训练" } else { "Training" },
            "~/experiments/v2",
            &[
                (
                    "train-v2",
                    "\x1b]7501;state=working\x07\x1b[32mepoch 14/40\x1b[0m  loss=0.1842  lr=2.4e-4  step 1820/2500  \x1b[36m48.2 tok/s\x1b[0m\r\n",
                ),
                (
                    "eval-oom",
                    "\x1b]7501;state=error\x07\x1b[31mRuntimeError\x1b[0m: CUDA out of memory. Tried to allocate 2.40 GiB (GPU 0; 23.69 GiB total capacity)\r\n",
                ),
                (
                    "proxy-lost",
                    if zh {
                        "\x1b[33m[retty]\x1b[0m 共享网络反向通道已关闭，当前终端的环境变量代理已失效。\r\n\x1b[90m$ curl -I https://huggingface.co\r\ncurl: (7) Failed to connect to 127.0.0.1 port 21000\x1b[0m\r\n"
                    } else {
                        "\x1b[33m[retty]\x1b[0m Shared network reverse tunnel closed; this terminal's proxy binding is stale.\r\n\x1b[90m$ curl -I https://huggingface.co\r\ncurl: (7) Failed to connect to 127.0.0.1 port 21000\x1b[0m\r\n"
                    },
                ),
            ],
            0,
        );
        // Simulate a stale proxy session on GPU Lab so its tab displays the explicit
        // proxy-lost badge (`tab-stale-proxy-{id}`) and stale banner when switched to.
        if let Some(&stale_tid) = s.pages[&gpu_train].tabs.get(2) {
            s.net_ui.session_meta.insert(
                stale_tid,
                crate::network_state::CachedTerminalNet {
                    info: crate::network_state::TerminalNetworkInfo {
                        requested: crate::network_state::TerminalNetRequested::EnvOnly,
                        actual_driver: crate::network_state::TerminalNetDriver::Env,
                        health: crate::network_state::TerminalNetHealth::StaleUpstream,
                        capability: crate::network_state::TerminalNetCapability::DualStack,
                        reason: Some(if zh {
                            "共享网络反向通道已关闭，当前终端代理已失效".into()
                        } else {
                            "Shared network reverse tunnel closed; proxy binding is stale".into()
                        }),
                        upstream_port: Some(21000),
                        upstream_generation: 1,
                    },
                },
            );
        }

        // Offline saved machines: Staging 02 via Jump Host (Build 01) + DB Replica via Blind Relay.
        let mut staging = config::Machine::ssh("Staging 02", "staging-02.internal");
        staging.user = Some("ops".into());
        staging.proxy_jump = Some("deploy@10.0.0.18".into());
        s.config.upsert_machine(staging);
        let mut replica = config::Machine::ssh("DB Replica", "10.0.1.42");
        replica.user = Some("dba".into());
        replica.unified_routes = true;
        replica.routes = vec![config::Route {
            id: "relay".into(),
            label: "Relay".into(),
            host: "10.0.1.42".into(),
            user: Some("dba".into()),
            port: Some(22),
            identity_file: None,
            proxy_jump: None,
            relay: Some(config::RelayRoute {
                jump_machine_id: None,
                server: "relay.example.net:7443".into(),
                node: "db-replica-01".into(),
                token: "preview-token".into(),
            }),
        }];
        s.config.upsert_machine(replica);

        // Rich Chrome Downloads-style file transfer entries (Receive History + Send History).
        let mk_id = |n: u128| TransferId::from_u128(0x0195_0000_0000_7000_8000_0000_0000_0000 + n);
        let dl_active_id = mk_id(1);
        let dl_paused_id = mk_id(2);
        let dl_failed_id = mk_id(3);
        let dl_waiting_id = mk_id(4);
        let dl_done1_id = mk_id(5);
        let dl_done2_id = mk_id(6);

        s.inbox.entries = vec![
            Entry {
                record: Record {
                    file: Transfer {
                        id: dl_active_id,
                        name: "training-weights-fp16.safetensors".into(),
                        bytes: 640 * 1024 * 1024,
                        sha256: "11".repeat(32),
                        created_at: now_unix.saturating_sub(42),
                    },
                    host: gpu_host.clone(),
                    machine: "GPU Lab".into(),
                    received_at: None,
                },
                phase: FilePhase::Receiving(294_400_000),
                unread: false,
            },
            Entry {
                record: Record {
                    file: Transfer {
                        id: dl_paused_id,
                        name: "dataset-shard-02.tar.zst".into(),
                        bytes: 1_200 * 1024 * 1024,
                        sha256: "22".repeat(32),
                        created_at: now_unix.saturating_sub(180),
                    },
                    host: host.clone(),
                    machine: "Build 01".into(),
                    received_at: None,
                },
                phase: FilePhase::Paused(855_638_016),
                unread: false,
            },
            Entry {
                record: Record {
                    file: Transfer {
                        id: dl_failed_id,
                        name: "prod-snapshot-2026.sql.gz".into(),
                        bytes: 412 * 1024 * 1024,
                        sha256: "33".repeat(32),
                        created_at: now_unix.saturating_sub(320),
                    },
                    host: host.clone(),
                    machine: "Build 01".into(),
                    received_at: None,
                },
                phase: FilePhase::Failed(if zh {
                    "校验失败：远端文件在传输期间发生变化（SHA-256 摘要不匹配），请点击重试重新拉取。".into()
                } else {
                    "Verification failed: remote file changed during transfer (SHA-256 digest mismatch). Retry to re-fetch.".into()
                }),
                unread: false,
            },
            Entry {
                record: Record {
                    file: Transfer {
                        id: dl_waiting_id,
                        name: "eval-report-v2.5.pdf".into(),
                        bytes: 18_600_000,
                        sha256: "44".repeat(32),
                        created_at: now_unix.saturating_sub(420),
                    },
                    host: gpu_host.clone(),
                    machine: "GPU Lab".into(),
                    received_at: None,
                },
                phase: FilePhase::Waiting,
                unread: false,
            },
            Entry {
                record: Record {
                    file: Transfer {
                        id: dl_done1_id,
                        name: "benchmark-summary.csv".into(),
                        bytes: 438_272,
                        sha256: "55".repeat(32),
                        created_at: now_unix.saturating_sub(900),
                    },
                    host: host.clone(),
                    machine: "Build 01".into(),
                    received_at: Some(now_unix.saturating_sub(840)),
                },
                phase: FilePhase::Received,
                unread: true,
            },
            Entry {
                record: Record {
                    file: Transfer {
                        id: dl_done2_id,
                        name: "architecture-diagram.png".into(),
                        bytes: 2_214_592,
                        sha256: "66".repeat(32),
                        created_at: now_unix.saturating_sub(3600),
                    },
                    host: host.clone(),
                    machine: "Build 01".into(),
                    received_at: Some(now_unix.saturating_sub(3550)),
                },
                phase: FilePhase::Received,
                unread: false,
            },
        ];
        s.inbox
            .preview_set_download_speed(&gpu_host, "GPU Lab", dl_active_id, 18_400_000);

        s.inbox.sent = vec![
            Dispatch {
                id: mk_id(101),
                name: "model-config-bundle.tar.gz".into(),
                machine: "GPU Lab".into(),
                status: Delivery::Sending {
                    sent: 198_400_000,
                    total: 320_000_000,
                },
                time: now_unix.saturating_sub(18),
                host: gpu_host.clone(),
                bytes: 320_000_000,
                source: None,
                cancel: None,
                speed: Some(12_600_000),
            },
            Dispatch {
                id: mk_id(102),
                name: "large-training-cache.parquet".into(),
                machine: "Build 01".into(),
                status: Delivery::Failed(if zh {
                    "远端写入失败：磁盘空间不足（No space left on device: /var/tmp/retty-inbox）"
                        .into()
                } else {
                    "Remote write failed: No space left on device (/var/tmp/retty-inbox)".into()
                }),
                time: now_unix.saturating_sub(240),
                host: host.clone(),
                bytes: 2_576_980_378,
                source: None,
                cancel: None,
                speed: None,
            },
            Dispatch {
                id: mk_id(103),
                name: "deploy-release.sh".into(),
                machine: "Build 01".into(),
                status: Delivery::Sent("/home/deploy/.retty/inbox/deploy-release.sh".into()),
                time: now_unix.saturating_sub(1400),
                host: host.clone(),
                bytes: 8_602,
                source: None,
                cancel: None,
                speed: None,
            },
        ];

        s.config.active_page_id = selected;
        for (id, page, tab, kind, age) in [
            (1, performance, 0, AlertKind::Done, 360),
            (2, rune, 1, AlertKind::Error, 115),
            (3, gpu_train, 1, AlertKind::Error, 42),
            (4, releases, 0, AlertKind::Blocked, 9),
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

    pub(super) fn board(s: &mut AppState) {
        use serde_json::json;
        desktop(s, i18n::Language::Chinese);
        let id = s.active_page_id();
        if let Some(page) = s.config.page_mut(&id) {
            page.blackboard_enabled = true;
        }
        s.inspect_page_in_overview(&id);
        s.board_ui.tab = crate::board::WorkspaceInspectorTab::Blackboard;
        s.board_ui.expanded_panel = true;
        // A sample has no attached daemon. Do not start a live subscription.
        s.board_ui.page_id.clear();
        let messages: Vec<_> = [
            ("human", "all", "请分工检查本次发布的文件传输体验。", None),
            (
                "build01",
                "review01",
                "已修复切页时未读提示丢失的问题，请复核。",
                None,
            ),
            (
                "review01",
                "build01",
                "还需要覆盖搜索、离线和重试三条路径。",
                None,
            ),
            (
                "build01",
                "all",
                "已补齐三个场景，工作区回归测试通过。",
                Some("## 回归详情\n- 搜索过滤与跨页跳转已补齐边界测试\n- 离线队列重连后自动恢复，未重复投递\n- 失败项保留重试入口且不误清未读计数\n- 已运行 `./scripts/check.sh` 全部 194 项用例通过，无 clippy 警告，Linux musl 守护进程编译通过。\n- 接下来交由 @review01 复核窄窗口和键盘焦点行为。"),
            ),
            ("qa01", "review01", "窄窗口中的收件人列表需要折叠吗？", None),
            (
                "review01",
                "human",
                "已完成窄窗布局核查，请确认是否按当前方案发布。",
                Some("## 核查结论\n- [x] 1280×800 及以上使用双栏黑板工作台\n- [x] 底部输入框支持拖拽调高与 ⌘↵ 发送\n- [ ] 待你确认后即可合并发布"),
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (from, to, summary, custom_body))| {
            let body = custom_body
                .map(str::to_owned)
                .unwrap_or_else(|| summary.to_owned());
            json!({"seq":i+1,"ts":1798773000000u64+i as u64*75000,"from":from,"session_id":from,
                "to":[to],"summary":summary,"body":body,"body_bytes":body.len(),
                "refs":if i>2 {vec!["#3","src/ui/board.rs:120"]} else {vec![]},
                "read_by":if i==0 {vec!["build01","review01"]} else {vec![]}})
        })
        .collect();
        s.board_ui.snapshot = Some(serde_json::from_value(json!({
            "board_id":id,"epoch":0,"live_revision":1,"lifecycle":"active","latest_seq":messages.len(),"total_messages":messages.len(),
            "agent_rounds":5,"max_rounds":10,"human_unread":1,
            "task":{"body":"# 发布前体验验收\n\n- [x] @build01 文件收发与重试\n- [ ] @review01 窄窗布局与键盘焦点\n- [ ] @qa01 汇总验证结果并回复\n\n**验收要求**\n\n注明验证范围并保留失败重试。","rev":2,"updated_at":1,"updated_by":"human","locked":false},
            "members":[
                {"handle":"build01","session_id":"build01","online":true,"waiting":true,
                "status":{"agent":"Build Agent","task":"复核文件收发、断线重试及托盘跳转。","state":"working"}},
                {"handle":"review01","session_id":"review01","online":true,
                "status":{"agent":"Review Agent","task":"检查窄窗布局和键盘焦点顺序。","state":"review"}},
                {"handle":"qa01","session_id":"qa01","online":true,"waiting":true}
            ],
            "messages":messages
        })).expect("valid workspace board preview"));
    }

    pub(super) fn files(s: &mut AppState) {
        let host = setup(s);
        s.open_inbox();
        s.hosts.preview_connected(&host);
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
