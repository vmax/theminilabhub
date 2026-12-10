//! CPU core tests that do not involve any peripheral model.
//!
//! * `differential_*`: `tests/c/suite.c` is built for the host and for Cortex-M0+ with the ARM
//!   toolchain; both must emit the same words. Skipped (with a message) without a toolchain.
//! * the rest: hand-assembled instructions with expected flags and results.

use armv6m::{Bus, Cpu, FaultKind, Halt};
use std::path::{Path, PathBuf};
use std::process::Command;

struct TestBus {
    mem: Vec<u8>,
    cycles: u64,
    deadline: u64,
    out: Vec<u32>,
    exit: Option<u32>,
}

impl TestBus {
    fn new(image: &[u8]) -> Self {
        let mut mem = vec![0u8; 256 * 1024];
        mem[..image.len()].copy_from_slice(image);
        TestBus { mem, cycles: 0, deadline: u64::MAX, out: Vec::new(), exit: None }
    }
}

impl Bus for TestBus {
    fn read8(&mut self, a: u32) -> u8 {
        self.mem[a as usize]
    }
    fn read16(&mut self, a: u32) -> u16 {
        u16::from_le_bytes(self.mem[a as usize..a as usize + 2].try_into().unwrap())
    }
    fn read32(&mut self, a: u32) -> u32 {
        u32::from_le_bytes(self.mem[a as usize..a as usize + 4].try_into().unwrap())
    }
    fn write8(&mut self, a: u32, v: u8) {
        self.mem[a as usize] = v;
    }
    fn write16(&mut self, a: u32, v: u16) {
        self.mem[a as usize..a as usize + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn write32(&mut self, a: u32, v: u32) {
        match a {
            0x4000_0000 => self.out.push(v),
            0x4000_0004 => {
                self.exit = Some(v);
                self.deadline = 0;
            }
            _ => self.mem[a as usize..a as usize + 4].copy_from_slice(&v.to_le_bytes()),
        }
    }
    fn cycles(&self) -> u64 {
        self.cycles
    }
    fn add_cycles(&mut self, n: u32) {
        self.cycles += n as u64;
    }
    fn deadline(&self) -> u64 {
        self.deadline
    }
    fn request_break(&mut self) {
        self.deadline = 0;
    }
}

/// Run with SysTick serviced, until the program exits or `max_cycles` pass.
fn run(cpu: &mut Cpu, bus: &mut TestBus, max_cycles: u64) {
    while bus.exit.is_none() && cpu.halt.is_none() && bus.cycles < max_cycles {
        cpu.systick_sync(bus.cycles);
        bus.deadline = max_cycles.min(cpu.systick_next());
        cpu.run(bus);
    }
}

fn arm_gcc() -> Option<PathBuf> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(d) = std::env::var("ARM_GCC_BIN") {
        dirs.push(d.into());
    }
    if let Ok(d) = std::env::var("OPENLAB_DIR") {
        dirs.push(Path::new(&d).join(".tools/armgcc/bin"));
    }
    dirs.push(here.join("../../../.tools/armgcc/bin"));
    dirs.push(here.join("../../../../openlab-minilab3/.tools/armgcc/bin"));
    for d in dirs {
        let p = d.join("arm-none-eabi-gcc");
        if p.exists() {
            return Some(p);
        }
    }
    Command::new("arm-none-eabi-gcc").arg("--version").output().ok().map(|_| "arm-none-eabi-gcc".into())
}

fn differential(opt: &str) {
    let Some(gcc) = arm_gcc() else {
        eprintln!("SKIPPED: arm-none-eabi-gcc not found (set ARM_GCC_BIN or OPENLAB_DIR)");
        return;
    };
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/c");
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let tag = opt.trim_start_matches('-');
    let elf = tmp.join(format!("suite{tag}.elf"));
    let bin = tmp.join(format!("suite{tag}.bin"));
    let host = tmp.join(format!("suite{tag}_host"));

    let st = Command::new(&gcc)
        .args(["-mcpu=cortex-m0plus", "-mthumb", opt, "-std=gnu11", "-ffreestanding", "-fno-builtin-memcpy", "-fno-builtin-memset"])
        .args(["-nostartfiles", "-nostdlib", "-Wl,--gc-sections", "-Wl,--no-warn-rwx-segments", "-T"])
        .arg(src.join("link.ld"))
        .arg(src.join("suite.c"))
        .arg("-lgcc")
        .arg("-o")
        .arg(&elf)
        .status()
        .expect("run arm gcc");
    assert!(st.success(), "ARM build failed");
    let objcopy = gcc.with_file_name("arm-none-eabi-objcopy");
    assert!(Command::new(objcopy).args(["-O", "binary"]).arg(&elf).arg(&bin).status().unwrap().success());

    let st = Command::new("cc").args(["-O1", "-DHOST", "-o"]).arg(&host).arg(src.join("suite.c")).status().expect("run host cc");
    assert!(st.success(), "host build failed");
    let reference = Command::new(&host).output().unwrap();
    let want: Vec<u32> = String::from_utf8(reference.stdout).unwrap().lines().map(|l| u32::from_str_radix(l, 16).unwrap()).collect();
    assert!(want.len() > 20);

    let image = std::fs::read(&bin).unwrap();
    let mut bus = TestBus::new(&image);
    let mut cpu = Cpu::new();
    cpu.systick_ref_div = 1;
    cpu.reset_from_table(&mut bus, 0);
    run(&mut cpu, &mut bus, 2_000_000_000);
    assert_eq!(cpu.halt, None, "core halted, last fault {:?}", cpu.last_fault);
    assert_eq!(bus.exit, Some(0), "program did not exit cleanly; out = {:x?}, fault {:?}", bus.out, cpu.last_fault);
    assert_eq!(bus.out.len(), want.len(), "got {:x?}\nwant {:x?}", bus.out, want);
    for (i, (g, w)) in bus.out.iter().zip(&want).enumerate() {
        assert_eq!(g, w, "word {i} differs at {opt}: got {:x?}\nwant {:x?}", bus.out, want);
    }
    eprintln!("{opt}: {} words match, {} cycles", want.len(), bus.cycles);
}

#[test]
fn differential_o0() {
    differential("-O0");
}
#[test]
fn differential_os() {
    differential("-Os");
}
#[test]
fn differential_o2() {
    differential("-O2");
}

// ---------------------------------------------------------------- hand-assembled cases

/// Run `code` (Thumb halfwords) from address 0x100 with the given r0..r3, stop at BKPT.
fn exec(code: &[u16], regs: [u32; 4]) -> Cpu {
    let mut image = vec![0u8; 0x100];
    for w in code {
        image.extend_from_slice(&w.to_le_bytes());
    }
    image.extend_from_slice(&0xBE00u16.to_le_bytes());
    let mut bus = TestBus::new(&image);
    let mut cpu = Cpu::new();
    cpu.reset(0x8000, 0x101);
    cpu.r[..4].copy_from_slice(&regs);
    run(&mut cpu, &mut bus, 10_000);
    assert!(matches!(cpu.halt, Some(Halt::Bkpt { .. })), "{:?} {:?}", cpu.halt, cpu.last_fault);
    cpu
}

fn nzcv(c: &Cpu) -> (bool, bool, bool, bool) {
    (c.n, c.z, c.c, c.v)
}

#[test]
fn add_sub_flags() {
    // ADDS r0, r0, r1
    let c = exec(&[0x1840], [0x7FFF_FFFF, 1, 0, 0]);
    assert_eq!((c.r[0], nzcv(&c)), (0x8000_0000, (true, false, false, true)));
    let c = exec(&[0x1840], [0xFFFF_FFFF, 1, 0, 0]);
    assert_eq!((c.r[0], nzcv(&c)), (0, (false, true, true, false)));
    // SUBS r0, r0, r1: carry = no borrow
    let c = exec(&[0x1A40], [5, 5, 0, 0]);
    assert_eq!((c.r[0], nzcv(&c)), (0, (false, true, true, false)));
    let c = exec(&[0x1A40], [0, 1, 0, 0]);
    assert_eq!((c.r[0], nzcv(&c)), (0xFFFF_FFFF, (true, false, false, false)));
    let c = exec(&[0x1A40], [0x8000_0000, 1, 0, 0]);
    assert_eq!((c.r[0], nzcv(&c)), (0x7FFF_FFFF, (false, false, true, true)));
    // CMP r0, #200 ; RSBS r2, r1, #0 (NEGS)
    let c = exec(&[0x28C8, 0x424A], [100, 0x8000_0000, 0, 0]);
    assert_eq!((c.r[2], nzcv(&c)), (0x8000_0000, (true, false, false, true)));
}

#[test]
fn adc_sbc_chain() {
    // 64-bit add: ADDS r0, r0, r2 ; ADCS r1, r3
    let c = exec(&[0x1880, 0x4159], [0xFFFF_FFFF, 0x0000_0001, 1, 0x7FFF_FFFE]);
    assert_eq!((c.r[0], c.r[1]), (0, 0x8000_0000));
    assert_eq!(nzcv(&c), (true, false, false, true));
    // 64-bit sub: SUBS r0, r0, r2 ; SBCS r1, r3
    let c = exec(&[0x1A80, 0x4199], [0, 5, 1, 2]);
    assert_eq!((c.r[0], c.r[1]), (0xFFFF_FFFF, 2));
    assert_eq!(nzcv(&c), (false, false, true, false));
}

#[test]
fn shifts_by_register() {
    // LSLS r0, r1
    for (amount, want, carry) in [(0u32, 0x8000_0001u32, None), (1, 2, Some(true)), (31, 0x8000_0000, Some(false)), (32, 0, Some(true)), (33, 0, Some(false)), (0x100, 0x8000_0001, None)] {
        let c = exec(&[0x4088], [0x8000_0001, amount, 0, 0]);
        assert_eq!(c.r[0], want, "lsl {amount}");
        if let Some(cy) = carry {
            assert_eq!(c.c, cy, "lsl {amount} carry");
        }
    }
    // LSRS r0, r1
    for (amount, want, carry) in [(1u32, 0x4000_0000u32, true), (31, 1, false), (32, 0, true), (40, 0, false)] {
        let c = exec(&[0x40C8], [0x8000_0001, amount, 0, 0]);
        assert_eq!((c.r[0], c.c), (want, carry), "lsr {amount}");
    }
    // ASRS r0, r1
    for (amount, want, carry) in [(1u32, 0xC000_0000u32, true), (31, 0xFFFF_FFFF, false), (32, 0xFFFF_FFFF, true), (200, 0xFFFF_FFFF, true)] {
        let c = exec(&[0x4108], [0x8000_0001, amount, 0, 0]);
        assert_eq!((c.r[0], c.c), (want, carry), "asr {amount}");
    }
    // RORS r0, r1
    let c = exec(&[0x41C8], [0x0000_00F1, 4, 0, 0]);
    assert_eq!((c.r[0], c.c), (0x1000_000F, false));
    let c = exec(&[0x41C8], [0x8000_0000, 32, 0, 0]);
    assert_eq!((c.r[0], c.c), (0x8000_0000, true));
    // immediate forms: LSRS r0, r0, #32 (encoded 0) ; ASRS r1, r1, #32
    let c = exec(&[0x0800, 0x1009], [0x8000_0000, 0x8000_0000, 0, 0]);
    assert_eq!((c.r[0], c.r[1], c.c), (0, 0xFFFF_FFFF, true));
}

#[test]
fn extend_reverse_and_high_registers() {
    // SXTB r1, r0 ; SXTH r2, r0 ; UXTB r3, r0
    let c = exec(&[0xB241, 0xB202, 0xB2C3], [0x1234_80FE, 0, 0, 0]);
    assert_eq!((c.r[1], c.r[2], c.r[3]), (0xFFFF_FFFE, 0xFFFF_80FE, 0xFE));
    // REV r1, r0 ; REV16 r2, r0 ; REVSH r3, r0
    let c = exec(&[0xBA01, 0xBA42, 0xBAC3], [0x1122_33F4, 0, 0, 0]);
    assert_eq!((c.r[1], c.r[2], c.r[3]), (0xF433_2211, 0x2211_F433, 0xFFFF_F433));
    // MOV r8, r0 ; ADD r8, r1 ; MOV r2, r8 ; CMP r8, r0 (hi register compare sets flags)
    let c = exec(&[0x4680, 0x4488, 0x4642, 0x4580], [7, 5, 0, 0]);
    assert_eq!((c.r[2], c.c, c.z), (12, true, false));
}

#[test]
fn stack_and_multiple() {
    // PUSH {r0-r3} ; POP {r1} ; POP {r0} ; ADD SP, #8 ; then STMIA/LDMIA through r4 = sp
    let c = exec(&[0xB40F, 0xBC02, 0xBC01, 0xB002], [1, 2, 3, 4]);
    assert_eq!((c.r[0], c.r[1], c.r[13]), (2, 1, 0x8000));
    // MOV r4, sp ; SUB r4, #16 (SUBS r4,#16) ; STMIA r4!, {r0,r1} ; SUBS r4, #8 ; LDMIA r4!, {r2,r3}
    let c = exec(&[0x466C, 0x3C10, 0xC403, 0x3C08, 0xCC0C], [0xAAAA, 0xBBBB, 0, 0]);
    assert_eq!((c.r[2], c.r[3], c.r[4]), (0xAAAA, 0xBBBB, 0x8000 - 8));
}

#[test]
fn undefined_instruction_without_handler_locks_up() {
    // UDF, no vector table: the HardFault vector reads 0 (no Thumb bit) -> lockup, reported
    let mut image = vec![0u8; 0x100];
    image.extend_from_slice(&0xDE00u16.to_le_bytes());
    let mut bus = TestBus::new(&image);
    let mut cpu = Cpu::new();
    cpu.reset(0x8000, 0x101);
    run(&mut cpu, &mut bus, 1000);
    assert!(matches!(cpu.halt, Some(Halt::Lockup { .. })), "{:?}", cpu.halt);
    assert!(cpu.last_fault.is_some());
    let _ = FaultKind::SvcMasked;
}

#[test]
fn unaligned_word_access_faults() {
    // LDR r1, [r0] with r0 = 0x2001
    let mut image = vec![0u8; 0x100];
    image.extend_from_slice(&0x6801u16.to_le_bytes());
    image[0x0C..0x10].copy_from_slice(&0x201u32.to_le_bytes()); // HardFault vector -> 0x200
    image.resize(0x200, 0);
    image.extend_from_slice(&0xBE00u16.to_le_bytes());
    let mut bus = TestBus::new(&image);
    let mut cpu = Cpu::new();
    cpu.reset(0x8000, 0x101);
    cpu.r[0] = 0x2001;
    run(&mut cpu, &mut bus, 1000);
    assert_eq!(cpu.last_fault.map(|f| f.kind), Some(FaultKind::Unaligned(0x2001)));
    assert_eq!(cpu.ipsr, 3);
    // stacked return address is the faulting instruction
    assert_eq!(bus.read32(cpu.r[13] + 24), 0x100);
}
