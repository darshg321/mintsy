//! SPI, master and slave (chapter "SPI – Serial Peripheral Interface").
use crate::chip::Chip;
use crate::events::slot;
use crate::ports::{Output, Signal};
use crate::soc::Soc;
use avr::Cycles;
use board::PinId;

const SPE: u8 = 0x40;
const DORD: u8 = 0x20;
const MSTR: u8 = 0x10;
const SPIF: u8 = 0x80;
const WCOL: u8 = 0x40;

#[derive(Debug)]
pub(crate) struct Spi {
    control: u16,
    status: u16,
    source: Option<usize>,
    /// The byte on its way out.
    sending: Option<u8>,
    received: u8,
    /// SPSR was read with SPIF set: the next access to SPDR clears it.
    seen: bool,
    /// Slave: bits so far, and the levels that make them.
    bits: u8,
    shift: u8,
}

impl Spi {
    pub fn new(chip: &Chip) -> Self {
        let source = chip.interrupt(&["SPI_STC"]);
        Self {
            control: chip.address("SPCR"),
            status: chip.address("SPSR"),
            source: crate::map::sources(chip).iter().position(|s| Some(s.number) == source),
            sending: None,
            received: 0,
            seen: false,
            bits: 0,
            shift: 0,
        }
    }
}

impl Soc {
    fn spi_on(&self) -> bool {
        self.spi.control != 0 && self.reg(self.spi.control) & SPE != 0
    }
    fn spi_is_master(&self) -> bool {
        self.reg(self.spi.control) & MSTR != 0
    }
    pub fn spi_is_done(&self) -> bool {
        self.reg(self.spi.status) & SPIF != 0
    }
    /// Table "SPI Pin Overrides".
    pub fn spi_output(&self, signal: Signal, output: bool) -> Option<Output> {
        if !self.spi_on() {
            return None;
        }
        let control = self.reg(self.spi.control);
        match (self.spi_is_master(), signal) {
            (true, Signal::SpiClock) => output.then(|| Output::from(control & 8 != 0)),
            (true, Signal::SpiOut) => output.then_some(Output::High),
            (true, Signal::SpiIn) | (false, Signal::SpiClock | Signal::SpiOut | Signal::SpiSelect) => Some(Output::Input),
            (false, Signal::SpiIn) => {
                let selected = self.ports.find(Signal::SpiSelect).is_some_and(|place| !self.ports.level_of(place));
                let bit = if control & DORD != 0 { self.spi.shift & 1 } else { self.spi.shift >> 7 };
                Some(if output && selected { Output::from(bit != 0) } else { Output::Input })
            }
            _ => None,
        }
    }
    fn spi_apply(&mut self) {
        for signal in [Signal::SpiClock, Signal::SpiOut, Signal::SpiIn, Signal::SpiSelect] {
            self.signal_apply(signal);
        }
        // a slave needs the edges of its clock, also if they come from a unit that hands over whole bytes
        let slave = self.spi_on() && !self.spi_is_master();
        for signal in [Signal::SpiClock, Signal::SpiOut] {
            if let Some(pin) = self.ports.pin_with(signal) {
                self.fabric.want_edges(pin, slave);
            }
        }
    }
    pub fn spi_setup(&mut self, address: u16, value: u8) {
        if address == self.spi.status {
            self.set_reg(address, self.reg(address) & !1 | value & 1); // only SPI2X
            return;
        }
        let old = self.reg(address);
        self.set_reg(address, value);
        if (old ^ value) & (SPE | MSTR | 0x0C) != 0 {
            self.spi.bits = 0;
            self.spi_apply();
        }
        if value & SPE == 0 {
            self.spi.sending = None;
        }
        self.relist(address);
        self.spi_check_select();
    }
    /// A master whose SS is an input and low is made a slave by somebody else.
    fn spi_check_select(&mut self) {
        let low_input = self.ports.find(Signal::SpiSelect).is_some_and(|place| !self.ports.level_of(place))
            && !self.signal_is_output(Signal::SpiSelect);
        if self.spi_on() && self.spi_is_master() && low_input {
            self.set_reg(self.spi.control, self.reg(self.spi.control) & !MSTR);
            self.spi_apply();
            self.raise(self.spi.source);
        }
    }
    pub fn spi_selected(&mut self, high: bool) {
        if high {
            self.spi.bits = 0;
        } else {
            self.spi_check_select();
        }
        if self.spi_on() && !self.spi_is_master() {
            self.signal_apply(Signal::SpiIn);
        }
    }

    pub fn spi_status(&mut self) -> u8 {
        let value = self.reg(self.spi.status);
        self.spi.seen = value & (SPIF | WCOL) != 0;
        value
    }
    fn spi_touch(&mut self) {
        if std::mem::take(&mut self.spi.seen) {
            self.set_reg(self.spi.status, self.reg(self.spi.status) & !(SPIF | WCOL));
            self.relist(self.spi.status);
        }
    }
    pub fn spi_take(&mut self) -> u8 {
        self.spi_touch();
        self.spi.received
    }
    pub fn spi_send(&mut self, value: u8) {
        self.spi_touch();
        if !self.spi_on() {
            return;
        }
        if self.spi.sending.is_some() || self.spi.bits != 0 {
            self.set_reg(self.spi.status, self.reg(self.spi.status) | WCOL);
            return;
        }
        if !self.spi_is_master() {
            self.spi.shift = value;
            self.signal_apply(Signal::SpiIn);
            return;
        }
        self.spi.sending = Some(value);
        self.events.set(slot::SPI, self.now + 8 * self.spi_bit());
    }
    /// Cycles of a bit (table "Relationship Between SCK and the Oscillator Frequency").
    fn spi_bit(&self) -> Cycles {
        let divider = [4, 16, 64, 128][usize::from(self.reg(self.spi.control) & 3)];
        if self.reg(self.spi.status) & 1 != 0 { divider / 2 } else { divider }
    }
    /// The last bit is over.
    pub fn spi_event(&mut self) {
        let Some(value) = self.spi.sending.take() else { return };
        let control = self.reg(self.spi.control);
        let output = |soc: &Self, signal: Signal| soc.ports.pin_with(signal).filter(|_| soc.signal_is_output(signal));
        let pins: [Option<PinId>; 3] =
            [output(self, Signal::SpiClock), output(self, Signal::SpiOut), self.ports.pin_with(Signal::SpiIn)];
        let order = |value: u8| if control & DORD != 0 { value.reverse_bits() } else { value };
        let hz = (self.clock.hz() / self.spi_bit()) as u32;
        self.fabric.advance_to(self.ns());
        let answer = self.fabric.spi_transfer(pins[0], pins[1], pins[2], order(value), hz, control >> 2 & 3);
        self.spi.received = order(answer);
        self.pump();
        self.raise(self.spi.source);
    }

    /// A slave hears an edge of its clock.
    pub fn spi_clocked(&mut self, high: bool) {
        let selected = self.ports.find(Signal::SpiSelect).is_some_and(|place| !self.ports.level_of(place));
        if !self.spi_on() || self.spi_is_master() || !selected || self.io_clock_is_off() {
            return;
        }
        let control = self.reg(self.spi.control);
        let (cpol, cpha, reversed) = (control & 8 != 0, control & 4 != 0, control & DORD != 0);
        let leading = high != cpol;
        if leading != cpha {
            let bit = self.ports.find(Signal::SpiOut).is_some_and(|place| self.ports.level_of(place));
            let spi = &mut self.spi;
            // the shift register moves when the bit is taken; the bit that goes out next shows at the other edge
            spi.shift = if reversed { spi.shift >> 1 | u8::from(bit) << 7 } else { spi.shift << 1 | u8::from(bit) };
            spi.bits += 1;
            if spi.bits == 8 {
                (spi.bits, spi.received) = (0, spi.shift);
                self.raise(self.spi.source);
            }
        } else {
            self.signal_apply(Signal::SpiIn);
        }
    }
    pub fn spi_reset(&mut self) {
        self.spi = Spi::new(&self.chip);
    }
}
