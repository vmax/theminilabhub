//! Peripheral register models. Register state lives in small plain structs; behaviour that
//! needs more than one peripheral (ADC -> DMA -> RAM, timer -> DMA -> board) is implemented
//! on [`Soc`].

use crate::{io, Board, Io, PinDrive, ResetCause, Soc, FLASH_BASE, FLASH_PAGE, FLASH_SIZE};

pub const TIM2_BASE: u32 = 0x4000_0000;
pub const TIM3_BASE: u32 = 0x4000_0400;
pub const TIM14_BASE: u32 = 0x4000_2000;
pub const IWDG_BASE: u32 = 0x4000_3000;
pub const USART3_BASE: u32 = 0x4000_4800;
pub const I2C1_BASE: u32 = 0x4000_5400;
pub const USB_BASE: u32 = 0x4000_5C00;
pub const CRS_BASE: u32 = 0x4000_6C00;
pub const PWR_BASE: u32 = 0x4000_7000;
pub const USB_PMA: u32 = 0x4000_9800;
pub const ADC1_BASE: u32 = 0x4001_2400;
pub const SPI1_BASE: u32 = 0x4001_3000;
pub const DMA1_BASE: u32 = 0x4002_0000;
pub const DMA2_BASE: u32 = 0x4002_0400;
pub const DMAMUX_BASE: u32 = 0x4002_0800;
pub const RCC_BASE: u32 = 0x4002_1000;
pub const FLASH_R_BASE: u32 = 0x4002_2000;
pub const GPIOA_BASE: u32 = 0x5000_0000;

// RCC register indices (offset / 4)
pub const RCC_CR: usize = 0;
pub const RCC_CFGR: usize = 2;
pub const RCC_PLLCFGR: usize = 3;
pub const RCC_AHBRSTR: usize = 10;
pub const RCC_APBRSTR1: usize = 11;
pub const RCC_APBRSTR2: usize = 12;
pub const RCC_IOPENR: usize = 13;
pub const RCC_AHBENR: usize = 14;
pub const RCC_APBENR1: usize = 15;
pub const RCC_APBENR2: usize = 16;
pub const RCC_CSR: usize = 24;

/// DMAMUX request lines.
pub const DMAREQ_ADC1: u32 = 5;
pub const DMAREQ_TIM3_CH1: u32 = 32;

// ============================================================================ GPIO

#[derive(Clone, Debug)]
pub struct Gpio {
    pub moder: u32,
    pub otyper: u32,
    pub ospeedr: u32,
    pub pupdr: u32,
    pub odr: u32,
    pub lckr: u32,
    pub afr: [u32; 2],
}

impl Gpio {
    pub fn reset(port: usize) -> Self {
        let a = port == 0;
        Gpio {
            moder: if a { 0xEBFF_FFFF } else { 0xFFFF_FFFF },
            otyper: 0,
            ospeedr: if a { 0x0C00_0000 } else { 0 },
            pupdr: if a { 0x2400_0000 } else { 0 },
            odr: 0,
            lckr: 0,
            afr: [0; 2],
        }
    }

    /// 0 input, 1 output, 2 alternate function, 3 analog.
    pub fn mode(&self, pin: u32) -> u32 {
        self.moder >> (2 * pin) & 3
    }

    /// Level the MCU drives, or `None` when it does not drive the pin.
    pub fn driven(&self, pin: u32) -> Option<bool> {
        if self.mode(pin) != 1 {
            return None;
        }
        if self.odr >> pin & 1 == 0 {
            Some(false)
        } else if self.otyper >> pin & 1 != 0 {
            None
        } else {
            Some(true)
        }
    }

    /// What the input data register reads, given what the board drives.
    pub fn idr(&self, ext: PinDrive) -> u32 {
        let mut v = 0;
        for pin in 0..16 {
            let level = match self.mode(pin) {
                3 => false,
                _ => match self.driven(pin) {
                    Some(l) => l,
                    None if ext.mask >> pin & 1 != 0 => ext.levels >> pin & 1 != 0,
                    None => self.pupdr >> (2 * pin) & 3 == 1,
                },
            };
            v |= (level as u32) << pin;
        }
        v
    }
}

// ============================================================================ timers

/// General-purpose timer as an up-counter with prescaler, auto-reload and update event.
/// Capture/compare outputs are not simulated; compare values are only stored (and can be
/// fed by DMA, see `Soc::tim3_burst_*`).
#[derive(Clone, Debug)]
pub struct Timer {
    pub cr1: u32,
    pub cr2: u32,
    pub smcr: u32,
    pub dier: u32,
    pub sr: u32,
    pub ccmr: [u32; 2],
    pub ccer: u32,
    pub psc: u32,
    pub psc_active: u32,
    pub arr: u32,
    pub ccr: [u32; 4],
    pub misc: [u32; 8],
    pub cnt: u32,
    /// Cycle count at which `cnt` was exact.
    pub base: u64,
    max: u32,
}

impl Timer {
    pub fn new(is_32bit: bool) -> Self {
        let max = if is_32bit { u32::MAX } else { 0xFFFF };
        Timer { cr1: 0, cr2: 0, smcr: 0, dier: 0, sr: 0, ccmr: [0; 2], ccer: 0, psc: 0, psc_active: 0, arr: max, ccr: [0; 4], misc: [0; 8], cnt: 0, base: 0, max }
    }

    pub fn running(&self) -> bool {
        self.cr1 & 1 != 0
    }

    /// Bring the counter up to date.
    pub fn sync(&mut self, now: u64) {
        if !self.running() {
            self.base = now;
            return;
        }
        let div = self.psc_active as u64 + 1;
        let ticks = (now - self.base) / div;
        if ticks == 0 {
            return;
        }
        self.base += ticks * div;
        let period = self.arr as u64 + 1;
        let total = self.cnt as u64 + ticks;
        if self.arr == 0 {
            self.cnt = 0;
        } else if total >= period {
            self.cnt = (total % period) as u32;
            self.sr |= 1;
            self.psc_active = self.psc;
        } else {
            self.cnt = total as u32;
        }
    }

    /// Cycle of the next update event that matters (one that raises an interrupt).
    /// Valid right after `sync`.
    pub fn next_update(&self) -> u64 {
        if self.running() && self.dier & 1 != 0 && self.arr != 0 {
            self.base + (self.arr as u64 + 1 - self.cnt as u64) * (self.psc_active as u64 + 1)
        } else {
            u64::MAX
        }
    }

    pub fn irq(&self) -> bool {
        self.sr & self.dier & 0xFF != 0
    }

    pub fn period_cycles(&self) -> u64 {
        (self.arr as u64 + 1) * (self.psc_active as u64 + 1)
    }

    pub fn read(&mut self, off: u32, now: u64) -> Option<u32> {
        self.sync(now);
        Some(match off {
            0x00 => self.cr1,
            0x04 => self.cr2,
            0x08 => self.smcr,
            0x0C => self.dier,
            0x10 => self.sr,
            0x14 => 0,
            0x18 => self.ccmr[0],
            0x1C => self.ccmr[1],
            0x20 => self.ccer,
            0x24 => self.cnt,
            0x28 => self.psc,
            0x2C => self.arr,
            0x34..=0x40 => self.ccr[(off as usize - 0x34) / 4],
            0x30 | 0x44..=0x50 => self.misc[(off as usize - 0x30) / 4 % 8],
            _ => return None,
        })
    }

    /// Returns `None` for an unknown register, `Some(note)` otherwise, where `note` flags a
    /// feature the model does not implement.
    pub fn write(&mut self, off: u32, v: u32, now: u64) -> Option<Option<&'static str>> {
        self.sync(now);
        let mut note = None;
        match off {
            0x00 => {
                if v & 0x78 != 0 {
                    note = Some("timer CR1: one-pulse / down / centre-aligned counting is not modelled");
                }
                if v & 1 != 0 && self.cr1 & 1 == 0 {
                    self.base = now;
                }
                self.cr1 = v & 0x3FF;
            }
            0x04 => self.cr2 = v,
            0x08 => {
                self.smcr = v;
                if v != 0 {
                    note = Some("timer SMCR: slave mode is not modelled");
                }
            }
            0x0C => {
                self.dier = v;
                if v & 0x1E != 0 {
                    note = Some("timer DIER: capture/compare interrupts are not modelled");
                }
            }
            0x10 => self.sr &= v,
            0x14 => {
                if v & 1 != 0 {
                    self.cnt = 0;
                    self.psc_active = self.psc;
                    self.base = now;
                    if self.cr1 & 4 == 0 {
                        self.sr |= 1;
                    }
                }
            }
            0x18 => self.ccmr[0] = v,
            0x1C => self.ccmr[1] = v,
            0x20 => self.ccer = v,
            0x24 => {
                self.cnt = v & self.max;
                self.base = now;
            }
            0x28 => self.psc = v & 0xFFFF,
            0x2C => self.arr = v & self.max,
            0x34..=0x40 => self.ccr[(off as usize - 0x34) / 4] = v & self.max,
            0x30 | 0x44..=0x50 => self.misc[(off as usize - 0x30) / 4 % 8] = v,
            _ => return None,
        }
        Some(note)
    }
}

// ============================================================================ ADC / DMA

#[derive(Clone, Debug)]
pub struct Adc {
    pub isr: u32,
    pub ier: u32,
    pub cr: u32,
    pub cfgr1: u32,
    pub cfgr2: u32,
    pub smpr: u32,
    pub chselr: u32,
    pub dr: u32,
    pub misc: [u32; 5],
    pub next_scan: u64,
    pub scans: u64,
}

impl Default for Adc {
    fn default() -> Self {
        Adc { isr: 0, ier: 0, cr: 0, cfgr1: 0, cfgr2: 0, smpr: 0, chselr: 0, dr: 0, misc: [0; 5], next_scan: u64::MAX, scans: 0 }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DmaCh {
    pub ccr: u32,
    pub cndtr: u32,
    pub reload: u32,
    pub cpar: u32,
    pub cmar: u32,
    pub pos: u32,
}

/// DMA1 (channels 1-7 = index 0-6) and DMA2 (channels 1-5 = index 7-11) with their DMAMUX.
#[derive(Clone, Debug, Default)]
pub struct Dma {
    pub ch: [DmaCh; 12],
    pub isr: [u32; 2],
    pub mux: [u32; 12],
    pub mux_misc: [u32; 8],
}

impl Dma {
    /// Enabled channel routed to a request line.
    pub fn find(&self, req: u32) -> Option<usize> {
        (0..12).find(|&i| self.mux[i] & 0x7F == req && self.ch[i].ccr & 1 != 0)
    }

    fn flag(&mut self, idx: usize, bits: u32) {
        let (ctl, n) = if idx < 7 { (0, idx) } else { (1, idx - 7) };
        self.isr[ctl] |= bits << (4 * n);
    }

    pub fn irq_lines(&self) -> u32 {
        let mut l = 0;
        for i in 0..12 {
            let (ctl, n) = if i < 7 { (0, i) } else { (1, i - 7) };
            let flags = self.isr[ctl] >> (4 * n) & 0xE;
            // TCIF/HTIF/TEIF (bits 1..3 of the nibble) against TCIE/HTIE/TEIE (CCR bits 1..3)
            if flags & self.ch[i].ccr & 0xE != 0 {
                l |= 1 << match i {
                    0 => crate::IRQ_DMA1_CH1,
                    1 | 2 => crate::IRQ_DMA1_CH2_3,
                    _ => crate::IRQ_DMA1_CH4_7_DMA2,
                };
            }
        }
        l
    }
}

// ============================================================================ USART / SPI / I2C

#[derive(Clone, Debug)]
pub struct Usart {
    pub cr1: u32,
    pub cr2: u32,
    pub cr3: u32,
    pub brr: u32,
    pub presc: u32,
    pub isr: u32,
    shift: Option<u8>,
    tdr: Option<u8>,
    pub shift_done: u64,
}

impl Default for Usart {
    fn default() -> Self {
        Usart { cr1: 0, cr2: 0, cr3: 0, brr: 0, presc: 0, isr: 0xC0, shift: None, tdr: None, shift_done: u64::MAX }
    }
}

impl Usart {
    pub fn irq(&self) -> bool {
        self.cr1 & 1 != 0 && self.cr1 & self.isr & 0xC0 != 0
    }
    /// One character on the wire in CPU cycles: start + data + stop bits.
    fn frame_cycles(&self) -> u64 {
        let bits = 10 + (self.cr1 >> 12 & 1) as u64 + (self.cr1 >> 10 & 1) as u64;
        (self.brr.max(1) as u64) * bits
    }
}

#[derive(Clone, Debug)]
pub struct Spi {
    pub cr1: u32,
    pub cr2: u32,
    pub misc: [u32; 5],
    busy_until: u64,
}

impl Default for Spi {
    fn default() -> Self {
        Spi { cr1: 0, cr2: 0x0700, misc: [0; 5], busy_until: 0 }
    }
}

impl Spi {
    fn byte_cycles(&self) -> u64 {
        8 * (2u64 << (self.cr1 >> 3 & 7))
    }
    fn sr(&self, now: u64) -> u32 {
        // 4-byte transmit FIFO: TXE while at most half full, BSY until the last bit is out
        let queued = self.busy_until.saturating_sub(now).div_ceil(self.byte_cycles());
        (if queued <= 2 { 2 } else { 0 }) | (if queued > 0 { 0x80 } else { 0 })
    }
}

#[derive(Clone, Debug, Default)]
pub struct I2c {
    pub cr1: u32,
    pub cr2: u32,
    pub timingr: u32,
    pub misc: [u32; 4],
    isr: u32,
    rxdr: u8,
    remaining: u32,
    autoend: bool,
    active: bool,
    last_event: u64,
    /// Flags that become visible at a later cycle: (cycle, set mask, transaction ends).
    pending: Vec<(u64, u32, bool)>,
}

impl I2c {
    const TXE: u32 = 1;
    const TXIS: u32 = 2;
    const RXNE: u32 = 4;
    const NACKF: u32 = 1 << 4;
    const STOPF: u32 = 1 << 5;
    const TC: u32 = 1 << 6;
    const BUSY: u32 = 1 << 15;

    /// Nine SCL periods as programmed in TIMINGR.
    fn byte_cycles(&self) -> u64 {
        let t = self.timingr;
        let presc = (t >> 28) as u64 + 1;
        9 * presc * ((t & 0xFF) as u64 + 1 + (t >> 8 & 0xFF) as u64 + 1 + 4)
    }

    fn sync(&mut self, now: u64) {
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].0 <= now {
                let (_, flags, ends) = self.pending.remove(i);
                self.isr |= flags;
                if ends {
                    self.active = false;
                }
            } else {
                i += 1;
            }
        }
    }

    fn isr(&mut self, now: u64) -> u32 {
        self.sync(now);
        self.isr | Self::TXE | if self.active { Self::BUSY } else { 0 }
    }
}

// ============================================================================ IWDG / FLASH / USB

#[derive(Clone, Debug)]
pub struct Iwdg {
    pub started: bool,
    unlocked: bool,
    pub pr: u32,
    pub rlr: u32,
    last_reload_ps: u64,
    pub reloads: u64,
}

impl Default for Iwdg {
    fn default() -> Self {
        Iwdg { started: false, unlocked: false, pr: 0, rlr: 0xFFF, last_reload_ps: 0, reloads: 0 }
    }
}

impl Iwdg {
    /// LSI is 32 kHz; the prescaler divides by 4 << PR.
    fn timeout_ps(&self) -> u64 {
        (self.rlr as u64 + 1) * (4u64 << self.pr.min(6)) * 31_250_000
    }
    pub fn timeout_ms(&self) -> u32 {
        (self.timeout_ps() / 1_000_000_000) as u32
    }
    pub fn expiry_ps(&self) -> u64 {
        if self.started { self.last_reload_ps + self.timeout_ps() } else { u64::MAX }
    }
}

#[derive(Clone, Debug)]
pub struct FlashCtl {
    pub acr: u32,
    pub sr: u32,
    pub cr: u32,
    key_step: u8,
    busy_until: u64,
    half_word_pending: bool,
}

impl Default for FlashCtl {
    fn default() -> Self {
        FlashCtl { acr: 0x0004_0600, sr: 0, cr: 0xC000_0000, key_step: 0, busy_until: 0, half_word_pending: false }
    }
}

/// Typical page erase and double-word programming times from the STM32G0B1 data sheet.
const FLASH_ERASE_PS: u64 = 22_000_000_000;
const FLASH_PROG_PS: u64 = 85_000_000;

/// USB device controller: registers and packet memory are plain storage and nothing is ever
/// received, which is what the firmware sees with no host on the cable.
#[derive(Clone, Debug)]
pub struct Usb {
    pub regs: [u8; 0x60],
    pub pma: Vec<u8>,
}

impl Default for Usb {
    fn default() -> Self {
        let mut regs = [0u8; 0x60];
        regs[0x40] = 0x03; // CNTR: PDWN | FRES
        Usb { regs, pma: vec![0; 0x800] }
    }
}

// ============================================================================ behaviour

impl<B: Board> Soc<B> {
    fn clock_check(&mut self, name: &'static str, reg: usize, bit: u32) {
        if self.rcc[reg] >> bit & 1 == 0 {
            self.log.note(self.pc, format!("{name} accessed while its clock is disabled in RCC"));
        }
    }

    pub(crate) fn periph_read(&mut self, addr: u32) -> u32 {
        let off = addr & 0x3FF;
        let now = self.cycles;
        let r = match addr & !0x3FF {
            TIM2_BASE => {
                self.clock_check("TIM2", RCC_APBENR1, 0);
                self.tim2.read(off, now)
            }
            TIM3_BASE => {
                self.clock_check("TIM3", RCC_APBENR1, 1);
                self.tim3.read(off, now)
            }
            TIM14_BASE => {
                self.clock_check("TIM14", RCC_APBENR2, 15);
                self.tim14.read(off, now)
            }
            IWDG_BASE => match off {
                0x04 => Some(self.iwdg.pr),
                0x08 => Some(self.iwdg.rlr),
                0x0C => Some(0),
                0x10 => Some(0xFFF),
                _ => None,
            },
            USART3_BASE => {
                self.clock_check("USART3", RCC_APBENR1, 18);
                match off {
                    0x00 => Some(self.usart3.cr1),
                    0x04 => Some(self.usart3.cr2),
                    0x08 => Some(self.usart3.cr3),
                    0x0C => Some(self.usart3.brr),
                    0x1C => Some(self.usart3.isr),
                    0x2C => Some(self.usart3.presc),
                    _ => None,
                }
            }
            I2C1_BASE => {
                self.clock_check("I2C1", RCC_APBENR1, 21);
                self.i2c1_read(off)
            }
            CRS_BASE => {
                self.clock_check("CRS", RCC_APBENR1, 16);
                (off < 0x10).then(|| self.crs[off as usize / 4])
            }
            PWR_BASE => {
                self.clock_check("PWR", RCC_APBENR1, 28);
                (off < 0x60).then(|| self.pwr[off as usize / 4])
            }
            ADC1_BASE => {
                self.clock_check("ADC", RCC_APBENR2, 20);
                self.adc_read(off)
            }
            SPI1_BASE => {
                self.clock_check("SPI1", RCC_APBENR2, 12);
                match off {
                    0x00 => Some(self.spi1.cr1),
                    0x04 => Some(self.spi1.cr2),
                    0x08 => Some(self.spi1.sr(now)),
                    0x0C => Some(0),
                    0x10..=0x20 => Some(self.spi1.misc[(off as usize - 0x10) / 4]),
                    _ => None,
                }
            }
            DMA1_BASE | DMA2_BASE => {
                let second = addr & !0x3FF == DMA2_BASE;
                self.clock_check(if second { "DMA2" } else { "DMA1" }, RCC_AHBENR, second as u32);
                self.dma_read(second, off)
            }
            DMAMUX_BASE => {
                self.clock_check("DMAMUX", RCC_AHBENR, 0);
                match off {
                    0x00..=0x2C => Some(self.dma.mux[off as usize / 4]),
                    0x80 | 0x84 => Some(0),
                    0x100..=0x10C | 0x140 | 0x144 => Some(self.dma.mux_misc[(off as usize & 0x1C) / 4]),
                    _ => None,
                }
            }
            RCC_BASE => (off < 0x64 && off != 0x10).then(|| self.rcc[off as usize / 4]),
            FLASH_R_BASE => match off {
                0x00 => Some(self.flash_ctl.acr),
                0x10 => {
                    let busy = now < self.flash_ctl.busy_until;
                    if !busy && self.flash_ctl.cr & 1 << 16 != 0 {
                        self.flash_ctl.cr &= !(1 << 16);
                    }
                    Some(self.flash_ctl.sr | if busy { 1 << 16 | 1 << 18 } else { 0 })
                }
                0x14 => Some(self.flash_ctl.cr),
                0x18 | 0x1C => Some(0),
                _ => None,
            },
            a if (GPIOA_BASE..GPIOA_BASE + 0x1000).contains(&a) => {
                let port = ((a - GPIOA_BASE) >> 10) as usize;
                self.clock_check(["GPIOA", "GPIOB", "GPIOC", "GPIOD"][port], RCC_IOPENR, port as u32);
                let ext = if off == 0x10 {
                    let io = io!(self);
                    self.board.gpio_input(&io, port)
                } else {
                    PinDrive::default()
                };
                let g = &self.gpio[port];
                match off {
                    0x00 => Some(g.moder),
                    0x04 => Some(g.otyper),
                    0x08 => Some(g.ospeedr),
                    0x0C => Some(g.pupdr),
                    0x10 => Some(g.idr(ext)),
                    0x14 => Some(g.odr),
                    0x18 | 0x28 => Some(0),
                    0x1C => Some(g.lckr),
                    0x20 => Some(g.afr[0]),
                    0x24 => Some(g.afr[1]),
                    _ => None,
                }
            }
            _ => None,
        };
        match r {
            Some(v) => v,
            None => {
                self.log.unmodelled(addr, self.pc, false, 0, "");
                0
            }
        }
    }

    pub(crate) fn periph_write(&mut self, addr: u32, v: u32) {
        let off = addr & 0x3FF;
        let now = self.cycles;
        let pc = self.pc;
        let ok = match addr & !0x3FF {
            TIM2_BASE | TIM3_BASE | TIM14_BASE => {
                let (t, name, reg, bit) = match addr & !0x3FF {
                    TIM2_BASE => (&mut self.tim2, "TIM2", RCC_APBENR1, 0),
                    TIM3_BASE => (&mut self.tim3, "TIM3", RCC_APBENR1, 1),
                    _ => (&mut self.tim14, "TIM14", RCC_APBENR2, 15),
                };
                let r = t.write(off, v, now);
                if let Some(Some(note)) = r {
                    self.log.note(pc, format!("{name}: {note}"));
                }
                self.clock_check(name, reg, bit);
                if addr & !0x3FF == TIM3_BASE {
                    self.tim3_burst_check();
                }
                self.deadline = 0;
                r.is_some()
            }
            IWDG_BASE => match off {
                0x00 => {
                    match v & 0xFFFF {
                        0xCCCC => {
                            self.iwdg.started = true;
                            self.iwdg.last_reload_ps = self.now_ps();
                        }
                        0x5555 => self.iwdg.unlocked = true,
                        0xAAAA => {
                            self.iwdg.last_reload_ps = self.now_ps();
                            self.iwdg.reloads += 1;
                            self.iwdg.unlocked = false;
                        }
                        _ => self.iwdg.unlocked = false,
                    }
                    self.deadline = 0;
                    true
                }
                0x04 | 0x08 => {
                    if self.iwdg.unlocked {
                        if off == 4 { self.iwdg.pr = v & 7 } else { self.iwdg.rlr = v & 0xFFF }
                    } else {
                        self.log.note(pc, "IWDG PR/RLR written while write-protected (ignored)".into());
                    }
                    self.deadline = 0;
                    true
                }
                _ => false,
            },
            USART3_BASE => {
                self.clock_check("USART3", RCC_APBENR1, 18);
                self.usart3_write(off, v)
            }
            I2C1_BASE => {
                self.clock_check("I2C1", RCC_APBENR1, 21);
                self.i2c1_write(off, v)
            }
            CRS_BASE => {
                self.clock_check("CRS", RCC_APBENR1, 16);
                if off < 0x10 {
                    self.crs[off as usize / 4] = v;
                }
                off < 0x10
            }
            PWR_BASE => {
                self.clock_check("PWR", RCC_APBENR1, 28);
                if off < 0x60 {
                    self.pwr[off as usize / 4] = v;
                }
                off < 0x60
            }
            ADC1_BASE => {
                self.clock_check("ADC", RCC_APBENR2, 20);
                self.adc_write(off, v)
            }
            SPI1_BASE => {
                self.clock_check("SPI1", RCC_APBENR2, 12);
                match off {
                    0x00 => {
                        self.spi1.cr1 = v;
                        if v & 1 << 2 == 0 && v & 1 << 6 != 0 {
                            self.log.note(pc, "SPI1 enabled in slave mode: not modelled".into());
                        }
                        true
                    }
                    0x04 => {
                        self.spi1.cr2 = v;
                        if v & 0xE7 != 0 {
                            self.log.note(pc, "SPI1 interrupts / DMA requests are not modelled".into());
                        }
                        true
                    }
                    0x08 => true,
                    0x0C => {
                        self.spi1_write_dr(4, v);
                        true
                    }
                    0x10..=0x20 => {
                        self.spi1.misc[(off as usize - 0x10) / 4] = v;
                        true
                    }
                    _ => false,
                }
            }
            DMA1_BASE | DMA2_BASE => {
                let second = addr & !0x3FF == DMA2_BASE;
                self.clock_check(if second { "DMA2" } else { "DMA1" }, RCC_AHBENR, second as u32);
                self.dma_write(second, off, v)
            }
            DMAMUX_BASE => {
                self.clock_check("DMAMUX", RCC_AHBENR, 0);
                match off {
                    0x00..=0x2C => {
                        self.dma.mux[off as usize / 4] = v;
                        if v & !0x7F != 0 {
                            self.log.note(pc, "DMAMUX synchronisation / event generation is not modelled".into());
                        }
                        self.tim3_burst_check();
                        true
                    }
                    0x84 => true,
                    0x100..=0x10C | 0x144 => {
                        self.dma.mux_misc[(off as usize & 0x1C) / 4] = v;
                        true
                    }
                    _ => false,
                }
            }
            RCC_BASE => self.rcc_write(off, v),
            FLASH_R_BASE => self.flash_ctl_write(off, v),
            a if (GPIOA_BASE..GPIOA_BASE + 0x1000).contains(&a) => {
                let port = ((a - GPIOA_BASE) >> 10) as usize;
                self.clock_check(["GPIOA", "GPIOB", "GPIOC", "GPIOD"][port], RCC_IOPENR, port as u32);
                let g = &mut self.gpio[port];
                let ok = match off {
                    0x00 => {
                        g.moder = v;
                        true
                    }
                    0x04 => {
                        g.otyper = v & 0xFFFF;
                        true
                    }
                    0x08 => {
                        g.ospeedr = v;
                        true
                    }
                    0x0C => {
                        g.pupdr = v;
                        true
                    }
                    0x14 => {
                        g.odr = v & 0xFFFF;
                        true
                    }
                    0x18 => {
                        g.odr = (g.odr | v & 0xFFFF) & !(v >> 16);
                        true
                    }
                    0x1C => {
                        g.lckr = v;
                        true
                    }
                    0x20 => {
                        g.afr[0] = v;
                        true
                    }
                    0x24 => {
                        g.afr[1] = v;
                        true
                    }
                    0x28 => {
                        g.odr &= !(v & 0xFFFF);
                        true
                    }
                    _ => false,
                };
                if ok {
                    let io = io!(self);
                    self.board.gpio_output(&io, port);
                    // the board may have scheduled something in response to a pin change
                    self.deadline = 0;
                }
                ok
            }
            _ => false,
        };
        if !ok {
            self.log.unmodelled(addr, pc, true, v, "");
        }
        self.update_irqs();
    }

    // ------------------------------------------------------------------ RCC

    fn rcc_write(&mut self, off: u32, v: u32) -> bool {
        if off >= 0x64 || off == 0x10 {
            return false;
        }
        let i = off as usize / 4;
        match i {
            RCC_CR => {
                let mut cr = v & !(1 << 10 | 1 << 17 | 1 << 23 | 1 << 25);
                cr |= (cr >> 8 & 1) << 10; // HSIRDY follows HSION
                if self.board.hse_hz().is_some() {
                    cr |= (cr >> 16 & 1) << 17;
                }
                cr |= (cr >> 22 & 1) << 23;
                cr |= (cr >> 24 & 1) << 25;
                self.rcc[i] = cr;
            }
            RCC_CFGR => {
                let sw = v & 7;
                let ready = match sw {
                    0 => self.rcc[RCC_CR] >> 10 & 1 != 0,
                    1 => self.rcc[RCC_CR] >> 17 & 1 != 0,
                    2 => self.rcc[RCC_CR] >> 25 & 1 != 0,
                    3 | 4 => true,
                    _ => false,
                };
                let sws = if ready { sw } else { self.rcc[i] >> 3 & 7 };
                self.rcc[i] = v & !(7 << 3) | sws << 3;
                if v >> 12 & 7 >= 4 {
                    self.log.note(self.pc, "RCC: APB prescaler other than /1 is not modelled (timers assume PCLK = HCLK)".into());
                }
            }
            RCC_AHBRSTR | RCC_APBRSTR1 | RCC_APBRSTR2 => {
                let rising = v & !self.rcc[i];
                self.rcc[i] = v;
                self.reset_blocks(i, rising);
            }
            RCC_CSR => {
                let mut csr = self.rcc[i] & 0xFE00_0000 | v & 1;
                csr |= (csr & 1) << 1; // LSIRDY
                if v & 1 << 23 != 0 {
                    csr &= 0x3;
                }
                self.rcc[i] = csr;
            }
            _ => self.rcc[i] = v,
        }
        self.update_clock();
        true
    }

    fn update_clock(&mut self) {
        let cr = self.rcc[RCC_CR];
        let hsi = 16_000_000u32;
        let hse = self.board.hse_hz().unwrap_or(0);
        let sys = match self.rcc[RCC_CFGR] >> 3 & 7 {
            0 => hsi >> (cr >> 11 & 7),
            1 => hse,
            2 => {
                let p = self.rcc[RCC_PLLCFGR];
                let src = match p & 3 {
                    2 => hsi,
                    3 => hse,
                    _ => 0,
                };
                let vco = src as u64 / ((p >> 4 & 7) as u64 + 1) * (p >> 8 & 0x7F) as u64;
                (vco / ((p >> 29) as u64 + 1)) as u32
            }
            3 => 32_000,
            _ => 32_768,
        };
        let hpre = self.rcc[RCC_CFGR] >> 8 & 15;
        let shift = if hpre < 8 { 0 } else { [1, 2, 3, 4, 6, 7, 8, 9][hpre as usize - 8] };
        self.set_hclk(sys >> shift);
    }

    fn reset_blocks(&mut self, reg: usize, bits: u32) {
        let now = self.cycles;
        let fresh = |is32| {
            let mut t = Timer::new(is32);
            t.base = now;
            t
        };
        match reg {
            RCC_APBRSTR1 => {
                if bits & 1 != 0 {
                    self.tim2 = fresh(true);
                }
                if bits & 2 != 0 {
                    self.tim3 = fresh(false);
                    self.tim3_burst_done = u64::MAX;
                }
                if bits & 1 << 13 != 0 {
                    self.usb = Usb::default();
                }
                if bits & 1 << 18 != 0 {
                    self.usart3 = Usart::default();
                }
                if bits & 1 << 21 != 0 {
                    self.i2c1 = I2c::default();
                }
            }
            RCC_APBRSTR2 => {
                if bits & 1 << 12 != 0 {
                    self.spi1 = Spi::default();
                }
                if bits & 1 << 15 != 0 {
                    self.tim14 = fresh(false);
                }
                if bits & 1 << 20 != 0 {
                    self.adc = Adc::default();
                }
            }
            _ => {
                if bits & 3 != 0 {
                    // DMA1 and DMA2 share one model; DMAMUX is reset with DMA1
                    for i in 0..12 {
                        if (i < 7 && bits & 1 != 0) || (i >= 7 && bits & 2 != 0) {
                            self.dma.ch[i] = DmaCh::default();
                            if bits & 1 != 0 {
                                self.dma.mux[i] = 0;
                            }
                        }
                    }
                    if bits & 1 != 0 {
                        self.dma.isr[0] = 0;
                    }
                    if bits & 2 != 0 {
                        self.dma.isr[1] = 0;
                    }
                    self.tim3_burst_done = u64::MAX;
                }
            }
        }
        self.deadline = 0;
    }

    // ------------------------------------------------------------------ ADC + DMA

    fn adc_read(&mut self, off: u32) -> Option<u32> {
        let a = &mut self.adc;
        Some(match off {
            0x00 => a.isr,
            0x04 => a.ier,
            0x08 => a.cr,
            0x0C => a.cfgr1,
            0x10 => a.cfgr2,
            0x14 => a.smpr,
            0x20 | 0x24 | 0x2C => a.misc[(off as usize - 0x20) / 4],
            0x28 => a.chselr,
            0x40 => {
                a.isr &= !4;
                a.dr
            }
            0xB4 => a.misc[4],
            _ => return None,
        })
    }

    fn adc_write(&mut self, off: u32, v: u32) -> bool {
        let now = self.cycles;
        match off {
            0x00 => self.adc.isr &= !v,
            0x04 => {
                self.adc.ier = v;
                if v != 0 {
                    self.log.note(self.pc, "ADC interrupts are not modelled".into());
                }
            }
            0x08 => {
                // ADVREGEN is read/write, the other bits are set-only commands
                let mut cr = self.adc.cr & !(1 << 28) | v & 1 << 28;
                if v & 1 << 31 != 0 {
                    self.adc.isr |= 1 << 11; // calibration completes at once: ADCAL reads 0, EOCAL set
                }
                if v & 1 != 0 {
                    cr |= 1;
                    self.adc.isr |= 1; // ADRDY
                }
                if v & 0x12 != 0 {
                    cr &= !4;
                    self.adc.next_scan = u64::MAX;
                }
                if v & 2 != 0 {
                    cr &= !1;
                }
                if v & 4 != 0 && cr & 1 != 0 {
                    cr |= 4;
                    self.adc.cr = cr;
                    self.adc.next_scan = now + self.adc_scan_cycles();
                }
                self.adc.cr = cr;
                self.deadline = 0;
            }
            0x0C => {
                if (v ^ self.adc.cfgr1) & (1 << 21 | 1 << 2) != 0 {
                    self.adc.isr |= 1 << 13;
                }
                if v & 0x18 != 0 {
                    self.log.note(self.pc, "ADC resolution other than 12 bit is not modelled".into());
                }
                self.adc.cfgr1 = v;
            }
            0x10 => self.adc.cfgr2 = v,
            0x14 => self.adc.smpr = v,
            0x20 | 0x24 | 0x2C => self.adc.misc[(off as usize - 0x20) / 4] = v,
            0x28 => {
                self.adc.chselr = v;
                self.adc.isr |= 1 << 13; // CCRDY: channel configuration applied
            }
            0xB4 => self.adc.misc[4] = v,
            _ => return false,
        }
        true
    }

    /// Channels of one scan, in conversion order.
    fn adc_sequence(&self) -> Vec<u8> {
        let a = &self.adc;
        if a.cfgr1 & 1 << 21 != 0 {
            // CHSELRMOD = 1: up to eight 4-bit entries, 0xF terminates
            (0..8).map(|i| (a.chselr >> (4 * i) & 15) as u8).take_while(|&c| c != 15).collect()
        } else {
            let mut seq: Vec<u8> = (0..19).filter(|&c| a.chselr >> c & 1 != 0).collect();
            if a.cfgr1 & 4 != 0 {
                seq.reverse();
            }
            seq
        }
    }

    fn adc_scan_cycles(&self) -> u64 {
        // sampling time (in half ADC clock cycles) + 12.5 cycles conversion
        const SMP_X2: [u64; 8] = [3, 7, 15, 25, 39, 79, 159, 321];
        let a = &self.adc;
        let div = match a.cfgr2 >> 30 {
            1 => 2,
            2 => 4,
            _ => 1,
        };
        let total: u64 = self
            .adc_sequence()
            .iter()
            .map(|&c| {
                let sel = if a.smpr >> (8 + c) & 1 != 0 { a.smpr >> 4 & 7 } else { a.smpr & 7 };
                (SMP_X2[sel as usize] + 25) * div / 2
            })
            .sum();
        total.max(16)
    }

    /// One pass over the selected channels finished.
    pub(crate) fn adc_scan(&mut self) {
        let seq = self.adc_sequence();
        let dma = self.adc.cfgr1 & 1 != 0;
        for &chan in &seq {
            let io = io!(self);
            let v = self.board.adc_sample(&io, chan).min(4095) as u32;
            self.adc.dr = v;
            if dma {
                if !self.dma_request_to_memory(DMAREQ_ADC1, v) && self.adc.cfgr1 & 1 << 12 == 0 {
                    self.adc.isr |= 1 << 4; // overrun: nobody took the sample
                }
            } else {
                self.adc.isr |= 4;
            }
        }
        self.adc.isr |= 8;
        self.adc.scans += 1;
        if self.adc.cfgr1 & 1 << 13 != 0 && self.adc.cr & 4 != 0 {
            self.adc.next_scan += self.adc_scan_cycles();
        } else {
            self.adc.cr &= !4;
            self.adc.next_scan = u64::MAX;
        }
    }

    fn dma_read(&mut self, second: bool, off: u32) -> Option<u32> {
        let base = if second { 7 } else { 0 };
        let count = if second { 5 } else { 7 };
        match off {
            0x00 => Some(self.dma.isr[second as usize]),
            0x04 => Some(0),
            0x08.. if (off - 8) / 20 < count => {
                let c = &self.dma.ch[base + ((off - 8) / 20) as usize];
                Some(match (off - 8) % 20 {
                    0 => c.ccr,
                    4 => c.cndtr,
                    8 => c.cpar,
                    12 => c.cmar,
                    _ => 0,
                })
            }
            _ => None,
        }
    }

    fn dma_write(&mut self, second: bool, off: u32, v: u32) -> bool {
        let base = if second { 7 } else { 0 };
        let count = if second { 5 } else { 7 };
        match off {
            0x04 => {
                // clearing a channel's global flag clears all four of its flags
                let mut m = v;
                for n in 0..7 {
                    if v >> (4 * n) & 1 != 0 {
                        m |= 0xF << (4 * n);
                    }
                }
                self.dma.isr[second as usize] &= !m;
            }
            0x08.. if (off - 8) / 20 < count => {
                let c = &mut self.dma.ch[base + ((off - 8) / 20) as usize];
                match (off - 8) % 20 {
                    0 => {
                        if v & 1 != 0 && c.ccr & 1 == 0 {
                            c.reload = c.cndtr;
                            c.pos = 0;
                        }
                        c.ccr = v;
                    }
                    4 => {
                        if c.ccr & 1 == 0 {
                            c.cndtr = v & 0xFFFF;
                        }
                    }
                    8 => c.cpar = v,
                    12 => c.cmar = v,
                    _ => {}
                }
                self.tim3_burst_check();
            }
            _ => return false,
        }
        true
    }

    /// Serve one peripheral-to-memory DMA request. False if no channel took it.
    fn dma_request_to_memory(&mut self, req: u32, value: u32) -> bool {
        let Some(i) = self.dma.find(req) else { return false };
        let c = self.dma.ch[i];
        if c.ccr & 1 << 4 != 0 || c.cndtr == 0 {
            return false;
        }
        let size = 1u32 << (c.ccr >> 10 & 3).min(2);
        let addr = if c.ccr & 1 << 7 != 0 { c.cmar.wrapping_add(c.pos * size) } else { c.cmar };
        self.mem_write(addr, size, value);
        let c = &mut self.dma.ch[i];
        c.pos += 1;
        c.cndtr -= 1;
        let mut flags = 0;
        if c.cndtr == c.reload / 2 {
            flags |= 0x5; // HTIF + GIF
        }
        if c.cndtr == 0 {
            flags |= 0x3; // TCIF + GIF
            if c.ccr & 1 << 5 != 0 {
                c.cndtr = c.reload;
                c.pos = 0;
            }
        }
        if flags != 0 {
            self.dma.flag(i, flags);
        }
        true
    }

    // ------------------------------------------------------------------ TIM3 compare DMA burst

    /// TIM3 CH1 compare events request DMA (CC1DE) and a memory-to-peripheral channel is
    /// routed to them: every timer period moves one value into CCR1. The whole burst is
    /// accounted for at its end.
    fn tim3_burst_check(&mut self) {
        let armed = self.tim3.running()
            && self.tim3.dier & 1 << 9 != 0
            && self.dma.find(DMAREQ_TIM3_CH1).is_some_and(|i| self.dma.ch[i].ccr & 1 << 4 != 0 && self.dma.ch[i].cndtr != 0);
        if !armed {
            self.tim3_burst_done = u64::MAX;
        } else if self.tim3_burst_done == u64::MAX {
            let i = self.dma.find(DMAREQ_TIM3_CH1).unwrap();
            self.tim3_burst_done = self.cycles + self.dma.ch[i].cndtr as u64 * self.tim3.period_cycles();
        }
        self.deadline = 0;
    }

    pub(crate) fn tim3_burst_finish(&mut self) {
        self.tim3_burst_done = u64::MAX;
        let Some(i) = self.dma.find(DMAREQ_TIM3_CH1) else { return };
        let c = self.dma.ch[i];
        let size = 1u32 << (c.ccr >> 10 & 3).min(2);
        let step = if c.ccr & 1 << 7 != 0 { size } else { 0 };
        let values: Vec<u32> = (0..c.cndtr).map(|k| self.mem_read(c.cmar.wrapping_add(k * step), size)).collect();
        if let Some(&last) = values.last() {
            self.tim3.ccr[0] = last;
        }
        let io = io!(self);
        self.board.timer_dma_burst(&io, 3, 1, self.tim3.arr + 1, &values);
        let ch = &mut self.dma.ch[i];
        ch.pos = ch.cndtr;
        ch.cndtr = 0;
        self.dma.flag(i, 0x7);
        if c.ccr & 1 << 5 != 0 {
            self.log.note(self.pc, "circular DMA on a timer compare channel is not modelled (sent once)".into());
        }
    }

    // ------------------------------------------------------------------ USART3

    fn usart3_write(&mut self, off: u32, v: u32) -> bool {
        let now = self.cycles;
        let u = &mut self.usart3;
        match off {
            0x00 => {
                u.cr1 = v;
                if v & 0x0000_0134 != 0 && v & 0x20 != 0 {
                    self.log.note(self.pc, "USART3 receive interrupt enabled: reception is not modelled".into());
                }
            }
            0x04 => u.cr2 = v,
            0x08 => u.cr3 = v,
            0x0C => u.brr = v & 0xFFFF,
            0x18 => {}
            0x20 => u.isr &= !(v & 0x40),
            0x28 => {
                if u.cr1 & 0x9 != 0x9 {
                    self.log.note(self.pc, "USART3 TDR written while the transmitter is disabled".into());
                    return true;
                }
                if u.shift.is_none() {
                    // shifter idle: the byte moves over at once and TDR is free again
                    u.shift = Some(v as u8);
                    u.shift_done = now + u.frame_cycles();
                } else {
                    u.tdr = Some(v as u8);
                    u.isr &= !0x80;
                }
                u.isr &= !0x40;
                self.deadline = 0;
            }
            0x2C => u.presc = v,
            _ => return false,
        }
        true
    }

    pub(crate) fn usart3_shift_done(&mut self) {
        let Some(byte) = self.usart3.shift.take() else {
            self.usart3.shift_done = u64::MAX;
            return;
        };
        let io = io!(self);
        self.board.uart_tx(&io, 3, byte);
        let u = &mut self.usart3;
        if let Some(next) = u.tdr.take() {
            u.shift = Some(next);
            u.shift_done += u.frame_cycles();
            u.isr |= 0x80;
        } else {
            u.shift_done = u64::MAX;
            u.isr |= 0xC0;
        }
    }

    // ------------------------------------------------------------------ SPI1

    pub(crate) fn spi1_write_dr(&mut self, size: u32, v: u32) {
        if self.spi1.cr1 & 1 << 6 == 0 {
            self.log.note(self.pc, "SPI1 DR written while SPI is disabled".into());
            return;
        }
        let frame_bits = (self.spi1.cr2 >> 8 & 15) + 1;
        // 8-bit frames: a byte access sends one frame, a wider access packs two
        let frames = if frame_bits <= 8 && size > 1 { 2 } else { 1 };
        if frame_bits != 8 {
            self.log.note(self.pc, format!("SPI1 frame size {frame_bits} bits: only 8-bit frames are modelled"));
        }
        for k in 0..frames {
            let io = io!(self);
            self.board.spi_tx(&io, 1, (v >> (8 * k)) as u8);
            self.spi1.busy_until = self.spi1.busy_until.max(self.cycles) + self.spi1.byte_cycles();
        }
    }

    // ------------------------------------------------------------------ I2C1 (master)

    fn i2c1_read(&mut self, off: u32) -> Option<u32> {
        let now = self.cycles;
        Some(match off {
            0x00 => self.i2c1.cr1,
            0x04 => self.i2c1.cr2,
            0x08 | 0x0C | 0x14 | 0x20 => self.i2c1.misc[[0, 1, 0, 2, 0, 0, 3][(off as usize - 8) / 4]],
            0x10 => self.i2c1.timingr,
            0x18 => self.i2c1.isr(now),
            0x1C => 0,
            0x24 => {
                self.i2c1.sync(now);
                let v = self.i2c1.rxdr as u32;
                if self.i2c1.isr & I2c::RXNE != 0 {
                    self.i2c1.isr &= !I2c::RXNE;
                    if self.i2c1.remaining > 0 {
                        let io = io!(self);
                        self.i2c1.rxdr = self.board.i2c_read(&io, 1);
                        self.i2c1.remaining -= 1;
                        let t = self.i2c1.last_event.max(now) + self.i2c1.byte_cycles();
                        self.i2c1.last_event = t;
                        self.i2c1.pending.push((t, I2c::RXNE, false));
                        if self.i2c1.remaining == 0 {
                            self.i2c1_finish(t);
                        }
                    }
                }
                v
            }
            0x28 => 0,
            _ => return None,
        })
    }

    /// All bytes of the current transfer are done at cycle `t`: STOP (AUTOEND) or TC.
    fn i2c1_finish(&mut self, t: u64) {
        if self.i2c1.autoend {
            let io = io!(self);
            self.board.i2c_stop(&io, 1);
            let t = t + self.i2c1.byte_cycles() / 9;
            self.i2c1.pending.push((t, I2c::STOPF, true));
        } else {
            self.i2c1.pending.push((t, I2c::TC, false));
        }
    }

    fn i2c1_write(&mut self, off: u32, v: u32) -> bool {
        let now = self.cycles;
        self.i2c1.sync(now);
        match off {
            0x00 => {
                self.i2c1.cr1 = v;
                if v & 0xFE != 0 {
                    self.log.note(self.pc, "I2C1 interrupts are not modelled".into());
                }
                if v & 1 == 0 {
                    // PE cleared: the state machine and status flags are reset
                    let (cr2, t) = (self.i2c1.cr2, self.i2c1.timingr);
                    self.i2c1 = I2c { cr1: v, cr2, timingr: t, ..I2c::default() };
                }
            }
            0x04 => {
                self.i2c1.cr2 = v & !(1 << 13 | 1 << 14);
                if v & 1 << 24 != 0 {
                    self.log.note(self.pc, "I2C1 RELOAD (transfers over 255 bytes) is not modelled".into());
                }
                if v & 1 << 13 != 0 && self.i2c1.cr1 & 1 != 0 {
                    let read = v & 1 << 10 != 0;
                    let nbytes = v >> 16 & 0xFF;
                    self.i2c1.autoend = v & 1 << 25 != 0;
                    self.i2c1.isr &= !(I2c::TC | I2c::TXIS | I2c::RXNE);
                    self.i2c1.pending.clear();
                    self.i2c1.active = true;
                    let io = io!(self);
                    let ack = self.board.i2c_start(&io, 1, (v >> 1 & 0x7F) as u8, read);
                    let byte = self.i2c1.byte_cycles();
                    let t = now + byte;
                    self.i2c1.last_event = t;
                    if !ack {
                        let io = io!(self);
                        self.board.i2c_stop(&io, 1);
                        self.i2c1.pending.push((t, I2c::NACKF | I2c::STOPF, true));
                    } else if nbytes == 0 {
                        self.i2c1_finish(t);
                    } else if read {
                        let io = io!(self);
                        self.i2c1.rxdr = self.board.i2c_read(&io, 1);
                        self.i2c1.remaining = nbytes - 1;
                        self.i2c1.last_event = t + byte;
                        self.i2c1.pending.push((t + byte, I2c::RXNE, false));
                        if nbytes == 1 {
                            self.i2c1_finish(t + byte);
                        }
                    } else {
                        self.i2c1.remaining = nbytes;
                        self.i2c1.pending.push((t, I2c::TXIS, false));
                    }
                } else if v & 1 << 14 != 0 && self.i2c1.active {
                    let io = io!(self);
                    self.board.i2c_stop(&io, 1);
                    let t = now + self.i2c1.byte_cycles() / 9;
                    self.i2c1.pending.push((t, I2c::STOPF, true));
                }
            }
            0x08 | 0x0C | 0x14 | 0x20 => self.i2c1.misc[[0, 1, 0, 2, 0, 0, 3][(off as usize - 8) / 4]] = v,
            0x10 => self.i2c1.timingr = v,
            0x18 => {}
            0x1C => self.i2c1.isr &= !(v & 0x3F38),
            0x28 => {
                if self.i2c1.isr & I2c::TXIS == 0 || self.i2c1.remaining == 0 {
                    self.log.note(self.pc, "I2C1 TXDR written when no byte was requested (ignored)".into());
                    return true;
                }
                self.i2c1.isr &= !I2c::TXIS;
                let io = io!(self);
                let ack = self.board.i2c_write(&io, 1, v as u8);
                self.i2c1.remaining -= 1;
                let t = self.i2c1.last_event.max(now) + self.i2c1.byte_cycles();
                self.i2c1.last_event = t;
                if !ack {
                    let io = io!(self);
                    self.board.i2c_stop(&io, 1);
                    self.i2c1.pending.push((t, I2c::NACKF | I2c::STOPF, true));
                } else if self.i2c1.remaining > 0 {
                    self.i2c1.pending.push((t, I2c::TXIS, false));
                } else {
                    self.i2c1_finish(t);
                }
            }
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------------ FLASH

    fn flash_ctl_write(&mut self, off: u32, v: u32) -> bool {
        let now = self.cycles;
        match off {
            0x00 => self.flash_ctl.acr = v & 0x0007_0707 | 0x0004_0000,
            0x08 => {
                let f = &mut self.flash_ctl;
                f.key_step = match (f.key_step, v) {
                    (0, 0x4567_0123) => 1,
                    (1, 0xCDEF_89AB) => {
                        f.cr &= !(1 << 31);
                        0
                    }
                    _ => 0,
                };
            }
            0x10 => self.flash_ctl.sr &= !v,
            0x14 => {
                if self.flash_ctl.cr >> 31 != 0 {
                    self.log.note(self.pc, "FLASH CR written while locked (ignored)".into());
                    return true;
                }
                // OPTLOCK can only be set through this register, like LOCK
                self.flash_ctl.cr = v | self.flash_ctl.cr & 1 << 30;
                self.flash_ctl.half_word_pending = false;
                if v & 1 << 16 != 0 && v & 2 != 0 {
                    let page = (v >> 3 & 0x3FF) as usize;
                    if v & 1 << 13 != 0 {
                        self.log.note(self.pc, "FLASH bank 2 erase (BKER) is not modelled; treated as a bank 1 page".into());
                    }
                    if (page + 1) * FLASH_PAGE <= FLASH_SIZE {
                        self.flash[page * FLASH_PAGE..(page + 1) * FLASH_PAGE].fill(0xFF);
                        self.flash_writes += 1;
                    }
                    self.flash_ctl.busy_until = now + self.cycles_for_ps(FLASH_ERASE_PS);
                    self.flash_ctl.sr |= 1;
                } else if v & 1 << 16 != 0 {
                    self.log.note(self.pc, "FLASH operation other than page erase started: not modelled".into());
                }
            }
            _ => return false,
        }
        true
    }

    /// A write into the flash address range: programming, if the controller allows it.
    pub(crate) fn flash_program(&mut self, addr: u32, size: u32, v: u32) {
        let f = &self.flash_ctl;
        if f.cr >> 31 != 0 || f.cr & 1 == 0 || size != 4 || addr & 3 != 0 {
            self.flash_ctl.sr |= 1 << 7; // PGSERR
            self.log.note(self.pc, format!("write to flash at {addr:#010x} without a valid programming sequence"));
            return;
        }
        let off = (addr - FLASH_BASE) as usize;
        let old = u32::from_le_bytes(self.flash[off..off + 4].try_into().unwrap());
        if old != 0xFFFF_FFFF {
            self.flash_ctl.sr |= 1 << 3; // PROGERR: not erased
            self.log.note(self.pc, format!("flash word at {addr:#010x} programmed without being erased"));
        }
        self.flash[off..off + 4].copy_from_slice(&(old & v).to_le_bytes());
        self.flash_writes += 1;
        // a double word is two writes; the cell is busy after the second one
        if self.flash_ctl.half_word_pending {
            self.flash_ctl.half_word_pending = false;
            self.flash_ctl.busy_until = self.cycles + self.cycles_for_ps(FLASH_PROG_PS);
            self.flash_ctl.sr |= 1;
        } else {
            self.flash_ctl.half_word_pending = true;
        }
    }

    // ------------------------------------------------------------------ USB (inert)

    pub(crate) fn usb_read(&mut self, addr: u32, size: u32) -> u32 {
        self.clock_check("USB", RCC_APBENR1, 13);
        let (mem, off): (&[u8], usize) = if addr >= USB_PMA { (&self.usb.pma, (addr - USB_PMA) as usize) } else { (&self.usb.regs, (addr - USB_BASE) as usize) };
        if off + size as usize > mem.len() {
            self.log.unmodelled(addr, self.pc, false, 0, "(USB)");
            return 0;
        }
        (0..size as usize).fold(0, |v, i| v | (mem[off + i] as u32) << (8 * i))
    }

    pub(crate) fn usb_write(&mut self, addr: u32, size: u32, v: u32) {
        self.clock_check("USB", RCC_APBENR1, 13);
        let is_pma = addr >= USB_PMA;
        let off = (addr - if is_pma { USB_PMA } else { USB_BASE }) as usize;
        let len = if is_pma { self.usb.pma.len() } else { self.usb.regs.len() };
        if off + size as usize > len {
            self.log.unmodelled(addr, self.pc, true, v, "(USB)");
            return;
        }
        for i in 0..size as usize {
            let b = (v >> (8 * i)) as u8;
            if is_pma {
                self.usb.pma[off + i] = b;
            } else if (0x44..0x48).contains(&(off + i)) {
                self.usb.regs[off + i] &= b; // ISTR: flags are cleared by writing 0
            } else {
                self.usb.regs[off + i] = b;
            }
        }
    }
}

#[allow(dead_code)]
fn _assert_reset_cause_used(_: ResetCause, _: &Io) {}
