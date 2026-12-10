//! STM32G0B1 system-on-chip model: memory map, clock tree and the peripherals a firmware
//! needs to run, on top of the [`armv6m`] core.
//!
//! The chip talks to the rest of the product through the [`Board`] trait: pin levels, bytes
//! on SPI/I2C/UART, analog voltages. Nothing in here knows about a particular product.
//!
//! Rules this model follows:
//! * time is the CPU cycle counter; `now_ps()` derives picoseconds from it and the RCC state;
//! * an access to a register that is not modelled is recorded in [`Soc::log`] with the
//!   address and the PC, once, and never passes silently;
//! * peripherals are event driven: nothing is ticked per instruction.

pub use armv6m;
use armv6m::{Bus, Cpu, FaultKind, Halt};
use std::collections::BTreeSet;
use std::fmt;

mod periph;
pub use periph::*;

pub const FLASH_BASE: u32 = 0x0800_0000;
pub const FLASH_SIZE: usize = 256 * 1024;
pub const FLASH_PAGE: usize = 2048;
pub const RAM_BASE: u32 = 0x2000_0000;
pub const RAM_SIZE: usize = 144 * 1024;

pub const IRQ_USB: u32 = 8;
pub const IRQ_DMA1_CH1: u32 = 9;
pub const IRQ_DMA1_CH2_3: u32 = 10;
pub const IRQ_DMA1_CH4_7_DMA2: u32 = 11;
pub const IRQ_TIM2: u32 = 15;
pub const IRQ_TIM3_TIM4: u32 = 16;
pub const IRQ_TIM14: u32 = 19;
pub const IRQ_USART3_4_5_6: u32 = 29;

/// What the board does to a GPIO port from the outside: `mask` selects the pins it drives,
/// `levels` gives their level. Pins outside `mask` float (and follow the MCU's pull resistors).
#[derive(Clone, Copy, Default, Debug)]
pub struct PinDrive {
    pub mask: u16,
    pub levels: u16,
}

/// What a board callback can see of the chip: the time and the GPIO output state.
pub struct Io<'a> {
    pub now_ps: u64,
    pub gpio: &'a [Gpio; 4],
}

impl Io<'_> {
    /// Level the MCU drives on a pin; `None` when it is not driving it (input, analog,
    /// alternate function, or an open-drain output that is released).
    pub fn out(&self, port: usize, pin: u32) -> Option<bool> {
        self.gpio[port].driven(pin)
    }
    pub fn is_low(&self, port: usize, pin: u32) -> bool {
        self.out(port, pin) == Some(false)
    }
    pub fn is_high(&self, port: usize, pin: u32) -> bool {
        self.out(port, pin) == Some(true)
    }
}

pub const PORT_A: usize = 0;
pub const PORT_B: usize = 1;
pub const PORT_C: usize = 2;
pub const PORT_D: usize = 3;

/// Everything outside the chip. All methods have inert defaults.
pub trait Board {
    /// Frequency of the HSE crystal, if one is fitted. Without it HSERDY never sets.
    fn hse_hz(&self) -> Option<u32> {
        None
    }
    /// Called when the firmware reads a port's IDR.
    fn gpio_input(&mut self, _io: &Io, _port: usize) -> PinDrive {
        PinDrive::default()
    }
    /// Called after the firmware changed a port's output state or pin configuration.
    fn gpio_output(&mut self, _io: &Io, _port: usize) {}
    fn spi_tx(&mut self, _io: &Io, _spi: u8, _byte: u8) {}
    /// A byte has left the UART (called when its stop bit ends).
    fn uart_tx(&mut self, _io: &Io, _uart: u8, _byte: u8) {}
    /// (Repeated) start + address. Return true to acknowledge.
    fn i2c_start(&mut self, _io: &Io, _bus: u8, _addr7: u8, _read: bool) -> bool {
        false
    }
    fn i2c_write(&mut self, _io: &Io, _bus: u8, _byte: u8) -> bool {
        false
    }
    fn i2c_read(&mut self, _io: &Io, _bus: u8) -> u8 {
        0xFF
    }
    fn i2c_stop(&mut self, _io: &Io, _bus: u8) {}
    /// Voltage on an ADC input as a 12-bit code.
    fn adc_sample(&mut self, _io: &Io, _channel: u8) -> u16 {
        0
    }
    /// A timer channel was fed a sequence of compare values by DMA, one per timer period
    /// (how WS2812 LEDs are driven). `period` is ARR + 1.
    fn timer_dma_burst(&mut self, _io: &Io, _timer: u8, _channel: u8, _period: u32, _values: &[u32]) {}
    /// Time of the board's next own event, in picoseconds (`u64::MAX` for none).
    fn next_event_ps(&self) -> u64 {
        u64::MAX
    }
    /// Run the board's events that are due at `io.now_ps`.
    fn run_events(&mut self, _io: &Io) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogKind {
    /// Read of an address with no model behind it (returned 0).
    Read,
    /// Write to an address with no model behind it (ignored).
    Write,
    /// A modelled peripheral was asked for something the model does not do.
    Note,
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub kind: LogKind,
    pub addr: u32,
    pub pc: u32,
    pub value: u32,
    pub text: String,
}

impl fmt::Display for LogEntry {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.kind {
            LogKind::Read => write!(f, "unmodelled read  {:#010x} at pc {:#010x} {}", self.addr, self.pc, self.text),
            LogKind::Write => write!(f, "unmodelled write {:#010x} = {:#x} at pc {:#010x} {}", self.addr, self.value, self.pc, self.text),
            LogKind::Note => write!(f, "note: {} (pc {:#010x})", self.text, self.pc),
        }
    }
}

/// Things the firmware did that the model does not cover. Each distinct item is kept once.
#[derive(Default)]
pub struct Log {
    pub entries: Vec<LogEntry>,
    seen: BTreeSet<(u8, u32)>,
    seen_notes: BTreeSet<String>,
    /// Print entries to stderr as they are recorded.
    pub echo: bool,
}

impl Log {
    pub fn unmodelled(&mut self, addr: u32, pc: u32, write: bool, value: u32, text: &str) {
        if self.seen.insert((write as u8, addr)) {
            let e = LogEntry { kind: if write { LogKind::Write } else { LogKind::Read }, addr, pc, value, text: text.into() };
            if self.echo {
                eprintln!("[emu] {e}");
            }
            self.entries.push(e);
        }
    }
    pub fn note(&mut self, pc: u32, text: String) {
        if self.seen_notes.insert(text.clone()) {
            let e = LogEntry { kind: LogKind::Note, addr: 0, pc, value: 0, text };
            if self.echo {
                eprintln!("[emu] {e}");
            }
            self.entries.push(e);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetCause {
    PowerOn,
    Watchdog,
    Software,
}

pub struct Soc<B: Board> {
    pub board: B,
    pub flash: Vec<u8>,
    pub ram: Vec<u8>,
    /// Incremented whenever the firmware erases or programs flash.
    pub flash_writes: u64,

    cycles: u64,
    deadline: u64,
    pc: u32,
    clk_base_cycles: u64,
    clk_base_ps: u64,
    ps_per_cycle: u64,
    hclk_hz: u32,

    pub gpio: [Gpio; 4],
    pub rcc: [u32; 26],
    pub tim2: Timer,
    pub tim3: Timer,
    pub tim14: Timer,
    pub adc: Adc,
    pub dma: Dma,
    pub usart3: Usart,
    pub spi1: Spi,
    pub i2c1: I2c,
    pub iwdg: Iwdg,
    pub flash_ctl: FlashCtl,
    pub usb: Usb,
    pwr: [u32; 24],
    crs: [u32; 4],
    tim3_burst_done: u64,

    irq_levels: u32,
    pub log: Log,
    bus_fault: Option<(u32, bool)>,
    watchdog_bite: bool,
}

macro_rules! io {
    ($s:expr) => {
        Io { now_ps: $s.clk_base_ps + ($s.cycles - $s.clk_base_cycles) * $s.ps_per_cycle, gpio: &$s.gpio }
    };
}
pub(crate) use io;

impl<B: Board> Soc<B> {
    pub fn new(board: B) -> Self {
        let mut s = Soc {
            board,
            flash: vec![0xFF; FLASH_SIZE],
            ram: vec![0; RAM_SIZE],
            flash_writes: 0,
            cycles: 0,
            deadline: 0,
            pc: 0,
            clk_base_cycles: 0,
            clk_base_ps: 0,
            ps_per_cycle: 62_500,
            hclk_hz: 16_000_000,
            gpio: [Gpio::reset(0), Gpio::reset(1), Gpio::reset(2), Gpio::reset(3)],
            rcc: [0; 26],
            tim2: Timer::new(true),
            tim3: Timer::new(false),
            tim14: Timer::new(false),
            adc: Adc::default(),
            dma: Dma::default(),
            usart3: Usart::default(),
            spi1: Spi::default(),
            i2c1: I2c::default(),
            iwdg: Iwdg::default(),
            flash_ctl: FlashCtl::default(),
            usb: Usb::default(),
            pwr: [0; 24],
            crs: [0; 4],
            tim3_burst_done: u64::MAX,
            irq_levels: 0,
            log: Log::default(),
            bus_fault: None,
            watchdog_bite: false,
        };
        s.reset_peripherals(ResetCause::PowerOn);
        s
    }

    /// Put every peripheral back in its reset state. Memory and time are left alone.
    pub fn reset_peripherals(&mut self, cause: ResetCause) {
        let now = self.cycles;
        self.set_hclk(16_000_000);
        self.gpio = [Gpio::reset(0), Gpio::reset(1), Gpio::reset(2), Gpio::reset(3)];
        self.rcc = [0; 26];
        self.rcc[RCC_CR] = 0x0000_0500;
        self.rcc[RCC_AHBENR] = 0x0000_0100;
        self.rcc[RCC_PLLCFGR] = 0x0000_1000;
        self.rcc[RCC_CSR] = match cause {
            ResetCause::PowerOn => 1 << 27 | 1 << 26,
            ResetCause::Watchdog => 1 << 29 | 1 << 26,
            ResetCause::Software => 1 << 28 | 1 << 26,
        };
        self.tim2 = Timer::new(true);
        self.tim3 = Timer::new(false);
        self.tim14 = Timer::new(false);
        for t in [&mut self.tim2, &mut self.tim3, &mut self.tim14] {
            t.base = now;
        }
        self.adc = Adc::default();
        self.dma = Dma::default();
        self.usart3 = Usart::default();
        self.spi1 = Spi::default();
        self.i2c1 = I2c::default();
        self.iwdg = Iwdg::default();
        self.flash_ctl = FlashCtl::default();
        self.usb = Usb::default();
        self.pwr = [0; 24];
        self.pwr[0] = 0x208;
        self.crs = [0x0000_4000, 0x2022_BB7F, 0, 0];
        self.tim3_burst_done = u64::MAX;
        self.irq_levels = 0;
        self.bus_fault = None;
        self.watchdog_bite = false;
        for port in 0..4 {
            let io = io!(self);
            self.board.gpio_output(&io, port);
        }
    }

    // ------------------------------------------------------------------ time

    pub fn cycles(&self) -> u64 {
        self.cycles
    }

    /// Emulated time in picoseconds.
    pub fn now_ps(&self) -> u64 {
        self.clk_base_ps + (self.cycles - self.clk_base_cycles) * self.ps_per_cycle
    }

    /// CPU clock (HCLK) in Hz, as currently selected by the firmware through RCC.
    pub fn hclk_hz(&self) -> u32 {
        self.hclk_hz
    }

    /// First cycle count at which `now_ps() >= ps`.
    pub fn cycles_at_ps(&self, ps: u64) -> u64 {
        if ps == u64::MAX {
            return u64::MAX;
        }
        self.clk_base_cycles + ps.saturating_sub(self.clk_base_ps).div_ceil(self.ps_per_cycle)
    }

    pub(crate) fn cycles_for_ps(&self, ps: u64) -> u64 {
        ps.div_ceil(self.ps_per_cycle)
    }

    pub(crate) fn set_hclk(&mut self, hz: u32) {
        let hz = hz.max(1);
        if hz == self.hclk_hz && self.cycles != 0 {
            return;
        }
        self.clk_base_ps = self.now_ps();
        self.clk_base_cycles = self.cycles;
        self.hclk_hz = hz;
        self.ps_per_cycle = (1_000_000_000_000u64 / hz as u64).max(1);
        self.deadline = 0;
    }

    // ------------------------------------------------------------------ events

    fn next_event(&self) -> u64 {
        let mut t = self.tim2.next_update().min(self.tim3.next_update()).min(self.tim14.next_update());
        t = t.min(self.tim3_burst_done).min(self.adc.next_scan).min(self.usart3.shift_done);
        t = t.min(self.cycles_at_ps(self.iwdg.expiry_ps()));
        t.min(self.cycles_at_ps(self.board.next_event_ps()))
    }

    fn process_events(&mut self) {
        let now = self.cycles;
        self.tim2.sync(now);
        self.tim3.sync(now);
        self.tim14.sync(now);
        if now >= self.tim3_burst_done {
            self.tim3_burst_finish();
        }
        if now >= self.adc.next_scan {
            self.adc_scan();
        }
        if now >= self.usart3.shift_done {
            self.usart3_shift_done();
        }
        let now_ps = self.now_ps();
        if now_ps >= self.iwdg.expiry_ps() {
            self.watchdog_bite = true;
        }
        if now_ps >= self.board.next_event_ps() {
            let io = io!(self);
            self.board.run_events(&io);
        }
        self.update_irqs();
    }

    /// Recompute the interrupt lines from peripheral state.
    pub(crate) fn update_irqs(&mut self) {
        let mut l = 0u32;
        if self.tim2.irq() {
            l |= 1 << IRQ_TIM2;
        }
        if self.tim3.irq() {
            l |= 1 << IRQ_TIM3_TIM4;
        }
        if self.tim14.irq() {
            l |= 1 << IRQ_TIM14;
        }
        l |= self.dma.irq_lines();
        if self.usart3.irq() {
            l |= 1 << IRQ_USART3_4_5_6;
        }
        if l != self.irq_levels {
            self.irq_levels = l;
            self.deadline = 0;
        }
    }

    // ------------------------------------------------------------------ memory

    /// Copy an image into flash at an absolute address.
    pub fn load_flash(&mut self, addr: u32, data: &[u8]) {
        let off = (addr - FLASH_BASE) as usize;
        self.flash[off..off + data.len()].copy_from_slice(data);
    }

    pub fn ram_read32(&self, addr: u32) -> u32 {
        let o = (addr - RAM_BASE) as usize;
        u32::from_le_bytes(self.ram[o..o + 4].try_into().unwrap())
    }

    fn mem_read(&mut self, addr: u32, size: u32) -> u32 {
        let off = addr.wrapping_sub(RAM_BASE) as usize;
        if off + size as usize <= RAM_SIZE {
            return le_read(&self.ram, off, size);
        }
        // main flash, also visible at address 0 (boot from main flash)
        let off = if addr < FLASH_SIZE as u32 { addr as usize } else { addr.wrapping_sub(FLASH_BASE) as usize };
        if off + size as usize <= FLASH_SIZE {
            return le_read(&self.flash, off, size);
        }
        match addr >> 28 {
            4 | 5 => self.periph_read_sized(addr, size),
            1 if (0x1FFF_0000..0x1FFF_8000).contains(&addr) => self.sysmem_read(addr, size),
            _ => {
                self.bus_fault = Some((addr, false));
                self.deadline = 0;
                0
            }
        }
    }

    fn mem_write(&mut self, addr: u32, size: u32, v: u32) {
        let off = addr.wrapping_sub(RAM_BASE) as usize;
        if off + size as usize <= RAM_SIZE {
            self.ram[off..off + size as usize].copy_from_slice(&v.to_le_bytes()[..size as usize]);
            return;
        }
        match addr >> 28 {
            4 | 5 => self.periph_write_sized(addr, size, v),
            0 if addr.wrapping_sub(FLASH_BASE) < FLASH_SIZE as u32 => self.flash_program(addr, size, v),
            _ => {
                self.bus_fault = Some((addr, true));
                self.deadline = 0;
            }
        }
    }

    fn sysmem_read(&mut self, addr: u32, size: u32) -> u32 {
        // 96-bit unique ID, flash size in KB, package code; everything else reads erased
        const UID: [u8; 12] = *b"OPENLAB-EMU0";
        let mut v = 0;
        for i in 0..size {
            let a = addr + i;
            let b = match a {
                0x1FFF_7590..=0x1FFF_759B => UID[(a - 0x1FFF_7590) as usize],
                0x1FFF_75E0 => (FLASH_SIZE / 1024) as u8,
                0x1FFF_75E1 => ((FLASH_SIZE / 1024) >> 8) as u8,
                0x1FFF_7500..=0x1FFF_7503 => 0,
                _ => {
                    self.log.unmodelled(addr, self.pc, false, 0, "(system memory)");
                    0xFF
                }
            };
            v |= (b as u32) << (8 * i);
        }
        v
    }

    fn periph_read_sized(&mut self, addr: u32, size: u32) -> u32 {
        if (USB_BASE..USB_BASE + 0x400).contains(&addr) || (USB_PMA..USB_PMA + 0x800).contains(&addr) {
            return self.usb_read(addr, size);
        }
        let v = self.periph_read(addr & !3);
        if size == 4 {
            v
        } else {
            (v >> (8 * (addr & 3))) & if size == 1 { 0xFF } else { 0xFFFF }
        }
    }

    fn periph_write_sized(&mut self, addr: u32, size: u32, v: u32) {
        if (USB_BASE..USB_BASE + 0x400).contains(&addr) || (USB_PMA..USB_PMA + 0x800).contains(&addr) {
            self.usb_write(addr, size, v);
        } else if size == 4 {
            self.periph_write(addr, v);
        } else if addr & !3 == SPI1_BASE + 0x0C {
            self.spi1_write_dr(size, v);
        } else {
            // sub-word write to a word register: merge with the current value
            self.log.note(self.pc, format!("{size}-byte write to peripheral register {:#010x} handled as read-modify-write", addr & !3));
            let sh = 8 * (addr & 3);
            let mask = if size == 1 { 0xFFu32 } else { 0xFFFF };
            let old = self.periph_read(addr & !3);
            self.periph_write(addr & !3, old & !(mask << sh) | (v & mask) << sh);
        }
        self.update_irqs();
    }
}

fn le_read(mem: &[u8], off: usize, size: u32) -> u32 {
    match size {
        1 => mem[off] as u32,
        2 => u16::from_le_bytes([mem[off], mem[off + 1]]) as u32,
        _ => u32::from_le_bytes([mem[off], mem[off + 1], mem[off + 2], mem[off + 3]]),
    }
}

impl<B: Board> Bus for Soc<B> {
    #[inline(always)]
    fn read8(&mut self, addr: u32) -> u8 {
        let off = addr.wrapping_sub(RAM_BASE) as usize;
        if off < RAM_SIZE {
            return self.ram[off];
        }
        self.mem_read(addr, 1) as u8
    }
    #[inline(always)]
    fn read16(&mut self, addr: u32) -> u16 {
        let off = addr.wrapping_sub(RAM_BASE) as usize;
        if off < RAM_SIZE - 1 {
            return u16::from_le_bytes([self.ram[off], self.ram[off + 1]]);
        }
        self.mem_read(addr, 2) as u16
    }
    #[inline(always)]
    fn read32(&mut self, addr: u32) -> u32 {
        let off = addr.wrapping_sub(RAM_BASE) as usize;
        if off < RAM_SIZE - 3 {
            return u32::from_le_bytes([self.ram[off], self.ram[off + 1], self.ram[off + 2], self.ram[off + 3]]);
        }
        let off = addr.wrapping_sub(FLASH_BASE) as usize;
        if off < FLASH_SIZE - 3 {
            return u32::from_le_bytes([self.flash[off], self.flash[off + 1], self.flash[off + 2], self.flash[off + 3]]);
        }
        self.mem_read(addr, 4)
    }
    #[inline(always)]
    fn write8(&mut self, addr: u32, v: u8) {
        let off = addr.wrapping_sub(RAM_BASE) as usize;
        if off < RAM_SIZE {
            self.ram[off] = v;
            return;
        }
        self.mem_write(addr, 1, v as u32)
    }
    #[inline(always)]
    fn write16(&mut self, addr: u32, v: u16) {
        let off = addr.wrapping_sub(RAM_BASE) as usize;
        if off < RAM_SIZE - 1 {
            self.ram[off..off + 2].copy_from_slice(&v.to_le_bytes());
            return;
        }
        self.mem_write(addr, 2, v as u32)
    }
    #[inline(always)]
    fn write32(&mut self, addr: u32, v: u32) {
        let off = addr.wrapping_sub(RAM_BASE) as usize;
        if off < RAM_SIZE - 3 {
            self.ram[off..off + 4].copy_from_slice(&v.to_le_bytes());
            return;
        }
        self.mem_write(addr, 4, v)
    }
    #[inline(always)]
    fn fetch16(&mut self, addr: u32) -> u16 {
        let off = addr.wrapping_sub(FLASH_BASE) as usize;
        if off < FLASH_SIZE - 1 {
            return u16::from_le_bytes([self.flash[off], self.flash[off + 1]]);
        }
        self.mem_read(addr, 2) as u16
    }
    #[inline(always)]
    fn cycles(&self) -> u64 {
        self.cycles
    }
    #[inline(always)]
    fn add_cycles(&mut self, n: u32) {
        self.cycles += n as u64;
    }
    #[inline(always)]
    fn deadline(&self) -> u64 {
        self.deadline
    }
    fn request_break(&mut self) {
        self.deadline = 0;
    }
    #[inline(always)]
    fn set_pc(&mut self, pc: u32) {
        self.pc = pc;
    }
    fn ppb_unknown(&mut self, addr: u32, write: bool) {
        self.log.unmodelled(addr, self.pc, write, 0, "(system control space)");
    }
}

/// Why the machine stopped. It stays stopped until [`Machine::reset`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The firmware requested a system reset. `handoff` is true when it left the magic word
    /// at the bottom of RAM that sends Arturia's bootloader into update mode: the firmware
    /// gave up. `exception` is the exception that was active (0 = thread mode, 3 = HardFault).
    ResetRequest { pc: u32, exception: u32, handoff: bool, fault: Option<armv6m::Fault> },
    /// The independent watchdog was not fed in time.
    Watchdog { pc: u32, timeout_ms: u32 },
    /// A fault inside the HardFault handler: the core cannot continue.
    Lockup { pc: u32, kind: FaultKind },
    Breakpoint { pc: u32 },
}

impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Stop::ResetRequest { pc, exception, handoff, fault } => {
                if *handoff {
                    write!(f, "FIRMWARE GAVE UP: handed over to the updater (0xDEADBEEF + system reset) at pc {pc:#010x}")?;
                } else {
                    write!(f, "firmware requested a system reset at pc {pc:#010x}")?;
                }
                match exception {
                    0 => write!(f, ", from thread mode")?,
                    3 => write!(f, ", from the HardFault handler")?,
                    n => write!(f, ", from exception {n} (IRQ {})", *n as i32 - 16)?,
                }
                if let Some(fl) = fault {
                    write!(f, "; last fault: {:x?} at pc {:#010x}", fl.kind, fl.pc)?;
                }
                Ok(())
            }
            Stop::Watchdog { pc, timeout_ms } => write!(f, "WATCHDOG STARVED: IWDG not fed for {timeout_ms} ms, pc {pc:#010x}"),
            Stop::Lockup { pc, kind } => write!(f, "CORE LOCKUP: {kind:x?} at pc {pc:#010x}"),
            Stop::Breakpoint { pc } => write!(f, "BKPT at pc {pc:#010x}"),
        }
    }
}

pub const BOOT_MAGIC_ADDR: u32 = 0x2000_0000;
pub const BOOT_MAGIC: u32 = 0xDEAD_BEEF;

/// CPU core + chip, and the loop that runs them.
pub struct Machine<B: Board> {
    pub cpu: Cpu,
    pub soc: Soc<B>,
    pub stop: Option<Stop>,
    vector_table: u32,
    /// Resets performed since power-on (watchdog or requested), for diagnostics.
    pub resets: u32,
}

impl<B: Board> Machine<B> {
    pub fn new(board: B) -> Self {
        let mut cpu = Cpu::new();
        cpu.systick_ref_div = 8;
        Machine { cpu, soc: Soc::new(board), stop: None, vector_table: FLASH_BASE, resets: 0 }
    }

    /// Reset and start from the vector table at `vector_table`: SP from its first word, PC
    /// from the second, exactly as a boot loader jumping to an application would.
    pub fn boot(&mut self, vector_table: u32) {
        self.vector_table = vector_table;
        self.soc.ram.fill(0);
        self.resets = 0;
        self.restart(ResetCause::PowerOn);
    }

    /// Reset the chip the way the hardware would for `cause`. RAM contents survive.
    pub fn restart(&mut self, cause: ResetCause) {
        if cause != ResetCause::PowerOn {
            self.resets += 1;
        }
        self.soc.reset_peripherals(cause);
        self.cpu.reset_from_table(&mut self.soc, self.vector_table);
        self.stop = None;
        if let Some(Halt::Lockup { pc, kind }) = self.cpu.halt {
            self.stop = Some(Stop::Lockup { pc, kind });
        }
    }

    pub fn now_ps(&self) -> u64 {
        self.soc.now_ps()
    }

    /// Run for `us` microseconds of emulated time (or until the machine stops).
    pub fn run_us(&mut self, us: u64) {
        let target = self.soc.now_ps() + us * 1_000_000;
        self.run_until_ps(target);
    }

    pub fn run_until_ps(&mut self, target_ps: u64) {
        while self.stop.is_none() && self.soc.now_ps() < target_ps {
            self.soc.process_events();
            if self.soc.watchdog_bite {
                self.stop = Some(Stop::Watchdog { pc: self.cpu.r[15], timeout_ms: self.soc.iwdg.timeout_ms() });
                break;
            }
            self.cpu.set_irq_levels(self.soc.irq_levels);
            let now = self.soc.cycles;
            if now >= self.cpu.systick_next() {
                self.cpu.systick_sync(now);
            }
            let target = self.soc.cycles_at_ps(target_ps);
            self.soc.deadline = target.min(self.soc.next_event()).min(self.cpu.systick_next());
            self.cpu.run(&mut self.soc);
            if let Some((addr, _write)) = self.soc.bus_fault.take() {
                let pc = self.soc.pc;
                self.soc.log.note(pc, format!("bus fault: access to unmapped address {addr:#010x}"));
                self.cpu.bus_fault(&mut self.soc, pc, addr);
            }
            if let Some(h) = self.cpu.halt {
                self.stop = Some(match h {
                    Halt::ResetRequest { pc, exception } => Stop::ResetRequest {
                        pc,
                        exception,
                        handoff: self.soc.ram_read32(BOOT_MAGIC_ADDR) == BOOT_MAGIC,
                        fault: if exception == 3 { self.cpu.last_fault } else { None },
                    },
                    Halt::Lockup { pc, kind } => Stop::Lockup { pc, kind },
                    Halt::Bkpt { pc } => Stop::Breakpoint { pc },
                });
            }
        }
    }
}
