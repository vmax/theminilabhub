//! Azoteq IQS572 trackpad controller on I2C, as far as the firmware exercises it.
//!
//! Behaviour modelled (IQS5xx-B000 data sheet, and docs/hardware-rev-a.md for the layout):
//! * RDY goes high when a communication window opens and stays high until the master writes
//!   to 0xEEEE and sends a stop ("end communication window"); a plain stop does not close it;
//! * register access is a 16-bit address followed by data; a read without an address starts
//!   at the default read address (register 0x0675);
//! * outside a window the device does not acknowledge, but the attempt forces a window open;
//! * after reset, system info 0 carries SHOW_RESET until 0x0431 bit 7 acknowledges it;
//! * a new report is produced every "active report rate" milliseconds (register 0x057A).
//!
//! The controller runs one-dimensional on this board: both strips share the X axis.

const MEM_SIZE: usize = 0x0700;
const REG_REPORT: usize = 0x000D;
const REG_SYS_CONTROL0: u16 = 0x0431;
const REG_ACTIVE_RATE: usize = 0x057A;
const REG_DEFAULT_READ: usize = 0x0675;
const END_WINDOW: u16 = 0xEEEE;
const NO_FINGER: u16 = 0xFFFF;

const MS: u64 = 1_000_000_000;

#[derive(Clone)]
pub struct Iqs572 {
    mem: Vec<u8>,
    ptr: u16,
    addr_bytes: u8,
    addr_set: bool,
    end_requested: bool,
    in_reset: bool,
    show_reset: bool,
    pub rdy: bool,
    window_opened_ps: u64,
    /// Time at which the next window opens (`u64::MAX` while one is open or in reset).
    pub next_window_ps: u64,
    /// Absolute X of up to two fingers, in the order they touched down.
    pub fingers: [Option<u16>; 2],
    pub windows: u64,
    pub nacks: u64,
}

impl Default for Iqs572 {
    fn default() -> Self {
        let mut s = Iqs572 {
            mem: vec![0; MEM_SIZE],
            ptr: 0,
            addr_bytes: 0,
            addr_set: false,
            end_requested: false,
            in_reset: false,
            show_reset: true,
            rdy: false,
            window_opened_ps: 0,
            next_window_ps: 20 * MS,
            fingers: [None; 2],
            windows: 0,
            nacks: 0,
        };
        s.load_defaults();
        s
    }
}

impl Iqs572 {
    fn load_defaults(&mut self) {
        self.mem.fill(0);
        // product number 58 (IQS572), project 15, firmware 2.1
        self.mem[0..6].copy_from_slice(&[0x00, 58, 0x00, 15, 2, 1]);
        self.mem[REG_ACTIVE_RATE..REG_ACTIVE_RATE + 2].copy_from_slice(&10u16.to_be_bytes());
        self.mem[REG_DEFAULT_READ..REG_DEFAULT_READ + 2].copy_from_slice(&(REG_REPORT as u16).to_be_bytes());
    }

    /// Level of the NRST pin changed (or is being reported again).
    pub fn set_nrst(&mut self, high: bool, now_ps: u64) {
        if !high {
            self.in_reset = true;
            self.rdy = false;
            self.next_window_ps = u64::MAX;
        } else if self.in_reset {
            self.in_reset = false;
            self.load_defaults();
            self.show_reset = true;
            self.addr_set = false;
            self.end_requested = false;
            self.next_window_ps = now_ps + 20 * MS; // boot time before the first window
        }
    }

    /// Open the window that is due.
    pub fn run(&mut self, now_ps: u64) {
        if now_ps >= self.next_window_ps && !self.in_reset {
            self.next_window_ps = u64::MAX;
            self.rdy = true;
            self.window_opened_ps = now_ps;
            self.windows += 1;
            self.latch_report();
        }
    }

    fn latch_report(&mut self) {
        let r = &mut self.mem[REG_REPORT..REG_REPORT + 30];
        r.fill(0);
        r[2] = (self.show_reset as u8) << 7; // system info 0
        let touching: Vec<u16> = self.fingers.iter().flatten().copied().collect();
        r[4] = touching.len() as u8;
        for slot in 0..2 {
            let p = &mut r[9 + slot * 7..16 + slot * 7];
            match touching.get(slot) {
                Some(&x) => {
                    p[0..2].copy_from_slice(&x.to_be_bytes());
                    p[4..6].copy_from_slice(&300u16.to_be_bytes()); // touch strength
                    p[6] = 3; // area
                }
                None => p[0..4].copy_from_slice(&[0xFF; 4]),
            }
        }
    }

    pub fn start(&mut self, read: bool, now_ps: u64) -> bool {
        if self.in_reset {
            return false;
        }
        if !self.rdy {
            // not in a window: no acknowledge, but the device opens one shortly
            self.nacks += 1;
            self.next_window_ps = self.next_window_ps.min(now_ps + MS / 2);
            return false;
        }
        if read {
            if !self.addr_set {
                self.ptr = u16::from_be_bytes([self.mem[REG_DEFAULT_READ], self.mem[REG_DEFAULT_READ + 1]]);
            }
        } else {
            self.addr_bytes = 0;
        }
        true
    }

    pub fn write(&mut self, byte: u8) -> bool {
        match self.addr_bytes {
            0 => {
                self.ptr = (byte as u16) << 8;
                self.addr_bytes = 1;
            }
            1 => {
                self.ptr |= byte as u16;
                self.addr_bytes = 2;
                self.addr_set = true;
            }
            _ => {
                if self.ptr == END_WINDOW {
                    self.end_requested = true;
                } else {
                    if self.ptr == REG_SYS_CONTROL0 && byte & 0x80 != 0 {
                        self.show_reset = false; // ACK_RESET
                    }
                    if let Some(m) = self.mem.get_mut(self.ptr as usize) {
                        *m = byte;
                    }
                    self.ptr = self.ptr.wrapping_add(1);
                }
            }
        }
        true
    }

    pub fn read(&mut self) -> u8 {
        let v = self.mem.get(self.ptr as usize).copied().unwrap_or(0);
        self.ptr = self.ptr.wrapping_add(1);
        v
    }

    pub fn stop(&mut self, now_ps: u64) {
        self.addr_set = false;
        self.addr_bytes = 0;
        if self.end_requested {
            self.end_requested = false;
            self.rdy = false;
            let rate = u16::from_be_bytes([self.mem[REG_ACTIVE_RATE], self.mem[REG_ACTIVE_RATE + 1]]).max(1) as u64;
            self.next_window_ps = (self.window_opened_ps + rate * MS).max(now_ps + MS / 2);
        }
    }

    pub fn reg8(&self, addr: u16) -> u8 {
        self.mem[addr as usize]
    }

    pub fn set_finger(&mut self, slot: usize, x: Option<u16>) {
        self.fingers[slot] = x.map(|v| v.min(NO_FINGER - 1));
    }
}
