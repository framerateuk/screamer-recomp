//! The screen of programs that draw their own pixels (Screamer 2's `STARTL.EXE` / `STARTH.EXE`,
//! Screamer): VGA mode 13h and VESA 256-colour modes, shown through the palette (DAC ports).
//!
//! Video memory: the launcher reserves linear A0000h-BFFFFh in the game process (beside the DOS
//! memory at C0000h), and the 64 KB graphics window A0000h-AFFFFh is committed as plain memory. The
//! game's own code writes its pixels there at full speed, without a trap. Mode 13h (320x200) is that
//! window; the VESA modes (640x400, 640x480) are banked through it (int 10h 4F05h, 64 KB
//! granularity): at a bank switch the window goes into the whole frame and the new bank comes out.
//!
//! The picture is shown once per game frame, from the game's frame wait (`frame`, called by the program's
//! profile): through the renderer's 2D picture (`lfb_write`, the game's 4:3 area, sharp pixels) and, for
//! headless tests, as picture files (`SR_VGA_DUMP=DIR[,MS]`: a PPM file at most every MS milliseconds,
//! 1000 by default, when the picture changed).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Machine;
use crate::mem;

/// The graphics window and the reserved region it is in (text memory B8000h stays uncommitted).
pub const WINDOW: u32 = 0x000a_0000;
pub const WINDOW_SIZE: u32 = 0x1_0000;
pub const REGION: (u32, u32) = (0x000a_0000, 0x000c_0000);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Text,
    /// 320x200 in 256 colours, the window itself.
    Mode13,
    /// A VESA 256-colour mode, banked through the window.
    Vesa { number: u16, w: u32, h: u32 },
}

impl Mode {
    pub fn size(self) -> Option<(u32, u32)> {
        match self {
            Mode::Text => None,
            Mode::Mode13 => Some((320, 200)),
            Mode::Vesa { w, h, .. } => Some((w, h)),
        }
    }
}

/// The VESA modes offered: (number, width, height), 256 colours, one line = width bytes.
pub const VESA_MODES: &[(u16, u32, u32)] = &[(0x100, 640, 400), (0x101, 640, 480)];

struct Shared {
    mode: Mode,
    /// VESA: the current bank (64 KB units).
    bank: u32,
    /// VESA: the whole frame; the current bank's part lives in the window.
    frame: Vec<u8>,
    /// 6-bit DAC values.
    palette: [[u8; 3]; 256],
    /// Bumped on every mode set and bank switch (the presenter's change check).
    changes: u64,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared { mode: Mode::Text, bank: 0, frame: Vec::new(), palette: [[0; 3]; 256], changes: 0 });
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Is video memory there (the launcher reserved it and `init` committed the window)?
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn window() -> &'static mut [u8] {
    unsafe { mem::slice_mut(WINDOW, WINDOW_SIZE) }
}

/// Is the launcher's reservation of A0000h-BFFFFh present (or the area part of the program's image)?
fn region_reserved() -> bool {
    if mem::dos_areas_in_image() {
        return true;
    }
    use windows_sys::Win32::System::Memory::{MEM_RESERVE, MEMORY_BASIC_INFORMATION, VirtualQuery};
    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { VirtualQuery(REGION.0 as usize as *const _, &mut mbi, std::mem::size_of_val(&mbi)) } != 0;
    ok && mbi.State == MEM_RESERVE && mbi.AllocationBase as usize as u32 == REGION.0
}

/// Commit the graphics window and set up the presenter (with the renderer the program was given).
pub fn init(m: &mut Machine) -> Result<(), String> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_READWRITE, VirtualAlloc};
    if !region_reserved() {
        return Err("video memory A0000h-BFFFFh is not reserved (start through the launcher): no picture".into());
    }
    if !mem::dos_areas_in_image() {
        let p = unsafe { VirtualAlloc(WINDOW as usize as *const _, WINDOW_SIZE as usize, MEM_COMMIT, PAGE_READWRITE) };
        if p.is_null() {
            return Err(format!("cannot commit video memory: {}", std::io::Error::last_os_error()));
        }
    }
    ENABLED.store(true, Ordering::Relaxed);
    crate::info!("VGA: video memory at {WINDOW:#x}-{:#x} (plain memory, no traps)", WINDOW + WINDOW_SIZE);
    let backend = m.pending_backend.take();
    let dump = std::env::var("SR_VGA_DUMP").ok().map(|v| {
        let (dir, ms) = v.split_once(',').map_or((v.as_str(), 1000), |(d, ms)| (d, ms.trim().parse().unwrap_or(1000)));
        let dir = std::path::PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        (dir, ms)
    });
    *PRESENTER.lock().unwrap() = Some(Presenter {
        backend,
        dump,
        opened: None,
        last_dump: std::time::Instant::now(),
        last_hash: 0,
        dumped: 0,
        pixels: Vec::new(),
        px: Vec::new(),
        mask: Vec::new(),
        frames: 0,
        draw_avg: 0.0,
        slot_avg: 1.0 / 60.0,
        last_report: std::time::Instant::now(),
    });
    Ok(())
}

/// int 10h AH=00h: a BIOS mode. Bit 7 of `al` keeps the memory.
pub fn set_bios_mode(al: u8) {
    let mode = if al & 0x7f == 0x13 { Mode::Mode13 } else { Mode::Text };
    set_mode(mode, al & 0x80 == 0);
}

/// int 10h 4F02h: a VESA mode (BX; bit 15 keeps the memory). False if it is not offered.
pub fn set_vesa_mode(bx: u16) -> bool {
    let number = bx & 0x1ff;
    if number < 0x100 {
        set_bios_mode(number as u8);
        return true;
    }
    let Some(&(_, w, h)) = VESA_MODES.iter().find(|m| m.0 == number) else {
        crate::warn!("VESA: mode {number:03x}h not offered");
        return false;
    };
    if bx & 0x4000 != 0 {
        crate::warn!("VESA: linear frame buffer asked for mode {number:03x}h (not offered)");
        return false;
    }
    set_mode(Mode::Vesa { number, w, h }, bx & 0x8000 == 0);
    true
}

fn set_mode(mode: Mode, clear: bool) {
    let mut s = SHARED.lock().unwrap();
    crate::info!("VGA: mode {mode:?}");
    s.mode = mode;
    s.bank = 0;
    s.changes += 1;
    if let Mode::Vesa { w, h, .. } = mode {
        s.frame.resize((w * h).next_multiple_of(WINDOW_SIZE) as usize, 0);
        if clear {
            s.frame.fill(0);
        }
    }
    if clear && enabled() {
        window().fill(0);
    }
}

pub fn mode() -> Mode {
    SHARED.lock().unwrap().mode
}

/// int 10h 4F05h BH=00h: show bank `bank` in the window.
pub fn set_bank(bank: u32) -> bool {
    let mut s = SHARED.lock().unwrap();
    let Mode::Vesa { .. } = s.mode else { return false };
    let banks = s.frame.len() as u32 / WINDOW_SIZE;
    if bank >= banks {
        return false;
    }
    if bank != s.bank && enabled() {
        let old = (s.bank * WINDOW_SIZE) as usize;
        let new = (bank * WINDOW_SIZE) as usize;
        let w = window();
        s.frame[old..old + WINDOW_SIZE as usize].copy_from_slice(w);
        w.copy_from_slice(&s.frame[new..new + WINDOW_SIZE as usize]);
        s.bank = bank;
        s.changes += 1;
        BANK_SWITCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    true
}

pub fn bank() -> u32 {
    SHARED.lock().unwrap().bank
}

/// The picture as shown now: size and palette indices (diagnostics).
pub fn picture() -> Option<(u32, u32, Vec<u8>)> {
    let s = SHARED.lock().unwrap();
    let mut px = Vec::new();
    let (w, h, _) = snapshot(&s, &mut px)?;
    Some((w, h, px))
}

/// The presenter's copy of the palette (6-bit DAC values).
pub fn palette() -> [[u8; 3]; 256] {
    SHARED.lock().unwrap().palette
}

/// A DAC entry was written (port 3C9h): the presenter's copy of the palette.
pub fn dac_entry(index: u8, rgb: [u8; 3]) {
    SHARED.lock().unwrap().palette[index as usize] = rgb;
}

/// int 10h 4F00h: the controller information (VbeInfoBlock, 256 bytes at `host`; real-mode
/// address `rm_seg:rm_off`), with the mode list inside the block's reserved area.
pub fn write_controller_info(host: u32, rm_seg: u16, rm_off: u16) {
    let b = unsafe { mem::slice_mut(host, 256) };
    b.fill(0);
    b[0..4].copy_from_slice(b"VESA");
    b[4..6].copy_from_slice(&0x0102u16.to_le_bytes());
    // OEM string and mode list in the reserved area (real-mode far pointers into this block)
    let oem = b"Retrodeck VGA\0";
    let oem_at = 0x40u16;
    b[oem_at as usize..oem_at as usize + oem.len()].copy_from_slice(oem);
    let list_at = 0x60u16;
    b[6..8].copy_from_slice(&rm_off.wrapping_add(oem_at).to_le_bytes());
    b[8..10].copy_from_slice(&rm_seg.to_le_bytes());
    b[0x0e..0x10].copy_from_slice(&rm_off.wrapping_add(list_at).to_le_bytes());
    b[0x10..0x12].copy_from_slice(&rm_seg.to_le_bytes());
    let mut at = list_at as usize;
    for &(n, _, _) in VESA_MODES {
        b[at..at + 2].copy_from_slice(&n.to_le_bytes());
        at += 2;
    }
    b[at..at + 2].copy_from_slice(&0xffffu16.to_le_bytes());
    b[0x12..0x14].copy_from_slice(&((VESA_MODES.iter().map(|m| m.1 * m.2).max().unwrap_or(0).div_ceil(WINDOW_SIZE)) as u16).to_le_bytes()); // memory, 64 KB units
}

/// int 10h 4F01h: the ModeInfoBlock of a mode (256 bytes at `host`). False if not offered.
pub fn write_mode_info(host: u32, number: u16) -> bool {
    let Some(&(_, w, h)) = VESA_MODES.iter().find(|m| m.0 == number & 0x1ff) else { return false };
    let b = unsafe { mem::slice_mut(host, 256) };
    b.fill(0);
    b[0x00..0x02].copy_from_slice(&0x001bu16.to_le_bytes()); // supported, extra info, colour, graphics
    b[0x02] = 0x07; // window A: there, readable, writable
    b[0x04..0x06].copy_from_slice(&64u16.to_le_bytes()); // granularity, KB
    b[0x06..0x08].copy_from_slice(&64u16.to_le_bytes()); // window size, KB
    b[0x08..0x0a].copy_from_slice(&0xa000u16.to_le_bytes());
    b[0x10..0x12].copy_from_slice(&(w as u16).to_le_bytes()); // bytes per line
    b[0x12..0x14].copy_from_slice(&(w as u16).to_le_bytes());
    b[0x14..0x16].copy_from_slice(&(h as u16).to_le_bytes());
    b[0x16] = 8;
    b[0x17] = 16;
    b[0x18] = 1; // planes
    b[0x19] = 8; // bits per pixel
    b[0x1a] = 1; // banks (in the CGA sense)
    b[0x1b] = 4; // packed pixel
    b[0x1e] = 1;
    true
}

/// int 10h 4Fxxh (protected mode, or real mode through DPMI 0300h with `buf` = the host address
/// of ES:DI, with ES and DI themselves). Returns AX; BX / DX as changed.
pub fn vesa(ax: u16, bx: &mut u16, cx: u16, dx: &mut u16, buf: Option<(u32, u16, u16)>) -> u16 {
    match ax {
        0x4f00 => match buf {
            Some((host, seg, off)) => {
                write_controller_info(host, seg, off);
                0x004f
            }
            None => 0x014f,
        },
        0x4f01 => match buf {
            Some((host, _, _)) if write_mode_info(host, cx) => 0x004f,
            _ => 0x014f,
        },
        0x4f02 => {
            if set_vesa_mode(*bx) { 0x004f } else { 0x014f }
        }
        0x4f03 => {
            *bx = match mode() {
                Mode::Text => 0x03,
                Mode::Mode13 => 0x13,
                Mode::Vesa { number, .. } => number,
            };
            0x004f
        }
        0x4f05 => {
            if *bx & 0xff != 0 {
                return 0x014f; // window B: none
            }
            if *bx & 0xff00 == 0 {
                if set_bank(*dx as u32) { 0x004f } else { 0x014f }
            } else {
                *dx = bank() as u16;
                0x004f
            }
        }
        _ => {
            crate::debug!("VESA function {ax:04x}h not supported");
            0x0100
        }
    }
}

/// Copy the picture into `out` (reused; no allocation once it has grown) and return its size and
/// palette, or None in text mode.
fn snapshot(s: &Shared, out: &mut Vec<u8>) -> Option<(u32, u32, [[u8; 3]; 256])> {
    let (w, h) = s.mode.size()?;
    let n = (w * h) as usize;
    out.resize(n, 0);
    match s.mode {
        Mode::Mode13 => out.copy_from_slice(&window()[..n]),
        Mode::Vesa { .. } => {
            out.copy_from_slice(&s.frame[..n]);
            let at = (s.bank * WINDOW_SIZE) as usize;
            if at < n {
                let k = (n - at).min(WINDOW_SIZE as usize);
                out[at..at + k].copy_from_slice(&window()[..k]);
            }
        }
        Mode::Text => return None,
    }
    Some((w, h, s.palette))
}

fn rgb8(c: [u8; 3]) -> [u8; 3] {
    c.map(|v| (v << 2) | (v >> 4))
}

/// Shows the frames: on the guest thread, at the game's frame point (`frame`), as the Glide layer
/// shows its frames at the buffer swap. (A presenter thread of its own, copying the picture 70 times a
/// second, made Wine's exception dispatch on the guest thread fail now and then under WoW64: the
/// process ended without a word while the game loaded its sounds, 18 Dec 2026.)
struct Presenter {
    backend: Option<Box<dyn crate::glide::Backend>>,
    dump: Option<(std::path::PathBuf, u64)>,
    opened: Option<(u32, u32)>,
    last_dump: std::time::Instant,
    last_hash: u64,
    dumped: u32,
    pixels: Vec<u8>,
    px: Vec<u16>,
    mask: Vec<bool>,
    /// frames shown since the last debug report, and when that was
    frames: u32,
    /// Running average of a frame's composing time (seconds), for the in-between frames' timing.
    draw_avg: f64,
    /// The time between the display's refreshes as seen (the waits for a free slot), seconds.
    slot_avg: f64,
    last_report: std::time::Instant,
}

/// Debug report counters: frames shown from the retrace wait (`profile::s2_soft`), bank switches.
pub static RETRACE_FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static BANK_SWITCHES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

static PRESENTER: Mutex<Option<Presenter>> = Mutex::new(None);

/// A 3D layer drawn under the picture: called at every shown frame with the open backend, the picture's size
/// and its pixels (palette indices, which it may change: a frame tag it put there); draws the layer and returns
/// the indices where it shows through, or None (the picture alone).
pub type Underlay = fn(&mut dyn crate::glide::Backend, (u32, u32), &mut [u8]) -> Option<Layer>;

/// Where the 3D layer shows through the picture: `key` as it is; each of `shades` (index, alpha 0-255, 0 =
/// unused) darkened by black at that alpha (the game's translucent boxes and shadows drawn over the key).
#[derive(Clone, Copy, Debug)]
pub struct Layer {
    pub key: u8,
    pub shades: [(u8, u8); 4],
    /// Black over the whole 3D layer, alpha 0-255 (a fade).
    pub dim: u8,
}

impl Layer {
    fn through(&self, i: u8) -> bool {
        i == self.key || self.shades.iter().any(|s| s.1 != 0 && s.0 == i)
    }

    fn alpha(&self, i: u8) -> Option<u8> {
        self.shades.iter().find(|s| s.1 != 0 && s.0 == i).map(|s| s.1)
    }

    /// The black layers under the shaded pixels. Shading across the picture's whole width (the "Play again?"
    /// screen) is one layer stretched over the widescreen sides too; otherwise each shaded box (the minimap's)
    /// is its own layer, anchored with the HUD element over it (`parts`, the picture's own pixels).
    fn shade_sprites(&self, pixels: &[u8], w: u32, h: u32, parts: &[crate::glide::LfbPart]) -> Vec<crate::glide::Sprite2D> {
        let shaded: Vec<bool> = pixels.iter().map(|&i| self.alpha(i).is_some()).collect();
        let row_used: Vec<bool> = (0..h as usize).map(|y| shaded[y * w as usize..][..w as usize].iter().any(|&s| s)).collect();
        let col_any = |y0: u32, y1: u32| -> Vec<bool> { (0..w).map(|x| (y0..y1).any(|y| shaded[(y * w + x) as usize])).collect() };
        let whole = col_any(0, h);
        if whole.first() == Some(&true) && whole.last() == Some(&true) {
            return self.shade_sprite(pixels, w, (0, 0, w, h), 2).into_iter().collect();
        }
        let mut out = Vec::new();
        for (y0, y1) in crate::glide::runs(&row_used, 4) {
            for (x0, x1) in crate::glide::runs(&col_any(y0, y1), crate::glide::LFB_ELEMENT_GAP) {
                let overlap = |p: &crate::glide::LfbPart| {
                    let ox = x1.min(p.x1).saturating_sub(x0.max(p.x0));
                    let oy = y1.min(p.y1).saturating_sub(y0.max(p.y0));
                    ox as u64 * oy as u64
                };
                let anchor = match parts.iter().filter(|p| overlap(p) > 0).max_by_key(|p| overlap(p)) {
                    Some(p) => p.anchor,
                    None => hud_anchor(x0, x1, w),
                };
                out.extend(self.shade_sprite(pixels, w, (x0, y0, x1, y1), anchor));
            }
        }
        out
    }

    /// The black layer under the shaded pixels within `rect`, cut to their bounding box.
    fn shade_sprite(&self, pixels: &[u8], w: u32, rect: (u32, u32, u32, u32), anchor: i32) -> Option<crate::glide::Sprite2D> {
        let alpha = |i: u8| self.alpha(i);
        let (mut x0, mut y0, mut x1, mut y1) = (rect.2, rect.3, rect.0, rect.1);
        for y in rect.1..rect.3 {
            for x in rect.0..rect.2 {
                if alpha(pixels[(y * w + x) as usize]).is_some() {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
                }
            }
        }
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let (bw, bh) = (x1 - x0, y1 - y0);
        let mut rgba = Vec::with_capacity((bw * bh) as usize);
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ ((x0 as u64) << 48 | (y0 as u64) << 32 | (bw as u64) << 16 | bh as u64);
        for y in y0..y1 {
            let row = &pixels[(y * w + x0) as usize..(y * w + x1) as usize];
            // under the picture's own pixels (text over the shade) the layer carries the shade beside them: they
            // hide it anyway, and a hole there shows the 3D undimmed when the layer is stretched over the
            // widescreen sides (ghost letters 1.2 times wide around "Play again?")
            let mut carry = row.iter().find(|&&i| self.through(i)).map_or(0, |&i| alpha(i).unwrap_or(0));
            for &i in row {
                let a = if i == self.key {
                    0
                } else if let Some(a) = alpha(i) {
                    a
                } else {
                    carry
                };
                carry = a;
                hash = (hash ^ a as u64).wrapping_mul(0x0100_0000_01b3);
                rgba.push((a as u32) << 24);
            }
        }
        let pic = std::sync::Arc::new(crate::glide::Picture { key: hash, w: bw, h: bh, rgba });
        Some(crate::glide::Sprite2D { pic, dst: [x0 as f32, y0 as f32, bw as f32, bh as f32], clip: [x0 as i32, y0 as i32, x1 as i32, y1 as i32], anchor })
    }

    /// Black over the whole view (widescreen sides included) for `dim`.
    fn dim_sprite(&self, w: u32, h: u32) -> Option<crate::glide::Sprite2D> {
        if self.dim == 0 {
            return None;
        }
        let (pw, ph) = (128u32, 96u32);
        let rgba = vec![(self.dim as u32) << 24; (pw * ph) as usize];
        let pic = std::sync::Arc::new(crate::glide::Picture { key: 0xd1a0_0000_0000_0000 | self.dim as u64, w: pw, h: ph, rgba });
        Some(crate::glide::Sprite2D { pic, dst: [0.0, 0.0, w as f32, h as f32], clip: [0, 0, w as i32, h as i32], anchor: 2 })
    }
}
/// The side a HUD element over picture columns `x0..x1` follows in a widescreen view (`crate::glide::hud_anchor`,
/// in 640 columns).
fn hud_anchor(x0: u32, x1: u32, w: u32) -> i32 {
    let k = 640.0 / w.max(1) as f32;
    crate::glide::hud_anchor(x0 as f32 * k, (x1 - 1) as f32 * k)
}

/// The picture over the 3D layer split into HUD elements (bands of rows, then runs of columns, separated by
/// empty space: `mask` marks the picture's own pixels), each anchored to its side as in Screamer 2's race view:
/// lap, times and minimap follow the left edge, position and speedometer the right, the rest stays centred.
fn hud_parts(mask: &[bool], w: u32, h: u32) -> Vec<crate::glide::LfbPart> {
    let row_used: Vec<bool> = (0..h as usize).map(|y| mask[y * w as usize..][..w as usize].iter().any(|&m| m)).collect();
    let mut parts = Vec::new();
    for (y0, y1) in crate::glide::runs(&row_used, 4) {
        let col_used: Vec<bool> = (0..w).map(|x| (y0..y1).any(|y| mask[(y * w + x) as usize])).collect();
        for (x0, x1) in crate::glide::runs(&col_used, crate::glide::LFB_ELEMENT_GAP) {
            // a full-width element (a bar or a whole screen of text) stays where it is
            let anchor = if x0 == 0 && x1 == w { 0 } else { hud_anchor(x0, x1, w) };
            parts.push(crate::glide::LfbPart { x0, x1, y0, y1, anchor });
        }
    }
    parts
}

static UNDERLAY: std::sync::OnceLock<Underlay> = std::sync::OnceLock::new();

pub fn set_underlay(f: Underlay) {
    let _ = UNDERLAY.set(f);
}

static FRAMES_SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Frames shown so far.
pub fn frames_shown() -> u32 {
    FRAMES_SHOWN.load(std::sync::atomic::Ordering::Relaxed)
}

static SHOW_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// When the frame being composed is expected on screen (the in-between frames' time; now if none).
pub fn show_at() -> std::time::Instant {
    SHOW_AT.lock().unwrap().unwrap_or_else(std::time::Instant::now)
}

/// When the last frame shown was expected on screen, for `frame_again`.
static LAST_SHOW: Mutex<Option<std::time::Instant>> = Mutex::new(None);
static STANDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The frame being composed is the last one again (`frame_again`).
pub fn standing_still() -> bool {
    STANDING.load(std::sync::atomic::Ordering::Relaxed)
}

/// The game stands still (the settings are open): show the last frame again, the same moment, composed anew (a
/// changed graphics option shows on it at once). Not one of the game's frames (`frames_shown`). Guest thread only.
pub fn frame_again() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut guard = PRESENTER.lock().unwrap();
    let Some(p) = guard.as_mut() else { return };
    *SHOW_AT.lock().unwrap() = *LAST_SHOW.lock().unwrap();
    STANDING.store(true, Relaxed);
    let picture = compose(p, false);
    STANDING.store(false, Relaxed);
    *SHOW_AT.lock().unwrap() = None;
    if let (Some(_), Some(b)) = (picture, p.backend.as_mut()) {
        b.swap(1);
    }
}

/// The game finished a frame (its frame wait): show the picture. Guest thread only.
pub fn frame() {
    frame_until(None);
}

/// As `frame`; with `next` (60 fps, the native view: when the game's next picture could be composed, its step due
/// plus its work) the picture is shown at every display refresh until then, each time over the 3D layer as it will
/// look when on screen (the underlay's in-between frames). At each refresh the display can take a frame: if the
/// game's next picture is ready before the refresh after it, the game goes on (its picture takes that refresh);
/// else an in-between frame is drawn for this one.
pub fn frame_until(next: Option<std::time::Instant>) {
    use std::time::{Duration, Instant};
    FRAMES_SHOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut guard = PRESENTER.lock().unwrap();
    let Some(p) = guard.as_mut() else { return };
    let mut shown = false;
    let mut last_slot: Option<Instant> = None;
    let mut last_swap = Instant::now();
    for _ in 0..12 {
        let est = Duration::from_secs_f64(p.draw_avg.max(0.001));
        let mut at = Instant::now() + est;
        if let Some(nr) = next {
            // the frame rate limit (VSync off: then the display takes every frame at once)
            let cap = crate::interp::fps_cap();
            if shown && cap > 0 {
                std::thread::sleep((last_swap + Duration::from_secs_f64(1.0 / cap as f64)).saturating_duration_since(Instant::now()));
            }
            let Some(b) = p.backend.as_mut() else { break };
            let ready = b.wait_ready(Duration::from_millis(50));
            let t = Instant::now();
            if let Some(l) = last_slot {
                let gap = (t - l).as_secs_f64();
                if (0.002..0.05).contains(&gap) {
                    p.slot_avg = p.slot_avg * 0.9 + gap * 0.1;
                }
            }
            let slot = Duration::from_secs_f64(p.slot_avg);
            if shown && (!ready || nr + est + Duration::from_millis(2) <= t + slot) {
                break;
            }
            last_slot = Some(t);
            // (shown at the refresh after this one)
            at = t + slot;
        }
        let t0 = Instant::now();
        *SHOW_AT.lock().unwrap() = Some(at);
        *LAST_SHOW.lock().unwrap() = Some(at);
        let Some((w, h, pal)) = compose(p, !shown) else { break };
        let took = t0.elapsed().as_secs_f64();
        p.draw_avg = if p.draw_avg == 0.0 { took } else { p.draw_avg * 0.9 + took * 0.1 };
        let Some(b) = p.backend.as_mut() else { break };
        b.swap(if next.is_some() { 0 } else { 1 });
        last_swap = Instant::now();
        if !shown {
            dump(p, w, h, &pal);
        }
        shown = true;
        if next.is_none() {
            break;
        }
    }
    *SHOW_AT.lock().unwrap() = None;
}

/// The picture from video memory over the 3D layer, given to the backend (not shown yet). `first`: the game's new
/// picture (the debug report counts it). None: no picture (text mode, VGA off).
fn compose(p: &mut Presenter, first: bool) -> Option<(u32, u32, [[u8; 3]; 256])> {
    let snap = {
        let s = SHARED.lock().unwrap();
        if enabled() { snapshot(&s, &mut p.pixels) } else { None }
    };
    let (w, h, pal) = snap?;
    if first {
        p.frames += 1;
    }
    if crate::log::enabled(crate::log::Level::Debug) && p.last_report.elapsed().as_secs() >= 2 {
        use std::sync::atomic::Ordering::Relaxed;
        let drawn = p.pixels.iter().filter(|&&i| i != 0).count();
        let colours = pal.iter().filter(|c| **c != [0, 0, 0]).count();
        crate::debug!(
            "VGA: {} frames ({} at the retrace wait), {} bank switches in {:.1} s; {w}x{h}, bank {}, {drawn} of {} pixels not 0, {colours} palette entries not black",
            p.frames,
            RETRACE_FRAMES.swap(0, Relaxed),
            BANK_SWITCHES.swap(0, Relaxed),
            p.last_report.elapsed().as_secs_f32(),
            bank(),
            p.pixels.len()
        );
        p.frames = 0;
        p.last_report = std::time::Instant::now();
    }
    if let Some(b) = p.backend.as_mut() {
        if p.opened != Some((w, h)) {
            if let Err(e) = b.open(w, h) {
                crate::warn!("VGA: renderer: {e}");
            }
            p.opened = Some((w, h));
        }
        // a 3D layer under the picture (Screamer stage 4): the palette index that marks "3D here"
        let layer = UNDERLAY.get().and_then(|f| f(b.as_mut(), (w, h), &mut p.pixels));
        let mut lut = [0u16; 256];
        for (l, &c) in lut.iter_mut().zip(pal.iter()) {
            let [r, g, b] = rgb8(c);
            *l = ((r as u16 >> 3) << 11) | ((g as u16 >> 2) << 5) | (b as u16 >> 3);
        }
        p.px.clear();
        p.px.extend(p.pixels.iter().map(|&i| lut[i as usize]));
        p.mask.clear();
        match layer {
            Some(l) => p.mask.extend(p.pixels.iter().map(|&i| !l.through(i))),
            None => p.mask.resize(p.px.len(), true),
        }
        // over the 3D layer (the race) the HUD's elements follow the widescreen view's edges; a picture of its
        // own (menus) stays whole and centred
        let (parts, sprites) = match &layer {
            Some(l) => {
                let parts = hud_parts(&p.mask, w, h);
                let mut sprites: Vec<_> = l.dim_sprite(w, h).into_iter().collect();
                sprites.extend(l.shade_sprites(&p.pixels, w, h, &parts));
                (parts, sprites)
            }
            None => (vec![crate::glide::LfbPart { x0: 0, x1: w, y0: 0, y1: h, anchor: 0 }], Vec::new()),
        };
        b.lfb_write((0, 0, w, h), &p.px, &p.mask, &parts, None, &sprites);
    }
    Some((w, h, pal))
}

/// `SR_VGA_DUMP` (diagnostics): the picture now and then, when it changed.
fn dump(p: &mut Presenter, w: u32, h: u32, pal: &[[u8; 3]; 256]) {
    if let Some((dir, every)) = &p.dump {
        if p.last_dump.elapsed().as_millis() as u64 >= *every && p.dumped < 2000 {
            p.last_dump = std::time::Instant::now();
            let mut hsh: u64 = 0xcbf2_9ce4_8422_2325;
            for &v in p.pixels.iter().chain(pal.iter().flatten()) {
                hsh = (hsh ^ v as u64).wrapping_mul(0x0100_0000_01b3);
            }
            if hsh != p.last_hash {
                p.last_hash = hsh;
                let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
                for &i in &p.pixels {
                    ppm.extend_from_slice(&rgb8(pal[i as usize]));
                }
                let ms = crate::time::uptime().as_millis();
                let path = dir.join(format!("vga{:04}_{ms:07}ms.ppm", p.dumped));
                if let Err(e) = std::fs::write(&path, ppm) {
                    crate::warn!("VGA dump {}: {e}", path.display());
                }
                if std::env::var_os("SR_VGA_DUMP_RAW").is_some() {
                    // the palette indices too: 768 bytes of 6-bit DAC values, then w x h indices
                    let mut raw: Vec<u8> = pal.iter().flatten().copied().collect();
                    raw.extend_from_slice(&p.pixels);
                    let _ = std::fs::write(path.with_extension("idx"), raw);
                }
                p.dumped += 1;
            }
        }
    }
}
