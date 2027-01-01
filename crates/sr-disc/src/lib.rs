//! Access to a PC game CD, independent of how the user stored the disc: the ISO 9660 file system on the data track
//! and the raw sectors of every track (Screamer's music is on the audio tracks after it).
//!
//! Supported sources:
//! * Alcohol 120% `MDS` + `MDF` (raw 2352-byte sectors)
//! * CUE sheets with one or more BIN files (raw data or 2048-byte data sectors, audio of either byte order), audio
//!   tracks also as WAV files; tracks in MP3, Ogg or FLAC files are silent
//! * plain ISO 9660 images (data only: no music)

mod cue;
mod iso9660;
mod mds;
pub mod sha256;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub use iso9660::{DirEntry, IsoFs};

/// Bytes in a raw CD sector.
pub const RAW_SECTOR: usize = 2352;
/// Sync pattern at the start of every data sector.
const SYNC: [u8; 12] = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];
/// Bytes of user data in a Mode 1 sector.
pub const DATA_SECTOR: usize = 2048;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Format(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Format(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn format_err<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Format(msg.into()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    /// Mode 1 data (2048 bytes of user data per sector).
    Data,
    /// Red Book audio: 2352 bytes = 588 stereo 16-bit little-endian samples at 44.1 kHz.
    Audio,
}

/// One track of the disc, in absolute sector addresses (LBA, no 150-sector lead-in offset).
#[derive(Clone, Debug)]
pub struct Track {
    pub number: u8,
    pub kind: TrackKind,
    /// LBA of index 1 (where playback starts).
    pub start: u32,
    /// Number of sectors from `start` to the start of the next track (or the end of disc).
    pub length: u32,
}

impl Track {
    pub fn end(&self) -> u32 {
        self.start + self.length
    }
}

/// A run of consecutive sectors stored in one image file.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Segment {
    /// First LBA.
    pub start: u32,
    pub count: u32,
    /// Index into the image's files.
    pub file: usize,
    /// Byte offset of `start` in the file.
    pub offset: u64,
    /// Bytes per stored sector: 2352 (raw) or 2048 (data only).
    pub stride: u32,
    pub audio: bool,
}

/// Where the sectors are in one of a CUE sheet's files. Not `readable`: compressed, or in another format.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Extent {
    pub start: u64,
    pub len: u64,
    pub readable: bool,
}

/// Sheets name files of all kinds (`BINARY`, `WAVE`, `MP3`, and wrongly so): told by the file itself. Compressed sound
/// played as if it were sectors is loud noise.
fn extent(path: &Path, notes: &mut Vec<String>) -> Result<Extent> {
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    let mut head = Vec::new();
    f.by_ref().take(4096).read_to_end(&mut head)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WAVE") {
        if let Some((start, len)) = wave_data(&head, size) {
            return Ok(Extent { start, len, readable: true });
        }
        notes.push(format!("{name}: not 44.1 kHz, 16 bit, stereo: no music from it"));
    } else if [&b"OggS"[..], b"fLaC", b"ID3"].iter().any(|m| head.starts_with(m)) || ["mp3", "ogg", "flac", "opus", "m4a", "ape"].contains(&ext.as_str()) {
        notes.push(format!("{name}: compressed sound: no music from it (raw .bin or .wav tracks are needed)"));
    } else {
        return Ok(Extent { start: 0, len: size, readable: true });
    }
    Ok(Extent { start: 0, len: size, readable: false })
}

/// Start and length of a WAV file's samples, if they are a CD's (its chunks begin in `head`).
fn wave_data(head: &[u8], size: u64) -> Option<(u64, u64)> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(head.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_le_bytes(head.get(o..o + 4)?.try_into().ok()?));
    let (mut at, mut ours) = (12usize, false);
    loop {
        let (id, len) = (head.get(at..at + 4)?, u32_at(at + 4)?);
        match id {
            b"fmt " => ours = matches!(u16_at(at + 8)?, 1 | 0xfffe) && u16_at(at + 10)? == 2 && u32_at(at + 12)? == 44100 && u16_at(at + 22)? == 16,
            b"data" => return ours.then(|| (at as u64 + 8, (len as u64).min(size - at as u64 - 8))),
            _ => {}
        }
        at = at.checked_add(8 + len as usize + (len & 1) as usize)?;
    }
}

/// Whether sound is stored with its bytes the other way round (high byte first, as cdrdao and some other rippers write
/// it): played as it is, it is noise. Music goes from sample to sample in small steps, read the right way round. None:
/// too quiet, or noise either way.
fn other_byte_order(sectors: &[Vec<u8>]) -> Option<bool> {
    let steps = |sample: fn([u8; 2]) -> i16| -> u64 {
        let one = |s: &Vec<u8>| {
            let left: Vec<i64> = s.chunks_exact(4).map(|b| sample([b[0], b[1]]) as i64).collect();
            left.windows(2).map(|w| w[0].abs_diff(w[1])).sum::<u64>()
        };
        sectors.iter().map(one).sum()
    };
    let (low, high) = (steps(i16::from_le_bytes), steps(i16::from_be_bytes));
    if high.saturating_mul(3) < low {
        Some(true)
    } else if low.saturating_mul(3) < high {
        Some(false)
    } else {
        None
    }
}

/// A disc image: a table of contents plus raw sector access.
pub struct Disc {
    path: PathBuf,
    files: Vec<Mutex<File>>,
    segments: Vec<Segment>,
    tracks: Vec<Track>,
    total_sectors: u32,
    /// The audio tracks have their bytes the other way round (`other_byte_order`).
    swapped: bool,
    notes: Vec<String>,
}

impl Disc {
    /// Open a disc image: `.mds` / `.mdf`, `.cue` or `.iso`; a cue sheet under another name
    /// (GOG's `GAME.DAT` / `.ins`) is recognised by its text.
    pub fn open(path: impl AsRef<Path>) -> Result<Disc> {
        let mut disc = Disc::open_as_stored(path.as_ref())?;
        disc.swapped = disc.music_sample().and_then(|s| other_byte_order(&s)).unwrap_or(false);
        if disc.swapped {
            disc.notes.push("the audio tracks are stored high byte first: turned round".into());
        }
        Ok(disc)
    }

    /// A few sectors from all over the audio tracks.
    fn music_sample(&self) -> Option<Vec<Vec<u8>>> {
        let audio: Vec<&Segment> = self.segments.iter().filter(|s| s.audio && s.count > 8).collect();
        let mut out = Vec::new();
        for s in audio.iter().step_by(audio.len().div_ceil(8).max(1)) {
            for part in 1..4 {
                let mut sector = vec![0u8; RAW_SECTOR];
                self.read_stored(s, s.start + s.count / 4 * part, 1, &mut sector).ok()?;
                out.push(sector);
            }
        }
        Some(out)
    }

    /// What is unusual about the image, for the log.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    fn open_as_stored(path: &Path) -> Result<Disc> {
        let mut ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !matches!(ext.as_str(), "mds" | "mdf" | "cue" | "iso") && looks_like_cue(path) {
            ext = "cue".into();
        }
        match ext.as_str() {
            "mds" | "mdf" => {
                let mds_path = path.with_extension("mds");
                let mdf_path = path.with_extension("mdf");
                let desc = mds::parse(&std::fs::read(&mds_path)?)?;
                let file = File::open(&mdf_path)?;
                let size = file.metadata()?.len();
                if desc.sector_size as usize != RAW_SECTOR {
                    return format_err(format!(
                        "unsupported MDF sector size {} (only raw 2352-byte images are supported)",
                        desc.sector_size
                    ));
                }
                let (segments, tracks, total_sectors) = desc.layout(size)?;
                Ok(Disc { path: mdf_path, files: vec![Mutex::new(file)], segments, tracks, total_sectors, swapped: false, notes: Vec::new() })
            }
            "cue" => {
                let text = std::fs::read_to_string(path)?;
                let dir = path.parent().unwrap_or(Path::new("."));
                let notes = std::cell::RefCell::new(Vec::new());
                let (names, segments, tracks, total_sectors) = cue::layout(&text, dir, &|p| extent(p, &mut notes.borrow_mut()))?;
                let files = names.iter().map(|n| File::open(n).map(Mutex::new)).collect::<std::io::Result<Vec<_>>>()?;
                Ok(Disc { path: path.to_path_buf(), files, segments, tracks, total_sectors, swapped: false, notes: notes.into_inner() })
            }
            "iso" => {
                let file = File::open(path)?;
                let total_sectors = (file.metadata()?.len() / DATA_SECTOR as u64) as u32;
                Ok(Disc {
                    path: path.to_path_buf(),
                    files: vec![Mutex::new(file)],
                    segments: vec![Segment { start: 0, count: total_sectors, file: 0, offset: 0, stride: DATA_SECTOR as u32, audio: false }],
                    tracks: vec![Track { number: 1, kind: TrackKind::Data, start: 0, length: total_sectors }],
                    total_sectors,
                    swapped: false,
                    notes: Vec::new(),
                })
            }
            _ => format_err(format!("unsupported disc image type: {} (use .mds, .cue or .iso)", path.display())),
        }
    }

    fn segment(&self, lba: u32) -> Option<&Segment> {
        self.segments.iter().find(|s| lba >= s.start && lba < s.start + s.count)
    }

    fn read_stored(&self, seg: &Segment, lba: u32, count: u32, out: &mut [u8]) -> Result<()> {
        let mut f = self.files[seg.file].lock().unwrap();
        f.seek(SeekFrom::Start(seg.offset + (lba - seg.start) as u64 * seg.stride as u64))?;
        f.read_exact(&mut out[..(count * seg.stride) as usize])?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn track(&self, number: u8) -> Option<&Track> {
        self.tracks.iter().find(|t| t.number == number)
    }

    /// Total number of sectors of the disc.
    pub fn total_sectors(&self) -> u32 {
        self.total_sectors
    }

    /// Read `count` raw 2352-byte sectors starting at `lba`. Sectors not stored in the image
    /// (pregaps) read as silence; data sectors stored without their headers get a Mode 1
    /// header (sync, address, mode) and zero error-correction bytes.
    pub fn read_raw(&self, lba: u32, count: u32, out: &mut [u8]) -> Result<()> {
        let need = count as usize * RAW_SECTOR;
        if out.len() < need {
            return format_err("buffer too small for raw read");
        }
        if lba.checked_add(count).is_none_or(|e| e > self.total_sectors) {
            return format_err(format!("read past end of disc (lba {lba}, count {count})"));
        }
        let mut done = 0;
        while done < count {
            let at = lba + done;
            let dst = &mut out[done as usize * RAW_SECTOR..];
            match self.segment(at) {
                Some(seg) if seg.stride as usize == RAW_SECTOR => {
                    let n = (count - done).min(seg.start + seg.count - at);
                    self.read_stored(seg, at, n, dst)?;
                    if seg.audio && self.swapped {
                        dst[..n as usize * RAW_SECTOR].chunks_exact_mut(2).for_each(|b| b.swap(0, 1));
                    }
                    done += n;
                }
                Some(seg) => {
                    let sector = &mut dst[..RAW_SECTOR];
                    sector.fill(0);
                    sector[..12].copy_from_slice(&SYNC);
                    let (m, s, f) = lba_to_msf(at);
                    let bcd = |v: u8| (v / 10) << 4 | (v % 10);
                    sector[12..16].copy_from_slice(&[bcd(m), bcd(s), bcd(f), 1]);
                    self.read_stored(seg, at, 1, &mut sector[16..16 + DATA_SECTOR])?;
                    done += 1;
                }
                None => {
                    dst[..RAW_SECTOR].fill(0);
                    done += 1;
                }
            }
        }
        Ok(())
    }

    /// Read the 2048 bytes of user data of a Mode 1 sector.
    pub fn read_data_sector(&self, lba: u32, out: &mut [u8; DATA_SECTOR]) -> Result<()> {
        if let Some(seg) = self.segment(lba).filter(|s| s.stride as usize == DATA_SECTOR) {
            return self.read_stored(seg, lba, 1, out);
        }
        let mut raw = [0u8; RAW_SECTOR];
        self.read_raw(lba, 1, &mut raw)?;
        if raw[..12] != SYNC {
            return format_err(format!("sector {lba} has no data sync pattern"));
        }
        if raw[15] != 1 {
            return format_err(format!("sector {lba} is mode {}, expected mode 1", raw[15]));
        }
        out.copy_from_slice(&raw[16..16 + DATA_SECTOR]);
        Ok(())
    }

    /// Read user data spanning `size` bytes from consecutive Mode 1 sectors.
    pub fn read_data(&self, lba: u32, size: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(size.div_ceil(DATA_SECTOR) * DATA_SECTOR);
        let mut sector = [0u8; DATA_SECTOR];
        for i in 0..size.div_ceil(DATA_SECTOR) as u32 {
            self.read_data_sector(lba + i, &mut sector)?;
            out.extend_from_slice(&sector);
        }
        out.truncate(size);
        Ok(out)
    }

    /// Mount the ISO 9660 file system of the first data track.
    pub fn filesystem(&self) -> Result<IsoFs<'_>> {
        IsoFs::mount(self)
    }
}

/// Convert an LBA to the MSF address used by MSCDEX/Red Book (with the 2-second lead-in).
/// A small text file with FILE and TRACK lines: a cue sheet.
fn looks_like_cue(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() <= 64 * 1024 => {}
        _ => return false,
    }
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    let words = |w: &str| text.lines().any(|l| l.trim_start().to_ascii_uppercase().starts_with(w));
    words("FILE ") && words("TRACK ")
}

pub fn lba_to_msf(lba: u32) -> (u8, u8, u8) {
    let a = lba + 150;
    ((a / (60 * 75)) as u8, ((a / 75) % 60) as u8, (a % 75) as u8)
}

/// Convert an MSF address (with lead-in) to an LBA.
pub fn msf_to_lba(m: u8, s: u8, f: u8) -> u32 {
    (m as u32 * 60 + s as u32) * 75 + f as u32 - 150
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sine with a quieter, faster one on it, `sectors` long, as a CD has it.
    fn music(sectors: usize) -> Vec<u8> {
        let at = |i: usize| ((i as f64 * 0.05).sin() * 12000.0 + (i as f64 * 0.9).sin() * 1500.0) as i16;
        (0..sectors * 588).flat_map(|i| [at(i).to_le_bytes(), at(i + 40).to_le_bytes()].concat()).collect()
    }

    fn turned(d: &[u8]) -> Vec<u8> {
        d.chunks_exact(2).flat_map(|b| [b[1], b[0]]).collect()
    }

    /// A disc of one data sector and `tracks` as files beside it, opened through its sheet.
    fn disc(name: &str, tracks: &[(&str, &str, Vec<u8>)]) -> (Disc, PathBuf) {
        let dir = std::env::temp_dir().join(format!("sr-disc-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut sheet = String::from("FILE \"data.bin\" BINARY\n  TRACK 01 MODE1/2048\n    INDEX 01 00:00:00\n");
        std::fs::write(dir.join("data.bin"), vec![7u8; DATA_SECTOR]).unwrap();
        for (i, (file, kind, data)) in tracks.iter().enumerate() {
            std::fs::write(dir.join(file), data).unwrap();
            sheet += &format!("FILE \"{file}\" {kind}\n  TRACK {:02} AUDIO\n    INDEX 01 00:00:00\n", i + 2);
        }
        std::fs::write(dir.join("disc.cue"), sheet).unwrap();
        (Disc::open(dir.join("disc.cue")).unwrap(), dir)
    }

    fn track(d: &Disc, number: u8) -> Vec<u8> {
        let t = d.track(number).unwrap();
        let mut out = vec![0; t.length as usize * RAW_SECTOR];
        d.read_raw(t.start, t.length, &mut out).unwrap();
        out
    }

    #[test]
    fn music_of_either_byte_order_is_the_same() {
        let plain = music(20);
        for (name, stored, notes) in [("low", plain.clone(), 0), ("high", turned(&plain), 1)] {
            let (d, dir) = disc(name, &[("t2.bin", "BINARY", stored.clone()), ("t3.bin", "MOTOROLA", stored)]);
            assert_eq!(d.notes().len(), notes, "{name}");
            assert!(track(&d, 2) == plain && track(&d, 3) == plain, "{name}");
            // the data track is left as it is
            let mut sector = [0; DATA_SECTOR];
            d.read_data_sector(0, &mut sector).unwrap();
            assert_eq!(sector, [7; DATA_SECTOR]);
            drop(d);
            std::fs::remove_dir_all(dir).unwrap();
        }
        // silence and noise say nothing: as it is
        assert_eq!(other_byte_order(&[vec![0; RAW_SECTOR]]), None);
        let mut x = 1u32;
        let noise = (0..RAW_SECTOR).map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        });
        assert_eq!(other_byte_order(&[noise.collect()]), None);
    }

    #[test]
    fn wav_tracks_and_compressed_ones() {
        let plain = music(20);
        let wav = |rate: u32| {
            let mut w = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0".to_vec();
            w.extend([rate.to_le_bytes(), (rate * 4).to_le_bytes()].concat());
            w.extend(b"\x04\0\x10\0LIST\x02\0\0\0xxdata");
            w.extend((plain.len() as u32).to_le_bytes());
            w.extend(&plain);
            w
        };
        let noise = [b"OggS".to_vec(), vec![0x5a; 20 * RAW_SECTOR]].concat();
        let (d, dir) = disc("kinds", &[("t2.wav", "WAVE", wav(44100)), ("t3.ogg", "MP3", noise.clone()), ("t4.mp3", "MP3", noise[4..].to_vec()), ("t5.wav", "WAVE", wav(22050)), ("t6.bin", "BINARY", plain.clone())]);
        assert!(track(&d, 2) == plain && track(&d, 6) == plain);
        // silent, not noise
        for t in 3..6 {
            assert!(track(&d, t).iter().all(|&b| b == 0), "track {t}");
        }
        assert_eq!(d.notes().len(), 3, "{:?}", d.notes());
        drop(d);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn msf_roundtrip() {
        assert_eq!(lba_to_msf(0), (0, 2, 0));
        for lba in [0, 1, 74, 75, 4499, 116140, 295_000] {
            let (m, s, f) = lba_to_msf(lba);
            assert_eq!(msf_to_lba(m, s, f), lba);
        }
    }
}
