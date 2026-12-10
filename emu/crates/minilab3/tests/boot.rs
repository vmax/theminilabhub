//! Definition of done, item 1: the unmodified OpenLab image boots.

mod common;
use common::*;
use minilab3::{Button, Midi, MiniLab3, Stop};

#[test]
fn boots_to_the_play_page() {
    let Some(fw) = firmware() else { return };
    let mut ml = MiniLab3::new(&fw);

    // 0.25 s: the display has been reset and initialised, and shows the splash
    ml.run_ms(250);
    assert_running(&ml);
    assert!(ml.board().oled.frames >= 1, "the OLED has not received a frame");
    assert!(ml.board().oled.display_on);
    assert_screen(&ml, "splash");
    // the init sequence documented in docs/hardware-rev-a.md
    const INIT: [u8; 29] = [
        0xAE, 0x00, 0x10, 0x40, 0xB0, 0xA1, 0xA6, 0x81, 0x5F, 0xA8, 0x1F, 0xC8, 0xD3, 0x00, 0xD5, 0xF0, 0xDA, 0x00, 0xDB, 0x00, 0x8D, 0x14,
        0x22, 0x00, 0x03, 0x20, 0x00, 0xA4, 0xAF,
    ];
    assert_eq!(&ml.board().oled.commands[..INIT.len()], &INIT);

    // 4 s: main loop running, start-up messages gone from the bottom line
    ml.run_ms(3750);
    assert_running(&ml);
    assert_eq!(ml.machine.resets, 0, "the firmware reset during boot");
    assert_screen(&ml, "play_page");

    // LEDs: at least one complete 12-LED frame, well formed, and not dark
    let leds = &ml.board().leds;
    assert!(leds.frames >= 1, "no complete LED frame decoded");
    assert_eq!(leds.malformed, 0);
    assert!(ml.leds().iter().all(|c| c != &[0, 0, 0]), "every LED is dimly lit at rest: {:?}", ml.leds());

    // the clock tree came up on the crystal: 64 MHz, and a 1 ms tick
    assert_eq!(ml.machine.soc.hclk_hz(), 64_000_000);
    let ticks = ml.machine.cpu.exc_count[15];
    assert!((3990..=4000).contains(&ticks), "SysTick fired {ticks} times in 4 s");
    // keybed scan interrupt at 50 kHz from the moment keybed_init ran (about 0.11 s in)
    let scans = ml.machine.cpu.exc_count[16 + 19] as f64;
    assert!((scans / 50_000.0 - 3.89).abs() < 0.05, "TIM14 interrupts: {scans}");

    // touch controller was accepted (it is polled every 10 ms) and the watchdog is being fed
    assert!(ml.board().iqs.windows > 300, "touch windows: {}", ml.board().iqs.windows);
    assert_eq!(ml.board().iqs.nacks, 0);
    assert!(ml.machine.soc.iwdg.started && ml.machine.soc.iwdg.reloads > 10_000);

    // at start-up the firmware reports the four fader positions, and nothing else
    let midi: Vec<Midi> = ml.take_midi().into_iter().map(|(_, m)| m).collect();
    let expect: Vec<Midi> = [82, 83, 85, 17].iter().map(|&cc| Midi::Cc { ch: 0, cc, value: 0 }).collect();
    assert_eq!(midi, expect);

    // nothing the model does not cover was touched
    let log: Vec<String> = ml.unmodelled().iter().map(|e| e.to_string()).collect();
    assert!(log.is_empty(), "unmodelled accesses:\n{}", log.join("\n"));
}

#[test]
fn runs_for_a_long_time_without_resetting() {
    // 15 s: past the 10 s mark where the firmware clears its hang counter, and several
    // watchdog periods
    let Some(fw) = firmware() else { return };
    let mut ml = MiniLab3::new(&fw);
    ml.run_ms(15_000);
    assert_running(&ml);
    assert_eq!(ml.machine.resets, 0);
    assert_eq!(ml.machine.soc.ram_read32(0x2000_0008), 0, "hang counter cleared after a healthy 10 s");
    assert_eq!(ml.machine.cpu.exc_count[3], 0, "HardFault taken");
}

#[test]
fn two_buttons_held_at_power_up_go_to_the_updater() {
    // the firmware's rescue path; in the emulator this is "the firmware gave up" and is loud
    let Some(fw) = firmware() else { return };
    let mut ml = MiniLab3::new(&fw);
    ml.button(Button::OctDown, true);
    ml.button(Button::OctUp, true);
    ml.run_ms(500);
    match ml.stopped() {
        Some(Stop::ResetRequest { handoff: true, exception: 0, .. }) => {}
        other => panic!("expected a hand-over to the updater, got {other:?}"),
    }
    let text = ml.stopped().unwrap().to_string();
    assert!(text.contains("GAVE UP") && text.contains("pc 0x0800"), "{text}");
    // one button is not enough
    let mut ml = MiniLab3::new(&fw);
    ml.button(Button::OctUp, true);
    ml.run_ms(500);
    assert_running(&ml);
}

#[test]
fn shift_held_at_power_up_opens_the_analog_diagnostics() {
    let Some(fw) = firmware() else { return };
    let mut ml = MiniLab3::new(&fw);
    ml.button(Button::Shift, true);
    ml.fader(0, 1.0);
    ml.run_ms(700);
    ml.button(Button::Shift, false);
    ml.run_ms(100);
    assert_running(&ml);
    // raw ADC codes: faders 4..1, pads 8..1, pedal
    assert_screen(&ml, "diag_analog");
}

#[test]
fn settings_survive_a_power_cycle() {
    let Some(mut ml) = booted() else { return };
    ml.encoder_turn(2); // Play page: MIDI channel 1 -> 3
    ml.run_ms(200);
    let before = ml.machine.soc.flash_writes;
    ml.run_ms(3500); // saved 3 s after the last change
    assert_running(&ml);
    assert!(ml.machine.soc.flash_writes > before, "settings were not written to flash");
    let page = &ml.machine.soc.flash[0x3E800..0x3E800 + 4];
    assert_eq!(page, b"1OLS", "settings magic at 0x0803E800");

    ml.power_cycle();
    ml.run_ms(600);
    ml.take_midi();
    ml.key_down(0, 100);
    let midi = run(&mut ml, 100);
    assert!(matches!(midi[..], [Midi::NoteOn { ch: 2, note: 48, .. }]), "{midi:?}");
    let log: Vec<String> = ml.unmodelled().iter().map(|e| e.to_string()).collect();
    assert!(log.is_empty(), "{}", log.join("\n"));
}
