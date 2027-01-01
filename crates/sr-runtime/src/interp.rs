//! The race's frame rate: frames between the game's steps (`vga::frame_until`, `profile::screamer::scene`), and the
//! limit on them.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

static ENABLED: AtomicBool = AtomicBool::new(false);
static FPS_CAP: AtomicU32 = AtomicU32::new(0);
static VSYNC: AtomicBool = AtomicBool::new(false);

/// Switch interpolated frames on or off (settings; also while running).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Relaxed)
}

/// Limit of presented frames per second when VSync is off (0 = unlimited).
pub fn set_fps_cap(cap: u32) {
    FPS_CAP.store(cap, Relaxed);
}

/// VSync is on: the display paces the frames, the limit does not apply.
pub fn set_vsync(on: bool) {
    VSYNC.store(on, Relaxed);
}

/// The limit in force (0 = none). None with VSync on: waiting for the limit and then for the display misses refreshes
/// (on the Steam Deck a limit of 60 gave 57 to 59 frames a second in place of 60).
pub fn fps_cap() -> u32 {
    limit(FPS_CAP.load(Relaxed), VSYNC.load(Relaxed))
}

fn limit(cap: u32, vsync: bool) -> u32 {
    if vsync { 0 } else { cap }
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_frame_limit_with_vsync() {
        assert_eq!((super::limit(60, true), super::limit(60, false), super::limit(0, false)), (0, 60, 0));
    }
}
