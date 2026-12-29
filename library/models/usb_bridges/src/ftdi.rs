//! FTDI's USB converters: FT2232H, FT232H, FT4232H and FT232R. The computer sees the real USB device with its
//! descriptors, requests and packets, so its real drivers and programs work with it; on the board side every channel is
//! a UART, eight bit-bang pins or the MPSSE.
mod bitbang;
mod fifo;
mod mpsse;
mod pads;
mod uart;
mod usb;

use crate::usb_front::UsbFront;
use bitbang::BitBang;
use board::{Clock, Control, Ctx, Figures, Kind, Level, Ns, Part, PartSpec, PinId, SerialByte, Severity, UsbFunction};
use fifo::Fifo;
use kit::electrical::wired;
use mpsse::Mpsse;
use pads::Pads;
use serde_json::{Map, Value, json};
use uart::{RXD, Uart};
use usb::{Identity, Order, Question, Reply};

/// Timers of a channel. The engine of whatever mode it is in, the latency timer, enough readings for a packet, and the
/// ends of the two LED pulses.
const ENGINE: u32 = 0;
const LATENCY: u32 = 1;
const READINGS: u32 = 2;
const LEDS: [u32; 2] = [3, 4];
const TIMERS: u32 = 8;

/// FT2232H datasheet, 4.11: a one-shot "so that even a small percentage of data transfer is visible". Its length is not given.
const LED_TIME: Ns = 50_000_000;
/// Bit-bang moves this many bytes per bit time of the UART, with the 3 MHz clock and with the 12 MHz clock. The factors
/// pyftdi uses (`BITBANG_BAUDRATE_RATIO_BASE` and `_HIGH`).
const BYTES_PER_BAUD: [u32; 2] = [16, 5];
const DEFAULT_BAUD: u32 = 9600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Uart,
    BitBang,
    Mpsse,
    /// No computer has configured the device yet. The pads are inputs.
    Off,
    /// One that is not simulated. The pads are inputs too.
    Other,
}

struct Channel {
    letter: char,
    timer: u32,
    pads: Pads,
    fifo: Fifo,
    mode: Mode,
    uart: Uart,
    bits: BitBang,
    has_mpsse: bool,
    mpsse: Mpsse,
    drive_zero: bool,
    /// Bit-bang bytes per second.
    byte_hz: u32,
    /// Pads of the control bus with a job in UART mode: driver enable, receive LED, transmit LED.
    jobs: [Option<usize>; 3],
}

impl Channel {
    fn status(&mut self) -> [u8; 2] {
        self.uart.status(self.pads.seen, &self.fifo)
    }

    fn set_mode(&mut self, ctx: &mut Ctx, mode: Mode, mask: u8) {
        match self.mode {
            Mode::Uart => self.uart.abort(ctx),
            Mode::BitBang => self.bits.abort(ctx),
            Mode::Mpsse => self.mpsse.abort(ctx, &mut self.pads),
            Mode::Off | Mode::Other => {}
        }
        ctx.cancel(self.timer + READINGS);
        self.mode = mode;
        (self.pads.dir, self.pads.open) = (0, 0);
        match mode {
            Mode::Uart => {
                let [enable, receive, transmit] = self.jobs.map(|pad| pad.map_or(0, |pad| 1_u16 << pad));
                self.pads.open = receive | transmit;
                self.pads.dir = enable | receive | transmit;
                self.pads.out = receive | transmit;
                self.uart.drive(ctx, &mut self.pads, &self.fifo);
                self.uart.listen(ctx, &self.pads);
            }
            Mode::BitBang => {
                // Outputs start at the level the pins have. Not specified.
                self.pads.out = self.pads.read(ctx) & 0x00FF;
                self.pads.dir = u16::from(mask);
                self.pads.apply(ctx);
                self.bits.start(ctx, &self.pads, self.byte_hz);
            }
            Mode::Mpsse => {
                // All pads are inputs until the first command that sets them. Not specified.
                self.pads.out = 0;
                self.pads.apply(ctx);
                self.mpsse = Mpsse::new(self.timer + ENGINE, self.drive_zero);
            }
            Mode::Off | Mode::Other => self.pads.apply(ctx),
        }
    }

    /// Works on what the computer sent, as far as it goes without waiting.
    fn run(&mut self, ctx: &mut Ctx) {
        match self.mode {
            Mode::Uart => {
                self.uart.drive(ctx, &mut self.pads, &self.fifo); // RTS# may follow the buffer
                self.uart.run(ctx, &self.pads, &mut self.fifo);
                self.show_sending(ctx);
            }
            Mode::BitBang => self.bits.run(ctx, &self.fifo),
            Mode::Mpsse => self.mpsse.run(ctx, &mut self.pads, &mut self.fifo),
            Mode::Off | Mode::Other => self.fifo.to_chip.clear(),
        }
    }
    fn show_sending(&mut self, ctx: &mut Ctx) {
        if let [Some(enable), ..] = self.jobs {
            self.pads.drive(ctx, enable, self.uart.is_sending());
        }
        if self.uart.is_sending() {
            self.flash(ctx, 1);
        }
    }
    /// 0 for the receive LED, 1 for the transmit LED.
    fn flash(&mut self, ctx: &mut Ctx, led: usize) {
        let Some(pad) = self.jobs[1 + led] else { return };
        if self.pads.out >> pad & 1 == 1 {
            self.pads.drive(ctx, pad, false);
            ctx.after(LED_TIME, self.timer + LEDS[led]);
        }
    }

    /// The computer took data, brought some or asked for some.
    fn on_usb(&mut self, ctx: &mut Ctx) {
        if self.mode == Mode::BitBang {
            self.bits.catch_up(ctx, &self.pads, &mut self.fifo);
        }
        self.run(ctx);
        self.fifo.follow_host(ctx, self.timer + LATENCY);
        self.expect_readings(ctx);
    }
    fn expect_readings(&mut self, ctx: &mut Ctx) {
        let missing = self.fifo.payload().saturating_sub(self.fifo.to_host.len());
        if self.mode == Mode::BitBang
            && missing > 0
            && let Some(time) = self.bits.time_for(ctx, missing)
        {
            ctx.cancel(self.timer + READINGS);
            ctx.after(time, self.timer + READINGS);
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, timer: u32) {
        match timer {
            ENGINE => match self.mode {
                Mode::Uart => {
                    self.uart.on_timer(ctx, &self.pads, &mut self.fifo);
                    self.show_sending(ctx);
                }
                Mode::BitBang => self.bits.on_timer(ctx, &mut self.pads, &mut self.fifo),
                Mode::Mpsse => self.mpsse.on_timer(ctx, &mut self.pads, &mut self.fifo),
                Mode::Off | Mode::Other => {}
            },
            LATENCY => {
                self.bits.catch_up_if(self.mode == Mode::BitBang, ctx, &self.pads, &mut self.fifo);
                self.fifo.on_latency();
            }
            READINGS => self.bits.catch_up_if(self.mode == Mode::BitBang, ctx, &self.pads, &mut self.fifo),
            _ => {
                let led = usize::from(timer == LEDS[1]);
                if let (Some(pad), Mode::Uart) = (self.jobs[1 + led], self.mode) {
                    self.pads.drive(ctx, pad, true);
                }
            }
        }
    }

    fn on_level(&mut self, ctx: &mut Ctx, bit: usize, level: Level) {
        self.pads.seen = self.pads.seen & !(1 << bit) | u16::from(level != Level::Low) << bit;
        match self.mode {
            Mode::Uart => {
                self.uart.run(ctx, &self.pads, &mut self.fifo); // CTS# may have come
                self.show_sending(ctx);
            }
            Mode::BitBang if bit < 8 => self.bits.catch_up(ctx, &self.pads, &mut self.fifo),
            Mode::Mpsse => self.mpsse.on_level(ctx, &mut self.pads, &mut self.fifo, bit),
            _ => {}
        }
    }

    fn describe(&self) -> Value {
        let mode = match self.mode {
            Mode::Uart => "UART",
            Mode::BitBang if self.bits.synchronous => "synchronous bit-bang",
            Mode::BitBang => "bit-bang",
            Mode::Mpsse => "MPSSE",
            Mode::Off => "waiting for a computer",
            Mode::Other => "not simulated",
        };
        json!({
            "mode": mode, "baud": self.uart.baud, "dtr": self.uart.dtr, "rts": self.uart.rts,
            "clock_hz": if self.mode == Mode::Mpsse { self.mpsse.hz() } else { 0.0 },
            "busy": self.mode == Mode::Mpsse && self.mpsse.is_busy(),
            "outputs": self.pads.dir, "levels": self.pads.seen,
            "to_chip": self.fifo.to_chip.len(), "to_computer": self.fifo.to_host.len(),
        })
    }
}

impl BitBang {
    fn catch_up_if(&mut self, on: bool, ctx: &Ctx, pads: &Pads, fifo: &mut Fifo) {
        if on {
            self.catch_up(ctx, pads, fifo);
        }
    }
}

pub(crate) struct Ftdi {
    front: UsbFront,
    identity: Identity,
    /// Names of the data bus and the control bus of every channel: "ADBUS" and "ACBUS".
    buses: Vec<[String; 2]>,
    /// Job of each control bus pad in UART mode.
    control_bus: Vec<String>,
    fifo_sizes: [usize; 2],
    /// Channels that have one, from the first.
    engines: usize,
    drive_zero: bool,

    /// PWREN#: low once the computer has configured the device; SUSPEND#: high while the bus is awake.
    pins: [Option<PinId>; 2],
    /// D+ reaches a computer.
    linked: bool,
    configured: bool,
    channels: Vec<Channel>,
    orders: Vec<Order>,
}

impl Ftdi {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        let names = |value: &Value| -> Vec<String> {
            value.as_array().into_iter().flatten().map(|name| name.as_str().unwrap_or_default().to_owned()).collect()
        };
        let pair = |value: &Value| <[String; 2]>::try_from(names(value)).unwrap_or_default();
        let buses: Vec<_> = figures.value("buses").and_then(Value::as_array).into_iter().flatten().map(pair).collect();
        Self {
            front: UsbFront::new(spec),
            identity: Identity::new(&figures, buses.len().min(4) as u8),
            buses,
            control_bus: figures.value("control_bus").map_or_else(Vec::new, names),
            fifo_sizes: figures.range("fifo_bytes").map(|bytes| bytes as usize),
            engines: figures.number("mpsse_channels") as usize,
            drive_zero: figures.value("drive_zero").and_then(Value::as_bool) == Some(true),
            pins: [None; 2],
            linked: false,
            configured: false,
            channels: Vec::new(),
            orders: Vec::new(),
        }
    }

    fn follow_host(&mut self, ctx: &mut Ctx) {
        let linked = self.front.sees_host(ctx);
        if std::mem::replace(&mut self.linked, linked) && !linked {
            self.orders.clear();
            self.configure(ctx, false);
        }
    }

    fn configure(&mut self, ctx: &mut Ctx, on: bool) {
        self.configured = on;
        if !self.front.powered {
            return;
        }
        for channel in &mut self.channels {
            channel.fifo.reset();
            channel.uart.reset();
            ctx.cancel(channel.timer + LATENCY);
            channel.set_mode(ctx, if on { Mode::Uart } else { Mode::Off }, 0);
        }
        for (pin, high) in self.pins.into_iter().zip([!on, on]) {
            if let Some(pin) = pin {
                ctx.drive_logic(pin, high);
            }
        }
    }

    fn obey(&mut self, ctx: &mut Ctx, order: Order) {
        let high_speed = self.identity.is_high_speed();
        let port = match order {
            Order::Configure(on) => return self.configure(ctx, on),
            Order::Reset(port)
            | Order::PurgeToChip(port)
            | Order::PurgeToHost(port)
            | Order::Lines(port, _)
            | Order::Flow(port, ..)
            | Order::Baud(port, ..)
            | Order::Format(port, _)
            | Order::Event(port, _)
            | Order::Latency(port, _)
            | Order::Mode(port, ..) => port,
        };
        let Some(channel) = self.channels.get_mut(usize::from(port)).filter(|_| self.configured) else { return };
        match order {
            Order::Configure(_) => {}
            Order::Reset(_) => {
                channel.fifo.to_chip.clear();
                channel.fifo.to_host.clear();
                channel.uart.reset();
            }
            Order::PurgeToChip(_) => channel.fifo.to_chip.clear(),
            Order::PurgeToHost(_) => channel.fifo.to_host.clear(),
            Order::Lines(_, value) => channel.uart.set_lines(value),
            Order::Flow(_, flow, characters) => channel.uart.set_flow(flow, characters),
            Order::Format(_, value) => channel.uart.set_format(value),
            Order::Event(_, value) => channel.uart.set_event(value),
            Order::Latency(_, time) => channel.fifo.latency = time,
            Order::Baud(_, value, index) => {
                // chips with several channels, and the H series, have the port in the low byte
                let high = if high_speed || self.buses.len() > 1 { index >> 8 } else { index };
                channel.uart.baud = usb::baud(value, high, high_speed);
                channel.byte_hz = channel.uart.baud * BYTES_PER_BAUD[usize::from(high_speed && high & 2 != 0)];
                match channel.mode {
                    Mode::Uart => channel.uart.listen(ctx, &channel.pads),
                    Mode::BitBang => channel.bits.start(ctx, &channel.pads, channel.byte_hz),
                    _ => {}
                }
            }
            Order::Mode(_, mode, mask) => {
                let kind = match mode {
                    0x00 => Mode::Uart,
                    0x01 | 0x04 => Mode::BitBang,
                    0x02 if channel.has_mpsse => Mode::Mpsse,
                    _ => Mode::Other,
                };
                channel.bits.synchronous = mode == 0x04;
                channel.set_mode(ctx, kind, mask);
                if kind == Mode::Other {
                    let (name, letter) = (&self.front.reference, channel.letter);
                    ctx.report(Severity::Warning, Kind::Library, &[name], || {
                        format!(
                            "the program on the computer switched channel {letter} of {name} to mode 0x{mode:02X}, which is not \
                             simulated (or which the chip does not have on that channel): its pins are inputs"
                        )
                    });
                }
            }
        }
    }
}

impl Part for Ftdi {
    fn start(&mut self, ctx: &mut Ctx) {
        self.front.start(ctx);
        self.pins = ["PWREN", "SUSPEND"].map(|name| wired(ctx, name));
        for (index, [data, control]) in self.buses.iter().enumerate() {
            let pins: [Option<PinId>; 16] = std::array::from_fn(|bit| {
                let bus = if bit < 8 { data } else { control };
                if bus.is_empty() { None } else { wired(ctx, &format!("{bus}{}", bit % 8)) }
            });
            self.front.start_pins(ctx, pins.into_iter().flatten());
            let job = |job: &str| {
                let place = self.control_bus.iter().position(|name| name == job)?;
                Some(8 + place).filter(|pad| *pad < 16 && pins[*pad].is_some())
            };
            let timer = index as u32 * TIMERS;
            self.channels.push(Channel {
                letter: char::from(b'A' + index as u8),
                timer,
                pads: Pads::new(pins),
                fifo: Fifo::new(self.fifo_sizes[0], self.fifo_sizes[1], self.identity.packet),
                mode: Mode::Off,
                uart: Uart::new(timer + ENGINE),
                bits: BitBang::new(timer + ENGINE),
                has_mpsse: index < self.engines,
                mpsse: Mpsse::new(timer + ENGINE, self.drive_zero),
                drive_zero: self.drive_zero,
                byte_hz: DEFAULT_BAUD * BYTES_PER_BAUD[0],
                jobs: ["TXDEN", "RXLED", "TXLED"].map(job),
            });
        }
    }

    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.front.settle(ctx);
    }
    fn check(&mut self, ctx: &mut Ctx) {
        self.front.check(ctx);
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.front.on_power(ctx, on);
        (self.linked, self.configured) = (false, false);
        self.orders.clear();
        for channel in &mut self.channels {
            channel.pads.reset(ctx, self.front.io_volts);
            for timer in 0..TIMERS {
                ctx.cancel(channel.timer + timer);
            }
            channel.fifo.reset();
            channel.uart = Uart::new(channel.timer + ENGINE);
            channel.mpsse = Mpsse::new(channel.timer + ENGINE, channel.drive_zero);
            channel.mode = Mode::Off;
        }
        if on {
            self.configure(ctx, false);
            self.front.update(ctx);
            self.follow_host(ctx);
        }
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        if self.front.is_data(pin) {
            self.follow_host(ctx);
            return;
        }
        if self.front.is_switch(pin) {
            self.front.update(ctx);
            self.follow_host(ctx);
            return;
        }
        for channel in &mut self.channels {
            if let Some(bit) = channel.pads.find(pin) {
                channel.on_level(ctx, bit, level);
                return;
            }
        }
    }
    fn on_clock(&mut self, ctx: &mut Ctx, pin: PinId, _clock: Option<&Clock>) {
        if self.front.is_clock(pin) {
            self.front.update(ctx);
            self.follow_host(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if self.front.on_timer(ctx, token) {
            return;
        }
        if let Some(channel) = self.channels.get_mut((token / TIMERS) as usize) {
            channel.on_timer(ctx, token % TIMERS);
        }
    }
    fn on_serial(&mut self, ctx: &mut Ctx, pin: PinId, byte: SerialByte) {
        let hears = |channel: &&mut Channel| channel.mode == Mode::Uart && channel.pads.pin(RXD) == Some(pin);
        if let Some(channel) = self.channels.iter_mut().find(hears) {
            channel.uart.on_serial(&mut channel.fifo, byte);
            channel.flash(ctx, 0);
            channel.run(ctx);
        }
    }
    fn on_spi(&mut self, ctx: &mut Ctx, answer: u8) {
        if let Some(channel) = self.channels.iter_mut().find(|channel| channel.mpsse.awaits_answer()) {
            channel.mpsse.on_spi(ctx, &mut channel.pads, &mut channel.fifo, answer);
        }
    }

    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        Some(self)
    }
    fn on_usb(&mut self, ctx: &mut Ctx) {
        let mut orders = std::mem::take(&mut self.orders);
        for order in orders.drain(..) {
            self.obey(ctx, order);
        }
        self.orders = orders;
        if self.configured {
            for channel in &mut self.channels {
                channel.on_usb(ctx);
            }
        }
    }

    fn describe(&self) -> Value {
        let channels: Map<String, Value> =
            self.channels.iter().map(|channel| (channel.letter.to_string(), channel.describe())).collect();
        json!({
            "regulator": self.front.regulates(), "attached": self.linked, "ready": self.configured, "channels": channels,
        })
    }
}

/// Endpoints 0x81, 0x83, .. bring data to the computer, 0x02, 0x04, .. to the chip.
fn channel_of(endpoint: u8, to_host: bool) -> Option<usize> {
    let number = usize::from(endpoint & 0x7F);
    let place = number.checked_sub(if to_host { 1 } else { 2 })?;
    (place % 2 == 0 && (endpoint & 0x80 != 0) == to_host).then_some(place / 2)
}

impl UsbFunction for Ftdi {
    fn attached(&self) -> bool {
        self.linked
    }
    fn is_high_speed(&self) -> bool {
        self.identity.is_high_speed()
    }
    fn control(&mut self, setup: [u8; 8], _data: &[u8]) -> Control {
        match self.identity.answer(setup, self.configured) {
            Reply::Now(control) => control,
            Reply::Do(order) => {
                self.orders.push(order);
                Control::Done(Vec::new())
            }
            Reply::Ask(question) => {
                let (Question::Status(port) | Question::Latency(port) | Question::Pins(port)) = question;
                let Some(channel) = self.channels.get_mut(usize::from(port)) else { return Control::Stall };
                Control::Done(match question {
                    Question::Status(_) => channel.packet_status(self.identity.is_high_speed()).to_vec(),
                    Question::Latency(_) => vec![channel.fifo.latency],
                    Question::Pins(_) => vec![channel.pads.seen as u8],
                })
            }
        }
    }
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize {
        // a request sent before it comes first: a reset would empty the buffer again
        let ready = self.configured && self.orders.is_empty();
        let channel = channel_of(endpoint, false).and_then(|index| self.channels.get_mut(index));
        channel.filter(|_| ready).map_or(0, |channel| channel.fifo.bulk_out(data))
    }
    fn bulk_in(&mut self, endpoint: u8, limit: usize) -> Option<Vec<u8>> {
        let high_speed = self.identity.is_high_speed();
        let channel = channel_of(endpoint, true).and_then(|index| self.channels.get_mut(index)).filter(|_| self.configured)?;
        if !channel.fifo.is_due() {
            channel.fifo.asked_in_vain();
            return None;
        }
        let status = channel.packet_status(high_speed);
        channel.fifo.bulk_in(limit, status)
    }
}

impl Channel {
    /// The status bytes of a packet. The low bits of the first tell the size of the packets.
    fn packet_status(&mut self, high_speed: bool) -> [u8; 2] {
        let [modem, line] = self.status();
        [modem | if high_speed { 0x02 } else { 0x01 }, line]
    }
}
