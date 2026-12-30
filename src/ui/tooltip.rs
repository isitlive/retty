//! Hover tooltip specification & formatting (single source of truth).
//!
//! Governance rules enforced across `src/ui/`:
//! 1. **No-Echo**: Controls that already display a clear, full visible label must NOT
//!    attach a duplicate `.help(...)` tooltip unless they add a shortcut, side-effect
//!    boundary, or live telemetry. Collapsible icon/sidebar controls use [`attach_when`].
//! 2. **Uniform Header Grammar**:
//!    - Action only:        `"返回上级"`
//!    - Action + shortcut:  `"新建终端  ⌘T"` (double-space separator, never parenthesized)
//!    - Status + badge:     `"Build 01 · 在线"`
//! 3. **Bounded Detail Lines**: Optional lines below the header explain side effects,
//!    live telemetry, or failure causes. Blank lines are stripped automatically.
//! 4. **Shared Semantic Builders**: Network icons and shortcut-backed buttons route
//!    through this module so identical icons never show conflicting terminology.

use rune::El;

use super::icons::ProxyIcon;
use super::theme::Ui;
use crate::app::AppState;
use crate::shortcuts::{ShortcutAction, effective_binding};

/// Normalizes a concise action title (trims outer whitespace and strips stray input
/// placeholder ellipses so search/filter placeholders never leak into button tooltips).
pub(super) fn action(title: &str) -> String {
    let trimmed = title.trim();
    trimmed
        .strip_suffix('…')
        .or_else(|| trimmed.strip_suffix("..."))
        .unwrap_or(trimmed)
        .trim()
        .to_owned()
}

/// Formats an action title paired with a keyboard shortcut (`"Title  Key"`).
pub(super) fn action_shortcut(title: &str, shortcut: &str) -> String {
    let title = action(title);
    let key = shortcut.trim();
    if key.is_empty() {
        title
    } else {
        format!("{title}  {key}")
    }
}

/// Formats an action title paired with the user's active binding for `shortcut_action`.
pub(super) fn action_for(title: &str, state: &AppState, shortcut_action: ShortcutAction) -> String {
    let key = effective_binding(&state.config.shortcuts, shortcut_action).display();
    action_shortcut(title, &key)
}

/// Formats an action title followed by a single concise detail line (omitted if empty).
pub(super) fn action_detail(title: &str, detail: &str) -> String {
    lines([action(title), detail.trim().to_owned()])
}

/// Joins non-empty trimmed lines with `'\n'`, preventing trailing or blank lines.
pub(super) fn lines<I, S>(items: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    items
        .into_iter()
        .map(|item| item.as_ref().trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Formats a status header (`"Title · Badge"`) with optional detail lines underneath.
pub(super) fn status<I, S>(title: &str, badge: Option<&str>, details: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let header = match badge.map(str::trim).filter(|b| !b.is_empty()) {
        Some(badge) => format!("{} · {badge}", title.trim()),
        None => title.trim().to_owned(),
    };
    let mut all = vec![header];
    for item in details {
        let trimmed = item.as_ref().trim();
        if !trimmed.is_empty() {
            all.push(trimmed.to_owned());
        }
    }
    all.join("\n")
}

/// Attaches `.help(tip)` ONLY when `condition` holds (e.g. a button is collapsed to
/// icon-only mode). Prevents redundant "echo" tooltips on already-labeled controls.
pub(super) fn attach_when(node: El, condition: bool, tip: impl Into<String>) -> El {
    if condition {
        let tip = tip.into();
        if tip.trim().is_empty() {
            node
        } else {
            node.help(tip)
        }
    } else {
        node
    }
}

/// Separate a preference for new terminals from their reported network state.
pub(super) fn proxy(ui: &Ui, kind: ProxyIcon, port: Option<u16>, reason: Option<&str>) -> String {
    let title = kind.label(ui);
    let summary = match kind {
        ProxyIcon::Direct => tr!(ui, "tooltip.netDirectDetail"),
        ProxyIcon::Env => tr!(ui, "tooltip.netEnvDetail"),
        ProxyIcon::Auto => tr!(ui, "tooltip.netAutoDetail"),
        ProxyIcon::Transparent => tr!(ui, "tooltip.netTransparentDetail"),
        ProxyIcon::Stale => tr!(ui, "tooltip.netStaleDetail"),
        ProxyIcon::Failed => tr!(ui, "tooltip.netFailedDetail"),
        ProxyIcon::Unknown => tr!(ui, "tooltip.netUnknownDetail"),
        ProxyIcon::Mixed => tr!(ui, "tooltip.netMixedDetail"),
    };
    let header = match port {
        Some(port)
            if matches!(
                kind,
                ProxyIcon::Env | ProxyIcon::Transparent | ProxyIcon::Stale
            ) =>
        {
            format!("{title} · {}", tr!(ui, "sidebar.reverse", port = port))
        }
        _ => title.to_owned(),
    };
    lines([header.as_str(), summary, reason.unwrap_or_default()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_strips_placeholder_ellipsis_and_whitespace() {
        assert_eq!(action("  筛选文件名… "), "筛选文件名");
        assert_eq!(action("Filter files..."), "Filter files");
        assert_eq!(action("刷新当前目录"), "刷新当前目录");
    }

    #[test]
    fn action_shortcut_uses_consistent_double_space_grammar() {
        assert_eq!(action_shortcut("返回终端", "Esc"), "返回终端  Esc");
        assert_eq!(action_shortcut("新建终端", "⌘T"), "新建终端  ⌘T");
        assert_eq!(action_shortcut("刷新", ""), "刷新");
    }

    #[test]
    fn lines_and_status_strip_empty_entries_without_trailing_newlines() {
        assert_eq!(lines(["~/dev/retty", "", "   "]), "~/dev/retty");
        assert_eq!(
            status("Build 01", Some("在线"), ["", "24 ms", ""]),
            "Build 01 · 在线\n24 ms"
        );
        assert_eq!(
            status("Retty", None, ["~/dev/retty", ""]),
            "Retty\n~/dev/retty"
        );
    }
}
