//! ARMv6-M (Cortex-M0 / M0+) CPU core.
//!
//! Covers the whole architecture profile: the 16-bit Thumb instruction set, the handful of
//! 32-bit encodings (`BL`, `MSR`, `MRS`, `DSB`/`DMB`/`ISB`), the exception model with stacking
//! and `EXC_RETURN`, the NVIC (32 interrupts, 4 priority levels, level-sensitive lines) and
//! SysTick. Everything outside the core is reached through the [`Bus`] trait.
//!
//! Time is counted in CPU clock cycles kept by the bus, with Cortex-M0+ instruction timings.
//! The core never looks at a wall clock.

/// The world outside the core: memory, peripherals and the cycle counter.
pub trait Bus {
    fn read8(&mut self, addr: u32) -> u8;
    fn read16(&mut self, addr: u32) -> u16;
    fn read32(&mut self, addr: u32) -> u32;
    fn write8(&mut self, addr: u32, value: u8);
    fn write16(&mut self, addr: u32, value: u16);
    fn write32(&mut self, addr: u32, value: u32);
    /// Instruction fetch. Separate from `read16` so a bus can give code memory a fast path.
    fn fetch16(&mut self, addr: u32) -> u16 {
        self.read16(addr)
    }

    /// Cycles executed so far.
    fn cycles(&self) -> u64;
    fn add_cycles(&mut self, n: u32);
    /// [`Cpu::run`] returns once `cycles() >= deadline()`.
    fn deadline(&self) -> u64;
    /// Make [`Cpu::run`] return after the current instruction (the bus lowers its deadline).
    fn request_break(&mut self);

    /// Called before every instruction with its address, so the bus can attribute accesses.
    fn set_pc(&mut self, _pc: u32) {}
    /// An access to a system control space address the core does not implement.
    fn ppb_unknown(&mut self, _addr: u32, _write: bool) {}
}

/// Why the core raised a HardFault on its own account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    UndefinedInstruction(u32),
    /// Branch to an address without the Thumb bit, or a vector without it.
    InvalidState(u32),
    Unaligned(u32),
    /// Reported by the bus through [`Cpu::bus_fault`].
    Bus(u32),
    SvcMasked,
    BadExcReturn(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub pc: u32,
    pub kind: FaultKind,
}

/// The core stopped and will not continue until it is reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Halt {
    /// `AIRCR.SYSRESETREQ` was written. `exception` is the active exception number (0 = thread).
    ResetRequest { pc: u32, exception: u32 },
    /// A fault while already in HardFault/NMI.
    Lockup { pc: u32, kind: FaultKind },
    Bkpt { pc: u32 },
}

pub const EXC_NMI: u32 = 2;
pub const EXC_HARDFAULT: u32 = 3;
pub const EXC_SVCALL: u32 = 11;
pub const EXC_PENDSV: u32 = 14;
pub const EXC_SYSTICK: u32 = 15;
const NO_PRIO: i32 = 256;

pub struct Cpu {
    /// r0..r12, SP (the active one), LR, PC. `r[15]` is the address of the next instruction
    /// to execute, without the pipeline offset.
    pub r: [u32; 16],
    pub n: bool,
    pub z: bool,
    pub c: bool,
    pub v: bool,
    /// Active exception number, 0 in thread mode.
    pub ipsr: u32,
    pub primask: bool,
    /// CONTROL.SPSEL: thread mode runs on the process stack.
    spsel: bool,
    /// Whichever of MSP/PSP is not in `r[13]` right now.
    banked_sp: u32,

    pending: u64,
    enabled: u64,
    active: u64,
    level: u32,
    prio: [u8; 48],
    cur_prio: i32,
    irq_check: bool,
    /// Set by a load/store helper; turned into a HardFault at the end of the instruction.
    pending_fault: Option<FaultKind>,
    pub vtor: u32,
    scr: u32,

    st_ctrl: u32,
    st_countflag: bool,
    st_rvr: u32,
    st_cur: u32,
    st_zero_at: u64,
    /// SysTick divider when CLKSOURCE = 0 (the external reference; HCLK/8 on STM32).
    pub systick_ref_div: u32,

    pub halt: Option<Halt>,
    /// The last HardFault the core raised itself (not cleared on return).
    pub last_fault: Option<Fault>,
    /// Number of exceptions taken, by exception number. Handy for tests and diagnostics.
    pub exc_count: [u64; 48],
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    pub fn new() -> Self {
        Cpu {
            r: [0; 16],
            n: false,
            z: false,
            c: false,
            v: false,
            ipsr: 0,
            primask: false,
            spsel: false,
            banked_sp: 0,
            pending: 0,
            enabled: always_enabled(),
            active: 0,
            level: 0,
            prio: [0; 48],
            cur_prio: NO_PRIO,
            irq_check: false,
            pending_fault: None,
            vtor: 0,
            scr: 0,
            st_ctrl: 0,
            st_countflag: false,
            st_rvr: 0,
            st_cur: 0,
            st_zero_at: u64::MAX,
            systick_ref_div: 8,
            halt: None,
            last_fault: None,
            exc_count: [0; 48],
        }
    }

    /// Put the core in its reset state and start at `pc` with main stack `sp`.
    pub fn reset(&mut self, sp: u32, pc: u32) {
        let div = self.systick_ref_div;
        *self = Cpu::new();
        self.systick_ref_div = div;
        self.r[13] = sp & !3;
        self.r[14] = 0xFFFF_FFFF;
        self.r[15] = pc & !1;
        if pc & 1 == 0 {
            self.halt = Some(Halt::Lockup { pc, kind: FaultKind::InvalidState(pc) });
        }
    }

    /// Reset the way the hardware does: SP and PC come from the vector table at `table`.
    pub fn reset_from_table<B: Bus>(&mut self, bus: &mut B, table: u32) {
        let sp = bus.read32(table);
        let pc = bus.read32(table.wrapping_add(4));
        self.reset(sp, pc);
    }

    pub fn xpsr(&self) -> u32 {
        (self.n as u32) << 31 | (self.z as u32) << 30 | (self.c as u32) << 29 | (self.v as u32) << 28 | 1 << 24 | self.ipsr
    }

    pub fn msp(&self) -> u32 {
        if self.ipsr != 0 || !self.spsel { self.r[13] } else { self.banked_sp }
    }

    pub fn psp(&self) -> u32 {
        if self.ipsr != 0 || !self.spsel { self.banked_sp } else { self.r[13] }
    }

    // ------------------------------------------------------------------ interrupts

    /// Drive the 32 external interrupt lines. They are level sensitive: a line that goes
    /// high sets the pending bit, and a line still high when its handler returns pends again.
    pub fn set_irq_levels(&mut self, levels: u32) {
        let rising = levels & !self.level;
        self.level = levels;
        if rising != 0 {
            self.pending |= (rising as u64) << 16;
            self.irq_check = true;
        }
    }

    /// Pend a system exception or interrupt by exception number (16 + IRQ number).
    pub fn pend(&mut self, exception: u32) {
        self.pending |= 1 << exception;
        self.irq_check = true;
    }

    pub fn is_pending(&self, exception: u32) -> bool {
        self.pending >> exception & 1 != 0
    }

    /// The bus could not serve an access made by the instruction that just ran.
    pub fn bus_fault<B: Bus>(&mut self, bus: &mut B, pc: u32, addr: u32) {
        self.fault(bus, pc, FaultKind::Bus(addr));
    }

    fn exc_prio(&self, n: u32) -> i32 {
        match n {
            1 => -3,
            2 => -2,
            3 => -1,
            _ => self.prio[n as usize] as i32,
        }
    }

    fn recompute_prio(&mut self) {
        let mut p = NO_PRIO;
        let mut a = self.active;
        while a != 0 {
            let n = a.trailing_zeros();
            a &= a - 1;
            p = p.min(self.exc_prio(n));
        }
        self.cur_prio = p;
    }

    fn check_irqs<B: Bus>(&mut self, bus: &mut B) {
        self.irq_check = false;
        let mut cand = self.pending & self.enabled;
        if cand == 0 {
            return;
        }
        let limit = if self.primask { self.cur_prio.min(0) } else { self.cur_prio };
        let mut best = 0;
        let mut best_prio = NO_PRIO;
        while cand != 0 {
            let n = cand.trailing_zeros();
            cand &= cand - 1;
            let p = self.exc_prio(n);
            if p < best_prio {
                best_prio = p;
                best = n;
            }
        }
        if best_prio < limit {
            let ret = self.r[15];
            self.exception_entry(bus, best, ret);
        }
    }

    fn exception_entry<B: Bus>(&mut self, bus: &mut B, n: u32, return_addr: u32) {
        let thread_psp = self.ipsr == 0 && self.spsel;
        let old_sp = self.r[13];
        let sp = old_sp.wrapping_sub(0x20) & !4;
        let xpsr = self.xpsr() | ((old_sp & 4) << 7);
        let frame = [self.r[0], self.r[1], self.r[2], self.r[3], self.r[12], self.r[14], return_addr, xpsr];
        for (i, w) in frame.iter().enumerate() {
            bus.write32(sp.wrapping_add(4 * i as u32), *w);
        }
        self.r[14] = if self.ipsr != 0 {
            0xFFFF_FFF1
        } else if thread_psp {
            0xFFFF_FFFD
        } else {
            0xFFFF_FFF9
        };
        if thread_psp {
            self.r[13] = self.banked_sp;
            self.banked_sp = sp;
        } else {
            self.r[13] = sp;
        }
        self.ipsr = n;
        self.active |= 1 << n;
        self.pending &= !(1 << n);
        self.exc_count[n as usize] += 1;
        self.recompute_prio();
        let vector = bus.read32(self.vtor.wrapping_add(4 * n));
        bus.add_cycles(15);
        if vector & 1 == 0 {
            // No Thumb bit: the first instruction of the handler would fault straight away.
            self.r[15] = vector;
            self.fault(bus, vector, FaultKind::InvalidState(vector));
            return;
        }
        self.r[15] = vector & !1;
        self.irq_check = true;
    }

    fn exception_return<B: Bus>(&mut self, bus: &mut B, exc_return: u32) {
        let n = self.ipsr;
        let pc = self.r[15];
        let to_thread = match exc_return & 0xF {
            0x1 => false,
            0x9 | 0xD => true,
            _ => {
                self.fault(bus, pc, FaultKind::BadExcReturn(exc_return));
                return;
            }
        };
        self.active &= !(1 << n);
        if n >= 16 && self.level >> (n - 16) & 1 != 0 {
            self.pending |= 1 << n;
        }
        if exc_return & 0xF == 0xD {
            // return to thread mode on the process stack
            std::mem::swap(&mut self.r[13], &mut self.banked_sp);
            self.spsel = true;
        } else if to_thread {
            self.spsel = false;
        }
        let sp = self.r[13];
        let mut f = [0u32; 8];
        for (i, w) in f.iter_mut().enumerate() {
            *w = bus.read32(sp.wrapping_add(4 * i as u32));
        }
        self.r[0] = f[0];
        self.r[1] = f[1];
        self.r[2] = f[2];
        self.r[3] = f[3];
        self.r[12] = f[4];
        self.r[14] = f[5];
        self.r[15] = f[6] & !1;
        let xpsr = f[7];
        self.n = xpsr >> 31 != 0;
        self.z = xpsr >> 30 & 1 != 0;
        self.c = xpsr >> 29 & 1 != 0;
        self.v = xpsr >> 28 & 1 != 0;
        self.ipsr = xpsr & 0x3F;
        self.r[13] = sp.wrapping_add(0x20) | (xpsr >> 7 & 4);
        self.recompute_prio();
        self.irq_check = true;
        bus.add_cycles(15);
    }

    fn fault<B: Bus>(&mut self, bus: &mut B, pc: u32, kind: FaultKind) {
        self.last_fault = Some(Fault { pc, kind });
        if self.cur_prio <= -1 {
            self.halt = Some(Halt::Lockup { pc, kind });
            bus.request_break();
            return;
        }
        self.exception_entry(bus, EXC_HARDFAULT, pc);
    }

    // ------------------------------------------------------------------ SysTick

    fn st_div(&self) -> u64 {
        if self.st_ctrl & 4 != 0 { 1 } else { self.systick_ref_div as u64 }
    }

    fn st_value(&self, now: u64) -> u32 {
        if self.st_ctrl & 1 != 0 && self.st_zero_at != u64::MAX {
            (self.st_zero_at.saturating_sub(now).div_ceil(self.st_div())) as u32
        } else {
            self.st_cur
        }
    }

    fn st_restart(&mut self, now: u64) {
        self.st_zero_at = if self.st_ctrl & 1 == 0 || self.st_rvr == 0 && self.st_cur == 0 {
            u64::MAX
        } else {
            let ticks = if self.st_cur == 0 { self.st_rvr as u64 + 1 } else { self.st_cur as u64 };
            now + ticks * self.st_div()
        };
    }

    /// Cycle at which SysTick next reaches zero (`u64::MAX` when it is stopped).
    pub fn systick_next(&self) -> u64 {
        self.st_zero_at
    }

    /// Let SysTick catch up to `now`. Call when `now >= systick_next()`.
    pub fn systick_sync(&mut self, now: u64) {
        while now >= self.st_zero_at {
            self.st_countflag = true;
            if self.st_ctrl & 2 != 0 {
                self.pending |= 1 << EXC_SYSTICK;
                self.irq_check = true;
            }
            if self.st_rvr == 0 {
                self.st_cur = 0;
                self.st_zero_at = u64::MAX;
            } else {
                self.st_zero_at += (self.st_rvr as u64 + 1) * self.st_div();
            }
        }
    }

    // ------------------------------------------------------------------ system control space

    fn ppb_read<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u32 {
        match addr {
            0xE000_E010 => {
                let v = self.st_ctrl | (self.st_countflag as u32) << 16;
                self.st_countflag = false;
                v
            }
            0xE000_E014 => self.st_rvr,
            0xE000_E018 => self.st_value(bus.cycles()),
            0xE000_E01C => 0,
            0xE000_E100 | 0xE000_E180 => (self.enabled >> 16) as u32,
            0xE000_E200 | 0xE000_E280 => (self.pending >> 16) as u32,
            0xE000_E400..=0xE000_E41F => {
                let base = 16 + (addr as usize & 0x1C);
                (0..4).fold(0, |v, i| v | (self.prio[base + i] as u32) << (6 + 8 * i))
            }
            0xE000_ED00 => 0x410C_C601,
            0xE000_ED04 => {
                let pend = self.pending & self.enabled;
                let vectpending = if pend == 0 { 0 } else { pend.trailing_zeros() };
                self.ipsr
                    | vectpending << 12
                    | ((self.pending >> 16 != 0) as u32) << 22
                    | ((self.pending >> EXC_SYSTICK & 1) as u32) << 26
                    | ((self.pending >> EXC_PENDSV & 1) as u32) << 28
            }
            0xE000_ED08 => self.vtor,
            0xE000_ED0C => 0xFA05_0000,
            0xE000_ED10 => self.scr,
            0xE000_ED14 => 0x208,
            0xE000_ED1C => (self.prio[EXC_SVCALL as usize] as u32) << 30,
            0xE000_ED20 => (self.prio[EXC_PENDSV as usize] as u32) << 22 | (self.prio[EXC_SYSTICK as usize] as u32) << 30,
            0xE000_ED24 => 0,
            _ => {
                bus.ppb_unknown(addr, false);
                0
            }
        }
    }

    fn ppb_write<B: Bus>(&mut self, bus: &mut B, addr: u32, v: u32) {
        match addr {
            0xE000_E010 => {
                let now = bus.cycles();
                self.st_cur = self.st_value(now);
                self.st_ctrl = v & 7;
                self.st_restart(now);
                bus.request_break();
            }
            0xE000_E014 => {
                self.st_rvr = v & 0x00FF_FFFF;
                if self.st_zero_at == u64::MAX {
                    self.st_restart(bus.cycles());
                }
                bus.request_break();
            }
            0xE000_E018 => {
                self.st_cur = 0;
                self.st_countflag = false;
                self.st_restart(bus.cycles());
                bus.request_break();
            }
            0xE000_E100 => {
                self.enabled |= (v as u64) << 16;
                self.irq_check = true;
            }
            0xE000_E180 => self.enabled &= !((v as u64) << 16),
            0xE000_E200 => {
                self.pending |= (v as u64) << 16;
                self.irq_check = true;
            }
            0xE000_E280 => {
                // a line that is still asserted stays pending
                self.pending = self.pending & !((v as u64) << 16) | ((self.level & !(self.active >> 16) as u32) as u64) << 16;
                self.irq_check = true;
            }
            0xE000_E400..=0xE000_E41F => {
                let base = 16 + (addr as usize & 0x1C);
                for i in 0..4 {
                    self.prio[base + i] = (v >> (6 + 8 * i) & 3) as u8;
                }
                self.recompute_prio();
                self.irq_check = true;
            }
            0xE000_ED04 => {
                if v & 1 << 31 != 0 {
                    self.pending |= 1 << EXC_NMI;
                }
                if v & 1 << 28 != 0 {
                    self.pending |= 1 << EXC_PENDSV;
                }
                if v & 1 << 27 != 0 {
                    self.pending &= !(1 << EXC_PENDSV);
                }
                if v & 1 << 26 != 0 {
                    self.pending |= 1 << EXC_SYSTICK;
                }
                if v & 1 << 25 != 0 {
                    self.pending &= !(1 << EXC_SYSTICK);
                }
                self.irq_check = true;
            }
            0xE000_ED08 => self.vtor = v & 0xFFFF_FF80,
            0xE000_ED0C => {
                if v >> 16 == 0x05FA && v & 4 != 0 {
                    self.halt = Some(Halt::ResetRequest { pc: self.r[15], exception: self.ipsr });
                    bus.request_break();
                }
            }
            0xE000_ED10 => self.scr = v & 0x16,
            0xE000_ED14 => {}
            0xE000_ED1C => {
                self.prio[EXC_SVCALL as usize] = (v >> 30) as u8;
                self.recompute_prio();
                self.irq_check = true;
            }
            0xE000_ED20 => {
                self.prio[EXC_PENDSV as usize] = (v >> 22 & 3) as u8;
                self.prio[EXC_SYSTICK as usize] = (v >> 30) as u8;
                self.recompute_prio();
                self.irq_check = true;
            }
            0xE000_ED24 => {}
            _ => bus.ppb_unknown(addr, true),
        }
    }

    // ------------------------------------------------------------------ memory access

    #[inline(always)]
    fn rd32<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u32 {
        if addr & 3 != 0 {
            self.pending_fault = Some(FaultKind::Unaligned(addr));
            return 0;
        }
        if addr >= 0xE000_0000 { self.ppb_read(bus, addr) } else { bus.read32(addr) }
    }

    #[inline(always)]
    fn rd16<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u32 {
        if addr & 1 != 0 {
            self.pending_fault = Some(FaultKind::Unaligned(addr));
            return 0;
        }
        if addr >= 0xE000_0000 {
            self.ppb_read(bus, addr & !3) >> (8 * (addr & 2)) & 0xFFFF
        } else {
            bus.read16(addr) as u32
        }
    }

    #[inline(always)]
    fn rd8<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u32 {
        if addr >= 0xE000_0000 {
            self.ppb_read(bus, addr & !3) >> (8 * (addr & 3)) & 0xFF
        } else {
            bus.read8(addr) as u32
        }
    }

    #[inline(always)]
    fn wr32<B: Bus>(&mut self, bus: &mut B, addr: u32, v: u32) {
        if addr & 3 != 0 {
            self.pending_fault = Some(FaultKind::Unaligned(addr));
            return;
        }
        if addr >= 0xE000_0000 { self.ppb_write(bus, addr, v) } else { bus.write32(addr, v) }
    }

    #[inline(always)]
    fn wr16<B: Bus>(&mut self, bus: &mut B, addr: u32, v: u32) {
        if addr & 1 != 0 {
            self.pending_fault = Some(FaultKind::Unaligned(addr));
            return;
        }
        if addr >= 0xE000_0000 {
            let sh = 8 * (addr & 2);
            let old = self.ppb_read(bus, addr & !3);
            self.ppb_write(bus, addr & !3, old & !(0xFFFF << sh) | (v & 0xFFFF) << sh);
        } else {
            bus.write16(addr, v as u16)
        }
    }

    #[inline(always)]
    fn wr8<B: Bus>(&mut self, bus: &mut B, addr: u32, v: u32) {
        if addr >= 0xE000_0000 {
            let sh = 8 * (addr & 3);
            let old = self.ppb_read(bus, addr & !3);
            self.ppb_write(bus, addr & !3, old & !(0xFF << sh) | (v & 0xFF) << sh);
        } else {
            bus.write8(addr, v as u8)
        }
    }

    // ------------------------------------------------------------------ execution

    /// Run until the bus deadline is reached or the core halts.
    pub fn run<B: Bus>(&mut self, bus: &mut B) {
        if self.halt.is_some() {
            return;
        }
        while bus.cycles() < bus.deadline() {
            if self.irq_check {
                self.check_irqs(bus);
            }
            self.step(bus);
        }
    }

    #[inline(always)]
    fn set_nz(&mut self, v: u32) {
        self.n = (v as i32) < 0;
        self.z = v == 0;
    }

    #[inline(always)]
    fn add_with_carry(&mut self, a: u32, b: u32, carry: bool) -> u32 {
        let wide = a as u64 + b as u64 + carry as u64;
        let r = wide as u32;
        self.c = wide >> 32 != 0;
        self.v = (!(a ^ b) & (a ^ r)) >> 31 != 0;
        self.set_nz(r);
        r
    }

    #[inline(always)]
    fn reg(&self, i: u32) -> u32 {
        if i == 15 { self.r[15].wrapping_add(4) } else { self.r[i as usize] }
    }

    fn cond(&self, cond: u32) -> bool {
        let r = match cond >> 1 {
            0 => self.z,
            1 => self.c,
            2 => self.n,
            3 => self.v,
            4 => self.c && !self.z,
            5 => self.n == self.v,
            6 => self.n == self.v && !self.z,
            _ => true,
        };
        r != (cond & 1 != 0)
    }

    /// Branch through a register or a popped value: interworking and exception return.
    /// Returns false when control went somewhere else (exception return or fault).
    #[inline(always)]
    fn branch_exchange<B: Bus>(&mut self, bus: &mut B, target: u32) -> bool {
        if self.ipsr != 0 && target >> 28 == 0xF {
            self.exception_return(bus, target);
            return false;
        }
        if target & 1 == 0 {
            let pc = self.r[15];
            self.fault(bus, pc, FaultKind::InvalidState(target));
            return false;
        }
        true
    }

    /// Execute one instruction.
    pub fn step<B: Bus>(&mut self, bus: &mut B) {
        let pc = self.r[15];
        bus.set_pc(pc);
        let op = bus.fetch16(pc) as u32;
        let mut next = pc.wrapping_add(2);
        let mut cyc = 1u32;
        let rd = (op & 7) as usize;
        let rm3 = (op >> 3 & 7) as usize;

        match op >> 11 {
            0b00000 => {
                // LSLS Rd, Rm, #imm5 (imm5 = 0 is MOVS Rd, Rm)
                let imm = op >> 6 & 31;
                let v = self.r[rm3];
                let res = if imm == 0 {
                    v
                } else {
                    self.c = v >> (32 - imm) & 1 != 0;
                    v << imm
                };
                self.r[rd] = res;
                self.set_nz(res);
            }
            0b00001 => {
                let imm = op >> 6 & 31;
                let v = self.r[rm3];
                let res = if imm == 0 {
                    self.c = v >> 31 != 0;
                    0
                } else {
                    self.c = v >> (imm - 1) & 1 != 0;
                    v >> imm
                };
                self.r[rd] = res;
                self.set_nz(res);
            }
            0b00010 => {
                let imm = op >> 6 & 31;
                let v = self.r[rm3];
                let res = if imm == 0 {
                    self.c = v >> 31 != 0;
                    ((v as i32) >> 31) as u32
                } else {
                    self.c = v >> (imm - 1) & 1 != 0;
                    ((v as i32) >> imm) as u32
                };
                self.r[rd] = res;
                self.set_nz(res);
            }
            0b00011 => {
                let a = self.r[rm3];
                let m = op >> 6 & 7;
                let b = if op & 0x400 != 0 { m } else { self.r[m as usize] };
                self.r[rd] = if op & 0x200 != 0 { self.add_with_carry(a, !b, true) } else { self.add_with_carry(a, b, false) };
            }
            0b00100 => {
                let v = op & 0xFF;
                self.r[(op >> 8 & 7) as usize] = v;
                self.set_nz(v);
            }
            0b00101 => {
                let a = self.r[(op >> 8 & 7) as usize];
                self.add_with_carry(a, !(op & 0xFF), true);
            }
            0b00110 => {
                let i = (op >> 8 & 7) as usize;
                self.r[i] = self.add_with_carry(self.r[i], op & 0xFF, false);
            }
            0b00111 => {
                let i = (op >> 8 & 7) as usize;
                self.r[i] = self.add_with_carry(self.r[i], !(op & 0xFF), true);
            }
            0b01000 => {
                if op & 0x400 == 0 {
                    self.data_processing(op);
                } else {
                    let rm = op >> 3 & 15;
                    let rdn = op & 7 | op >> 4 & 8;
                    match op >> 8 & 3 {
                        0 => {
                            let v = self.reg(rdn).wrapping_add(self.reg(rm));
                            if rdn == 15 {
                                next = v & !1;
                                cyc = 2;
                            } else if rdn == 13 {
                                self.r[13] = v & !3;
                            } else {
                                self.r[rdn as usize] = v;
                            }
                        }
                        1 => {
                            let (a, b) = (self.reg(rdn), self.reg(rm));
                            self.add_with_carry(a, !b, true);
                        }
                        2 => {
                            let v = self.reg(rm);
                            if rdn == 15 {
                                next = v & !1;
                                cyc = 2;
                            } else if rdn == 13 {
                                self.r[13] = v & !3;
                            } else {
                                self.r[rdn as usize] = v;
                            }
                        }
                        _ => {
                            let target = self.reg(rm);
                            if op & 0x80 != 0 {
                                self.r[14] = pc.wrapping_add(2) | 1;
                            }
                            bus.add_cycles(2);
                            if self.branch_exchange(bus, target) {
                                self.r[15] = target & !1;
                            }
                            return;
                        }
                    }
                }
            }
            0b01001 => {
                let addr = (pc.wrapping_add(4) & !3).wrapping_add((op & 0xFF) << 2);
                self.r[(op >> 8 & 7) as usize] = self.rd32(bus, addr);
                cyc = 2;
            }
            0b01010 | 0b01011 => {
                let addr = self.r[rm3].wrapping_add(self.r[(op >> 6 & 7) as usize]);
                cyc = 2;
                match op >> 9 & 7 {
                    0 => self.wr32(bus, addr, self.r[rd]),
                    1 => self.wr16(bus, addr, self.r[rd]),
                    2 => self.wr8(bus, addr, self.r[rd]),
                    3 => self.r[rd] = self.rd8(bus, addr) as u8 as i8 as u32,
                    4 => self.r[rd] = self.rd32(bus, addr),
                    5 => self.r[rd] = self.rd16(bus, addr),
                    6 => self.r[rd] = self.rd8(bus, addr),
                    _ => self.r[rd] = self.rd16(bus, addr) as u16 as i16 as u32,
                }
            }
            0b01100 => {
                let addr = self.r[rm3].wrapping_add((op >> 6 & 31) << 2);
                self.wr32(bus, addr, self.r[rd]);
                cyc = 2;
            }
            0b01101 => {
                let addr = self.r[rm3].wrapping_add((op >> 6 & 31) << 2);
                self.r[rd] = self.rd32(bus, addr);
                cyc = 2;
            }
            0b01110 => {
                let addr = self.r[rm3].wrapping_add(op >> 6 & 31);
                self.wr8(bus, addr, self.r[rd]);
                cyc = 2;
            }
            0b01111 => {
                let addr = self.r[rm3].wrapping_add(op >> 6 & 31);
                self.r[rd] = self.rd8(bus, addr);
                cyc = 2;
            }
            0b10000 => {
                let addr = self.r[rm3].wrapping_add((op >> 6 & 31) << 1);
                self.wr16(bus, addr, self.r[rd]);
                cyc = 2;
            }
            0b10001 => {
                let addr = self.r[rm3].wrapping_add((op >> 6 & 31) << 1);
                self.r[rd] = self.rd16(bus, addr);
                cyc = 2;
            }
            0b10010 => {
                let addr = self.r[13].wrapping_add((op & 0xFF) << 2);
                self.wr32(bus, addr, self.r[(op >> 8 & 7) as usize]);
                cyc = 2;
            }
            0b10011 => {
                let addr = self.r[13].wrapping_add((op & 0xFF) << 2);
                self.r[(op >> 8 & 7) as usize] = self.rd32(bus, addr);
                cyc = 2;
            }
            0b10100 => {
                self.r[(op >> 8 & 7) as usize] = (pc.wrapping_add(4) & !3).wrapping_add((op & 0xFF) << 2);
            }
            0b10101 => {
                self.r[(op >> 8 & 7) as usize] = self.r[13].wrapping_add((op & 0xFF) << 2);
            }
            0b10110 | 0b10111 => match op >> 8 & 15 {
                0x0 => {
                    let imm = (op & 0x7F) << 2;
                    self.r[13] = if op & 0x80 != 0 { self.r[13].wrapping_sub(imm) } else { self.r[13].wrapping_add(imm) };
                }
                0x2 => {
                    let v = self.r[rm3];
                    self.r[rd] = match op >> 6 & 3 {
                        0 => v as u16 as i16 as u32,
                        1 => v as u8 as i8 as u32,
                        2 => v & 0xFFFF,
                        _ => v & 0xFF,
                    };
                }
                0x4 | 0x5 => {
                    let list = op & 0x1FF;
                    let count = list.count_ones();
                    let mut addr = self.r[13].wrapping_sub(4 * count);
                    self.r[13] = addr;
                    for i in 0..8 {
                        if list >> i & 1 != 0 {
                            bus.write32(addr, self.r[i]);
                            addr = addr.wrapping_add(4);
                        }
                    }
                    if list & 0x100 != 0 {
                        bus.write32(addr, self.r[14]);
                    }
                    cyc = 1 + count;
                }
                0x6 => {
                    if op & 0xFFEF == 0xB662 {
                        self.primask = op & 0x10 != 0;
                        self.irq_check = true;
                    } else {
                        self.fault(bus, pc, FaultKind::UndefinedInstruction(op));
                        return;
                    }
                }
                0xA => {
                    let v = self.r[rm3];
                    self.r[rd] = match op >> 6 & 3 {
                        0 => v.swap_bytes(),
                        1 => (v & 0xFF00_FF00) >> 8 | (v & 0x00FF_00FF) << 8,
                        3 => (v as u16).swap_bytes() as i16 as u32,
                        _ => {
                            self.fault(bus, pc, FaultKind::UndefinedInstruction(op));
                            return;
                        }
                    };
                }
                0xC | 0xD => {
                    let list = op & 0x1FF;
                    let count = list.count_ones();
                    let mut addr = self.r[13];
                    for i in 0..8 {
                        if list >> i & 1 != 0 {
                            self.r[i] = bus.read32(addr);
                            addr = addr.wrapping_add(4);
                        }
                    }
                    cyc = 1 + count;
                    if list & 0x100 != 0 {
                        let target = bus.read32(addr);
                        self.r[13] = addr.wrapping_add(4);
                        bus.add_cycles(2 + count);
                        if self.branch_exchange(bus, target) {
                            self.r[15] = target & !1;
                        }
                        return;
                    }
                    self.r[13] = addr;
                }
                0xE => {
                    self.halt = Some(Halt::Bkpt { pc });
                    bus.request_break();
                    return;
                }
                0xF => {
                    if op & 0xF != 0 {
                        self.fault(bus, pc, FaultKind::UndefinedInstruction(op));
                        return;
                    }
                    if op == 0xBF30 && self.pending & self.enabled == 0 {
                        // WFI: nothing can happen before the next bus event
                        let idle = bus.deadline().saturating_sub(bus.cycles());
                        cyc = idle.min(u32::MAX as u64).max(1) as u32;
                    }
                }
                _ => {
                    self.fault(bus, pc, FaultKind::UndefinedInstruction(op));
                    return;
                }
            },
            0b11000 => {
                let rn = (op >> 8 & 7) as usize;
                let mut addr = self.r[rn];
                let list = op & 0xFF;
                for i in 0..8 {
                    if list >> i & 1 != 0 {
                        self.wr32(bus, addr, self.r[i]);
                        addr = addr.wrapping_add(4);
                    }
                }
                self.r[rn] = addr;
                cyc = 1 + list.count_ones();
            }
            0b11001 => {
                let rn = (op >> 8 & 7) as usize;
                let mut addr = self.r[rn];
                let list = op & 0xFF;
                for i in 0..8 {
                    if list >> i & 1 != 0 {
                        self.r[i] = self.rd32(bus, addr);
                        addr = addr.wrapping_add(4);
                    }
                }
                if list >> rn & 1 == 0 {
                    self.r[rn] = addr;
                }
                cyc = 1 + list.count_ones();
            }
            0b11010 | 0b11011 => {
                let cond = op >> 8 & 15;
                if cond == 14 {
                    self.fault(bus, pc, FaultKind::UndefinedInstruction(op));
                    return;
                }
                if cond == 15 {
                    bus.add_cycles(1);
                    let limit = if self.primask { self.cur_prio.min(0) } else { self.cur_prio };
                    if self.exc_prio(EXC_SVCALL) < limit {
                        self.exception_entry(bus, EXC_SVCALL, next);
                    } else {
                        self.fault(bus, pc, FaultKind::SvcMasked);
                    }
                    return;
                }
                if self.cond(cond) {
                    next = pc.wrapping_add(4).wrapping_add(((op as u8 as i8 as i32) << 1) as u32);
                    cyc = 2;
                }
            }
            0b11100 => {
                let off = ((op << 21) as i32) >> 20;
                next = pc.wrapping_add(4).wrapping_add(off as u32);
                cyc = 2;
            }
            0b11110 => {
                let op2 = bus.fetch16(pc.wrapping_add(2)) as u32;
                next = pc.wrapping_add(4);
                if op2 & 0xD000 == 0xD000 {
                    // BL
                    let s = op >> 10 & 1;
                    let i1 = !(op2 >> 13 ^ s) & 1;
                    let i2 = !(op2 >> 11 ^ s) & 1;
                    let imm = s << 24 | i1 << 23 | i2 << 22 | (op & 0x3FF) << 12 | (op2 & 0x7FF) << 1;
                    let off = ((imm << 7) as i32) >> 7;
                    self.r[14] = next | 1;
                    next = next.wrapping_add(off as u32);
                    cyc = 3;
                } else if op & 0xFFF0 == 0xF380 && op2 & 0xFF00 == 0x8800 {
                    let v = self.r[(op & 15) as usize];
                    self.msr(op2 & 0xFF, v);
                    cyc = 3;
                } else if op == 0xF3EF && op2 & 0xF000 == 0x8000 {
                    let v = self.mrs(op2 & 0xFF);
                    self.r[(op2 >> 8 & 15) as usize] = v;
                    cyc = 3;
                } else if op == 0xF3BF && op2 & 0xFF00 == 0x8F00 {
                    cyc = 3;
                } else {
                    self.fault(bus, pc, FaultKind::UndefinedInstruction(op << 16 | op2));
                    return;
                }
            }
            _ => {
                self.fault(bus, pc, FaultKind::UndefinedInstruction(op));
                return;
            }
        }
        bus.add_cycles(cyc);
        if let Some(kind) = self.pending_fault.take() {
            self.fault(bus, pc, kind);
            return;
        }
        self.r[15] = next;
    }

    #[inline(always)]
    fn data_processing(&mut self, op: u32) {
        let rd = (op & 7) as usize;
        let a = self.r[rd];
        let b = self.r[(op >> 3 & 7) as usize];
        match op >> 6 & 15 {
            0 => {
                self.r[rd] = a & b;
                self.set_nz(a & b);
            }
            1 => {
                self.r[rd] = a ^ b;
                self.set_nz(a ^ b);
            }
            2 => {
                let n = b & 0xFF;
                let res = if n == 0 {
                    a
                } else if n < 32 {
                    self.c = a >> (32 - n) & 1 != 0;
                    a << n
                } else {
                    self.c = n == 32 && a & 1 != 0;
                    0
                };
                self.r[rd] = res;
                self.set_nz(res);
            }
            3 => {
                let n = b & 0xFF;
                let res = if n == 0 {
                    a
                } else if n < 32 {
                    self.c = a >> (n - 1) & 1 != 0;
                    a >> n
                } else {
                    self.c = n == 32 && a >> 31 != 0;
                    0
                };
                self.r[rd] = res;
                self.set_nz(res);
            }
            4 => {
                let n = b & 0xFF;
                let res = if n == 0 {
                    a
                } else if n < 32 {
                    self.c = a >> (n - 1) & 1 != 0;
                    ((a as i32) >> n) as u32
                } else {
                    self.c = a >> 31 != 0;
                    ((a as i32) >> 31) as u32
                };
                self.r[rd] = res;
                self.set_nz(res);
            }
            5 => self.r[rd] = self.add_with_carry(a, b, self.c),
            6 => self.r[rd] = self.add_with_carry(a, !b, self.c),
            7 => {
                let n = b & 0xFF;
                let res = if n == 0 {
                    a
                } else {
                    let res = a.rotate_right(n & 31);
                    self.c = res >> 31 != 0;
                    res
                };
                self.r[rd] = res;
                self.set_nz(res);
            }
            8 => self.set_nz(a & b),
            9 => self.r[rd] = self.add_with_carry(!b, 0, true),
            10 => {
                self.add_with_carry(a, !b, true);
            }
            11 => {
                self.add_with_carry(a, b, false);
            }
            12 => {
                self.r[rd] = a | b;
                self.set_nz(a | b);
            }
            13 => {
                let res = a.wrapping_mul(b);
                self.r[rd] = res;
                self.set_nz(res);
            }
            14 => {
                self.r[rd] = a & !b;
                self.set_nz(a & !b);
            }
            _ => {
                self.r[rd] = !b;
                self.set_nz(!b);
            }
        }
    }

    fn mrs(&self, sysm: u32) -> u32 {
        match sysm {
            0..=7 => {
                let mut v = 0;
                if sysm & 1 != 0 {
                    v |= self.ipsr;
                }
                if sysm & 4 == 0 {
                    v |= self.xpsr() & 0xF000_0000;
                }
                v
            }
            8 => self.msp(),
            9 => self.psp(),
            16 => self.primask as u32,
            20 => (self.spsel as u32) << 1,
            _ => 0,
        }
    }

    fn msr(&mut self, sysm: u32, v: u32) {
        match sysm {
            0..=3 => {
                self.n = v >> 31 != 0;
                self.z = v >> 30 & 1 != 0;
                self.c = v >> 29 & 1 != 0;
                self.v = v >> 28 & 1 != 0;
            }
            8 => {
                if self.ipsr != 0 || !self.spsel { self.r[13] = v & !3 } else { self.banked_sp = v & !3 }
            }
            9 => {
                if self.ipsr != 0 || !self.spsel { self.banked_sp = v & !3 } else { self.r[13] = v & !3 }
            }
            16 => {
                self.primask = v & 1 != 0;
                self.irq_check = true;
            }
            20 => {
                let spsel = v & 2 != 0;
                if self.ipsr == 0 && spsel != self.spsel {
                    std::mem::swap(&mut self.r[13], &mut self.banked_sp);
                    self.spsel = spsel;
                }
            }
            _ => {}
        }
    }
}

const fn always_enabled() -> u64 {
    // system exceptions cannot be disabled; interrupts start disabled
    0xFFFF
}
