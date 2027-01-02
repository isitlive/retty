//! Managing machines, work pages and terminals: settings forms, renaming, restarting, dragging.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::PathBuf;

use rune::{TextEdit, Tx};

use crate::app::{AppState, ControlModal, OverviewInspector, OverviewTab, Panel};
use crate::config::{Machine, Route, RoutePolicy, home_dir, unique_id};
use crate::import::{ImportForm, expand_home, valid_host, valid_proxy_jump, valid_user};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    Appearance,
    General,
    Servers,
    Shortcuts,
    #[cfg(any(target_os = "macos", test))]
    Permissions,
    Help,
    Logs,
    About,
}

mod servers;
pub(crate) use servers::{KeyTarget, ServerBrowser, ServerExit};
pub struct SettingsForm {
    pub servers: ServerBrowser,
    pub tab: SettingsTab,
    return_to_inbox: bool,
    return_to_overview: Option<Option<String>>,
    pub fields: [TextEdit; 1],
    pub scroll_lines: TextEdit,
    pub line_height: TextEdit,
    pub scrollback_lines: TextEdit,
    pub word_chars: TextEdit,
    pub appearance: crate::appearance::Appearance,
    pub cursor_shape: crate::config::TerminalCursorShape,
    pub cursor_blink: bool,
    pub scroll_on_input: bool,
    pub option_as_meta: bool,
    pub link_open_with_modifier: bool,
    pub reduce_motion: bool,
    pub show_tray: bool,
    pub tab_bar_layout: crate::config::TabBarLayout,
    pub notify_hud: bool,
    pub notify_sound: bool,
    pub notify_focused_sound: bool,
    pub notify_scope: crate::core::notify::NotifyScope,
    pub notify_push: crate::notify::push::PushFormState,
    pub allow_clipboard: bool,
    pub copy_on_select: bool,
    pub confirm_paste: bool,
    pub auto_receive: bool,
    pub download_dir: Option<PathBuf>,
    pub auto_check_updates: bool,
    pub debug_log: bool,
    pub shortcuts: crate::shortcuts::ShortcutOverrides,
    pub recording_shortcut: Option<crate::shortcuts::ShortcutAction>,
    pub shortcut_error: Option<String>,
    pub error: Option<String>,
    pub(crate) last_text_fields: [String; 7],
}
use crate::terminal::is_env_name;

pub const RENAME_FIELD: &str = "rename-field";

/// The object captured when deletion or destructive disconnect is requested.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteTarget {
    Machine(String),
    Page(String),
    #[cfg_attr(not(unix), allow(dead_code))]
    KillHost(String),
    #[cfg_attr(not(unix), allow(dead_code))]
    UninstallRemoteDaemon(String),
}

impl DeleteTarget {
    pub(crate) fn valid(&self, state: &AppState) -> bool {
        match self {
            Self::Page(id) => {
                matches!(
                    &state.panel,
                    Panel::Overview {
                        inspector: Some(OverviewInspector::Page(form)),
                        ..
                    } if form.page_id == *id
                ) && state.config.pages.len() > 1
                    && state.config.page(id).is_some()
            }
            Self::Machine(id) => {
                state
                    .active_machine_form()
                    .is_some_and(|form| form.id.as_deref() == Some(id))
                    && state
                        .config
                        .machine(id)
                        .is_some_and(|machine| !machine.is_local())
            }
            Self::KillHost(id) => {
                #[cfg(unix)]
                {
                    state
                        .config
                        .machine(id)
                        .is_some_and(|m| !m.is_local() && m.remote_daemon)
                        && state.host_phase(id) != crate::core::host_lifecycle::HostPhase::Idle
                }
                #[cfg(not(unix))]
                {
                    let _ = id;
                    false
                }
            }
            Self::UninstallRemoteDaemon(id) => {
                #[cfg(unix)]
                {
                    state
                        .config
                        .machine(id)
                        .is_some_and(|m| !m.is_local() && m.remote_daemon)
                }
                #[cfg(not(unix))]
                {
                    let _ = id;
                    false
                }
            }
        }
    }
}

/// A close confirmation belongs to one live session and one workspace focus.
/// Input or focus changes invalidate it instead of closing a changed target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CloseRequest {
    pub(crate) id: usize,
    instance: u64,
    status: crate::terminal::SessionStatus,
    input_version: u64,
    page_id: String,
    focused: Option<usize>,
    from_overview: bool,
}

impl CloseRequest {
    pub(crate) fn new(state: &AppState, id: usize) -> Option<Self> {
        let session = state.session(id)?;
        if !session.alive() {
            return None;
        }
        Some(Self {
            id,
            instance: session.instance(),
            status: session.status().clone(),
            input_version: session.input_version(),
            page_id: state.config.active_page_id.clone(),
            focused: state.focused_id(),
            from_overview: false,
        })
    }

    pub(crate) fn new_from_overview(state: &AppState, id: usize) -> Option<Self> {
        let session = state.session(id)?;
        if !session.alive() {
            return None;
        }
        Some(Self {
            id,
            instance: session.instance(),
            status: session.status().clone(),
            input_version: session.input_version(),
            page_id: session.page_id.clone(),
            focused: state.focused_id(),
            from_overview: true,
        })
    }

    pub(crate) fn valid(&self, state: &AppState) -> bool {
        let same_context = if self.from_overview {
            matches!(state.panel, Panel::Overview { .. })
                && state
                    .pages
                    .get(&self.page_id)
                    .is_some_and(|view| view.tabs.contains(&self.id))
        } else {
            self.page_id == state.config.active_page_id
                && self.focused == state.focused_id()
                && state
                    .current_view()
                    .is_some_and(|view| view.tabs.contains(&self.id))
        };
        same_context
            && state.session(self.id).is_some_and(|session| {
                session.instance() == self.instance
                    && session.status() == &self.status
                    && session.input_version() == self.input_version
            })
    }

    /// Validates an in-flight async close probe without rejecting it just because
    /// closing a sibling tab shifted `focused_id()` in the meantime.
    #[cfg(unix)]
    pub(crate) fn valid_for_probe(&self, state: &AppState) -> bool {
        self.page_id == state.config.active_page_id
            && state
                .current_view()
                .is_some_and(|view| view.tabs.contains(&self.id))
            && state.session(self.id).is_some_and(|session| {
                session.instance() == self.instance
                    && session.status() == &self.status
                    && session.input_version() == self.input_version
            })
    }
}

fn edit(text: impl Into<String>) -> TextEdit {
    let text = text.into();
    let mut edit = TextEdit::new(text.clone());
    edit.anchor = text.len();
    edit.focus = text.len();
    edit
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteField {
    Label,
    HostOrServer,
    PortOrNode,
    JumpOrToken,
}

/// Editable connection channel row inside [`MachineForm`] (direct/ProxyJump SSH or jump-server relay).
pub struct RouteDraft {
    pub id: String,
    pub is_relay: bool,
    pub jump_machine_id: Option<String>,
    pub label: TextEdit,
    pub host: TextEdit,
    pub port: TextEdit,
    pub proxy_jump: TextEdit,
    pub relay_server: TextEdit,
    pub relay_node: TextEdit,
    pub relay_token: TextEdit,
    pub identity_file: Option<PathBuf>,
}

/// Adding or editing an SSH machine.
pub struct MachineForm {
    pub ssh_alias: Option<String>,
    pub details: bool,
    /// The machine being edited; `None` adds a new one.
    pub id: Option<String>,
    pub fields: [TextEdit; 7],
    pub routes: Vec<RouteDraft>,
    pub route_policy: RoutePolicy,
    pub advanced: bool,
    pub remote_daemon: bool,
    pub share_network: bool,
    pub sync_ssh_config: bool,
    pub ssh_config_exists: bool,
    pub error: Option<String>,
}

/// Editing a work page's definition.
pub struct PageForm {
    pub page_id: String,
    pub fields: [TextEdit; 4],
    pub error: Option<String>,
}

fn executable(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.is_absolute()
            && path.is_file()
            && path
                .metadata()
                .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_absolute() && path.is_file()
    }
}

fn parse_env(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| tr!("form.missingEquals", line = line))?;
        let key = key.trim().trim_start_matches("export ").trim();
        if !is_env_name(key) {
            return Err(tr!("form.invalidEnv", key = key));
        }
        env.insert(key.to_owned(), value.trim().to_owned());
    }
    Ok(env)
}

pub(crate) fn active_machine_form_parts<'a>(
    modal: &'a mut Option<ControlModal>,
    panel: &'a mut Panel,
) -> Option<&'a mut MachineForm> {
    if let Some(ControlModal::Machine(form)) = modal {
        return Some(form);
    }
    if let Panel::Settings(s) = panel {
        return s.servers.editor.as_deref_mut();
    }
    None
}

impl SettingsForm {
    pub(crate) fn return_tab(&self) -> Option<OverviewTab> {
        #[cfg(unix)]
        if self.return_to_inbox {
            return Some(OverviewTab::Inbox);
        }
        self.return_to_overview.as_ref().map(|_| OverviewTab::Graph)
    }
}

impl AppState {
    /// The text field `index` of the open form (a scratch field once it closed).
    pub fn form_field(&mut self, index: usize) -> &mut TextEdit {
        match &mut self.control_modal {
            Some(ControlModal::Import(form)) => return &mut form.input,
            Some(ControlModal::ConnectPicker { query, .. }) => return query,
            Some(ControlModal::Machine(form)) => {
                return form.fields.get_mut(index).unwrap_or(&mut self.scratch);
            }
            None => {}
        }
        match &mut self.panel {
            Panel::Overview {
                inspector: Some(OverviewInspector::Page(form)),
                ..
            } if index < form.fields.len() => &mut form.fields[index],
            Panel::Overview {
                inspector:
                    Some(OverviewInspector::Machine {
                        local_cwd,
                        local_shell,
                        ..
                    }),
                ..
            } => match index {
                0 => local_cwd,
                1 => local_shell,
                _ => &mut self.scratch,
            },
            Panel::Settings(form) => match index {
                0 => &mut form.fields[0],
                1 => &mut form.notify_push.target,
                2 => &mut form.notify_push.keywords,
                3 => &mut form.scroll_lines,
                4 => &mut form.line_height,
                5 => &mut form.scrollback_lines,
                6 => &mut form.word_chars,
                _ => &mut self.scratch,
            },
            _ => &mut self.scratch,
        }
    }

    /// The typed text field for a connection route row in the machine form.
    pub fn route_field(&mut self, row: usize, field: RouteField) -> &mut TextEdit {
        match active_machine_form_parts(&mut self.control_modal, &mut self.panel) {
            Some(form) => match form.routes.get_mut(row) {
                Some(route) if route.is_relay => match field {
                    RouteField::Label => &mut route.label,
                    RouteField::HostOrServer => &mut route.relay_server,
                    RouteField::PortOrNode => &mut route.relay_node,
                    RouteField::JumpOrToken => &mut route.relay_token,
                },
                Some(route) => match field {
                    RouteField::Label => &mut route.label,
                    RouteField::HostOrServer => &mut route.host,
                    RouteField::PortOrNode => &mut route.port,
                    RouteField::JumpOrToken => &mut route.proxy_jump,
                },
                None => &mut self.scratch,
            },
            _ => &mut self.scratch,
        }
    }

    /// Guarantees the opaque full-screen Control Mode surface is mounted before
    /// opening any nested `ControlModal` or Control Mode confirmation dialog.
    pub(crate) fn ensure_control_surface(&mut self) {
        if !self.in_control_mode() {
            self.begin_panel();
            self.control_tab_dir = 0;
            self.panel = Panel::Overview {
                tab: OverviewTab::Graph,
                selected: None,
                last_child: HashMap::new(),
                inspector: None,
            };
        } else {
            let preserve_details = self.net_ui.details_open;
            self.key_picker_id = self.key_picker_id.wrapping_add(1);
            self.clear_transient_overlays();
            self.net_ui.details_open = preserve_details;
            self.renaming = None;
            self.cancel_ime();
            self.focus_requested = false;
        }
    }

    /// Requests keyboard focus back on the Overview graph container (`"quick-switcher"`)
    /// whenever Overview Graph is active without a text-focused workspace inspector or modal.
    pub(crate) fn refocus_overview_graph(&mut self) {
        if self.control_modal.is_none()
            && !self.confirming_removal()
            && self.renaming.is_none()
            && self.tab_renaming.is_none()
            && matches!(
                &self.panel,
                Panel::Overview {
                    tab: OverviewTab::Graph,
                    inspector,
                    ..
                } if !matches!(inspector, Some(OverviewInspector::Page(_)))
            )
        {
            self.focus_form = true;
        }
    }

    pub(crate) fn set_overview_focus_hint(&mut self, hint: crate::app::OverviewFocusHint) {
        self.overview_select_hint = Some(hint);
        if let Panel::Overview { selected, .. } = &mut self.panel {
            *selected = None;
        }
    }

    /// Returns directly from any Control Mode surface (Overview, Files, Settings, or
    /// nested ControlModal) to Work Mode while preserving live Settings persistence
    /// and unsaved-server guards.
    pub fn close_control_plane(&mut self) {
        self.control_modal = None;
        self.server_other_modal = None;
        if matches!(self.panel, Panel::Settings(_))
            && (!self.apply_settings_now() || self.pause_server_exit(ServerExit::Close))
        {
            return;
        }
        self.close_panel();
    }

    pub fn switch_control_tab_index(&mut self, index: usize) {
        #[cfg(unix)]
        match index {
            0 => self.switch_control_tab(OverviewTab::Graph),
            1 => self.switch_control_tab(OverviewTab::Inbox),
            2 => self.switch_to_settings_tab(),
            _ => {}
        }
        #[cfg(not(unix))]
        match index {
            0 => self.switch_control_tab(OverviewTab::Graph),
            1 => self.switch_to_settings_tab(),
            _ => {}
        }
    }

    pub fn cycle_control_tab(&mut self, step: isize) {
        #[cfg(unix)]
        const COUNT: isize = 3;
        #[cfg(not(unix))]
        const COUNT: isize = 2;
        let cur = match &self.panel {
            Panel::Overview {
                tab: OverviewTab::Graph,
                ..
            } => 0isize,
            #[cfg(unix)]
            Panel::Overview {
                tab: OverviewTab::Inbox,
                ..
            } => 1isize,
            Panel::Settings(_) => COUNT - 1,
            _ => return,
        };
        let next = (cur + step).rem_euclid(COUNT) as usize;
        self.switch_control_tab_index(next);
    }

    /// Closes only the nested `ControlModal` layer, returning cleanly to the
    /// underlying Control Mode surface (Overview or Settings) without touching Work Mode.
    pub fn dismiss_control_modal(&mut self) {
        self.key_picker_id = self.key_picker_id.wrapping_add(1);
        self.server_other_modal = None;
        self.confirm_delete = None;
        self.control_modal = None;
        self.focus_form = false;
        self.focus_requested = false;
        self.refocus_overview_graph();
    }

    pub fn close_panel(&mut self) {
        #[cfg(unix)]
        if self.inbox_open() {
            self.inbox.finish_history_visit();
        }
        let was_control_plane = matches!(self.panel, Panel::Overview { .. } | Panel::Settings(_));
        self.key_picker_id = self.key_picker_id.wrapping_add(1);
        self.clear_transient_overlays();
        #[cfg(any(target_os = "macos", test))]
        self.permissions.core.set_panel_open(false);
        self.control_modal = None;
        self.server_other_modal = None;
        self.overview_select_hint = None;
        self.overview_drag = None;
        self.tab_renaming = None;
        self.tab_renaming_handle = false;
        self.panel = Panel::None;
        self.focus_form = false;
        self.focus_requested = true;
        if was_control_plane
            && self.machine_home.is_none()
            && self.switch_flash.is_none()
            && let Some(id) = self.focused_id()
        {
            self.trigger_switch_flash(id);
        }
    }

    pub fn inbox_open(&self) -> bool {
        #[cfg(unix)]
        {
            matches!(
                &self.panel,
                Panel::Overview {
                    tab: OverviewTab::Inbox,
                    ..
                }
            )
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    pub fn connections_open(&self) -> bool {
        matches!(
            &self.panel,
            Panel::Overview {
                tab: OverviewTab::Graph,
                inspector: Some(OverviewInspector::Machine { .. }),
                ..
            }
        )
    }

    pub fn overview_graph_open(&self) -> bool {
        matches!(
            &self.panel,
            Panel::Overview {
                tab: OverviewTab::Graph,
                ..
            }
        )
    }

    pub fn inspected_machine(&self) -> Option<&str> {
        match &self.panel {
            Panel::Overview {
                tab: OverviewTab::Graph,
                inspector: Some(OverviewInspector::Machine { id, .. }),
                ..
            } => Some(id.as_str()),
            _ => None,
        }
    }

    pub fn inspected_page(&self) -> Option<&str> {
        match &self.panel {
            Panel::Overview {
                tab: OverviewTab::Graph,
                inspector: Some(OverviewInspector::Page(form)),
                ..
            } => Some(form.page_id.as_str()),
            _ => None,
        }
    }

    pub(crate) fn confirming_removal(&self) -> bool {
        #[cfg(unix)]
        if self.inbox_open() && self.inbox.confirming() {
            return true;
        }
        matches!(&self.panel,Panel::Settings(f) if f.servers.pending_exit.is_some())
            || self.confirm_delete.is_some()
            || self.closing.is_some()
    }

    /// Requests deletion of the active server or inspected workspace.
    pub(crate) fn request_delete(&mut self) {
        if self.confirm_delete.is_some() {
            return;
        }
        let target = match &self.control_modal {
            Some(ControlModal::Machine(form)) => form.id.clone().map(DeleteTarget::Machine),
            _ => match &self.panel {
                Panel::Overview {
                    inspector: Some(OverviewInspector::Page(form)),
                    ..
                } => Some(DeleteTarget::Page(form.page_id.clone())),
                Panel::Settings(_) => self
                    .active_machine_form()
                    .and_then(|f| f.id.clone())
                    .map(DeleteTarget::Machine),
                _ => None,
            },
        };
        self.confirm_delete = target.filter(|target| target.valid(self));
    }

    pub(crate) fn confirm_removal(&mut self) {
        if let Panel::Settings(form) = &mut self.panel
            && let Some(exit) = form.servers.pending_exit.take()
        {
            match exit {
                ServerExit::Close => self.finish_dismiss_panel(),
                ServerExit::Enter(id) if self.config.machine(&id).is_some() => {
                    self.open_control_tab(OverviewTab::Graph);
                    self.connect_machine(&id);
                }
                ServerExit::Enter(_) => {}
                ServerExit::ControlTab(tab) => self.open_control_tab(tab),
                ServerExit::Attention(request) => {
                    self.finish_attention(request);
                }
            }
            return;
        }
        if let Some(request) = self.closing.take() {
            if request.valid(self) {
                self.close_terminal(request.id);
                if request.from_overview {
                    self.focus_requested = false;
                    self.refocus_overview_graph();
                }
            } else if !self.in_control_mode() {
                self.focus_requested = true;
            } else {
                self.refocus_overview_graph();
            }
            return;
        }
        #[cfg(unix)]
        if self.inbox_open() {
            self.inbox.finish_remove();
            return;
        }
        let Some(target) = self.confirm_delete.take() else {
            return;
        };
        if !target.valid(self) {
            return;
        }
        match target {
            DeleteTarget::Page(id) => {
                if let Panel::Overview { inspector, .. } = &mut self.panel
                    && matches!(inspector, Some(OverviewInspector::Page(form)) if form.page_id == id)
                {
                    *inspector = None;
                }
                self.remove_page_preserving_panel(&id);
                self.refocus_overview_graph();
            }
            DeleteTarget::Machine(id) => self.delete_machine(&id),
            DeleteTarget::KillHost(id) => {
                #[cfg(unix)]
                self.kill_host_tasks(&id);
                #[cfg(not(unix))]
                let _ = id;
                self.refocus_overview_graph();
            }
            DeleteTarget::UninstallRemoteDaemon(id) => {
                #[cfg(unix)]
                self.uninstall_remote_daemon(&id);
                #[cfg(not(unix))]
                let _ = id;
                self.refocus_overview_graph();
            }
        }
    }

    /// Escape unwinds nested confirmations, nested control modals, menus, inspector cards,
    /// and Control Mode sub-views top-down before leaving Control Mode back to Work Mode.
    pub fn back(&mut self) {
        if let Panel::Settings(form) = &mut self.panel
            && form.servers.pending_exit.take().is_some()
        {
            return;
        }
        if self.closing.take().is_some() {
            if !self.in_control_mode() {
                self.focus_requested = true;
            } else {
                self.refocus_overview_graph();
            }
            return;
        }
        if self.confirm_delete.take().is_some() {
            self.refocus_overview_graph();
            return;
        }
        if self.renaming.is_some() {
            self.cancel_rename();
            return;
        }
        if self.tab_renaming.is_some() {
            self.cancel_tab_rename();
            return;
        }
        if let Some(modal) = &mut self.control_modal {
            if let ControlModal::Import(form) = modal
                && form.key_options.take().is_some()
            {
                return;
            }
            self.dismiss_control_modal();
            return;
        }
        if let Panel::Overview { tab, inspector, .. } = &mut self.panel {
            match *tab {
                #[cfg(unix)]
                OverviewTab::Inbox => {
                    if self.inbox.actions.take().is_some() {
                        self.inbox.clear_confirmations();
                        return;
                    }
                    if self.inbox.confirm_remove.take().is_some()
                        || self.inbox.confirm_clear.take().is_some()
                    {
                        return;
                    }
                    if self.inbox.send_draft.is_some() {
                        self.inbox.send_draft = None;
                        return;
                    }
                    if self.inbox.fetch_open {
                        if self.inbox.path_open {
                            self.inbox.path_open = false;
                        } else if self.inbox.search_open {
                            self.inbox.search_open = false;
                            if let Some(b) = &mut self.inbox.browser {
                                b.filter = Default::default();
                            }
                        } else {
                            self.inbox.fetch_open = false;
                        }
                        self.inbox.fetch_error = None;
                        return;
                    }
                    if !self.inbox.selected.is_empty() {
                        self.inbox.clear_selected();
                        return;
                    }
                    if self.inbox.search_open {
                        self.inbox.search_open = false;
                        self.inbox.clear_search();
                        return;
                    }
                    if self.inbox.machine_filter.is_some() {
                        self.inbox.select_machine_filter(None);
                        return;
                    }
                    self.close_panel();
                    return;
                }
                OverviewTab::Graph => {
                    if self.net_ui.forward_form_open {
                        self.net_ui.forward_form_open = false;
                        self.net_ui.forward_error = None;
                        self.refocus_overview_graph();
                        return;
                    }
                    if inspector.take().is_some() {
                        self.net_ui.close_controls();
                        self.refocus_overview_graph();
                        return;
                    }
                    self.close_panel();
                    return;
                }
            }
        }
        if !matches!(self.panel, Panel::None) {
            if self.back_in_servers() {
                return;
            }
            if let Panel::Settings(form) = &mut self.panel
                && form.recording_shortcut.is_some()
            {
                form.recording_shortcut = None;
                form.shortcut_error = None;
                return;
            }
            self.dismiss_panel();
            return;
        }
        self.dismiss_panel();
    }

    fn control_tab_rank(&self) -> Option<i8> {
        match &self.panel {
            Panel::Overview {
                tab: OverviewTab::Graph,
                ..
            } => Some(0),
            #[cfg(unix)]
            Panel::Overview {
                tab: OverviewTab::Inbox,
                ..
            } => Some(1),
            Panel::Settings(_) => Some(2),
            _ => None,
        }
    }

    fn overview_tab_rank(tab: OverviewTab) -> i8 {
        match tab {
            OverviewTab::Graph => 0,
            #[cfg(unix)]
            OverviewTab::Inbox => 1,
        }
    }

    pub(crate) fn open_control_tab(&mut self, tab: OverviewTab) {
        #[cfg(unix)]
        if tab != OverviewTab::Inbox && self.inbox_open() {
            self.inbox.finish_history_visit();
        }
        let prev_rank = self.control_tab_rank();
        let next_rank = Self::overview_tab_rank(tab);
        self.control_tab_dir = prev_rank.map_or(0, |prev| (next_rank - prev).signum());
        self.control_modal = None;
        self.server_other_modal = None;
        self.overview_select_hint = None;
        self.overview_drag = None;
        self.tab_renaming = None;
        self.tab_renaming_handle = false;
        if let Panel::Overview {
            tab: cur,
            inspector,
            ..
        } = &mut self.panel
        {
            *cur = tab;
            if tab != OverviewTab::Graph {
                *inspector = None;
                self.net_ui.close_controls();
            }
            self.focus_form = tab == OverviewTab::Graph;
            return;
        }
        self.begin_panel();
        self.focus_form = tab == OverviewTab::Graph;
        self.panel = Panel::Overview {
            tab,
            selected: None,
            last_child: HashMap::new(),
            inspector: None,
        };
    }

    pub fn switch_control_tab(&mut self, tab: OverviewTab) {
        if matches!(self.panel, Panel::Overview { tab: current, .. } if current == tab) {
            return;
        }
        self.control_modal = None;
        self.server_other_modal = None;
        if matches!(self.panel, Panel::Settings(_)) {
            if !self.apply_settings_now() {
                return;
            }
            if self.pause_server_exit(ServerExit::ControlTab(tab)) {
                return;
            }
        }
        match tab {
            OverviewTab::Graph => self.open_switcher(),
            #[cfg(unix)]
            // Moving between peer tabs keeps the current directory, filter and query.
            // Explicit file commands still choose their own starting location.
            OverviewTab::Inbox => self.open_control_tab(OverviewTab::Inbox),
        }
    }

    pub fn open_switcher(&mut self) {
        self.open_control_tab(OverviewTab::Graph);
    }

    pub fn inspect_machine_in_overview(&mut self, id: &str) {
        let Some(machine) = self.config.machine(id).cloned() else {
            return;
        };
        let is_local = machine.is_local();
        let local_cwd = Box::new(edit(
            machine
                .cwd
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        ));
        let local_shell = Box::new(edit(machine.shell.clone().unwrap_or_default()));
        if !self.overview_graph_open() {
            self.open_control_tab(OverviewTab::Graph);
        }
        if let Panel::Overview { inspector, .. } = &mut self.panel {
            *inspector = Some(OverviewInspector::Machine {
                id: id.to_owned(),
                local_cwd,
                local_shell,
                local_error: None,
            });
        }
        self.set_overview_focus_hint(crate::app::OverviewFocusHint::Machine(id.to_owned()));
        self.net_ui.forward_form_open = false;
        self.net_ui.forward_error = None;
        self.refocus_overview_graph();
        if is_local {
            self.net_ui.close_controls();
        }
        #[cfg(unix)]
        if !is_local && machine.remote_daemon && self.machine_active(id) {
            self.probe_remote_components(id);
        }
    }

    pub fn inspect_page_in_overview(&mut self, page_id: &str) {
        let Some(page) = self.config.page(page_id).cloned() else {
            return;
        };
        let env: Vec<String> = page.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let form = PageForm {
            page_id: page.id.clone(),
            fields: [
                edit(page.display_name(&crate::i18n::APP).to_owned()),
                edit(page.cwd.display().to_string()),
                edit(env.join("\n")),
                edit(page.init.join("\n")),
            ],
            error: None,
        };
        if !self.overview_graph_open() {
            self.open_control_tab(OverviewTab::Graph);
        }
        if let Panel::Overview { inspector, .. } = &mut self.panel {
            *inspector = Some(OverviewInspector::Page(Box::new(form)));
        }
        self.set_overview_focus_hint(crate::app::OverviewFocusHint::Page(page_id.to_owned()));
        self.focus_form = true;
        self.net_ui.close_controls();
    }

    pub fn save_local_machine_inspector(&mut self) -> bool {
        let (cwd_raw, shell_raw) = match &mut self.panel {
            Panel::Overview {
                inspector:
                    Some(OverviewInspector::Machine {
                        id,
                        local_cwd,
                        local_shell,
                        local_error,
                    }),
                ..
            } if self.config.machine(id).is_some_and(Machine::is_local) => {
                *local_error = None;
                (
                    local_cwd.text.trim().to_owned(),
                    local_shell.text.trim().to_owned(),
                )
            }
            _ => return false,
        };
        let next_cwd = if cwd_raw.is_empty() {
            None
        } else {
            let expanded = expand_home(std::path::Path::new(&cwd_raw));
            if !expanded.is_dir() {
                if let Panel::Overview {
                    inspector: Some(OverviewInspector::Machine { local_error, .. }),
                    ..
                } = &mut self.panel
                {
                    *local_error = Some(tr!("form.directory").into());
                }
                return false;
            }
            Some(expanded)
        };
        let next_shell = if shell_raw.is_empty() {
            None
        } else {
            Some(
                expand_home(std::path::Path::new(&shell_raw))
                    .to_string_lossy()
                    .into_owned(),
            )
        };
        if let Some(local) = self.config.machines.iter_mut().find(|m| m.is_local()) {
            local.cwd = next_cwd;
            local.shell = next_shell;
        }
        self.save();
        self.acknowledge(tr!("form.saved"));
        true
    }

    #[cfg(any(test, feature = "tooling"))]
    pub fn machine_tools(&mut self, id: &str) {
        if self.inspected_machine() == Some(id) {
            self.close_panel();
            return;
        }
        self.inspect_machine_in_overview(id);
    }

    pub fn toggle_tools(&mut self) {
        if self.connections_open() {
            self.close_panel();
        } else {
            let machine = self.current_machine_id().to_owned();
            if self.config.machine(&machine).is_some() {
                self.inspect_machine_in_overview(&machine);
            } else if self.overview_graph_open() {
                self.close_panel();
            } else {
                self.open_switcher();
            }
        }
    }

    #[cfg(unix)]
    pub fn machine_files(&mut self, id: &str) {
        self.open_inbox();
        if self.inbox.send_draft.is_some() {
            return;
        }
        self.inbox.fetch_host = Some(id.into());
        self.inbox.fetch_open = true;
        self.browse_remote_dir(id, None);
    }

    #[cfg(unix)]
    pub fn open_files(&mut self) {
        let target = self.current_machine_id().to_owned();
        self.open_inbox();
        if self.inbox.send_draft.is_none()
            && self
                .config
                .machine(&target)
                .is_some_and(|m| !m.is_local() && m.remote_daemon)
            && self.machine_active(&target)
        {
            self.inbox.fetch_host = Some(target.clone());
            self.inbox.fetch_open = true;
            self.browse_remote_dir(&target, None);
        }
    }

    pub fn request_close_from_overview(&mut self, id: usize) {
        if self.closing.is_some() {
            return;
        }
        let Some(session) = self.session(id) else {
            return;
        };
        if !session.alive() {
            self.close_terminal(id);
            return;
        }
        self.closing = CloseRequest::new_from_overview(self, id);
    }

    pub fn dismiss_panel(&mut self) {
        if self.control_modal.is_some() {
            self.dismiss_control_modal();
            return;
        }
        if !self.pause_server_exit(ServerExit::Close) {
            self.finish_dismiss_panel();
        }
    }

    fn finish_dismiss_panel(&mut self) {
        self.server_other_modal = None;
        #[cfg(any(target_os = "macos", test))]
        if matches!(self.panel, Panel::Permissions { .. }) {
            let effects = self.permissions.core.dismiss();
            self.apply_permission_effects_without_close(effects);
        }
        if let Panel::Settings(form) = &mut self.panel
            && let Some(inspected) = form.return_to_overview.take()
        {
            self.focus_form = false;
            self.open_control_tab(OverviewTab::Graph);
            if let Some(host) = inspected
                && self.config.machine(&host).is_some()
            {
                self.inspect_machine_in_overview(&host);
            }
        } else if matches!(&self.panel, Panel::Settings(form) if form.return_to_inbox) {
            self.focus_form = false;
            #[cfg(unix)]
            self.open_control_tab(OverviewTab::Inbox);
        } else {
            self.close_panel();
        }
    }

    pub fn clear_inspected_machine(&mut self) {
        if let Panel::Overview { inspector, .. } = &mut self.panel {
            *inspector = None;
        }
        self.overview_detail_drag = None;
        self.overview_detail_at_limit = false;
        self.overview_drag = None;
        self.net_ui.close_controls();
        self.refocus_overview_graph();
    }

    pub(crate) fn begin_panel(&mut self) {
        self.key_picker_id = self.key_picker_id.wrapping_add(1);
        self.clear_transient_overlays();
        self.close_search();
        self.focus_form = true;
        self.renaming = None;
        self.cancel_ime();
        self.focus_requested = false;
    }

    pub fn submit_form(&mut self) {
        match &self.control_modal {
            Some(ControlModal::Machine(form)) if form.id.is_none() => {
                self.save_and_connect_machine_form();
                return;
            }
            Some(ControlModal::Machine(_)) => {
                self.save_machine_form();
                return;
            }
            Some(ControlModal::Import(_)) => {
                self.import_selected();
                return;
            }
            Some(ControlModal::ConnectPicker { .. }) => return,
            None => {}
        }
        match &self.panel {
            Panel::Overview {
                inspector: Some(OverviewInspector::Page(_)),
                ..
            } => {
                self.save_page_form();
            }
            Panel::Overview {
                inspector: Some(OverviewInspector::Machine { id, .. }),
                ..
            } if self.config.machine(id).is_some_and(Machine::is_local) => {
                self.save_local_machine_inspector();
            }
            Panel::Settings(f) if f.tab == SettingsTab::Servers && f.servers.editor.is_some() => {
                self.save_machine_form();
            }
            Panel::Settings(_) => {
                if self.apply_settings_now() {
                    self.dismiss_panel();
                }
            }
            #[cfg(any(target_os = "macos", test))]
            Panel::Permissions { .. } => self.dismiss_panel(),
            Panel::None
            | Panel::Overview { .. }
            | Panel::CommandMenu { .. }
            | Panel::TerminalMenu(_)
            | Panel::SplitComposer => {}
        }
    }

    pub fn open_inbox(&mut self) {
        #[cfg(unix)]
        {
            self.open_control_tab(OverviewTab::Inbox);
            self.inbox.select(crate::inbox::Filter::All);
            self.inbox.search_open = false;
            self.inbox.select_machine_filter(None);
            self.inbox.fetch_open = false;
            self.inbox.path_open = false;
            self.inbox.fetch_error = None;
            self.inbox.clear_search();
        }
    }

    #[cfg(unix)]
    pub(crate) fn open_file_notifications(&mut self) {
        let counts = self.inbox.notification_summary();
        self.open_inbox();
        // Open the direction responsible for the red badge first.
        if counts.failed_uploads > 0 && counts.failed_downloads == 0 {
            self.inbox.select(crate::inbox::Filter::Sent);
        }
    }

    #[cfg(all(unix, test))]
    pub fn open_inbox_with_filter(&mut self, filter: crate::inbox::Filter) {
        self.open_inbox();
        self.inbox.select(filter);
    }

    pub fn open_settings(&mut self) {
        if self.inbox_open() {
            // Preferences invoked from Files is a round trip to its receive settings.
            self.control_tab_dir = 1;
            self.open_settings_inner(true, None);
        } else if self.in_control_mode() {
            self.switch_to_settings_tab();
        } else {
            self.control_tab_dir = 0;
            self.open_settings_inner(false, None);
        }
    }

    pub fn switch_to_settings_tab(&mut self) {
        if matches!(self.panel, Panel::Settings(_)) {
            return;
        }
        let prev_rank = self.control_tab_rank();
        self.control_tab_dir = prev_rank.map_or(0, |prev| (2 - prev).signum());
        self.control_modal = None;
        self.server_other_modal = None;
        self.overview_select_hint = None;
        self.overview_drag = None;
        self.tab_renaming = None;
        self.tab_renaming_handle = false;
        self.open_settings_inner(false, None);
    }

    pub(crate) fn open_settings_inner(
        &mut self,
        return_to_inbox: bool,
        return_to_overview: Option<Option<String>>,
    ) {
        #[cfg(unix)]
        if self.inbox_open() {
            self.inbox.finish_history_visit();
        }
        self.control_modal = None;
        self.server_other_modal = None;
        self.begin_panel();
        self.focus_form =
            !return_to_inbox && return_to_overview.is_none() && self.window_width >= 680.0;
        self.font_pickers = Default::default();
        self.language_picker = Default::default();
        self.font_catalog.load(self.wake.clone());
        self.panel = Panel::Settings(Box::new(SettingsForm {
            tab: if return_to_inbox {
                SettingsTab::General
            } else {
                SettingsTab::Appearance
            },
            return_to_inbox,
            return_to_overview,
            servers: ServerBrowser::new(&self.config),
            appearance: self.config.appearance.clone(),
            fields: [edit(self.config.font_size.to_string())],
            scroll_lines: edit(self.config.scroll_lines.to_string()),
            line_height: edit(format!("{:.2}", self.config.line_height)),
            scrollback_lines: edit(self.config.scrollback_lines.to_string()),
            word_chars: edit(self.config.word_chars.clone()),
            cursor_shape: self.config.cursor_shape,
            cursor_blink: self.config.cursor_blink,
            scroll_on_input: self.config.scroll_on_input,
            option_as_meta: self.config.option_as_meta,
            link_open_with_modifier: self.config.link_open_with_modifier,
            reduce_motion: self.config.reduce_motion,
            show_tray: self.config.show_tray,
            tab_bar_layout: self.config.tab_bar_layout,
            notify_hud: self.config.notify_hud,
            notify_sound: self.config.notify_sound,
            notify_focused_sound: self.config.notify_focused_sound,
            notify_scope: self.config.notify_scope,
            notify_push: crate::notify::push::PushFormState::from_config(&self.config.notify_push),
            allow_clipboard: self.config.allow_clipboard,
            copy_on_select: self.config.copy_on_select,
            confirm_paste: self.config.confirm_paste,
            auto_receive: self.config.auto_receive,
            download_dir: self.config.download_dir.clone(),
            auto_check_updates: self.config.auto_check_updates,
            debug_log: self.config.debug_log,
            shortcuts: self.config.shortcuts.clone(),
            recording_shortcut: None,
            shortcut_error: None,
            error: None,
            last_text_fields: [
                self.config.font_size.to_string(),
                self.config.notify_push.target.clone(),
                self.config.notify_push.keywords.join(", "),
                self.config.scroll_lines.to_string(),
                format!("{:.2}", self.config.line_height),
                self.config.scrollback_lines.to_string(),
                self.config.word_chars.clone(),
            ],
        }));
    }

    pub fn shortcut_label(&self, action: crate::shortcuts::ShortcutAction) -> String {
        crate::shortcuts::effective_binding(&self.config.shortcuts, action)
            .map(crate::shortcuts::KeyBinding::display)
            .unwrap_or_default()
    }

    pub fn start_shortcut_record(&mut self, action: crate::shortcuts::ShortcutAction) {
        if let Panel::Settings(form) = &mut self.panel {
            form.recording_shortcut = if form.recording_shortcut == Some(action) {
                None
            } else {
                Some(action)
            };
            form.shortcut_error = None;
        }
    }

    pub fn record_shortcut_event(&mut self, event: &rune::KeyEvent) -> bool {
        let Panel::Settings(form) = &mut self.panel else {
            return false;
        };
        let Some(action) = form.recording_shortcut else {
            return false;
        };
        if matches!(event.key, rune::Key::Modifier { .. }) {
            return true;
        }
        if event.key == rune::Key::Escape {
            form.recording_shortcut = None;
            form.shortcut_error = None;
            return true;
        }
        let no_mods = !event.mods.cmd && !event.mods.ctrl && !event.mods.alt && !event.mods.shift;
        if no_mods && matches!(event.key, rune::Key::Backspace | rune::Key::Delete) {
            form.shortcuts.insert(action, None);
            form.recording_shortcut = None;
            form.shortcut_error = None;
            self.apply_settings_now();
            return true;
        }
        let messages = form.appearance.language.messages();
        let Some(binding) = crate::shortcuts::KeyBinding::from_event(event) else {
            form.shortcut_error = Some(tr!(@get messages, "shortcuts.needModifier").to_owned());
            return true;
        };
        match binding.validate() {
            Ok(()) => {}
            Err(crate::shortcuts::BindingError::NeedModifier) => {
                form.shortcut_error = Some(tr!(@get messages, "shortcuts.needModifier").to_owned());
                return true;
            }
            Err(crate::shortcuts::BindingError::ReservedForTerminal) => {
                form.shortcut_error =
                    Some(tr!(@get messages, "shortcuts.reservedTerminal").to_owned());
                return true;
            }
        }
        if let Some(conflict) = crate::shortcuts::find_conflict(&form.shortcuts, action, binding) {
            let name = conflict.label(messages);
            form.shortcut_error = Some(tr!(@get messages, "shortcuts.conflict", action = name));
            return true;
        }
        if binding == action.default_binding() {
            form.shortcuts.remove(&action);
        } else {
            form.shortcuts.insert(action, Some(binding));
        }
        form.recording_shortcut = None;
        form.shortcut_error = None;
        self.apply_settings_now();
        true
    }

    pub fn clear_shortcut(&mut self, action: crate::shortcuts::ShortcutAction) {
        if let Panel::Settings(form) = &mut self.panel {
            form.shortcuts.insert(action, None);
            if form.recording_shortcut == Some(action) {
                form.recording_shortcut = None;
            }
            form.shortcut_error = None;
            self.apply_settings_now();
        }
    }

    pub fn reset_shortcut(&mut self, action: crate::shortcuts::ShortcutAction) {
        if let Panel::Settings(form) = &mut self.panel {
            let messages = form.appearance.language.messages();
            if let Some(conflict) =
                crate::shortcuts::find_conflict(&form.shortcuts, action, action.default_binding())
            {
                let name = conflict.label(messages);
                form.shortcut_error = Some(tr!(@get messages, "shortcuts.conflict", action = name));
                return;
            }
            form.shortcuts.remove(&action);
            if form.recording_shortcut == Some(action) {
                form.recording_shortcut = None;
            }
            form.shortcut_error = None;
            self.apply_settings_now();
        }
    }

    pub fn reset_all_shortcuts(&mut self) {
        if let Panel::Settings(form) = &mut self.panel {
            form.shortcuts.clear();
            form.recording_shortcut = None;
            form.shortcut_error = None;
            self.apply_settings_now();
        }
    }

    pub fn open_update_settings(&mut self) {
        self.open_settings();
        self.focus_form = false;
        if let Panel::Settings(form) = &mut self.panel {
            form.tab = SettingsTab::General;
        }
    }

    pub fn check_for_updates(&mut self) {
        self.updater
            .check_now(true, std::sync::Arc::clone(&self.wake));
    }

    pub fn install_available_update(&mut self) {
        self.updater
            .start_install(std::sync::Arc::clone(&self.wake));
    }

    pub fn open_about(&mut self) {
        self.open_settings();
        self.settings_tab(SettingsTab::About);
    }

    pub fn open_help_settings(&mut self) {
        self.open_settings();
        self.settings_tab(SettingsTab::Help);
    }

    pub fn open_debug_logs(&mut self) {
        if matches!(self.panel, Panel::Settings(_)) {
            self.settings_tab(SettingsTab::Logs);
            return;
        }
        self.open_settings();
        self.settings_tab(SettingsTab::Logs);
    }

    pub fn settings_tab(&mut self, tab: SettingsTab) {
        self.control_tab_dir = 0;
        if self.control_modal.is_some() {
            self.dismiss_control_modal();
        }
        self.key_picker_id = self.key_picker_id.wrapping_add(1);
        if let Panel::Settings(f) = &mut self.panel {
            f.tab = tab;
            f.error = None;
            f.recording_shortcut = None;
            f.shortcut_error = None;
        }
        if tab == SettingsTab::Servers {
            self.ensure_server_editor();
        }
        #[cfg(any(target_os = "macos", test))]
        if tab == SettingsTab::Permissions {
            let effects = self.permissions.core.open_manual();
            self.apply_permission_effects(effects);
        }
        self.focus_form = false;
        self.font_pickers = Default::default();
        self.language_picker = Default::default();
    }

    pub fn open_servers_settings(&mut self) {
        self.open_settings();
        self.settings_tab(SettingsTab::Servers);
    }

    /// Server management connects directly since settings apply live.
    #[cfg(test)]
    pub fn connect_from_settings(&mut self, id: &str) {
        if !self.apply_settings_now() {
            return;
        }
        if self.active_server_changed() && !self.save_machine_form() {
            return;
        }
        self.connect_machine(id);
    }

    /// Immediately persists all valid Settings edits without requiring a Save button.
    pub fn apply_settings_now(&mut self) -> bool {
        let Panel::Settings(form) = &mut self.panel else {
            return false;
        };
        let mut changed = false;
        let mut metrics_changed = false;
        let mut valid = true;
        form.error = None;

        let appearance_changed = self.config.appearance != form.appearance;
        let motion_changed = self.config.reduce_motion != form.reduce_motion;
        if appearance_changed {
            if self.config.appearance.language != form.appearance.language {
                form.appearance.language.apply();
            }
            self.config.appearance.clone_from(&form.appearance);
            changed = true;
        }
        match form.fields[0]
            .text
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| (8.0..=32.0).contains(v))
        {
            Some(size) => {
                if self.config.font_size != size {
                    self.config.font_size = size;
                    changed = true;
                    metrics_changed = true;
                }
            }
            None => {
                form.error = Some(
                    tr!(@get form.appearance.language.messages(), "settings.invalidSize").into(),
                );
                valid = false;
            }
        }
        match form
            .scroll_lines
            .text
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|v| {
                (crate::config::MIN_SCROLL_LINES..=crate::config::MAX_SCROLL_LINES).contains(v)
            }) {
            Some(lines) => {
                if self.config.scroll_lines != lines {
                    self.config.scroll_lines = lines;
                    changed = true;
                }
            }
            None => {
                if form.error.is_none() {
                    form.error = Some(tr!(
                        @get form.appearance.language.messages(),
                        "settings.invalidScrollLines",
                        min = crate::config::MIN_SCROLL_LINES,
                        max = crate::config::MAX_SCROLL_LINES
                    ));
                }
                valid = false;
            }
        }
        match form
            .line_height
            .text
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| {
                v.is_finite()
                    && (crate::config::MIN_LINE_HEIGHT..=crate::config::MAX_LINE_HEIGHT).contains(v)
            }) {
            Some(raw) => {
                let rounded = (raw * 100.0).round() / 100.0;
                if (self.config.line_height - rounded).abs() >= 1e-4 {
                    self.config.line_height = rounded;
                    changed = true;
                    metrics_changed = true;
                }
            }
            None => {
                if form.error.is_none() {
                    form.error = Some(tr!(
                        @get form.appearance.language.messages(),
                        "settings.invalidLineHeight",
                        min = format!("{:.2}", crate::config::MIN_LINE_HEIGHT),
                        max = format!("{:.2}", crate::config::MAX_LINE_HEIGHT)
                    ));
                }
                valid = false;
            }
        }
        match form
            .scrollback_lines
            .text
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|v| {
                (crate::config::MIN_SCROLLBACK_LINES..=crate::config::MAX_SCROLLBACK_LINES)
                    .contains(v)
            }) {
            Some(lines) => {
                if self.config.scrollback_lines != lines {
                    self.config.scrollback_lines = lines;
                    changed = true;
                }
            }
            None => {
                if form.error.is_none() {
                    form.error = Some(tr!(
                        @get form.appearance.language.messages(),
                        "settings.invalidScrollback",
                        min = crate::config::MIN_SCROLLBACK_LINES,
                        max = crate::config::MAX_SCROLLBACK_LINES
                    ));
                }
                valid = false;
            }
        }
        if form.word_chars.text.chars().any(char::is_control) {
            if form.error.is_none() {
                form.error = Some(
                    tr!(@get form.appearance.language.messages(), "settings.invalidWordChars")
                        .into(),
                );
            }
            valid = false;
        } else if self.config.word_chars != form.word_chars.text {
            self.config.word_chars = form.word_chars.text.clone();
            changed = true;
        }
        if self.config.cursor_shape != form.cursor_shape {
            self.config.cursor_shape = form.cursor_shape;
            changed = true;
        }
        if self.config.cursor_blink != form.cursor_blink {
            self.config.cursor_blink = form.cursor_blink;
            changed = true;
        }
        if self.config.scroll_on_input != form.scroll_on_input {
            self.config.scroll_on_input = form.scroll_on_input;
            changed = true;
        }
        if self.config.option_as_meta != form.option_as_meta {
            self.config.option_as_meta = form.option_as_meta;
            changed = true;
        }
        if self.config.link_open_with_modifier != form.link_open_with_modifier {
            self.config.link_open_with_modifier = form.link_open_with_modifier;
            self.link_hover = None;
            self.link_miss = None;
            changed = true;
        }
        if motion_changed {
            self.config.reduce_motion = form.reduce_motion;
            changed = true;
        }
        if self.config.show_tray != form.show_tray {
            self.config.show_tray = form.show_tray;
            changed = true;
        }
        if self.config.tab_bar_layout != form.tab_bar_layout {
            self.config.tab_bar_layout = form.tab_bar_layout;
            self.vertical_tab_drag = None;
            self.vertical_tab_at_limit = false;
            changed = true;
        }
        let mut notify_changed = false;
        if self.config.notify_hud != form.notify_hud {
            self.config.notify_hud = form.notify_hud;
            changed = true;
            notify_changed = true;
        }
        if self.config.notify_sound != form.notify_sound {
            self.config.notify_sound = form.notify_sound;
            changed = true;
            notify_changed = true;
        }
        if self.config.notify_focused_sound != form.notify_focused_sound {
            self.config.notify_focused_sound = form.notify_focused_sound;
            changed = true;
            notify_changed = true;
        }
        if self.config.notify_scope != form.notify_scope {
            self.config.notify_scope = form.notify_scope;
            changed = true;
            notify_changed = true;
        }
        let push_cfg = form.notify_push.to_config();
        if push_cfg.enabled
            && let Err(err) = push_cfg.validate_target()
        {
            if form.error.is_none() {
                form.error = Some(err);
            }
            valid = false;
        } else if self.config.notify_push != push_cfg {
            self.config.notify_push = push_cfg;
            changed = true;
        }
        if self.config.allow_clipboard != form.allow_clipboard {
            self.config.allow_clipboard = form.allow_clipboard;
            changed = true;
        }
        if self.config.copy_on_select != form.copy_on_select {
            self.config.copy_on_select = form.copy_on_select;
            changed = true;
        }
        if self.config.confirm_paste != form.confirm_paste {
            self.config.confirm_paste = form.confirm_paste;
            changed = true;
        }
        if self.config.auto_receive != form.auto_receive {
            self.config.auto_receive = form.auto_receive;
            changed = true;
        }
        if self.config.download_dir != form.download_dir {
            self.config.download_dir = form.download_dir.clone();
            changed = true;
        }
        if self.config.auto_check_updates != form.auto_check_updates {
            self.config.auto_check_updates = form.auto_check_updates;
            changed = true;
        }
        if self.config.debug_log != form.debug_log {
            self.config.debug_log = form.debug_log;
            let enabled = form.debug_log || crate::debug_log::env_debug_active();
            crate::debug_log::set_file_logging(&crate::debug_log::active_logs_dir(), enabled);
            crate::debug_log::log(
                retty_net::diag::LogLevel::Info,
                "settings",
                format!("debug file logging set to {enabled}"),
            );
            changed = true;
        }
        if self.config.shortcuts != form.shortcuts {
            self.config.shortcuts = form.shortcuts.clone();
            changed = true;
        }
        if metrics_changed {
            self.reapply_terminal_metrics();
        }
        if notify_changed {
            self.sync_notify_policy();
        }
        if appearance_changed || motion_changed {
            self.notify_hud.restyle(crate::ui::UiTheme::for_state(self));
        }
        if changed {
            self.save();
        }
        valid
    }

    pub fn save_settings(&mut self) -> bool {
        if !self.apply_settings_now() || self.pause_server_exit(ServerExit::Close) {
            return false;
        }
        self.finish_dismiss_panel();
        true
    }

    pub(crate) fn poll_settings_live(&mut self) -> bool {
        let changed = if let Panel::Settings(form) = &mut self.panel {
            let current = [
                form.fields[0].text.as_str(),
                form.notify_push.target.text.as_str(),
                form.notify_push.keywords.text.as_str(),
                form.scroll_lines.text.as_str(),
                form.line_height.text.as_str(),
                form.scrollback_lines.text.as_str(),
                form.word_chars.text.as_str(),
            ];
            let mut dirty = false;
            for (saved, cur) in form.last_text_fields.iter_mut().zip(current) {
                if saved.as_str() != cur {
                    saved.clear();
                    saved.push_str(cur);
                    dirty = true;
                }
            }
            dirty
        } else {
            false
        };
        if changed {
            self.apply_settings_now();
        }
        changed
    }

    fn begin_control_modal(&mut self) {
        self.ensure_control_surface();
        self.focus_form = true;
    }

    pub fn switch_server_method(&mut self) {
        let current = self.control_modal.take();
        if let Some(prev) = self.server_other_modal.take() {
            self.focus_form = matches!(prev, ControlModal::Machine(_));
            self.control_modal = Some(prev);
        } else if matches!(current, Some(ControlModal::Machine(_))) {
            self.open_import();
        } else {
            self.open_machine_form(None);
        }
        self.server_other_modal = current;
    }

    pub fn open_import(&mut self) {
        self.begin_control_modal();
        self.focus_form = false;
        let mut form = ImportForm::default();
        form.load(home_dir().join(".ssh"), self.wake.clone());
        self.control_modal = Some(ControlModal::Import(Box::new(form)));
    }

    pub fn import_selected(&mut self) {
        let Some(ControlModal::Import(form)) = &mut self.control_modal else {
            return;
        };
        if form.previewed != form.input.text {
            form.parse(&self.config);
            return;
        }
        if form.pending.is_some() {
            return;
        }
        let count = form.rows.iter().filter(|row| row.selected).count();
        if count == 0 {
            form.summary = tr!("import.none").into();
            return;
        }
        if !form.prepare() {
            return;
        }
        let first = form
            .rows
            .iter()
            .find(|r| r.selected)
            .map(|r| r.machine.id.clone());
        for row in form.rows.drain(..).filter(|row| row.selected) {
            let mut machine = row.machine;
            machine.remote_daemon = cfg!(unix) && !form.direct;
            self.config.upsert_machine(machine);
        }
        self.dismiss_control_modal();
        if let Some(id) = first {
            self.reveal_saved_server(&id);
        }
        self.acknowledge(plural!("import.done", count));
        self.save();
    }

    // ---- machines ------------------------------------------------------------------------

    pub fn open_machine_form(&mut self, id: Option<&str>) {
        let form = Self::make_machine_form(id.and_then(|id| self.config.machine(id)).cloned());
        self.begin_control_modal();
        self.control_modal = Some(ControlModal::Machine(Box::new(form)));
    }

    fn make_machine_form(machine: Option<Machine>) -> MachineForm {
        match machine {
            Some(m) => MachineForm {
                ssh_alias: m.ssh_alias.clone(),
                details: false,
                id: Some(m.id.clone()),
                fields: [
                    edit(m.display_name(&crate::i18n::APP).to_owned()),
                    edit(m.host.clone().unwrap_or_default()),
                    edit(m.user.clone().unwrap_or_default()),
                    edit(m.port.map(|port| port.to_string()).unwrap_or_default()),
                    edit(
                        m.identity_file
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default(),
                    ),
                    edit(
                        m.cwd
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default(),
                    ),
                    edit(m.shell.clone().unwrap_or_default()),
                ],
                routes: if m.is_local() {
                    Vec::new()
                } else {
                    let raw_routes: Vec<Route> = if m.unified_routes && !m.routes.is_empty() {
                        m.routes.clone()
                    } else {
                        let mut list = Vec::with_capacity(1 + m.routes.len());
                        if let Some(host) = m.host.as_ref().filter(|h| !h.is_empty()) {
                            list.push(Route {
                                id: crate::config::PRIMARY_ROUTE_ID.to_owned(),
                                label: String::new(),
                                host: host.clone(),
                                user: None,
                                port: None,
                                identity_file: None,
                                proxy_jump: m.proxy_jump.clone(),
                                relay: m.relay.clone(),
                            });
                        }
                        list.extend(m.routes.iter().cloned());
                        list
                    };
                    raw_routes
                        .into_iter()
                        .map(|route| {
                            let relay = route.relay.as_ref();
                            RouteDraft {
                                id: route.id,
                                is_relay: relay.is_some(),
                                jump_machine_id: relay.and_then(|r| r.jump_machine_id.clone()),
                                label: edit(route.label),
                                host: edit(match &route.user {
                                    Some(user) if route.host.contains(':') => {
                                        format!("{user}@[{}]", route.host)
                                    }
                                    Some(user) => format!("{user}@{}", route.host),
                                    None => route.host,
                                }),
                                port: edit(route.port.map(|p| p.to_string()).unwrap_or_default()),
                                proxy_jump: edit(route.proxy_jump.unwrap_or_default()),
                                relay_server: edit(
                                    relay.map(|r| r.server.clone()).unwrap_or_default(),
                                ),
                                relay_node: edit(relay.map(|r| r.node.clone()).unwrap_or_default()),
                                relay_token: edit(
                                    relay.map(|r| r.token.clone()).unwrap_or_default(),
                                ),
                                identity_file: route.identity_file,
                            }
                        })
                        .collect()
                },
                route_policy: m.route_policy,
                advanced: true,
                remote_daemon: m.remote_daemon,
                share_network: m.share_network,
                sync_ssh_config: false,
                ssh_config_exists: false,
                error: None,
            },
            None => MachineForm {
                ssh_alias: None,
                details: false,
                id: None,
                fields: std::array::from_fn(|_| edit("")),
                routes: Vec::new(),
                route_policy: RoutePolicy::Priority,
                advanced: false,
                remote_daemon: cfg!(unix),
                share_network: false,
                sync_ssh_config: false,
                ssh_config_exists: false,
                error: None,
            },
        }
    }

    pub fn add_machine_route(&mut self) {
        if let Some(form) = self.active_machine_form_mut() {
            if form.routes.len() >= 8 {
                return;
            }
            form.routes.push(RouteDraft {
                id: unique_id("route"),
                is_relay: false,
                jump_machine_id: None,
                label: edit(""),
                host: edit(""),
                port: edit(""),
                proxy_jump: edit(""),
                relay_server: edit(""),
                relay_node: edit(""),
                relay_token: edit(""),
                identity_file: None,
            });
            form.advanced = true;
            form.error = None;
        }
    }

    /// Other configured SSH machines eligible to serve as a Jump/Relay Server.
    pub fn jump_candidates(&self, exclude_id: Option<&str>) -> Vec<(String, String)> {
        self.config
            .machines
            .iter()
            .filter(|m| !m.is_local() && Some(m.id.as_str()) != exclude_id)
            .map(|m| (m.id.clone(), m.name.clone()))
            .collect()
    }

    fn resolve_jump_relay(&self, jump_id: &str) -> Option<(String, String, String)> {
        let jump = self.config.machine(jump_id)?;
        let raw_host = jump.host.as_deref()?.trim();
        if raw_host.is_empty() {
            return None;
        }
        let server = retty_net::relay::normalize_server_addr(raw_host)?;
        let token = jump
            .relay_token
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(retty_net::relay::generate_token);
        Some((jump.name.clone(), server, token))
    }

    pub fn add_machine_relay_route(&mut self) {
        let exclude = match self.active_machine_form() {
            Some(form) => form.id.clone(),
            _ => return,
        };
        let default_jump = self
            .jump_candidates(exclude.as_deref())
            .into_iter()
            .next()
            .map(|(id, _)| id);
        let jump_info = default_jump
            .as_deref()
            .and_then(|id| self.resolve_jump_relay(id));

        if let Some(form) = self.active_machine_form_mut() {
            if form.routes.len() >= 8 {
                return;
            }
            let seed = if !form.fields[0].text.trim().is_empty() {
                form.fields[0].text.trim()
            } else {
                form.fields[1].text.trim()
            };
            let slug: String = seed
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .collect();
            let node = slug.trim_matches('-').to_owned();
            let node = if retty_net::relay::valid_node_id(&node) {
                node
            } else {
                "node".to_owned()
            };
            let (jump_machine_id, label, server, token) =
                if let (Some(jid), Some((jname, s, t))) = (default_jump, jump_info) {
                    (Some(jid), jname, s, t)
                } else {
                    let existing_server = form
                        .routes
                        .iter()
                        .find_map(|r| {
                            let s = r.relay_server.text.trim();
                            (r.is_relay && !s.is_empty()).then(|| s.to_owned())
                        })
                        .unwrap_or_default();
                    let existing_token = form
                        .routes
                        .iter()
                        .find_map(|r| {
                            let t = r.relay_token.text.trim();
                            (r.is_relay && !t.is_empty()).then(|| t.to_owned())
                        })
                        .unwrap_or_else(retty_net::relay::generate_token);
                    (
                        None,
                        tr!("route.relay").to_owned(),
                        existing_server,
                        existing_token,
                    )
                };
            form.routes.push(RouteDraft {
                id: unique_id("route"),
                is_relay: true,
                jump_machine_id,
                label: edit(label),
                host: edit(""),
                port: edit(""),
                proxy_jump: edit(""),
                relay_server: edit(server),
                relay_node: edit(node),
                relay_token: edit(token),
                identity_file: None,
            });
            form.advanced = true;
            form.error = None;
        }
    }

    /// Cycles a relay route between configured Jump Servers and Custom Relay mode.
    pub fn cycle_relay_jump_machine(&mut self, index: usize) {
        let (exclude, current) = match self.active_machine_form() {
            Some(form) => match form.routes.get(index) {
                Some(route) if route.is_relay => (form.id.clone(), route.jump_machine_id.clone()),
                _ => return,
            },
            _ => return,
        };
        let candidates = self.jump_candidates(exclude.as_deref());
        let next_id = match current.as_deref() {
            None => candidates.first().map(|(id, _)| id.clone()),
            Some(cur) => match candidates.iter().position(|(id, _)| id == cur) {
                Some(pos) if pos + 1 < candidates.len() => Some(candidates[pos + 1].0.clone()),
                _ => None,
            },
        };
        let jump_info = next_id
            .as_deref()
            .and_then(|id| self.resolve_jump_relay(id));
        if let Some(form) = self.active_machine_form_mut()
            && let Some(route) = form.routes.get_mut(index)
        {
            if let (Some(jid), Some((jname, server, token))) = (next_id, jump_info) {
                route.jump_machine_id = Some(jid);
                route.label = edit(jname);
                route.relay_server = edit(server);
                route.relay_token = edit(token);
            } else {
                route.jump_machine_id = None;
                if route.label.text.trim().is_empty() {
                    route.label = edit(tr!("route.relay"));
                }
            }
            form.error = None;
        }
    }

    pub fn regenerate_relay_token(&mut self, index: usize) {
        if let Some(form) = self.active_machine_form_mut()
            && let Some(route) = form.routes.get_mut(index)
            && route.is_relay
        {
            route.relay_token = edit(retty_net::relay::generate_token());
            form.error = None;
        }
    }

    pub fn copy_relay_command(&mut self, index: usize, tx: &mut rune::Tx) {
        let Some(form) = self.active_machine_form_mut() else {
            return;
        };
        let Some(route) = form.routes.get(index) else {
            return;
        };
        let server = route.relay_server.text.trim();
        let node = route.relay_node.text.trim();
        let token = route.relay_token.text.trim();
        if !retty_net::relay::valid_server_addr(server)
            || !retty_net::relay::valid_node_id(node)
            || token.is_empty()
        {
            form.error = Some(tr!("machine.relayNeedFields").into());
            return;
        }
        form.error = None;
        let cmd = retty_net::relay::agent_command(server, node, token);
        tx.copy(cmd);
        self.acknowledge(tr!("machine.relayCopied"));
    }

    pub fn remove_machine_route(&mut self, index: usize) {
        if let Some(form) = self.active_machine_form_mut()
            && index < form.routes.len()
            && (form.id.is_none() || form.routes.len() > 1)
        {
            form.routes.remove(index);
            form.error = None;
        }
    }

    pub fn move_machine_route(&mut self, index: usize, delta: isize) {
        if let Some(form) = self.active_machine_form_mut() {
            let target = index as isize + delta;
            if target >= 0 && (target as usize) < form.routes.len() {
                form.routes.swap(index, target as usize);
            }
        }
    }

    pub fn set_machine_route_policy(&mut self, policy: RoutePolicy) {
        if let Some(form) = self.active_machine_form_mut() {
            form.route_policy = policy;
        }
    }

    pub fn toggle_machine_route_policy(&mut self, host: &str) {
        if let Some(machine) = self.config.machines.iter_mut().find(|m| m.id == host) {
            machine.route_policy = match machine.route_policy {
                RoutePolicy::Priority => RoutePolicy::Fastest,
                RoutePolicy::Fastest => RoutePolicy::Priority,
            };
            self.save();
        }
    }

    pub fn toggle_form_share(&mut self) {
        if let Some(form) = self.active_machine_form_mut() {
            form.share_network = !form.share_network;
        }
    }

    /// Validates and saves the machine form. Returns whether it was saved.
    pub fn save_machine_form(&mut self) -> bool {
        let inline = self.control_modal.is_none() && matches!(self.panel, Panel::Settings(_));
        let Some(form) = active_machine_form_parts(&mut self.control_modal, &mut self.panel) else {
            return false;
        };
        let value = |i: usize| form.fields[i].text.trim().to_owned();
        let existing = form
            .id
            .as_deref()
            .and_then(|id| self.config.machine(id))
            .cloned();
        let is_local = existing.as_ref().is_some_and(Machine::is_local);
        let is_new_remote = !is_local && form.id.is_none();
        let raw_quick_host = value(1);
        if is_new_remote && raw_quick_host.is_empty() && form.routes.is_empty() {
            form.error = Some(tr!("form.hostRequired").into());
            return false;
        }
        let address = if is_new_remote && !raw_quick_host.is_empty() {
            let Some(address) = crate::import::parse_address(&raw_quick_host) else {
                form.error = Some(tr!("machine.badCommand").into());
                return false;
            };
            Some(address)
        } else {
            None
        };
        let quick_host = address
            .as_ref()
            .and_then(|m| m.host.clone())
            .unwrap_or_else(|| raw_quick_host.clone());
        if !is_local && !value(2).is_empty() && !valid_user(&value(2)) {
            form.error = Some(tr!("form.separate").into());
            return false;
        }
        if is_new_remote && !raw_quick_host.is_empty() && !valid_host(&quick_host) {
            form.error = Some(tr!("form.separate").into());
            return false;
        }
        if is_local && value(0).is_empty() {
            form.error = Some(tr!("form.nameRequired").into());
            return false;
        }
        let port = match value(3) {
            text if text.is_empty() => None,
            text => match text.parse::<u16>() {
                Ok(port) if port > 0 => Some(port),
                _ => {
                    form.error = Some(tr!("form.portRange").into());
                    return false;
                }
            },
        };
        if let Some(parsed) = &address
            && (parsed
                .user
                .as_ref()
                .is_some_and(|u| !value(2).is_empty() && *u != value(2))
                || (port.is_some() && parsed.port.is_some() && parsed.port != port))
        {
            form.error = Some(tr!("machine.conflict").into());
            form.advanced = true;
            return false;
        }
        let sync_ssh_config = !is_local && form.sync_ssh_config;
        let optional = |text: String| (!text.is_empty()).then_some(text);
        let mut parsed_routes = Vec::new();
        if !is_local {
            if is_new_remote && !raw_quick_host.is_empty() {
                parsed_routes.push(Route {
                    id: crate::config::PRIMARY_ROUTE_ID.to_owned(),
                    label: String::new(),
                    host: quick_host.clone(),
                    // The quick address seeds the server defaults below. Only
                    // values entered on a channel should override later edits.
                    user: None,
                    port: None,
                    identity_file: None,
                    proxy_jump: None,
                    relay: None,
                });
            }
            for draft in &form.routes {
                let raw_label = draft.label.text.trim();
                if draft.is_relay {
                    let raw_server = draft.relay_server.text.trim();
                    let raw_node = draft.relay_node.text.trim();
                    let raw_token = draft.relay_token.text.trim();
                    if raw_server.is_empty() && raw_node.is_empty() && raw_token.is_empty() {
                        continue;
                    }
                    let Some(normalized_server) =
                        retty_net::relay::normalize_server_addr(raw_server)
                            .filter(|s| retty_net::relay::valid_server_addr(s))
                    else {
                        form.error = Some(tr!("machine.relayBadServer", server = raw_server));
                        form.advanced = true;
                        return false;
                    };
                    if !retty_net::relay::valid_node_id(raw_node) {
                        form.error = Some(tr!("machine.relayBadNode", node = raw_node));
                        form.advanced = true;
                        return false;
                    }
                    if raw_token.is_empty() {
                        form.error = Some(tr!("machine.relayTokenRequired").into());
                        form.advanced = true;
                        return false;
                    }
                    parsed_routes.push(Route {
                        id: draft.id.clone(),
                        label: raw_label.to_owned(),
                        host: String::new(),
                        user: None,
                        port: None,
                        identity_file: draft.identity_file.clone(),
                        proxy_jump: None,
                        relay: Some(crate::config::RelayRoute {
                            jump_machine_id: draft.jump_machine_id.clone(),
                            server: normalized_server,
                            node: raw_node.to_owned(),
                            token: raw_token.to_owned(),
                        }),
                    });
                    continue;
                }
                let raw_host = draft.host.text.trim();
                let raw_port = draft.port.text.trim();
                let raw_jump = draft.proxy_jump.text.trim();
                if raw_host.is_empty()
                    && raw_label.is_empty()
                    && raw_port.is_empty()
                    && raw_jump.is_empty()
                {
                    continue;
                }
                if let Some((server, node, token)) = retty_net::relay::parse_relay_uri(raw_host) {
                    parsed_routes.push(Route {
                        id: draft.id.clone(),
                        label: if raw_label.is_empty() {
                            tr!("route.relay").into()
                        } else {
                            raw_label.to_owned()
                        },
                        host: String::new(),
                        user: None,
                        port: None,
                        identity_file: draft.identity_file.clone(),
                        proxy_jump: None,
                        relay: Some(crate::config::RelayRoute {
                            jump_machine_id: None,
                            server,
                            node,
                            token,
                        }),
                    });
                    continue;
                }
                let Some(parsed) = crate::import::parse_address(raw_host) else {
                    form.error = Some(tr!("machine.routeBadHost", host = raw_host));
                    form.advanced = true;
                    return false;
                };
                let Some(route_host) = parsed.host.filter(|h| valid_host(h)) else {
                    form.error = Some(tr!("machine.routeBadHost", host = raw_host));
                    form.advanced = true;
                    return false;
                };
                let explicit_port = match raw_port {
                    "" => None,
                    text => match text.parse::<u16>() {
                        Ok(p) if p > 0 => Some(p),
                        _ => {
                            form.error = Some(tr!("machine.routeBadPort").into());
                            form.advanced = true;
                            return false;
                        }
                    },
                };
                if explicit_port.is_some() && parsed.port.is_some() && explicit_port != parsed.port
                {
                    form.error = Some(tr!("machine.conflict").into());
                    form.advanced = true;
                    return false;
                }
                let proxy_jump = if raw_jump.is_empty() {
                    None
                } else if valid_proxy_jump(raw_jump) {
                    Some(raw_jump.to_owned())
                } else {
                    form.error = Some(tr!("machine.routeBadJump", jump = raw_jump));
                    form.advanced = true;
                    return false;
                };
                parsed_routes.push(Route {
                    id: draft.id.clone(),
                    label: raw_label.to_owned(),
                    host: route_host,
                    user: parsed.user,
                    port: explicit_port.or(parsed.port),
                    identity_file: draft.identity_file.clone(),
                    proxy_jump,
                    relay: None,
                });
            }
            if parsed_routes.is_empty() {
                form.error = Some(tr!("machine.routeRequired").into());
                form.advanced = true;
                return false;
            }
        }
        let primary_host = parsed_routes
            .iter()
            .find_map(|r| (!r.host.trim().is_empty()).then(|| r.host.clone()))
            .or_else(|| {
                parsed_routes
                    .iter()
                    .find_map(|r| r.relay.as_ref().map(|rel| rel.node.clone()))
            })
            .unwrap_or_else(|| quick_host.clone());
        let name = match value(0) {
            name if name.is_empty() => primary_host.clone(),
            name => name,
        };
        let mut machine = existing.unwrap_or_else(|| Machine::ssh(&name, &primary_host));
        if machine.display_name(&crate::i18n::APP) != name {
            machine.name = name;
            if is_local {
                machine.default_name = Some(false);
            }
        }
        if !is_local {
            let first = parsed_routes.first();
            machine.host = Some(primary_host);
            machine.user =
                optional(value(2)).or_else(|| address.as_ref().and_then(|m| m.user.clone()));
            machine.port = port.or_else(|| address.as_ref().and_then(|m| m.port));
            machine.identity_file = if let Some(raw) = optional(value(4)) {
                let Some(path) = crate::import::identity_path(&raw) else {
                    form.error = Some(tr!("machine.badKey").into());
                    return false;
                };
                Some(path)
            } else {
                None
            };
            machine.proxy_jump = first.and_then(|r| r.proxy_jump.clone());
            machine.relay = first.and_then(|r| r.relay.clone());
            machine.routes = parsed_routes;
            machine.unified_routes = true;
            machine.route_policy = form.route_policy;
            machine.remote_daemon = form.remote_daemon;
            machine.share_network = form.share_network;
        }
        machine.cwd = optional(value(5)).map(PathBuf::from);
        if is_local {
            machine.shell = optional(value(6)).map(|s| {
                expand_home(std::path::Path::new(&s))
                    .to_string_lossy()
                    .into_owned()
            });
            machine.cwd = machine.cwd.map(|p| expand_home(&p));
        }
        let id = machine.id.clone();
        let changed_endpoint = self.config.machine(&id).is_some_and(|old| {
            !is_local
                && (old.remote_daemon != machine.remote_daemon
                    || (!machine.remote_daemon && old.control_path() != machine.control_path()))
        });
        let retry: Vec<_> = self
            .sessions
            .iter()
            .filter(|session| {
                self.config
                    .page(&session.page_id)
                    .is_some_and(|p| p.machine_id == id)
            })
            .map(|session| session.id)
            .collect();
        if changed_endpoint
            && self.sessions.iter().any(|s| {
                retry.contains(&s.id)
                    && (s.alive()
                        || s.daemon_id().is_some()
                        || matches!(s.status(), crate::terminal::SessionStatus::Connecting(_)))
            })
        {
            form.error = Some(tr!("form.inUse").into());
            return false;
        }
        if is_local && machine.cwd.as_ref().is_some_and(|p| !p.is_dir()) {
            form.error = Some(tr!("form.defaultDirectory").into());
            return false;
        }
        if is_local
            && machine
                .shell
                .as_ref()
                .is_some_and(|s| !executable(std::path::Path::new(s)))
        {
            form.error = Some(tr!("form.executable").into());
            return false;
        }
        #[cfg(unix)]
        let share_changed = self
            .config
            .machine(&id)
            .is_some_and(|m| m.share_network != machine.share_network);
        #[cfg(unix)]
        if share_changed {
            self.retry_share(&id);
            if machine.remote_daemon {
                self.hosts.share(&machine, self.wake.clone());
            }
        }
        let jump_provisions: Vec<(String, crate::config::RelayRoute)> = machine
            .routes
            .iter()
            .filter_map(|route| {
                let relay = route.relay.as_ref()?;
                let jump_id = relay.jump_machine_id.clone()?;
                Some((jump_id, relay.clone()))
            })
            .collect();
        for (jump_id, relay) in &jump_provisions {
            if let Some(jump) = self.config.machines.iter_mut().find(|m| m.id == *jump_id)
                && jump.relay_token.is_none()
            {
                jump.relay_token = Some(relay.token.clone());
            }
        }
        let machine_for_sync = sync_ssh_config.then(|| machine.clone());
        self.config.upsert_machine(machine);
        #[cfg(unix)]
        if share_changed {
            self.on_network_setting_changed(&id);
        }
        if changed_endpoint {
            #[cfg(unix)]
            self.detach_host(&id);
            for tab in retry {
                self.close_terminal(tab);
            }
        }
        if !inline {
            self.dismiss_control_modal();
        }
        self.reveal_saved_server(&id);
        self.save();
        if let Some(synced) = machine_for_sync {
            self.sync_machine_to_ssh_config(&synced);
        }
        #[cfg(unix)]
        if !cfg!(test) || std::env::var_os("RETTY_TEST_SSH_CONFIG").is_some() {
            for (jump_id, relay) in jump_provisions {
                self.provision_jump_relay(&id, &jump_id, &relay);
            }
        }
        true
    }

    fn effective_ssh_dir(&self) -> PathBuf {
        #[cfg(test)]
        if let Some(dir) = &self.ssh_config_dir_override {
            return dir.clone();
        }
        crate::ssh_config::ssh_dir()
    }

    pub fn toggle_sync_ssh_config(&mut self) {
        let default_key = self.config.default_identity_file.clone();
        let ssh_dir = self.effective_ssh_dir();
        let Some(form) = self.active_machine_form_mut() else {
            return;
        };
        form.sync_ssh_config = !form.sync_ssh_config;
        form.ssh_config_exists = if form.sync_ssh_config {
            crate::ssh_config::machine_from_form(form, default_key.as_deref())
                .ok()
                .and_then(|m| crate::ssh_config::SshConfigEntry::from_machine(&m))
                .is_some_and(|entry| {
                    crate::ssh_config::ssh_config_has_alias_on_disk(&ssh_dir, &entry.alias)
                })
        } else {
            false
        };
    }

    fn sync_machine_to_ssh_config(&mut self, machine: &Machine) {
        let Some(entry) = crate::ssh_config::SshConfigEntry::from_machine(machine) else {
            self.warn(tr!("servers.syncSshConfigRelayUnsupported"));
            return;
        };
        match crate::ssh_config::write_ssh_config_entry(&self.effective_ssh_dir(), &entry) {
            Ok(crate::ssh_config::UpsertOutcome::Added) => {
                self.acknowledge(tr!("servers.syncSshConfigAdded", alias = entry.alias));
            }
            Ok(crate::ssh_config::UpsertOutcome::Updated) => {
                self.acknowledge(tr!("servers.syncSshConfigUpdated", alias = entry.alias));
            }
            Err(error) => {
                self.warn(tr!("servers.syncSshConfigFailed", error = error));
            }
        }
    }

    /// Removes a remote machine, its pages and their terminals.
    pub fn delete_machine(&mut self, id: &str) {
        if self.config.machine(id).is_none_or(Machine::is_local) {
            return;
        }
        let pages: Vec<String> = self
            .config
            .pages_of(id)
            .map(|page| page.id.clone())
            .collect();
        for page in &pages {
            for terminal in self.page_sessions(page) {
                self.close_terminal(terminal);
            }
            self.pages.remove(page);
        }
        #[cfg(unix)]
        self.detach_host(id);
        self.opened_machines.remove(id);
        self.net_ui.invalidate_host(id);
        self.config.remove_machine(id);
        self.forwards.close_machine(id);
        if self.machine_home.as_deref() == Some(id) {
            self.machine_home = None;
        }
        if let Panel::Overview { inspector, .. } = &mut self.panel {
            let clear = match inspector {
                Some(OverviewInspector::Machine { id: mid, .. }) => mid == id,
                Some(OverviewInspector::Page(form)) => pages.contains(&form.page_id),
                None => false,
            };
            if clear {
                *inspector = None;
                self.net_ui.close_controls();
                self.refocus_overview_graph();
            }
        }
        if matches!(self.control_modal, Some(ControlModal::Machine(_))) {
            self.dismiss_control_modal();
        }
        if let Panel::Settings(form) = &mut self.panel {
            form.servers.editor = None;
            form.servers.drafts.remove(id);
            form.servers.query = Default::default();
            self.ensure_server_editor();
            self.focus_requested = false;
        }
        self.save();
    }

    /// Turns network sharing on or off for a machine. Applies to terminals opened afterwards.
    #[cfg(unix)]
    pub fn toggle_share(&mut self, machine_id: &str) {
        let Some(machine) = self.config.machine(machine_id) else {
            return;
        };
        let next = !machine.share_network;
        self.set_machine_share_network(machine_id, next);
    }

    // ---- pages ---------------------------------------------------------------------------

    pub fn create_workspace(&mut self) {
        let host = self.current_machine_id().to_owned();
        self.create_workspace_on(&host);
    }

    /// Immediately creates a new default-named workspace on `host` in place without
    /// opening a modal or altering Work Mode's `(active_page_id, focused_terminal)`.
    pub fn create_workspace_on(&mut self, host: &str) {
        let Some(machine) = self.config.machine(host).cloned() else {
            return;
        };
        let lang = self.config.appearance.language.messages();
        let existing_names: std::collections::HashSet<String> = self
            .config
            .pages_of(host)
            .map(|p| p.display_name(lang).to_owned())
            .collect();
        let mut idx = self.config.pages_of(host).count().max(1);
        let name = loop {
            let candidate = tr!(@get lang, "workspace.defaultName", index = idx);
            if !existing_names.contains(&candidate) {
                break candidate;
            }
            idx += 1;
        };
        let mut page = crate::config::WorkPage::new(&name, &machine);
        page.default_name = Some(false);
        let new_page_id = page.id.clone();
        self.config.pages.push(page);
        self.collapsed.remove(host);
        if self.overview_graph_open() {
            self.set_overview_focus_hint(crate::app::OverviewFocusHint::Page(new_page_id));
            self.refocus_overview_graph();
        }
        self.save();
    }

    /// Silently adds a new terminal inside `page_id` while remaining in Control Mode.
    /// Never changes Work Mode's `active_page_id` or steals focus from an existing terminal.
    pub fn add_terminal_in_page(&mut self, page_id: &str) {
        if self.config.page(page_id).is_none() {
            return;
        }
        match self.spawn_terminal(page_id, self.grid[0], crate::app::StartDirectory::Page) {
            Ok(id) => {
                let view = self.pages.entry(page_id.to_owned()).or_default();
                view.tabs.push(id);
                if view.active.is_none() {
                    view.active = Some(id);
                }
                if self.overview_graph_open() {
                    self.set_overview_focus_hint(crate::app::OverviewFocusHint::Session(id));
                    self.refocus_overview_graph();
                }
                self.notice = None;
                self.save();
            }
            Err(error) => self.warn(error),
        }
    }

    pub fn connect_offline_machine(&mut self, host: &str) {
        if self.config.machine(host).is_none_or(Machine::is_local) {
            return;
        }
        self.connect_machine(host);
    }

    #[cfg(test)]
    pub fn open_page_settings(&mut self, page_id: &str) {
        self.inspect_page_in_overview(page_id);
    }

    pub fn save_page_form(&mut self) -> bool {
        let Panel::Overview {
            inspector: Some(OverviewInspector::Page(form)),
            ..
        } = &mut self.panel
        else {
            return false;
        };
        let env = match parse_env(&form.fields[2].text) {
            Ok(env) => env,
            Err(error) => {
                form.error = Some(error);
                return false;
            }
        };
        let name = form.fields[0].text.trim().to_owned();
        if name.is_empty() {
            form.error = Some(tr!("form.nameRequired").into());
            return false;
        }
        let cwd_text = form.fields[1].text.trim().to_owned();
        let page_id = form.page_id.clone();
        let Some(machine) = self
            .config
            .page(&page_id)
            .and_then(|p| self.config.machine(&p.machine_id))
            .cloned()
        else {
            form.error = Some(tr!("machine.missing").into());
            return false;
        };
        let cwd = if cwd_text.is_empty() {
            machine.default_cwd()
        } else if machine.is_local() {
            let path = expand_home(std::path::Path::new(&cwd_text));
            if !path.is_dir() {
                form.error = Some(tr!("form.directory").into());
                return false;
            }
            path
        } else {
            PathBuf::from(cwd_text)
        };
        let init: Vec<String> = form.fields[3]
            .text
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.trim().is_empty())
            .map(str::to_owned)
            .collect();
        form.error = None;
        if let Some(page) = self.config.pages.iter_mut().find(|page| page.id == page_id) {
            page.set_name(name);
            page.cwd = cwd;
            page.env = env;
            page.init = init;
        }
        // Stay inside Control Mode and preserve Work Mode's `(active_page_id, focused_terminal)`.
        self.save();
        self.acknowledge(tr!("form.saved"));
        true
    }

    pub fn rename_field(&mut self) -> &mut TextEdit {
        match &mut self.renaming {
            Some((_, field)) => field,
            None => &mut self.scratch,
        }
    }

    pub fn commit_rename(&mut self) {
        if let Some((page_id, field)) = self.renaming.take()
            && self.config.rename_page(&page_id, &field.text)
        {
            self.save();
        }
        if self.overview_graph_open() {
            self.refocus_overview_graph();
        } else {
            self.focus_requested = true;
        }
    }

    pub fn cancel_rename(&mut self) {
        self.renaming = None;
        if self.overview_graph_open() {
            self.refocus_overview_graph();
        } else {
            self.focus_requested = true;
        }
    }

    // ---- terminals -----------------------------------------------------------------------

    /// Starts a fresh terminal in place of an exited or lost one (same page, tab and side).
    pub fn restart_terminal(&mut self, id: usize) {
        #[cfg(unix)]
        {
            self.cancel_recovery(id);
            self.reset_terminal_paste(id);
        }
        let Some(old) = self.session(id) else { return };
        #[cfg(unix)]
        if old.hosted_remote
            && !matches!(
                old.status(),
                crate::terminal::SessionStatus::Exited(_) | crate::terminal::SessionStatus::Missing
            )
        {
            self.connect_remote(id);
            return;
        }
        let page_id = old.page_id.clone();
        let cwd = old.current_cwd().unwrap_or_else(|| old.cwd.clone());
        let size = old.size();
        let new_id =
            match self.spawn_terminal(&page_id, size, crate::app::StartDirectory::Path(cwd)) {
                Ok(new_id) => new_id,
                Err(error) => {
                    self.warn(error);
                    return;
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
            if let Some(meta) = view.tab_meta.remove(&id) {
                view.tab_meta.insert(new_id, meta);
            }
        }
        if let Some(resume) = self.pending_resumes.remove(&id) {
            self.pending_resumes.insert(new_id, resume);
        }
        self.selections.remove(&id);
        self.bells_seen.remove(&id);
        self.bell_flash.remove(&id);
        #[cfg(unix)]
        self.signals_seen.remove(&id);
        self.notify_session_removed(id);
        if let Some(position) = self.sessions.iter().position(|session| session.id == id) {
            let mut old = self.sessions.remove(position);
            old.terminate();
        }
        self.focus_requested = true;
        self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    fn state() -> AppState {
        let mut config = AppConfig {
            persist_sessions: false,
            ..AppConfig::default()
        };
        #[cfg(unix)]
        {
            config.machines[0].shell = Some("/bin/sh".into());
        }
        #[cfg(windows)]
        {
            config.machines[0].shell =
                Some(std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into()));
        }
        config.pages[0].cwd = std::env::temp_dir();
        AppState::with_config(config)
    }

    #[test]
    fn env_lines_parse_and_reject_bad_names() {
        let env = parse_env("A=1\n# comment\nexport B = two words\n\n").unwrap();
        assert_eq!(env.get("A").map(String::as_str), Some("1"));
        assert_eq!(env.get("B").map(String::as_str), Some("two words"));
        assert!(parse_env("1A=x").is_err());
        assert!(parse_env("novalue").is_err());
    }

    #[test]
    fn saving_a_machine_does_not_create_a_page_or_connect() {
        let mut state = state();
        state.open_machine_form(None);
        assert!(!state.save_machine_form(), "host is required");
        state.form_field(1).text = "gpu.example".into();
        state.form_field(3).text = "abc".into();
        assert!(!state.save_machine_form(), "port must be a number");
        state.form_field(3).text = "2222".into();
        state.form_field(2).text = "me".into();
        state.toggle_form_share();
        assert!(state.save_machine_form());
        let machine = state
            .config
            .machines
            .iter()
            .find(|m| !m.is_local())
            .unwrap()
            .clone();
        assert_eq!(machine.name, "gpu.example");
        assert_eq!(machine.destination().as_deref(), Some("me@gpu.example"));
        assert_eq!(machine.port, Some(2222));
        assert!(machine.share_network);
        assert_eq!(state.config.active_page().machine_id, "local");
        assert_eq!(state.config.pages_of(&machine.id).count(), 0);
        assert!(state.sessions.is_empty());
        state.delete_machine(&machine.id);
        assert!(state.config.machine(&machine.id).is_none());
        assert!(state.config.active_page().machine_id == "local");
    }

    #[test]
    fn server_action_applies_settings_immediately_and_connects() {
        let mut state = state();
        state.open_servers_settings();
        state.form_field(0).text = "26".into();
        state.connect_from_settings("local");
        assert_eq!(state.config.font_size, 26.0);
        assert!(state.overview_graph_open());
        assert!(state.machine_home.is_none());
        assert!(state.sessions.is_empty());
        state.add_terminal();
        assert!(state.focused_session().unwrap().alive());
    }

    #[test]
    fn page_form_saves_root_env_and_init() {
        let mut state = state();
        let page = state.active_page_id();
        state.open_page_settings(&page);
        state.form_field(0).text = "Build".into();
        state.form_field(2).text = "BAD NAME=1".into();
        assert!(!state.save_page_form());
        state.form_field(2).text = "RETTY_TEST_VAR=hello".into();
        state.form_field(3).text = "echo INIT_$((1+1))\n".into();
        assert!(state.save_page_form());
        let page = state.config.page(&page).unwrap();
        assert_eq!(page.name, "Build");
        assert_eq!(
            page.env.get("RETTY_TEST_VAR").map(String::as_str),
            Some("hello")
        );
        assert_eq!(page.init, vec!["echo INIT_$((1+1))".to_owned()]);
    }
    #[test]
    fn delete_confirmation_cannot_follow_a_different_form() {
        let mut state = state();
        let original = state.config.pages[0].id.clone();
        let local = state.config.active_page().machine_id.clone();
        state.new_page(&local);
        let deleted = state.active_page_id();
        state.open_page_settings(&deleted);
        state.request_delete();
        state.request_delete();
        let captured = state.confirm_delete.clone();
        assert_eq!(captured, Some(DeleteTarget::Page(deleted.clone())));

        // Simulate a stale callback after another form has replaced the opener.
        state.open_page_settings(&original);
        state.confirm_delete = captured;
        state.confirm_removal();
        assert!(state.config.page(&deleted).is_some());
        assert!(state.config.page(&original).is_some());
        assert!(state.confirm_delete.is_none());
        assert_eq!(state.inspected_page(), Some(original.as_str()));

        let machine = crate::config::Machine::ssh("Build", "build.invalid");
        let machine_id = machine.id.clone();
        state.config.upsert_machine(machine);
        state.open_machine_form(Some(&machine_id));
        state.request_delete();
        assert_eq!(
            state.confirm_delete,
            Some(DeleteTarget::Machine(machine_id.clone()))
        );
        state.confirm_removal();
        assert!(state.config.machine(&machine_id).is_none());
        state.confirm_removal();
    }

    #[test]
    fn close_confirmation_rechecks_focus_and_input_and_runs_only_once() {
        let mut state = state();
        state.add_terminal();
        let first = state.focused_id().unwrap();
        state.add_terminal();
        let second = state.focused_id().unwrap();
        state.activate_terminal(first);

        state.closing = CloseRequest::new(&state, first);
        state.activate_terminal(second);
        state.confirm_removal();
        assert!(state.session(first).is_some());
        assert!(state.session(second).is_some());
        assert!(state.closing.is_none());

        state.activate_terminal(first);
        state.closing = CloseRequest::new(&state, first);
        state.session(first).unwrap().send("true\r");
        state.confirm_removal();
        assert!(
            state.session(first).is_some(),
            "new input invalidates the close"
        );

        state.closing = CloseRequest::new(&state, first);
        state.confirm_removal();
        assert!(state.session(first).is_none());
        assert!(state.session(second).is_some());
        state.confirm_removal();
        assert!(
            state.session(second).is_some(),
            "a consumed confirmation is inert"
        );
    }
}

#[cfg(test)]
mod connection_tests {
    use super::*;
    #[test]
    fn quick_connect_limits_input_to_an_ssh_destination() {
        let mut state = AppState::with_config(Default::default());
        state.open_machine_form(None);
        for value in [
            "ssh user@host uptime",
            "ssh -o ProxyCommand test",
            "user@host:0",
            "host; echo test",
            "-N",
        ] {
            state.form_field(1).text = value.into();
            assert!(!state.save_machine_form(), "{value}");
        }
        assert_eq!(state.config.machines.len(), 1);
        state.form_field(1).text = "ssh -p 2222 ops@build.example".into();
        state.form_field(3).text = "2022".into();
        assert!(!state.save_machine_form());
        assert!(matches!(
            &state.control_modal,
            Some(ControlModal::Machine(f)) if f.advanced
        ));
        assert!(state.sessions.is_empty());
    }
}
