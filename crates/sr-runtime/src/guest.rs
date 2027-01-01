//! The boundary between host and guest code.
//!
//! * `enter` switches from the host thread to the guest: it saves the host callee-saved
//!   registers and ESP, loads the guest registers and jumps to the guest entry point.
//! * The trap layer leaves the guest by pointing EIP at `exit_trampoline`, which restores
//!   the saved host state and returns from `enter`.
//! * Hooks: a patched guest address jumps to a 10-byte stub (`push id; jmp common`), the
//!   common entry saves the guest registers as a `HookFrame`, calls `dispatch`, and resumes
//!   wherever the handler says.
//!
//! Only one guest thread exists, so the saved state lives in statics.

use core::arch::naked_asm;

use crate::cpu::HookFrame;

/// Initial guest register state for `enter`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct EntryRegs {
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
    pub esi: u32,
    pub edi: u32,
    pub ebp: u32,
    pub esp: u32,
    pub eip: u32,
}

static mut HOST_ESP: u32 = 0;
/// The Win32 thread block's selector (what FS must hold whenever runtime code runs).
pub(crate) static mut TEB_SEL: u16 = 0;
/// FS as the guest left it, when it was not the thread block's selector at a hook (0: it was).
static mut GUEST_FS: u16 = 0;
/// The thread block's linear address and its fields 18h..34h (Self, process / thread ids, TLS, PEB) as
/// they were at entry: checked at every hook, as an unpatched fs: write of the guest would land there.
static mut TEB_LIN: u32 = 0;
static mut TEB_WATCH: [u32; 7] = [0; 7];

fn check_teb(frame: &HookFrame) {
    unsafe {
        if TEB_LIN == 0 {
            return;
        }
        for i in 0..7 {
            let p = (TEB_LIN + 0x18 + 4 * i as u32) as *mut u32;
            let now = std::ptr::read_volatile(p);
            if now != TEB_WATCH[i] {
                crate::error!(
                    "thread block field {:#x} changed {:#010x} -> {:#010x} before hook {} (return address {:#x}); put back",
                    0x18 + 4 * i,
                    TEB_WATCH[i],
                    now,
                    frame.slot,
                    frame.stack(0)
                );
                std::ptr::write_volatile(p, TEB_WATCH[i]);
            }
        }
    }
}
static mut ENTRY: EntryRegs = EntryRegs { eax: 0, ebx: 0, ecx: 0, edx: 0, esi: 0, edi: 0, ebp: 0, esp: 0, eip: 0 };

#[unsafe(naked)]
unsafe extern "C" fn enter_asm() -> u32 {
    naked_asm!(
        "push ebp",
        "push ebx",
        "push esi",
        "push edi",
        "mov dword ptr [{host_esp}], esp",
        "mov esp, dword ptr [{entry} + 28]",
        "push dword ptr [{entry} + 32]",
        "mov eax, dword ptr [{entry} + 0]",
        "mov ebx, dword ptr [{entry} + 4]",
        "mov ecx, dword ptr [{entry} + 8]",
        "mov edx, dword ptr [{entry} + 12]",
        "mov esi, dword ptr [{entry} + 16]",
        "mov edi, dword ptr [{entry} + 20]",
        "mov ebp, dword ptr [{entry} + 24]",
        "cld",
        "ret",
        host_esp = sym HOST_ESP,
        entry = sym ENTRY,
    )
}

/// Guest code continues here (with EAX = exit status) when the program terminates.
#[unsafe(naked)]
pub unsafe extern "C" fn exit_trampoline() {
    naked_asm!(
        "mov esp, dword ptr [{host_esp}]",
        "pop edi",
        "pop esi",
        "pop ebx",
        "pop ebp",
        "cld",
        "ret",
        host_esp = sym HOST_ESP,
    )
}

/// Run the guest until it exits; returns its exit status.
///
/// # Safety
/// The guest image must be loaded and the trap layer installed; must be called on the
/// guest thread.
pub unsafe fn enter(regs: EntryRegs) -> u32 {
    unsafe {
        let teb: u16;
        core::arch::asm!("mov {sel:x}, fs", sel = out(reg) teb, options(nomem, nostack, preserves_flags));
        TEB_SEL = teb;
        let lin: u32;
        core::arch::asm!("mov {l}, dword ptr fs:[0x18]", l = out(reg) lin, options(nostack, preserves_flags));
        TEB_LIN = lin;
        for i in 0..7 {
            TEB_WATCH[i] = *((lin + 0x18 + 4 * i as u32) as *const u32);
        }
        ENTRY = regs;
        enter_asm()
    }
}

/// The guest had loaded FS with a real selector (seen at a hook): its virtual FS from now on.
#[cold]
pub(crate) fn guest_fs_loaded(sel: u16) {
    use crate::sel::{NO_SELECTOR, SELBASE, Seg};
    let base = SELBASE[(sel >> 3) as usize].load(std::sync::atomic::Ordering::Relaxed);
    let base = if base == NO_SELECTOR { 0 } else { base };
    crate::machine().sel.set_virt(Seg::Fs, sel, base);
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| crate::info!("guest loaded FS natively with {sel:#06x} (base {base:#x}); FS put back on the Win32 thread block"));
}

/// Common hook entry. Stack on arrival: `[esp] = hook id`, guest state otherwise intact.
///
/// FS must hold the thread block for any runtime code (Windows and Rust's thread-locals read it). The
/// guest's loads of emulated selectors trap and leave FS alone, but a load of a real one (the flat data
/// selector: the game's `mov ds, ax / ... / mov fs, ax`) does not: such a value is taken back here
/// before anything else runs, and becomes the guest's virtual FS (`hook_dispatch`).
#[unsafe(naked)]
pub unsafe extern "C" fn hook_common() {
    naked_asm!(
        "pushfd",
        "push eax",
        "mov eax, fs",
        "cmp ax, word ptr [{teb}]",
        "je 2f",
        "mov word ptr [{guest_fs}], ax",
        "mov ax, word ptr [{teb}]",
        "mov fs, ax",
        "2:",
        "pop eax",
        "pushad",
        "cld",
        "push esp",
        "call {dispatch}",
        "add esp, 4",
        "mov dword ptr [esp + 36], eax",
        "popad",
        "popfd",
        "ret",
        dispatch = sym hook_dispatch,
        teb = sym TEB_SEL,
        guest_fs = sym GUEST_FS,
    )
}

/// Call guest code at `func` on another stack (the interrupt stack), with the guest's
/// x87 control word loaded for the duration. `mode` 0 = plain `call`,
/// 1 = interrupt frame (`pushfd; push cs; call`) for handlers ending in `iretd`, 2 = far call
/// (`push cs; call`) for callbacks ending in `retf` (the HMI timer's).
/// All host callee-saved registers and the host control word are restored.
#[unsafe(naked)]
pub unsafe extern "C" fn call_on_stack(func: u32, stack_top: u32, mode: u32, fpu_cw: u32) {
    naked_asm!(
        "push ebp",
        "push ebx",
        "push esi",
        "push edi",
        "mov eax, dword ptr [esp + 20]",
        "mov ecx, dword ptr [esp + 24]",
        "mov edx, dword ptr [esp + 28]",
        "mov ebx, esp",
        "mov esp, ecx",
        "push ebx",
        "sub esp, 4",
        "fnstcw word ptr [esp]",
        "push dword ptr [ebx + 32]",
        "fldcw word ptr [esp]",
        "add esp, 4",
        "cld",
        "test edx, edx",
        "jz 2f",
        "cmp edx, 2",
        "je 4f",
        "pushfd",
        "4:",
        ".byte 0x0e", // push cs (32-bit operand size: 4 bytes, as the CPU pushes for an interrupt)
        "call eax",
        "jmp 3f",
        "2:",
        "call eax",
        "3:",
        // the guest may leave a real selector in FS (see hook_common): take the thread block back
        "push eax",
        "mov eax, fs",
        "cmp ax, word ptr [{teb}]",
        "je 5f",
        "cmp word ptr [{teb}], 0",
        "je 5f",
        "mov word ptr [{guest_fs}], ax",
        "mov ax, word ptr [{teb}]",
        "mov fs, ax",
        "5:",
        "pop eax",
        "cld",
        "fldcw word ptr [esp]",
        "add esp, 4",
        "pop esp",
        "pop edi",
        "pop esi",
        "pop ebx",
        "pop ebp",
        "ret",
        teb = sym TEB_SEL,
        guest_fs = sym GUEST_FS,
    )
}

/// A real selector the guest left in FS (taken back by hook_common or after a call into the
/// guest) becomes its virtual FS.
pub(crate) fn sync_guest_fs() {
    let fs = unsafe { std::mem::replace(&mut *std::ptr::addr_of_mut!(GUEST_FS), 0) };
    if fs != 0 {
        guest_fs_loaded(fs);
    }
}

extern "C" fn hook_dispatch(frame: *mut HookFrame) -> u32 {
    let frame = unsafe { &mut *frame };
    check_teb(frame);
    sync_guest_fs();
    // The guest's x87 control word (precision and rounding of all its physics) must come
    // back unchanged from host code: drivers and runtime libraries called while handling
    // the hook may set their own.
    let mut cw: u16 = 0;
    unsafe { core::arch::asm!("fnstcw word ptr [{}]", in(reg) &mut cw as *mut u16) };
    let r = crate::hooks::dispatch(frame);
    // guest code called by the handler (timer events) may have loaded FS too
    sync_guest_fs();
    let mut now: u16 = 0;
    unsafe { core::arch::asm!("fnstcw word ptr [{}]", in(reg) &mut now as *mut u16) };
    if now != cw {
        static REPORTED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if REPORTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
            crate::warn!("x87 control word changed by host code during a hook: {cw:#06x} -> {now:#06x} (restored)");
        }
        unsafe { core::arch::asm!("fldcw word ptr [{}]", in(reg) &cw as *const u16) };
    }
    r
}

/// Set the Win32 TEB stack bounds of the current thread (NT_TIB StackBase / StackLimit) so
/// exception dispatch accepts the guest stack. Returns the previous bounds.
pub unsafe fn set_stack_bounds(base: u32, limit: u32) -> (u32, u32) {
    let (old_base, old_limit): (u32, u32);
    unsafe {
        core::arch::asm!(
            "mov {ob}, dword ptr fs:[4]",
            "mov {ol}, dword ptr fs:[8]",
            "mov dword ptr fs:[4], {b}",
            "mov dword ptr fs:[8], {l}",
            ob = out(reg) old_base,
            ol = out(reg) old_limit,
            b = in(reg) base,
            l = in(reg) limit,
        );
    }
    (old_base, old_limit)
}
