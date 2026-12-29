//! Screamer 2's software programs (`STARTL.EXE` low resolution, `STARTH.EXE` high resolution): the
//! game draws its own pixels into VGA / VESA memory (`crate::vga`), so none of the 3dfx program's
//! Glide, renderer or frame knowledge applies (its game code was compiled differently: only 30 % of it
//! matches). What does match byte for byte is the library code: the Watcom C start-up, the HMI timer
//! and sound libraries and the joystick routine. Those are hooked as in Rally's profile, at Rally's link
//! addresses translated through an address map made for each program (`s2_soft_map.rs`).

use crate::Machine;

#[path = "s2_soft_map.rs"]
mod map;
#[path = "s2_soft_sites.rs"]
mod sites;

pub fn install_cd_startl(m: &mut Machine) -> Result<(), String> {
    install(m, map::S2_CD_STARTL_MAP, sites::S2_CD_STARTL_SITES)
}

pub fn install_cd_starth(m: &mut Machine) -> Result<(), String> {
    install(m, map::S2_CD_STARTH_MAP, sites::S2_CD_STARTH_SITES)
}

pub fn install_gog_startl(m: &mut Machine) -> Result<(), String> {
    install(m, map::S2_GOG_STARTL_MAP, sites::S2_GOG_STARTL_SITES)
}

pub fn install_gog_starth(m: &mut Machine) -> Result<(), String> {
    install(m, map::S2_GOG_STARTH_MAP, sites::S2_GOG_STARTH_SITES)
}

fn install(m: &mut Machine, map: &'static [(u32, u32, i32)], segment_sites: &[(u32, &[u8])]) -> Result<(), String> {
    m.img.xlat = Some(map);
    m.core_only = true;
    crate::interp::set_enabled(false);
    crate::info!("Screamer 2 software program: library hooks through an address map of {} ranges", map.len());
    super::strt3fx::install_library(m)?;
    if let Err(e) = crate::vga::init(m) {
        crate::warn!("{e}");
    }
    install_tick_wait(m)?;
    install_vga_routines(m)?;
    // fs:/gs: table accesses (engine clippers, the translucent span drawer's blend table): made to trap,
    // then translated by segjit (`s2_soft_sites.rs`; the program's own link addresses)
    let map = m.img.xlat.take();
    let mut r = Ok(());
    for (link, bytes) in segment_sites {
        r = r.and(m.patch_segment_site(*link, bytes));
    }
    m.img.xlat = map;
    r?;
    crate::info!("segment emulation: {} sites patched", m.seg_sites.len());
    crate::segjit::SegJit::init(m, &[]);
    Ok(())
}

/// The game's tick wait, found by its bytes (Rally's at 504dc is the same routine):
///     push eax / mov eax, [ticks] / cmp eax, N / jl (back to the mov) / pop eax / ret
/// The frame loop's one wait: the finished frame is shown here (`vga::frame`). With the cooperative timer
/// (the Deck) the guest's timer interrupts are delivered here, the ticks it waits for at the pace of the
/// wall clock; the run time limit ends here too.
pub(super) static TICK_WAIT: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();

fn install_tick_wait(m: &mut Machine) -> Result<(), String> {
    let mut hits = Vec::new();
    for o in m.img.objects.iter().filter(|o| o.code) {
        let code = unsafe { crate::mem::slice(o.addr, o.size) };
        for (i, w) in code.windows(13).enumerate() {
            if w[0] == 0x50 && w[1] == 0xa1 && w[6] == 0x83 && w[7] == 0xf8 && w[9..] == [0x7c, 0xf6, 0x58, 0xc3] {
                hits.push(o.addr + i as u32);
            }
        }
    }
    let [site] = hits[..] else {
        return Err(format!("tick wait: {} candidates, expected one", hits.len()));
    };
    let counter = unsafe { crate::mem::rd32(site + 2) };
    let _ = TICK_WAIT.set((counter, site + 8));
    // the program's own link address: the map is for Rally's
    let map = m.img.xlat.take();
    let link = m.img.to_link(site).ok_or("tick wait outside the image")?;
    let r = m.install_observer("tick wait (cooperative timer, run time limit)", link, tick_wait);
    m.img.xlat = map;
    crate::info!("tick wait at link {link:#x}: ticks at {}, waits for {}", m.where_(counter), unsafe { crate::mem::rd8(site + 8) });
    r
}

/// The VGA routines next to each other in all four programs, found by their bytes:
/// * the vertical retrace wait: `mov dx, 3d0h / add dx, 0ah`, then `in al, dx / test al, 8` until bit 3 is
///   clear and again until it is set. Some screens wait only on it, never on the tick wait (the main menu's
///   carousel, the fades): there the screen is shown and the cooperative timer serviced, at the VGA's 70 Hz.
/// * the palette upload: index 0 to port 3c8h, then 768 bytes from ESI to port 3c9h (`rep`-less `outsb`
///   loop, 768 traps a call, once a frame in the fades).
pub(super) const RETRACE_WAIT: &[u8] = &[
    0x66, 0xba, 0xd0, 0x03, 0x66, 0x83, 0xc2, 0x0a, 0xec, 0xa8, 0x08, 0x75, 0xfb, 0xec, 0xa8, 0x08, 0x74, 0xfb, 0xc3,
];
pub(super) const PALETTE_UPLOAD: &[u8] = &[
    0xfc, 0xba, 0xc8, 0x03, 0x00, 0x00, 0x33, 0xc0, 0xee, 0xba, 0xc9, 0x03, 0x00, 0x00, 0xb9, 0x00, 0x03, 0x00, 0x00, 0x6e,
    0xe2, 0xfd, 0xc3,
];

pub(super) fn find_unique(m: &Machine, pattern: &[u8], what: &str) -> Result<u32, String> {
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

fn install_vga_routines(m: &mut Machine) -> Result<(), String> {
    let retrace = find_unique(m, RETRACE_WAIT, "retrace wait")?;
    let palette = find_unique(m, PALETTE_UPLOAD, "palette upload")?;
    // the program's own link addresses: the map is for Rally's
    let map = m.img.xlat.take();
    let r = (|| {
        let retrace = m.img.to_link(retrace).ok_or("retrace wait outside the image")?;
        let palette = m.img.to_link(palette).ok_or("palette upload outside the image")?;
        m.install_hook("VGA retrace wait", retrace, RETRACE_WAIT, retrace_wait)?;
        m.install_hook("VGA palette upload", palette, PALETTE_UPLOAD, palette_upload)?;
        crate::info!("VGA: retrace wait at link {retrace:#x}, palette upload at link {palette:#x}");
        Ok::<(), String>(())
    })();
    m.img.xlat = map;
    r
}

thread_local! {
    /// When the tick wait last showed a frame (guest thread).
    static LAST_TICK_FRAME: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
    /// The next 70 Hz retrace (guest thread).
    static NEXT_RETRACE: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// A frame was shown at a tick wait (the retrace wait then leaves presenting to it).
pub(super) fn note_tick_frame() {
    LAST_TICK_FRAME.with(|t| t.set(Some(std::time::Instant::now())));
}

pub(super) fn retrace_wait(m: &mut Machine, _f: &mut crate::cpu::HookFrame, _arg: u32) -> crate::hooks::HookResult {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    // a screen whose frames go through the tick wait: shown and paced there
    if LAST_TICK_FRAME.with(|t| t.get()).is_some_and(|t| now.duration_since(t) < Duration::from_millis(60)) {
        return crate::hooks::HookResult::Return(0);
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
    super::screamer::hold(m);
    crate::stop_point(m);
    crate::hooks::HookResult::Return(0)
}

pub(super) fn palette_upload(m: &mut Machine, f: &mut crate::cpu::HookFrame, _arg: u32) -> crate::hooks::HookResult {
    m.io_write(0x3c8, 1, 0);
    for i in 0..0x300 {
        m.io_write(0x3c9, 1, unsafe { crate::mem::rd8(f.esi + i) } as u32);
    }
    // as the loop leaves them
    f.esi += 0x300;
    f.ecx = 0;
    f.eax = 0;
    f.edx = 0x3c9;
    crate::hooks::HookResult::Return(0)
}

pub(super) fn tick_wait(m: &mut Machine, _f: &mut crate::cpu::HookFrame, tramp: u32) -> crate::hooks::HookResult {
    LAST_TICK_FRAME.with(|t| t.set(Some(std::time::Instant::now())));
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
    crate::hooks::HookResult::Resume(tramp)
}
