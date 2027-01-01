//! Knowledge about specific original executables.
//!
//! A profile is selected by the SHA-256 of the executable and installs the hooks that
//! replace hardware-facing library code. Every hook re-checks the original bytes at its
//! address before patching, so a wrong profile can never patch the wrong code.

mod screamer;

pub use screamer::scene::set_modern_renderer;

use crate::Machine;

pub struct Profile {
    pub name: &'static str,
    pub sha256: &'static str,
    pub install: fn(&mut Machine) -> Result<(), String>,
}

pub static PROFILES: &[Profile] = &[
    Profile {
        name: "Screamer, software, low resolution (STARTL.EXE)",
        sha256: "ad20fa3919ecf86da5931e2e0e495d4043f6be8c44e57299114528d87ee27ec7",
        install: screamer::install_startl,
    },
    Profile {
        name: "Screamer, software, high resolution (STARTH.EXE)",
        sha256: "1246afc95463f96598d5fee764fc99c847b6d3e0bf8ca2268bd362c664bb28a3",
        install: screamer::install_starth,
    },
];

pub fn find(sha256: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.sha256 == sha256)
}
