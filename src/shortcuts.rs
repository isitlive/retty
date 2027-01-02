//! Customizable application keyboard shortcuts, validation, conflict detection,
//! and platform-aware Rune `KeyEvent` matching.

use std::collections::BTreeMap;

use rune::{Key, KeyEvent};
use rune_i18n::I18n;
use serde::{Deserialize, Serialize};

/// Discrete application actions whose keyboard shortcuts can be customized in Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutAction {
    AddTerminal,
    CloseTerminal,
    NewPage,
    SplitRight,
    SplitDown,
    QuickSwitch,
    ConnectMachine,
    ClearHistory,
    PrevTerminal,
    NextTerminal,
    Find,
    FindNext,
    FindPrev,
    CommandPrev,
    CommandNext,
    CopyCommand,
    CopyOutput,
    ToggleTools,
    NextAttention,
    OpenInbox,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    OpenSettings,
}

/// Per-action shortcut overrides persisted in `config.json`.
///
/// - Absent entry: use platform default (`action.default_binding()`).
/// - `Some(binding)`: custom key chord.
/// - `None`: explicitly unbound/disabled, freeing the default chord.
pub type ShortcutOverrides = BTreeMap<ShortcutAction, Option<KeyBinding>>;

/// Deserializes shortcut overrides while silently ignoring removed legacy action keys.
pub fn deserialize_shortcuts<'de, D>(deserializer: D) -> Result<ShortcutOverrides, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = BTreeMap::<String, Option<KeyBinding>>::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        if let Ok(action) = serde_json::from_value::<ShortcutAction>(serde_json::Value::String(k)) {
            out.insert(action, v);
        }
    }
    Ok(out)
}

/// Logical UI categories shown in Settings → Shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutGroup {
    Terminal,
    Navigation,
    Search,
    View,
}

impl ShortcutGroup {
    pub fn all() -> &'static [Self] {
        &[Self::Terminal, Self::Navigation, Self::Search, Self::View]
    }
}

impl ShortcutAction {
    pub fn group(self) -> ShortcutGroup {
        match self {
            Self::AddTerminal
            | Self::CloseTerminal
            | Self::SplitRight
            | Self::SplitDown
            | Self::PrevTerminal
            | Self::NextTerminal => ShortcutGroup::Terminal,
            Self::QuickSwitch
            | Self::ConnectMachine
            | Self::NewPage
            | Self::NextAttention
            | Self::OpenInbox
            | Self::ToggleTools
            | Self::OpenSettings => ShortcutGroup::Navigation,
            Self::Find
            | Self::FindNext
            | Self::FindPrev
            | Self::CommandPrev
            | Self::CommandNext
            | Self::CopyCommand
            | Self::CopyOutput
            | Self::ClearHistory => ShortcutGroup::Search,
            Self::ZoomIn | Self::ZoomOut | Self::ZoomReset => ShortcutGroup::View,
        }
    }

    /// Ordered list of actions shown in Settings → Shortcuts for the current platform.
    pub fn visible() -> &'static [Self] {
        #[cfg(unix)]
        {
            &[
                Self::AddTerminal,
                Self::CloseTerminal,
                Self::NewPage,
                Self::SplitRight,
                Self::SplitDown,
                Self::QuickSwitch,
                Self::ConnectMachine,
                Self::ClearHistory,
                Self::PrevTerminal,
                Self::NextTerminal,
                Self::Find,
                Self::FindNext,
                Self::FindPrev,
                Self::CommandPrev,
                Self::CommandNext,
                Self::CopyCommand,
                Self::CopyOutput,
                Self::ToggleTools,
                Self::NextAttention,
                Self::OpenInbox,
                Self::ZoomIn,
                Self::ZoomOut,
                Self::ZoomReset,
                Self::OpenSettings,
            ]
        }
        #[cfg(not(unix))]
        {
            &[
                Self::AddTerminal,
                Self::CloseTerminal,
                Self::NewPage,
                Self::SplitRight,
                Self::SplitDown,
                Self::QuickSwitch,
                Self::ConnectMachine,
                Self::ClearHistory,
                Self::PrevTerminal,
                Self::NextTerminal,
                Self::Find,
                Self::FindNext,
                Self::FindPrev,
                Self::CommandPrev,
                Self::CommandNext,
                Self::CopyCommand,
                Self::CopyOutput,
                Self::ToggleTools,
                Self::NextAttention,
                Self::ZoomIn,
                Self::ZoomOut,
                Self::ZoomReset,
                Self::OpenSettings,
            ]
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::AddTerminal => "add_terminal",
            Self::CloseTerminal => "close_terminal",
            Self::NewPage => "new_page",
            Self::SplitRight => "split_right",
            Self::SplitDown => "split_down",
            Self::QuickSwitch => "quick_switch",
            Self::ConnectMachine => "connect_machine",
            Self::ClearHistory => "clear_history",
            Self::PrevTerminal => "prev_terminal",
            Self::NextTerminal => "next_terminal",
            Self::Find => "find",
            Self::FindNext => "find_next",
            Self::FindPrev => "find_prev",
            Self::CommandPrev => "command_prev",
            Self::CommandNext => "command_next",
            Self::CopyCommand => "copy_command",
            Self::CopyOutput => "copy_output",
            Self::ToggleTools => "toggle_tools",
            Self::NextAttention => "next_attention",
            Self::OpenInbox => "open_inbox",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::ZoomReset => "zoom_reset",
            Self::OpenSettings => "open_settings",
        }
    }

    pub fn label(self, messages: &I18n) -> &'static str {
        match self {
            Self::AddTerminal => tr!(@get messages, "terminal.add"),
            Self::CloseTerminal => tr!(@get messages, "terminal.close"),
            Self::NewPage => tr!(@get messages, "workspace.add"),
            Self::SplitRight => tr!(@get messages, "split.right"),
            Self::SplitDown => tr!(@get messages, "split.down"),
            Self::QuickSwitch => tr!(@get messages, "switch.title"),
            Self::ConnectMachine => tr!(@get messages, "sidebar.connectMachine"),
            Self::ClearHistory => tr!(@get messages, "shortcuts.clearHistory"),
            Self::PrevTerminal => tr!(@get messages, "shortcuts.prevTerminal"),
            Self::NextTerminal => tr!(@get messages, "shortcuts.nextTerminal"),
            Self::Find => tr!(@get messages, "search.title"),
            Self::FindNext => tr!(@get messages, "search.next"),
            Self::FindPrev => tr!(@get messages, "search.previous"),
            Self::CommandPrev => tr!(@get messages, "commands.previous"),
            Self::CommandNext => tr!(@get messages, "commands.next"),
            Self::CopyCommand => tr!(@get messages, "commands.copyCommand"),
            Self::CopyOutput => tr!(@get messages, "commands.copyOutput"),
            Self::ToggleTools => tr!(@get messages, "tools.toggle"),
            Self::NextAttention => tr!(@get messages, "notify.nextAttention"),
            Self::OpenInbox => tr!(@get messages, "inbox.title"),
            Self::ZoomIn => tr!(@get messages, "settings.larger"),
            Self::ZoomOut => tr!(@get messages, "settings.smaller"),
            Self::ZoomReset => tr!(@get messages, "shortcuts.zoomReset"),
            Self::OpenSettings => tr!(@get messages, "settings.title"),
        }
    }

    /// Abstract macOS-style default chord (`primary` = Cmd/abstract Command).
    pub fn mac_default(self) -> KeyBinding {
        use ShortcutKey as K;
        let cmd = |key| KeyBinding::new(true, false, false, false, key);
        let cmd_shift = |key| KeyBinding::new(true, false, false, true, key);
        let cmd_alt_shift = |key| KeyBinding::new(true, false, true, true, key);
        match self {
            Self::AddTerminal => cmd(K::Char('t')),
            Self::CloseTerminal => cmd(K::Char('w')),
            Self::NewPage => cmd(K::Char('n')),
            Self::SplitRight => cmd(K::Char('d')),
            Self::SplitDown => cmd_shift(K::Char('d')),
            Self::QuickSwitch => cmd(K::Char('k')),
            Self::ConnectMachine => cmd_shift(K::Char('o')),
            Self::ClearHistory => cmd_shift(K::Char('k')),
            Self::PrevTerminal => cmd(K::Char('[')),
            Self::NextTerminal => cmd(K::Char(']')),
            Self::Find => cmd(K::Char('f')),
            Self::FindNext => cmd(K::Char('g')),
            Self::FindPrev => cmd_shift(K::Char('g')),
            Self::CommandPrev => cmd(K::Up),
            Self::CommandNext => cmd(K::Down),
            Self::CopyCommand => cmd_alt_shift(K::Char('c')),
            Self::CopyOutput => cmd_alt_shift(K::Char('o')),
            Self::ToggleTools => cmd_shift(K::Char('b')),
            Self::NextAttention => cmd_shift(K::Char('u')),
            Self::OpenInbox => cmd_shift(K::Char('i')),
            Self::ZoomIn => cmd(K::Char('=')),
            Self::ZoomOut => cmd(K::Char('-')),
            Self::ZoomReset => cmd(K::Char('0')),
            Self::OpenSettings => cmd(K::Char(',')),
        }
    }

    /// Linux / Windows default chord (`primary` = Ctrl).
    pub fn non_mac_default(self) -> KeyBinding {
        use ShortcutKey as K;
        let ctrl = |key| KeyBinding::new(true, false, false, false, key);
        let ctrl_shift = |key| KeyBinding::new(true, false, false, true, key);
        let ctrl_alt = |key| KeyBinding::new(true, false, true, false, key);
        let ctrl_alt_shift = |key| KeyBinding::new(true, false, true, true, key);
        match self {
            Self::AddTerminal => ctrl_shift(K::Char('t')),
            Self::CloseTerminal => ctrl_shift(K::Char('w')),
            Self::NewPage => ctrl_shift(K::Char('n')),
            Self::SplitRight => ctrl_shift(K::Char('d')),
            Self::SplitDown => ctrl_alt(K::Char('d')),
            Self::QuickSwitch => ctrl_shift(K::Char('k')),
            Self::ConnectMachine => ctrl_shift(K::Char('o')),
            Self::ClearHistory => ctrl_alt(K::Char('k')),
            Self::PrevTerminal => ctrl_shift(K::Char('[')),
            Self::NextTerminal => ctrl_shift(K::Char(']')),
            Self::Find => ctrl_shift(K::Char('f')),
            Self::FindNext => ctrl_shift(K::Char('g')),
            Self::FindPrev => ctrl_alt(K::Char('g')),
            Self::CommandPrev => ctrl_alt(K::Up),
            Self::CommandNext => ctrl_alt(K::Down),
            Self::CopyCommand => ctrl_alt_shift(K::Char('c')),
            Self::CopyOutput => ctrl_alt_shift(K::Char('o')),
            Self::ToggleTools => ctrl_alt(K::Char('b')),
            Self::NextAttention => ctrl_shift(K::Char('u')),
            Self::OpenInbox => ctrl_shift(K::Char('i')),
            Self::ZoomIn => ctrl_shift(K::Char('=')),
            Self::ZoomOut => ctrl_shift(K::Char('-')),
            Self::ZoomReset => ctrl_shift(K::Char('0')),
            Self::OpenSettings => ctrl(K::Char(',')),
        }
    }

    pub fn default_binding(self) -> KeyBinding {
        if cfg!(target_os = "macos") {
            self.mac_default()
        } else {
            self.non_mac_default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum ShortcutKey {
    Char(char),
    Up,
    Down,
    Left,
    Right,
    Enter,
    Tab,
    Backspace,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Function(u8),
}

impl ShortcutKey {
    fn display(self, mac: bool) -> String {
        match self {
            Self::Char(' ') => "Space".into(),
            Self::Char('-') => "−".into(),
            Self::Char(ch) => ch.to_ascii_uppercase().to_string(),
            Self::Up => "↑".into(),
            Self::Down => "↓".into(),
            Self::Left => "←".into(),
            Self::Right => "→".into(),
            Self::Enter => if mac { "↵" } else { "Enter" }.into(),
            Self::Tab => if mac { "⇥" } else { "Tab" }.into(),
            Self::Backspace => if mac { "⌫" } else { "Backspace" }.into(),
            Self::Delete => if mac { "⌦" } else { "Delete" }.into(),
            Self::Home => "Home".into(),
            Self::End => "End".into(),
            Self::PageUp => "PgUp".into(),
            Self::PageDown => "PgDn".into(),
            Self::Function(n) => format!("F{n}"),
        }
    }
}

/// Platform-aware keyboard shortcut chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyBinding {
    /// Primary shortcut modifier (`⌘` on macOS, `Ctrl` on Linux/Windows).
    #[serde(default)]
    pub primary: bool,
    /// Extra physical Control modifier on macOS (always `false` off macOS).
    #[serde(default)]
    pub ctrl: bool,
    /// Option on macOS, Alt on Linux/Windows.
    #[serde(default)]
    pub alt: bool,
    /// Shift modifier.
    #[serde(default)]
    pub shift: bool,
    pub key: ShortcutKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingError {
    NeedModifier,
    ReservedForTerminal,
}

fn unshift_punctuation(c: char) -> char {
    match c {
        '{' => '[',
        '}' => ']',
        '+' => '=',
        '_' => '-',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        ':' => ';',
        '"' => '\'',
        '~' => '`',
        '|' => '\\',
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        other => other.to_ascii_lowercase(),
    }
}

impl KeyBinding {
    pub const fn new(primary: bool, ctrl: bool, alt: bool, shift: bool, key: ShortcutKey) -> Self {
        Self {
            primary,
            ctrl,
            alt,
            shift,
            key,
        }
    }

    pub fn display(self) -> String {
        self.display_for(cfg!(target_os = "macos"))
    }

    pub fn display_for(self, mac: bool) -> String {
        let mut parts = Vec::new();
        if mac {
            if self.ctrl {
                parts.push("⌃".to_owned());
            }
            if self.shift {
                parts.push("⇧".to_owned());
            }
            if self.alt {
                parts.push("⌥".to_owned());
            }
            if self.primary {
                parts.push("⌘".to_owned());
            }
        } else {
            if self.primary || self.ctrl {
                parts.push("Ctrl".to_owned());
            }
            if self.shift {
                parts.push("Shift".to_owned());
            }
            if self.alt {
                parts.push("Alt".to_owned());
            }
        }
        parts.push(self.key.display(mac));
        parts.join(" ")
    }

    /// Extracts a normalized [`KeyBinding`] from a Rune [`KeyEvent`].
    /// Returns `None` for modifier-only events, `Escape`, or unbindable keys.
    pub fn from_event(event: &KeyEvent) -> Option<Self> {
        Self::from_event_for(event, cfg!(target_os = "macos"))
    }

    pub fn from_event_for(event: &KeyEvent, mac: bool) -> Option<Self> {
        let mods = event.mods;
        let is_cmd_variant = matches!(event.key, Key::Command(_));
        let (primary, ctrl) = if mac {
            (mods.cmd || is_cmd_variant, mods.ctrl)
        } else {
            (mods.cmd || mods.ctrl || is_cmd_variant, false)
        };
        let key = match &event.key {
            Key::Command(ch) => {
                let c = if mods.shift {
                    unshift_punctuation(*ch)
                } else {
                    ch.to_ascii_lowercase()
                };
                ShortcutKey::Char(c)
            }
            Key::Text(s) => {
                let mut chars = s.chars();
                let ch = chars.next()?;
                if chars.next().is_some() || ch.is_control() {
                    return None;
                }
                let c = if mods.shift {
                    unshift_punctuation(ch)
                } else {
                    ch.to_ascii_lowercase()
                };
                ShortcutKey::Char(c)
            }
            Key::Up => ShortcutKey::Up,
            Key::Down => ShortcutKey::Down,
            Key::Left => ShortcutKey::Left,
            Key::Right => ShortcutKey::Right,
            Key::Enter => ShortcutKey::Enter,
            Key::Tab => ShortcutKey::Tab,
            Key::Backspace => ShortcutKey::Backspace,
            Key::Delete => ShortcutKey::Delete,
            Key::Home => ShortcutKey::Home,
            Key::End => ShortcutKey::End,
            Key::PageUp => ShortcutKey::PageUp,
            Key::PageDown => ShortcutKey::PageDown,
            Key::Function(n) if (1..=12).contains(n) => ShortcutKey::Function(*n),
            _ => return None,
        };
        Some(Self {
            primary,
            ctrl,
            alt: mods.alt,
            shift: mods.shift,
            key,
        })
    }

    /// Rejects dangerous or typing-breaking chords when recording a custom shortcut.
    pub fn validate(self) -> Result<(), BindingError> {
        self.validate_for(cfg!(target_os = "macos"))
    }

    pub fn validate_for(self, mac: bool) -> Result<(), BindingError> {
        if matches!(self.key, ShortcutKey::Function(_)) {
            return Ok(());
        }
        if !self.primary && !self.ctrl && !self.alt {
            return Err(BindingError::NeedModifier);
        }
        // Protect essential terminal Ctrl-control keys (`Ctrl+C`, `Ctrl+D`, `Ctrl+Z`,
        // `Ctrl+R`, `Ctrl+[`, etc.) when bound without Shift/Alt (or Cmd on macOS).
        let bare_ctrl = if mac {
            self.ctrl && !self.primary && !self.alt && !self.shift
        } else {
            self.primary && !self.alt && !self.shift
        };
        if bare_ctrl
            && matches!(
                self.key,
                ShortcutKey::Char(ch) if ch.is_ascii_alphabetic() || matches!(ch, '[' | ']' | '\\' | '^' | '_')
            )
        {
            return Err(BindingError::ReservedForTerminal);
        }
        Ok(())
    }
}

/// Returns the active binding for `action` (`None` when explicitly unbound).
pub fn effective_binding(
    overrides: &ShortcutOverrides,
    action: ShortcutAction,
) -> Option<KeyBinding> {
    match overrides.get(&action) {
        Some(binding) => *binding,
        None => Some(action.default_binding()),
    }
}

/// Returns whether `action` currently differs from the platform default (rebound or unbound).
pub fn is_customized(overrides: &ShortcutOverrides, action: ShortcutAction) -> bool {
    match overrides.get(&action) {
        Some(Some(b)) => *b != action.default_binding(),
        Some(None) => true,
        None => false,
    }
}

/// Returns another visible action that already uses `candidate`, if any.
pub fn find_conflict(
    overrides: &ShortcutOverrides,
    target: ShortcutAction,
    candidate: KeyBinding,
) -> Option<ShortcutAction> {
    ShortcutAction::visible()
        .iter()
        .copied()
        .find(|&action| action != target && effective_binding(overrides, action) == Some(candidate))
}

/// True for synthetic `Key::Command(...)` events constructed without `mods.ctrl` off macOS
/// (e.g., headless tests sending `KeyEvent::from(Key::Command('f'))`).
fn is_synthetic_abstract_command(event: &KeyEvent) -> bool {
    !cfg!(target_os = "macos") && matches!(event.key, Key::Command(_)) && !event.mods.ctrl
}

fn matches_action_default_alias(action: ShortcutAction, event: &KeyEvent) -> bool {
    match action {
        ShortcutAction::ZoomIn => {
            if cfg!(target_os = "macos") || is_synthetic_abstract_command(event) {
                event.is_command('+') && !event.mods.alt
            } else {
                event.mods.ctrl
                    && event.mods.cmd
                    && event.mods.shift
                    && !event.mods.alt
                    && event.is_command('+')
            }
        }
        ShortcutAction::PrevTerminal => {
            if cfg!(target_os = "macos") || is_synthetic_abstract_command(event) {
                event.mods.shift && !event.mods.alt && event.is_command('{')
            } else {
                event.mods.ctrl
                    && event.mods.cmd
                    && event.mods.shift
                    && !event.mods.alt
                    && event.is_command('{')
            }
        }
        ShortcutAction::NextTerminal => {
            if cfg!(target_os = "macos") || is_synthetic_abstract_command(event) {
                event.mods.shift && !event.mods.alt && event.is_command('}')
            } else {
                event.mods.ctrl
                    && event.mods.cmd
                    && event.mods.shift
                    && !event.mods.alt
                    && event.is_command('}')
            }
        }
        _ => false,
    }
}

/// Checks whether `event` matches `action` under `overrides`.
pub fn matches_action(
    overrides: &ShortcutOverrides,
    action: ShortcutAction,
    event: &KeyEvent,
) -> bool {
    let Some(pressed) = KeyBinding::from_event(event) else {
        return false;
    };
    match overrides.get(&action) {
        Some(Some(custom)) => pressed == *custom,
        Some(None) => false,
        None => {
            if is_synthetic_abstract_command(event) {
                pressed == action.mac_default() || matches_action_default_alias(action, event)
            } else {
                pressed == action.default_binding() || matches_action_default_alias(action, event)
            }
        }
    }
}

/// Finds the first matching action from `candidates` for `event`.
pub fn match_action(
    overrides: &ShortcutOverrides,
    event: &KeyEvent,
    candidates: &[ShortcutAction],
) -> Option<ShortcutAction> {
    // Check customized bindings before defaults so an override wins cleanly.
    if let Some(found) = candidates.iter().copied().find(|&a| {
        matches!(overrides.get(&a), Some(Some(_))) && matches_action(overrides, a, event)
    }) {
        return Some(found);
    }
    candidates
        .iter()
        .copied()
        .find(|&a| !overrides.contains_key(&a) && matches_action(overrides, a, event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    #[test]
    fn validates_safe_and_unsafe_bindings() {
        // Bare letters / arrows rejected.
        assert_eq!(
            KeyBinding::new(false, false, false, false, ShortcutKey::Char('a')).validate_for(false),
            Err(BindingError::NeedModifier)
        );
        assert_eq!(
            KeyBinding::new(false, false, false, true, ShortcutKey::Char('a')).validate_for(true),
            Err(BindingError::NeedModifier)
        );
        // Bare Ctrl+C rejected on both Linux and macOS to protect shell SIGINT.
        assert_eq!(
            KeyBinding::from_event_for(
                &KeyEvent {
                    key: Key::Command('c'),
                    mods: Mods::CTRL | Mods::CMD,
                },
                false,
            )
            .unwrap()
            .validate_for(false),
            Err(BindingError::ReservedForTerminal)
        );
        assert_eq!(
            KeyBinding::from_event_for(
                &KeyEvent {
                    key: Key::Text("c".into()),
                    mods: Mods::CTRL,
                },
                true,
            )
            .unwrap()
            .validate_for(true),
            Err(BindingError::ReservedForTerminal)
        );
        // Safe chords accepted: Ctrl+Shift+C, Ctrl+,, Cmd+C, Alt+B, F2.
        assert!(
            KeyBinding::new(true, false, false, true, ShortcutKey::Char('c'))
                .validate_for(false)
                .is_ok()
        );
        assert!(
            KeyBinding::new(true, false, false, false, ShortcutKey::Char(','))
                .validate_for(false)
                .is_ok()
        );
        assert!(
            KeyBinding::new(true, false, false, false, ShortcutKey::Char('c'))
                .validate_for(true)
                .is_ok()
        );
        assert!(
            KeyBinding::new(false, false, true, false, ShortcutKey::Char('b'))
                .validate_for(false)
                .is_ok()
        );
        assert!(
            KeyBinding::new(false, false, false, false, ShortcutKey::Function(2))
                .validate_for(false)
                .is_ok()
        );
    }

    #[test]
    fn shifted_punctuation_normalizes_and_conflicts_detect() {
        let ev = KeyEvent {
            key: Key::Command('{'),
            mods: Mods::CTRL | Mods::CMD | Mods::SHIFT,
        };
        let parsed = KeyBinding::from_event_for(&ev, false).unwrap();
        assert_eq!(
            parsed,
            KeyBinding::new(true, false, false, true, ShortcutKey::Char('['))
        );

        let overrides = BTreeMap::new();
        assert_eq!(
            find_conflict(
                &overrides,
                ShortcutAction::AddTerminal,
                ShortcutAction::CloseTerminal.default_binding(),
            ),
            Some(ShortcutAction::CloseTerminal)
        );
    }

    #[test]
    fn synthetic_command_events_and_custom_overrides_match_cleanly() {
        let mut overrides = BTreeMap::new();
        let ev_f = KeyEvent::from(Key::Command('f'));
        assert!(matches_action(&overrides, ShortcutAction::Find, &ev_f));

        // Override Find to F3 -> old Cmd/Ctrl+F no longer triggers Find, F3 does.
        let f3 = KeyBinding::new(false, false, false, false, ShortcutKey::Function(3));
        overrides.insert(ShortcutAction::Find, Some(f3));
        assert!(!matches_action(&overrides, ShortcutAction::Find, &ev_f));
        assert!(matches_action(
            &overrides,
            ShortcutAction::Find,
            &KeyEvent::from(Key::Function(3))
        ));
    }

    #[test]
    fn unbinding_default_disables_aliases_frees_conflict_and_round_trips_json() {
        let mut overrides = ShortcutOverrides::new();
        let close_default = ShortcutAction::CloseTerminal.default_binding();

        // Unbinding CloseTerminal frees its default chord for QuickSwitch.
        overrides.insert(ShortcutAction::CloseTerminal, None);
        assert_eq!(
            effective_binding(&overrides, ShortcutAction::CloseTerminal),
            None
        );
        assert!(is_customized(&overrides, ShortcutAction::CloseTerminal));
        assert_eq!(
            find_conflict(&overrides, ShortcutAction::QuickSwitch, close_default),
            None
        );
        assert!(!matches_action(
            &overrides,
            ShortcutAction::CloseTerminal,
            &KeyEvent::from(Key::Command('w'))
        ));

        // Unbinding PrevTerminal also disables its shifted default alias (`{`).
        overrides.insert(ShortcutAction::PrevTerminal, None);
        assert!(!matches_action(
            &overrides,
            ShortcutAction::PrevTerminal,
            &KeyEvent {
                key: Key::Command('{'),
                mods: Mods::CMD | Mods::SHIFT,
            }
        ));

        // Reassigning the freed default chord to QuickSwitch matches cleanly.
        overrides.insert(ShortcutAction::QuickSwitch, Some(close_default));
        assert_eq!(
            find_conflict(&overrides, ShortcutAction::CloseTerminal, close_default),
            Some(ShortcutAction::QuickSwitch)
        );

        // JSON serialization/deserialization stays backwards-compatible for bound & null entries.
        #[derive(Serialize, Deserialize)]
        struct Wrapper {
            #[serde(default, deserialize_with = "deserialize_shortcuts")]
            shortcuts: ShortcutOverrides,
        }
        let encoded = serde_json::to_string(&Wrapper {
            shortcuts: overrides.clone(),
        })
        .unwrap();
        assert!(encoded.contains("\"close_terminal\":null"));
        let decoded: Wrapper = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.shortcuts, overrides);

        // Legacy config containing an unknown removed action plus a valid binding still loads.
        let legacy = r#"{"shortcuts":{"legacy_removed":null,"find":{"primary":false,"ctrl":false,"alt":false,"shift":false,"key":{"type":"function","value":3}}}}"#;
        let parsed: Wrapper = serde_json::from_str(legacy).unwrap();
        assert_eq!(
            parsed.shortcuts.get(&ShortcutAction::Find).copied(),
            Some(Some(KeyBinding::new(
                false,
                false,
                false,
                false,
                ShortcutKey::Function(3)
            )))
        );
        assert_eq!(parsed.shortcuts.len(), 1);
    }

    #[test]
    fn all_default_bindings_are_unique_and_valid_on_both_platforms() {
        let mut mac_seen = std::collections::HashMap::new();
        let mut non_mac_seen = std::collections::HashMap::new();
        for &action in ShortcutAction::visible() {
            let mac = action.mac_default();
            assert!(
                mac.validate_for(true).is_ok(),
                "invalid mac default for {action:?}: {mac:?}"
            );
            assert_eq!(
                mac_seen.insert(mac, action),
                None,
                "duplicate mac default {mac:?} for {action:?}"
            );

            let non_mac = action.non_mac_default();
            assert!(
                non_mac.validate_for(false).is_ok(),
                "invalid non-mac default for {action:?}: {non_mac:?}"
            );
            assert_eq!(
                non_mac_seen.insert(non_mac, action),
                None,
                "duplicate non-mac default {non_mac:?} for {action:?}"
            );
        }
    }

    #[test]
    fn shortcut_groups_cover_every_visible_action_exactly_once() {
        let mut grouped = Vec::new();
        for &group in ShortcutGroup::all() {
            let items: Vec<_> = ShortcutAction::visible()
                .iter()
                .copied()
                .filter(|a| a.group() == group)
                .collect();
            assert!(!items.is_empty(), "empty shortcut group {group:?}");
            grouped.extend(items);
        }
        assert_eq!(grouped.len(), ShortcutAction::visible().len());
        let unique: std::collections::HashSet<_> = grouped.into_iter().collect();
        assert_eq!(unique.len(), ShortcutAction::visible().len());
    }
}
