//! Unique [`rune::WakeKey`] identifiers so `poll()` replaces timer deadlines
//! in place instead of appending duplicate entries to Rune's wake queue.

use std::time::Duration;

use rune::{Tx, WakeKey};

pub fn set_delay(tx: &mut Tx, key: WakeKey, delay: Option<Duration>) {
    if let Some(delay) = delay {
        tx.wake_after_key(key, delay);
    } else {
        tx.cancel_wake(key);
    }
}

pub fn set_deadline(tx: &mut Tx, key: WakeKey, deadline: Option<f64>) {
    if let Some(due) = deadline {
        tx.wake_at_key(key, due);
    } else {
        tx.cancel_wake(key);
    }
}

pub const IME_RESET: WakeKey = WakeKey::new(1);
pub const SYNC_OUTPUT: WakeKey = WakeKey::new(3);
pub const LINK_FLASH: WakeKey = WakeKey::new(4);
pub const COMMAND_FLASH: WakeKey = WakeKey::new(5);
pub const CURSOR_BLINK: WakeKey = WakeKey::new(6);
pub const DRAIN_MORE: WakeKey = WakeKey::new(7);
pub const BELL_FLASH: WakeKey = WakeKey::new(8);
pub const TOOLS_TICK: WakeKey = WakeKey::new(9);
pub const OVERVIEW_FLOW: WakeKey = WakeKey::new(10);
pub const RESIZE_HINT: WakeKey = WakeKey::new(11);
pub const TOAST: WakeKey = WakeKey::new(12);
#[cfg(unix)]
pub const RECOVERY: WakeKey = WakeKey::new(13);
pub const LATENCY: WakeKey = WakeKey::new(14);
pub const NOTIFY_CORE: WakeKey = WakeKey::new(15);
pub const NOTIFY_PUSH: WakeKey = WakeKey::new(16);
pub const TRAY: WakeKey = WakeKey::new(17);
pub const NOTIFY_PREVIEW: WakeKey = WakeKey::new(18);
pub const SWITCH_FLASH: WakeKey = WakeKey::new(19);
#[cfg(unix)]
pub const BOARD_RECONNECT: WakeKey = WakeKey::new(20);
