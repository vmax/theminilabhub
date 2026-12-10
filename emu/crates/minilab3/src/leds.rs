//! The chain of 12 WS2812-compatible RGB LEDs, decoded from the timer compare values the
//! firmware pushes out by DMA (one value per 1.25 us bit slot).

pub const LED_COUNT: usize = 12;

/// Where each LED of the chain sits on the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Led {
    Shift,
    OctDown,
    Hold,
    OctUp,
    Pad(u8),
}

/// Chain order as wired on the board (docs/hardware-rev-a.md): the data line reaches
/// Oct+, Hold, Shift, Oct- and then pads 1..8.
pub const CHAIN: [Led; LED_COUNT] = [
    Led::OctUp,
    Led::Hold,
    Led::Shift,
    Led::OctDown,
    Led::Pad(0),
    Led::Pad(1),
    Led::Pad(2),
    Led::Pad(3),
    Led::Pad(4),
    Led::Pad(5),
    Led::Pad(6),
    Led::Pad(7),
];

#[derive(Clone, Default)]
pub struct LedChain {
    /// Colour of each LED in chain order, as (r, g, b).
    pub chain: [[u8; 3]; LED_COUNT],
    /// Full 12-LED frames decoded.
    pub frames: u64,
    /// Bursts that did not decode to whole LEDs (wrong length or pulse widths).
    pub malformed: u64,
}

impl LedChain {
    /// `values` are the high times of consecutive bit slots, `period` the slot length, both
    /// in timer ticks. A zero keeps the line low (reset / latch).
    pub fn burst(&mut self, period: u32, values: &[u32]) {
        let bits: Vec<bool> = values.iter().take_while(|&&v| v != 0).map(|&v| v * 2 > period * 3 / 4).collect();
        // WS2812 thresholds: a "0" is high for ~0.4 us (about 1/4 slot), a "1" for ~0.8 us
        let plausible = values.iter().take_while(|&&v| v != 0).all(|&v| v < period);
        if bits.len() % 24 != 0 || bits.is_empty() || !plausible {
            self.malformed += 1;
            return;
        }
        for (i, led) in bits.chunks(24).enumerate().take(LED_COUNT) {
            let byte = |k: usize| led[k * 8..k * 8 + 8].iter().fold(0u8, |v, &b| v << 1 | b as u8);
            self.chain[i] = [byte(1), byte(0), byte(2)]; // wire order is G, R, B
        }
        if bits.len() >= 24 * LED_COUNT {
            self.frames += 1;
        }
    }

    pub fn get(&self, led: Led) -> [u8; 3] {
        self.chain[CHAIN.iter().position(|&l| l == led).unwrap()]
    }

    /// Colours in panel order: Shift, Hold, Oct-, Oct+, then pads 1..8.
    pub fn panel(&self) -> [[u8; 3]; LED_COUNT] {
        let mut out = [[0; 3]; LED_COUNT];
        let order = [Led::Shift, Led::Hold, Led::OctDown, Led::OctUp];
        for (i, l) in order.iter().enumerate() {
            out[i] = self.get(*l);
        }
        for p in 0..8 {
            out[4 + p] = self.get(Led::Pad(p as u8));
        }
        out
    }
}
