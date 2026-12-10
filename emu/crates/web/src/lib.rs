//! WebAssembly front end: a thin C-style API over [`minilab3::MiniLab3`] for the static page
//! in `www/`. No wasm-bindgen: the page calls these exports directly and reads results out
//! of the module's linear memory.
//!
//! One instrument per module instance. Everything the page does to the instrument goes
//! through the same physical-terms calls the native tests use.

use minilab3::{Button, MiniLab3, Strip};
use std::cell::RefCell;
use std::fmt::Write;

#[derive(Default)]
struct State {
    ml: Option<MiniLab3>,
    image: Vec<u8>,
    screen: Vec<u8>,
    leds: Vec<u8>,
    text: String,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

fn with_ml(f: impl FnOnce(&mut MiniLab3)) {
    with(|s| {
        if let Some(ml) = s.ml.as_mut() {
            f(ml)
        }
    })
}

/// Reserve `len` bytes for a firmware image and return where to write it.
#[no_mangle]
pub extern "C" fn ml3_image_buffer(len: usize) -> *mut u8 {
    with(|s| {
        s.image = vec![0; len];
        s.image.as_mut_ptr()
    })
}

/// Power on with the image written to the buffer. Returns 0, or 1 if the image cannot be
/// one (too small, too large, or no plausible vector table).
#[no_mangle]
pub extern "C" fn ml3_boot() -> u32 {
    with(|s| {
        let img = &s.image;
        if img.len() < 0x100 || img.len() > 0x36000 {
            return 1;
        }
        let sp = u32::from_le_bytes(img[0..4].try_into().unwrap());
        let pc = u32::from_le_bytes(img[4..8].try_into().unwrap());
        if sp >> 20 != 0x200 || pc >> 20 != 0x080 || pc & 1 == 0 {
            return 1;
        }
        s.ml = Some(MiniLab3::new(img));
        0
    })
}

/// Power cycle: RAM cleared, flash (with saved settings) kept.
#[no_mangle]
pub extern "C" fn ml3_power_cycle() {
    with_ml(|ml| ml.power_cycle());
}

/// Run `us` microseconds of emulated time. Returns 1 once the firmware has stopped.
#[no_mangle]
pub extern "C" fn ml3_run(us: u32) -> u32 {
    with(|s| match s.ml.as_mut() {
        Some(ml) => {
            ml.run_us(us as u64);
            ml.stopped().is_some() as u32
        }
        None => 0,
    })
}

/// Emulated time since power-on in milliseconds.
#[no_mangle]
pub extern "C" fn ml3_time_ms() -> f64 {
    with(|s| s.ml.as_ref().map_or(0.0, |ml| ml.time_us() as f64 / 1000.0))
}

#[no_mangle]
pub extern "C" fn ml3_hclk_hz() -> u32 {
    with(|s| s.ml.as_ref().map_or(0, |ml| ml.machine.soc.hclk_hz()))
}

/// 128 x 32 bytes, row by row, 1 = lit pixel. Valid until the next call.
#[no_mangle]
pub extern "C" fn ml3_screen() -> *const u8 {
    with(|s| {
        s.screen = s.ml.as_ref().map_or(vec![0; 128 * 32], |ml| ml.screen().to_vec());
        s.screen.as_ptr()
    })
}

/// Frames the display has received so far.
#[no_mangle]
pub extern "C" fn ml3_screen_frames() -> u32 {
    with(|s| s.ml.as_ref().map_or(0, |ml| ml.board().oled.frames as u32))
}

/// 12 x RGB in panel order: Shift, Hold, Oct-, Oct+, pads 1..8. Valid until the next call.
#[no_mangle]
pub extern "C" fn ml3_leds() -> *const u8 {
    with(|s| {
        s.leds.resize(36, 0);
        if let Some(ml) = s.ml.as_ref() {
            for (i, c) in ml.leds().iter().enumerate() {
                s.leds[i * 3..i * 3 + 3].copy_from_slice(c);
            }
        }
        s.leds.as_ptr()
    })
}

// ---------------------------------------------------------------- inputs

#[no_mangle]
pub extern "C" fn ml3_key(key: u32, down: u32, velocity: u32) {
    with_ml(|ml| {
        if key < 25 {
            if down != 0 { ml.key_down(key as usize, velocity.clamp(1, 127) as u8) } else { ml.key_up(key as usize) }
        }
    });
}

/// Strike a pad with `velocity` and stay on it with `hold` pressure (0..1).
#[no_mangle]
pub extern "C" fn ml3_pad_hit(pad: u32, velocity: u32, hold: f32) {
    with_ml(|ml| {
        if pad < 8 {
            ml.pad_hit(pad as usize, velocity.clamp(1, 127) as u8, hold)
        }
    });
}

/// Pressure on a pad, 0 = released.
#[no_mangle]
pub extern "C" fn ml3_pad_pressure(pad: u32, pressure: f32) {
    with_ml(|ml| {
        if pad < 8 {
            ml.pad_pressure(pad as usize, pressure)
        }
    });
}

/// Quadrature steps on knob 0..8, positive = clockwise.
#[no_mangle]
pub extern "C" fn ml3_knob(knob: u32, steps: i32) {
    with_ml(|ml| {
        if knob < 8 {
            ml.knob_turn(knob as usize, steps.clamp(-512, 512))
        }
    });
}

/// Detents on the main encoder, positive = clockwise.
#[no_mangle]
pub extern "C" fn ml3_encoder(detents: i32) {
    with_ml(|ml| ml.encoder_turn(detents.clamp(-64, 64)));
}

/// 0 Shift, 1 Hold, 2 Oct-, 3 Oct+, 4 main encoder push.
#[no_mangle]
pub extern "C" fn ml3_button(button: u32, down: u32) {
    let b = match button {
        0 => Button::Shift,
        1 => Button::Hold,
        2 => Button::OctDown,
        3 => Button::OctUp,
        4 => Button::Encoder,
        _ => return,
    };
    with_ml(|ml| ml.button(b, down != 0));
}

#[no_mangle]
pub extern "C" fn ml3_fader(fader: u32, pos: f32) {
    with_ml(|ml| {
        if fader < 4 {
            ml.fader(fader as usize, pos)
        }
    });
}

/// Strip 0 = left (pitch), 1 = right (mod); `pos` 0..1 from the bottom, negative = finger lifted.
#[no_mangle]
pub extern "C" fn ml3_strip(strip: u32, pos: f32) {
    let s = if strip == 0 { Strip::Left } else { Strip::Right };
    with_ml(|ml| ml.strip(s, (pos >= 0.0).then_some(pos)));
}

#[no_mangle]
pub extern "C" fn ml3_pedal(down: u32) {
    with_ml(|ml| ml.pedal(down != 0));
}

// ---------------------------------------------------------------- text out

/// Build a text report and return its address; `ml3_text_len` gives its length (UTF-8).
/// kind 0: MIDI sent on the DIN output since the last call, one message per line as
///         `<time in ms>\t<raw bytes in hex>\t<decoded>`;
/// kind 1: why the firmware stopped (empty while it runs);
/// kind 2: register accesses and peripheral features the model does not cover.
#[no_mangle]
pub extern "C" fn ml3_text(kind: u32) -> *const u8 {
    with(|s| {
        s.text.clear();
        if let Some(ml) = s.ml.as_mut() {
            match kind {
                0 => {
                    for (t, m) in ml.take_midi() {
                        let _ = writeln!(s.text, "{:.1}\t{}\t{}", t as f64 / 1000.0, hex(&m), m);
                    }
                }
                1 => {
                    if let Some(stop) = ml.stopped() {
                        let _ = write!(s.text, "{stop}");
                    }
                }
                _ => {
                    for e in ml.unmodelled() {
                        let _ = writeln!(s.text, "{e}");
                    }
                }
            }
        }
        s.text.as_ptr()
    })
}

#[no_mangle]
pub extern "C" fn ml3_text_len() -> usize {
    with(|s| s.text.len())
}

fn hex(m: &minilab3::Midi) -> String {
    use minilab3::Midi::*;
    let bytes: Vec<u8> = match *m {
        NoteOff { ch, note, vel } => vec![0x80 | ch, note, vel],
        NoteOn { ch, note, vel } => vec![0x90 | ch, note, vel],
        PolyPressure { ch, note, value } => vec![0xA0 | ch, note, value],
        Cc { ch, cc, value } => vec![0xB0 | ch, cc, value],
        Program { ch, program } => vec![0xC0 | ch, program],
        ChanPressure { ch, value } => vec![0xD0 | ch, value],
        PitchBend { ch, value } => {
            let v = (value as i32 + 8192) as u16;
            vec![0xE0 | ch, (v & 0x7F) as u8, (v >> 7) as u8]
        }
        Realtime(b) => vec![b],
        System { status, .. } => vec![status],
    };
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}
