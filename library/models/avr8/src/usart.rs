//! USARTs in asynchronous mode, and as SPI master (chapters "USART0" and "USART in SPI Mode").
//!
//! Whole characters travel over the board. One is handed over when its last stop bit ends.
use crate::chip::Chip;
use crate::events::{NEVER, slot};
use crate::map::UsartReg;
use crate::ports::{Output, Signal};
use crate::soc::Soc;
use avr::Cycles;
use board::{Kind, PinId, SerialByte, Severity};

const RXC: u8 = 0x80;
const TXC: u8 = 0x40;
const UDRE: u8 = 0x20;
const FE: u8 = 0x10;
const DOR: u8 = 0x08;
const UPE: u8 = 0x04;
const U2X: u8 = 0x02;
const RXEN: u8 = 0x10;
const TXEN: u8 = 0x08;

#[derive(Debug)]
pub(crate) struct Usart {
    n: u8,
    /// Addresses of UCSRnA, B, C and UBRRnL, H.
    a: u16,
    b: u16,
    c: u16,
    rate: [u16; 2],
    /// Received characters with their error bits. The third one is the shift register.
    received: Vec<(u8, u8)>,
    waiting: Option<u8>,
    shifting: Option<u8>,
    listens: Option<(PinId, u32)>,
    sources: [Option<usize>; 3],
}

impl Usart {
    pub fn all(chip: &Chip) -> Vec<Self> {
        let sources = crate::map::sources(chip);
        (0..4)
            .filter(|n| chip.register(&format!("UDR{n}")).is_some())
            .map(|n| {
                let address = |name: &str| chip.address(&name.replace('n', &n.to_string()));
                let source = |what: &str| {
                    let number = chip.interrupt(&[format!("USART{n}_{what}").as_str(), format!("USART_{what}").as_str()])?;
                    sources.iter().position(|source| source.number == number)
                };
                Self {
                    n: n as u8,
                    a: address("UCSRnA"),
                    b: address("UCSRnB"),
                    c: address("UCSRnC"),
                    rate: [address("UBRRnL"), address("UBRRnH")],
                    received: Vec::with_capacity(3),
                    waiting: None,
                    shifting: None,
                    listens: None,
                    sources: [source("RX"), source("UDRE"), source("TX")],
                }
            })
            .collect()
    }
}

impl Soc {
    fn usart_index(&self, n: u8) -> usize {
        self.usarts.iter().position(|usart| usart.n == n).unwrap_or(0)
    }
    fn usart_on(&self, n: usize, bit: u8) -> bool {
        self.reg(self.usarts[n].b) & bit != 0
    }
    /// UMSELn = 3.
    fn usart_is_spi(&self, n: usize) -> bool {
        self.reg(self.usarts[n].c) >> 6 == 3
    }
    /// Cycles of a bit (table "Equations for Calculating Baud Rate Register Setting").
    fn usart_bit(&self, n: usize) -> Cycles {
        let u = &self.usarts[n];
        let rate = Cycles::from(u16::from_le_bytes([self.reg(u.rate[0]), self.reg(u.rate[1])]));
        let clocks = if self.usart_is_spi(n) {
            2
        } else if self.reg(u.a) & U2X != 0 {
            8
        } else {
            16
        };
        clocks * (rate + 1)
    }
    fn usart_baud(&self, n: usize) -> u32 {
        (self.clock.hz() / self.usart_bit(n)) as u32
    }
    fn usart_bits(&self, n: usize) -> u8 {
        let u = &self.usarts[n];
        match self.reg(u.b) & 4 | self.reg(u.c) >> 1 & 3 {
            7 => 9,
            size => 5 + (size & 3),
        }
    }
    /// Start, data, parity and stop bits.
    fn usart_frame(&self, n: usize) -> Cycles {
        if self.usart_is_spi(n) {
            return 8;
        }
        let c = self.reg(self.usarts[n].c);
        2 + Cycles::from(self.usart_bits(n)) + Cycles::from(c >> 5 & 1) + Cycles::from(c >> 3 & 1)
    }

    // ---- pads --------------------------------------------------------------------------------------------
    pub fn usart_output(&self, n: u8) -> Option<Output> {
        // the line rests high, and characters are sent on top of that
        self.usart_on(self.usart_index(n), TXEN).then_some(Output::High)
    }
    pub fn usart_receives(&self, n: u8) -> bool {
        self.usart_on(self.usart_index(n), RXEN)
    }
    /// Tells the board at what speed the receiver listens, for characters that somebody makes of single edges.
    pub fn usart_listen(&mut self, n: usize) {
        let receives = self.usart_on(n, RXEN) && !self.usart_is_spi(n) && !self.ports.floating;
        let pin = self.ports.pin_with(Signal::Receive(self.usarts[n].n)).filter(|_| receives);
        let new = pin.map(|pin| (pin, self.usart_baud(n)));
        let old = std::mem::replace(&mut self.usarts[n].listens, new);
        if old == new {
            return;
        }
        if let Some((pin, _)) = old {
            self.fabric.listen(pin, None);
        }
        if let Some((pin, baud)) = new {
            self.fabric.listen(pin, Some((baud, false)));
        }
    }

    // ---- registers ---------------------------------------------------------------------------------------
    pub fn usart_write(&mut self, n: u8, register: UsartReg, address: u16, value: u8) {
        let n = self.usart_index(n);
        match register {
            UsartReg::Data => return self.usart_put(n, value),
            UsartReg::Status => {
                // TXC is cleared by writing a one, and only U2X and MPCM can be written
                let old = self.reg(address);
                self.set_reg(address, old & !(U2X | 1) & !(value & TXC) | value & (U2X | 1));
                self.relist(address);
            }
            UsartReg::Setup => self.usart_setup(n, address, value),
        }
        self.usart_listen(n);
    }
    fn usart_setup(&mut self, n: usize, address: u16, value: u8) {
        let old = self.reg(address);
        self.set_reg(address, value);
        let Usart { n: name, b, c, .. } = self.usarts[n];
        if address == c && value >> 6 == 1 {
            self.unmodelled("the synchronous mode of the USART");
        }
        if address != b {
            return;
        }
        self.relist(address);
        if old & !value & RXEN != 0 {
            // switching the receiver off empties it
            self.usarts[n].received.clear();
            self.usart_show(n);
        }
        if (old ^ value) & RXEN != 0 {
            self.signal_apply(Signal::Receive(name));
        }
        if (old ^ value) & TXEN != 0 {
            self.signal_apply(Signal::Transmit(name));
        }
    }
    /// The program writes UDRn.
    fn usart_put(&mut self, n: usize, value: u8) {
        let u = &mut self.usarts[n];
        if u.waiting.is_some() {
            return; // "data written to UDRn when the UDREn Flag is not set, will be ignored"
        }
        u.waiting = Some(value);
        let empty = u.sources[1];
        self.lower(empty);
        if self.usarts[n].shifting.is_none() {
            self.usart_load(n);
        }
    }
    /// The next character goes to the shift register.
    fn usart_load(&mut self, n: usize) {
        if !self.usart_on(n, TXEN) {
            return;
        }
        let Some(value) = self.usarts[n].waiting.take() else { return };
        self.usarts[n].shifting = Some(value);
        let end = self.now + self.usart_frame(n) * self.usart_bit(n);
        self.events.set(slot::USART + n, end);
        self.raise(self.usarts[n].sources[1]);
    }
    /// A character has left.
    pub fn usart_event(&mut self, n: usize) {
        let Some(value) = self.usarts.get_mut(n).and_then(|u| u.shifting.take()) else { return };
        if self.usart_is_spi(n) {
            self.usart_spi(n, value);
        } else if let Some(pin) = self.ports.pin_with(Signal::Transmit(self.usarts[n].n)) {
            let byte = self.usart_encode(n, value);
            self.fabric.advance_to(self.ns());
            self.fabric.send_serial(pin, byte);
            self.pump();
        }
        if self.usarts[n].waiting.is_some() {
            self.usart_load(n);
        } else {
            self.events.set(slot::USART + n, NEVER);
            self.raise(self.usarts[n].sources[2]);
        }
    }
    fn usart_encode(&mut self, n: usize, value: u8) -> SerialByte {
        let c = self.reg(self.usarts[n].c);
        if self.usart_bits(n) != 8 {
            self.unmodelled("characters of other than 8 bits");
        }
        SerialByte {
            value,
            baud: self.usart_baud(n),
            inverted: false,
            two_stop_bits: c & 8 != 0,
            even_parity: c >> 4 & 3 == 2,
            odd_parity: c >> 4 & 3 == 3,
        }
    }

    // ---- receiver ----------------------------------------------------------------------------------------
    /// A character has arrived at a pin.
    pub fn usart_hear(&mut self, pin: PinId, byte: SerialByte) {
        let Some(n) = (0..self.usarts.len()).find(|n| self.ports.pin_with(Signal::Receive(self.usarts[*n].n)) == Some(pin))
        else {
            return;
        };
        if !self.usart_on(n, RXEN) || self.io_clock_is_off() || self.usart_is_spi(n) {
            return;
        }
        let baud = self.usart_baud(n);
        let name = format!("USART{}", self.usarts[n].n);
        // table "Recommended Maximum Receiver Baud Rate Error": 3.8 % in total for ten bits
        if byte.inverted || f64::from(byte.baud.abs_diff(baud)) > 0.038 * f64::from(baud) {
            let (chip, theirs) = (self.name.clone(), byte.baud);
            self.fabric.report(Severity::Info, Kind::Signal, &[&chip, &name], || {
                let inverted = if byte.inverted { ", inverted" } else { "" };
                format!(
                    "{name} of {chip} listens at {baud} baud but hears characters at {theirs} baud{inverted}; it receives garbage"
                )
            });
            let heard = byte.heard_at(baud, false);
            return self.usart_receive(n, heard.unwrap_or(0), if heard.is_none() { FE } else { 0 });
        }
        let own = self.usart_encode(n, byte.value);
        let has_parity = |byte: &SerialByte| byte.even_parity || byte.odd_parity;
        let mut errors = 0;
        if (own.even_parity, own.odd_parity) != (byte.even_parity, byte.odd_parity) {
            // one of the two takes the parity bit for the stop bit or the other way round
            let ones = byte.value.count_ones() % 2 == 1;
            let sent = if has_parity(&byte) { ones != byte.odd_parity } else { true };
            let wanted = if has_parity(&own) { ones != own.odd_parity } else { true };
            errors = if sent == wanted {
                0
            } else if has_parity(&own) {
                UPE
            } else {
                FE
            };
            let chip = self.name.clone();
            self.fabric.report(Severity::Info, Kind::Signal, &[&chip, &name], || {
                format!("{name} of {chip} hears characters with another parity setting than its own")
            });
        }
        self.usart_receive(n, byte.value, errors);
    }
    fn usart_receive(&mut self, n: usize, value: u8, errors: u8) {
        let u = &mut self.usarts[n];
        if u.received.len() == 3 {
            // two in the buffer and one in the shift register: that one is lost, and the next to be read after them says so
            u.received[2] = (value, errors | DOR);
        } else {
            u.received.push((value, errors));
        }
        self.usart_show(n);
    }
    /// RXC and the errors of the character that is read next.
    fn usart_show(&mut self, n: usize) {
        let u = &self.usarts[n];
        let (address, source) = (u.a, u.sources[0]);
        let next = u.received.first().map_or(0, |(_, errors)| RXC | errors);
        let old = self.reg(address);
        self.set_reg(address, old & !(RXC | FE | DOR | UPE) | next);
        if let Some(source) = source {
            self.refresh_source(source);
        }
    }
    /// The program reads UDRn.
    pub fn usart_take(&mut self, n: u8) -> u8 {
        let n = self.usart_index(n);
        let u = &mut self.usarts[n];
        if u.received.is_empty() {
            return 0;
        }
        let (value, _) = u.received.remove(0);
        self.usart_show(n);
        value
    }

    /// One byte as SPI master: XCKn is the clock, TXDn and RXDn the data.
    fn usart_spi(&mut self, n: usize, value: u8) {
        let u = &self.usarts[n];
        let c = self.reg(u.c);
        let pins =
            [Signal::UsartClock(u.n), Signal::Transmit(u.n), Signal::Receive(u.n)].map(|signal| self.ports.pin_with(signal));
        // UDORD and UCPHA are where UCSZ is in the other modes
        let (reversed, mode) = (c & 4 != 0, (c & 1) << 1 | c >> 1 & 1);
        let order = |value: u8| if reversed { value.reverse_bits() } else { value };
        let hz = self.usart_baud(n);
        self.fabric.advance_to(self.ns());
        let answer = self.fabric.spi_transfer(pins[0], pins[1], pins[2], order(value), hz, mode);
        self.pump();
        if self.usart_on(n, RXEN) {
            self.usart_receive(n, order(answer), 0);
        }
    }

    pub fn usarts_reset(&mut self) {
        for n in 0..self.usarts.len() {
            let u = &mut self.usarts[n];
            u.received.clear();
            (u.waiting, u.shifting) = (None, None);
            let (a, c) = (u.a, u.c);
            self.set_reg(a, UDRE);
            self.set_reg(c, 6);
            self.usart_listen(n);
        }
    }
}
