//! Chip-level behaviour that does not need a product firmware: tiny hand-assembled programs
//! on a board with nothing attached.

use stm32g0::armv6m::FaultKind;
use stm32g0::{Board, Gpio, LogKind, Machine, PinDrive, Stop, Timer, FLASH_BASE};

struct Bare;
impl Board for Bare {}

/// Vector table (SP, reset) followed by `code` at 0x40 and `literals` right after it,
/// word aligned.
fn machine(code: &[u16], literals: &[u32]) -> Machine<Bare> {
    let mut image = vec![0xFFu8; 0x40];
    image[0..4].copy_from_slice(&0x2000_1000u32.to_le_bytes());
    image[4..8].copy_from_slice(&(FLASH_BASE + 0x41).to_le_bytes());
    for w in code {
        image.extend_from_slice(&w.to_le_bytes());
    }
    assert_eq!(image.len() % 4, 0, "literals must be word aligned");
    for l in literals {
        image.extend_from_slice(&l.to_le_bytes());
    }
    let mut m = Machine::new(Bare);
    m.soc.load_flash(FLASH_BASE, &image);
    m.boot(FLASH_BASE);
    m
}

#[test]
fn unmodelled_register_access_is_logged_once_with_address_and_pc() {
    // ldr r0, =0x40010000 (SYSCFG, not modelled) ; ldr r1, [r0] ; str r1, [r0, #4] ; ldr r1, [r0] ; b .
    let mut m = machine(&[0x4802, 0x6801, 0x6041, 0x6801, 0xE7FE, 0x0000], &[0x4001_0000]);
    m.run_us(100);
    assert_eq!(m.stop, None);
    let log = &m.soc.log.entries;
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!((&log[0].kind, log[0].addr, log[0].pc), (&LogKind::Read, 0x4001_0000, FLASH_BASE + 0x42));
    assert_eq!((&log[1].kind, log[1].addr, log[1].pc), (&LogKind::Write, 0x4001_0004, FLASH_BASE + 0x44));
    assert_eq!(m.cpu.r[1], 0);
    assert!(log[0].to_string().contains("0x40010000") && log[0].to_string().contains("0x08000042"));
}

#[test]
fn starved_watchdog_is_detected_and_reported() {
    // ldr r0, =IWDG ; ldr r1, =0xCCCC ; str r1, [r0] ; b .
    let mut m = machine(&[0x4801, 0x4902, 0x6001, 0xE7FE], &[0x4000_3000, 0x0000_CCCC]);
    m.run_us(2_000_000);
    // reset values: prescaler /4, reload 0xFFF at 32 kHz = 512 ms
    assert_eq!(m.stop, Some(Stop::Watchdog { pc: FLASH_BASE + 0x46, timeout_ms: 512 }));
    assert!((511_000..514_000).contains(&(m.now_ps() / 1_000_000)), "stopped at {} us", m.now_ps() / 1_000_000);
    assert!(m.stop.unwrap().to_string().contains("WATCHDOG STARVED"));
    // and it stays stopped
    let t = m.now_ps();
    m.run_us(1000);
    assert_eq!(m.now_ps(), t);
}

fn reset_program(magic: u32) -> Machine<Bare> {
    // ldr r0, =0x20000000 ; ldr r1, =magic ; str r1, [r0] ; ldr r2, =AIRCR ; ldr r3, =0x05FA0004 ; str r3, [r2] ; b .
    machine(&[0x4803, 0x4904, 0x6001, 0x4A04, 0x4B04, 0x6013, 0xE7FE, 0x0000], &[0x2000_0000, magic, 0xE000_ED0C, 0x05FA_0004])
}

#[test]
fn reset_with_the_boot_magic_is_a_hand_over_to_the_updater() {
    let mut m = reset_program(0xDEAD_BEEF);
    m.run_us(1000);
    assert_eq!(m.stop, Some(Stop::ResetRequest { pc: FLASH_BASE + 0x4A, exception: 0, handoff: true, fault: None }));
    assert!(m.stop.unwrap().to_string().contains("GAVE UP"));

    let mut m = reset_program(0x1234_5678);
    m.run_us(1000);
    assert_eq!(m.stop, Some(Stop::ResetRequest { pc: FLASH_BASE + 0x4A, exception: 0, handoff: false, fault: None }));
}

#[test]
fn access_outside_the_memory_map_faults() {
    // ldr r0, =0x60000000 ; ldr r1, [r0] ; b .   (no HardFault handler: erased vector)
    let mut m = machine(&[0x4801, 0x6801, 0xE7FE, 0x0000], &[0x6000_0000]);
    m.run_us(1000);
    assert!(matches!(m.stop, Some(Stop::Lockup { .. })), "{:?}", m.stop);
    assert_eq!(m.cpu.last_fault.map(|f| f.kind).map(|k| matches!(k, FaultKind::Bus(_))), Some(true));
    assert!(m.soc.log.entries.iter().any(|e| e.text.contains("0x60000000")));
}

#[test]
fn timer_counts_with_prescaler_and_sets_update_flag() {
    let mut t = Timer::new(false);
    t.write(0x28, 63, 0); // PSC
    t.write(0x2C, 19, 0); // ARR
    t.write(0x14, 1, 0); // EGR.UG loads the prescaler and sets UIF
    t.write(0x10, 0, 0); // clear SR
    t.write(0x0C, 1, 0); // UIE
    t.write(0x00, 1, 1000); // CEN at cycle 1000
    assert_eq!(t.next_update(), 1000 + 20 * 64);
    assert_eq!(t.read(0x24, 1000 + 64 * 7 + 5), Some(7));
    assert!(!t.irq());
    assert_eq!(t.read(0x24, 1000 + 20 * 64 + 64), Some(1));
    assert!(t.irq());
    t.write(0x10, !1, 1000 + 20 * 64 + 64);
    assert!(!t.irq());
    assert_eq!(t.next_update(), 1000 + 40 * 64);

    // 32-bit free-running microsecond counter, as the firmware's micros()
    let mut t = Timer::new(true);
    t.write(0x28, 63, 0);
    t.write(0x2C, 0xFFFF_FFFF, 0);
    t.write(0x14, 1, 0);
    t.write(0x00, 1, 0);
    assert_eq!(t.read(0x24, 64_000_000 * 70), Some(70_000_000));
}

#[test]
fn gpio_input_resolution() {
    let mut g = Gpio::reset(2);
    g.moder = 0; // all inputs
    g.pupdr = 0b01 | 0b10 << 2; // pin 0 pull-up, pin 1 pull-down, others floating
    // board drives pin 0 low, pin 3 high
    let idr = g.idr(PinDrive { mask: 0b1001, levels: 0b1000 });
    assert_eq!(idr & 0xF, 0b1000);
    assert_eq!(g.idr(PinDrive::default()) & 0xF, 0b0001, "pulls decide undriven pins");
    // open-drain output: low wins, released follows the outside
    g.moder = 0b01 << 8;
    g.otyper = 1 << 4;
    g.odr = 0;
    assert_eq!(g.idr(PinDrive { mask: 1 << 4, levels: 1 << 4 }) >> 4 & 1, 0);
    g.odr = 1 << 4;
    assert_eq!(g.driven(4), None);
    assert_eq!(g.idr(PinDrive { mask: 1 << 4, levels: 0 }) >> 4 & 1, 0);
    assert_eq!(g.idr(PinDrive { mask: 1 << 4, levels: 1 << 4 }) >> 4 & 1, 1);
}
