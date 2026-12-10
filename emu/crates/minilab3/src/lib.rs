//! Arturia MiniLab 3 (hardware revision A) emulator: the STM32G0B1 chip model with the
//! board around it, running an unmodified firmware image.
//!
//! [`MiniLab3`] is the whole instrument. Inputs are given in terms of the physical unit
//! (keys, pads, knobs, ...) and outputs are what a person would see or measure: the screen,
//! the LEDs and the bytes on the DIN MIDI socket. No wasm or UI dependency lives here.

pub mod board;
pub mod iqs;
pub mod leds;
pub mod midi;
pub mod oled;

pub use board::{Button, MiniLabBoard, Strip, ENCODERS, FADERS, KEYS, KNOBS, PADS};
pub use leds::Led;
pub use midi::{Midi, MidiParser};
pub use oled::{OLED_H, OLED_W};
pub use stm32g0::{LogEntry, LogKind, Machine, ResetCause, Stop};

use std::path::PathBuf;

/// Where the application image is linked (Arturia's bootloader sits below it).
pub const APP_BASE: u32 = 0x0800_8800;

pub struct MiniLab3 {
    pub machine: Machine<MiniLabBoard>,
    parser: MidiParser,
    midi_read: usize,
}

impl MiniLab3 {
    /// Power on with `firmware` (the raw `openlab.bin`) in flash at [`APP_BASE`]. There is
    /// no bootloader: execution starts from the image's vector table, as the bootloader's
    /// jump would. The rest of flash is unprogrammed (0xFF).
    pub fn new(firmware: &[u8]) -> Self {
        let mut machine = Machine::new(MiniLabBoard::new());
        machine.soc.load_flash(APP_BASE, firmware);
        machine.boot(APP_BASE);
        MiniLab3 { machine, parser: MidiParser::default(), midi_read: 0 }
    }

    /// Power cycle: RAM cleared, flash (including saved settings) kept.
    pub fn power_cycle(&mut self) {
        let flash = std::mem::take(&mut self.machine.soc.flash);
        let echo = self.machine.soc.log.echo;
        let mut machine = Machine::new(MiniLabBoard::new());
        machine.soc.flash = flash;
        machine.soc.log.echo = echo;
        machine.boot(APP_BASE);
        *self = MiniLab3 { machine, parser: MidiParser::default(), midi_read: 0 };
    }

    pub fn board(&self) -> &MiniLabBoard {
        &self.machine.soc.board
    }
    pub fn board_mut(&mut self) -> &mut MiniLabBoard {
        &mut self.machine.soc.board
    }

    // ------------------------------------------------------------------ time

    pub fn run_us(&mut self, us: u64) {
        self.machine.run_us(us);
    }
    pub fn run_ms(&mut self, ms: u64) {
        self.machine.run_us(ms * 1000);
    }
    /// Emulated time since power-on, in microseconds.
    pub fn time_us(&self) -> u64 {
        self.machine.now_ps() / 1_000_000
    }
    /// Set when the firmware reset, handed over to the updater, starved the watchdog or
    /// crashed. The machine does not run any further.
    pub fn stopped(&self) -> Option<Stop> {
        self.machine.stop
    }
    /// Register accesses and peripheral features the firmware used that are not modelled.
    pub fn unmodelled(&self) -> &[LogEntry] {
        &self.machine.soc.log.entries
    }

    // ------------------------------------------------------------------ inputs

    /// Press key `key` (0 = lowest of the 25) hard enough for `velocity` on the default curve.
    pub fn key_down(&mut self, key: usize, velocity: u8) {
        let now = self.machine.now_ps();
        self.board_mut().key_down(now, key, velocity);
    }
    /// Press a key with an explicit travel time between its two contacts.
    pub fn key_down_timed(&mut self, key: usize, travel_us: u32) {
        let now = self.machine.now_ps();
        self.board_mut().key_down_timed(now, key, travel_us);
    }
    pub fn key_up(&mut self, key: usize) {
        let now = self.machine.now_ps();
        self.board_mut().key_up(now, key);
    }
    /// Hit pad `pad` (0..8) with `velocity`, then keep resting on it with `hold` pressure.
    pub fn pad_hit(&mut self, pad: usize, velocity: u8, hold: f32) {
        let now = self.machine.now_ps();
        self.board_mut().pad_hit(now, pad, velocity, hold);
    }
    /// Pressure on a pad, 0 = released, 1 = full.
    pub fn pad_pressure(&mut self, pad: usize, pressure: f32) {
        let now = self.machine.now_ps();
        self.board_mut().pad_pressure(now, pad, pressure);
    }
    /// Turn knob `knob` (0..8) by quadrature steps, positive = clockwise.
    pub fn knob_turn(&mut self, knob: usize, steps: i32) {
        let now = self.machine.now_ps();
        self.board_mut().encoder_steps(now, knob + 1, steps);
    }
    /// Turn the main encoder by detents (clicks), positive = clockwise.
    pub fn encoder_turn(&mut self, detents: i32) {
        let now = self.machine.now_ps();
        self.board_mut().encoder_steps(now, 0, detents * 4);
    }
    pub fn button(&mut self, button: Button, pressed: bool) {
        self.board_mut().button(button, pressed);
    }
    /// Fader `fader` (0..4), 0 = bottom, 1 = top.
    pub fn fader(&mut self, fader: usize, pos: f32) {
        self.board_mut().fader(fader, pos);
    }
    /// Touch a strip at `pos` (0 = bottom, 1 = top) or lift the finger (`None`).
    pub fn strip(&mut self, strip: Strip, pos: Option<f32>) {
        self.board_mut().strip(strip, pos);
    }
    pub fn pedal(&mut self, down: bool) {
        self.board_mut().pedal(down);
    }

    // ------------------------------------------------------------------ outputs

    /// The 128x32 picture, row by row, 1 = lit.
    pub fn screen(&self) -> [u8; OLED_W * OLED_H] {
        self.board().oled.pixels()
    }
    pub fn screen_ascii(&self) -> String {
        self.board().oled.ascii()
    }
    /// LED colours in panel order: Shift, Hold, Oct-, Oct+, pads 1..8.
    pub fn leds(&self) -> [[u8; 3]; 12] {
        self.board().leds.panel()
    }
    /// Raw bytes sent on the DIN output so far.
    pub fn midi_bytes(&self) -> Vec<u8> {
        self.board().midi_out.iter().map(|&(_, b)| b).collect()
    }
    /// Decoded messages sent on the DIN output since the previous call, with their time in
    /// microseconds.
    pub fn take_midi(&mut self) -> Vec<(u64, Midi)> {
        let mut out = Vec::new();
        let bytes = &self.machine.soc.board.midi_out;
        for &(t, b) in &bytes[self.midi_read..] {
            if let Some(m) = self.parser.push(b) {
                out.push((t / 1_000_000, m));
            }
        }
        self.midi_read = bytes.len();
        out
    }
}

/// Find the OpenLab firmware image, which is a build product and not part of any repository.
/// Looks at `$OPENLAB_FIRMWARE`, `$OPENLAB_DIR/firmware/build/openlab.bin`, and next to this
/// workspace both when it lives inside the OpenLab repository and when it sits beside it.
pub fn locate_firmware() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("OPENLAB_FIRMWARE") {
        candidates.push(p.into());
    }
    if let Ok(d) = std::env::var("OPENLAB_DIR") {
        candidates.push(PathBuf::from(d).join("firmware/build/openlab.bin"));
    }
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    candidates.push(here.join("../../../firmware/build/openlab.bin"));
    candidates.push(here.join("../../../../openlab-minilab3/firmware/build/openlab.bin"));
    candidates.into_iter().find(|p| p.is_file())
}
