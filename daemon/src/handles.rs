//! Curated quirky single-word terminal handle pool and normalization rules.
//!
//! Every Retty terminal receives a short, memorable, ASCII-safe handle (e.g. `otter`,
//! `mochi`, `nebula`, `cactus`) that serves as its default Blackboard identity (`@handle`).
//! Handles are strictly Retty-owned session identifiers — zero third-party agent detection.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 108 quirky, distinct, short lowercase single-word handles (3–8 ASCII letters).
pub const HANDLES: &[&str] = &[
    // Critters & creatures
    "otter", "puffin", "alpaca", "ferret", "gecko", "walrus", "lemur", "badger", "pelican",
    "quokka", "narwhal", "mantis", "toucan", "meerkat", "newt", "kiwi", "capy", "sloth", "ibis",
    "lynx", "marmot", "orca", "wombat", "raven", "fox", "koala", "panda", "robin", "heron", "crab",
    "squid", "moth", "kestrel", "firefly", "beetle", "urchin", // Food & treats
    "mochi", "mango", "waffle", "boba", "matcha", "pretzel", "taco", "noodle", "dumpling", "yuzu",
    "kimchi", "udon", "fig", "guava", "lychee", "churro", "scone", "ramen", "tofu", "pickle",
    "papaya", "berry", "cocoa", "ginger", "sesame", "toast", "latte", "plum", "olive", "bagel",
    "donut", "miso", "sorbet", "biscuit", "truffle", "wasabi",
    // Cosmos, nature & tactile objects
    "nebula", "cactus", "comet", "quartz", "zephyr", "cobalt", "pixel", "origami", "aurora",
    "pebble", "clover", "bonsai", "prism", "ember", "velvet", "fjord", "bamboo", "lantern",
    "compass", "marble", "lichen", "cosmos", "solstice", "glacier", "moss", "coral", "topaz",
    "indigo", "anchor", "spark", "acorn", "breeze", "cinder", "dune", "fern", "harbor", "jade",
    "lumen", "meadow", "nova", "opal",
];

const MAX_HANDLE_LEN: usize = 32;
static PICK_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Normalizes and validates a user- or CLI-supplied terminal handle.
/// Strips an optional leading `@` and lowercases ASCII characters.
pub fn normalize_handle(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim().trim_start_matches('@').trim();
    if trimmed.is_empty() || trimmed.len() > MAX_HANDLE_LEN {
        return Err("handle must be 1..=32 ASCII characters");
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err("handle may only contain ASCII letters, digits, '.', '_' or '-'");
    }
    let normalized = trimmed.to_ascii_lowercase();
    if matches!(normalized.as_str(), "all" | "human" | "system") {
        return Err("handle cannot be a reserved name (all, human, system)");
    }
    Ok(normalized)
}

/// Generates a non-cryptographic, well-mixed seed for choosing a fresh handle.
pub fn random_seed() -> u64 {
    let count = PICK_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u64, |d| d.as_nanos() as u64);
    let pid = u64::from(std::process::id());
    splitmix64(nanos ^ (pid.rotate_left(17)) ^ count.wrapping_mul(0x9e37_79b9_7f4a_7c15))
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Picks a unique handle not present in `used` (case-insensitive), starting from a
/// deterministic stride derived from `seed`. Appends `-2`, `-3`, ... only if every
/// base word is already taken.
pub fn pick_unique_handle<'a>(used: impl IntoIterator<Item = &'a str>, seed: u64) -> String {
    let taken: HashSet<String> = used
        .into_iter()
        .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let len = HANDLES.len();
    let start = (splitmix64(seed) as usize) % len;
    // Pick a coprime stride so consecutive draws feel lively instead of alphabetical.
    let stride = 29usize;
    for step in 0..len {
        let candidate = HANDLES[(start + step * stride) % len];
        if !taken.contains(candidate) {
            return candidate.to_owned();
        }
    }
    let base = HANDLES[start];
    for suffix in 2u32.. {
        let candidate = format!("{base}-{suffix}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!("infinite suffix iterator")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wordlist_entries_are_unique_and_valid() {
        let mut seen = HashSet::new();
        assert!(HANDLES.len() >= 100);
        for &word in HANDLES {
            let norm = normalize_handle(word).expect("every built-in handle must be valid");
            assert_eq!(norm, word);
            assert!(seen.insert(word), "duplicate built-in handle: {word}");
        }
    }

    #[test]
    fn normalize_accepts_at_prefix_and_rejects_reserved_or_invalid() {
        assert_eq!(normalize_handle(" @Mochi ").unwrap(), "mochi");
        assert_eq!(normalize_handle("review_1").unwrap(), "review_1");
        assert!(normalize_handle("").is_err());
        assert!(normalize_handle("@").is_err());
        assert!(normalize_handle("all").is_err());
        assert!(normalize_handle("@Human").is_err());
        assert!(normalize_handle("system").is_err());
        assert!(normalize_handle("bad space").is_err());
        assert!(normalize_handle("中文").is_err());
    }

    #[test]
    fn pick_unique_avoids_collisions_and_falls_back_cleanly_when_full() {
        let mut used = Vec::new();
        for i in 0..HANDLES.len() {
            let next = pick_unique_handle(used.iter().map(String::as_str), i as u64);
            assert!(!used.contains(&next));
            used.push(next);
        }
        let overflow = pick_unique_handle(used.iter().map(String::as_str), 7);
        assert!(overflow.ends_with("-2"), "got {overflow}");
        assert!(!used.contains(&overflow));
    }
}
