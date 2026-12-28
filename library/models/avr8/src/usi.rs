//! Universal serial interface of the ATtiny chips (chapter "USI – Universal Serial Interface"): a shift register and a counter that the
//! program makes an SPI or I2C port of. All of it goes by the edges at the pads, as in the chip.
use crate::chip::Chip;
use crate::ports::{Output, Signal};
use crate::soc::Soc;

const USISIF: u8 = 0x80;
const USIOIF: u8 = 0x40;
const USIPF: u8 = 0x20;
const USIDC: u8 = 0x10;
const USICLK: u8 = 0x02;
const USITC: u8 = 0x01;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Usi {
    control: u16,
    status: u16,
    data: u16,
    buffer: u16,
    start: Option<usize>,
    overflow: Option<usize>,
    /// The bit at the output. It follows the shift register while the clock is at the level before the sampling edge.
    latch: bool,
    /// USICLK was set together with an external clock: the counter goes by USITC and not by the edges.
    strobed: bool,
    /// SCL is held low after a start condition or an overflow.
    holds: bool,
}

impl Usi {
    pub fn new(chip: &Chip) -> Self {
        let sources = crate::map::sources(chip);
        let source = |name: &str| {
            let number = chip.interrupt(&[name])?;
            sources.iter().position(|source| source.number == number)
        };
        Self {
            control: chip.address("USICR"),
            status: chip.address("USISR"),
            data: chip.address("USIDR"),
            buffer: chip.address("USIBR"),
            start: source("USI_START"),
            overflow: source("USI_OVF"),
            latch: true,
            strobed: false,
            holds: false,
        }
    }
}

impl Soc {
    /// USIWM: 0 off, 1 three-wire, 2 and 3 two-wire.
    fn usi_mode(&self) -> u8 {
        if self.usi.control == 0 { 0 } else { self.reg(self.usi.control) >> 4 & 3 }
    }
    /// `output`: DDR makes the pad one, and `high` is its bit in PORT.
    pub fn usi_output(&self, signal: Signal, output: bool, high: bool) -> Option<Output> {
        let open_drain = |low: bool| if low { Output::Low } else { Output::Released };
        match (self.usi_mode(), signal) {
            (1, Signal::UsiOut) => output.then(|| Output::from(self.usi.latch)),
            (2 | 3, Signal::UsiData) => output.then(|| open_drain(!self.usi.latch || !high)),
            (2 | 3, Signal::UsiClock) => output.then(|| open_drain(self.usi.holds || !high)),
            _ => None,
        }
    }
    fn usi_apply(&mut self) {
        for signal in [Signal::UsiOut, Signal::UsiData, Signal::UsiClock] {
            self.signal_apply(signal);
        }
    }
    fn usi_follow(&mut self) {
        let bit = self.reg(self.usi.data) & 0x80 != 0;
        if std::mem::replace(&mut self.usi.latch, bit) != bit {
            self.usi_apply();
        }
    }

    pub fn usi_control(&mut self, address: u16, value: u8) {
        let old = self.reg(address);
        self.set_reg(address, value & !(USICLK | USITC));
        self.relist(address);
        if (old ^ value) & 0x30 != 0 {
            self.usi_apply();
        }
        self.usi.strobed = value & USICLK != 0;
        // USICLK shifts by hand, but with an external clock chosen it only says that USITC counts
        match value >> 2 & 3 {
            0 if value & USICLK != 0 => {
                self.usi_shift();
                self.usi_count();
                self.usi_follow();
            }
            1 => self.unmodelled("the USI with Timer/Counter 0 as its clock"),
            2 | 3 if value & (USICLK | USITC) == USICLK | USITC => self.usi_count(),
            _ => {}
        }
        if value & USITC != 0
            && let Some((port, bit)) = self.ports.find(Signal::UsiClock)
        {
            self.port_toggle(port, 1 << bit);
        }
    }
    pub fn usi_status(&mut self, address: u16, value: u8) {
        let flags = self.reg(address) & !(value & (USISIF | USIOIF | USIPF));
        self.set_reg(address, flags & 0xF0 | value & 15);
        self.relist(address);
        let holds = self.usi.holds && flags & (USISIF | USIOIF) != 0;
        if std::mem::replace(&mut self.usi.holds, holds) != holds {
            self.usi_apply();
        }
    }
    pub fn usi_data(&mut self, address: u16, value: u8) {
        self.set_reg(address, value);
        // the latch is open while the clock rests
        if self.usi_clock_is_before_sampling() {
            self.usi_follow();
        }
    }
    fn usi_clock_is_before_sampling(&self) -> bool {
        let high = self.ports.find(Signal::UsiClock).is_some_and(|place| self.ports.level_of(place));
        match self.reg(self.usi.control) >> 2 & 3 {
            2 => !high,
            3 => high,
            _ => true,
        }
    }

    fn usi_shift(&mut self) {
        let bit = self.ports.find(Signal::UsiData).is_some_and(|place| self.ports.level_of(place));
        let value = self.reg(self.usi.data) << 1 | u8::from(bit);
        self.set_reg(self.usi.data, value);
    }
    fn usi_count(&mut self) {
        let status = self.reg(self.usi.status);
        let count = (status + 1) & 15;
        self.set_reg(self.usi.status, status & 0xF0 | count);
        if count == 0 {
            self.set_reg(self.usi.buffer, self.reg(self.usi.data));
            self.usi.holds = self.usi_mode() == 3;
            self.raise(self.usi.overflow);
            self.usi_apply();
        }
    }
    /// An edge at USCK or SCL.
    pub fn usi_clocked(&mut self, high: bool) {
        let select = self.reg(self.usi.control) >> 2 & 3;
        if self.usi_mode() == 0 || select < 2 {
            return;
        }
        if high == (select == 2) {
            self.usi_shift();
        } else {
            self.usi_follow();
        }
        if !self.usi.strobed {
            self.usi_count();
        }
    }
    /// An edge at SDA: start and stop conditions while SCL is high.
    pub fn usi_data_edge(&mut self, high: bool) {
        let clock = self.ports.find(Signal::UsiClock).is_some_and(|place| self.ports.level_of(place));
        if self.usi_mode() < 2 || !clock {
            return;
        }
        if high {
            self.set_reg(self.usi.status, self.reg(self.usi.status) | USIPF);
        } else {
            self.raise(self.usi.start);
        }
        // USIDC: the data output differs from what is on the wire
        let collision = self.usi.latch != high;
        let status = self.reg(self.usi.status);
        self.set_reg(self.usi.status, status & !USIDC | u8::from(collision) * USIDC);
    }
    pub fn usi_reset(&mut self) {
        self.usi = Usi::new(&self.chip);
    }
}
