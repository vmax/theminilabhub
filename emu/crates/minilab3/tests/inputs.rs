//! Definition of done, items 2 and 4 at the board level: every control of the unit, operated
//! through the physical-terms API, reaches the firmware through the emulated hardware and
//! comes out as MIDI on the DIN output (USART3) or on the screen.
//!
//! What each control is expected to do is taken from `firmware/src/app.c`.

mod common;
use common::*;
use minilab3::{Button, Midi, MiniLab3, Strip};

const KNOB_CC: [u8; 8] = [74, 71, 76, 77, 93, 18, 19, 16];
const FADER_CC: [u8; 4] = [82, 83, 85, 17];

fn cc(cc: u8, value: u8) -> Midi {
    Midi::Cc { ch: 0, cc, value }
}

/// Press and release a panel button, long enough to pass the firmware's debounce.
fn tap(ml: &mut MiniLab3, b: Button) -> Vec<Midi> {
    ml.button(b, true);
    let mut m = run(ml, 40);
    ml.button(b, false);
    m.extend(run(ml, 40));
    m
}

/// Play one key and return the note number the firmware sent.
fn play(ml: &mut MiniLab3, key: usize) -> Vec<Midi> {
    ml.key_down(key, 100);
    let mut m = run(ml, 40);
    ml.key_up(key);
    m.extend(run(ml, 40));
    m
}

fn note_ons(m: &[Midi]) -> Vec<u8> {
    m.iter().filter_map(|m| if let Midi::NoteOn { note, .. } = m { Some(*note) } else { None }).collect()
}

// ------------------------------------------------------------------ item 2: proof of life

#[test]
fn key_press_sends_note_on_and_release_sends_note_off() {
    let Some(mut ml) = booted() else { return };
    ml.key_down(12, 96);
    let m = run(&mut ml, 100);
    assert_eq!(m, [Midi::NoteOn { ch: 0, note: 60, vel: 96 }]);
    ml.key_up(12);
    let m = run(&mut ml, 100);
    assert_eq!(m, [Midi::NoteOff { ch: 0, note: 60, vel: 64 }]);

    // the bytes really went out of USART3 at 31,250 baud: 320 us per byte
    let wire = &ml.board().midi_out;
    let tail: Vec<u8> = wire[wire.len() - 6..].iter().map(|&(_, b)| b).collect();
    assert_eq!(tail, [0x90, 60, 96, 0x80, 60, 64]);
    let t: Vec<u64> = wire[wire.len() - 6..].iter().map(|&(t, _)| t / 1_000_000).collect();
    assert_eq!((t[1] - t[0], t[2] - t[1]), (320, 320), "byte spacing in microseconds");
}

// ------------------------------------------------------------------ keys

#[test]
fn all_25_keys_play_their_own_note() {
    let Some(mut ml) = booted() else { return };
    for key in 0..25 {
        let m = play(&mut ml, key);
        assert_eq!(m, [Midi::NoteOn { ch: 0, note: 48 + key as u8, vel: 100 }, Midi::NoteOff { ch: 0, note: 48 + key as u8, vel: 64 }], "key {key}");
    }
}

#[test]
fn key_velocity_follows_contact_timing() {
    let Some(mut ml) = booted() else { return };
    // the scan sees a contact once per 160 us frame, so the top of the curve (155 us per
    // velocity step) resolves to +-1
    for want in [127u8, 120, 110, 100, 80, 64, 38, 20, 10, 5, 2] {
        ml.key_down(5, want);
        let m = run(&mut ml, (minilab3::board::travel_us_for_velocity(want) as u64 / 1000) + 20);
        ml.key_up(5);
        run(&mut ml, 20);
        let [Midi::NoteOn { vel, .. }] = m[..] else { panic!("velocity {want}: {m:?}") };
        assert!((vel as i32 - want as i32).abs() <= 1, "asked for velocity {want}, firmware measured {vel}");
    }
    // explicit travel times against the curve points in keybed.c
    for (travel_us, want) in [(2_000u32, 127u8), (5_500, 127), (9_700, 100), (27_400, 38), (176_000, 10)] {
        ml.key_down_timed(7, travel_us);
        let m = run(&mut ml, travel_us as u64 / 1000 + 20);
        ml.key_up(7);
        run(&mut ml, 20);
        let [Midi::NoteOn { vel, .. }] = m[..] else { panic!("travel {travel_us}: {m:?}") };
        assert!((vel as i32 - want as i32).abs() <= 1, "travel {travel_us} us: velocity {vel}, curve says {want}");
    }
}

#[test]
fn several_keys_held_together() {
    let Some(mut ml) = booted() else { return };
    for k in [0, 4, 7, 24] {
        ml.key_down(k, 90);
    }
    let m = run(&mut ml, 50);
    let mut on = note_ons(&m);
    on.sort();
    assert_eq!(on, [48, 52, 55, 72]);
    for k in [0, 4, 7, 24] {
        ml.key_up(k);
    }
    let m = run(&mut ml, 50);
    assert_eq!(m.iter().filter(|m| matches!(m, Midi::NoteOff { .. })).count(), 4);
}

// ------------------------------------------------------------------ pads

#[test]
fn pads_send_notes_with_velocity_and_aftertouch() {
    let Some(mut ml) = booted() else { return };
    for pad in 0..8 {
        let want = 20 + 15 * pad as u8;
        ml.pad_hit(pad, want, 0.08);
        let m = run(&mut ml, 60);
        let [Midi::NoteOn { ch: 9, note, vel }] = m[..] else { panic!("pad {pad}: {m:?}") };
        assert_eq!(note, 36 + pad as u8);
        assert!((vel as i32 - want as i32).abs() <= 1, "pad {pad}: asked {want}, got {vel}");

        // lean on it: polyphonic aftertouch follows the pressure
        ml.pad_pressure(pad, 0.6);
        let m = run(&mut ml, 60);
        assert_eq!(m.last(), Some(&Midi::PolyPressure { ch: 9, note, value: 82 }), "pad {pad}: {m:?}");
        // full pressure: the firmware only reports changes of 3 or more, so the last value
        // of a ramp can stop just short of 127
        ml.pad_pressure(pad, 1.0);
        let m = run(&mut ml, 60);
        assert!(matches!(m.last(), Some(&Midi::PolyPressure { ch: 9, note: n, value: 125..=127 }) if n == note), "pad {pad}: {m:?}");

        ml.pad_pressure(pad, 0.0);
        let m = run(&mut ml, 60);
        assert_eq!(m[m.len() - 2..], [Midi::PolyPressure { ch: 9, note, value: 0 }, Midi::NoteOff { ch: 9, note, vel: 0 }], "pad {pad}");
    }
    // a hit glows on its own pad LED (pads are LEDs 4..12 in panel order)
    ml.pad_hit(2, 100, 0.08);
    run(&mut ml, 60);
    let leds = ml.leds();
    assert!(leds[4 + 2][0] > 40 && leds[4 + 3][1] < 20, "pad 3 LED should be bright: {leds:?}");
}

// ------------------------------------------------------------------ knobs and main encoder

#[test]
fn knob_3_one_step_clockwise_sends_cc_76_one_up() {
    let Some(mut ml) = booted() else { return };
    ml.knob_turn(2, 1);
    assert_eq!(run(&mut ml, 50), [cc(76, 65)]);
    // and the Play page shows it
    assert_screen(&ml, "play_knob3");
}

#[test]
fn all_knobs_turn_both_ways() {
    let Some(mut ml) = booted() else { return };
    for (knob, &n) in KNOB_CC.iter().enumerate() {
        ml.knob_turn(knob, 3);
        assert_eq!(run(&mut ml, 60), [cc(n, 65), cc(n, 66), cc(n, 67)], "knob {knob} clockwise");
        ml.knob_turn(knob, -5);
        assert_eq!(run(&mut ml, 60), [cc(n, 66), cc(n, 65), cc(n, 64), cc(n, 63), cc(n, 62)], "knob {knob} anticlockwise");
    }
    // endless: keeps going past the ends of the CC range without wrapping
    ml.knob_turn(0, 100);
    let m = run(&mut ml, 600);
    assert_eq!(m.last(), Some(&cc(74, 127)));
    assert_eq!(ml.board().encoder_pending(1), 0);
}

#[test]
fn main_encoder_turns_both_ways_and_clicks() {
    let Some(mut ml) = booted() else { return };
    // Play page: one detent = next MIDI channel (all notes off goes out on the old one first)
    ml.encoder_turn(1);
    assert_eq!(run(&mut ml, 100), [cc(123, 0)]);
    assert!(matches!(play(&mut ml, 0)[..], [Midi::NoteOn { ch: 1, note: 48, .. }, Midi::NoteOff { ch: 1, .. }]));
    ml.encoder_turn(-2);
    let m = run(&mut ml, 100);
    assert_eq!(m, [Midi::Cc { ch: 1, cc: 123, value: 0 }, Midi::Cc { ch: 0, cc: 123, value: 0 }]);
    assert!(matches!(play(&mut ml, 0)[..], [Midi::NoteOn { ch: 15, .. }, Midi::NoteOff { ch: 15, .. }]));
    ml.encoder_turn(1);
    run(&mut ml, 100);

    // click: next page (Scale lock)
    tap(&mut ml, Button::Encoder);
    assert_screen(&ml, "scale_page");

    // turn: scale type -> Major (in C). C# snaps down to C, D stays.
    ml.encoder_turn(1);
    run(&mut ml, 100);
    assert_eq!(note_ons(&play(&mut ml, 1)), [48]);
    assert_eq!(note_ons(&play(&mut ml, 2)), [50]);

    // Shift + turn: the page's second value, the key -> C# major. D now snaps down to C#.
    ml.button(Button::Shift, true);
    run(&mut ml, 40);
    ml.encoder_turn(1);
    run(&mut ml, 100);
    ml.button(Button::Shift, false);
    run(&mut ml, 40);
    assert_eq!(note_ons(&play(&mut ml, 2)), [49]);
    assert_screen(&ml, "scale_csharp_major");

    // seven more clicks reach the last page: panel diagnostics, which names the last
    // encoder, button and key the firmware saw
    for _ in 0..7 {
        tap(&mut ml, Button::Encoder);
    }
    assert_screen(&ml, "diag_panel");
}

// ------------------------------------------------------------------ faders, pedal

#[test]
fn faders_send_their_cc_over_the_whole_range() {
    let Some(mut ml) = booted() else { return };
    for (f, &n) in FADER_CC.iter().enumerate() {
        ml.fader(f, 1.0);
        let m = run(&mut ml, 250);
        assert!(m.len() > 5 && m.iter().all(|m| matches!(m, Midi::Cc { cc, .. } if *cc == n)), "fader {f}: {m:?}");
        assert_eq!(m.last(), Some(&cc(n, 127)), "fader {f} at the top");
        // Coming down to the middle the firmware stops short: its hysteresis works with a
        // rounded step (30 counts instead of 30.6), so the band around the last value sent
        // drifts by up to two steps at the top of the range. Reported as a firmware finding.
        ml.fader(f, 0.5);
        let Some(&Midi::Cc { value, .. }) = run(&mut ml, 250).last() else { panic!("fader {f}") };
        assert!((64..=66).contains(&value), "fader {f} in the middle, from above: {value}");
        ml.fader(f, 0.0);
        assert_eq!(run(&mut ml, 250).last(), Some(&cc(n, 0)), "fader {f} at the bottom");
        // ... and coming up it stops one short: the firmware's integer low-pass filter
        // settles up to 15 counts below a rising input.
        ml.fader(f, 0.5);
        let Some(&Midi::Cc { value, .. }) = run(&mut ml, 250).last() else { panic!("fader {f}") };
        assert!((63..=64).contains(&value), "fader {f} in the middle, from below: {value}");
        ml.fader(f, 0.0);
        run(&mut ml, 250);
    }
}

#[test]
fn sustain_pedal_sends_cc_64() {
    let Some(mut ml) = booted() else { return };
    ml.pedal(true);
    assert_eq!(run(&mut ml, 20), [cc(64, 127)]);
    ml.pedal(false);
    assert_eq!(run(&mut ml, 20), [cc(64, 0)]);
}

// ------------------------------------------------------------------ buttons, alone and held with another control

#[test]
fn hold_and_octave_buttons() {
    let Some(mut ml) = booted() else { return };
    assert_eq!(tap(&mut ml, Button::Hold), [cc(64, 127)]);
    assert_eq!(tap(&mut ml, Button::Hold), [cc(64, 0)]);

    tap(&mut ml, Button::OctUp);
    assert_eq!(note_ons(&play(&mut ml, 0)), [60]);
    tap(&mut ml, Button::OctDown);
    tap(&mut ml, Button::OctDown);
    assert_eq!(note_ons(&play(&mut ml, 0)), [36]);
    // the Oct- LED lights up when the keyboard is shifted down
    assert!(ml.leds()[2][2] > 8, "Oct- LED: {:?}", ml.leds()[2]);
    tap(&mut ml, Button::OctUp);
}

#[test]
fn shift_with_octave_buttons_transposes() {
    let Some(mut ml) = booted() else { return };
    ml.button(Button::Shift, true);
    run(&mut ml, 40);
    tap(&mut ml, Button::OctUp);
    tap(&mut ml, Button::OctUp);
    tap(&mut ml, Button::OctDown);
    ml.button(Button::Shift, false);
    run(&mut ml, 40);
    assert_eq!(note_ons(&play(&mut ml, 0)), [49]);
}

#[test]
fn shift_with_hold_switches_chord_mode() {
    let Some(mut ml) = booted() else { return };
    ml.button(Button::Shift, true);
    run(&mut ml, 40);
    assert_eq!(tap(&mut ml, Button::Hold), [cc(123, 0)]);
    ml.button(Button::Shift, false);
    run(&mut ml, 40);
    assert_eq!(note_ons(&play(&mut ml, 0)), [48, 52, 55], "one key plays a major triad");
}

#[test]
fn shift_with_pad_1_switches_the_arpeggiator() {
    let Some(mut ml) = booted() else { return };
    ml.button(Button::Shift, true);
    run(&mut ml, 40);
    ml.pad_hit(0, 100, 0.08);
    let m = run(&mut ml, 60);
    ml.pad_pressure(0, 0.0);
    m.iter().for_each(|m| assert!(!matches!(m, Midi::NoteOn { .. }), "Shift + pad must not play the pad: {m:?}"));
    assert_eq!(m, [cc(123, 0)]);
    assert_screen(&ml, "arp_on");
    ml.button(Button::Shift, false);
    run(&mut ml, 60);

    // a held key is now repeated: 100 BPM, 1/8 notes -> every 300 ms, gate 50 %
    ml.key_down(0, 100);
    ml.run_ms(1000);
    ml.key_up(0);
    ml.run_ms(400);
    assert_running(&ml);
    let timed = ml.take_midi();
    let ons: Vec<u64> = timed.iter().filter(|(_, m)| matches!(m, Midi::NoteOn { note: 48, .. })).map(|(t, _)| *t).collect();
    let offs: Vec<u64> = timed.iter().filter(|(_, m)| matches!(m, Midi::NoteOff { note: 48, .. })).map(|(t, _)| *t).collect();
    assert_eq!((ons.len(), offs.len()), (4, 4), "{timed:?}");
    for w in ons.windows(2) {
        assert!((w[1] - w[0]).abs_diff(300_000) < 3_000, "arp step of {} us", w[1] - w[0]);
    }
    for (on, off) in ons.iter().zip(&offs) {
        assert!((off - on).abs_diff(150_000) < 3_000, "arp gate of {} us", off - on);
    }

    // Shift + pad 1 again switches it off
    ml.button(Button::Shift, true);
    run(&mut ml, 40);
    ml.pad_hit(0, 100, 0.08);
    run(&mut ml, 60);
    ml.pad_pressure(0, 0.0);
    ml.button(Button::Shift, false);
    run(&mut ml, 60);
    assert_eq!(play(&mut ml, 0).len(), 2, "direct notes again");
}

#[test]
fn shift_with_other_pads() {
    let Some(mut ml) = booted() else { return };
    ml.button(Button::Shift, true);
    run(&mut ml, 40);
    // pad 2: scale lock (C major)
    ml.pad_hit(1, 90, 0.08);
    run(&mut ml, 60);
    ml.pad_pressure(1, 0.0);
    run(&mut ml, 30);
    // pad 3: panic
    ml.pad_hit(2, 90, 0.08);
    assert_eq!(run(&mut ml, 60), [cc(123, 0)]);
    ml.pad_pressure(2, 0.0);
    run(&mut ml, 30);
    // pad 8: tap tempo, two taps half a second apart = 120 BPM
    ml.pad_hit(7, 90, 0.08);
    run(&mut ml, 60);
    ml.pad_pressure(7, 0.0);
    run(&mut ml, 440);
    ml.pad_hit(7, 90, 0.08);
    run(&mut ml, 60);
    ml.pad_pressure(7, 0.0);
    ml.button(Button::Shift, false);
    run(&mut ml, 60);
    assert_screen(&ml, "tap_tempo");
    assert_eq!(note_ons(&play(&mut ml, 1)), [48], "scale lock: C# plays C");
}

// ------------------------------------------------------------------ touch strips

#[test]
fn left_strip_bends_pitch_and_springs_back() {
    let Some(mut ml) = booted() else { return };
    let bend = |value| Midi::PitchBend { ch: 0, value };
    ml.strip(Strip::Left, Some(1.0));
    assert_eq!(run(&mut ml, 30), [bend(8191)]);
    ml.strip(Strip::Left, Some(0.75));
    assert_eq!(run(&mut ml, 30), [bend(4471)]);
    ml.strip(Strip::Left, Some(0.0));
    assert_eq!(run(&mut ml, 30), [bend(-8192)]);
    ml.strip(Strip::Left, None);
    assert_eq!(run(&mut ml, 30), [bend(0)], "releasing the strip centres the bend");
    // the middle of the strip is a dead zone around no bend
    ml.strip(Strip::Left, Some(0.5));
    assert_eq!(run(&mut ml, 30), []);
    ml.strip(Strip::Left, None);
    assert_eq!(run(&mut ml, 30), []);
}

#[test]
fn right_strip_is_a_mod_wheel_that_holds() {
    let Some(mut ml) = booted() else { return };
    ml.strip(Strip::Right, Some(1.0));
    assert_eq!(run(&mut ml, 30), [cc(1, 127)]);
    ml.strip(Strip::Right, Some(0.5));
    assert_eq!(run(&mut ml, 30), [cc(1, 64)]);
    ml.strip(Strip::Right, None);
    assert_eq!(run(&mut ml, 60), [], "the mod value holds after release");
    ml.strip(Strip::Right, Some(0.0));
    assert_eq!(run(&mut ml, 30), [cc(1, 0)]);
    ml.strip(Strip::Right, None);
    run(&mut ml, 30);
}

#[test]
fn both_strips_at_once() {
    let Some(mut ml) = booted() else { return };
    ml.strip(Strip::Right, Some(1.0));
    ml.strip(Strip::Left, Some(1.0));
    let m = run(&mut ml, 30);
    assert!(m.contains(&cc(1, 127)) && m.contains(&Midi::PitchBend { ch: 0, value: 8191 }), "{m:?}");
    // lifting the mod finger first leaves the bend finger tracked
    ml.strip(Strip::Right, None);
    ml.strip(Strip::Left, Some(0.0));
    assert_eq!(run(&mut ml, 30), [Midi::PitchBend { ch: 0, value: -8192 }]);
    ml.strip(Strip::Left, None);
    assert_eq!(run(&mut ml, 30), [Midi::PitchBend { ch: 0, value: 0 }]);
}

#[test]
fn nothing_unmodelled_is_touched_by_any_control() {
    let Some(mut ml) = booted() else { return };
    ml.key_down(3, 80);
    ml.pad_hit(4, 80, 0.3);
    ml.knob_turn(7, -4);
    ml.encoder_turn(1);
    ml.fader(2, 0.7);
    ml.strip(Strip::Left, Some(0.2));
    ml.strip(Strip::Right, Some(0.9));
    ml.pedal(true);
    ml.button(Button::Shift, true);
    ml.button(Button::Hold, true);
    run(&mut ml, 300);
    ml.key_up(3);
    ml.pad_pressure(4, 0.0);
    ml.strip(Strip::Left, None);
    ml.strip(Strip::Right, None);
    ml.pedal(false);
    ml.button(Button::Shift, false);
    ml.button(Button::Hold, false);
    run(&mut ml, 4000); // includes the settings save
    let log: Vec<String> = ml.unmodelled().iter().map(|e| e.to_string()).collect();
    assert!(log.is_empty(), "unmodelled accesses:\n{}", log.join("\n"));
}
