// No console window for players (the log is logs/runtime.log).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Screamer (1995) for modern Windows and the Steam Deck.
//!
//! ```text
//! ScreamerEnhanced.exe [--folder SCREAMER --disc disc\Screamer.cue] [--exe STARTH.EXE] [--data DIR] [--log debug|trace]
//! ```
//!
//! With no `--folder` the installed game and its CD image are looked for beside the program.
//!
//! `--data` is the folder that holds the game's writable drive C: (configuration, replays);
//! it defaults to `data` next to the executable.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use sr_runtime::log::{self, Level};

mod crt_menu;
mod display;
mod dosmem;
mod keyscript;
mod launcher;
mod menu;
mod message;
mod settings;

use settings::{InputMode, Settings};

pub fn log_info(s: &str) {
    log::write(Level::Info, format_args!("{s}"));
}

/// Next race view: the controller's camera input, or C on the keyboard (which still reaches the
/// game: it types names). The game's own view keys F1-F4 are sent in turn. True: `sc` was the
/// controller's, nothing for the game.
fn next_view(sc: u8) -> bool {
    if sc == sr_input::CAMERA_KEY || sc == 0x2e {
        if let Some(f) = sr_runtime::camera::next_view_key() {
            sr_runtime::events::push_scancode(f);
            std::thread::spawn(move || {
                // held until the view changes (the game copies its key table once per frame), 0.6 s
                // at most
                let start = std::time::Instant::now();
                let mut changed = false;
                while !changed && start.elapsed().as_millis() < 600 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    changed = sr_runtime::camera::next_view_key() != Some(f);
                }
                sr_runtime::events::push_scancode(f | 0x80);
                log::write(Level::Debug, format_args!("next view: F{}, {} after {} ms", f - 0x3a, if changed { "changed" } else { "no change" }, start.elapsed().as_millis()));
            });
        }
    }
    sc & 0x7f == sr_input::CAMERA_KEY
}

/// What the program needs beside it.
const SCREAMER_NEEDS: &str = "Screamer runs from your own copy of the game. Put these next to ScreamerEnhanced.exe:\n\n\
    - the installed game: the SCREAMER folder the original installer made (with SCREAMER.CFG, STARTH.EXE and CONFIG), and\n\
    - your Screamer CD image (.cue and .bin, .iso or .mds), in a folder named disc or beside the program.\n\n\
    See the README for the details.";

struct Args {
    disc: Option<PathBuf>,
    /// `--folder`: the installed game, run directly; `--disc` is then its CD, drive D:.
    folder: Option<PathBuf>,
    data: PathBuf,
    exe: String,
    level: Level,
    seconds: Option<f64>,
    dump: Option<(PathBuf, u64)>,
    filter: Option<sr_render::Filter>,
    keys: Option<String>,
    pad: Option<String>,
    input: Option<InputMode>,
    fullscreen: bool,
    aspect: Option<sr_render::Aspect>,
    /// Why Screamer beside the program cannot run (for the message).
    problem: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    let mut a = Args { disc: None, folder: None, data: exe_dir.join("data"), exe: "STARTH.EXE".into(), level: Level::Info, seconds: None, dump: None, filter: None, keys: None, pad: None, input: None, fullscreen: false, aspect: None, problem: None };
    while let Some(k) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{k} needs a value"));
        match k.as_str() {
            "--disc" => a.disc = Some(val()?.into()),
            "--folder" => a.folder = Some(val()?.into()),
            "--data" => a.data = val()?.into(),
            "--exe" => a.exe = val()?,
            "--dump-frames" => {
                let v = val()?;
                let (dir, every) = v.split_once(',').map(|(d, n)| (d.to_string(), n.parse().unwrap_or(60))).unwrap_or((v, 60));
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                a.dump = Some((dir.into(), every));
            }
            "--filter" => {
                a.filter = Some(match val()?.as_str() {
                    "nearest" => sr_render::Filter::Nearest,
                    "bilinear" => sr_render::Filter::Bilinear,
                    f => return Err(format!("unknown filter {f}")),
                })
            }
            "--keys" => a.keys = Some(val()?),
            "--pad" => a.pad = Some(val()?),
            "--fullscreen" => a.fullscreen = true,
            "--aspect" => {
                let v = val()?;
                a.aspect = Some(sr_render::Aspect::parse(&v).ok_or_else(|| format!("unknown aspect {v} (auto, 16:9, 21:9, 32:9 or 4:3)"))?)
            }
            "--input" => {
                a.input = Some(match val()?.as_str() {
                    "auto" => InputMode::Auto,
                    "keyboard" => InputMode::Keyboard,
                    "controller" => InputMode::Controller,
                    m => return Err(format!("unknown input mode {m}")),
                })
            }
            "--seconds" => a.seconds = Some(val()?.parse().map_err(|_| "--seconds needs a number")?),
            "--log" => {
                a.level = match val()?.as_str() {
                    "error" => Level::Error,
                    "warn" => Level::Warn,
                    "info" => Level::Info,
                    "debug" => Level::Debug,
                    "trace" => Level::Trace,
                    l => return Err(format!("unknown log level {l}")),
                }
            }
            _ => return Err(format!("unknown argument {k}")),
        }
    }
    Ok(a)
}

/// Screamer next to the program, run when no game is named on the command line: the installed game (the
/// folder its installer made, with `SCREAMER.CFG` and the original `CONFIG\DEFCTRL.CFG`) in `SCREAMER\`, in the
/// program's own folder or in any folder beside it, and its CD image in `disc\`, beside the program or in the
/// game's folder (`Screamer.cue` first). A problem found is kept for the message.
fn screamer_beside(exe_dir: &Path, a: &mut Args) {
    let mut dirs = vec![exe_dir.join("SCREAMER"), exe_dir.to_path_buf()];
    let mut beside: Vec<PathBuf> = std::fs::read_dir(exe_dir).map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect()).unwrap_or_default();
    beside.sort();
    dirs.extend(beside);
    let Some(folder) = dirs.into_iter().find(|d| is_screamer(d)) else {
        log::write(Level::Info, format_args!("no installed Screamer beside the program"));
        a.problem = Some("No installed Screamer found (a folder with SCREAMER.CFG, STARTH.EXE and CONFIG).".into());
        return;
    };
    log::write(Level::Info, format_args!("Screamer installed in {}", folder.display()));
    let images = |dir: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).collect()).unwrap_or_default();
        v.retain(|p| p.is_file() && p.extension().is_some_and(|x| ["cue", "iso", "mds", "ins"].iter().any(|k| x.eq_ignore_ascii_case(k))));
        v.sort_by_key(|p| (!p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Screamer.cue")), p.clone()));
        v
    };
    let mut candidates = images(&exe_dir.join("disc"));
    candidates.extend(images(exe_dir));
    candidates.extend(images(&folder));
    // the first image that opens as a CD
    let disc = candidates.into_iter().find(|p| sr_disc::Disc::open(p).and_then(|d| d.filesystem().map(|_| ())).is_ok());
    match &disc {
        Some(d) => log::write(Level::Info, format_args!("Screamer CD image: {}", d.display())),
        None => {
            a.problem = Some("No Screamer CD image found (.cue and .bin, .iso or .mds).".into());
            return;
        }
    }
    a.disc = disc;
    a.folder = Some(folder);
}

/// Screamer installed in `game`: its `SCREAMER.CFG` and a 1328-byte `CONFIG\DEFCTRL.CFG` (Screamer 2's and Screamer
/// Rally's are 1496 bytes).
fn is_screamer(game: &Path) -> bool {
    game.join("SCREAMER.CFG").is_file()
        && std::fs::metadata(game.join("CONFIG").join("DEFCTRL.CFG")).is_ok_and(|m| m.len() == 1328)
}

/// Screamer's install files, in `C:\SR` over its folder: `SCREAMER.CFG` (install path, CD path, data path, install
/// type, separated by tabs as its installer wrote them) and `CONFIG\SETUP.CFG` (144 bytes from its SETUP program:
/// `sound_cards`). `CONFIG\CONTROLS.CFG`: the player on the keyboard defaults, or on the analog joystick (the virtual
/// gameport's) with its calibration. Returns the keyboard driving keys (merged into the joystick in controller mode).
fn prepare_install(c_root: &Path, game: &Path, controller: bool) -> Result<sr_input::KeyboardKeys, String> {
    use sr_runtime::joystick::controls_cfg::*;
    let sr = c_root.join("SR");
    std::fs::create_dir_all(sr.join("CONFIG")).map_err(|e| e.to_string())?;
    let defaults = std::fs::read(game.join("CONFIG").join("DEFCTRL.CFG")).map_err(|e| format!("CONFIG\\DEFCTRL.CFG: {e}"))?;
    if defaults.len() != SIZE {
        return Err(format!("CONFIG\\DEFCTRL.CFG has an unexpected size ({} bytes)", defaults.len()));
    }
    let controls = sr.join("CONFIG").join("CONTROLS.CFG");
    let mut cfg = match std::fs::read(&controls) {
        Ok(c) if c.len() == SIZE => c,
        _ => defaults.clone(),
    };
    let key = |action: usize| {
        let e = &defaults[action * 0x1c..];
        let field = |i: usize| i32::from_le_bytes(e[i * 4..i * 4 + 4].try_into().unwrap());
        if field(0) == 1 && field(2) == 1 { field(6) as u8 } else { 0 }
    };
    let keys = sr_input::KeyboardKeys {
        accelerate: key(ACCELERATE),
        brake: key(BRAKE),
        left: key(STEER_LEFT),
        right: key(STEER_RIGHT),
        gear_up: key(GEAR_UP),
        gear_down: key(GEAR_DOWN),
    };
    if controller {
        // virtual joystick: axis 0 steering, 1 accelerate, 3 brake; buttons 1 / 2 gears
        set_binding(&mut cfg, ACCELERATE, Binding::Axis { axis: 1, dir: 1 });
        set_binding(&mut cfg, BRAKE, Binding::Axis { axis: 3, dir: 1 });
        set_binding(&mut cfg, STEER_LEFT, Binding::Axis { axis: 0, dir: -1 });
        set_binding(&mut cfg, STEER_RIGHT, Binding::Axis { axis: 0, dir: 1 });
        set_binding(&mut cfg, GEAR_UP, Binding::Button(1));
        set_binding(&mut cfg, GEAR_DOWN, Binding::Button(2));
        calibrate_device0(&mut cfg);
    } else {
        cfg[..CALIBRATION].copy_from_slice(&defaults[..CALIBRATION]);
    }
    std::fs::write(&controls, &cfg).map_err(|e| format!("cannot write {}: {e}", controls.display()))?;
    log::write(
        Level::Info,
        format_args!("{}: player 1 uses the {}", controls.display(), if controller { "analog joystick (controller)" } else { "keyboard" }),
    );
    let screamer_cfg = sr.join("SCREAMER.CFG");
    if !screamer_cfg.exists() {
        std::fs::write(&screamer_cfg, b"C:\\SR\tD:\tC:\\SR\tc").map_err(|e| e.to_string())?;
        log::write(Level::Info, format_args!("created {}", screamer_cfg.display()));
    }
    let setup = sr.join("CONFIG").join("SETUP.CFG");
    let mut s = match std::fs::read(&setup).or_else(|_| std::fs::read(game.join("CONFIG").join("SETUP.CFG"))) {
        Ok(b) if b.len() == 144 => b,
        _ => return Err("CONFIG\\SETUP.CFG: not Screamer's (144 bytes)".into()),
    };
    sound_cards(&mut s);
    std::fs::write(&setup, &s).map_err(|e| e.to_string())?;
    log::write(Level::Info, format_args!("{} written, digital device {:#x}", setup.display(), u32::from_le_bytes(s[0..4].try_into().unwrap())));
    Ok(keys)
}

/// The sound cards in the `SETUP.CFG` record, whatever Screamer's SETUP program was told.
fn sound_cards(s: &mut [u8]) {
    // the digital device: a Sound Blaster 16 (E016h, the CD installer's choice) for the native mixer (the runtime
    // replaces the HMI digital library); earlier builds wrote 0 here (no sound effects)
    if u32::from_le_bytes(s[0..4].try_into().unwrap()) == 0 {
        s[0..4].copy_from_slice(&0xe016u32.to_le_bytes());
    }
    // the music device: none = the CD (SETUP's default). With a MIDI card here (A001h, ...) the game turns its CD
    // music off and starts HMI's MIDI driver, which cannot run: a crash at the start (link e66c9, issue #4)
    s[0x18..0x1c].fill(0);
}

/// The system allocator, noting a failed request (size, alignment, backtrace) in `alloc_fail.txt` before
/// Rust's out-of-memory abort, which in the Windows build prints nowhere.
struct NotingAlloc;

unsafe impl std::alloc::GlobalAlloc for NotingAlloc {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { std::alloc::System.alloc(l) };
        if p.is_null() {
            note_alloc_failure(l.size(), l.align());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { std::alloc::System.alloc_zeroed(l) };
        if p.is_null() {
            note_alloc_failure(l.size(), l.align());
        }
        p
    }
    unsafe fn realloc(&self, ptr: *mut u8, l: std::alloc::Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { std::alloc::System.realloc(ptr, l, new_size) };
        if p.is_null() {
            note_alloc_failure(new_size, l.align());
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, l: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(ptr, l) }
    }
}

#[global_allocator]
static ALLOC: NotingAlloc = NotingAlloc;

fn note_alloc_failure(size: usize, align: usize) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let bt = std::backtrace::Backtrace::force_capture();
    let _ = std::fs::write("alloc_fail.txt", format!("allocation of {size} bytes (align {align}) failed\n{bt}\n"));
    BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
}

fn main() -> ExitCode {
    // Screamer's timing (its frame timer, the menus' waits, 60 fps) is built on the cooperative timer: without it the
    // game crawled under Wine (62 frames in 40 s) and crashed to the desktop on Windows. On
    // always, not only by the Deck's launch options (still overridable for tests). Set before any thread starts, and
    // inherited by the launcher's child process.
    if std::env::var_os("SR_COOPERATIVE_TIMER").is_none() {
        unsafe { std::env::set_var("SR_COOPERATIVE_TIMER", "1") };
    }
    if let Some(code) = launcher::run_as_launcher() {
        return code;
    }
    let mut args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            message::error(&e);
            return ExitCode::from(2);
        }
    };
    let logs = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("logs"))).unwrap_or_else(|| "logs".into());
    log::init(&logs.join("runtime.log"), args.level);
    // VGA memory and DOS memory at their true addresses, in the program's image (dosmem.rs)
    dosmem::open();
    // no game named: Screamer beside the program, if it is there
    if args.folder.is_none() {
        let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
        screamer_beside(&exe_dir, &mut args);
    }
    // a panic aborts the process (no console in the Windows build): its message goes to the log first
    std::panic::set_hook(Box::new(|info| {
        log::write(Level::Error, format_args!("panic: {info}"));
        log::flush();
    }));
    let settings_path = args.data.join("settings.ini");
    let (mut settings, warnings) = Settings::load(&settings_path);
    for w in warnings {
        log::write(Level::Warn, format_args!("{}: {w}", settings_path.display()));
    }
    // the game: named on the command line, or found beside the program
    let read = settings.to_ini();
    let (game, cd) = if let Some(folder) = args.folder.clone() {
        log::write(Level::Info, format_args!("game folder: {} (CD: {})", folder.display(), args.disc.as_ref().map_or("none".into(), |d| d.display().to_string())));
        (folder, args.disc.clone())
    } else {
        log::write(Level::Error, format_args!("no Screamer game: {}", args.problem.as_deref().unwrap_or("nothing found beside the program")));
        log::flush();
        let problem = args.problem.clone().unwrap_or_else(|| "No Screamer game found.".into());
        message::error(&format!("{problem}\n\n{SCREAMER_NEEDS}"));
        return ExitCode::FAILURE;
    };
    // a settings file from an older version lacks the newer options: write it again (with
    // the values just read) so that they appear in it
    let existing = std::fs::read_to_string(&settings_path).unwrap_or_default();
    let migrated = settings.migrate();
    let missing = settings.to_ini().lines().filter(|l| !l.starts_with(';') && l.contains(" = ")).any(|l| {
        let key = l.split(" = ").next().unwrap_or("").trim();
        !existing.lines().any(|e| e.split('=').next().is_some_and(|k| k.trim() == key) && e.contains('='))
    });
    if settings.to_ini() != read || missing || migrated {
        if let Err(e) = std::fs::write(&settings_path, settings.to_ini()) {
            log::write(Level::Warn, format_args!("cannot save {}: {e}", settings_path.display()));
        }
    }
    let script = match args.pad.as_deref().map(sr_input::script::Script::parse).transpose() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("--pad: {e}");
            return ExitCode::from(2);
        }
    };
    let controller = match args.input.unwrap_or(settings.input) {
        InputMode::Keyboard => false,
        InputMode::Controller => true,
        InputMode::Auto => {
            let found = script.is_some() || sr_input::connected_controller().is_some();
            log::write(Level::Info, format_args!("input: {}", if found { "controller connected" } else { "no controller connected, using the keyboard" }));
            found
        }
    };
    let c_root = args.data.join("C");
    let keys = match prepare_install(&c_root, &game, controller) {
        Ok(k) => k,
        Err(e) => {
            log::write(Level::Error, format_args!("cannot prepare the game folder: {e}"));
            return ExitCode::FAILURE;
        }
    };
    // SR_HEADLESS=1 (diagnostics): no window, no Direct3D, no sound -- the game runs without a
    // renderer for --seconds, with scripted keys (--keys); for testing under Wine where no window may be opened
    if std::env::var_os("SR_HEADLESS").is_some() {
        if std::env::var_os("SR_DETERMINISTIC").is_some() {
            sr_runtime::time::set_deterministic(true);
        }
        if let Some(script) = &args.keys {
            let sink = |sc| {
                if !next_view(sc) {
                    sr_runtime::events::push_scancode(sc);
                }
            };
            if let Err(e) = keyscript::spawn(script, sink) {
                log::write(Level::Error, format_args!("--keys: {e}"));
                return ExitCode::from(2);
            }
        }
        log::write(Level::Info, format_args!("headless: null renderer, no sound"));
        let cfg = sr_runtime::Config {
            folder: game,
            cd,
            c_root,
            exe: args.exe,
            run_for: args.seconds.map(std::time::Duration::from_secs_f64),
            backend: None,
            audio: None,
            interpolate: false,
            fps_cap: settings.fps_cap,
        };
        let result = sr_runtime::boot(cfg);
        match &result {
            Ok(code) => log::write(Level::Info, format_args!("game exited with status {code}")),
            Err(e) => log::write(Level::Error, format_args!("{e}")),
        }
        log::flush();
        return if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    let audio = sr_audio::Audio::start();
    audio.set_volumes(sr_audio::Volumes { master: settings.master_volume, music: settings.music_volume, sfx: settings.sfx_volume });
    audio.set_original_mixing(settings.original_mixing);
    let pad = Arc::new(Mutex::new(settings.pad.clone()));
    // CRT emulation: the shader library next to the program (crt-shaders.pak, generated from
    // ShaderGlass; without it the CRT tab says so) and the settings the renderer follows
    let crt_pack = match sr_crt::Pack::open(&sr_crt::pack::default_path()) {
        Ok(p) => {
            log::write(Level::Info, format_args!("crt: {} ({}): {} presets", p.path.display(), p.index.source, p.index.presets.len()));
            Some(Arc::new(p))
        }
        Err(e) => {
            log::write(Level::Info, format_args!("crt: no shader library ({}: {e})", sr_crt::pack::default_path().display()));
            None
        }
    };
    let crt = sr_crt::CrtLive::new(settings.crt_live(), crt_pack);
    crt_menu::set_data(&args.data);
    // the settings overlay (F12 / controller Back) and what its changes reach
    let overlay: sr_render::overlay::SharedMenu = Arc::new(Mutex::new(menu::build(&settings, &crt)));
    let menu_ctx: Arc<OnceLock<menu::Context>> = Arc::new(OnceLock::new());
    let keyboard_cell: Arc<OnceLock<Arc<sr_input::KeyboardState>>> = Arc::new(OnceLock::new());
    // Keys from the window, scripted keys and the controller's menu buttons: to the overlay
    // while it is open, otherwise to the guest (and the keyboard merge).
    let key_event = {
        let (overlay, menu_ctx, keyboard_cell, crt) = (overlay.clone(), menu_ctx.clone(), keyboard_cell.clone(), crt.clone());
        let after_e0 = Arc::new(AtomicBool::new(false));
        move |sc: u8| {
            // CRT emulation's hold key (ShaderGlass's hold-Tab): while it is down the game is
            // shown without the shader; never passed to the game (pressed while the settings
            // are open it is theirs; released, always the end of the hold)
            let extended = after_e0.swap(sc == 0xe0, Relaxed);
            let (hold, active) = {
                let s = crt.settings.lock().unwrap();
                (s.hold_scancode(), s.active)
            };
            if hold != 0 && active && sc != 0xe0 && !extended && sc & 0x7f == hold {
                let down = sc & 0x80 == 0;
                if !down {
                    crt.hold.store(false, Relaxed);
                    return;
                }
                if !overlay.lock().unwrap().open {
                    crt.hold.store(true, Relaxed);
                    return;
                }
            }
            let (taken, opened) = {
                let mut m = overlay.lock().unwrap();
                let was_open = m.open;
                let taken = m.key(sc);
                if !m.changed.is_empty() {
                    if let Some(ctx) = menu_ctx.get() {
                        menu::apply(ctx, &mut m);
                    }
                }
                // opened: the display items follow the window (resized, moved to a monitor)
                if !was_open && m.open {
                    if let Some(ctx) = menu_ctx.get() {
                        display::refresh_items(ctx, &mut m, true);
                    }
                }
                // closed: the CRT shader in use goes to the top of the recent ones
                if was_open && !m.open {
                    if let Some(ctx) = menu_ctx.get() {
                        crt_menu::closed(ctx, &mut m);
                    }
                }
                sr_runtime::events::MENU_OPEN.store(m.open, Relaxed);
                (taken, !was_open && m.open)
            };
            let keyboard = keyboard_cell.get();
            if opened {
                // the game is paused with the overlay: let go of any key it sees held
                if let Some(kb) = keyboard {
                    for (code, down) in kb.snapshot().iter().enumerate() {
                        if *down {
                            kb.scancode(code as u8 | 0x80);
                            sr_runtime::events::push_scancode(code as u8 | 0x80);
                        }
                    }
                }
            }
            if taken {
                return;
            }
            if next_view(sc) {
                return;
            }
            // the controller's map zoom input: the game's M key, held for a few frames
            if sc == sr_input::MAP_KEY {
                sr_runtime::events::push_scancode(0x32);
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(80));
                    sr_runtime::events::push_scancode(0x32 | 0x80);
                });
                return;
            }
            if let Some(kb) = keyboard {
                kb.scancode(sc);
            }
            sr_runtime::events::push_scancode(sc);
        }
    };
    let input = sr_input::start(
        sr_input::InputConfig { pad: pad.clone(), keyboard: controller.then_some(keys), menu_keys: settings.menu_buttons, script },
        Box::new(|j, connected| sr_runtime::joystick::GAMEPORT.set(j.axes, j.buttons, connected)),
        Box::new(key_event.clone()),
        Box::new(|msg| log::write(Level::Info, format_args!("input: {msg}"))),
    );
    let _ = keyboard_cell.set(input.keyboard.clone());
    // SR_DETERMINISTIC=1: virtual time (diagnostics; see sr_runtime::time)
    if std::env::var_os("SR_DETERMINISTIC").is_some() {
        sr_runtime::time::set_deterministic(true);
    }
    sr_render::window::init_dpi();
    // graphics.renderer (read at each race's start; SR_S1_NATIVE=1 / 0 overrides it)
    sr_runtime::profile::set_modern_renderer(settings.native_renderer);
    sr_runtime::interp::set_vsync(settings.vsync);
    let key_sink = Box::new(key_event.clone());
    let mode = if args.fullscreen { sr_render::window::WindowMode::Borderless } else { settings.window };
    let window = match sr_render::window::spawn("Screamer Enhanced", settings.width, settings.height, mode, key_sink) {
        Ok(w) => w,
        Err(e) => {
            log::write(Level::Error, format_args!("cannot create the window: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let mut render = sr_render::RenderSettings {
        filter: args.filter.unwrap_or(settings.filter),
        vsync: settings.vsync,
        dump: args.dump.clone(),
        aspect: args.aspect.unwrap_or(settings.aspect),
        render_scale: settings.render_scale,
        exclusive_mode: settings.exclusive_resolution,
        show_fps: settings.show_fps,
        live: None,
        menu: Some(overlay.clone()),
        crt: Some(crt.clone()),
    };
    let live = sr_render::LiveRender::new(&render);
    render.live = Some(live.clone());
    let _ = menu_ctx.set(menu::Context {
        settings: Mutex::new(settings.clone()),
        path: settings_path.clone(),
        live,
        audio: audio.clone(),
        hwnd: window.hwnd,
        pad,
        crt: crt.clone(),
        data: args.data.clone(),
    });
    // the resolutions the window's monitor offers, the render scale's pixels
    if let Some(ctx) = menu_ctx.get() {
        display::refresh_items(ctx, &mut overlay.lock().unwrap(), true);
    }
    let backend = match sr_render::D3dBackend::new(&window, render) {
        Ok(b) => b,
        Err(e) => {
            log::write(Level::Error, format_args!("cannot initialise Direct3D 11: {e}"));
            return ExitCode::FAILURE;
        }
    };
    // closing the window ends the game
    let closed = window.closed.clone();
    std::thread::spawn(move || {
        while !closed.load(Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        log::write(Level::Info, format_args!("window closed"));
        log::flush();
        sr_runtime::terminate(0);
    });
    if let Some(script) = &args.keys {
        if let Err(e) = keyscript::spawn(script, key_event) {
            log::write(Level::Error, format_args!("--keys: {e}"));
            return ExitCode::from(2);
        }
    }
    let cfg = sr_runtime::Config {
        folder: game,
        cd,
        c_root,
        exe: args.exe,
        run_for: args.seconds.map(std::time::Duration::from_secs_f64),
        backend: Some(Box::new(backend)),
        audio: Some(audio),
        // SR_INTERP=0 / 1 overrides the setting (diagnostics)
        interpolate: std::env::var("SR_INTERP").map(|v| v != "0").unwrap_or(settings.interpolate),
        fps_cap: settings.fps_cap,
    };
    let result = sr_runtime::boot(cfg);
    match result {
        Ok(code) => {
            log::write(Level::Info, format_args!("game exited with status {code}"));
            log::flush();
            ExitCode::from(code as u8)
        }
        Err(e) => {
            log::write(Level::Error, format_args!("{e}"));
            log::flush();
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sound_cards;

    fn field(s: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(s[at..at + 4].try_into().unwrap())
    }

    /// SETUP's "Music card" set to a MIDI device (issue #4): the game must still get CD music.
    #[test]
    fn the_music_card_is_the_cd() {
        let mut s = vec![0u8; 144];
        s[0..4].copy_from_slice(&0xe016u32.to_le_bytes());
        s[0x18..0x1c].copy_from_slice(&0xa001u32.to_le_bytes());
        s[0x40] = 9;
        sound_cards(&mut s);
        assert_eq!(field(&s, 0x18), 0);
        assert_eq!(field(&s, 0), 0xe016);
        assert_eq!(s[0x40], 9, "the rest of the record is kept");
    }

    #[test]
    fn without_a_sound_card_it_gets_one() {
        let mut s = vec![0u8; 144];
        sound_cards(&mut s);
        assert_eq!(field(&s, 0), 0xe016);
    }
}
