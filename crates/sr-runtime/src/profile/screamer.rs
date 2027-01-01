//! Screamer (Milestone / Virgin, 1995): `STARTL.EXE` (320x200) and `STARTH.EXE` (640x480 VESA), from the CD's
//! installation. They draw their own pixels (`crate::vga`). Everything is at the program's own link addresses, each
//! hook checking its bytes:
//! * Watcom start-up (DOS/4GW branch) and the gameport joystick;
//! * HMI SOS 3.x timer service (`sosTIMERRegisterEvent` takes far pointers: the game's 100 Hz tick counter callback
//!   ends in `retf`);
//! * the frame timer (wait for 2 ticks, then the elapsed time is the step), the retrace wait and the palette
//!   upload, found by their bytes; and the engine's fs: / gs: table accesses (`screamer_sites.rs`).
//!
//! Sound effects: the HMI SOS 3.x digital functions replaced on the native mixer (`sos_digi`); the
//! launcher's `CONFIG\SETUP.CFG` names a Sound Blaster 16. CD music goes through MSCDEX
//! (`crate::cdaudio`).

use crate::Machine;
use crate::cpu::HookFrame;
use crate::hooks::HookResult;

#[path = "screamer_sites.rs"]
mod sites;
#[path = "screamer_scene.rs"]
pub mod scene;

/// Per program: the start-up table index (`CSTART`), the start-up's link address, the HMI timer functions (Init,
/// UnInit, Register, Alter, Remove, GetRate) and the engine's segment sites.
struct Program {
    cstart: u32,
    cstart_at: u32,
    timer: [u32; 6],
    sites: &'static [(u32, &'static [u8])],
}

const STARTL: Program = Program {
    cstart: 0,
    cstart_at: 0x2ffec,
    timer: [0xc7f95, 0xc8071, 0xc80ab, 0xc82b5, 0xc842c, 0xc85d8],
    sites: sites::SCREAMER_STARTL_SITES,
};

const STARTH: Program = Program {
    cstart: 1,
    cstart_at: 0x3022c,
    timer: [0xc8245, 0xc8321, 0xc835b, 0xc8565, 0xc86dc, 0xc8888],
    sites: sites::SCREAMER_STARTH_SITES,
};

/// Where the HMI library starts (timer events registered from above here are its drivers').
const LIBRARY_START: u32 = 0xc0000;

pub fn install_startl(m: &mut Machine) -> Result<(), String> {
    install(m, &STARTL)
}

pub fn install_starth(m: &mut Machine) -> Result<(), String> {
    install(m, &STARTH)
}

fn install(m: &mut Machine, p: &Program) -> Result<(), String> {
    m.install_hook_arg("cstart: DOS/4GW environment setup", p.cstart_at, CSTART_BYTES, cstart_dos4g, p.cstart)?;

    // HMI SOS 3.x timer service
    use crate::hmi;
    const PRO5: &[u8] = &[0x53, 0x51, 0x56, 0x57, 0x55, 0x89, 0xe5];
    const PRO6: &[u8] = &[0x53, 0x51, 0x52, 0x56, 0x57, 0x55, 0x89, 0xe5];
    let [init, uninit, register, alter, remove, get_rate] = p.timer;
    m.install_hook("sosTIMERInitSystem", init, PRO5, hmi::timer_init)?;
    m.install_hook("sosTIMERUnInitSystem", uninit, PRO6, hmi::timer_uninit)?;
    m.install_hook_arg("sosTIMERRegisterEvent (far)", register, &[0x52, 0x56, 0x57, 0x55, 0x89, 0xe5], hmi::timer_register_far, LIBRARY_START)?;
    m.install_hook("sosTIMERAlterEventRate", alter, PRO5, hmi::timer_alter)?;
    m.install_hook("sosTIMERRemoveEvent", remove, PRO6, hmi::timer_remove)?;
    m.install_hook("sosTIMERGetEventRate", get_rate, PRO6, hmi::timer_get_rate)?;

    // gameport joystick, at the same place in both programs
    use crate::joystick;
    if std::env::var_os("SR_NO_JOYSTICK").is_none() {
        m.install_hook("joystick axis present", 0x1021a, &[0x57, 0x51, 0x53, 0x8b, 0xda], joystick::axis_present)?;
        m.install_hook("joystick buttons", 0x10257, &[0x8b, 0xd0, 0x33, 0xc0, 0xec], joystick::read_buttons)?;
        m.install_hook("joystick axis", 0x10263, &[0x51, 0x57, 0x8b, 0xda, 0x81, 0xeb], joystick::read_axis)?;
    }

    // the moving objects' cull reads the reciprocal table past its end for far objects (crash)
    let cull = if p.cstart == 0 { 0x8a913 } else { 0x8abc3 };
    let at = m.img.link(cull);
    if unsafe { crate::mem::slice(at, CULL_BYTES.len() as u32) } != CULL_BYTES {
        return Err(format!("moving objects' cull at {cull:#x}: original bytes differ"));
    }
    m.install_observer("moving objects' cull: depth past the table", cull, far_depth)?;

    // the controller's (and C's) next view
    crate::camera::install(m, p.cstart == 0);

    // the world as a native scene
    scene::install(m, p.cstart == 0)?;

    // HMI SOS 3.x digital audio on the native mixer (STARTL's library is 2B0h lower than STARTH's)
    crate::sos_digi::install(m, if p.cstart == 0 { 0x2b0 } else { 0 })?;

    // diagnostics: `SR_OBSERVE="link,link,..."` logs registers and stack at those addresses
    if let Ok(list) = std::env::var("SR_OBSERVE") {
        for a in list.split(',').filter_map(|a| u32::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()) {
            if let Err(e) = m.install_observer("observer", a, crate::observe_generic) {
                crate::warn!("{e}");
            }
        }
    }
    if let Err(e) = crate::vga::init(m) {
        crate::warn!("{e}");
    }
    install_timing(m)?;
    install_vga_routines(m)?;

    for (link, bytes) in p.sites {
        m.patch_segment_site(*link, bytes)?;
    }
    crate::info!("segment emulation: {} sites patched", m.seg_sites.len());
    crate::segjit::SegJit::init(m);
    Ok(())
}

/// The Watcom start-up's data, by program (link addresses): the extender flags (two bytes), the selector operand
/// patched in its code, the environment's far pointer (offset, selector), the PSP selector, the end of the image (the
/// command line goes there) and where the start-up goes on.
struct Cstart {
    flags: u32,
    code_sel: u32,
    env: u32,
    psp: u32,
    end: u32,
    resume: u32,
}

/// STARTL's and STARTH's (the same code, found by its bytes).
const CSTART: [Cstart; 2] = [
    Cstart { flags: 0x1042aa, code_sel: 0x3018d, env: 0x1042ad, psp: 0x104288, end: 0x127eb4, resume: 0x300d7 },
    Cstart { flags: 0x1042ae, code_sel: 0x303cd, env: 0x1042b1, psp: 0x10428c, end: 0x127eb8, resume: 0x30317 },
];

/// The start-up code's first bytes: `mov dx, 78h / mov ax, 0FF00h / int 21h`.
const CSTART_BYTES: &[u8] = &[0x66, 0xba, 0x78, 0x00, 0x66, 0xb8, 0x00, 0xff, 0xcd, 0x21];

/// Replaces the DOS/4GW part of Watcom's `cstart_`. The original reads the PSP and the environment through DOS/4GW
/// selectors; here the same results are produced in flat memory: `__Extender` = 1 (DOS/4G) and its subtype 0, the DS
/// slot used by `__GETDS`, the environment pointer and the PSP selector, and the command tail copied to `_end`
/// (rounded to 16) with the program name after it. On resume ESI = program name, EDI = end of the copied data, EBP =
/// "NO87" present.
fn cstart_dos4g(m: &mut Machine, f: &mut HookFrame, which: u32) -> HookResult {
    use crate::mem::{self, FLAT_DS};
    let c = &CSTART[which as usize];
    let l = |a: u32| m.img.link(a);
    unsafe {
        mem::wr8(l(c.flags), 1);
        mem::wr8(l(c.flags + 1), 0);
        mem::wr16(l(c.code_sel), FLAT_DS);
        mem::wr32(l(c.env), m.env_linear);
        mem::wr16(l(c.env + 4), FLAT_DS);
        mem::wr16(l(c.psp), m.dos.psp_sel);
    }
    let dest = (l(c.end) + 15) & !15;
    // empty command tail: "\0", then the program name over the second terminator
    let name = m.program.as_bytes();
    unsafe {
        mem::wr8(dest, 0);
        mem::slice_mut(dest + 1, name.len() as u32).copy_from_slice(name);
        mem::wr8(dest + 1 + name.len() as u32, 0);
    }
    f.esi = dest + 1;
    f.edi = dest + 1 + name.len() as u32 + 1;
    f.ebp = 0;
    crate::debug!("cstart: command line at {dest:#x}, program '{}'", m.program);
    HookResult::Resume(l(c.resume))
}

/// `mov esi, [esi] / sub eax, esi / cmp eax, 0`: the moving objects' cull (STARTH `8abc3`, STARTL `8a913`).
const CULL_BYTES: &[u8] = &[0x8b, 0x36, 0x2b, 0xc6, 0x83, 0xf8, 0x00];

/// The moving objects' cull takes the object's near depth z (eax = depth - radius) and reads the perspective
/// table (`TABS\PERSP01.TAB`, depths -65536 to 127) at z (`mov ebp, [eax*4 + table]`, its address written into
/// the instruction at start-up), before the test that skips objects beyond the far limit (about -44000). Under
/// DOS a car farther than the table read whatever lay before it, harmlessly; here that faults (a crash to the
/// desktop in a race). A depth past the table is clamped to its end: the object is still skipped.
/// Observed before the three instructions: eax is raised so that eax - [esi] is at least -65536.
fn far_depth(_: &mut Machine, f: &mut HookFrame, tramp: u32) -> HookResult {
    let r = unsafe { crate::mem::rd32(f.esi) } as i32;
    if (f.eax as i32).wrapping_sub(r) < -65536 {
        f.eax = r.wrapping_sub(65536) as u32;
    }
    HookResult::Resume(tramp)
}

/// The frame timer's tick counter and where the number of ticks it waits for is in its code.
static TICK_WAIT: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();

/// The vertical retrace wait's loops: `mov dx, 3d0h / add dx, 0ah`, then `in al, dx / test al, 8` until bit 3 is clear
/// and again until it is set.
const RETRACE_LOOPS: &[u8] = &[
    0x66, 0xba, 0xd0, 0x03, 0x66, 0x83, 0xc2, 0x0a, 0xec, 0xa8, 0x08, 0x75, 0xfb, 0xec, 0xa8, 0x08, 0x74, 0xfb,
];

/// Code bytes found once in the code objects.
fn find_unique(m: &Machine, pattern: &[u8], what: &str) -> Result<u32, String> {
    let mut hits = Vec::new();
    for o in m.img.objects.iter().filter(|o| o.code) {
        let code = unsafe { crate::mem::slice(o.addr, o.size) };
        hits.extend(code.windows(pattern.len()).enumerate().filter(|(_, w)| *w == pattern).map(|(i, _)| o.addr + i as u32));
    }
    let [site] = hits[..] else {
        return Err(format!("{what}: {} candidates, expected one", hits.len()));
    };
    Ok(site)
}

/// Code bytes with wildcards (`None`), found once in the code objects.
fn find_masked(m: &Machine, pattern: &[Option<u8>], what: &str) -> Result<u32, String> {
    let mut hits = Vec::new();
    for o in m.img.objects.iter().filter(|o| o.code) {
        let code = unsafe { crate::mem::slice(o.addr, o.size) };
        for (i, w) in code.windows(pattern.len()).enumerate() {
            if w.iter().zip(pattern).all(|(b, p)| p.is_none_or(|p| p == *b)) {
                hits.push(o.addr + i as u32);
            }
        }
    }
    let [site] = hits[..] else {
        return Err(format!("{what}: {} candidates, expected one", hits.len()));
    };
    Ok(site)
}

/// The frame timer: `push ebx / push edx / push ebp / mov ebp, esp / sub esp, 0Ch`, then
/// `mov edx, [ticks] / cmp edx, 2 / jb` back to the load; the elapsed ticks become the step and the
/// counter is reset. Observed at its start: the cooperative timer's ticks, the picture and the run time
/// limit.
///
/// The elapsed-ticks helper (`(now - then)` with wrap-around), which every other wait on the counter
/// calls in its loop (the 30-tick pause when sounds stop, the menus' delays): with the cooperative timer
/// nothing else would advance the counter there, so it is serviced at the wall clock's pace.
fn install_timing(m: &mut Machine) -> Result<(), String> {
    let pattern: Vec<Option<u8>> = [0x53, 0x52, 0x55, 0x89, 0xe5, 0x83, 0xec, 0x0c, 0x8b, 0x15]
        .into_iter()
        .map(Some)
        .chain([None; 4])
        .chain([0x83, 0xfa, 0x02, 0x72, 0xf5].into_iter().map(Some))
        .collect();
    let site = find_masked(m, &pattern, "frame timer")?;
    let counter = unsafe { crate::mem::rd32(site + 10) };
    let _ = TICK_WAIT.set((counter, site + 16));
    let link = m.img.to_link(site).ok_or("frame timer outside the image")?;
    m.install_observer("frame timer (game clock, picture, run time limit)", link, frame_timer)?;
    crate::info!("frame timer at link {link:#x}: ticks at {}", m.where_(counter));

    const ELAPSED: &[u8] = &[0x55, 0x89, 0xe5, 0x83, 0xec, 0x08, 0x89, 0x45, 0xf8, 0x89, 0x55, 0xfc, 0x8b, 0x55, 0xfc, 0x2b, 0x55, 0xf8];
    let site = find_unique(m, ELAPSED, "elapsed ticks")?;
    let link = m.img.to_link(site).ok_or("elapsed ticks outside the image")?;
    m.install_hook("elapsed ticks (waits on the tick counter)", link, ELAPSED, elapsed_ticks)?;

    // The in-race pause menu (Esc) is its own loop: it redraws the screen and reads the arrow keys, Enter and Esc
    // without the frame timer, so ticks, keys and pictures are served at its top as well (where it reads the
    // tick counter for the blinking item: `mov eax, [ticks] / and eax, 10h / mov [ebp-10h], eax / call`).
    let pattern: Vec<Option<u8>> = [Some(0xa1)]
        .into_iter()
        .chain([None; 4])
        .chain([0x83, 0xe0, 0x10, 0x89, 0x45, 0xf0, 0xe8].into_iter().map(Some))
        .collect();
    let site = find_masked(m, &pattern, "pause menu")?;
    let link = m.img.to_link(site).ok_or("pause menu outside the image")?;
    m.install_observer("pause menu loop (clock, keys, picture)", link, pause_menu)?;
    Ok(())
}

/// One pass of the pause menu's loop: the ticks and keys of the wall clock, the picture, about 60 passes a second.
fn pause_menu(m: &mut Machine, _: &mut HookFrame, tramp: u32) -> HookResult {
    if crate::time::cooperative_timer() {
        if let Some(s) = m.sched.as_ref() {
            s.cooperative_frame();
        }
        crate::vga::frame();
        hold(m);
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    crate::stop_point(m);
    HookResult::Resume(tramp)
}

/// The frame timer's start. With the cooperative timer the ticks of the wall clock since the last frame are
/// delivered here (at least the 2 it waits for, then the frame is paced to them): the game takes the elapsed
/// ticks as its step (clamped to 0.2 s), so a slow frame makes a longer step, as on a slow PC, not slower game
/// time. More than 0.1 s behind is dropped. Without it, and in deterministic runs: `tick_wait`.
fn frame_timer(m: &mut Machine, _: &mut HookFrame, tramp: u32) -> HookResult {
    use std::time::{Duration, Instant};
    thread_local! {
        static CLOCK: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
        /// When the last frame went back to the game (60 fps).
        static LEFT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
        /// The game's work per frame, averaged (60 fps).
        static WORK: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::from_millis(5)) };
    }
    if !crate::time::cooperative_timer() {
        return tick_wait(m, tramp);
    }
    note_tick_frame();
    let &(counter, target) = TICK_WAIT.get().unwrap();
    let target = unsafe { crate::mem::rd8(target) } as u32;
    let tick = Duration::from_secs_f64(1.0 / crate::events::BASE_HZ);
    if let Some(s) = m.sched.as_ref() {
        let now = Instant::now();
        // the game's work between two frames (60 fps: when its next picture will be ready)
        if let Some(l) = LEFT.with(|l| l.take()) {
            let took = now - l;
            if took < Duration::from_millis(100) {
                WORK.with(|w| w.set(w.get().mul_f64(0.9) + took.mul_f64(0.1)));
            }
        }
        let mut clock = CLOCK.with(|c| c.get()).unwrap_or(now).max(now - Duration::from_millis(100));
        let mut n = 0;
        while n < 1000 && (unsafe { crate::mem::rd32(counter) } < target || clock + tick <= now) {
            s.virtual_ticks_until(|| false, 1);
            clock += tick;
            n += 1;
        }
        CLOCK.with(|c| c.set(Some(clock)));
        scene::set_step_at(clock);
        if crate::interp::enabled() && scene::smooth_active() {
            // 60 fps: the picture at every display refresh until the game's next picture is due (its step, then
            // its work: as long as the last), each in-between frame of the view where it will be when shown
            let work = WORK.with(|w| w.get());
            crate::vga::frame_until(Some(clock.max(now) + work));
            let clock = clock + hold(m);
            CLOCK.with(|c| c.set(Some(clock)));
            let now = Instant::now();
            if clock > now {
                std::thread::sleep(clock - now);
            }
            crate::stop_point(m);
            LEFT.with(|l| l.set(Some(Instant::now())));
            return HookResult::Resume(tramp);
        }
        if clock > now {
            std::thread::sleep(clock - now);
        }
    }
    crate::vga::frame();
    let held = hold(m);
    CLOCK.with(|c| c.set(c.get().map(|t| t + held)));
    crate::stop_point(m);
    HookResult::Resume(tramp)
}

/// While the settings are open the game stands still at the frame just shown: no ticks, no sound, the same moment
/// shown again. Its clocks go on where they stopped. The time it stood.
pub(super) fn hold(m: &Machine) -> std::time::Duration {
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, Instant};
    let open = || crate::events::MENU_OPEN.load(Relaxed);
    if !open() {
        return Duration::ZERO;
    }
    let start = Instant::now();
    crate::info!("game paused (settings) at tick {}", crate::time::virtual_ticks());
    crate::events::PAUSED.store(true, Relaxed);
    if let Some(a) = &m.audio {
        a.set_paused(true);
    }
    while open() {
        let t = Instant::now();
        crate::vga::frame_again();
        crate::stop_point(m);
        // (the display does not wait with VSync off)
        std::thread::sleep(Duration::from_millis(8).saturating_sub(t.elapsed()));
    }
    if let Some(a) = &m.audio {
        a.set_paused(false);
    }
    crate::events::PAUSED.store(false, Relaxed);
    let held = start.elapsed();
    if let Some(s) = m.sched.as_ref() {
        s.skip_time(held);
    }
    scene::skip_time(held);
    crate::info!("game resumed after {:.1} s at tick {}", held.as_secs_f32(), crate::time::virtual_ticks());
    held
}

/// `elapsed(then, now)`: the original's arithmetic, after serving the timer.
fn elapsed_ticks(m: &mut Machine, f: &mut HookFrame, _: u32) -> HookResult {
    if crate::time::cooperative_timer() {
        if let Some(s) = m.sched.as_ref() {
            s.cooperative_frame();
        }
        std::thread::sleep(std::time::Duration::from_micros(500));
    }
    let (then, now) = (f.eax, f.edx);
    let d = now.wrapping_sub(then);
    f.edx = d;
    f.eax = if now >= then { d } else { !d };
    crate::stop_point(m);
    HookResult::Return(0)
}

/// The retrace wait (`pushad`, `RETRACE_LOOPS`, `popad`) and the palette upload (index 0 to 3C8h, 768 bytes `outsb` to
/// 3C9h): called together whenever the game sets a palette (the fades).
fn install_vga_routines(m: &mut Machine) -> Result<(), String> {
    let mut retrace = vec![0x60];
    retrace.extend_from_slice(RETRACE_LOOPS);
    retrace.extend_from_slice(&[0x61, 0xc3]);
    const PALETTE: &[u8] = &[
        0xfc, 0x66, 0xba, 0xc8, 0x03, 0x2a, 0xc0, 0xee, 0x66, 0xba, 0xc9, 0x03, 0xb9, 0x00, 0x03, 0x00, 0x00, 0x6e, 0xe2, 0xfd,
        0xc3,
    ];
    let r = find_unique(m, &retrace, "retrace wait")?;
    let p = find_unique(m, PALETTE, "palette upload")?;
    let r = m.img.to_link(r).ok_or("retrace wait outside the image")?;
    let p = m.img.to_link(p).ok_or("palette upload outside the image")?;
    let retrace: &'static [u8] = Box::leak(retrace.into_boxed_slice());
    m.install_hook("VGA retrace wait", r, retrace, retrace_wait)?;
    m.install_hook("VGA palette upload", p, PALETTE, palette_upload)?;
    crate::info!("VGA: retrace wait at link {r:#x}, palette upload at link {p:#x}");
    Ok(())
}

thread_local! {
    /// When the tick wait last showed a frame (guest thread).
    static LAST_TICK_FRAME: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
    /// The next 70 Hz retrace (guest thread).
    static NEXT_RETRACE: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// A frame was shown at a tick wait (the retrace wait then leaves presenting to it).
fn note_tick_frame() {
    LAST_TICK_FRAME.with(|t| t.set(Some(std::time::Instant::now())));
}

/// Some screens wait only on the retrace, never on the frame timer (the fades): there the screen is shown and the
/// cooperative timer serviced, at the VGA's 70 Hz.
fn retrace_wait(m: &mut Machine, _f: &mut HookFrame, _arg: u32) -> HookResult {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    // a screen whose frames go through the tick wait: shown and paced there
    if LAST_TICK_FRAME.with(|t| t.get()).is_some_and(|t| now.duration_since(t) < Duration::from_millis(60)) {
        return HookResult::Return(0);
    }
    let period = Duration::from_secs_f64(1.0 / 70.0);
    NEXT_RETRACE.with(|next| {
        let base = next.get().filter(|d| now.saturating_duration_since(*d) < Duration::from_millis(100)).unwrap_or(now);
        let deadline = base + period;
        next.set(Some(deadline));
        if deadline > now {
            std::thread::sleep(deadline - now);
        }
    });
    if crate::time::cooperative_timer() && !crate::time::deterministic() {
        if let Some(s) = m.sched.as_ref() {
            s.cooperative_frame();
        }
    }
    crate::vga::RETRACE_FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    crate::vga::frame();
    hold(m);
    crate::stop_point(m);
    HookResult::Return(0)
}

/// 768 traps in one go (once a frame in the fades).
fn palette_upload(m: &mut Machine, f: &mut HookFrame, _arg: u32) -> HookResult {
    m.io_write(0x3c8, 1, 0);
    for i in 0..0x300 {
        m.io_write(0x3c9, 1, unsafe { crate::mem::rd8(f.esi + i) } as u32);
    }
    // as the loop leaves them
    f.esi += 0x300;
    f.ecx = 0;
    f.eax = 0;
    f.edx = 0x3c9;
    HookResult::Return(0)
}

/// The frame timer's wait without the cooperative timer: the picture is shown; deterministic runs get exactly the
/// ticks waited for.
fn tick_wait(m: &mut Machine, tramp: u32) -> HookResult {
    note_tick_frame();
    let &(counter, target) = TICK_WAIT.get().unwrap();
    if crate::time::deterministic() || crate::time::cooperative_timer() {
        if let Some(s) = m.sched.as_ref() {
            let target = unsafe { crate::mem::rd8(target) } as i32;
            let before = crate::time::virtual_ticks();
            s.virtual_ticks_until(|| unsafe { crate::mem::rd32(counter) } as i32 >= target, 1000);
            if crate::time::cooperative_timer() {
                let elapsed = crate::time::virtual_ticks() - before;
                if elapsed > 0 && elapsed < 1000 {
                    crate::time::pace_guest_ticks(elapsed);
                }
            }
        }
    }
    crate::vga::frame();
    crate::stop_point(m);
    HookResult::Resume(tramp)
}
