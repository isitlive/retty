//! Save page layouts and reconnect to the daemon sessions they refer to.
use super::*;

impl AppState {
    /// Saves page definitions and, with the daemon, which sessions belong to which page.
    pub fn save(&self) {
        let Some(persistence) = &self.persistence else {
            return;
        };
        let mut state = if self.uses_daemon() {
            RuntimeState::default()
        } else {
            persistence.initial.clone()
        };
        state.collapsed = self
            .collapsed
            .iter()
            .filter(|id| self.config.machine(id).is_some())
            .cloned()
            .collect();
        state.collapsed.sort();
        // Keep legacy fields inert for backward-compatible state.json migration.
        state.sidebar_open = None;
        state.tools_open = false;
        state.pages.retain(|id, _| self.config.page(id).is_some());
        let daemon_id = |id: Option<usize>| {
            id.and_then(|id| self.session(id)).and_then(|s| {
                s.daemon_id().map(|id| {
                    if s.hosted_remote {
                        format!("remote:{id}")
                    } else {
                        id.to_string()
                    }
                })
            })
        };
        for (page_id, view) in &self.pages {
            if !self.uses_daemon()
                && !self
                    .config
                    .page(page_id)
                    .and_then(|p| self.config.machine(&p.machine_id))
                    .is_some_and(|m| m.remote_daemon)
            {
                continue;
            }
            let mut session_cwds = std::collections::BTreeMap::new();
            let mut session_resumes = std::collections::BTreeMap::new();
            let page_ids_iter = view.tabs.iter();
            for &id in page_ids_iter {
                let Some(key) = daemon_id(Some(id)) else {
                    continue;
                };
                if let Some(session) = self.session(id) {
                    let cwd = session.cached_cwd();
                    if !cwd.as_os_str().is_empty() {
                        session_cwds.insert(key.clone(), cwd);
                    }
                }
                let resume = view
                    .tab_meta
                    .get(&id)
                    .and_then(|meta| meta.restart_cmd.as_deref())
                    .and_then(|cmd| crate::config::sanitize_resume_cmd(cmd).ok().flatten())
                    .map(|command| crate::config::SessionResume {
                        command,
                        label: None,
                    })
                    .or_else(|| self.pending_resumes.get(&id).cloned());
                if let Some(resume) = resume {
                    session_resumes.insert(key, resume);
                }
            }
            state.pages.insert(
                page_id.clone(),
                PageRuntime {
                    sessions: view
                        .tabs
                        .iter()
                        .filter_map(|id| daemon_id(Some(*id)))
                        .collect(),
                    parked: Vec::new(),
                    active: daemon_id(view.active),
                    groups: view
                        .groups
                        .iter()
                        .filter_map(|g| g.translate(|id| daemon_id(Some(*id))))
                        .collect(),
                    tab_meta: view
                        .tab_meta
                        .iter()
                        .filter(|(_, meta)| !meta.is_default())
                        .filter_map(|(&id, meta)| Some((daemon_id(Some(id))?, meta.clone())))
                        .collect(),
                    session_cwds,
                    session_resumes,
                    ..Default::default()
                },
            );
        }
        // A deliberately empty workspace is distinct from a first launch.
        // A newly created page may not have a PageView yet. Preserve any layout
        // from a daemon we could not reach in this window.
        let active = &self.config.active_page_id;
        if self
            .pages
            .get(active)
            .is_none_or(|view| view.tabs.is_empty())
        {
            state.pages.entry(active.clone()).or_default();
        } else if !self.uses_daemon()
            && state
                .pages
                .get(active)
                .is_some_and(|page| page == &PageRuntime::default())
        {
            state.pages.remove(active);
        }
        persistence.save(&self.config, state);
    }

    /// Re-attaches the daemon's sessions to the pages they belonged to.
    #[cfg(unix)]
    pub(super) fn restore(&mut self) {
        let link = self.daemon.clone();
        let Some(persistence) = &self.persistence else {
            return;
        };
        let saved = persistence.initial.clone();
        self.collapsed.extend(saved.collapsed);
        let infos = match link.as_ref().map(DaemonLink::sessions) {
            Some(Ok(infos)) => infos,
            Some(Err(error)) => {
                self.warn(error);
                self.daemon = None;
                Vec::new()
            }
            None => Vec::new(),
        };
        let mut by_daemon_id: HashMap<String, usize> = HashMap::new();
        let mut claimed: HashSet<String> = HashSet::new();
        let page_ids: Vec<String> = self
            .config
            .pages
            .iter()
            .map(|page| page.id.clone())
            .collect();

        let attach =
            |state: &mut Self, page_id: &str, info: &retty_daemon::SessionInfo| -> Option<usize> {
                let link = link.as_ref()?;
                let page = state.config.page(page_id)?.clone();
                let id = state.next_id;
                state.next_id += 1;
                let program = info
                    .shell
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("shell")
                    .to_owned();
                let remote = program == "ssh";
                let shell_name = match (
                    remote,
                    info.args.iter().rev().find(|arg| !arg.contains(' ')),
                ) {
                    (true, Some(destination)) => format!("ssh {destination}"),
                    _ => program,
                };
                match TerminalSession::from_daemon(
                    id,
                    page.id.clone(),
                    info.initial_cwd.clone(),
                    shell_name,
                    (info.size.rows, info.size.cols),
                    info.pid,
                    remote,
                    |waker| link.open(info, waker),
                    Arc::clone(&state.wake),
                ) {
                    Ok(mut session) => {
                        session.seed_daemon_identity(
                            info.handle.clone(),
                            info.handle_manual,
                            info.agent_active,
                        );
                        state.sessions.push(session);
                        state.pages.entry(page.id).or_default().tabs.push(id);
                        Some(id)
                    }
                    Err(error) => {
                        state.warn(error);
                        None
                    }
                }
            };

        let mut lost = 0;
        for page_id in &page_ids {
            let Some(runtime) = saved.pages.get(page_id) else {
                continue;
            };
            by_daemon_id.clear();
            for daemon_id in &runtime.sessions {
                if let Some(remote) = daemon_id.strip_prefix("remote:") {
                    let Some(page) = self.config.page(page_id) else {
                        continue;
                    };
                    let Some(machine) = self.config.machine(&page.machine_id) else {
                        continue;
                    };
                    if machine.remote_daemon
                        && !machine.is_local()
                        && let Ok(previous) = remote.parse()
                        && claimed.insert(daemon_id.clone())
                    {
                        let id = self.next_id;
                        self.next_id += 1;
                        let start_cwd = runtime
                            .session_cwds
                            .get(daemon_id)
                            .filter(|p| !p.as_os_str().is_empty())
                            .cloned()
                            .unwrap_or_else(|| page.cwd.clone());
                        self.sessions.push(TerminalSession::pending(
                            id,
                            page_id.clone(),
                            start_cwd,
                            machine.target().display_name(),
                            Some(previous),
                        ));
                        self.pages.entry(page_id.clone()).or_default().tabs.push(id);
                        by_daemon_id.insert(daemon_id.clone(), id);
                        if let Some(resume) = runtime.session_resumes.get(daemon_id)
                            && let Ok(Some(command)) =
                                crate::config::sanitize_resume_cmd(&resume.command)
                        {
                            self.pending_resumes.insert(
                                id,
                                crate::config::SessionResume {
                                    command,
                                    label: resume.label.clone(),
                                },
                            );
                        }
                    }
                    continue;
                }
                if self.daemon.is_none() {
                    continue;
                }
                match infos.iter().find(|info| info.id.to_string() == *daemon_id) {
                    Some(info) => {
                        if claimed.insert(daemon_id.clone())
                            && let Some(id) = attach(self, page_id, info)
                        {
                            by_daemon_id.insert(daemon_id.clone(), id);
                        }
                    }
                    None => {
                        if !claimed.insert(daemon_id.clone()) {
                            continue;
                        }
                        // The daemon restarted (or the machine rebooted): rebuild the terminal
                        // from its last known directory (falling back to the page root) in the same place.
                        lost += 1;
                        let start_dir = runtime
                            .session_cwds
                            .get(daemon_id)
                            .filter(|path| path.is_dir())
                            .cloned()
                            .map_or(StartDirectory::Page, StartDirectory::Path);
                        let preserved = runtime.tab_meta.get(daemon_id).and_then(|meta| {
                            meta.handle_manual
                                .then(|| meta.handle.clone().map(|h| (h, true)))
                                .flatten()
                        });
                        if let Ok(id) = self.spawn_terminal_with_options(
                            page_id,
                            self.grid[0],
                            start_dir,
                            true,
                            preserved,
                        ) {
                            self.pages.entry(page_id.clone()).or_default().tabs.push(id);
                            by_daemon_id.insert(daemon_id.clone(), id);
                            if let Some(resume) = runtime.session_resumes.get(daemon_id)
                                && let Ok(Some(command)) =
                                    crate::config::sanitize_resume_cmd(&resume.command)
                            {
                                self.pending_resumes.insert(
                                    id,
                                    crate::config::SessionResume {
                                        command,
                                        label: resume.label.clone(),
                                    },
                                );
                                if self.config.auto_resume_sessions {
                                    self.run_pending_resume(id);
                                }
                            }
                        }
                    }
                }
            }
            let view = self.pages.entry(page_id.clone()).or_default();
            let lookup =
                |key: &Option<String>| key.as_ref().and_then(|key| by_daemon_id.get(key)).copied();
            view.active = lookup(&runtime.active)
                .filter(|id| view.tabs.contains(id))
                .or_else(|| view.tabs.first().copied());
            for (key, meta) in &runtime.tab_meta {
                if let Some(&id) = by_daemon_id.get(key) {
                    let mut restored = meta.clone();
                    if let Some(info) = infos.iter().find(|info| info.id.to_string() == *key) {
                        if let Some(handle) = info
                            .handle
                            .as_deref()
                            .and_then(|h| crate::handles::normalize_handle(h).ok())
                            && (restored.handle.is_none() || !restored.handle_manual)
                        {
                            restored.handle = Some(handle);
                        }
                        if info.handle_manual {
                            restored.handle_manual = true;
                        }
                    }
                    view.tab_meta.insert(id, restored);
                }
            }
            // Ensure every restored tab has a unique lowercase numbered handle.
            let tab_ids: Vec<usize> = view.tabs.clone();
            for tab_id in tab_ids {
                if view
                    .tab_meta
                    .get(&tab_id)
                    .and_then(|m| m.handle.as_deref())
                    .is_none()
                {
                    let from_daemon = infos
                        .iter()
                        .find(|info| by_daemon_id.get(&info.id.to_string()) == Some(&tab_id));
                    let (handle, handle_manual) = match from_daemon.and_then(|info| {
                        info.handle
                            .as_deref()
                            .and_then(|h| crate::handles::normalize_handle(h).ok())
                            .map(|h| (h, info.handle_manual))
                    }) {
                        Some(pair) => pair,
                        None => {
                            let used: Vec<&str> = view
                                .tab_meta
                                .values()
                                .filter_map(|m| m.handle.as_deref())
                                .collect();
                            (crate::handles::allocate_handle(None, used), false)
                        }
                    };
                    let meta = view.tab_meta.entry(tab_id).or_default();
                    meta.handle = Some(handle);
                    meta.handle_manual |= handle_manual;
                }
            }
            // Old runtimes have no metadata and retain their exact tab order.
            view.tabs
                .sort_by_key(|id| !view.tab_meta.get(id).is_some_and(|meta| meta.pinned));
            for saved in &runtime.groups {
                if let Some(group) = saved.translate(|key| {
                    by_daemon_id
                        .get(key)
                        .copied()
                        .filter(|id| view.tabs.contains(id) && view.group_of(*id).is_none())
                }) {
                    view.groups.push(group);
                }
            }
            if runtime.groups.is_empty()
                && let (Some(left), Some(right)) = (view.active, lookup(&runtime.secondary))
                && left != right
            {
                let focus = if runtime.focus_secondary { right } else { left };
                let mut pair =
                    crate::split::Group::new(vec![left, right], focus, Default::default());
                pair.restore_pair(runtime.split_percent.unwrap_or(50));
                view.groups.push(pair);
                view.active = Some(focus);
            }
            if let Some(id) = view.active {
                view.focus(id);
            }
        }

        // Never present an unassigned local shell as running on the active remote host.
        let local_page = self
            .config
            .pages
            .iter()
            .find(|p| {
                self.config
                    .machine(&p.machine_id)
                    .is_some_and(|m| m.is_local())
            })
            .map(|p| p.id.clone());
        for info in &infos {
            let daemon_id = info.id.to_string();
            if claimed.contains(&daemon_id) {
                continue;
            }
            if matches!(info.status, retty_daemon::Status::Running) {
                if let Some(page) = &local_page
                    && let Some(id) = attach(self, page, info)
                {
                    let view = self.pages.entry(page.clone()).or_default();
                    view.active.get_or_insert(id);
                }
            } else if let Some(link) = &link {
                link.close(info.id);
            }
        }
        if lost > 0 {
            self.acknowledge(plural!("restore.recreated", lost));
        }
    }
}
