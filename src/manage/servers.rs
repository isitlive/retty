//! Transient server selection, search and drafts live only while Settings is open.
use super::*;
use crate::config::AppConfig;
use rune::{Key, KeyEvent};

pub(crate) enum ServerExit {
    Close,
    Enter(String),
    ControlTab(crate::app::OverviewTab),
    Attention(crate::app::AttentionRequest),
}

#[derive(Default)]
pub struct ServerBrowser {
    pub query: TextEdit,
    pub editor: Option<Box<MachineForm>>,
    pub drafts: HashMap<String, Box<MachineForm>>,
    pub default_key: TextEdit,
    pub topology: bool,
    pub choosing: bool,
    pub cursor: usize,
    cursor_query: String,
    pub reveal: Option<String>,
    pub(crate) pending_exit: Option<ServerExit>,
    pub test_results: HashMap<String, crate::ssh_config::ConnectionTestState>,
    test_seq: u64,
    test_rx: Option<std::sync::mpsc::Receiver<crate::ssh_config::ConnectionTestDone>>,
    test_tx: Option<std::sync::mpsc::Sender<crate::ssh_config::ConnectionTestDone>>,
}

pub(crate) enum KeyTarget {
    Default,
    Machine,
    Channel(String),
}

impl ServerBrowser {
    pub fn new(config: &AppConfig) -> Self {
        Self {
            default_key: TextEdit::new(
                config
                    .default_identity_file
                    .as_ref()
                    .map_or_else(String::new, |p| p.display().to_string()),
            ),
            ..Default::default()
        }
    }
    pub fn pending_default_key(&self, config: &AppConfig) -> bool {
        config
            .default_identity_file
            .as_ref()
            .map(|p| p.to_string_lossy())
            .unwrap_or_default()
            != self.default_key.text
    }

    fn has_unsaved(&self, config: &AppConfig) -> bool {
        !self.drafts.is_empty()
            || self.pending_default_key(config)
            || self.editor.as_ref().is_some_and(|form| {
                form.id
                    .as_deref()
                    .and_then(|id| config.machine(id))
                    .is_some_and(|m| !form.matches(m))
            })
    }

    pub fn navigation_index(&self) -> usize {
        if self.cursor_query == self.query.text {
            self.cursor
        } else {
            0
        }
    }
    pub fn selected(&self) -> Option<&str> {
        self.editor.as_ref().and_then(|m| m.id.as_deref())
    }
    pub fn searchable(&self, config: &AppConfig) -> bool {
        !self.query.text.is_empty()
            || config
                .machines
                .iter()
                .filter(|m| !m.is_local())
                .nth(8)
                .is_some()
    }

    /// When the query matches a fallback endpoint, show the address that
    /// explains the match instead of displaying an unrelated primary endpoint.
    pub fn result_address(&self, machine: &Machine) -> String {
        let routes = machine.all_routes();
        let Some(primary) = routes.first() else {
            return machine.destination().unwrap_or_default();
        };
        let mut main = primary.target_summary();
        if primary.port == Some(22) && primary.proxy_jump.is_none() && primary.relay.is_none() {
            main = primary.destination();
        }
        if routes.len() < 2 || self.query.text.trim().is_empty() {
            return main;
        }
        let query = self.query.text.to_lowercase();
        let direct = format!("{} {}", primary.label, main).to_lowercase();
        for route in routes.iter().skip(1) {
            let target = route.target_summary();
            let candidate = format!("{} {}", route.label, target).to_lowercase();
            if query
                .split_whitespace()
                .any(|term| !direct.contains(term) && candidate.contains(term))
            {
                return target;
            }
        }
        main
    }

    /// Search the saved directory, including every channel, without indexing key
    /// paths, relay tokens, working directories or unsaved edits.
    pub fn matches<'a>(&self, config: &'a AppConfig) -> Vec<&'a Machine> {
        let input = self.query.text.to_lowercase();
        config
            .machines
            .iter()
            .filter(|m| !m.is_local() && m.matches_server_search(&input))
            .collect()
    }

    pub fn current_test_fingerprint(&self, config: &AppConfig, machine_id: &str) -> Option<String> {
        let default_key = config.default_identity_file.as_deref();
        if let Some(form) = self.editor.as_deref()
            && form.id.as_deref() == Some(machine_id)
        {
            return Some(crate::ssh_config::draft_test_fingerprint(form, default_key));
        }
        if let Some(draft) = self.drafts.get(machine_id) {
            return Some(crate::ssh_config::draft_test_fingerprint(
                draft,
                default_key,
            ));
        }
        config
            .machine(machine_id)
            .map(|m| crate::ssh_config::machine_test_fingerprint(m, default_key))
    }

    /// Returns the active connection test state only if it still matches the
    /// server's current draft or saved connection parameters.
    pub fn active_test_state<'a>(
        &'a self,
        config: &AppConfig,
        machine_id: &str,
    ) -> Option<&'a crate::ssh_config::ConnectionTestState> {
        let state = self.test_results.get(machine_id)?;
        let current = self.current_test_fingerprint(config, machine_id)?;
        (state.fingerprint() == current).then_some(state)
    }

    #[cfg(test)]
    pub(crate) fn enqueue_test_done_for_test(
        &mut self,
        done: crate::ssh_config::ConnectionTestDone,
    ) {
        if self.test_tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.test_tx = Some(tx);
            self.test_rx = Some(rx);
        }
        if let Some(tx) = &self.test_tx {
            let _ = tx.send(done);
        }
    }
}

impl Machine {
    /// Shared by the server directory and quick connect. Only index
    /// public addressing fields, never credentials or relay tokens.
    pub(crate) fn matches_server_search(&self, query: &str) -> bool {
        if query.trim().is_empty() {
            return true;
        }
        let mut search = format!(
            "{} {} {} {} {}",
            self.name,
            self.ssh_alias.as_deref().unwrap_or_default(),
            self.host.as_deref().unwrap_or_default(),
            self.user.as_deref().unwrap_or_default(),
            self.port.unwrap_or(22)
        );
        for route in self.all_routes() {
            use std::fmt::Write;
            let _ = write!(
                search,
                " {} {}:{} {}",
                route.label,
                route.destination(),
                route.port.unwrap_or(22),
                route.target_summary()
            );
        }
        let search = search.to_lowercase();
        query.split_whitespace().all(|word| search.contains(word))
    }
}

impl Panel {
    pub(crate) fn machine_form(&self) -> Option<&MachineForm> {
        match self {
            Self::Settings(f) if f.tab == SettingsTab::Servers => f.servers.editor.as_deref(),
            _ => None,
        }
    }
    pub(crate) fn machine_form_mut(&mut self) -> Option<&mut MachineForm> {
        match self {
            Self::Settings(f) if f.tab == SettingsTab::Servers => f.servers.editor.as_deref_mut(),
            _ => None,
        }
    }
}

impl AppState {
    pub(crate) fn active_machine_form(&self) -> Option<&MachineForm> {
        if let Some(ControlModal::Machine(f)) = &self.control_modal {
            return Some(f);
        }
        self.panel.machine_form()
    }

    pub(crate) fn active_machine_form_mut(&mut self) -> Option<&mut MachineForm> {
        if let Some(ControlModal::Machine(f)) = &mut self.control_modal {
            return Some(f);
        }
        self.panel.machine_form_mut()
    }
}

impl MachineForm {
    fn matches(&self, saved: &Machine) -> bool {
        let old = AppState::make_machine_form(Some(saved.clone()));
        self.fields
            .iter()
            .zip(&old.fields)
            .all(|(a, b)| a.text == b.text)
            && self.route_policy == old.route_policy
            && self.remote_daemon == old.remote_daemon
            && self.share_network == old.share_network
            && !self.sync_ssh_config
            && self.routes.len() == old.routes.len()
            && self.routes.iter().zip(&old.routes).all(|(a, b)| {
                a.id == b.id
                    && a.is_relay == b.is_relay
                    && a.jump_machine_id == b.jump_machine_id
                    && a.label.text == b.label.text
                    && a.host.text == b.host.text
                    && a.port.text == b.port.text
                    && a.proxy_jump.text == b.proxy_jump.text
                    && a.identity_file == b.identity_file
                    && a.relay_server.text == b.relay_server.text
                    && a.relay_token.text == b.relay_token.text
                    && a.relay_node.text == b.relay_node.text
            })
    }
}

impl AppState {
    pub(crate) fn pause_server_exit(&mut self, exit: ServerExit) -> bool {
        if let Panel::Settings(form) = &mut self.panel
            && form.servers.has_unsaved(&self.config)
        {
            // The modal and its destination belong only to this settings session.
            self.key_picker_id = self.key_picker_id.wrapping_add(1);
            form.servers.pending_exit = Some(exit);
            return true;
        }
        false
    }

    pub(crate) fn active_server_changed(&self) -> bool {
        self.active_machine_form().is_some_and(|form| {
            form.id
                .as_deref()
                .and_then(|id| self.config.machine(id))
                .is_some_and(|m| !form.matches(m))
        })
    }

    pub(super) fn ensure_server_editor(&mut self) {
        let Panel::Settings(form) = &self.panel else {
            return;
        };
        if let Some(id) = form.servers.selected().map(str::to_owned) {
            if let Panel::Settings(form) = &mut self.panel {
                form.servers.reveal = Some(id);
            }
            return;
        }
        if let Some(id) = self
            .config
            .machine(self.current_machine_id())
            .filter(|m| !m.is_local())
            .or_else(|| self.config.machines.iter().find(|m| !m.is_local()))
            .map(|m| m.id.clone())
        {
            self.select_server(&id);
        }
    }

    #[cfg(test)]
    pub fn edit_server(&mut self, id: &str) {
        if self.config.machine(id).is_none_or(Machine::is_local) {
            self.open_machine_form(Some(id));
            return;
        }
        let return_to_overview = self
            .overview_graph_open()
            .then(|| self.inspected_machine().map(str::to_owned));
        self.open_settings_inner(false, return_to_overview);
        self.settings_tab(SettingsTab::Servers);
        self.select_server(id);
    }

    pub fn select_server(&mut self, id: &str) {
        let Some(m) = self.config.machine(id).filter(|m| !m.is_local()) else {
            return;
        };
        let Panel::Settings(f) = &mut self.panel else {
            return;
        };
        let browser = &mut f.servers;
        self.key_picker_id = self.key_picker_id.wrapping_add(1);
        browser.choosing = false;
        browser.topology = false;
        browser.reveal = Some(id.to_owned());
        if browser.selected() == Some(id) {
            return;
        }
        if let Some(old) = browser.editor.take()
            && let Some(old_id) = old.id.as_deref()
            && let Some(saved) = self.config.machine(old_id)
            && !old.matches(saved)
        {
            browser.drafts.insert(old_id.to_owned(), old);
        }
        browser.editor = Some(
            browser
                .drafts
                .remove(id)
                .unwrap_or_else(|| Box::new(Self::make_machine_form(Some(m.clone())))),
        );
        self.focus_form = false;
    }

    pub(super) fn reveal_saved_server(&mut self, id: &str) {
        if let Panel::Settings(form) = &mut self.panel
            && form.tab == SettingsTab::Servers
        {
            let browser = &mut form.servers;
            if browser.selected() == Some(id) {
                browser.editor = None;
            }
            browser.drafts.remove(id);
            if !browser.query.text.is_empty()
                && !browser.matches(&self.config).iter().any(|m| m.id == id)
            {
                browser.query = TextEdit::default();
            }
            browser.cursor = 0;
            self.select_server(id);
        }
    }

    pub fn discard_server_changes(&mut self) {
        if let Panel::Settings(form) = &self.panel
            && let Some(id) = form.servers.selected().map(str::to_owned)
        {
            self.reveal_saved_server(&id);
        }
    }

    pub fn clear_server_query(&mut self) {
        if let Panel::Settings(f) = &mut self.panel {
            f.servers.query = Default::default();
            f.servers.cursor = 0;
            f.servers.reveal = f.servers.selected().map(str::to_owned);
        }
    }

    pub fn server_query(&mut self) -> &mut TextEdit {
        if let Panel::Settings(f) = &mut self.panel {
            &mut f.servers.query
        } else {
            &mut self.scratch
        }
    }

    pub(crate) fn back_in_servers(&mut self) -> bool {
        let Panel::Settings(f) = &mut self.panel else {
            return false;
        };
        if f.tab != SettingsTab::Servers {
            return false;
        }
        let b = &mut f.servers;
        if b.topology {
            b.topology = false;
            b.reveal = b.selected().map(str::to_owned);
            return true;
        }
        if !b.query.text.is_empty() {
            self.clear_server_query();
            return true;
        }
        if b.choosing {
            b.choosing = false;
            return true;
        }
        false
    }

    pub(crate) fn server_shortcut(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let Panel::Settings(f) = &mut self.panel else {
            return false;
        };
        if f.tab != SettingsTab::Servers {
            return false;
        }
        let b = &mut f.servers;
        if event.key == Key::Escape {
            return self.back_in_servers();
        }
        let find = event.is_command('f')
            || (event.mods.ctrl && matches!(&event.key,Key::Text(s) if s=="f"));
        let slash = !tx.text_focused() && matches!(&event.key,Key::Text(s) if s=="/");
        if (find || slash) && b.searchable(&self.config) {
            b.topology = false;
            b.choosing = self.window_width < 780.;
            tx.focus_when_shown("server-search", false);
            return true;
        }
        if tx.focused() != Some("server-search") {
            return false;
        }
        let choices = b.matches(&self.config);
        let end = choices.len().saturating_sub(1);
        let index = b.navigation_index().min(end);
        match event.key {
            Key::Down => b.cursor = (index + 1).min(end),
            Key::Up => b.cursor = index.saturating_sub(1),
            Key::Enter => {
                if let Some(m) = choices.get(index) {
                    let id = m.id.clone();
                    self.select_server(&id);
                    tx.focus_when_shown("server-name", false);
                }
                return true;
            }
            _ => return false,
        }
        b.cursor_query.clone_from(&b.query.text);
        if let Some(m) = choices.get(b.cursor) {
            tx.scroll_center_unless_visible_in_instant(
                "server-directory",
                format!("server-settings-{}", m.id),
            );
        }
        true
    }

    pub fn server_field(&mut self, index: usize) -> &mut TextEdit {
        super::active_machine_form_parts(&mut self.control_modal, &mut self.panel)
            .and_then(|f| f.fields.get_mut(index))
            .unwrap_or(&mut self.scratch)
    }

    pub fn apply_default_key(&mut self) -> bool {
        let Panel::Settings(f) = &mut self.panel else {
            return false;
        };
        let raw = f.servers.default_key.text.trim();
        let next = if raw.is_empty() {
            None
        } else if let Some(path) = crate::import::identity_path(raw) {
            Some(path)
        } else {
            f.error = Some(tr!("machine.badKey").to_owned());
            return false;
        };
        f.error = None;
        f.servers.default_key = TextEdit::new(
            next.as_ref()
                .map_or_else(String::new, |path| path.display().to_string()),
        );
        if self.config.default_identity_file != next {
            self.config.default_identity_file = next;
            self.save();
        }
        true
    }

    pub fn test_active_server_connection(&mut self) {
        let Some(id) = self.panel.machine_form().and_then(|f| f.id.clone()) else {
            return;
        };
        self.test_server_connection(&id);
    }

    pub fn test_server_connection(&mut self, machine_id: &str) {
        let default_key = self.config.default_identity_file.clone();
        let Panel::Settings(form) = &mut self.panel else {
            return;
        };
        let browser = &mut form.servers;
        let resolved = if let Some(editor) = browser.editor.as_deref()
            && editor.id.as_deref() == Some(machine_id)
        {
            crate::ssh_config::machine_from_form(editor, default_key.as_deref())
        } else if let Some(draft) = browser.drafts.get(machine_id) {
            crate::ssh_config::machine_from_form(draft, default_key.as_deref())
        } else if let Some(saved) = self.config.connection_machine(machine_id) {
            Ok(saved)
        } else {
            return;
        };

        browser.test_seq = browser.test_seq.wrapping_add(1).max(1);
        let probe_id = browser.test_seq;
        let fingerprint = browser
            .current_test_fingerprint(&self.config, machine_id)
            .unwrap_or_default();

        let machine = match resolved {
            Ok(m) => m,
            Err(error) => {
                browser.test_results.insert(
                    machine_id.to_owned(),
                    crate::ssh_config::ConnectionTestState::Failed { error, fingerprint },
                );
                return;
            }
        };

        browser.test_results.insert(
            machine_id.to_owned(),
            crate::ssh_config::ConnectionTestState::Testing {
                probe_id,
                fingerprint: fingerprint.clone(),
            },
        );
        if browser.test_tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            browser.test_tx = Some(tx);
            browser.test_rx = Some(rx);
        }
        let Some(tx) = browser.test_tx.clone() else {
            return;
        };
        let wake = self.wake.clone();
        let id = machine_id.to_owned();
        let _ = std::thread::Builder::new()
            .name("retty-ssh-test".into())
            .spawn(move || {
                let result = crate::ssh_config::run_ssh_connection_test(&machine);
                if tx
                    .send(crate::ssh_config::ConnectionTestDone {
                        machine_id: id,
                        probe_id,
                        fingerprint,
                        result,
                    })
                    .is_ok()
                {
                    crate::terminal::wake(&wake);
                }
            });
    }

    pub(crate) fn poll_server_tests(&mut self) -> bool {
        let Panel::Settings(form) = &mut self.panel else {
            return false;
        };
        let browser = &mut form.servers;
        let Some(rx) = &browser.test_rx else {
            return false;
        };
        let mut changed = false;
        while let Ok(done) = rx.try_recv() {
            let active_match = matches!(
                browser.test_results.get(&done.machine_id),
                Some(crate::ssh_config::ConnectionTestState::Testing { probe_id, .. })
                    if *probe_id == done.probe_id
            );
            if !active_match {
                continue;
            }
            let next = match done.result {
                Ok(elapsed_ms) => crate::ssh_config::ConnectionTestState::Passed {
                    elapsed_ms,
                    fingerprint: done.fingerprint,
                },
                Err(error) => crate::ssh_config::ConnectionTestState::Failed {
                    error,
                    fingerprint: done.fingerprint,
                },
            };
            browser.test_results.insert(done.machine_id, next);
            changed = true;
        }
        changed
    }

    pub fn pick_key(&mut self, target: KeyTarget, tx: &mut Tx) {
        self.key_picker_id = self.key_picker_id.wrapping_add(1);
        let token = self.key_picker_id;
        let machine = self.active_machine_form().and_then(|m| m.id.clone());
        tx.open_file(
            rune::FileDialogOptions {
                title: tr!("machine.identity").into(),
                add_to_recent: false,
                ..Default::default()
            },
            move |s: &mut Self, result, _| {
                if token != s.key_picker_id
                    || s.active_machine_form().and_then(|m| m.id.as_ref()) != machine.as_ref()
                {
                    return;
                }
                let path = match result {
                    Ok(Some(path)) => path,
                    Ok(None) => return,
                    Err(e) => {
                        s.warn(tr!("file.dialogError", error = format_args!("{e:?}")));
                        return;
                    }
                };
                let Some(raw) = path
                    .to_str()
                    .filter(|p| crate::import::identity_path(p).is_some())
                else {
                    s.warn(tr!("machine.badKey"));
                    return;
                };
                match target {
                    KeyTarget::Default => {
                        if let Panel::Settings(form) = &mut s.panel {
                            form.servers.default_key = TextEdit::new(raw);
                            s.apply_default_key();
                        }
                    }
                    KeyTarget::Machine => {
                        if let Some(m) = s.active_machine_form_mut() {
                            m.fields[4] = TextEdit::new(raw);
                        }
                    }
                    KeyTarget::Channel(id) => {
                        if let Some(route) = s
                            .active_machine_form_mut()
                            .and_then(|f| f.routes.iter_mut().find(|r| r.id == id))
                        {
                            route.identity_file = Some(path);
                        }
                    }
                }
            },
        );
    }
}
