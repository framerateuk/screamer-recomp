//! The bottom megabyte's DOS areas, owned by the program's own image.
//!
//! The original program writes its picture to VGA video memory at linear A0000h and keeps DOS memory at
//! C0000h-FFFFFh, so both have to exist at those true addresses in this process. The launcher used to reserve them
//! in the suspended game process, but Windows fills the bottom megabyte before that: the process parameters, a mapped
//! file and WoW64's 64-bit thread stack (70000h-B0000h) sat there on a test PC, so the reservation failed, DOS memory
//! fell back to virtual and the first picture crashed (21 Dec 2026). Windows maps the program's image first of all,
//! so the program is linked at 90000h (build.rs) and the first thing in its code section is a 444 KB block of
//! padding, 91000h-FFFFFh (the linker's /ORDER puts it first). `open` makes A0000h-FFFFFh of it read-write and
//! zero: the areas are then part of the image in every process, on Windows and under Wine alike.

use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

/// VGA memory and DOS memory: A0000h-FFFFFh.
const AREAS: (usize, usize) = (0x000a_0000, 0x0010_0000);

std::arch::global_asm!(
    ".section .text,\"xr\",discard,_sr_dos_areas",
    ".globl _sr_dos_areas",
    ".p2align 12",
    "_sr_dos_areas:",
    ".fill 0x6f000, 1, 0xcc",
);

unsafe extern "C" {
    static sr_dos_areas: u8;
}

/// Is the padding over the areas (this build's layout)? The launcher then reserves nothing.
pub fn in_image() -> bool {
    let start = &raw const sr_dos_areas as usize;
    start <= AREAS.0 && start + 0x6f000 >= AREAS.1
}

/// Make the areas read-write and zero, and tell the runtime they are there. False (and nothing changed) if the
/// padding is not where it has to be.
pub fn open() -> bool {
    if !in_image() {
        let start = &raw const sr_dos_areas as usize;
        sr_runtime::warn!("DOS areas: the padding is at {start:#x}, not over {:#x}-{:#x}", AREAS.0, AREAS.1);
        return false;
    }
    let mut old = 0;
    if unsafe { VirtualProtect(AREAS.0 as *const _, AREAS.1 - AREAS.0, PAGE_READWRITE, &mut old) } == 0 {
        sr_runtime::warn!("DOS areas: cannot make {:#x}-{:#x} writable: {}", AREAS.0, AREAS.1, std::io::Error::last_os_error());
        return false;
    }
    unsafe { std::ptr::write_bytes(AREAS.0 as *mut u8, 0, AREAS.1 - AREAS.0) };
    sr_runtime::mem::set_dos_areas_in_image();
    true
}
