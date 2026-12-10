//! SSD1306-compatible 128x32 OLED on SPI, as far as a frame-buffer driver exercises it:
//! the command set that sets up addressing, and display RAM writes.

pub const OLED_W: usize = 128;
pub const OLED_H: usize = 32;

#[derive(Clone)]
pub struct Oled {
    /// Display RAM, 8 pages of 128 columns; bit n of a byte is row `page * 8 + n`.
    ram: [u8; 128 * 8],
    col: u8,
    page: u8,
    col_range: (u8, u8),
    page_range: (u8, u8),
    /// 0 horizontal, 1 vertical, 2 page addressing.
    mode: u8,
    cmd: u8,
    args_left: u8,
    args: [u8; 2],
    nargs: u8,
    pub display_on: bool,
    pub inverted: bool,
    pub contrast: u8,
    /// Complete passes over the addressed window, i.e. full frames received.
    pub frames: u64,
    pub data_bytes: u64,
    /// Command bytes received since reset, for checking the init sequence.
    pub commands: Vec<u8>,
}

impl Default for Oled {
    fn default() -> Self {
        Oled {
            ram: [0; 128 * 8],
            col: 0,
            page: 0,
            col_range: (0, 127),
            page_range: (0, 7),
            mode: 2,
            cmd: 0,
            args_left: 0,
            args: [0; 2],
            nargs: 0,
            display_on: false,
            inverted: false,
            contrast: 0x7F,
            frames: 0,
            data_bytes: 0,
            commands: Vec::new(),
        }
    }
}

impl Oled {
    /// RES# pulled low.
    pub fn reset(&mut self) {
        let frames = self.frames;
        *self = Oled::default();
        self.frames = frames;
    }

    /// One byte clocked in with CS low; `dc` is the level of the D/C# line.
    pub fn spi_byte(&mut self, dc: bool, byte: u8) {
        if dc {
            self.data(byte);
        } else {
            if self.commands.len() < 256 {
                self.commands.push(byte);
            }
            self.command(byte);
        }
    }

    fn data(&mut self, byte: u8) {
        self.data_bytes += 1;
        self.ram[self.page as usize * 128 + self.col as usize] = byte;
        match self.mode {
            0 => {
                if self.col >= self.col_range.1 {
                    self.col = self.col_range.0;
                    if self.page >= self.page_range.1 {
                        self.page = self.page_range.0;
                        self.frames += 1;
                    } else {
                        self.page += 1;
                    }
                } else {
                    self.col += 1;
                }
            }
            1 => {
                if self.page >= self.page_range.1 {
                    self.page = self.page_range.0;
                    if self.col >= self.col_range.1 {
                        self.col = self.col_range.0;
                        self.frames += 1;
                    } else {
                        self.col += 1;
                    }
                } else {
                    self.page += 1;
                }
            }
            _ => self.col = (self.col + 1) & 127,
        }
    }

    fn command(&mut self, byte: u8) {
        if self.args_left > 0 {
            self.args[self.nargs as usize] = byte;
            self.nargs += 1;
            self.args_left -= 1;
            if self.args_left == 0 {
                let a = self.args;
                match self.cmd {
                    0x81 => self.contrast = a[0],
                    0x20 => self.mode = a[0] & 3,
                    0x21 => {
                        self.col_range = (a[0] & 127, a[1] & 127);
                        self.col = a[0] & 127;
                    }
                    0x22 => {
                        self.page_range = (a[0] & 7, a[1] & 7);
                        self.page = a[0] & 7;
                    }
                    _ => {} // multiplex, offset, clock, COM pins, VCOMH, charge pump: no visible effect here
                }
            }
            return;
        }
        self.cmd = byte;
        self.nargs = 0;
        match byte {
            0x81 | 0x20 | 0xA8 | 0xD3 | 0xD5 | 0xD9 | 0xDA | 0xDB | 0x8D => self.args_left = 1,
            0x21 | 0x22 => self.args_left = 2,
            0x00..=0x0F => self.col = self.col & 0x70 | byte & 0x0F,
            0x10..=0x1F => self.col = self.col & 0x0F | (byte & 0x07) << 4,
            0xB0..=0xB7 => self.page = byte & 7,
            0xA6 => self.inverted = false,
            0xA7 => self.inverted = true,
            0xAE => self.display_on = false,
            0xAF => self.display_on = true,
            _ => {} // start line, segment remap, COM scan direction, A4/A5, NOP
        }
    }

    /// The picture as the firmware draws it: `x` left to right, `y` top to bottom, 1 = lit.
    ///
    /// The panel's segment remap and COM scan direction (A1/C8 in the init sequence) undo how
    /// the glass is mounted, so the logical image is simply display RAM in its natural order.
    pub fn pixels(&self) -> [u8; OLED_W * OLED_H] {
        let mut px = [0u8; OLED_W * OLED_H];
        if !self.display_on {
            return px;
        }
        for y in 0..OLED_H {
            for x in 0..OLED_W {
                let lit = self.ram[(y >> 3) * 128 + x] >> (y & 7) & 1 != 0;
                px[y * OLED_W + x] = (lit != self.inverted) as u8;
            }
        }
        px
    }

    /// The picture as text, two display rows per line, for logs and golden files.
    pub fn ascii(&self) -> String {
        let px = self.pixels();
        let mut s = String::with_capacity((OLED_W + 1) * OLED_H / 2);
        for y in (0..OLED_H).step_by(2) {
            for x in 0..OLED_W {
                s.push(match (px[y * OLED_W + x], px[(y + 1) * OLED_W + x]) {
                    (0, 0) => ' ',
                    (1, 0) => '\'',
                    (0, 1) => '.',
                    _ => ':',
                });
            }
            while s.ends_with(' ') {
                s.pop();
            }
            s.push('\n');
        }
        s
    }
}
