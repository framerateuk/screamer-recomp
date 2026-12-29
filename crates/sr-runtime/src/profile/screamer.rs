//! Screamer (Milestone / Virgin, 1995): `STARTL.EXE` (320x200) and `STARTH.EXE` (640x480 VESA), from the CD's
//! installation. Software-drawn like Screamer 2's `STARTL` / `STARTH` (`crate::vga`), but an older build of the
//! engine and of the HMI sound library: only the Watcom start-up and the joystick routine match Rally's bytes,
//! so there is no address map. Everything is at the program's own link addresses, each hook checking its bytes:
//! * Watcom start-up (DOS/4GW branch) and the gameport joystick, as in Rally;
//! * HMI SOS 3.x timer service: Rally's API, except that `sosTIMERRegisterEvent` takes far pointers (the
//!   game's 100 Hz tick counter callback ends in `retf`);
//! * the frame timer (wait for 2 ticks, then the elapsed time is the step), the retrace wait and the palette
//!   upload, found by their bytes; and the engine's fs: / gs: table accesses (`screamer_sites.rs`).
//!
//! Sound effects: the HMI SOS 3.x digital functions replaced on the native mixer (`sos_digi::sos3`); the
//! launcher's `CONFIG\SETUP.CFG` names a Sound Blaster 16. CD music goes through MSCDEX as for the others.

use super::s2_soft;
use crate::Machine;
use crate::cpu::HookFrame;
use crate::hooks::HookResult;

#[path = "screamer_sites.rs"]
mod sites;
#[path = "screamer_scene.rs"]
pub mod scene;

/// Per program: the start-up table index (`strt3fx::CSTART`), the start-up's link address, the HMI timer
/// functions (Init, UnInit, Register, Alter, Remove, GetRate) and the engine's segment sites.
struct Program {
    cstart: u32,
    cstart_at: u32,
    timer: [u32; 6],
    sites: &'static [(u32, &'static [u8])],
}

const STARTL: Program = Program {
    cstart: 1,
    cstart_at: 0x2ffec,
    timer: [0xc7f95, 0xc8071, 0xc80ab, 0xc82b5, 0xc842c, 0xc85d8],
    sites: sites::SCREAMER_STARTL_SITES,
};

const STARTH: Program = Program {
    cstart: 2,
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
    m.core_only = true;
    // the 60 fps setting: the native view's in-between frames (`screamer_scene`, `vga::frame_until`); the Glide
    // path's interpolation (`interp`) is never reached here
    crate::interp::set_enabled(m.options.interpolate);
    use super::strt3fx::{CSTART_BYTES, cstart_dos4g};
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

    // gameport joystick: an older version of Rally's routines (fewer registers saved; the same arguments and
    // results), at the same place in both programs
    use crate::joystick;
    if std::env::var_os("SR_NO_JOYSTICK").is_none() {
        m.install_hook("joystick axis present", 0x1021a, &[0x57, 0x51, 0x53, 0x8b, 0xda], joystick::axis_present)?;
        m.install_hook("joystick buttons", 0x10257, &[0x8b, 0xd0, 0x33, 0xc0, 0xec], joystick::read_buttons)?;
        m.install_hook("joystick axis", 0x10263, &[0x51, 0x57, 0x8b, 0xda, 0x81, 0xeb], joystick::read_axis)?;
    }

    // the moving objects' cull reads the reciprocal table past its end for far objects (crash)
    let cull = if p.cstart == 1 { 0x8a913 } else { 0x8abc3 };
    let at = m.img.link(cull);
    if unsafe { crate::mem::slice(at, CULL_BYTES.len() as u32) } != CULL_BYTES {
        return Err(format!("moving objects' cull at {cull:#x}: original bytes differ"));
    }
    m.install_observer("moving objects' cull: depth past the table", cull, far_depth)?;

    // the controller's (and C's) next view
    crate::camera::install(m, p.cstart == 1);

    // stage 4: the world as a native scene
    scene::install(m, p.cstart == 1)?;

    // HMI SOS 3.x digital audio on the native mixer (STARTL's library is 2B0h lower than STARTH's)
    crate::sos_digi::sos3::install(m, if p.cstart == 1 { 0x2b0 } else { 0 })?;

    super::strt3fx::install_observers(m);
    if let Err(e) = crate::vga::init(m) {
        crate::warn!("{e}");
    }
    install_timing(m)?;
    install_vga_routines(m)?;

    for (link, bytes) in p.sites {
        m.patch_segment_site(*link, bytes)?;
    }
    crate::info!("segment emulation: {} sites patched", m.seg_sites.len());
    crate::segjit::SegJit::init(m, &[]);
    Ok(())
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
/// limit (`s2_soft::tick_wait`, Screamer 2's).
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
    let _ = s2_soft::TICK_WAIT.set((counter, site + 16));
    let link = m.img.to_link(site).ok_or("frame timer outside the image")?;
    m.install_observer("frame timer (game clock, picture, run time limit)", link, frame_timer)?;
    crate::info!("frame timer at link {link:#x}: ticks at {}", m.where_(counter));

    const ELAPSED: &[u8] = &[0x55, 0x89, 0xe5, 0x83, 0xec, 0x08, 0x89, 0x45, 0xf8, 0x89, 0x55, 0xfc, 0x8b, 0x55, 0xfc, 0x2b, 0x55, 0xf8];
    let site = s2_soft::find_unique(m, ELAPSED, "elapsed ticks")?;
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
/// time. More than 0.1 s behind is dropped. Deterministic runs: Screamer 2's tick wait (exactly the ticks
/// waited for).
fn frame_timer(m: &mut Machine, f: &mut HookFrame, tramp: u32) -> HookResult {
    use std::time::{Duration, Instant};
    thread_local! {
        static CLOCK: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
        /// When the last frame went back to the game (60 fps).
        static LEFT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
        /// The game's work per frame, averaged (60 fps).
        static WORK: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::from_millis(5)) };
    }
    if !crate::time::cooperative_timer() {
        return s2_soft::tick_wait(m, f, tramp);
    }
    s2_soft::note_tick_frame();
    let &(counter, target) = s2_soft::TICK_WAIT.get().unwrap();
    let target = unsafe { crate::mem::rd8(target) } as u32;
    let tick = Duration::from_secs_f64(1.0 / crate::events::HMI_BASE_HZ);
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
/// shown again (as RAC Rally). Its clocks go on where they stopped. The time it stood.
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

/// The retrace wait (`pushad`, Screamer 2's loop, `popad`) and the palette upload (index 0 to 3C8h, 768
/// bytes `outsb` to 3C9h): called together whenever the game sets a palette (the fades).
fn install_vga_routines(m: &mut Machine) -> Result<(), String> {
    let mut retrace = vec![0x60];
    retrace.extend_from_slice(&s2_soft::RETRACE_WAIT[..s2_soft::RETRACE_WAIT.len() - 1]);
    retrace.extend_from_slice(&[0x61, 0xc3]);
    const PALETTE: &[u8] = &[
        0xfc, 0x66, 0xba, 0xc8, 0x03, 0x2a, 0xc0, 0xee, 0x66, 0xba, 0xc9, 0x03, 0xb9, 0x00, 0x03, 0x00, 0x00, 0x6e, 0xe2, 0xfd,
        0xc3,
    ];
    let r = s2_soft::find_unique(m, &retrace, "retrace wait")?;
    let p = s2_soft::find_unique(m, PALETTE, "palette upload")?;
    let r = m.img.to_link(r).ok_or("retrace wait outside the image")?;
    let p = m.img.to_link(p).ok_or("palette upload outside the image")?;
    let retrace: &'static [u8] = Box::leak(retrace.into_boxed_slice());
    m.install_hook("VGA retrace wait", r, retrace, s2_soft::retrace_wait)?;
    m.install_hook("VGA palette upload", p, PALETTE, s2_soft::palette_upload)?;
    crate::info!("VGA: retrace wait at link {r:#x}, palette upload at link {p:#x}");
    Ok(())
}
