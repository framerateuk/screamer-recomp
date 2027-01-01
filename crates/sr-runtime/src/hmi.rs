//! HMI Sound Operating System (SOS) 3.x, its timer service replaced at API level: it drives the game clock. (The
//! digital sound: `crate::sos_digi`.)
//!
//! The original library programs the PIT and hooks IRQ0; neither can (or should) run on Windows.
//!
//! Calling convention: Watcom register calls, arguments in EAX, EDX, EBX, ECX; result in EAX.

use crate::Machine;
use crate::cpu::HookFrame;
use crate::hooks::HookResult;
use crate::mem;

const SOS_NO_ERROR: u32 = 0;
const SOS_INVALID_HANDLE: u32 = 10;

fn caller_link(m: &Machine, f: &HookFrame) -> u32 {
    m.img.to_link(f.stack(0)).unwrap_or(0)
}

/// `sosTIMERInitSystem(rate, flags)`
pub fn timer_init(_m: &mut Machine, f: &mut HookFrame, _: u32) -> HookResult {
    crate::debug!("sosTIMERInitSystem(rate {}, flags {:#x})", f.eax, f.edx);
    f.eax = SOS_NO_ERROR;
    HookResult::Return(0)
}

/// `sosTIMERUnInitSystem(flags)`
pub fn timer_uninit(m: &mut Machine, f: &mut HookFrame, _: u32) -> HookResult {
    crate::debug!("sosTIMERUnInitSystem");
    if let Some(s) = &m.sched {
        s.shared.lock().unwrap().events.clear();
    }
    f.eax = SOS_NO_ERROR;
    HookResult::Return(0)
}

/// `sosTIMERRegisterEvent(rate, callback, &handle)` with the callback a far pointer in CX:EBX (it ends in `retf`) and
/// the handle's far pointer on the stack (offset, then selector: `ret 8`). `arg` = the link address where the HMI
/// library starts (callers at or above it are its drivers, not the game).
pub fn timer_register_far(m: &mut Machine, f: &mut HookFrame, arg: u32) -> HookResult {
    let (rate, cb, out) = (f.eax, f.ebx, f.stack(1));
    let caller = caller_link(m, f);
    // a null callback: the digital driver's service, left out by the native mixer (`sos_digi`)
    let internal = caller >= arg || cb == 0;
    let sched = m.sched.as_ref().expect("scheduler");
    let handle = sched.register(rate, cb, internal);
    unsafe { mem::wr32(out, handle) };
    crate::info!(
        "sosTIMERRegisterEvent({rate} Hz, far {:#x}:{}) from link {caller:#x} -> handle {handle}{}",
        f.ecx & 0xffff,
        m.where_(cb),
        if internal { " [HMI driver service: not run]" } else { "" }
    );
    f.eax = SOS_NO_ERROR;
    HookResult::Return(8)
}

/// `sosTIMERAlterEventRate(handle, rate)`
pub fn timer_alter(m: &mut Machine, f: &mut HookFrame, _: u32) -> HookResult {
    let ok = m.sched.as_ref().expect("scheduler").alter_rate(f.eax, f.edx);
    crate::debug!("sosTIMERAlterEventRate(handle {}, {} Hz)", f.eax, f.edx);
    f.eax = if ok { SOS_NO_ERROR } else { SOS_INVALID_HANDLE };
    HookResult::Return(0)
}

/// `sosTIMERRemoveEvent(handle)`
pub fn timer_remove(m: &mut Machine, f: &mut HookFrame, _: u32) -> HookResult {
    let ok = m.sched.as_ref().expect("scheduler").remove(f.eax);
    crate::debug!("sosTIMERRemoveEvent(handle {})", f.eax);
    f.eax = if ok { SOS_NO_ERROR } else { SOS_INVALID_HANDLE };
    HookResult::Return(0)
}

/// `sosTIMERGetEventRate(handle)`
pub fn timer_get_rate(m: &mut Machine, f: &mut HookFrame, _: u32) -> HookResult {
    f.eax = m.sched.as_ref().expect("scheduler").rate_of(f.eax).unwrap_or(0);
    HookResult::Return(0)
}
