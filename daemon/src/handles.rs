//! Deterministic lowercase numbered terminal handle allocation and normalization.
//!
//! Every Retty terminal receives a clean lowercase numbered handle (starting at
//! `term01`, `term02`, ... per workspace) that serves as its Blackboard identity
//! and can automatically upgrade from explicit `retty board status --agent NAME`
//! reports (e.g. `Claude 01` -> `claude01`, `Anti Gravity` -> `antigravity01`,
//! `Claude Code` -> `claudecode01`). Zero third-party agent sniffing or hardcoding.

use std::collections::HashSet;

pub const DEFAULT_HANDLE_PREFIX: &str = "term";
const MAX_HANDLE_LEN: usize = 32;
const MAX_BASE_LEN: usize = 24;
/// 8-digit cap guarantees `MAX_BASE_LEN (24) + 8 == MAX_HANDLE_LEN (32)`.
const MAX_NUMBER: u32 = 99_999_999;

/// Normalizes a handle or Blackboard actor token (`--to`, `--from`, `--for`).
///
/// Strips outer whitespace and optional leading `@`, removes internal ASCII spaces/tabs,
/// lowercases ASCII letters, and validates `1..=32` ASCII characters (`[a-z0-9._-]`,
/// never starting with `.`). Unlike [`normalize_handle`], allows reserved tokens
/// (`all`, `human`, `system`).
pub fn normalize_handle_token(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim().trim_start_matches('@').trim();
    if trimmed.is_empty() {
        return Err("handle must be 1..=32 ASCII characters");
    }
    let mut normalized = String::with_capacity(trimmed.len().min(MAX_HANDLE_LEN));
    for b in trimmed.bytes() {
        if matches!(b, b' ' | b'\t') {
            continue;
        }
        if !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) {
            return Err("handle may only contain ASCII letters, digits, '.', '_' or '-'");
        }
        if normalized.len() >= MAX_HANDLE_LEN {
            return Err("handle must be 1..=32 ASCII characters");
        }
        normalized.push(b.to_ascii_lowercase() as char);
    }
    if normalized.is_empty() {
        return Err("handle must be 1..=32 ASCII characters");
    }
    if normalized.starts_with('.') {
        return Err("handle cannot start with '.'");
    }
    Ok(normalized)
}

/// Normalizes and validates a user- or CLI-supplied terminal handle.
///
/// Automatically downgrades uppercase and internal ASCII spaces (e.g. `"Claude 01"` ->
/// `"claude01"`, `"Anti Gravity 02"` -> `"antigravity02"`) and rejects reserved names
/// (`all`, `human`, `system`).
pub fn normalize_handle(raw: &str) -> Result<String, &'static str> {
    let normalized = normalize_handle_token(raw)?;
    if matches!(normalized.as_str(), "all" | "human" | "system") {
        return Err("handle cannot be a reserved name (all, human, system)");
    }
    Ok(normalized)
}

/// Extracts a lowercase ASCII handle base prefix (keeping `[a-z0-9._-]` consistently with
/// [`normalize_handle_token`], never starting with `.`) and an optional explicit positive
/// trailing number (`1..=99_999_999`).
fn parse_preferred(preferred: Option<&str>) -> (String, Option<u32>) {
    let Some(raw) = preferred else {
        return (DEFAULT_HANDLE_PREFIX.to_owned(), None);
    };
    let slug: String = raw
        .trim()
        .trim_start_matches('@')
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        .map(|b| b.to_ascii_lowercase() as char)
        .collect();
    let slug = slug.trim_start_matches('.');
    if slug.is_empty() {
        return (DEFAULT_HANDLE_PREFIX.to_owned(), None);
    }
    let digit_start = slug
        .bytes()
        .rposition(|b| !b.is_ascii_digit())
        .map_or(0, |idx| idx + 1);
    let (raw_base, raw_digits) = slug.split_at(digit_start);
    if raw_base.is_empty() || !raw_base.bytes().any(|b| b.is_ascii_alphanumeric()) {
        return (DEFAULT_HANDLE_PREFIX.to_owned(), None);
    }
    let base: String = raw_base.chars().take(MAX_BASE_LEN).collect();
    if matches!(base.as_str(), "all" | "human" | "system") {
        return (DEFAULT_HANDLE_PREFIX.to_owned(), None);
    }
    let explicit_num = if raw_digits.is_empty() {
        None
    } else {
        raw_digits
            .parse::<u32>()
            .ok()
            .filter(|&n| (1..=MAX_NUMBER).contains(&n))
    };
    (base, explicit_num)
}

fn format_numbered(base: &str, n: u32) -> String {
    format!("{base}{n:02}")
}

/// Allocates a unique lowercase numbered handle not present in `used` (case-insensitive).
///
/// - `preferred = None` -> smallest unused `term01`, `term02`, ...
/// - `preferred = Some("Anti Gravity")` -> `antigravity01`, `antigravity02`, ...
/// - `preferred = Some("Claude Code")` -> `claudecode01`, `claudecode02`, ...
/// - `preferred = Some("Claude 01")` -> `claude01` if free, advancing to `claude02`, ... on collision.
/// - Explicit numbers above `99_999_999` (8 digits) or exhausted high ranges wrap cleanly to the
///   smallest unused slot starting at `01` so the result always stays `<= 32` bytes and unique.
pub fn allocate_handle<'a>(
    preferred: Option<&str>,
    used: impl IntoIterator<Item = &'a str>,
) -> String {
    let taken: HashSet<String> = used
        .into_iter()
        .filter_map(|s| normalize_handle_token(s).ok())
        .collect();
    let (base, explicit_num) = parse_preferred(preferred);
    let start = explicit_num.unwrap_or(1);
    for n in (start..=MAX_NUMBER).chain(1..start) {
        let candidate = format_numbered(&base, n);
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    format_numbered(DEFAULT_HANDLE_PREFIX, 1)
}

/// Returns true when `current` already belongs to the numbered handle family for `preferred`
/// (e.g. `codex01` / `codex02` matches `"Codex"`, `a-b01` matches `"a-b"` without matching `ab01`),
/// preventing repeated `board status` calls from churning a terminal's handle.
#[cfg(any(unix, test))]
pub fn handle_matches_preferred(current: &str, preferred: &str) -> bool {
    let Ok(norm) = normalize_handle(current) else {
        return false;
    };
    let (base, _) = parse_preferred(Some(preferred));
    let Some(suffix) = norm.strip_prefix(&base) else {
        return false;
    };
    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_downgrades_case_and_spaces_and_rejects_reserved_or_invalid() {
        assert_eq!(normalize_handle("Claude 01").unwrap(), "claude01");
        assert_eq!(
            normalize_handle(" @Anti Gravity 02 ").unwrap(),
            "antigravity02"
        );
        assert_eq!(normalize_handle("Claude Code").unwrap(), "claudecode");
        assert_eq!(normalize_handle("review_1").unwrap(), "review_1");
        assert_eq!(normalize_handle("my-agent.2").unwrap(), "my-agent.2");
        assert_eq!(normalize_handle("a-b 01").unwrap(), "a-b01");
        assert!(normalize_handle("").is_err());
        assert!(normalize_handle("   ").is_err());
        assert!(normalize_handle("@").is_err());
        assert!(normalize_handle(".hidden").is_err());
        assert!(normalize_handle("..").is_err());
        assert!(normalize_handle("all").is_err());
        assert!(normalize_handle("@Human").is_err());
        assert!(normalize_handle("SYSTEM").is_err());
        assert!(normalize_handle("Claude\n01").is_err());
        assert!(normalize_handle("中文").is_err());
        assert!(normalize_handle("*").is_err());
        assert!(normalize_handle(&"a".repeat(33)).is_err());
    }

    #[test]
    fn normalize_handle_token_allows_reserved_actors_and_rejects_wildcards_or_leading_dot() {
        assert_eq!(normalize_handle_token(" @ALL ").unwrap(), "all");
        assert_eq!(normalize_handle_token("Human").unwrap(), "human");
        assert_eq!(normalize_handle_token("system").unwrap(), "system");
        assert_eq!(normalize_handle_token("Claude 01").unwrap(), "claude01");
        assert!(normalize_handle_token(".dot").is_err());
        assert!(normalize_handle_token("*").is_err());
        assert!(normalize_handle_token("").is_err());
        assert!(normalize_handle_token("bad\nactor").is_err());
    }

    #[test]
    fn allocate_handle_numbers_from_smallest_free_and_respects_bounds_and_separators() {
        assert_eq!(allocate_handle(None, std::iter::empty()), "term01");
        assert_eq!(allocate_handle(None, ["term01", "term03"]), "term02");
        assert_eq!(
            allocate_handle(Some("Anti Gravity"), std::iter::empty()),
            "antigravity01"
        );
        assert_eq!(
            allocate_handle(Some("Anti Gravity"), ["antigravity01"]),
            "antigravity02"
        );
        assert_eq!(
            allocate_handle(Some("Claude Code"), std::iter::empty()),
            "claudecode01"
        );
        assert_eq!(
            allocate_handle(Some("Claude 01"), std::iter::empty()),
            "claude01"
        );
        assert_eq!(
            allocate_handle(Some("Claude 01"), ["Claude 01"]),
            "claude02"
        );
        assert_eq!(
            allocate_handle(Some("L Codex 01"), std::iter::empty()),
            "lcodex01"
        );
        assert_eq!(allocate_handle(Some("Claude 02"), ["claude02"]), "claude03");
        // Separator consistency: `a-b` allocates `a-b01` (matching `normalize_handle("a-b 01")`),
        // never colliding with or silently rewriting to `ab01`.
        assert_eq!(allocate_handle(Some("a-b"), std::iter::empty()), "a-b01");
        assert_eq!(allocate_handle(Some("a-b 01"), ["a-b01"]), "a-b02");
        // Leading dots are stripped; reserved/punctuation-only/digit-only/non-ASCII fall back to `term`.
        assert_eq!(
            allocate_handle(Some(".agent"), std::iter::empty()),
            "agent01"
        );
        assert_eq!(allocate_handle(Some("---01"), std::iter::empty()), "term01");
        assert_eq!(allocate_handle(Some("all"), std::iter::empty()), "term01");
        assert_eq!(allocate_handle(Some("Human"), std::iter::empty()), "term01");
        assert_eq!(allocate_handle(Some("01"), std::iter::empty()), "term01");
        assert_eq!(allocate_handle(Some("中文"), std::iter::empty()), "term01");

        // Extreme length & numeric bounds: 24-byte base + 8-digit cap always <= 32 bytes.
        let long_base = "a".repeat(40);
        let max_valid = allocate_handle(Some(&format!("{long_base}99999999")), std::iter::empty());
        assert_eq!(max_valid.len(), MAX_HANDLE_LEN);
        assert!(max_valid.ends_with("99999999"));
        assert!(normalize_handle(&max_valid).is_ok());

        // Collision at MAX_NUMBER wraps cleanly to smallest unused slot (never repeating taken 01).
        let wrapped = allocate_handle(Some("claude99999999"), ["claude99999999", "claude01"]);
        assert_eq!(wrapped, "claude02");

        // Numbers above 8 digits (> MAX_NUMBER) or u32 overflow fall back to smallest free slot.
        assert_eq!(
            allocate_handle(Some("claude100000000"), ["claude01"]),
            "claude02"
        );
        assert_eq!(
            allocate_handle(Some("claude99999999999999999999"), std::iter::empty()),
            "claude01"
        );
    }

    #[test]
    fn handle_matches_preferred_recognizes_existing_family_and_preserves_separators() {
        assert!(handle_matches_preferred("codex01", "Codex"));
        assert!(handle_matches_preferred("codex02", "Codex"));
        assert!(handle_matches_preferred("claude01", "Claude 01"));
        assert!(handle_matches_preferred("claudecode01", "Claude Code"));
        assert!(handle_matches_preferred("antigravity02", "Anti Gravity"));
        assert!(handle_matches_preferred("a-b01", "a-b"));
        assert!(!handle_matches_preferred("ab01", "a-b"));
        assert!(!handle_matches_preferred("term01", "Codex"));
        assert!(!handle_matches_preferred("codex01", "Claude Code"));
        assert!(!handle_matches_preferred("customfox", "Codex"));
    }
}
