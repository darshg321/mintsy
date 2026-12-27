//! A channel as a UART: characters, modem lines, flow control. FT2232H datasheet, 3.1.4.1 and 4.3.
use super::fifo::Fifo;
use super::pads::Pads;
use board::{Ctx, SerialByte};

/// Pads in this mode.
const TXD: u16 = 1 << 0;
pub(super) const RXD: usize = 1;
const RTS: u16 = 1 << 2;
const CTS: u16 = 1 << 3;
const DTR: u16 = 1 << 4;
const DSR: u16 = 1 << 5;
const DCD: u16 = 1 << 6;
const RI: u16 = 1 << 7;

/// `SET_FLOW_CTRL`, high byte of the index.
const RTS_CTS: u8 = 1;
const DTR_DSR: u8 = 2;
const XON_XOFF: u8 = 4;
/// Room left for characters that are on their way when the other side is told to stop. Not verified.
const NEARLY_FULL: usize = 32;

/// Second status byte.
const OVERRUN: u8 = 0x02;
const PARITY: u8 = 0x04;
const FRAMING: u8 = 0x08;
const SENDER_EMPTY: u8 = 0x60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Parity {
    #[default]
    None,
    Odd,
    Even,
    Mark,
    Space,
}

impl Parity {
    /// The parity bit that belongs to this character.
    fn bit(self, value: u8) -> Option<bool> {
        let odd = value.count_ones() % 2 == 1;
        match self {
            Self::None => None,
            Self::Odd => Some(!odd),
            Self::Even => Some(odd),
            Self::Mark => Some(true),
            Self::Space => Some(false),
        }
    }
}

pub(super) struct Uart {
    token: u32,
    /// 0 until the computer has set it. The chip does not listen before that: what a real one hears then is noise that
    /// the driver throws away when it opens the port.
    pub baud: u32,
    seven_bits: bool,
    parity: Parity,
    two_stop: bool,
    sends_break: bool,
    flow: u8,
    xon: u8,
    xoff: u8,
    held: bool,
    pub dtr: bool,
    pub rts: bool,
    /// Sends the buffer to the computer when it arrives.
    event: Option<u8>,
    sending: Option<SerialByte>,
    errors: u8,
}

impl Uart {
    pub fn new(token: u32) -> Self {
        Self {
            token,
            baud: 0,
            seven_bits: false,
            parity: Parity::None,
            two_stop: false,
            sends_break: false,
            flow: 0,
            xon: 0x11,
            xoff: 0x13,
            held: false,
            dtr: false,
            rts: false,
            event: None,
            sending: None,
            errors: 0,
        }
    }
    /// What the reset request does. Speed and data format stay.
    pub fn reset(&mut self) {
        let Self { token, baud, seven_bits, parity, two_stop, .. } = *self;
        *self = Self { baud, seven_bits, parity, two_stop, ..Self::new(token) };
    }

    // ---- requests of the computer --------------------------------------------------------------------------
    pub fn set_format(&mut self, value: u16) {
        self.seven_bits = value & 0xFF == 7;
        self.parity = match value >> 8 & 7 {
            1 => Parity::Odd,
            2 => Parity::Even,
            3 => Parity::Mark,
            4 => Parity::Space,
            _ => Parity::None,
        };
        self.two_stop = value >> 11 & 3 != 0;
        self.sends_break = value >> 14 & 1 != 0;
    }
    pub fn set_flow(&mut self, flow: u8, characters: u16) {
        self.flow = flow;
        [self.xon, self.xoff] = characters.to_le_bytes();
        self.held = false;
    }
    pub fn set_lines(&mut self, value: u16) {
        let [levels, mask] = value.to_le_bytes();
        if mask & 1 != 0 {
            self.dtr = levels & 1 != 0;
        }
        if mask & 2 != 0 {
            self.rts = levels & 2 != 0;
        }
    }
    pub fn set_event(&mut self, value: u16) {
        self.event = (value & 0x100 != 0).then_some(value as u8);
    }

    // ---- pins ------------------------------------------------------------------------------------------------
    /// Levels and directions of the data bus.
    pub fn drive(&self, ctx: &mut Ctx, pads: &mut Pads, fifo: &Fifo) {
        let room = fifo.room() > NEARLY_FULL;
        let rts = if self.flow & RTS_CTS != 0 { room } else { self.rts };
        let dtr = if self.flow & DTR_DSR != 0 { room } else { self.dtr };
        let high = |on: bool, pad: u16| if on { pad } else { 0 };
        let out = high(!self.sends_break, TXD) | high(!rts, RTS) | high(!dtr, DTR);
        pads.out = pads.out & 0xFF00 | out;
        pads.dir = pads.dir & 0xFF00 | TXD | RTS | DTR;
        pads.apply(ctx);
    }
    pub fn listen(&self, ctx: &mut Ctx, pads: &Pads) {
        if let Some(pin) = pads.pin(RXD).filter(|_| self.baud > 0) {
            ctx.listen(pin, self.baud, false);
        }
    }
    /// Modem status and line status of a packet. Lines are low when active.
    pub fn status(&mut self, seen: u16, fifo: &Fifo) -> [u8; 2] {
        let active = |pad: u16, bit: u8| if seen & pad == 0 { bit } else { 0 };
        let modem = active(CTS, 0x10) | active(DSR, 0x20) | active(RI, 0x40) | active(DCD, 0x80);
        let empty = if fifo.to_chip.is_empty() && self.sending.is_none() { SENDER_EMPTY } else { 0 };
        [modem, std::mem::take(&mut self.errors) | empty]
    }

    // ---- characters --------------------------------------------------------------------------------------------
    pub fn is_sending(&self) -> bool {
        self.sending.is_some()
    }
    /// The same levels on the wire as an 8-bit character: a seventh-bit frame has its parity or stop bit there.
    fn frame(&self, value: u8) -> SerialByte {
        let mut byte = SerialByte::new(value, self.baud);
        let mut parity = self.parity.bit(if self.seven_bits { value & 0x7F } else { value });
        if self.seven_bits {
            byte.value = value & 0x7F | u8::from(parity.take().unwrap_or(true)) << 7;
        }
        // mark and space are whichever of even and odd gives that bit
        let odd = byte.value.count_ones() % 2 == 1;
        (byte.even_parity, byte.odd_parity) = (parity == Some(odd), parity == Some(!odd));
        byte.two_stop_bits = self.two_stop;
        byte
    }
    pub fn run(&mut self, ctx: &mut Ctx, pads: &Pads, fifo: &mut Fifo) {
        let clear = |flow: u8, pad: usize| self.flow & flow == 0 || !pads.level(ctx, pad);
        let blocked = self.sends_break || self.held || !clear(RTS_CTS, 3) || !clear(DTR_DSR, 5);
        if self.sending.is_some() || self.baud == 0 || blocked {
            return;
        }
        if let Some(value) = fifo.to_chip.pop_front() {
            let byte = self.frame(value);
            self.sending = Some(byte);
            ctx.after(byte.duration(), self.token);
        }
    }
    /// The character is out.
    pub fn on_timer(&mut self, ctx: &mut Ctx, pads: &Pads, fifo: &mut Fifo) {
        if let (Some(byte), Some(pin)) = (self.sending.take(), pads.pin(0)) {
            ctx.send_serial(pin, byte);
        }
        self.run(ctx, pads, fifo);
    }
    pub fn abort(&mut self, ctx: &mut Ctx) {
        ctx.cancel(self.token);
        self.sending = None;
    }

    pub fn on_serial(&mut self, fifo: &mut Fifo, byte: SerialByte) {
        if self.baud == 0 {
            return;
        }
        // The bit after the data, as the sender made it. A sender without parity has its stop bit there.
        let odd = byte.value.count_ones() % 2 == 1;
        let extra = if byte.even_parity { odd } else { !byte.odd_parity || !odd };
        let mut value = byte.value;
        let expected = if self.seven_bits {
            value &= 0x7F;
            let expected = self.parity.bit(value);
            (expected, byte.value & 0x80 != 0)
        } else {
            (self.parity.bit(value), extra)
        };
        match expected {
            (Some(wanted), got) if wanted != got => self.errors |= PARITY,
            (None, false) => self.errors |= FRAMING,
            _ => {}
        }
        if self.flow & XON_XOFF != 0 && (value == self.xon || value == self.xoff) {
            self.held = value == self.xoff;
            return;
        }
        if !fifo.push(value) {
            self.errors |= OVERRUN;
        }
        fifo.flush |= self.event == Some(value);
    }
}
