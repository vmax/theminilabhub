//! MIDI byte stream decoding for the monitor and the tests.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Midi {
    NoteOff { ch: u8, note: u8, vel: u8 },
    NoteOn { ch: u8, note: u8, vel: u8 },
    PolyPressure { ch: u8, note: u8, value: u8 },
    Cc { ch: u8, cc: u8, value: u8 },
    Program { ch: u8, program: u8 },
    ChanPressure { ch: u8, value: u8 },
    /// -8192 ..= 8191
    PitchBend { ch: u8, value: i16 },
    /// Clock, start, stop, active sensing, ...
    Realtime(u8),
    /// Other system messages, counted in bytes (SysEx is reported when it ends).
    System { status: u8, len: u16 },
}

/// "C4" for note 60, the convention the firmware's own display uses.
pub fn note_name(note: u8) -> String {
    const N: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", N[note as usize % 12], note as i32 / 12 - 1)
}

impl fmt::Display for Midi {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            Midi::NoteOn { ch, note, vel } => write!(f, "Note On ch{} {} vel {}", ch + 1, note_name(note), vel),
            Midi::NoteOff { ch, note, vel } => write!(f, "Note Off ch{} {} vel {}", ch + 1, note_name(note), vel),
            Midi::PolyPressure { ch, note, value } => write!(f, "Poly Pressure ch{} {} = {}", ch + 1, note_name(note), value),
            Midi::Cc { ch, cc, value } => write!(f, "CC ch{} {} = {}{}", ch + 1, cc, value, cc_hint(cc)),
            Midi::Program { ch, program } => write!(f, "Program ch{} {}", ch + 1, program),
            Midi::ChanPressure { ch, value } => write!(f, "Channel Pressure ch{} = {}", ch + 1, value),
            Midi::PitchBend { ch, value } => write!(f, "Pitch Bend ch{} {:+}", ch + 1, value),
            Midi::Realtime(b) => write!(f, "Realtime {b:#04x}"),
            Midi::System { status, len } => write!(f, "System {status:#04x} ({len} bytes)"),
        }
    }
}

fn cc_hint(cc: u8) -> &'static str {
    match cc {
        1 => "  (mod wheel)",
        64 => "  (sustain)",
        123 => "  (all notes off)",
        _ => "",
    }
}

/// Incremental parser, including running status.
#[derive(Clone, Default)]
pub struct MidiParser {
    status: u8,
    data: [u8; 2],
    have: u8,
    sys_len: u16,
}

impl MidiParser {
    pub fn push(&mut self, b: u8) -> Option<Midi> {
        if b >= 0xF8 {
            return Some(Midi::Realtime(b));
        }
        if b & 0x80 != 0 {
            let ended = (self.status == 0xF0).then_some(Midi::System { status: 0xF0, len: self.sys_len + 1 });
            self.status = b;
            self.have = 0;
            self.sys_len = 1;
            return match b {
                0xF7 => {
                    self.status = 0;
                    ended
                }
                0xF6 => {
                    self.status = 0;
                    Some(Midi::System { status: b, len: 1 })
                }
                _ => None,
            };
        }
        let need = match self.status & 0xF0 {
            0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 2,
            0xC0 | 0xD0 => 1,
            0xF0 => {
                self.sys_len += 1;
                return match self.status {
                    0xF1 | 0xF3 => {
                        self.status = 0;
                        Some(Midi::System { status: 0xF1, len: 2 })
                    }
                    0xF2 if self.sys_len == 3 => {
                        self.status = 0;
                        Some(Midi::System { status: 0xF2, len: 3 })
                    }
                    _ => None,
                };
            }
            _ => return None, // data byte with no status: ignore
        };
        self.data[self.have as usize] = b;
        self.have += 1;
        if self.have < need {
            return None;
        }
        self.have = 0;
        let ch = self.status & 0x0F;
        let [a, c] = self.data;
        Some(match self.status & 0xF0 {
            0x80 => Midi::NoteOff { ch, note: a, vel: c },
            0x90 => Midi::NoteOn { ch, note: a, vel: c },
            0xA0 => Midi::PolyPressure { ch, note: a, value: c },
            0xB0 => Midi::Cc { ch, cc: a, value: c },
            0xC0 => Midi::Program { ch, program: a },
            0xD0 => Midi::ChanPressure { ch, value: a },
            _ => Midi::PitchBend { ch, value: ((c as i16) << 7 | a as i16) - 8192 },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_and_formats() {
        let mut p = MidiParser::default();
        let bytes = [0x90, 60, 96, 62, 0, 0xB0, 74, 65, 0xF8, 0xE0, 0x30, 0x49, 0x80, 60, 64];
        let msgs: Vec<String> = bytes.iter().filter_map(|&b| p.push(b)).map(|m| m.to_string()).collect();
        assert_eq!(
            msgs,
            ["Note On ch1 C4 vel 96", "Note On ch1 D4 vel 0", "CC ch1 74 = 65", "Realtime 0xf8", "Pitch Bend ch1 +1200", "Note Off ch1 C4 vel 64"]
        );
    }
}
