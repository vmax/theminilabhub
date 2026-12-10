//! Headless runner: boot the firmware, optionally play a few inputs, print what the
//! instrument shows and sends.
//!
//!   ml3 [--fw PATH] [--ms N] [--demo] [--bench] [--trace]

use minilab3::{locate_firmware, Button, MiniLab3, Strip};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();

    let path = value("--fw").map(Into::into).or_else(locate_firmware).unwrap_or_else(|| {
        eprintln!("firmware image not found: build it (cd firmware && make) or pass --fw PATH / set OPENLAB_FIRMWARE");
        std::process::exit(2);
    });
    let image = std::fs::read(&path).expect("read firmware");
    println!("firmware: {} ({} bytes)", path.display(), image.len());

    let mut ml = MiniLab3::new(&image);
    ml.machine.soc.log.echo = flag("--trace");
    let ms: u64 = value("--ms").and_then(|v| v.parse().ok()).unwrap_or(4000);

    let wall = Instant::now();
    if flag("--demo") {
        ml.run_ms(ms);
        show(&mut ml, "after boot");
        ml.key_down(12, 96);
        ml.run_ms(200);
        ml.key_up(12);
        ml.knob_turn(2, 3);
        ml.run_ms(300);
        show(&mut ml, "key 12, knob 3 +3 steps");
        ml.button(Button::Shift, true);
        ml.run_ms(50);
        ml.pad_hit(0, 100, 0.1);
        ml.run_ms(100);
        ml.pad_pressure(0, 0.0);
        ml.button(Button::Shift, false);
        ml.strip(Strip::Left, Some(0.9));
        ml.run_ms(100);
        ml.strip(Strip::Left, None);
        ml.run_ms(300);
        show(&mut ml, "shift + pad 1, pitch strip");
    } else {
        ml.run_ms(ms);
        show(&mut ml, "state");
    }
    let wall = wall.elapsed().as_secs_f64();
    let emu = ml.time_us() as f64 / 1e6;
    if flag("--gaps") {
        // longest gap between panel scans once the main loop runs, per page
        for page in 0..9 {
            ml.board_mut().panel_scan_max_gap_ps = 0;
            ml.run_ms(1000);
            println!("page {page}: longest panel scan gap {:.2} ms", ml.board().panel_scan_max_gap_ps as f64 / 1e9);
            ml.button(Button::Encoder, true);
            ml.run_ms(30);
            ml.button(Button::Encoder, false);
            ml.run_ms(30);
        }
    }

    if flag("--bench") {
        let c0 = ml.machine.soc.cycles();
        let t = Instant::now();
        ml.run_ms(5000);
        let dt = t.elapsed().as_secs_f64();
        let mhz = (ml.machine.soc.cycles() - c0) as f64 / dt / 1e6;
        println!("benchmark: 5.0 s emulated in {dt:.3} s = {:.1}x real time ({mhz:.0} MHz emulated clock)", 5.0 / dt);
    }

    println!("emulated {emu:.3} s in {wall:.3} s wall ({:.1}x real time), HCLK {} Hz", emu / wall, ml.machine.soc.hclk_hz());
    println!("exceptions taken: SysTick {}, TIM14 {}, DMA1_Ch2_3 {}, USART3 {}, HardFault {}",
        ml.machine.cpu.exc_count[15], ml.machine.cpu.exc_count[16 + 19], ml.machine.cpu.exc_count[16 + 10],
        ml.machine.cpu.exc_count[16 + 29], ml.machine.cpu.exc_count[3]);
    let b = ml.board();
    println!("oled frames {}, led frames {} (malformed {}), touch windows {} (nacks {}), watchdog feeds {}",
        b.oled.frames, b.leds.frames, b.leds.malformed, b.iqs.windows, b.iqs.nacks, ml.machine.soc.iwdg.reloads);
    println!("panel scans {} ({:.0} per second), longest gap {:.2} ms", b.panel_scans, b.panel_scans as f64 / (ml.time_us() as f64 / 1e6), b.panel_scan_max_gap_ps as f64 / 1e9);
    println!("unmodelled accesses / notes: {}", ml.unmodelled().len());
    for e in ml.unmodelled() {
        println!("  {e}");
    }
    match ml.stopped() {
        Some(stop) => {
            println!("STOPPED: {stop}");
            std::process::exit(1);
        }
        None => println!("running"),
    }
}

fn show(ml: &mut MiniLab3, title: &str) {
    println!("---- {title} (t = {:.3} s)", ml.time_us() as f64 / 1e6);
    println!("+{}+", "-".repeat(128));
    for line in ml.screen_ascii().lines() {
        println!("|{line:<128}|");
    }
    println!("+{}+", "-".repeat(128));
    let names = ["Shift", "Hold", "Oct-", "Oct+", "Pad1", "Pad2", "Pad3", "Pad4", "Pad5", "Pad6", "Pad7", "Pad8"];
    let leds: Vec<String> = ml.leds().iter().zip(names).map(|(c, n)| format!("{n} #{:02x}{:02x}{:02x}", c[0], c[1], c[2])).collect();
    println!("LEDs: {}", leds.join("  "));
    for (t, m) in ml.take_midi() {
        println!("  MIDI {:9.3} ms  {m}", t as f64 / 1000.0);
    }
}
