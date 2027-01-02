//! Terminal and page lifecycles, including split placement and focus.
use super::*;

impl AppState {
    /// Opening a split inherits the active shell directory. Normal tabs
    /// start in the configured page root and restarts retain their own path.
    pub(crate) fn spawn_terminal(
        &mut self,
        page_id: &str,
        size: (u16, u16),
        directory: StartDirectory,
    ) -> Result<usize, String> {
        self.spawn_terminal_with_options(page_id, size, directory, true, None)
    }

    /// Duplication starts only a fresh shell. Page initialization belongs to an
    /// ordinary new terminal, not to a copy of an existing interactive session.
    fn spawn_terminal_without_init(
        &mut self,
        page_id: &str,
        size: (u16, u16),
        directory: StartDirectory,
    ) -> Result<usize, String> {
        self.spawn_terminal_with_options(page_id, size, directory, false, None)
    }

    pub(super) fn spawn_terminal_with_options(
        &mut self,
        page_id: &str,
        size: (u16, u16),
        directory: StartDirectory,
        initialize: bool,
        preserved_handle: Option<(String, bool)>,
    ) -> Result<usize, String> {
        let page = self
            .config
            .page(page_id)
            .ok_or_else(|| tr!("workspace.missing").to_owned())?
            .clone();
        let machine = self
            .config
            .connection_machine(&page.machine_id)
            .ok_or_else(|| tr!("machine.missing").to_owned())?;
        let target = machine.target();
        let is_current = matches!(directory, StartDirectory::Current);
        let parent = is_current
            .then(|| self.focused_session())
            .flatten()
            .filter(|s| s.alive() && s.page_id == page_id);
        let cwd = match directory {
            StartDirectory::Path(path) => path,
            _ => parent
                .and_then(TerminalSession::current_cwd)
                .unwrap_or_else(|| page.cwd.clone()),
        };
        // A stale local OSC 7 path must not make duplication or inherited new
        // tabs fail. Use the workspace fallback, then let checked_cwd reject a
        // configuration whose fallback is unavailable too.
        let cwd = if (!initialize || is_current) && machine.is_local() && !cwd.is_dir() {
            let fallback = page.cwd.clone();
            if fallback.is_dir() {
                fallback
            } else {
                machine.default_cwd()
            }
        } else {
            cwd
        };
        let init = if initialize {
            page.init.as_slice()
        } else {
            &[]
        };
        #[cfg(unix)]
        let inherit = parent
            .filter(|s| s.hosted_remote)
            .and_then(TerminalSession::daemon_id);
        let (handle, handle_manual) = match preserved_handle.and_then(|(h, manual)| {
            crate::handles::normalize_handle(&h)
                .ok()
                .map(|n| (n, manual))
        }) {
            Some(pair) => pair,
            None => (self.allocate_page_handle(&page.id), false),
        };
        let mut env: Vec<(String, String)> = Vec::with_capacity(page.env.len() + 5);
        env.push(("RETTY_WORKSPACE_ID".into(), page.id.clone()));
        env.push(("RETTY_WORKSPACE_NAME".into(), page.name.clone()));
        env.push(("RETTY_HANDLE".into(), handle.clone()));
        env.push((
            "RETTY_HANDLE_MANUAL".into(),
            if handle_manual { "1" } else { "0" }.into(),
        ));
        if !page.env.contains_key("RETTY_AGENT_NAME") {
            env.push(("RETTY_AGENT_NAME".into(), handle.clone()));
        }
        env.extend(
            page.env
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        let id = self.next_id;
        self.next_id += 1;

        #[cfg(unix)]
        if machine.remote_daemon && !machine.is_local() {
            let mut session =
                TerminalSession::pending(id, page.id.clone(), cwd, target.display_name(), None);
            session.resize(size.0, size.1);
            let meta = self
                .pages
                .entry(page.id)
                .or_default()
                .tab_meta
                .entry(id)
                .or_default();
            meta.handle = Some(handle);
            meta.handle_manual = handle_manual;
            self.sessions.push(session);
            self.connect_remote_from(id, inherit, initialize);
            return Ok(id);
        }

        let scrollback = self.config.scrollback_lines;
        #[allow(unused_labels)]
        let mut session = 'spawned: {
            #[cfg(unix)]
            if let Some(link) = self.daemon.clone() {
                target.prepare()?;
                let launch = target.launch(&cwd, &env, init);
                let info = link.create_with_scrollback(
                    &launch,
                    size,
                    self.terminal_colors(),
                    (scrollback != crate::config::DEFAULT_SCROLLBACK_LINES).then_some(scrollback),
                )?;
                let mut session = TerminalSession::from_daemon(
                    id,
                    page.id.clone(),
                    cwd.clone(),
                    target.display_name(),
                    (info.size.rows, info.size.cols),
                    info.pid,
                    !machine.is_local(),
                    |waker| link.open(&info, waker),
                    Arc::clone(&self.wake),
                )?;
                session.seed_daemon_identity(
                    info.handle.clone(),
                    info.handle_manual,
                    info.agent_active,
                );
                break 'spawned session;
            }
            TerminalSession::spawn_with_scrollback(
                id,
                page.id.clone(),
                cwd.clone(),
                target,
                &env,
                init,
                Arc::clone(&self.wake),
                scrollback,
            )?
        };
        session.resize(size.0, size.1);
        // Never type initialization commands into an SSH password or host-key prompt.
        for command in init
            .iter()
            .filter(|command| machine.is_local() && !command.trim().is_empty())
        {
            session.send(format!("{}\r", command.trim_end()));
        }
        self.sessions.push(session);
        let meta = self
            .pages
            .entry(page.id)
            .or_default()
            .tab_meta
            .entry(id)
            .or_default();
        meta.handle = Some(handle);
        meta.handle_manual = handle_manual;
        self.record_plain_ssh_terminal_network(id, &machine);
        Ok(id)
    }

    /// Explicit interactive login for a password, host-key prompt, or unsupported host.
    /// Leave the remote session id in its original tab for a later retry.
    pub fn plain_ssh(&mut self) {
        let page = self.config.active_page().clone();
        let Some(mut machine) = self
            .config
            .connection_machine(&page.machine_id)
            .filter(|m| !m.is_local())
        else {
            return;
        };
        machine.share_network = false;
        let id = self.next_id;
        self.next_id += 1;
        let handle = self.allocate_page_handle(&page.id);
        match TerminalSession::spawn_with_scrollback(
            id,
            page.id.clone(),
            "~".into(),
            machine.target(),
            &[],
            &[],
            self.wake.clone(),
            self.config.scrollback_lines,
        ) {
            Ok(session) => {
                self.cancel_ime();
                self.sessions.push(session);
                self.record_plain_ssh_terminal_network(id, &machine);
                let view = self.pages.entry(page.id).or_default();
                view.tab_meta.entry(id).or_default().handle = Some(handle);
                view.tabs.push(id);
                view.active = Some(id);
                view.viewing_board = false;
                self.focus_requested = true;
                self.inform(tr!("ssh.loginTab"));
            }
            Err(e) => self.warn(e),
        }
    }

    /// Opens a terminal in the active workspace and focuses it.
    /// Workspaces left on the default home (`~`) inherit the active terminal's directory;
    /// workspaces with an explicit project directory always start in that directory.
    pub fn add_terminal(&mut self) {
        if let Some(host) = self.machine_home.clone() {
            let Some(machine) = self.config.machine(&host) else {
                return;
            };
            let existing = self
                .config
                .pages_of(&host)
                .find(|page| page.is_root())
                .map(|p| p.id.clone());
            let root_id = if let Some(id) = existing {
                id
            } else {
                let root = crate::config::WorkPage::default_for(machine);
                let id = root.id.clone();
                self.config.pages.push(root);
                id
            };
            self.show_page(&root_id);
        }
        let page_id = self.active_page_id();
        let custom_cwd = self.config.page(&page_id).is_some_and(|page| {
            self.config
                .machine(&page.machine_id)
                .is_some_and(|machine| page.has_custom_cwd(machine))
        });
        let dir = if custom_cwd {
            StartDirectory::Page
        } else {
            StartDirectory::Current
        };
        match self.spawn_terminal(&page_id, self.grid[0], dir) {
            Ok(id) => {
                let view = self.pages.entry(page_id).or_default();
                view.tabs.push(id);
                view.active = Some(id);
                view.viewing_board = false;
                self.focus_requested = true;
                self.notice = None;
                self.save();
            }
            Err(error) => self.warn(error),
        }
    }

    pub(crate) fn session_cwd_differs_from_page(&self, id: usize) -> Option<PathBuf> {
        let session = self.session(id)?;
        let page = self.config.page(&session.page_id)?;
        let machine = self.config.machine(&page.machine_id)?;
        let cwd = session
            .current_cwd()
            .unwrap_or_else(|| session.display_cwd().to_path_buf());
        if cwd.as_os_str().is_empty() || (machine.is_local() && !cwd.is_dir()) {
            return None;
        }
        (cwd != page.cwd).then_some(cwd)
    }

    pub fn set_page_cwd_from_session(&mut self, id: usize) {
        let Some((page_id, cwd, is_local)) = self.session(id).and_then(|session| {
            let page = self.config.page(&session.page_id)?;
            let machine = self.config.machine(&page.machine_id)?;
            let cwd = session
                .current_cwd()
                .unwrap_or_else(|| session.display_cwd().to_path_buf());
            Some((session.page_id.clone(), cwd, machine.is_local()))
        }) else {
            return;
        };
        if cwd.as_os_str().is_empty() || (is_local && !cwd.is_dir()) {
            self.warn(tr!("terminal.cwd", path = cwd.display()));
            return;
        }
        let Some(page) = self.config.pages.iter_mut().find(|p| p.id == page_id) else {
            return;
        };
        page.cwd = cwd.clone();
        self.save();
        let display = if is_local {
            let home = crate::config::home_dir();
            if let Ok(rel) = cwd.strip_prefix(&home) {
                if rel.as_os_str().is_empty() {
                    "~".to_owned()
                } else {
                    format!("~/{}", rel.display())
                }
            } else {
                cwd.display().to_string()
            }
        } else {
            cwd.display().to_string()
        };
        self.acknowledge(tr!("workspace.cwdUpdated", path = display));
    }

    /// Opens an independent shell beside the source's page, never a clone of
    /// its PTY. No screen history, pending input, command or init line is read.
    pub fn duplicate_terminal(&mut self, id: usize) {
        let Some(source) = self.session(id) else {
            return;
        };
        if !self
            .current_view()
            .is_some_and(|view| view.tabs.contains(&id))
        {
            return;
        }
        let page_id = source.page_id.clone();
        let size = source.size();
        let cwd = source
            .current_cwd()
            .unwrap_or_else(|| source.display_cwd().to_path_buf());
        match self.spawn_terminal_without_init(&page_id, size, StartDirectory::Path(cwd)) {
            Ok(new_id) => {
                let view = self.pages.entry(page_id).or_default();
                // The copy starts unpinned and automatic; pinned order is stable.
                view.tabs.push(new_id);
                view.active = Some(new_id);
                view.viewing_board = false;
                self.focus_requested = true;
                self.notice = None;
                self.save();
            }
            Err(error) => self.warn(error),
        }
    }

    fn terminal_targets(&self, id: usize) -> Vec<usize> {
        self.current_view().map_or_else(Vec::new, |view| {
            view.group_of(id).map_or_else(
                || view.tabs.contains(&id).then_some(id).into_iter().collect(),
                |group| group.members.clone(),
            )
        })
    }

    pub fn custom_tab_title(&self, id: usize) -> Option<&str> {
        let session = self.session(id)?;
        self.pages
            .get(&session.page_id)?
            .tab_meta
            .get(&id)?
            .title
            .as_deref()
    }

    pub fn terminal_handle(&self, id: usize) -> Option<&str> {
        let session = self.session(id)?;
        self.pages
            .get(&session.page_id)?
            .tab_meta
            .get(&id)?
            .handle
            .as_deref()
    }

    pub fn terminal_handle_manual(&self, id: usize) -> bool {
        let Some(session) = self.session(id) else {
            return false;
        };
        self.pages
            .get(&session.page_id)
            .and_then(|v| v.tab_meta.get(&id))
            .is_some_and(|m| m.handle_manual)
    }

    pub(crate) fn allocate_page_handle(&self, page_id: &str) -> String {
        let used: Vec<&str> = self
            .pages
            .get(page_id)
            .map(|view| {
                view.tab_meta
                    .values()
                    .filter_map(|meta| meta.handle.as_deref())
                    .collect()
            })
            .unwrap_or_default();
        crate::handles::allocate_handle(None, used)
    }

    #[cfg(all(test, unix))]
    pub fn custom_tab_restart_cmd(&self, id: usize) -> Option<&str> {
        let session = self.session(id)?;
        self.pages
            .get(&session.page_id)?
            .tab_meta
            .get(&id)?
            .restart_cmd
            .as_deref()
    }

    /// Rebuilds a missing remote session in-place (preserving tab slot, split group,
    /// custom tab metadata, last working directory, and any pending resume command).
    pub fn rebuild_missing_remote_terminal(&mut self, id: usize, focus: bool) -> Option<usize> {
        #[cfg(unix)]
        {
            self.cancel_recovery(id);
            self.reset_terminal_paste(id);
            self.hosts.cancel(id);
        }
        let old = self.session(id)?;
        let page_id = old.page_id.clone();
        let cwd = old.current_cwd().unwrap_or_else(|| old.cwd.clone());
        let size = old.size();
        let preserved_handle = self
            .terminal_handle(id)
            .map(|h| (h.to_owned(), self.terminal_handle_manual(id)));
        let new_id = match self.spawn_terminal_with_options(
            &page_id,
            size,
            StartDirectory::Path(cwd),
            true,
            preserved_handle,
        ) {
            Ok(new_id) => new_id,
            Err(error) => {
                self.warn(error);
                return None;
            }
        };
        if let Some(view) = self.pages.get_mut(&page_id) {
            for tab in &mut view.tabs {
                if *tab == id {
                    *tab = new_id;
                }
            }
            if view.active == Some(id) {
                view.active = Some(new_id);
            }
            for group in &mut view.groups {
                if let Some(slot) = group.members.iter_mut().find(|member| **member == id) {
                    *slot = new_id;
                    if group.focus == id {
                        group.focus = new_id;
                    }
                }
            }
            let allocated_handle = view
                .tab_meta
                .get(&new_id)
                .and_then(|meta| meta.handle.clone());
            if let Some(mut meta) = view.tab_meta.remove(&id) {
                if meta.handle.is_none() {
                    meta.handle = allocated_handle;
                }
                view.tab_meta.insert(new_id, meta);
            }
        }
        if let Some(resume) = self.pending_resumes.remove(&id) {
            self.pending_resumes.insert(new_id, resume);
        }
        self.purge_session_state(id, false);
        if let Some(position) = self.sessions.iter().position(|session| session.id == id) {
            let mut old = self.sessions.remove(position);
            old.terminate();
        }
        if focus {
            self.focus_requested = true;
        }
        self.save();
        Some(new_id)
    }

    /// Executes a tab's pending post-reboot resume command once and clears the prompt.
    pub fn run_pending_resume(&mut self, id: usize) -> bool {
        let Some(resume) = self.pending_resumes.get(&id).cloned() else {
            return false;
        };
        let Some(session) = self.session(id) else {
            self.pending_resumes.remove(&id);
            return false;
        };
        if !session.alive() {
            return false;
        }
        let Ok(Some(cmd)) = crate::config::sanitize_resume_cmd(&resume.command) else {
            self.pending_resumes.remove(&id);
            return false;
        };
        session.send(format!("{cmd}\r"));
        self.pending_resumes.remove(&id);
        if self.focused_id() == Some(id) {
            self.focus_requested = true;
        }
        self.save();
        true
    }

    /// Dismisses a tab's post-reboot resume prompt without running the command.
    pub fn dismiss_pending_resume(&mut self, id: usize) {
        if self.pending_resumes.remove(&id).is_some() {
            self.save();
        }
    }

    pub fn tab_pinned(&self, id: usize) -> bool {
        self.session(id).is_some_and(|session| {
            self.pages
                .get(&session.page_id)
                .and_then(|view| view.tab_meta.get(&id))
                .is_some_and(|meta| meta.pinned)
        })
    }

    pub fn tab_group_pinned(&self, id: usize) -> bool {
        let targets = self.terminal_targets(id);
        !targets.is_empty() && targets.iter().all(|&id| self.tab_pinned(id))
    }

    /// Rune finishes composition on the original pane before opening this menu.
    pub fn open_terminal_menu(&mut self, id: usize) {
        if !self
            .current_view()
            .is_some_and(|view| view.tabs.contains(&id))
        {
            return;
        }
        #[cfg(unix)]
        {
            self.close_probes.remove(&id);
        }
        self.focus_form = false;
        self.focus_requested = false;
        self.panel = Panel::TerminalMenu(id);
    }

    pub fn start_terminal_rename(&mut self, id: usize, tx: &mut Tx) {
        let Some(session) = self.session(id) else {
            return;
        };
        let page_id = session.page_id.clone();
        let in_active_page = self
            .current_view()
            .is_some_and(|view| view.tabs.contains(&id));
        let in_overview_page = self.overview_graph_open()
            && self
                .pages
                .get(&page_id)
                .is_some_and(|view| view.tabs.contains(&id));
        if !in_active_page && !in_overview_page {
            return;
        }
        let initial = self
            .custom_tab_title(id)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let home = crate::config::home_dir();
                let entry = crate::tab_title::entry(
                    id,
                    crate::tab_title::TitleInput {
                        shell: &session.shell_name,
                        program: session.program_title(),
                        cwd: session.display_cwd(),
                        home: &home,
                    },
                    None,
                );
                crate::tab_title::titles(&[entry])
                    .remove(&id)
                    .unwrap_or_else(|| session.shell_name.clone())
            });
        let mut edit = TextEdit::new(initial.clone());
        edit.anchor = 0;
        edit.focus = initial.len();
        self.renaming = None;
        self.focus_requested = false;
        self.focus_form = false;
        self.tab_renaming_handle = false;
        self.tab_renaming = Some((id, edit));
        tx.focus(crate::manage::RENAME_FIELD, false);
    }

    pub fn start_terminal_handle_edit(&mut self, id: usize, tx: &mut Tx) {
        let Some(session) = self.session(id) else {
            return;
        };
        let page_id = session.page_id.clone();
        let in_active_page = self
            .current_view()
            .is_some_and(|view| view.tabs.contains(&id));
        let in_overview_page = self.overview_graph_open()
            && self
                .pages
                .get(&page_id)
                .is_some_and(|view| view.tabs.contains(&id));
        if !in_active_page && !in_overview_page {
            return;
        }
        let initial = self.terminal_handle(id).unwrap_or("").to_owned();
        let mut edit = TextEdit::new(initial.clone());
        edit.anchor = 0;
        edit.focus = initial.len();
        self.renaming = None;
        self.focus_requested = false;
        self.focus_form = false;
        self.tab_renaming_handle = true;
        self.tab_renaming = Some((id, edit));
        tx.focus(crate::manage::RENAME_FIELD, false);
    }

    pub fn tab_rename_field(&mut self) -> &mut TextEdit {
        match &mut self.tab_renaming {
            Some((_, field)) => field,
            None => &mut self.scratch,
        }
    }

    /// Applies a confirmed manual terminal handle edit locally, persists it, and notifies the user.
    pub(crate) fn apply_terminal_handle_edit(&mut self, id: usize, normalized: String) {
        let Some(page_id) = self.session(id).map(|s| s.page_id.clone()) else {
            return;
        };
        if let Some(view) = self.pages.get_mut(&page_id) {
            let meta = view.tab_meta.entry(id).or_default();
            meta.handle = Some(normalized.clone());
            meta.handle_manual = true;
        }
        self.acknowledge(tr!("terminal.handleUpdated", handle = normalized));
        self.save();
    }

    pub fn commit_tab_rename(&mut self) -> bool {
        let editing_handle = std::mem::take(&mut self.tab_renaming_handle);
        let Some((id, field)) = self.tab_renaming.take() else {
            return false;
        };
        let in_overview = self.overview_graph_open();
        let page_id = self
            .session(id)
            .map(|s| s.page_id.clone())
            .unwrap_or_else(|| self.config.active_page_id.clone());
        if editing_handle {
            let Ok(normalized) = crate::handles::normalize_handle(&field.text) else {
                self.inform(tr!("terminal.handleInvalid"));
                if in_overview {
                    self.refocus_overview_graph();
                } else {
                    self.focus_requested = true;
                }
                return false;
            };
            let duplicate = self.pages.get(&page_id).is_some_and(|view| {
                view.tab_meta.iter().any(|(&other_id, meta)| {
                    other_id != id
                        && meta
                            .handle
                            .as_deref()
                            .is_some_and(|h| h.eq_ignore_ascii_case(&normalized))
                })
            });
            if duplicate {
                self.inform(tr!("terminal.handleDuplicate", handle = normalized));
                if in_overview {
                    self.refocus_overview_graph();
                } else {
                    self.focus_requested = true;
                }
                return false;
            }
            if !self.sync_terminal_handle_to_daemon(id, &normalized) {
                self.apply_terminal_handle_edit(id, normalized);
            }
            if in_overview {
                self.set_overview_focus_hint(crate::app::OverviewFocusHint::Session(id));
                self.refocus_overview_graph();
            } else {
                self.focus_requested = true;
            }
            return true;
        }
        let name = field.text.trim().to_owned();
        let targets: Vec<usize> = self.pages.get(&page_id).map_or_else(Vec::new, |view| {
            if in_overview {
                view.tabs.contains(&id).then_some(id).into_iter().collect()
            } else {
                view.group_of(id).map_or_else(
                    || view.tabs.contains(&id).then_some(id).into_iter().collect(),
                    |group| group.members.clone(),
                )
            }
        });
        if targets.is_empty() {
            if in_overview {
                self.refocus_overview_graph();
            } else {
                self.focus_requested = true;
            }
            return false;
        }
        if let Some(view) = self.pages.get_mut(&page_id) {
            for target_id in targets {
                let meta = view.tab_meta.entry(target_id).or_default();
                meta.title = (!name.is_empty()).then(|| name.clone());
                if meta.is_default() {
                    view.tab_meta.remove(&target_id);
                }
            }
        }
        if in_overview {
            self.set_overview_focus_hint(crate::app::OverviewFocusHint::Session(id));
            self.refocus_overview_graph();
        } else {
            self.focus_requested = true;
        }
        self.save();
        true
    }

    pub fn cancel_tab_rename(&mut self) {
        self.tab_renaming = None;
        self.tab_renaming_handle = false;
        if self.overview_graph_open() {
            self.refocus_overview_graph();
        } else {
            self.focus_requested = true;
        }
    }

    pub fn restore_terminal_title(&mut self, id: usize) {
        let targets = self.terminal_targets(id);
        let Some(view) = self.pages.get_mut(&self.config.active_page_id) else {
            return;
        };
        let mut changed = false;
        for id in targets {
            if let Some(meta) = view.tab_meta.get_mut(&id) {
                changed |= meta.title.take().is_some();
                if meta.is_default() {
                    view.tab_meta.remove(&id);
                }
            }
        }
        if changed {
            self.save();
        }
    }

    /// Pinned tabs sort first with stable relative order. Unpinning is the same
    /// stable sort in reverse; pinning never protects a tab from normal close.
    pub fn toggle_terminal_pin(&mut self, id: usize) {
        let targets = self.terminal_targets(id);
        if targets.is_empty() {
            return;
        }
        let pinned = !targets.iter().all(|&id| self.tab_pinned(id));
        let Some(view) = self.pages.get_mut(&self.config.active_page_id) else {
            return;
        };
        for id in targets {
            view.tab_meta.entry(id).or_default().pinned = pinned;
        }
        view.tabs
            .sort_by_key(|id| !view.tab_meta.get(id).is_some_and(|meta| meta.pinned));
        if pinned {
            self.acknowledge(tr!("terminal.pinned"));
        } else {
            self.inform(tr!("terminal.unpinned"));
        }
        self.save();
    }

    /// Ends a terminal's program and removes its tab.
    pub fn close_terminal(&mut self, id: usize) {
        self.return_before_close(id);
        self.purge_session_state(id, true);
        let Some(position) = self.sessions.iter().position(|session| session.id == id) else {
            return;
        };
        let mut session = self.sessions.remove(position);
        session.terminate();
        let page_id = session.page_id.clone();
        drop(session);
        if let Some(view) = self.pages.get_mut(&page_id) {
            view.remove_terminal(id);
            view.tab_meta.remove(&id);
        }
        self.focus_requested = true;
        self.save();
    }

    pub fn close_focused(&mut self) {
        if self.viewing_board() {
            return;
        }
        if let Some(id) = self.focused_id() {
            self.request_close(id);
        }
    }

    /// Makes sure the active page has at least one terminal.
    pub fn ensure_terminal(&mut self) {
        #[cfg(unix)]
        self.resume_page();
        if self.machine_home.is_none() && self.current_view().is_none_or(|v| v.tabs.is_empty()) {
            self.add_terminal();
        }
    }

    // ---- pages ---------------------------------------------------------------------------

    pub fn select_page(&mut self, page_id: &str) {
        if self.config.page(page_id).is_none() {
            return;
        }
        self.show_page(page_id);
        #[cfg(unix)]
        self.resume_page();
        self.save();
    }

    /// Navigate without opening a shell. Only explicit terminal actions allocate a PTY.
    pub(crate) fn show_page(&mut self, page_id: &str) {
        if self.config.page(page_id).is_none() {
            return;
        }
        let changing = self.machine_home.is_some() || self.config.active_page_id != page_id;
        self.reset_workspace_input(changing);
        self.machine_home = None;
        self.config.active_page_id = page_id.to_owned();
        if let Some(page) = self.config.page(page_id) {
            self.collapsed.remove(&page.machine_id);
        }
        if changing && let Some(id) = self.focused_id() {
            self.trigger_switch_flash(id);
        }
    }

    fn reset_workspace_input(&mut self, changing: bool) {
        self.close_panel();
        self.close_search();
        self.renaming = None;
        self.tab_renaming = None;
        self.tab_renaming_handle = false;
        let _ = changing;
        #[cfg(unix)]
        {
            let _ = self
                .paste_core
                .step(crate::core::paste_guard::PasteEvent::ClearDropHover);
        }
        self.mouse_report = None;
        self.selection_scroll = None;
        self.wheel_accum = 0.0;
        self.link_hover = None;
        self.focus_requested = true;
        self.cancel_ime();
    }

    /// Seed a populated page for an interactive preview or integration test.
    /// A user-created workspace starts empty via `save_page_form`.
    pub fn new_page(&mut self, machine_id: &str) {
        let previous = self.active_page_id();
        if let Some(page_id) = self.config.new_page(machine_id) {
            self.config.active_page_id = previous;
            self.show_page(&page_id);
            self.add_terminal();
        }
    }

    /// Initiates a background connection to `machine_id` and remains inside Control Mode
    /// Overview without disturbing Work Mode's active workspace or focused terminal.
    pub fn connect_machine(&mut self, machine_id: &str) {
        let Some(machine) = self.config.machine(machine_id).cloned() else {
            return;
        };
        if self.pause_server_exit(crate::manage::ServerExit::Enter(machine_id.to_owned())) {
            return;
        }
        self.dismiss_control_modal();
        self.open_control_tab(OverviewTab::Graph);
        self.collapsed.remove(machine_id);
        if self.config.pages_of(machine_id).next().is_none() {
            self.config
                .pages
                .push(crate::config::WorkPage::default_for(&machine));
            self.save();
        }
        if !machine.is_local() {
            self.opened_machines.insert(machine_id.to_owned());
            #[cfg(unix)]
            if !self.machine_active(machine_id) && machine.remote_daemon {
                self.connect_control(machine_id);
            }
        }
    }

    pub fn leave_machine_home(&mut self) {
        if self.machine_home.take().is_some() {
            self.focus_requested = true;
            if let Some(id) = self.focused_id() {
                self.trigger_switch_flash(id);
            }
        }
    }

    pub fn open_home_terminal(&mut self, id: usize) {
        let Some(session) = self.session(id) else {
            return;
        };
        let Some(page) = self.config.page(&session.page_id) else {
            return;
        };
        if !page.is_root() || self.machine_home.as_deref() != Some(&page.machine_id) {
            return;
        }
        let page_id = page.id.clone();
        self.show_page(&page_id);
        self.activate_terminal(id);
        #[cfg(unix)]
        self.resume_page();
    }

    /// Saves the machine form and immediately connects to the newly created server.
    pub fn save_and_connect_machine_form(&mut self) -> bool {
        let existing: HashSet<String> = self.config.machines.iter().map(|m| m.id.clone()).collect();
        if !self.save_machine_form() {
            return false;
        }
        if let Some(new_id) = self
            .config
            .machines
            .iter()
            .find(|m| !existing.contains(&m.id))
            .map(|m| m.id.clone())
        {
            self.connect_machine(&new_id);
        }
        true
    }

    /// Imports selected SSH hosts and connects to the first newly saved server.
    pub fn import_and_connect_selected(&mut self) {
        let existing: HashSet<String> = self.config.machines.iter().map(|m| m.id.clone()).collect();
        self.import_selected();
        if let Some(new_id) = self
            .config
            .machines
            .iter()
            .find(|m| !existing.contains(&m.id))
            .map(|m| m.id.clone())
        {
            self.connect_machine(&new_id);
        }
    }

    #[cfg(test)]
    pub fn remove_page(&mut self, page_id: &str) {
        if self.config.pages.len() <= 1 {
            self.warn(tr!("workspace.required"));
            return;
        }
        let ids = self.page_sessions(page_id);
        for id in ids {
            self.close_terminal(id);
        }
        self.notify_board_removed(page_id);
        self.pages.remove(page_id);
        self.config.remove_page(page_id);
        let active = self.active_page_id();
        self.select_page(&active);
    }

    pub(crate) fn remove_page_preserving_panel(&mut self, page_id: &str) {
        if self.config.pages.len() <= 1 {
            self.warn(tr!("workspace.required"));
            return;
        }
        let ids = self.page_sessions(page_id);
        for id in ids {
            self.close_terminal(id);
        }
        self.notify_board_removed(page_id);
        self.pages.remove(page_id);
        self.config.remove_page(page_id);
        self.save();
    }
}

impl AppState {
    pub(crate) fn page_sessions(&self, page: &str) -> Vec<usize> {
        self.sessions
            .iter()
            .filter(|s| s.page_id == page)
            .map(|s| s.id)
            .collect()
    }

    /// A query may cross SSH. Never wait for it on the event thread and
    /// never close a replacement shell or a terminal that has new input.
    pub(crate) fn request_close(&mut self, id: usize) {
        if self.closing.is_some() {
            return;
        }
        #[cfg(unix)]
        if self.close_probes.contains_key(&id) {
            return;
        }
        let Some(session) = self.session(id) else {
            return;
        };
        if !session.alive() {
            self.close_terminal(id);
            return;
        }
        if session.screen().alternate_screen() {
            self.closing = crate::manage::CloseRequest::new(self, id);
            return;
        }
        #[cfg(unix)]
        if (!session.is_remote() || session.hosted_remote)
            && let Some(link) = session.daemon()
        {
            let socket = link.socket.clone();
            let uuid = link.id();
            let Some(request) = crate::manage::CloseRequest::new(self, id) else {
                return;
            };
            let (tx, rx) = std::sync::mpsc::channel();
            let waker = self.wake.clone();
            self.close_probes.insert(id, (request, rx));
            std::thread::spawn(move || {
                let busy = retty_daemon::Client::connect(&socket)
                    .and_then(|mut c| c.busy(uuid))
                    .unwrap_or(true);
                let _ = tx.send(busy);
                crate::terminal::wake(&waker);
            });
            return;
        }
        if session.needs_confirmation() {
            self.closing = crate::manage::CloseRequest::new(self, id);
        } else {
            self.close_terminal(id);
        }
    }

    #[cfg(unix)]
    pub(crate) fn poll_close(&mut self) -> bool {
        if self.close_probes.is_empty() {
            return false;
        }
        let keys: Vec<usize> = self.close_probes.keys().copied().collect();
        let mut completed = Vec::new();
        for id in keys {
            let status = self.close_probes.get(&id).map(|(_, rx)| rx.try_recv());
            match status {
                Some(Ok(busy)) => {
                    if let Some((request, _)) = self.close_probes.remove(&id) {
                        completed.push((request, busy));
                    }
                }
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    if let Some((request, _)) = self.close_probes.remove(&id) {
                        completed.push((request, true));
                    }
                }
                _ => {}
            }
        }
        let mut changed = false;
        for (request, busy) in completed {
            if self.has_modal_overlay() || !request.valid_for_probe(self) {
                continue;
            }
            if busy {
                if self.closing.is_none() {
                    self.closing = crate::manage::CloseRequest::new(self, request.id);
                    changed = true;
                }
            } else {
                self.close_terminal(request.id);
                changed = true;
            }
        }
        changed
    }

    pub fn open_connection_picker(&mut self) {
        self.ensure_control_surface();
        self.focus_form = true;
        self.control_modal = Some(ControlModal::ConnectPicker {
            query: Box::new(TextEdit::new("")),
            selected_for: String::new(),
            selected: 0,
        });
        if self.ssh_picker_rx.is_none() && self.ssh_candidates.is_empty() {
            let config_override = std::env::var_os("RETTY_TEST_SSH_CONFIG");
            if cfg!(test) && config_override.is_none() {
                return;
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let base = config_override
                .map(std::path::PathBuf::from)
                .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
                .unwrap_or_else(|| crate::config::home_dir().join(".ssh"));
            let waker = self.wake.clone();
            self.ssh_loading = true;
            self.ssh_picker_rx = Some(rx);
            std::thread::spawn(move || {
                let hosts = crate::import::ImportForm::discover_ssh_hosts(base);
                if tx.send(hosts).is_ok() {
                    crate::terminal::wake(&waker);
                }
            });
        }
    }

    /// Saves an `~/.ssh/config` alias (if not already present) and connects immediately.
    pub fn connect_omnibox_ssh_host(&mut self, mut machine: crate::config::Machine) {
        if let Some(existing) = self
            .config
            .machines
            .iter()
            .find(|m| crate::import::same_destination(m, &machine))
            .map(|m| m.id.clone())
        {
            self.connect_machine(&existing);
            return;
        }
        machine.id = crate::config::unique_id("machine");
        let id = machine.id.clone();
        self.config.upsert_machine(machine);
        self.save();
        self.connect_machine(&id);
    }

    /// Parses a raw `user@host[:port]` or `ssh ...` query, saves if new, and connects immediately.
    pub fn connect_omnibox_raw(&mut self, raw: &str) -> bool {
        let Some(mut machine) = crate::import::parse_address(raw) else {
            return false;
        };
        if let Some(existing) = self
            .config
            .machines
            .iter()
            .find(|m| crate::import::same_destination(m, &machine))
            .map(|m| m.id.clone())
        {
            self.connect_machine(&existing);
            return true;
        }
        if machine.name.trim().is_empty() {
            machine.name = machine
                .host
                .clone()
                .unwrap_or_else(|| raw.trim().to_owned());
        }
        machine.id = crate::config::unique_id("machine");
        let id = machine.id.clone();
        self.config.upsert_machine(machine);
        self.save();
        self.connect_machine(&id);
        true
    }

    /// Sizes visible terminals to their panes and slows hidden ones.
    pub(crate) fn fit_visible(&mut self) {
        let viewing_board = self.viewing_board();
        let visible = match self.pages.get(&self.config.active_page_id) {
            Some(view) if self.machine_home.is_none() && !viewing_board => {
                view.visible_ids(self.main_width, self.main_height)
            }
            _ => &[],
        };
        let pane_rects = &self.pane_rects;
        for session in &mut self.sessions {
            let slot = visible.iter().position(|id| *id == session.id);
            session.set_visible(slot.is_some());
            if let Some(i) = slot
                && pane_rects.get(i).is_some_and(Option::is_some)
                && let Some(&(rows, cols)) = self.grid.get(i)
            {
                session.resize(rows, cols);
            }
        }
    }
}
