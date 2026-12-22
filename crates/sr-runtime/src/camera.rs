//! A "next view" control on top of the game's own view keys (Screamer, F1 .. F4).
//!
//! The view routine (STARTH `19ae8`, once per frame) walks a table of seven views (`101da4`, 20 bytes each: +0 the
//! F key, 0 = F1, 9 = none) and keeps the current one's number in the player's view record (`110a20`) at +84h:
//! 0 bumper (F1), 1 cockpit (F2), 2 chase (F3, the start view), 6 far chase (F4); 3 to 5 have no key. It reads the
//! keys only while bits 0-1 of the race flags (`118e1c`) are set and bit 13 is clear: tested here too, so that no F
//! key reaches the menus.

use crate::mem;
use std::sync::atomic::{AtomicU32, Ordering};

/// STARTH's addresses (STARTL's are 4 lower).
const VIEW: u32 = 0x110a20 + 0x84;
const RACE_FLAGS: u32 = 0x118e1c;
/// The four views in order: (number, F key scancode).
const VIEWS: [(u32, u8); 4] = [(0, 0x3b), (1, 0x3c), (2, 0x3d), (6, 0x3e)];

/// Run-time addresses of the view number and the race flags (0 until the game is loaded).
static AT: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

pub fn install(m: &crate::Machine, startl: bool) {
    let lower = if startl { 4 } else { 0 };
    for (at, link) in AT.iter().zip([VIEW, RACE_FLAGS]) {
        at.store(m.img.link(link - lower), Ordering::Relaxed);
    }
}

/// The F key (scancode) that selects the view after the current one; None outside a race or in a view without a
/// key. Reads two dwords of guest memory (any thread).
pub fn next_view_key() -> Option<u8> {
    let [view, flags] = [0, 1].map(|i: usize| AT[i].load(Ordering::Relaxed));
    if view == 0 || flags == 0 {
        return None;
    }
    let (view, flags) = unsafe { (mem::rd32(view), mem::rd32(flags)) };
    key_after(view, flags)
}

fn key_after(view: u32, flags: u32) -> Option<u8> {
    if flags & 3 == 0 || flags & 0x2000 != 0 {
        return None;
    }
    let i = VIEWS.iter().position(|v| v.0 == view)?;
    Some(VIEWS[(i + 1) % VIEWS.len()].1)
}

#[cfg(test)]
mod tests {
    use super::key_after;

    #[test]
    fn views_in_turn_in_a_race_only() {
        // chase (the start view), far chase, bumper, cockpit, chase
        assert_eq!([2, 6, 0, 1].map(|v| key_after(v, 1)), [Some(0x3e), Some(0x3b), Some(0x3c), Some(0x3d)]);
        assert_eq!([3, 4, 5, 7].map(|v| key_after(v, 1)), [None; 4]);
        assert_eq!(key_after(2, 0), None);
        assert_eq!(key_after(2, 0x2001), None);
    }
}
