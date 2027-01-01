//! Native execution environment for the original Screamer code.
//!
//! The original 32-bit x86 machine code runs directly on the CPU. This crate provides
//! everything around it that a 1995 DOS/4GW program expects: a loader, DOS, DPMI, the
//! BIOS, I/O ports, interrupts, the file system (the player's installed game and CD image), and the
//! replacement of hardware-specific libraries at function level.
//!
//! Threading model: the guest runs on one dedicated thread. All guest-facing state lives in
//! the single [`Machine`], which is only touched on that thread (from the trap handler and
//! from hooks). Other host threads talk to it through explicit shared state.

pub mod backend;
pub mod camera;
pub mod cdaudio;
pub mod cpu;
pub mod events;
pub mod guest;
pub mod hmi;
pub mod hooks;
pub mod interp;
pub mod joystick;
pub mod log;
pub mod mem;
pub mod ports;
pub mod profile;
pub mod sampler;
pub mod segjit;
pub mod sel;
pub mod services;
pub mod sos_digi;
pub mod time;
pub mod transforms;
pub mod trap;
pub mod vfs;
pub mod vga;
pub mod view;

use std::path::PathBuf;

use sr_disc::Disc;
use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT;

use crate::cpu::Cpu;
use crate::hooks::{Arena, Hooks};
use crate::mem::{FLAT_CS, FLAT_DS, LoadedImage, lowmem::LowMem};
use crate::ports::Ports;
use crate::sel::{Descriptor, Selectors};
use crate::services::dos::Dos;
use crate::services::dpmi::Dpmi;
use crate::vfs::Vfs;

pub struct Stats {
    pub traps: u64,
    pub low_accesses: u64,
    pub ints: [u64; 256],
    /// int 21h calls per AH, int 31h calls per AH.
    pub dos_fn: [u64; 256],
    pub dpmi_fn: [u64; 256],
    /// Trap count per (link) address, to find hot sites worth patching.
    pub sites: std::collections::HashMap<u32, u64>,
    pub port_reads: u64,
    pub port_writes: u64,
    pub seg_site_hits: u64,
}

impl Default for Stats {
    fn default() -> Self {
        Stats {
            traps: 0,
            low_accesses: 0,
            ints: [0; 256],
            dos_fn: [0; 256],
            dpmi_fn: [0; 256],
            sites: Default::default(),
            port_reads: 0,
            port_writes: 0,
            seg_site_hits: 0,
        }
    }
}

pub struct Machine {
    pub img: LoadedImage,
    pub profile: &'static profile::Profile,
    pub arena: Arena,
    /// Re-execution buffer used by the trap layer.
    pub scratch: u32,
    pub hooks: Hooks,
    pub sel: Selectors,
    pub lowmem: LowMem,
    pub vfs: Vfs,
    pub dos: Dos,
    pub dpmi: Dpmi,
    pub ports: Ports,
    pub cd: cdaudio::CdAudio,
    pub digi: sos_digi::Digi,
    /// Audio output (pausing).
    pub audio: Option<sr_audio::Audio>,
    pub segjit: segjit::SegJit,
    /// The renderer, handed to the VGA screen when the program's profile starts it.
    pub pending_backend: Option<Box<dyn backend::Backend>>,
    /// Virtual interrupt flag (guest `cli` / `sti`).
    pub vif: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub sched: Option<events::Scheduler>,
    /// Protected-mode interrupt vectors (selector, offset).
    pub pm_vectors: [(u16, u32); 256],
    /// Real-mode interrupt vectors (segment:offset).
    pub rm_vectors: [u32; 256],
    pub exc_handlers: [(u16, u32); 32],
    pub video_mode: u8,
    /// Flat address of the environment block handed to the guest.
    pub env_linear: u32,
    /// Program path as DOS sees it (`C:\SR\STARTH.EXE`).
    pub program: String,
    pub stack_base: u32,
    pub stack_top: u32,
    pub exit_code: Option<u32>,
    pub stats: Stats,
    /// Patched segment-override instructions: address -> original bytes.
    pub seg_sites: std::collections::HashMap<u32, [u8; 16]>,
}

static mut MACHINE: *mut Machine = std::ptr::null_mut();

/// The machine. Only valid on the guest thread after `boot` created it.
#[allow(static_mut_refs)]
pub fn machine() -> &'static mut Machine {
    unsafe { MACHINE.as_mut().expect("machine not initialised") }
}

pub(crate) fn try_machine() -> Option<&'static mut Machine> {
    unsafe { MACHINE.as_mut() }
}

impl Machine {
    /// Describe a guest address for logs: loaded address plus link-time address.
    pub fn where_(&self, addr: u32) -> String {
        match self.img.to_link(addr) {
            Some(l) => format!("{addr:#010x} (link {l:#07x})"),
            None if self.arena.contains(addr) => format!("{addr:#010x} (runtime arena)"),
            None => format!("{addr:#010x}"),
        }
    }

    pub fn idle(&mut self) {
        std::thread::yield_now();
    }

    pub fn vif(&self) -> bool {
        self.vif.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_vif(&self, on: bool) {
        self.vif.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// The guest installed a protected-mode interrupt handler.
    pub fn vector_set(&mut self, vector: u8, offset: u32) {
        self.pm_vectors[vector as usize] = (FLAT_CS, offset);
        crate::debug!("interrupt vector {vector:02x}h -> {}", self.where_(offset));
        if vector == 0x09 {
            if let Some(s) = &self.sched {
                s.irq1_handler.store(offset, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    pub fn io_read(&mut self, port: u16, width: u32) -> u32 {
        self.stats.port_reads += 1;
        self.ports.read(port, width)
    }

    pub fn io_write(&mut self, port: u16, width: u32, v: u32) {
        self.stats.port_writes += 1;
        self.ports.write(port, width, v);
        // a DAC entry completed: the VGA presenter's palette
        if port == 0x3c9 && self.ports.vga.write_comp == 0 {
            let i = self.ports.vga.write_index.wrapping_sub(1);
            crate::vga::dac_entry(i, self.ports.vga.dac[i as usize]);
        }
    }

    /// Selector for a real-mode segment (DPMI 0002h semantics: one per segment).
    pub fn selector_for_segment(&mut self, seg: u16) -> u16 {
        let base = seg as u32 * 16;
        self.sel.create(Descriptor { base, limit: 0xffff, access: 0x00f3 }).unwrap_or(FLAT_DS)
    }

    /// DPMI physical address mapping. Only device memory the runtime emulates can be
    /// mapped; nothing is exposed yet.
    pub fn map_physical(&mut self, phys: u32, size: u32) -> Option<u32> {
        crate::debug!("physical mapping request {phys:#x}+{size:#x}");
        // the VGA window, where it really is (`vga`)
        if crate::vga::enabled() && phys >= crate::vga::REGION.0 && phys.checked_add(size).is_some_and(|e| e <= crate::vga::REGION.1) {
            return Some(phys);
        }
        None
    }
}

/// Set when the run time limit (`Config::run_for`) is reached.
pub static STOP_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Diagnostics (`SR_OBSERVE`): log registers and the top of the stack (image addresses as
/// link addresses) for the first calls of an observed address; `SR_OBSERVE_N` = how many.
pub fn observe_generic(m: &mut Machine, f: &mut crate::cpu::HookFrame, tramp: u32) -> hooks::HookResult {
    static N: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let n = *N.get_or_init(|| std::env::var("SR_OBSERVE_N").ok().and_then(|v| v.parse().ok()).unwrap_or(4));
    let id = m.hooks.list.iter().position(|h| h.arg == tramp).unwrap_or(0);
    let h = &m.hooks.list[id];
    if h.calls <= n {
        let link = m.img.to_link(h.addr).unwrap_or(0);
        let stack: Vec<String> = (0..40)
            .map(|k| {
                let v = f.stack(k);
                m.img.to_link(v).filter(|_| m.img.is_code(v)).map(|l| format!("<{l:x}>")).unwrap_or_else(|| format!("{v:x}"))
            })
            .collect();
        crate::info!(
            "observe {link:#x} #{}: eax={:x} ebx={:x} ecx={:x} edx={:x} esi={:x} edi={:x} ebp={:x} esp={:x} stack {}",
            h.calls,
            f.eax,
            f.ebx,
            f.ecx,
            f.edx,
            f.esi,
            f.edi,
            f.ebp,
            f.guest_esp(),
            stack.join(" ")
        );
    }
    hooks::HookResult::Resume(tramp)
}

/// The run time limit in virtual time (deterministic mode).
static VIRTUAL_LIMIT: std::sync::OnceLock<Option<std::time::Duration>> = std::sync::OnceLock::new();

/// Called on the guest thread at a point where it holds no runtime locks (after each
/// frame): ends the run if the time limit was reached, with the statistics report.
pub fn stop_point(m: &Machine) {
    // deterministic mode: the run time limit counts virtual time
    if crate::time::deterministic() {
        if let Some(limit) = *VIRTUAL_LIMIT.get().unwrap_or(&None) {
            if crate::time::uptime() >= limit {
                STOP_REQUESTED.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    if !STOP_REQUESTED.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if let Some(s) = &m.sched {
        s.stop();
    }
    // let the timer thread finish a delivery in progress and leave its loop
    std::thread::sleep(std::time::Duration::from_millis(50));
    crate::info!("run time limit reached");
    report_stats(m);
    log::flush();
    terminate(0);
}

/// End the process immediately. `ExitProcess` would run DLL shutdown, which can deadlock on
/// a lock held by the (possibly frozen) guest thread; logs are flushed by the caller.
pub fn terminate(code: u32) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    unsafe {
        TerminateProcess(GetCurrentProcess(), code);
    }
    unreachable!()
}

/// Stop the process after an unrecoverable guest error, with a full diagnostic dump.
pub fn fatal(m: &mut Machine, ctx: &CONTEXT, msg: &str) -> ! {
    let ins = trap::decode(ctx.Eip);
    crate::error!("FATAL: {msg}");
    crate::error!("  at {}: {}", m.where_(ctx.Eip), trap::format(&ins));
    crate::error!("  {}", ctx.dump());
    crate::error!(
        "  virtual segments: {}",
        (0..6)
            .map(|i| format!("{}={:#06x}/{:#x}", ["es", "cs", "ss", "ds", "fs", "gs"][i], m.sel.virt()[i].0, m.sel.virt()[i].1))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let esp = ctx.Esp;
    if esp >= m.stack_base && esp + 64 <= m.stack_top {
        let words: Vec<String> = (0..16).map(|i| format!("{:08x}", unsafe { mem::rd32(esp + i * 4) })).collect();
        crate::error!("  stack: {}", words.join(" "));
    }
    report_stats(m);
    log::flush();
    terminate(3)
}

pub fn report_stats(m: &Machine) {
    sampler::report(m);
    crate::info!("joystick: {} axis reads", joystick::GAMEPORT.reads.load(std::sync::atomic::Ordering::Relaxed));
    let ints: Vec<String> =
        m.stats.ints.iter().enumerate().filter(|(_, n)| **n > 0).map(|(v, n)| format!("{v:02x}h:{n}")).collect();
    crate::info!(
        "stats: {} traps, {} low-memory accesses, {} segment-site executions, ports {}r/{}w, interrupts [{}]",
        m.stats.traps,
        m.stats.low_accesses,
        m.stats.seg_site_hits,
        m.stats.port_reads,
        m.stats.port_writes,
        ints.join(" ")
    );
    let per = |t: &[u64; 256]| t.iter().enumerate().filter(|(_, n)| **n > 0).map(|(v, n)| format!("{v:02x}:{n}")).collect::<Vec<_>>().join(" ");
    crate::info!("  int 21h by AH: {}", per(&m.stats.dos_fn));
    crate::info!("  int 31h by AH: {}", per(&m.stats.dpmi_fn));
    let mut hot: Vec<(&u32, &u64)> = m.stats.sites.iter().collect();
    hot.sort_by(|a, b| b.1.cmp(a.1));
    crate::info!(
        "  hottest trap sites: {}",
        hot.iter().take(std::env::var("SR_HOT_SITES").ok().and_then(|v| v.parse().ok()).unwrap_or(12)).map(|(a, n)| format!("{:#x}:{n}", m.img.to_link(**a).unwrap_or(**a))).collect::<Vec<_>>().join(" ")
    );
    if let Some(s) = &m.sched {
        use std::sync::atomic::Ordering::Relaxed;
        let sh = s.shared.lock().unwrap();
        crate::info!(
            "  virtual interrupts: {} delivered, {} deferred attempts, {} ticks owed",
            s.delivered.load(Relaxed),
            s.busy_retries.load(Relaxed),
            sh.pending_ticks
        );
        for e in &sh.events {
            crate::info!("  timer event {} {} Hz -> {:#x}: {} calls{}", e.handle, e.rate_hz, e.callback, e.calls, if e.internal { " (held)" } else { "" });
        }
    }
    for h in &m.hooks.list {
        if h.calls > 0 {
            crate::info!("  hook {:40} {} calls", h.name, h.calls);
        }
    }
}

pub struct Config {
    /// The installed game's folder (`SCREAMER`), read only.
    pub folder: PathBuf,
    /// The CD image (`.cue`, `.iso`, `.mds`, `.ins`) that is drive D: with the music. `None`: no D:.
    pub cd: Option<PathBuf>,
    /// Host folder used as the game's drive C: (what it writes).
    pub c_root: PathBuf,
    /// Executable to run, in the game's folder.
    pub exe: String,
    /// Stop after this long, printing statistics (diagnostic runs).
    pub run_for: Option<std::time::Duration>,
    /// Renderer (None = draw nothing).
    pub backend: Option<Box<dyn backend::Backend>>,
    /// Audio output (None = silent).
    pub audio: Option<sr_audio::Audio>,
    /// Frames between the game's steps (`interp`).
    pub interpolate: bool,
    /// Presented frames per second limit with VSync off (0 = none).
    pub fps_cap: u32,
}

/// Prepare everything and run the original program to completion. Returns its exit code.
pub fn boot(mut cfg: Config) -> Result<u32, String> {
    let path = cfg.folder.join(&cfg.exe);
    let exe = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let disc: Option<&'static Disc> = match &cfg.cd {
        Some(cd) => Some(Box::leak(Box::new(Disc::open(cd).map_err(|e| format!("{}: {e}", cd.display()))?))),
        None => None,
    };
    for n in disc.map_or(&[][..], |d| d.notes()) {
        warn!("CD image: {n}");
    }
    let vfs = Vfs::new(cfg.folder.clone(), disc, cfg.c_root.clone())?;
    let hash = sr_disc::sha256::hex(&sr_disc::sha256::sha256(&exe));
    let profile = profile::find(&hash).ok_or_else(|| format!("{} (sha256 {hash}) is not a supported executable", cfg.exe))?;
    interp::set_enabled(cfg.interpolate);
    interp::set_fps_cap(cfg.fps_cap);
    info!("executable {} = {}", cfg.exe, profile.name);

    let le = sr_le::LeImage::parse(&exe).map_err(|e| e.to_string())?;
    let img = LoadedImage::load(&le, 0x3000_0000)?;
    info!("image loaded at {:#010x}-{:#010x}, entry {:#010x}", img.base, img.base + img.size, img.entry);
    for o in &img.objects {
        debug!("  obj{} link {:#08x} -> {:#010x} size {:#x}{}", o.number, o.link_base, o.addr, o.size, if o.code { " code" } else { "" });
    }

    // Guest stack above the image, so Watcom's stack checks (which compare against
    // addresses in the image) always see enough room.
    const STACK: u32 = 1 << 20;
    // deterministic mode: the guest arena (pointers to the stack end up in the game's data)
    let det = if crate::time::deterministic() { mem::alloc_guest(STACK) } else { None };
    let stack_base = det
        .or_else(|| mem::alloc(0x3800_0000, STACK, false))
        .or_else(|| mem::alloc(0, STACK, false))
        .ok_or("cannot allocate guest stack")?;

    let mut arena = Arena::new(1 << 20);
    let scratch = arena.reserve(256);
    let program = format!("{}\\{}", vfs::INSTALL_DIR, cfg.exe);
    let mut m = Box::new(Machine {
        img,
        profile,
        arena,
        scratch,
        hooks: Hooks::default(),
        sel: Selectors::default(),
        lowmem: LowMem::default(),
        vfs,
        dos: Dos::default(),
        dpmi: Dpmi::default(),
        ports: Ports::default(),
        cd: cdaudio::CdAudio::new(disc, cfg.audio.clone()),
        digi: sos_digi::Digi::new(cfg.audio.clone()),
        audio: cfg.audio.clone(),
        segjit: segjit::SegJit::default(),
        pending_backend: cfg.backend.take(),
        vif: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        sched: None,
        pm_vectors: [(FLAT_CS, 0); 256],
        rm_vectors: [0; 256],
        exc_handlers: [(FLAT_CS, 0); 32],
        video_mode: 3,
        env_linear: 0,
        program,
        stack_base,
        stack_top: stack_base + STACK,
        exit_code: None,
        stats: Stats::default(),
        seg_sites: Default::default(),
    });

    if mem::lowmem::real_region_reserved() {
        m.lowmem.enable_real();
        info!(
            "conventional memory: real, linear {:#x}-{:#x}{}",
            mem::lowmem::REAL_BASE,
            mem::lowmem::REAL_END,
            if mem::dos_areas_in_image() { " (in the program's image)" } else { "" }
        );
    } else {
        warn!("conventional memory: virtual (start through the launcher for native-speed DOS memory)");
    }
    setup_dos_memory(&mut m)?;
    m.sched = Some(events::Scheduler::new(m.img.base, m.img.base + m.img.size, m.vif.clone()));
    unsafe { MACHINE = &mut *m as *mut Machine };
    trap::install();
    (profile.install)(machine())?;

    let regs = guest::EntryRegs { esp: (machine().stack_top - 64) & !15, eip: machine().img.entry, ..Default::default() };
    let (sb, st) = (machine().stack_base, machine().stack_top);
    let handle = std::thread::Builder::new()
        .name("guest".into())
        .stack_size(4 << 20)
        .spawn(move || unsafe {
            machine().sched.as_ref().unwrap().start();
            let old = guest::set_stack_bounds(st, sb);
            let code = guest::enter(regs);
            guest::set_stack_bounds(old.0, old.1);
            code
        })
        .map_err(|e| e.to_string())?;
    {
        use std::os::windows::io::AsRawHandle;
        sampler::start(handle.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE);
    }
    let _ = VIRTUAL_LIMIT.set(cfg.run_for.filter(|_| crate::time::deterministic()));
    if let Some(limit) = cfg.run_for.filter(|_| !crate::time::deterministic()) {
        std::thread::spawn(move || {
            std::thread::sleep(limit);
            // Stop at the guest's next frame (see `stop_point`): suspending it here could
            // freeze it inside a lock (the log, a mixer) that the report then waits for.
            STOP_REQUESTED.store(true, std::sync::atomic::Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_secs(3));
            // no frame for 3 s (hung or not rendering): end without the report, but with the
            // sampler's (SR_SAMPLE: where the guest was)
            crate::warn!("run time limit: no frame for 3 s");
            if let Some(m) = try_machine() {
                sampler::report(m);
            }
            log::flush();
            terminate(0);
        });
    }
    let code = handle.join().map_err(|_| "guest thread panicked".to_string())?;
    report_stats(machine());
    log::flush();
    Ok(code)
}

/// Build the BIOS data area, the PSP and the environment the program starts with.
fn setup_dos_memory(m: &mut Machine) -> Result<(), String> {
    // Interrupt vector table + BIOS data area: segments 0000-005F.
    let bda = m.lowmem.alloc_at(0, 0x60).ok_or("cannot place BIOS data area")?;
    unsafe {
        mem::wr16(bda + 0x410, 0x0026); // equipment: FPU present, 80x25 colour
        mem::wr16(bda + 0x413, 640);
        mem::wr8(bda + 0x449, 3);
        mem::wr16(bda + 0x44a, 80);
        mem::wr8(bda + 0x484, 24);
    }
    // PSP (256 bytes) in conventional memory, with an empty command tail.
    let (psp_seg, psp) = m.lowmem.alloc(0x10).ok_or("cannot allocate PSP")?;
    unsafe {
        mem::wr16(psp, 0x20cd);
        mem::wr16(psp + 2, 0x9fff);
        mem::wr8(psp + 0x80, 0);
        mem::wr8(psp + 0x81, 0x0d);
    }
    m.dos.psp_seg = psp_seg;
    m.dos.psp_sel = m.selector_for_segment(psp_seg);

    // Environment in flat memory, DOS layout: strings, empty string, count word, path.
    let mut env: Vec<u8> = Vec::new();
    for v in ["COMSPEC=C:\\COMMAND.COM", "PATH=C:\\", "DOS4G=QUIET", "BLASTER=A220 I5 D1 H5 T6"] {
        env.extend_from_slice(v.as_bytes());
        env.push(0);
    }
    env.push(0);
    env.extend_from_slice(&1u16.to_le_bytes());
    env.extend_from_slice(m.program.as_bytes());
    env.push(0);
    let addr = mem::alloc_guest(4096).ok_or("cannot allocate environment")?;
    unsafe { mem::slice_mut(addr, env.len() as u32).copy_from_slice(&env) };
    m.env_linear = addr;
    unsafe { mem::wr16(psp + 0x2c, FLAT_DS) };
    Ok(())
}
