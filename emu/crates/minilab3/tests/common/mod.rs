//! Shared helpers for the board-level tests.
#![allow(dead_code)]

use minilab3::{locate_firmware, Midi, MiniLab3, OLED_H, OLED_W};
use std::path::{Path, PathBuf};

/// The firmware image is a build product (`firmware/build/openlab.bin`, git-ignored). Tests
/// that need it are skipped with a message when it cannot be found; set
/// `OPENLAB_REQUIRE_FIRMWARE=1` to turn a missing image into a failure instead.
pub fn firmware() -> Option<Vec<u8>> {
    match locate_firmware() {
        Some(p) => Some(std::fs::read(p).expect("read firmware image")),
        None => {
            let msg = "firmware image not found. Build it with `cd firmware && make`, or point \
                       OPENLAB_FIRMWARE at openlab.bin (or OPENLAB_DIR at the OpenLab checkout).";
            if std::env::var_os("OPENLAB_REQUIRE_FIRMWARE").is_some() {
                panic!("{msg}");
            }
            eprintln!("SKIPPED: {msg}");
            None
        }
    }
}

/// Power on and run until the main loop is up (the Play page appears at about 0.44 s).
pub fn booted() -> Option<MiniLab3> {
    let mut ml = MiniLab3::new(&firmware()?);
    ml.run_ms(600);
    assert_running(&ml);
    ml.take_midi(); // drop the fader positions the firmware reports at start-up
    Some(ml)
}

pub fn assert_running(ml: &MiniLab3) {
    if let Some(stop) = ml.stopped() {
        panic!("the firmware stopped: {stop}\nscreen:\n{}", ml.screen_ascii());
    }
}

/// Run for `ms` and return the MIDI messages sent meanwhile.
pub fn run(ml: &mut MiniLab3, ms: u64) -> Vec<Midi> {
    ml.run_ms(ms);
    assert_running(ml);
    ml.take_midi().into_iter().map(|(_, m)| m).collect()
}

pub fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

/// Compare the screen with a stored frame (ASCII art, two display rows per text line).
/// `UPDATE_GOLDEN=1` rewrites the stored frame instead. A PNG of the actual screen is
/// written next to the test binaries either way so a person can look at it.
pub fn assert_screen(ml: &MiniLab3, name: &str) {
    let actual = ml.screen_ascii();
    let png = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.png"));
    write_png(&png, &ml.screen(), 4);
    let path = golden_dir().join(format!("{name}.txt"));
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &actual).unwrap();
        eprintln!("wrote {}", path.display());
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("no golden frame {}; run with UPDATE_GOLDEN=1", path.display()));
    if actual != want {
        panic!("screen differs from {name}.txt (actual frame saved as {})\n--- actual\n{actual}\n--- expected\n{want}", png.display());
    }
    eprintln!("screen matches {name}.txt (PNG: {})\n{actual}", png.display());
}

/// Minimal PNG writer (8-bit grey, stored deflate blocks) so the tests need no image crate.
pub fn write_png(path: &Path, px: &[u8; OLED_W * OLED_H], scale: usize) {
    let (w, h) = (OLED_W * scale, OLED_H * scale);
    let mut raw = Vec::with_capacity((w + 1) * h);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            raw.push(if px[(y / scale) * OLED_W + x / scale] != 0 { 0xFF } else { 0x10 });
        }
    }
    let mut z = vec![0x78, 0x01];
    for (i, chunk) in raw.chunks(65535).enumerate() {
        z.push((i == raw.len().div_ceil(65535) - 1) as u8);
        z.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        z.extend_from_slice(chunk);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &v in &raw {
        a = (a + v as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&(b << 16 | a).to_be_bytes());

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut c = 0xFFFF_FFFFu32;
        for &v in &out[start..] {
            c ^= v as u32;
            for _ in 0..8 {
                c = c >> 1 ^ 0xEDB8_8320 & (0u32.wrapping_sub(c & 1));
            }
        }
        out.extend_from_slice(&(!c).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    std::fs::write(path, out).unwrap();
}
