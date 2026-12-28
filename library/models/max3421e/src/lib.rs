//! MAX3421E USB host and peripheral controller on SPI. Register numbers and names as in Maxim's MAX3421E Programming
//! Guide (AN3785); "data sheet" is the MAX3421E data sheet.
//!
//! As a host it carries out transfers with the USB device that is plugged in behind it (`board::UsbDevice`). As a
//! peripheral it only shows its pull-up.
mod registers;
mod transfer;

use board::{Ctx, Figures, Lanes, Level, Model, Ns, Part, PartSpec, PinId, Severity, SpiTarget, UsbReply};
use kit::electrical::{Consumer, MS};
use registers::*;
use serde_json::{Value, json};
use transfer::{Buffers, Kind, Toggles};

/// Switchable resistors in the transceiver, data sheet, pin description of D+ and D-.
const PULL_DOWN: f64 = 15e3;
const PULL_UP: f64 = 1.5e3;
/// At GPIN0 to GPIN7 to VL, and at VBCOMP to ground: data sheet, electrical characteristics, RGPIN and RIN.
const INPUT_PULL_UP: f64 = 20e3;
const VBUS_PULL_DOWN: f64 = 100e3;
/// USB 2.0, 7.1.1: a driver holds a line with 28 to 44 ohm.
const LINE_OHMS: f64 = 40.0;
/// "BUSRST", "SIGRSM", "CONDETIRQ" and "SUSDNIRQ".
const RESET_TIME: Ns = 50 * MS;
const RESUME_TIME: Ns = 20 * MS;
const CONNECT_TIME: Ns = 25_000;
const SUSPEND_TIME: Ns = 3 * MS;
/// "PULSEWID": how long INT rests between two edges.
const PULSE_TIMES: [Ns; 4] = [10_600, 5_300, 2_600, 1_300];

// Timer tokens
const OSCILLATOR: u32 = 0;
const FRAME: u32 = 1;
const BUS_RESET_DONE: u32 = 2;
const TRANSFER_DONE: u32 = 3;
const LOOK_AT_BUS: u32 = 4;
const SUSPENDED: u32 = 5;
const RESUMED: u32 = 6;
const HALF_FRAME: u32 = 7;
const TOKENS: std::ops::Range<u32> = 0..8;
const PULSE: u32 = 8;

/// The figures of its entry in `library/`, times in nanoseconds.
#[derive(Debug, Clone, Copy)]
struct Sheet {
    supply: [f64; 2],
    supply_vl: [f64; 2],
    supply_max: f64,
    low_volts: f64,
    high_share: f64,
    spi_max_hz: u32,
    crystal_hz: f64,
    oscillator_start: Ns,
    /// Of the comparator at VBCOMP, and the distance between its two levels.
    vbus_threshold: f64,
    vbus_hysteresis: f64,
    revision: u8,
    supply_amps: f64,
}

impl Sheet {
    fn read(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        Self {
            supply: figures.range("supply"),
            supply_vl: figures.range("supply_vl"),
            supply_max: figures.number("supply_max"),
            low_volts: figures.number("input_low_volts"),
            high_share: figures.number("input_high_share"),
            spi_max_hz: figures.number("spi_max_hz") as u32,
            crystal_hz: figures.number("crystal_hz"),
            oscillator_start: figures.micros("oscillator_start_us"),
            vbus_threshold: figures.number("vbus_threshold"),
            vbus_hysteresis: figures.number("vbus_hysteresis"),
            revision: figures.number("revision") as u8,
            supply_amps: figures.number("supply_amps"),
        }
    }
}

#[derive(Clone, Copy)]
struct Pins {
    vcc: PinId,
    vl: PinId,
    ground: PinId,
    select: PinId,
    clock: PinId,
    data_in: PinId,
    data_out: PinId,
}

pub struct Max3421e {
    sheet: Sheet,
    reference: String,
    pins: Option<Pins>,
    /// INT and GPX, which can be a second interrupt pin.
    interrupts: [Option<PinId>; 2],
    reset: Option<PinId>,
    vbus: Option<PinId>,
    crystal: Option<PinId>,
    /// D+, D-
    lines: [Option<PinId>; 2],
    inputs: [Option<PinId>; 8],
    outputs: [Option<PinId>; 8],
    supply: Consumer,

    registers: [u8; 32],
    buffers: Buffers,
    toggles: Toggles,
    /// The transfer on the bus, and its result once the device has answered.
    transfer: Option<(Kind, UsbReply)>,
    /// A device was there the last time the bus was looked at.
    attached: bool,
    /// RES is low.
    held: bool,
    /// The oscillator runs.
    running: bool,
    /// Register and direction of the transfer in progress, once the command byte is in.
    command: Option<(usize, bool)>,
    /// Requests waiting at INT and GPX, and whether they are in the pause between two edges.
    pending: [u32; 2],
    resting: bool,
    frame_high: bool,
    transfers: u64,
    results: [u32; 16],
}

pub fn new(spec: &PartSpec) -> Box<dyn Part> {
    Box::new(Max3421e {
        sheet: Sheet::read(spec),
        reference: spec.reference.clone(),
        pins: None,
        interrupts: [None; 2],
        reset: None,
        vbus: None,
        crystal: None,
        lines: [None; 2],
        inputs: [None; 8],
        outputs: [None; 8],
        supply: Consumer::default(),
        registers: [0; 32],
        buffers: Buffers::new(),
        toggles: Toggles::default(),
        transfer: None,
        attached: false,
        held: false,
        running: false,
        command: None,
        pending: [0; 2],
        resting: false,
        frame_high: false,
        transfers: 0,
        results: [0; 16],
    })
}

impl Max3421e {
    fn is_host(&self) -> bool {
        self.registers[MODE] & HOST != 0
    }

    /// Programming guide, "Resets": the power-on reset clears everything, the others leave what the SPI clock runs. Of
    /// MODE that is the two pull-downs; the chip is a peripheral afterwards.
    fn clear(&mut self, power_on: bool) {
        let kept = [(USBCTL, 0xFF), (PINCTL, 0x1F), (IOPINS1, 0x0F), (IOPINS2, 0x0F), (MODE, DPPULLDN | DMPULLDN)]
            .map(|(register, bits)| (register, self.registers[register] & bits));
        self.registers = [0; 32];
        if !power_on {
            for (register, value) in kept {
                self.registers[register] = value;
            }
        }
        self.registers[REVISION] = self.sheet.revision;
        (self.buffers, self.toggles, self.transfer) = (Buffers::new(), Toggles::default(), None);
        self.registers[HIRQ] = SNDBAVIRQ;
        (self.running, self.attached) = (false, false);
    }

    /// Starts or stops the oscillator, depending on RES, CHIPRES, PWRDOWN and the crystal.
    fn update_clock(&mut self, ctx: &mut Ctx) {
        for token in TOKENS {
            ctx.cancel(token);
        }
        self.running = false;
        if self.held || self.registers[USBCTL] & (CHIPRES | PWRDOWN) != 0 {
            return;
        }
        let hz = self.crystal.and_then(|pin| ctx.crystal_hz(pin));
        if hz.is_some_and(|hz| (hz / self.sheet.crystal_hz - 1.0).abs() < 0.0025) {
            ctx.after(self.sheet.oscillator_start, OSCILLATOR);
            return;
        }
        let (name, needs) = (&self.reference, self.sheet.crystal_hz / 1e6);
        ctx.report(Severity::Error, board::Kind::Silent, &[name], || match hz {
            Some(hz) => format!("{name} has a {:.3} MHz crystal but needs {needs:.0} MHz: USB does not work", hz / 1e6),
            None => format!("{name} finds no {needs:.0} MHz crystal between XI and XO: its oscillator never starts, USB is dead"),
        });
    }

    fn update_pins(&mut self, ctx: &mut Ctx) {
        let bits = self.registers[IOPINS1] & 0x0F | self.registers[IOPINS2] << 4;
        for (bit, pin) in self.outputs.iter().enumerate() {
            if let Some(pin) = pin {
                ctx.drive_logic(*pin, bits >> bit & 1 == 1);
            }
        }
        let volts = self.pins.and_then(|pins| ctx.volts(pins.vcc)).unwrap_or(3.3);
        let (mode, host) = (self.registers[MODE], self.is_host());
        let connected = !host && self.registers[USBCTL] & CONNECT != 0;
        let plus = if connected { Some((volts, PULL_UP)) } else { (host && mode & DPPULLDN != 0).then_some((0.0, PULL_DOWN)) };
        let minus = (host && mode & DMPULLDN != 0).then_some((0.0, PULL_DOWN));
        let reset = host && self.registers[HCTL] & BUSRST != 0;
        for (pin, pull) in self.lines.into_iter().zip([plus, minus]) {
            match (pin, pull) {
                (Some(pin), _) if reset => ctx.drive(pin, 0.0, LINE_OHMS),
                (Some(pin), Some((volts, ohms))) => ctx.drive(pin, volts, ohms),
                (Some(pin), None) => ctx.release(pin),
                _ => {}
            }
        }
        self.update_interrupts(ctx);
    }

    /// "SEPIRQ", "INTLEVEL": which requests wait at INT and at GPX, and what that does to the two pins.
    fn update_interrupts(&mut self, ctx: &mut Ctx) {
        let waiting = |irq: usize, enable: usize| u32::from(self.registers[irq] & self.registers[enable]);
        let usb = waiting(USBIRQ, USBIEN) | if self.is_host() { waiting(HIRQ, HIEN) << 8 } else { 0 };
        let inputs = waiting(GPINIRQ, GPINIEN) << 16;
        let apart = self.registers[MODE] & SEPIRQ != 0;
        let mut now = if apart { [usb, inputs] } else { [usb | inputs, 0] };
        if self.registers[CPUCTL] & 1 == 0 {
            now = [0; 2];
        }
        // in edge mode every change among several requests makes a new edge
        let level = self.registers[PINCTL] & INTLEVEL != 0;
        let again = (0..2).any(|n| now[n] != self.pending[n] && now[n] != 0 && self.pending[n] != 0);
        self.pending = now;
        if again && !level && !self.resting {
            self.resting = true;
            ctx.after(PULSE_TIMES[usize::from(self.registers[CPUCTL] >> 6)], PULSE);
        }
        self.show_interrupts(ctx);
    }
    fn show_interrupts(&self, ctx: &mut Ctx) {
        let (pinctl, mode) = (self.registers[PINCTL], self.registers[MODE]);
        let [interrupt, extra] = self.interrupts;
        let mut show = |pin: Option<PinId>, waiting: u32| {
            let Some(pin) = pin else { return };
            let active = waiting != 0 && !self.resting;
            if pinctl & INTLEVEL == 0 {
                ctx.drive_logic(pin, active == (pinctl & POSINT != 0));
            } else if active {
                ctx.drive(pin, 0.0, 50.0); // open drain
            } else {
                ctx.release(pin);
            }
        };
        show(interrupt, self.pending[0]);
        // "GPXB, GPXA"
        let choice = pinctl & 3;
        if choice == 2 && mode & SEPIRQ != 0 {
            show(extra, self.pending[1]);
            return;
        }
        if let Some(pin) = extra {
            let high = match choice {
                0 => !self.held,
                1 => self.vbus.is_some_and(|pin| ctx.level(pin) == Level::High),
                2 => self.transfer.is_some() || mode & SOFKAENAB != 0,
                _ => self.frame_high,
            };
            ctx.drive_logic(pin, high);
        }
    }

    fn raise(&mut self, ctx: &mut Ctx, register: usize, bits: u8) {
        self.registers[register] |= bits;
        self.update_interrupts(ctx);
    }

    /// J or K state of the bus. J is the idle state of a device with the speed the chip is set to.
    fn sample_bus(&mut self, ctx: &Ctx) {
        let [plus, minus] = self.lines.map(|pin| pin.is_some_and(|pin| ctx.level(pin) == Level::High));
        let low_speed = self.registers[MODE] & LOWSPEED != 0;
        let state = match (plus, minus) {
            (true, false) if !low_speed => JSTATUS,
            (false, true) if low_speed => JSTATUS,
            (true, false) | (false, true) => KSTATUS,
            _ => 0,
        };
        self.registers[HRSL] = self.registers[HRSL] & 0x3F | state;
    }

    fn read_register(&mut self, ctx: &Ctx, register: usize) -> u8 {
        if register == RCVFIFO { self.buffers.read() } else { self.peek_register(ctx, register) }
    }
    fn peek_register(&self, ctx: &Ctx, register: usize) -> u8 {
        let inputs = |first: usize| {
            (0..4).fold(0, |bits, n| {
                // pulled up inside
                let high = self.inputs[first + n].is_none_or(|pin| ctx.level(pin) != Level::Low);
                bits | u8::from(high) << (4 + n)
            })
        };
        match register {
            IOPINS1 => self.registers[IOPINS1] & 0x0F | inputs(0),
            IOPINS2 => self.registers[IOPINS2] & 0x0F | inputs(4),
            RCVFIFO => self.buffers.peek(),
            RCVBC => self.buffers.received_bytes() as u8,
            SNDFIFO | SUDFIFO => 0,
            _ => self.registers[register],
        }
    }

    fn start_frames(&self, ctx: &mut Ctx) {
        ctx.cancel(FRAME);
        ctx.cancel(SUSPENDED);
        if !self.running || !self.is_host() {
            return;
        }
        if self.registers[MODE] & SOFKAENAB != 0 {
            ctx.after(MS, FRAME);
        } else {
            ctx.after(SUSPEND_TIME, SUSPENDED);
        }
    }

    fn write_register(&mut self, ctx: &mut Ctx, register: usize, value: u8) {
        match register {
            SNDFIFO => return self.buffers.write_send(value),
            SUDFIFO => return self.buffers.write_setup(value),
            SNDBC => {
                self.buffers.commit(usize::from(value));
                self.update_buffer_flags();
            }
            // a one clears the request; the send buffer flag follows the buffer
            USBIRQ | GPINIRQ => self.registers[register] &= !value,
            HIRQ => {
                self.registers[HIRQ] &= !(value & !SNDBAVIRQ);
                if value & RCVDAVIRQ != 0 {
                    self.buffers.release();
                    self.update_buffer_flags();
                }
            }
            USBCTL => {
                let before = std::mem::replace(&mut self.registers[USBCTL], value);
                if (before ^ value) & (CHIPRES | PWRDOWN) != 0 {
                    if value & CHIPRES != 0 {
                        self.clear(false);
                    }
                    self.update_clock(ctx);
                }
            }
            MODE => {
                let before = std::mem::replace(&mut self.registers[MODE], value);
                if before & HOST == 0 && value & HOST != 0 {
                    // "Changing the MODE Bit": of these two only the bits for VBUS live on
                    for register in [USBIRQ, USBIEN] {
                        self.registers[register] &= VBUSIRQ | NOVBUSIRQ;
                    }
                }
                if (before ^ value) & (SOFKAENAB | HOST) != 0 {
                    self.start_frames(ctx);
                }
                self.look_at_bus_soon(ctx);
            }
            HCTL => self.control_bus(ctx, value),
            HXFR => self.start_transfer(ctx, value),
            HRSL | REVISION | RCVFIFO | RCVBC => {}
            _ => self.registers[register] = value,
        }
        self.update_pins(ctx);
    }
    fn update_buffer_flags(&mut self) {
        for (on, flag) in [(self.buffers.can_send(), SNDBAVIRQ), (self.buffers.has_data(), RCVDAVIRQ)] {
            self.registers[HIRQ] = if on { self.registers[HIRQ] | flag } else { self.registers[HIRQ] & !flag };
        }
    }

    fn control_bus(&mut self, ctx: &mut Ctx, value: u8) {
        for (bits, toggle) in [(value >> 6, &mut self.toggles.send), (value >> 4 & 3, &mut self.toggles.receive)] {
            match bits {
                1 => *toggle = false,
                2 => *toggle = true,
                _ => {} // neither or both: no effect
            }
        }
        self.show_toggles();
        if !self.running {
            return;
        }
        if value & BUSRST != 0 && self.registers[HCTL] & BUSRST == 0 {
            self.registers[HCTL] |= BUSRST;
            ctx.after(RESET_TIME, BUS_RESET_DONE);
        } else if value & BUSRST == 0 && self.registers[HCTL] & BUSRST != 0 {
            ctx.cancel(BUS_RESET_DONE);
            self.end_reset(ctx);
        }
        if value & SIGRSM != 0 && self.registers[HCTL] & SIGRSM == 0 {
            self.registers[HCTL] |= SIGRSM;
            ctx.after(RESUME_TIME, RESUMED);
        }
        if value & SAMPLEBUS != 0 {
            self.sample_bus(ctx);
        }
        // FRMRST only clears the frame number, "thus ensuring a steady stream of SOF packets every millisecond"
    }
    fn end_reset(&mut self, ctx: &mut Ctx) {
        self.registers[HCTL] &= !BUSRST;
        if let [Some(plus), Some(minus)] = self.lines {
            ctx.usb_reset([plus, minus]);
        }
        self.registers[HIRQ] |= BUSEVENTIRQ;
        self.update_pins(ctx);
    }
    fn show_toggles(&mut self) {
        let toggles = [(self.toggles.send, SNDTOGRD), (self.toggles.receive, RCVTOGRD)];
        let bits = toggles.iter().filter(|(on, _)| *on).fold(0, |bits, (_, flag)| bits | flag);
        self.registers[HRSL] = self.registers[HRSL] & !(SNDTOGRD | RCVTOGRD) | bits;
    }

    fn start_transfer(&mut self, ctx: &mut Ctx, value: u8) {
        if !self.running || !self.is_host() || self.transfer.is_some() {
            return;
        }
        let kind = match transfer::kind_of(value) {
            Ok(Some(kind)) => kind,
            Ok(None) => {
                let name = &self.reference;
                ctx.report(Severity::Warning, board::Kind::Library, &[name], || {
                    format!("{name} starts an isochronous transfer. Those are not simulated: it fails")
                });
                return self.finish(ctx, HR_BAD_REQUEST);
            }
            Err(()) => return self.finish(ctx, HR_BAD_REQUEST),
        };
        self.transfers += 1;
        self.registers[HRSL] = self.registers[HRSL] & 0xF0 | HR_BUSY;
        let (address, low_speed) = (self.registers[PERADDR] & 0x7F, self.registers[MODE] & LOWSPEED != 0);
        let packet = transfer::packet(kind, &mut self.buffers, self.toggles, address, value & 0xF, low_speed);
        self.transfer = Some((kind, UsbReply::Silence));
        let alone = packet.duration(&UsbReply::Silence);
        match self.lines {
            [Some(plus), Some(minus)] => ctx.usb_packet([plus, minus], packet),
            _ => ctx.after(alone, TRANSFER_DONE),
        }
    }
    fn finish(&mut self, ctx: &mut Ctx, result: u8) {
        self.registers[HRSL] = self.registers[HRSL] & 0xF0 | result;
        self.show_toggles();
        self.update_buffer_flags();
        self.results[usize::from(result)] += 1;
        self.raise(ctx, HIRQ, HXFRDNIRQ);
    }

    /// A line moved: the change counts when it lasts.
    fn look_at_bus_soon(&self, ctx: &mut Ctx) {
        let pulls = self.registers[MODE] & (DPPULLDN | DMPULLDN) == DPPULLDN | DMPULLDN;
        if self.running && self.is_host() && pulls {
            ctx.cancel(LOOK_AT_BUS);
            ctx.after(CONNECT_TIME, LOOK_AT_BUS);
        }
    }
}

impl Part for Max3421e {
    fn start(&mut self, ctx: &mut Ctx) {
        let bus = ["VCC", "VL", "GND", "SS", "SCLK", "MOSI", "MISO"].map(|name| ctx.soldered_pin(name));
        let [Some(vcc), Some(vl), Some(ground), Some(select), Some(clock), Some(data_in), Some(data_out)] = bus else {
            let name = &self.reference;
            ctx.report(Severity::Error, board::Kind::Library, &[name], || {
                format!("{name}: supply or bus pins are not identified")
            });
            return;
        };
        self.pins = Some(Pins { vcc, vl, ground, select, clock, data_in, data_out });
        [self.reset, self.vbus, self.crystal] = ["RES", "VBCOMP", "XI"].map(|name| ctx.soldered_pin(name));
        self.interrupts = ["INT", "GPX"].map(|name| kit::electrical::wired(ctx, name));
        self.lines = ["DP", "DM"].map(|name| ctx.soldered_pin(name));
        self.inputs = std::array::from_fn(|n| ctx.soldered_pin(&format!("GPIN{n}")));
        self.outputs = std::array::from_fn(|n| ctx.soldered_pin(&format!("GPOUT{n}")));
        self.supply = Consumer::new(Some(vcc));
        for line in self.lines.into_iter().flatten() {
            ctx.feed(line, vcc);
        }
        ctx.feed_rest(vl);
        let sheet = self.sheet;
        for (pin, [lowest, _]) in [(vcc, sheet.supply), (vl, sheet.supply_vl)] {
            ctx.require_power(pin, ground, lowest, sheet.supply_max);
            ctx.limit_volts(pin, -0.3, sheet.supply_max);
        }
        if let Some(vbus) = self.vbus {
            ctx.limit_volts(vbus, -0.3, 6.0);
        }
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        let Some(pins) = self.pins else { return };
        self.supply.forget();
        if !on {
            for token in TOKENS.chain([PULSE]) {
                ctx.cancel(token);
            }
            (self.running, self.command, self.transfer, self.resting) = (false, None, None, false);
            return;
        }
        self.supply.set(ctx, self.sheet.supply_amps);
        let vl = ctx.volts(pins.vl).unwrap_or(3.3) - ctx.volts(pins.ground).unwrap_or(0.0);
        ctx.set_io(vl, self.sheet.low_volts, self.sheet.high_share * vl);
        for pin in [pins.select, pins.clock, pins.data_in, pins.data_out] {
            ctx.limit_volts(pin, -0.3, vl + 0.3);
        }
        for pin in self.lines.into_iter().flatten() {
            ctx.set_thresholds(pin, 0.8, 2.0); // USB levels
        }
        if let Some(vbus) = self.vbus {
            let half = self.sheet.vbus_hysteresis / 2.0;
            ctx.set_thresholds(vbus, self.sheet.vbus_threshold - half, self.sheet.vbus_threshold + half);
            ctx.drive(vbus, 0.0, VBUS_PULL_DOWN);
        }
        for pin in self.inputs.into_iter().flatten() {
            ctx.drive(pin, vl, INPUT_PULL_UP);
        }
        self.held = self.reset.is_some_and(|pin| ctx.level(pin) == Level::Low);
        self.clear(true);
        self.update_pins(ctx);
        self.update_clock(ctx);
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        if Some(pin) == self.reset {
            let held = level == Level::Low;
            if held != self.held {
                self.held = held;
                self.clear(false);
                self.update_pins(ctx);
                self.update_clock(ctx);
            }
        } else if self.lines.contains(&Some(pin)) {
            self.look_at_bus_soon(ctx);
        } else if Some(pin) == self.vbus {
            self.raise(ctx, USBIRQ, if level == Level::High { VBUSIRQ } else { NOVBUSIRQ });
        } else if let Some(bit) = self.inputs.iter().position(|input| *input == Some(pin)) {
            let rising = self.registers[GPINPOL] >> bit & 1 == 1;
            if (level == Level::High) == rising {
                self.raise(ctx, GPINIRQ, 1 << bit);
            }
        }
    }

    fn on_usb_reply(&mut self, ctx: &mut Ctx, took: Ns, reply: UsbReply) {
        if let Some((_, result)) = &mut self.transfer {
            *result = reply;
            ctx.after(took, TRANSFER_DONE);
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        match token {
            OSCILLATOR => {
                self.running = true;
                self.start_frames(ctx);
                self.look_at_bus_soon(ctx);
                self.raise(ctx, USBIRQ, OSCOKIRQ);
            }
            FRAME => {
                ctx.after(MS, FRAME);
                self.frame_high = self.interrupts[1].is_some() && self.registers[PINCTL] & 3 == 3;
                if self.frame_high {
                    ctx.after(MS / 2, HALF_FRAME);
                }
                self.raise(ctx, HIRQ, FRAMEIRQ);
            }
            HALF_FRAME => {
                self.frame_high = false;
                self.show_interrupts(ctx);
            }
            BUS_RESET_DONE => self.end_reset(ctx),
            RESUMED => {
                self.registers[HCTL] &= !SIGRSM;
                self.raise(ctx, HIRQ, BUSEVENTIRQ);
            }
            SUSPENDED => self.raise(ctx, HIRQ, SUSDNIRQ),
            LOOK_AT_BUS if self.registers[HCTL] & BUSRST == 0 => {
                let before = self.registers[HRSL];
                self.sample_bus(ctx);
                let attached = self.registers[HRSL] & (JSTATUS | KSTATUS) != 0;
                if attached == std::mem::replace(&mut self.attached, attached) {
                    self.registers[HRSL] = before; // only an event or SAMPLEBUS update the two bits
                } else {
                    self.raise(ctx, HIRQ, CONDETIRQ);
                }
            }
            PULSE => {
                self.resting = false;
                self.show_interrupts(ctx);
            }
            TRANSFER_DONE => {
                if let Some((kind, reply)) = self.transfer.take() {
                    let result = transfer::conclude(kind, reply, &mut self.buffers, &mut self.toggles);
                    self.finish(ctx, result);
                }
            }
            _ => {}
        }
    }

    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        self.pins.is_some().then_some(self as &mut dyn SpiTarget)
    }

    fn describe(&self) -> Value {
        let low_speed = self.registers[MODE] & LOWSPEED != 0;
        let device = match self.registers[HRSL] & (JSTATUS | KSTATUS) {
            0 => "none",
            state if (state == JSTATUS) != low_speed => "full speed",
            _ => "low speed",
        };
        let count = |code: u8| self.results[usize::from(code)];
        json!({
            "oscillator": self.running, "role": if self.is_host() { "host" } else { "peripheral" }, "device": device,
            "interrupt": self.pending[0] != 0, "transfers": self.transfers, "succeeded": count(HR_SUCCESS), "naks": count(HR_NAK),
            "stalls": count(HR_STALL), "timeouts": count(HR_TIMEOUT),
            "leaves_out": "isochronous transfers, hubs, remote wake-up, peripheral mode beyond the pull-up",
        })
    }
}

impl SpiTarget for Max3421e {
    fn pins(&self) -> [PinId; 4] {
        self.pins.map_or([PinId(u32::MAX); 4], |p| [p.select, p.clock, p.data_in, p.data_out])
    }
    fn max_hz(&self) -> u32 {
        self.sheet.spi_max_hz
    }
    fn supports_mode(&self, mode: u8) -> bool {
        matches!(mode, 0 | 3)
    }
    fn select(&mut self, _ctx: &mut Ctx, _selected: bool) {
        self.command = None;
    }
    /// Figure 3: until FDUPSPI is set, data come back on the MOSI pin.
    fn lanes(&self) -> Lanes {
        let answering = matches!(self.command, Some((_, false)));
        Lanes { count: 1, reads: self.registers[PINCTL] & FDUPSPI != 0 || !answering }
    }
    fn next_out(&self, ctx: &Ctx) -> u8 {
        let full_duplex = self.registers[PINCTL] & FDUPSPI != 0;
        match self.command {
            // figure 2: with separate data lines the interrupt flags come back with the command byte
            None if full_duplex && self.is_host() => self.registers[HIRQ],
            Some((register, false)) => self.peek_register(ctx, register),
            _ if full_duplex => 0,
            _ => 0xFF,
        }
    }
    fn exchange(&mut self, ctx: &mut Ctx, mosi: u8) -> u8 {
        let out = self.next_out(ctx);
        let Some((register, write)) = self.command else {
            self.command = Some((usize::from(mosi >> 3), mosi & 2 != 0));
            return out;
        };
        // "Accessing the MAX3421E Registers": the address stays at a FIFO, at R20 and at R31, and counts up elsewhere
        let next = if register < USBIRQ || register == IOPINS1 || register == HRSL { register } else { register + 1 };
        self.command = Some((next, write));
        if write {
            self.write_register(ctx, register, mosi);
            return out;
        }
        self.read_register(ctx, register)
    }
}

pub const MAX3421E: Model = Model {
    name: "MAX3421E",
    roles: &[
        "VCC", "VL", "GND", "SS", "SCLK", "MOSI", "MISO", "INT", "GPX", "RES", "DP", "DM", "VBCOMP", "XI", "XO", "GPIN0",
        "GPIN1", "GPIN2", "GPIN3", "GPIN4", "GPIN5", "GPIN6", "GPIN7", "GPOUT0", "GPOUT1", "GPOUT2", "GPOUT3", "GPOUT4",
        "GPOUT5", "GPOUT6", "GPOUT7",
    ],
    required: &["VCC", "VL", "GND", "SS", "SCLK", "MOSI", "MISO", "XI", "XO"],
    supplies: &[("VCC", "GND"), ("VL", "GND")],
    shared_output: Some(("MISO", "SS")),
    needs: &[
        "supply",
        "supply_vl",
        "supply_max",
        "input_low_volts",
        "input_high_share",
        "spi_max_hz",
        "crystal_hz",
        "oscillator_start_us",
        "vbus_threshold",
        "revision",
        "supply_amps",
    ],
    ..Model::CHIP
};

board::module! { parts: { &MAX3421E => |spec| Some(new(spec)) } }
