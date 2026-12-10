//! The MiniLab 3 (hardware revision A) around the MCU: key matrix, panel matrix with its
//! encoders and buttons, pads/faders/pedal on the ADC, OLED, LED chain, touch controller and
//! the DIN MIDI output.
//!
//! Wiring facts come from `firmware/src/board.h` and `docs/hardware-rev-a.md` of the OpenLab
//! repository. The input methods are in terms of the physical unit; this module turns them
//! into contact closures over time, matrix read-backs, ADC voltages and touch reports.

use crate::iqs::Iqs572;
use crate::leds::LedChain;
use crate::oled::Oled;
use std::collections::BinaryHeap;
use stm32g0::{Board, Io, PinDrive, PORT_A, PORT_B, PORT_C, PORT_D};

pub const KEYS: usize = 25;
pub const PADS: usize = 8;
pub const KNOBS: usize = 8;
pub const FADERS: usize = 4;
/// Encoder 0 is the main encoder, 1..=8 are the knobs.
pub const ENCODERS: usize = 9;

const US: u64 = 1_000_000;
const MS: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Shift,
    Hold,
    OctDown,
    OctUp,
    /// Push switch of the main encoder.
    Encoder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strip {
    /// Left strip (pitch bend in OpenLab).
    Left,
    /// Right strip (mod wheel in OpenLab).
    Right,
}

/// Panel matrix: column pin on port A, the two row pins (port C) of each encoder.
const ENC_PINS: [(u32, u32, u32); ENCODERS] =
    [(10, 13, 14), (8, 14, 15), (8, 12, 13), (8, 10, 11), (8, 8, 9), (9, 14, 15), (9, 12, 13), (9, 10, 11), (9, 8, 9)];
/// Buttons sit on column PA10.
const BUTTON_COL: u32 = 10;
fn button_row(b: Button) -> u32 {
    match b {
        Button::Shift => 8,
        Button::Hold => 9,
        Button::OctDown => 10,
        Button::OctUp => 11,
        Button::Encoder => 12,
    }
}

const KB_SENSE_MASK: u16 = 0x017F; // PD0..PD6, PD8
const CONTACT_FIRST: u8 = 1; // "BR": closes first
const CONTACT_SECOND: u8 = 2; // "MK": closes at the bottom of the travel

/// Key velocity curve of the firmware's default setting: contact travel time in microseconds
/// against MIDI velocity (`k_curves[0]` in keybed.c).
pub const VELOCITY_CURVE: [(u32, u32); 5] = [(5500, 127), (9700, 100), (27400, 38), (176000, 10), (4000000, 1)];

/// Contact travel time that the default curve maps to `velocity`.
pub fn travel_us_for_velocity(velocity: u8) -> u32 {
    let v = velocity.clamp(1, 127) as u32;
    if v >= 127 {
        return 4000;
    }
    for w in VELOCITY_CURVE.windows(2) {
        let ((t0, v0), (t1, v1)) = (w[0], w[1]);
        if v >= v1 {
            // aim at the middle of the interval the firmware's integer interpolation maps to v
            let n = (v0 - v) as u64 * 2 + 1;
            return (t0 as u64 + n * (t1 - t0) as u64 / (2 * (v0 - v1) as u64)) as u32;
        }
    }
    4_000_000
}

/// ADC codes seen on the real unit (docs/hardware-rev-a.md, "Analog channels").
const PAD_REST: f32 = 3.0;
const PAD_FULL: f32 = 3900.0;
const FADER_MIN: f32 = 50.0;
const FADER_MAX: f32 = 4000.0;
const PEDAL_OPEN: u16 = 3980;
const PEDAL_CLOSED: u16 = 15;
/// Pads are pressure sensors under a rubber cap: the reading slews instead of jumping.
const PAD_SLEW_PER_MS: f32 = 0.5;

/// Pad pressure (0..1) whose peak the firmware turns into `velocity`
/// (`1 + (peak - 160) * 126 / 2200` in app.c, peak in ADC counts above rest).
pub fn pad_pressure_for_velocity(velocity: u8) -> f32 {
    let v = velocity.clamp(1, 127) as f32;
    (160.0 + (v - 1.0) * 2200.0 / 126.0 + 12.0) / PAD_FULL
}

/// X coordinates of the two strips on the shared axis (bottom, top).
const STRIP_LEFT: (f32, f32) = (4700.0, 7770.0);
const STRIP_RIGHT: (f32, f32) = (3480.0, 430.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    KeyContact { key: u8, contact: u8, closed: bool, gen: u32 },
    EncStep { enc: u8 },
    PadTarget { pad: u8, target_milli: u16, gen: u32 },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Timed {
    at: u64,
    seq: u64,
    ev: Ev,
}
impl Ord for Timed {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (o.at, o.seq).cmp(&(self.at, self.seq)) // min-heap
    }
}
impl PartialOrd for Timed {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

#[derive(Clone, Copy, Default)]
struct Pad {
    level: f32,
    target: f32,
    at_ps: u64,
    gen: u32,
}

pub struct MiniLabBoard {
    pub oled: Oled,
    pub leds: LedChain,
    pub iqs: Iqs572,
    /// Bytes sent on the DIN MIDI output, with the time their stop bit ended.
    pub midi_out: Vec<(u64, u8)>,

    key_contacts: [u8; KEYS],
    key_gen: [u32; KEYS],
    /// phase -> sense pin -> (key from the left, contact bit)
    sense: [[Option<(u8, u8)>; 16]; 8],
    buttons: [bool; 5],
    enc_pos: [u8; ENCODERS],
    enc_pending: [i32; ENCODERS],
    enc_stepping: [bool; ENCODERS],
    /// How long each quadrature state is held while an encoder turns. The firmware scans the
    /// panel every 0.5 ms at best, but drawing the screen and reading the touch controller
    /// stretch single gaps to about 3.5 ms; a state shorter than that can be missed.
    pub enc_step_ps: u64,
    pads: [Pad; PADS],
    faders: [f32; FADERS],
    pedal: bool,
    /// Raw codes forced on ADC channels, for tests of analog corner cases.
    pub adc_override: [Option<u16>; 19],
    strips: [Option<f32>; 2],
    strip_order: Vec<Strip>,

    /// Diagnostics: when the firmware last scanned panel column PA8, the longest gap between
    /// two scans, and how many scans there were. An encoder state shorter than the gap is lost.
    pub panel_scan_last_ps: u64,
    pub panel_scan_max_gap_ps: u64,
    pub panel_scans: u64,

    queue: BinaryHeap<Timed>,
    seq: u64,
    last_nrst: bool,
    last_oled_rst: bool,
}

impl Default for MiniLabBoard {
    fn default() -> Self {
        Self::new()
    }
}

impl MiniLabBoard {
    pub fn new() -> Self {
        // Key matrix, inverse of the decode in keybed.c: scan key k (numbered from the right)
        // has its first contact in phase 2*row and its second in phase 2*row + 1; bits 0..4 of
        // a row are on PD3..PD6 + PD8, bits 5..7 arrive one row later on PD0..PD2.
        let mut sense = [[None; 16]; 8];
        for scan in 0..KEYS as u8 {
            let key = KEYS as u8 - 1 - scan;
            let (row, bit) = ((scan >> 3) as usize, (scan & 7) as usize);
            let (pin, first_phase) = if row == 3 || bit < 5 { ([3, 4, 5, 6, 8][bit], 2 * row) } else { (bit - 5, 2 * row + 2) };
            sense[first_phase][pin] = Some((key, CONTACT_FIRST));
            sense[first_phase + 1][pin] = Some((key, CONTACT_SECOND));
        }
        MiniLabBoard {
            oled: Oled::default(),
            leds: LedChain::default(),
            iqs: Iqs572::default(),
            midi_out: Vec::new(),
            key_contacts: [0; KEYS],
            key_gen: [0; KEYS],
            sense,
            buttons: [false; 5],
            enc_pos: [2; ENCODERS], // both contacts open
            enc_pending: [0; ENCODERS],
            enc_stepping: [false; ENCODERS],
            enc_step_ps: 4 * MS,
            pads: [Pad::default(); PADS],
            faders: [0.0; FADERS],
            pedal: false,
            adc_override: [None; 19],
            strips: [None; 2],
            strip_order: Vec::new(),
            panel_scan_last_ps: 0,
            panel_scan_max_gap_ps: 0,
            panel_scans: 0,
            queue: BinaryHeap::new(),
            seq: 0,
            last_nrst: true,
            last_oled_rst: true,
        }
    }

    fn schedule(&mut self, at: u64, ev: Ev) {
        self.seq += 1;
        self.queue.push(Timed { at, seq: self.seq, ev });
    }

    // ------------------------------------------------------------------ keys

    /// Press a key (0 = lowest) so that the firmware's default curve reads `velocity`.
    pub fn key_down(&mut self, now_ps: u64, key: usize, velocity: u8) {
        self.key_down_timed(now_ps, key, travel_us_for_velocity(velocity));
    }

    /// Press a key: the first contact closes now, the second `travel_us` later.
    pub fn key_down_timed(&mut self, now_ps: u64, key: usize, travel_us: u32) {
        self.key_gen[key] += 1;
        let gen = self.key_gen[key];
        self.key_contacts[key] |= CONTACT_FIRST;
        self.schedule(now_ps + travel_us as u64 * US, Ev::KeyContact { key: key as u8, contact: CONTACT_SECOND, closed: true, gen });
    }

    /// Release a key: the second contact opens now, the first a few milliseconds later.
    pub fn key_up(&mut self, now_ps: u64, key: usize) {
        self.key_gen[key] += 1;
        let gen = self.key_gen[key];
        self.key_contacts[key] &= !CONTACT_SECOND;
        self.schedule(now_ps + 3 * MS, Ev::KeyContact { key: key as u8, contact: CONTACT_FIRST, closed: false, gen });
    }

    // ------------------------------------------------------------------ panel

    pub fn button(&mut self, b: Button, pressed: bool) {
        self.buttons[b as usize] = pressed;
    }

    /// Turn an encoder by quadrature steps, positive = clockwise. Encoder 0 is the main
    /// encoder (4 steps per detent), 1..=8 are the knobs (no detents). The steps are played
    /// out one contact change at a time; calls add up.
    pub fn encoder_steps(&mut self, now_ps: u64, enc: usize, steps: i32) {
        self.enc_pending[enc] += steps;
        if !self.enc_stepping[enc] && self.enc_pending[enc] != 0 {
            self.enc_stepping[enc] = true;
            self.schedule(now_ps, Ev::EncStep { enc: enc as u8 });
        }
    }

    /// Quadrature steps still to be played out on an encoder.
    pub fn encoder_pending(&self, enc: usize) -> i32 {
        self.enc_pending[enc]
    }

    // ------------------------------------------------------------------ analog

    /// Hit a pad with `velocity`, then rest on it with `hold` pressure (0..1). The pressure
    /// rises to the peak for that velocity, stays there for a good millisecond (the firmware
    /// looks at the pads once per millisecond and takes the highest of the first 4 ms as the
    /// velocity) and then falls back to `hold`, like a finger strike.
    pub fn pad_hit(&mut self, now_ps: u64, pad: usize, velocity: u8, hold: f32) {
        let peak = pad_pressure_for_velocity(velocity);
        self.pad_pressure(now_ps, pad, peak);
        let rise_ms = (peak - self.pads[pad].level).max(0.0) / PAD_SLEW_PER_MS;
        let gen = self.pads[pad].gen;
        let target_milli = (hold.clamp(0.0, 1.0) * 1000.0) as u16;
        let at = now_ps + ((rise_ms + 1.2) * MS as f32) as u64;
        self.schedule(at, Ev::PadTarget { pad: pad as u8, target_milli, gen });
    }

    /// Set the pressure on a pad, 0 = released, 1 = as hard as it goes. The sensor reading
    /// follows at a finite rate.
    pub fn pad_pressure(&mut self, now_ps: u64, pad: usize, pressure: f32) {
        self.pad_advance(now_ps, pad);
        self.pads[pad].target = pressure.clamp(0.0, 1.0);
        self.pads[pad].gen += 1;
    }

    fn pad_advance(&mut self, now_ps: u64, pad: usize) {
        let p = &mut self.pads[pad];
        let dt_ms = now_ps.saturating_sub(p.at_ps) as f32 / MS as f32;
        let max = PAD_SLEW_PER_MS * dt_ms;
        p.level += (p.target - p.level).clamp(-max, max);
        p.at_ps = now_ps;
    }

    /// Fader position, 0 = bottom, 1 = top.
    pub fn fader(&mut self, fader: usize, pos: f32) {
        self.faders[fader] = pos.clamp(0.0, 1.0);
    }

    pub fn pedal(&mut self, down: bool) {
        self.pedal = down;
    }

    // ------------------------------------------------------------------ touch strips

    /// Finger on a strip at `pos` (0 = bottom, 1 = top), or lifted (`None`).
    pub fn strip(&mut self, strip: Strip, pos: Option<f32>) {
        let i = strip as usize;
        match pos {
            Some(p) => {
                if self.strips[i].is_none() {
                    self.strip_order.push(strip);
                }
                self.strips[i] = Some(p.clamp(0.0, 1.0));
            }
            None => {
                self.strips[i] = None;
                self.strip_order.retain(|&s| s != strip);
            }
        }
        // the controller reports fingers in the order they touched down
        for slot in 0..2 {
            let x = self.strip_order.get(slot).map(|&s| {
                let (bottom, top) = if s == Strip::Left { STRIP_LEFT } else { STRIP_RIGHT };
                (bottom + (top - bottom) * self.strips[s as usize].unwrap()).round() as u16
            });
            self.iqs.set_finger(slot, x);
        }
    }

    fn pins_changed(&mut self, io: &Io) {
        // NRST of the touch controller has a pull-up: an undriven line reads high
        let nrst = io.out(PORT_D, 9).unwrap_or(true);
        if nrst != self.last_nrst {
            self.last_nrst = nrst;
            self.iqs.set_nrst(nrst, io.now_ps);
        }
        let rst = io.out(PORT_B, 9).unwrap_or(true);
        if rst != self.last_oled_rst {
            self.last_oled_rst = rst;
            if !rst {
                self.oled.reset();
            }
        }
    }
}

impl Board for MiniLabBoard {
    fn hse_hz(&self) -> Option<u32> {
        Some(8_000_000)
    }

    fn gpio_input(&mut self, io: &Io, port: usize) -> PinDrive {
        match port {
            PORT_C => {
                // panel rows PC8..PC15: a closed contact pulls its row to the column that is low
                let mut low = 0u16;
                if io.is_low(PORT_A, 8) {
                    if self.panel_scans > 0 {
                        self.panel_scan_max_gap_ps = self.panel_scan_max_gap_ps.max(io.now_ps - self.panel_scan_last_ps);
                    }
                    self.panel_scan_last_ps = io.now_ps;
                    self.panel_scans += 1;
                }
                for (enc, &(col, a, b)) in ENC_PINS.iter().enumerate() {
                    if io.is_low(PORT_A, col) {
                        let pos = self.enc_pos[enc];
                        if pos == 0 || pos == 1 {
                            low |= 1 << a;
                        }
                        if pos == 0 || pos == 3 {
                            low |= 1 << b;
                        }
                    }
                }
                if io.is_low(PORT_A, BUTTON_COL) {
                    for b in [Button::Shift, Button::Hold, Button::OctDown, Button::OctUp, Button::Encoder] {
                        if self.buttons[b as usize] {
                            low |= 1 << button_row(b);
                        }
                    }
                }
                // PC7: RDY of the touch controller (push-pull)
                PinDrive { mask: low | 1 << 7, levels: (self.iqs.rdy as u16) << 7 }
            }
            PORT_D => {
                // key sense lines idle high; the decoder (enabled by PC3 low) selects a phase
                let mut levels = KB_SENSE_MASK;
                if io.is_low(PORT_C, 3) {
                    let phase = (0..3).fold(0, |p, bit| p | (io.is_high(PORT_C, bit) as usize) << bit);
                    if (0..3).all(|bit| io.out(PORT_C, bit).is_some()) {
                        for pin in 0..9 {
                            if let Some((key, contact)) = self.sense[phase][pin] {
                                if self.key_contacts[key as usize] & contact != 0 {
                                    levels &= !(1 << pin);
                                }
                            }
                        }
                    }
                }
                PinDrive { mask: KB_SENSE_MASK, levels }
            }
            _ => PinDrive::default(),
        }
    }

    fn gpio_output(&mut self, io: &Io, _port: usize) {
        self.pins_changed(io);
    }

    fn spi_tx(&mut self, io: &Io, spi: u8, byte: u8) {
        // OLED: CS = PB8 (active low), D/C = PB4
        if spi == 1 && io.is_low(PORT_B, 8) {
            self.oled.spi_byte(io.is_high(PORT_B, 4), byte);
        }
    }

    fn uart_tx(&mut self, io: &Io, uart: u8, byte: u8) {
        if uart == 3 {
            self.midi_out.push((io.now_ps, byte));
        }
    }

    fn i2c_start(&mut self, io: &Io, _bus: u8, addr7: u8, read: bool) -> bool {
        addr7 == 0x74 && self.iqs.start(read, io.now_ps)
    }

    fn i2c_write(&mut self, _io: &Io, _bus: u8, byte: u8) -> bool {
        self.iqs.write(byte)
    }

    fn i2c_read(&mut self, _io: &Io, _bus: u8) -> u8 {
        self.iqs.read()
    }

    fn i2c_stop(&mut self, io: &Io, _bus: u8) {
        self.iqs.stop(io.now_ps);
    }

    fn adc_sample(&mut self, io: &Io, channel: u8) -> u16 {
        if let Some(v) = self.adc_override[channel as usize] {
            return v;
        }
        match channel {
            // CH0..CH3 = faders 4..1
            0..=3 => (FADER_MIN + self.faders[3 - channel as usize] * (FADER_MAX - FADER_MIN)).round() as u16,
            // CH4..CH11 = pads 8..1
            4..=11 => {
                let pad = 11 - channel as usize;
                self.pad_advance(io.now_ps, pad);
                (PAD_REST + self.pads[pad].level * (PAD_FULL - PAD_REST)).round() as u16
            }
            // CH15 = sustain pedal jack: pulled high, a pressed pedal shorts it to ground
            15 => {
                if self.pedal { PEDAL_CLOSED } else { PEDAL_OPEN }
            }
            _ => 0,
        }
    }

    fn timer_dma_burst(&mut self, _io: &Io, timer: u8, channel: u8, period: u32, values: &[u32]) {
        // LED data line: PC6 = TIM3_CH1
        if timer == 3 && channel == 1 {
            self.leds.burst(period, values);
        }
    }

    fn next_event_ps(&self) -> u64 {
        self.queue.peek().map_or(u64::MAX, |t| t.at).min(self.iqs.next_window_ps)
    }

    fn run_events(&mut self, io: &Io) {
        let now = io.now_ps;
        self.iqs.run(now);
        while self.queue.peek().is_some_and(|t| t.at <= now) {
            let t = self.queue.pop().unwrap();
            match t.ev {
                Ev::KeyContact { key, contact, closed, gen } => {
                    if gen == self.key_gen[key as usize] {
                        if closed {
                            self.key_contacts[key as usize] |= contact;
                        } else {
                            self.key_contacts[key as usize] &= !contact;
                        }
                    }
                }
                Ev::EncStep { enc } => {
                    let e = enc as usize;
                    let pending = self.enc_pending[e];
                    if pending == 0 {
                        self.enc_stepping[e] = false;
                    } else {
                        // clockwise walks the firmware's gray index downwards (panel.c)
                        self.enc_pos[e] = if pending > 0 { (self.enc_pos[e] + 3) & 3 } else { (self.enc_pos[e] + 1) & 3 };
                        self.enc_pending[e] -= pending.signum();
                        self.schedule(t.at + self.enc_step_ps, Ev::EncStep { enc });
                    }
                }
                Ev::PadTarget { pad, target_milli, gen } => {
                    if gen == self.pads[pad as usize].gen {
                        self.pad_advance(now, pad as usize);
                        self.pads[pad as usize].target = target_milli as f32 / 1000.0;
                    }
                }
            }
        }
    }
}
