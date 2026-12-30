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
//! 4. **Shared Semantic Builders**: Proxy shields and shortcut-backed buttons route
//!    through this module so identical icons never show conflicting terminology.

use rune::El;

use super::theme::Ui;
use crate::app::AppState;
use crate::shortcuts::{ShortcutAction, effective_binding};

/// Semantic category for a proxy-sharing shield indicator or mode selector.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ProxyTooltipKind {
    Direct,
    Env,
    Transparent,
    Stale,
}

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

/// Canonical tooltip for all proxy mode shields and mode selectors across Work Mode,
/// Overview machine cards, Machine Tools, and Server Topology.
pub(super) fn proxy_shield(
    ui: &Ui,
    kind: ProxyTooltipKind,
    port: Option<u16>,
    reason: Option<&str>,
) -> String {
    let (title, summary) = match kind {
        ProxyTooltipKind::Direct => (
            tr!(ui, "control.netModeDirect"),
            tr!(ui, "tooltip.netDirectDetail"),
        ),
        ProxyTooltipKind::Env => (
            tr!(ui, "control.netModeEnv"),
            tr!(ui, "tooltip.netEnvDetail"),
        ),
        ProxyTooltipKind::Transparent => (
            tr!(ui, "control.netModeAuto"),
            tr!(ui, "tooltip.netTransparentDetail"),
        ),
        ProxyTooltipKind::Stale => (
            tr!(ui, "tabs.staleProxy"),
            tr!(ui, "tooltip.netStaleDetail"),
        ),
    };
    let header = match port {
        Some(port) if !matches!(kind, ProxyTooltipKind::Direct) => {
            format!("{title} · {}", tr!(ui, "sidebar.reverse", port = port))
        }
        _ => title.to_owned(),
    };
    match reason.map(str::trim).filter(|r| !r.is_empty()) {
        Some(reason) => lines([header.as_str(), reason]),
        None => lines([header.as_str(), summary]),
    }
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
