//! Screamer 2's 3dfx program (`S2_3DFX.EXE`, the patch that loads `GLIDE2X.OVL`), run through Rally's
//! profile: the engine is largely Screamer Rally's, so every link address the runtime knows from
//! `STRT3FX.EXE` is translated to Screamer 2's through an address map made by comparing the two
//! programs (`s2_3dfx_map.rs`, made by `tools/screamer2/addrmap.py`).
//! Hooks and patches whose bytes are not there in Screamer 2 are skipped with a warning.

use crate::Machine;

#[path = "s2_3dfx_map.rs"]
mod map;

pub fn install(m: &mut Machine) -> Result<(), String> {
    m.img.xlat = Some(map::S2_3DFX_MAP);
    m.lenient = true;
    // Rally's extras (Modern Renderer, detail, visibility, draw distance, interpolation ...) are
    // installed as for Rally, so graphics.renderer chooses as there; SR_S2_EXTRAS=0 leaves them
    // out (the game's own Glide drawing only, as the first Screamer 2 builds ran)
    m.core_only = std::env::var("SR_S2_EXTRAS").is_ok_and(|v| v.trim() == "0");
    if m.core_only {
        crate::warn!("Screamer 2: Rally's extras left out (SR_S2_EXTRAS=0)");
    }
    crate::info!("Screamer 2: Rally's profile through an address map of {} ranges", map::S2_3DFX_MAP.len());
    super::strt3fx::install(m)
}

/// fs:/gs: accesses of the polygon engine's second clipper (Rally link cfb1c-cfe84; Screamer 2 +0x1d20), after the
/// block Rally's profile patches (ced83-cf4xx). Rally never runs it; Screamer 2's 3D menu does (gs:[ebx+4] at cfbcf
/// faulted on the Deck, 17 Dec 2026). Found by a linear sweep of both programs: the same 40 instructions, the same bytes.
pub const CLIPPER2_SEGMENT_SITES: &[(u32, &[u8])] = &[
    (0xcfb1c, &[0x64, 0x83, 0x3c, 0x6d, 0x00, 0x00, 0x00, 0x00, 0x00]), // cmp dword ptr fs:[ebp*2], 0
    (0xcfb38, &[0x64, 0x83, 0x7d, 0x00, 0x00]), // cmp dword ptr fs:[ebp], 0
    (0xcfb3f, &[0x64, 0x83, 0x3b, 0x00]), // cmp dword ptr fs:[ebx], 0
    (0xcfbac, &[0x64, 0x83, 0x3b, 0x00]), // cmp dword ptr fs:[ebx], 0
    (0xcfbb3, &[0x64, 0x8b, 0x75, 0x00]), // mov esi, dword ptr fs:[ebp]
    (0xcfbb7, &[0x64, 0x8b, 0x0b]), // mov ecx, dword ptr fs:[ebx]
    (0xcfbc2, &[0x65, 0x8b, 0x45, 0x04]), // mov eax, dword ptr gs:[ebp + 4]
    (0xcfbc6, &[0x65, 0x2b, 0x43, 0x04]), // sub eax, dword ptr gs:[ebx + 4]
    (0xcfbcf, &[0x65, 0x03, 0x43, 0x04]), // add eax, dword ptr gs:[ebx + 4]
    (0xcfbf6, &[0x65, 0x8b, 0x45, 0x00]), // mov eax, dword ptr gs:[ebp]
    (0xcfbfa, &[0x65, 0x2b, 0x03]), // sub eax, dword ptr gs:[ebx]
    (0xcfc02, &[0x65, 0x03, 0x03]), // add eax, dword ptr gs:[ebx]
    (0xcfc3c, &[0x64, 0x8b, 0x33]), // mov esi, dword ptr fs:[ebx]
    (0xcfc3f, &[0x64, 0x8b, 0x4d, 0x00]), // mov ecx, dword ptr fs:[ebp]
    (0xcfc4c, &[0x65, 0x8b, 0x43, 0x04]), // mov eax, dword ptr gs:[ebx + 4]
    (0xcfc50, &[0x65, 0x2b, 0x45, 0x04]), // sub eax, dword ptr gs:[ebp + 4]
    (0xcfc59, &[0x65, 0x03, 0x45, 0x04]), // add eax, dword ptr gs:[ebp + 4]
    (0xcfc80, &[0x65, 0x8b, 0x03]), // mov eax, dword ptr gs:[ebx]
    (0xcfc83, &[0x65, 0x2b, 0x45, 0x00]), // sub eax, dword ptr gs:[ebp]
    (0xcfc8c, &[0x65, 0x03, 0x45, 0x00]), // add eax, dword ptr gs:[ebp]
    (0xcfce8, &[0x64, 0x8b, 0x04, 0x6d, 0x00, 0x00, 0x00, 0x00]), // mov eax, dword ptr fs:[ebp*2]
    (0xcfd09, &[0x64, 0x8b, 0x45, 0x00]), // mov eax, dword ptr fs:[ebp]
    (0xcfd15, &[0x64, 0x8b, 0x03]), // mov eax, dword ptr fs:[ebx]
    (0xcfd8c, &[0x64, 0x8b, 0x03]), // mov eax, dword ptr fs:[ebx]
    (0xcfd98, &[0x64, 0x8b, 0x75, 0x00]), // mov esi, dword ptr fs:[ebp]
    (0xcfd9c, &[0x64, 0x8b, 0x0b]), // mov ecx, dword ptr fs:[ebx]
    (0xcfdaa, &[0x65, 0x8b, 0x45, 0x04]), // mov eax, dword ptr gs:[ebp + 4]
    (0xcfdae, &[0x65, 0x2b, 0x43, 0x04]), // sub eax, dword ptr gs:[ebx + 4]
    (0xcfdb7, &[0x65, 0x03, 0x43, 0x04]), // add eax, dword ptr gs:[ebx + 4]
    (0xcfde3, &[0x65, 0x8b, 0x45, 0x00]), // mov eax, dword ptr gs:[ebp]
    (0xcfde7, &[0x65, 0x2b, 0x03]), // sub eax, dword ptr gs:[ebx]
    (0xcfdef, &[0x65, 0x03, 0x03]), // add eax, dword ptr gs:[ebx]
    (0xcfe2c, &[0x64, 0x8b, 0x33]), // mov esi, dword ptr fs:[ebx]
    (0xcfe2f, &[0x64, 0x8b, 0x4d, 0x00]), // mov ecx, dword ptr fs:[ebp]
    (0xcfe3f, &[0x65, 0x8b, 0x43, 0x04]), // mov eax, dword ptr gs:[ebx + 4]
    (0xcfe43, &[0x65, 0x2b, 0x45, 0x04]), // sub eax, dword ptr gs:[ebp + 4]
    (0xcfe4c, &[0x65, 0x03, 0x45, 0x04]), // add eax, dword ptr gs:[ebp + 4]
    (0xcfe78, &[0x65, 0x8b, 0x03]), // mov eax, dword ptr gs:[ebx]
    (0xcfe7b, &[0x65, 0x2b, 0x45, 0x00]), // sub eax, dword ptr gs:[ebp]
    (0xcfe84, &[0x65, 0x03, 0x45, 0x00]), // add eax, dword ptr gs:[ebp]
];
