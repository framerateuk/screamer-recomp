//! Virtual PC gameport joystick.
//!
//! The game supports an analog joystick on the standard gameport (port 201h): steering, throttle and brake are read as
//! analog axes, calibrated by the original setup program and stored in `CONFIG\CONTROLS.CFG`.
//!
//! A real gameport is read by timing a one-shot: the game writes the port and counts loop
//! iterations until each axis bit drops, with interrupts disabled. That cannot
//! work on Windows (and would cost thousands of traps per frame), so the two small routines
//! that read the port are replaced. They return what the hardware would have returned:
//! the loop count for an axis and the button bits, for a joystick whose position comes from
//! the host's controller.
//!
//! The counts are chosen to match the calibration written to `CONTROLS.CFG` by the host
//! (see [`controls_cfg::calibrate_device0`]): center [`CENTER`] and scale 1.0, so the game's own conversion
//! `(count - center) * scale` yields exactly the value the host computed, in the game's
//! native range -1023..1023. Everything after that (the game's dead zone, steering curve,
//! clamping) is the original code.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

use crate::Machine;
use crate::cpu::HookFrame;
use crate::hooks::HookResult;

/// The gameport.
pub const PORT: u32 = 0x201;
/// Loop count of an axis at rest.
pub const CENTER: i32 = 1024;
/// Full deflection in the game's units.
pub const FULL: i32 = 1023;

/// Joystick state shared with the host's input thread.
pub struct GamePort {
    axes: [AtomicI32; 4],
    buttons: AtomicU32,
    connected: AtomicBool,
    pub reads: AtomicU32,
}

pub static GAMEPORT: GamePort = GamePort {
    axes: [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)],
    buttons: AtomicU32::new(0),
    connected: AtomicBool::new(false),
    reads: AtomicU32::new(0),
};

impl GamePort {
    /// `axes` in game units (-1023..1023, 0 = centered); `buttons` bit n = button n+1 pressed.
    pub fn set(&self, axes: [i32; 4], buttons: u32, connected: bool) {
        for (a, v) in self.axes.iter().zip(axes) {
            a.store(v.clamp(-FULL, FULL), Ordering::Relaxed);
        }
        self.buttons.store(buttons & 0xf, Ordering::Relaxed);
        self.connected.store(connected, Ordering::Relaxed);
    }

    fn count(&self, axis: usize) -> u32 {
        // a disconnected controller reads as a centered joystick, never as a timeout
        // (which the game would take as full deflection)
        let v = if self.connected.load(Ordering::Relaxed) { self.axes[axis].load(Ordering::Relaxed) } else { 0 };
        (CENTER + v) as u32
    }

    fn buttons(&self) -> u32 {
        if self.connected.load(Ordering::Relaxed) { self.buttons.load(Ordering::Relaxed) } else { 0 }
    }
}

fn axis_of_mask(mask: u32) -> Option<usize> {
    match mask & 0xf {
        1 => Some(0),
        2 => Some(1),
        4 => Some(2),
        8 => Some(3),
        _ => None,
    }
}

/// `buttons(port)` (10257h) -> bits 0-3 = buttons 1-4 pressed (`(in(port) >> 4) ^ 0Fh`).
pub fn read_buttons(_m: &mut Machine, f: &mut HookFrame, _: u32) -> HookResult {
    f.eax = if f.eax == PORT { GAMEPORT.buttons() } else { 0 };
    HookResult::Return(0)
}

/// `axis(mask = 1 << axis, port)` -> `(raw button bits << 12) | count` (10263h).
/// The raw port bits are active low; the caller masks the count with 0FFFh.
pub fn read_axis(_m: &mut Machine, f: &mut HookFrame, _: u32) -> HookResult {
    GAMEPORT.reads.fetch_add(1, Ordering::Relaxed);
    let raw_buttons = (!GAMEPORT.buttons() & 0xf) << 4;
    let count = match (f.edx == PORT, axis_of_mask(f.eax)) {
        (true, Some(axis)) => GAMEPORT.count(axis),
        // no device: the measuring loop runs into its limit (1800h)
        _ => 0x1800,
    };
    f.eax = (raw_buttons << 12) | (count & 0xfff);
    HookResult::Return(0)
}

/// `axis_present(mask, port)` (1021Ah) -> 1 if the axis' one-shot fires and settles.
pub fn axis_present(_m: &mut Machine, f: &mut HookFrame, _: u32) -> HookResult {
    f.eax = (f.edx == PORT && axis_of_mask(f.eax).is_some()) as u32;
    HookResult::Return(0)
}

/// `CONTROLS.CFG` layout (1328 bytes): the player's bindings (6 x 1Ch), axis calibration (4 axes x 10 devices x 1Ch),
/// port of each device (10 dwords).
pub mod controls_cfg {
    pub const SIZE: usize = 1328;
    pub const CALIBRATION: usize = 6 * 0x1c;
    pub const PORTS: usize = CALIBRATION + 40 * 0x1c;

    /// Actions in binding order.
    pub const ACCELERATE: usize = 0;
    pub const BRAKE: usize = 1;
    pub const STEER_LEFT: usize = 2;
    pub const STEER_RIGHT: usize = 3;
    pub const GEAR_UP: usize = 4;
    pub const GEAR_DOWN: usize = 5;

    /// A binding as the game's setup program writes it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Binding {
        Key(u8),
        /// Analog joystick axis (0-3) and the direction that activates the action.
        Axis { axis: u32, dir: i32 },
        /// Joystick button mask (bit n = button n+1).
        Button(u32),
    }

    fn put(cfg: &mut [u8], off: usize, v: [i32; 7]) {
        for (i, x) in v.iter().enumerate() {
            cfg[off + i * 4..off + i * 4 + 4].copy_from_slice(&x.to_le_bytes());
        }
    }

    /// Fields: bound, is axis, device kind (0 analog joystick, 1 keyboard, 2 joypad),
    /// device, axis, direction, key scancode / button mask / axis sensitivity (0 = none).
    pub fn set_binding(cfg: &mut [u8], action: usize, b: Binding) {
        let v = match b {
            Binding::Key(sc) => [1, 0, 1, 0, 0, 1, sc as i32],
            Binding::Axis { axis, dir } => [1, 1, 0, 0, axis as i32, dir, 0],
            Binding::Button(mask) => [1, 0, 0, 0, 0, 1, mask as i32],
        };
        put(cfg, action * 0x1c, v);
    }

    /// Calibration of device 0 (gameport 201h) matching [`super::read_axis`]: every axis
    /// present, centered at [`super::CENTER`], scale 1.0 on both sides. Fields: present,
    /// center, rest (mid of the noise range), noise range, port, scale above center,
    /// scale below center.
    pub fn calibrate_device0(cfg: &mut [u8]) {
        for axis in 0..4 {
            let off = CALIBRATION + (axis * 10) * 0x1c;
            let one = f32::to_bits(1.0) as i32;
            put(cfg, off, [1, super::CENTER, super::CENTER, 1, super::PORT as i32, one, one]);
        }
        cfg[PORTS..PORTS + 4].copy_from_slice(&super::PORT.to_le_bytes());
    }
}
