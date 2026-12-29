//! Pins: GPIO matrix with sigma delta (TRM chapter 6), IO MUX and RTC IO. The only place that drives pads. Owner: espio.
//!
//! A peripheral says what its output signals do (`gpio_drive`) and asks which pad carries a signal (`output_pad`,
//! `input_pad`). What that means for the board, with matrix, IO MUX, RTC IO, open drain, inversion, pull resistors and
//! hold in between, is worked out here, whenever one of them changes. `registers.rs` has the registers of the GPIO and IO
//! MUX blocks, `rtc_io.rs` those of RTC IO, `signal.rs` the signal numbers.
mod registers;
mod rtc_io;
pub(crate) mod signal;
#[cfg(test)]
mod tests;

use crate::chips::Chip;
use crate::clock::Ticks;
use crate::events::{NEVER, slot};
use crate::memory::Memory;
use crate::soc::{Soc, Unit};
use board::{Clock, Fabric, Level, PartId, PinId, SerialByte, Wave};
use registers::Registers;
pub(crate) use registers::mux_after_reset;
use rtc_io::RtcIo;
use std::collections::VecDeque;

/// Pad numbers go to 48; 22 to 25 do not exist.
pub(crate) const PADS: usize = 49;
/// Weak pull-up and pull-down (datasheet table 5-4).
const PULL_OHMS: f64 = 45e3;
/// Output resistance for each value of `FUN_DRV`: 0.66 V are lost at 40 mA with the strongest (datasheet table 5-4, `I_OH`),
/// and the others are rated 5, 10 and 20 mA (TRM register 6.36).
const DRIVE_OHMS: [f64; 4] = [132.0, 66.0, 33.0, 16.5];
/// `Gpio::sources` for an input that hangs on no pad.
const CONSTANT_HIGH: u8 = 0x38;
const CONSTANT_LOW: u8 = 0x3C;

/// What an output signal does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Drive {
    Low,
    High,
    /// Fast PWM, seen by the DC solver as its average: 0.0 to 1.0 of the supply.
    Average(f64),
    /// Runs by itself.
    Clock(Clock),
}

impl From<bool> for Drive {
    fn from(high: bool) -> Self {
        if high { Self::High } else { Self::Low }
    }
}

impl Drive {
    fn inverted(self) -> Self {
        match self {
            Self::Low => Self::High,
            Self::High => Self::Low,
            Self::Average(duty) => Self::Average(1.0 - duty),
            Self::Clock(clock) => Self::Clock(Clock { rising: !clock.rising, ..clock }),
        }
    }
}

/// An output signal: what it does, and whether the peripheral has it switched on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Line {
    drive: Drive,
    enabled: bool,
}

/// What a pad does to its wire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Pad {
    Floats,
    /// Volts behind ohms: an output or a pull resistor.
    Drives(f64, f64),
    Clock(Clock),
}

pub(crate) struct Gpio {
    chip: &'static Chip,
    /// Pins of the package, `GPIO0` to `GPIO48`.
    pins: [Option<PinId>; PADS],
    /// Pads with a wire on them. The others only see themselves.
    soldered: u64,
    /// Pad of each `PinId`, offset by the lowest one.
    first_pin: u32,
    pad_of: Vec<u8>,
    regs: Registers,
    rtc: RtcIo,
    lines: [Line; signal::GPIO],
    /// Output signal at each pad, through the matrix or IO MUX.
    carries: [u16; PADS],
    /// First pad of each output signal, `PADS` when there is none.
    routes: [u8; signal::NONE + 1],
    /// Pad each input signal comes from, or a constant level.
    sources: [u8; signal::GPIO],
    /// The input signals that come from a pad, as (pad, signal).
    fed: Vec<(u8, u8)>,
    /// Level at each pad. A voltage between the thresholds leaves it alone.
    levels: u64,
    /// The same as the chip sees it, zero with the input switched off.
    seen: u64,
    applied: [Pad; PADS],
    /// Pads whose state is frozen (TRM 6.9).
    held: u64,
    /// The USB transceiver has the pads GPIO19 and GPIO20.
    usb: Option<[Pad; 2]>,
    /// Supply of the pads, 0 when the chip is off.
    vdd: f64,
    /// What instructions have done to the dedicated outputs: when, which core, and all eight levels.
    dedicated: VecDeque<(Ticks, usize, u8)>,
    /// Levels of the dedicated outputs as last written, and which of them are on, for a chip that can switch them.
    dedicated_out: (u8, u8),
}

impl Gpio {
    pub fn new(chip: &'static Chip, fabric: &Fabric, part: PartId) -> Self {
        let pins: [Option<PinId>; PADS] = std::array::from_fn(|n| fabric.pin_of(part, &format!("GPIO{n}")));
        let known = || pins.iter().enumerate().filter_map(|(pad, pin)| pin.map(|p| (pad, p.0)));
        let first_pin = known().map(|(_, id)| id).min().unwrap_or(0);
        let last_pin = known().map(|(_, id)| id).max().unwrap_or(0);
        let mut pad_of = vec![PADS as u8; (last_pin - first_pin) as usize + 1];
        for (pad, id) in known() {
            pad_of[(id - first_pin) as usize] = pad as u8;
        }
        let soldered = known().filter(|(_, id)| fabric.net_of(PinId(*id)).is_some()).fold(0, |all, (pad, _)| all | 1 << pad);
        let mut gpio = Self {
            chip,
            pins,
            soldered,
            first_pin,
            pad_of,
            regs: Registers::new(chip),
            rtc: RtcIo::new(),
            lines: std::array::from_fn(|n| Line { drive: Drive::Low, enabled: !signal::has_enable(n) }),
            carries: [signal::NONE as u16; PADS],
            routes: [PADS as u8; signal::NONE + 1],
            sources: [CONSTANT_LOW; signal::GPIO],
            fed: Vec::new(),
            levels: 0,
            seen: 0,
            applied: [Pad::Floats; PADS],
            held: 0,
            usb: None,
            vdd: 3.3,
            dedicated: VecDeque::new(),
            dedicated_out: (0, 0),
        };
        gpio.reset();
        gpio
    }

    fn reset(&mut self) {
        let strap = self.regs.strap; // latched until the next reset of the whole chip
        self.regs = Registers::new(self.chip);
        self.regs.strap = strap;
        for pad in 0..PADS {
            self.reroute(pad);
        }
        for number in 0..signal::GPIO {
            self.connect_input(number);
        }
        self.list_inputs();
    }

    fn locate(&self, pin: PinId) -> Option<usize> {
        let pad = *self.pad_of.get(pin.0.checked_sub(self.first_pin)? as usize)?;
        (usize::from(pad) < PADS).then_some(usize::from(pad))
    }
    pub fn pin(&self, pad: usize) -> Option<PinId> {
        self.pins.get(pad).copied().flatten()
    }

    // ---- what peripherals ask --------------------------------------------------------------------------------
    /// The pad that carries this output signal right now; the first, should there be several. `None` when the firmware has
    /// not routed it anywhere, or keeps the pad from driving.
    #[inline]
    pub fn output_pad(&self, number: usize) -> Option<PinId> {
        let pad = usize::from(self.routes[number]);
        if pad < PADS && self.may_drive(pad) { self.pins[pad] } else { None }
    }
    fn output_pads(&self, number: usize) -> impl Iterator<Item = usize> + '_ {
        (0..PADS).filter(move |pad| usize::from(self.carries[*pad]) == number && self.may_drive(*pad))
    }
    /// The pad this input signal comes from. `None` with the input buffer off, or without a pad.
    #[inline]
    pub fn input_pad(&self, number: usize) -> Option<PinId> {
        let pad = usize::from(self.sources[number]);
        if pad < PADS && self.listens(pad) { self.pins[pad] } else { None }
    }
    /// Level of an input signal, inversion in the matrix included.
    #[inline]
    pub fn input(&self, number: usize) -> bool {
        let level = match self.sources[number] {
            CONSTANT_HIGH => true,
            pad if usize::from(pad) < PADS => self.seen >> pad & 1 != 0,
            _ => false,
        };
        level != self.regs.input_inverted(number)
    }
    pub fn input_inverted(&self, number: usize) -> bool {
        self.regs.input_inverted(number)
    }
    pub fn output_inverted(&self, number: usize) -> bool {
        let pad = usize::from(self.routes[number]);
        pad < PADS && self.regs.output_inverted(pad)
    }
    /// The pad of this output signal pulls low only.
    pub fn is_open_drain(&self, number: usize) -> bool {
        let pad = usize::from(self.routes[number]);
        pad < PADS && self.regs.open_drain(pad)
    }
    /// Something inside the chip looks at the level of a pad with this output signal: an interrupt or another
    /// peripheral. Then a PWM has to show its edges.
    pub fn is_watched(&self, number: usize) -> bool {
        self.output_pads(number).any(|pad| {
            self.listens(pad)
                && (self.regs.interrupt_type(pad) != 0 || self.fed.iter().any(|(from, _)| usize::from(*from) == pad))
        })
    }

    // ---- routing ---------------------------------------------------------------------------------------------
    /// The matrix and IO MUX let the pad drive; whether the peripheral does is its own business.
    fn may_drive(&self, pad: usize) -> bool {
        self.regs.enable_from_peripheral(pad) || self.regs.enable >> pad & 1 != 0
    }
    /// The digital input buffer of a pad is on and connected.
    fn listens(&self, pad: usize) -> bool {
        self.regs.mux[pad] & registers::FUN_IE != 0 && !self.rtc.owns(pad)
    }

    fn signal_at(&self, pad: usize) -> usize {
        if self.rtc.owns(pad) {
            return signal::NONE;
        }
        match (self.chip.function)(pad, self.regs.function(pad)) {
            signal::GPIO => self.regs.output_signal(pad),
            direct if (self.chip.direct_output)(pad) => direct,
            _ => signal::NONE,
        }
    }
    /// The configuration of a pad changed: which signal does it carry now?
    fn reroute(&mut self, pad: usize) {
        let new = self.signal_at(pad);
        let old = usize::from(std::mem::replace(&mut self.carries[pad], new as u16));
        for number in [old, new] {
            let first = self.carries.iter().position(|c| usize::from(*c) == number);
            self.routes[number] = first.unwrap_or(PADS) as u8;
        }
    }
    fn connect_input(&mut self, number: usize) {
        let unrouted = if signal::idles_high(number) { CONSTANT_HIGH } else { CONSTANT_LOW };
        self.sources[number] = match self.regs.input_select(number) {
            Some(pad) if usize::from(pad) < PADS => pad,
            Some(CONSTANT_HIGH) => CONSTANT_HIGH,
            Some(_) => CONSTANT_LOW,
            None => (0..PADS)
                .find(|p| (self.chip.direct_input)(*p) && (self.chip.function)(*p, self.regs.function(*p)) == number)
                .map_or(unrouted, |p| p as u8),
        };
    }
    fn list_inputs(&mut self) {
        self.fed.clear();
        let from_pads = self.sources.iter().enumerate().filter(|(_, pad)| usize::from(**pad) < PADS);
        self.fed.extend(from_pads.map(|(number, pad)| (*pad, number as u8)));
    }

    /// What the pad does to its wire, from everything that has a say in it.
    pub fn state(&self, pad: usize) -> Pad {
        if self.vdd < 1.0 {
            return Pad::Floats;
        }
        if let Some(pads) = self.usb
            && let Some(wire) = self.chip.usb_pads.iter().position(|p| *p == pad)
        {
            return pads[wire];
        }
        let (line, open_drain, strength, pulls) = if self.rtc.owns(pad) {
            self.rtc.state(pad)
        } else {
            (self.digital(pad), self.regs.open_drain(pad), self.regs.strength(pad), self.regs.pulls(pad))
        };
        if line.enabled {
            let swapped = self.chip.swapped_strengths >> pad & 1 != 0;
            let strength = if swapped { [0, 2, 1, 3][strength] } else { strength };
            match line.drive {
                Drive::Low => return Pad::Drives(0.0, DRIVE_OHMS[strength]),
                Drive::High if !open_drain => return Pad::Drives(self.vdd, DRIVE_OHMS[strength]),
                Drive::Average(duty) if !open_drain => return Pad::Drives(self.vdd * duty, DRIVE_OHMS[strength]),
                Drive::Clock(clock) => return Pad::Clock(clock),
                _ => {}
            }
        }
        match pulls {
            (true, false) => Pad::Drives(self.vdd, PULL_OHMS),
            (false, true) => Pad::Drives(0.0, PULL_OHMS),
            (true, true) => Pad::Drives(self.vdd / 2.0, PULL_OHMS / 2.0),
            (false, false) => Pad::Floats,
        }
    }
    fn digital(&self, pad: usize) -> Line {
        const OFF: Line = Line { drive: Drive::Low, enabled: false };
        let number = usize::from(self.carries[pad]);
        let enable = self.regs.enable >> pad & 1 != 0;
        if (self.chip.function)(pad, self.regs.function(pad)) != signal::GPIO {
            return self.lines.get(number).copied().unwrap_or(OFF);
        }
        let mut line = match self.lines.get(number) {
            Some(line) if self.regs.enable_from_peripheral(pad) => *line,
            Some(line) => Line { enabled: enable, ..*line },
            None if number == signal::GPIO => Line { drive: Drive::from(self.regs.out >> pad & 1 != 0), enabled: enable },
            None => OFF,
        };
        if self.regs.output_inverted(pad) {
            line.drive = line.drive.inverted();
        }
        line.enabled ^= self.regs.enable_inverted(pad);
        line
    }

    /// `{pad: function}` of every pad the firmware has configured.
    pub fn describe(&self) -> serde_json::Value {
        let mut pads = serde_json::Map::new();
        for pad in (0..PADS).filter(|p| self.pins[*p].is_some()) {
            let inputs = self.fed.iter().filter(|(from, _)| usize::from(*from) == pad && self.listens(pad));
            let inputs = inputs.map(|(_, number)| signal::input_name(usize::from(*number)));
            let number = usize::from(self.carries[pad]);
            let output = if self.usb.is_some() && self.chip.usb_pads.contains(&pad) {
                Some(["USB D-", "USB D+"][pad - self.chip.usb_pads[0]].to_owned())
            } else if self.rtc.owns(pad) {
                Some("RTC".to_owned())
            } else if number == signal::GPIO {
                (self.regs.enable >> pad & 1 != 0).then(|| "output".to_owned())
            } else {
                (number < signal::GPIO).then(|| signal::output_name(number))
            };
            let functions: Vec<String> = output.into_iter().chain(inputs).collect();
            if !functions.is_empty() {
                pads.insert(format!("GPIO{pad}"), functions.join(", ").into());
            }
        }
        pads.into()
    }
}

impl Soc {
    /// GPIO matrix, IO MUX and sigma delta. The pads float, except for the pull-ups and pull-downs of the reset state.
    pub(crate) fn gpio_reset(&mut self, mem: &mut Memory) {
        self.gpio.reset();
        self.gpio_apply_all(mem);
        self.gpio_interrupt();
    }

    /// The strapping pins are sampled when a reset of the whole chip ends (TRM 8.1). Bits: TRM register 6.15.
    pub(crate) fn gpio_sample_straps(&mut self) {
        let bit = |(pad, bit): &(usize, u32)| ((self.gpio.levels >> pad & 1) as u32) << bit;
        self.gpio.regs.strap = self.chip.straps.iter().map(bit).sum();
    }

    /// The USB serial port can restart the chip into download mode without GPIO0 being low. `false`: as the pins say.
    pub(crate) fn gpio_force_straps(&mut self, download: bool) {
        if download {
            self.gpio.regs.strap = self.gpio.regs.strap & !(3 << 2) | self.chip.forced_download;
        } else {
            self.gpio_sample_straps();
        }
    }

    /// GPIO0 was low, or as good as low, when the straps were last taken.
    pub(crate) fn gpio_wants_download(&self) -> bool {
        self.gpio.regs.strap >> 3 & 1 == 0
    }

    /// Supply voltage of the pads, 0 when the chip is off.
    pub(crate) fn gpio_supply(&mut self, mem: &mut Memory, volts: f64) {
        if (volts - self.gpio.vdd).abs() >= 0.01 {
            self.gpio.vdd = volts;
            self.gpio_apply_all(mem);
        }
    }

    /// Pads that are frozen (`RTC_CNTL_DIG_PAD_HOLD`, `RTC_CNTL_PAD_HOLD` and the forced variants), one bit each.
    pub(crate) fn gpio_hold(&mut self, mem: &mut Memory, pads: u64) {
        let released = self.gpio.held & !pads;
        self.gpio.held = pads;
        for pad in (0..PADS).filter(|p| released >> p & 1 != 0) {
            self.gpio_apply(mem, pad);
        }
        self.pump(mem);
    }

    /// The USB transceiver takes GPIO19 and GPIO20 and puts this on D- and D+, or lets go of them.
    pub(crate) fn gpio_usb(&mut self, mem: &mut Memory, pads: Option<[Pad; 2]>) {
        if self.gpio.usb != pads {
            self.gpio.usb = pads;
            for pad in self.chip.usb_pads {
                self.gpio_apply(mem, pad);
            }
            self.pump(mem);
        }
    }

    /// A peripheral changes one of its output signals. `None`: it lets go. Call `pump` when done with all of them.
    pub(crate) fn gpio_drive(&mut self, mem: &mut Memory, number: usize, drive: Option<Drive>) {
        let Some(line) = self.gpio.lines.get_mut(number) else { return };
        let new = Line { drive: drive.unwrap_or(line.drive), enabled: drive.is_some() };
        if std::mem::replace(line, new) == new || usize::from(self.gpio.routes[number]) >= PADS {
            return;
        }
        for pad in 0..PADS {
            if usize::from(self.gpio.carries[pad]) == number {
                self.gpio_apply(mem, pad);
            }
        }
    }

    /// Sends a character from every pad that carries this signal. It ends now.
    pub(crate) fn gpio_send_serial(&mut self, mem: &mut Memory, number: usize, byte: SerialByte) {
        if usize::from(self.gpio.routes[number]) >= PADS {
            return;
        }
        self.fabric.advance_to(self.ns());
        for pad in 0..PADS {
            if usize::from(self.gpio.carries[pad]) != number || !self.gpio.may_drive(pad) {
                continue;
            }
            let byte = SerialByte { inverted: byte.inverted != self.gpio.regs.output_inverted(pad), ..byte };
            if let Some(pin) = self.gpio.pins[pad].filter(|_| self.gpio.soldered >> pad & 1 != 0) {
                self.fabric.send_serial(pin, byte);
            }
            self.gpio_hear(mem, pad, byte); // the input buffer of the same pad
        }
        self.pump(mem);
    }

    /// Sends a burst from every pad that carries this signal.
    pub(crate) fn gpio_send_wave(&mut self, mem: &mut Memory, number: usize, wave: &Wave) {
        self.fabric.advance_to(self.ns());
        for pad in 0..PADS {
            if usize::from(self.gpio.carries[pad]) != number || !self.gpio.may_drive(pad) {
                continue;
            }
            let mut wave = wave.clone();
            if self.gpio.regs.output_inverted(pad) {
                wave.idle_high = !wave.idle_high;
                wave.edges.iter_mut().for_each(|(_, high)| *high = !*high);
            }
            if let Some(pin) = self.gpio.pins[pad].filter(|_| self.gpio.soldered >> pad & 1 != 0) {
                self.fabric.send_wave(pin, wave);
            }
        }
        self.pump(mem);
    }

    /// Two pins on the same wire.
    pub(crate) fn gpio_joined(&self, a: Option<PinId>, b: Option<PinId>) -> bool {
        a.zip(b).is_some_and(|(a, b)| self.fabric.net_of(a).is_some() && self.fabric.net_of(a) == self.fabric.net_of(b))
    }

    /// The registers of a pad changed. The caller must `pump` afterwards.
    fn gpio_reconfigure(&mut self, mem: &mut Memory, pad: usize) {
        self.gpio.reroute(pad);
        self.gpio_apply(mem, pad);
        self.gpio_see(mem, pad);
        self.gpio_listeners_changed(mem);
        let number = usize::from(self.gpio.carries[pad]);
        // the display and camera interface speaks for its many pins itself
        if self.flash_boot && number != signal::NONE && !signal::is_simulated(number) && !matches!(number, 132..=154) {
            self.report_feature(Unit::Gpio, &format!("the output {} at GPIO{pad}", signal::output_name(number)));
        }
    }

    /// Somebody inside the chip may have begun to look at a pad, or stopped: see `is_watched`.
    fn gpio_listeners_changed(&mut self, mem: &mut Memory) {
        self.ledc_refresh(mem);
    }

    fn gpio_apply_all(&mut self, mem: &mut Memory) {
        for pad in 0..PADS {
            self.gpio_apply(mem, pad);
        }
        self.pump(mem);
        for pad in 0..PADS {
            self.gpio_see(mem, pad);
        }
    }

    /// Put the pad's present state on its wire. The caller must `pump` afterwards.
    fn gpio_apply(&mut self, mem: &mut Memory, pad: usize) {
        let state = self.gpio.state(pad);
        let held = self.gpio.held >> pad & 1 != 0 && self.gpio.vdd >= 1.0;
        if held || self.gpio.applied[pad] == state {
            return;
        }
        self.gpio.applied[pad] = state;
        if let Some(pin) = self.gpio.pins[pad].filter(|_| self.gpio.soldered >> pad & 1 != 0) {
            self.fabric.advance_to(self.ns());
            match state {
                Pad::Floats => self.fabric.release(pin),
                Pad::Drives(volts, ohms) => self.fabric.drive(pin, volts, ohms),
                Pad::Clock(clock) => self.fabric.send_clock(pin, self.gpio.vdd, clock),
            }
        } else if let Pad::Drives(volts, _) = state {
            // no wire: the pad sees what it does itself
            let level = if volts >= 0.75 * self.gpio.vdd { Level::High } else { Level::Low };
            self.gpio_settled(mem, pad, level);
        }
    }

    /// The board moved a pin of the chip to another level.
    pub(crate) fn gpio_level(&mut self, mem: &mut Memory, pin: PinId, level: Level) {
        if let Some(pad) = self.gpio.locate(pin) {
            self.gpio_settled(mem, pad, level);
            if self.gpio.usb.is_some() && self.chip.usb_pads.contains(&pad) {
                self.usb_wires();
            }
        }
    }

    fn gpio_settled(&mut self, mem: &mut Memory, pad: usize, level: Level) {
        match level {
            Level::High => self.gpio.levels |= 1 << pad,
            Level::Low => self.gpio.levels &= !(1 << pad),
            Level::Floating => return,
        }
        self.gpio_see(mem, pad);
    }

    /// Passes a new level on to whoever is behind the input buffer of the pad.
    fn gpio_see(&mut self, mem: &mut Memory, pad: usize) {
        let high = self.gpio.levels >> pad & 1 != 0 && self.gpio.listens(pad);
        if (self.gpio.seen >> pad & 1 != 0) == high {
            return;
        }
        self.gpio.seen ^= 1 << pad;
        if self.gpio.regs.edge(pad, high) {
            self.gpio_interrupt();
        }
        for index in 0..self.gpio.fed.len() {
            let (from, number) = self.gpio.fed[index];
            if usize::from(from) == pad {
                let number = usize::from(number);
                self.gpio_signal(mem, number, high != self.gpio.regs.input_inverted(number));
            }
        }
    }

    /// An input signal moved.
    fn gpio_signal(&mut self, mem: &mut Memory, number: usize, high: bool) {
        match number {
            signal::UART_DATA..=20 => {
                let (n, wire) = ((number - signal::UART_DATA) / 3, (number - signal::UART_DATA) % 3);
                self.uart_input(mem, n, wire, high);
            }
            signal::PCNT_IN..=48 => self.pcnt_input(number - signal::PCNT_IN, high),
            signal::RMT..=84 => self.rmt_input(mem, number - signal::RMT, high),
            _ if signal::PASS.contains(&number) => self.gpio_drive(mem, number, Some(Drive::from(high))),
            _ => {}
        }
    }

    /// A character arrived at a pin of the chip.
    pub(crate) fn gpio_serial(&mut self, mem: &mut Memory, pin: PinId, byte: SerialByte) {
        if let Some(pad) = self.gpio.locate(pin) {
            self.gpio_hear(mem, pad, byte);
        }
    }

    fn gpio_hear(&mut self, mem: &mut Memory, pad: usize, byte: SerialByte) {
        if !self.gpio.listens(pad) {
            return;
        }
        for index in 0..self.gpio.fed.len() {
            let (from, number) = (usize::from(self.gpio.fed[index].0), usize::from(self.gpio.fed[index].1));
            if from == pad && matches!(number, 12 | 15 | 18) {
                let inverted = byte.inverted != self.gpio.regs.input_inverted(number);
                self.uart_hear(mem, (number - signal::UART_DATA) / 3, SerialByte { inverted, ..byte });
            }
        }
    }

    /// Moves the dedicated outputs, each change at its time.
    pub(crate) fn gpio_event(&mut self, mem: &mut Memory) {
        while let Some((_, core, levels)) = self.gpio.dedicated.pop_front_if(|(at, ..)| *at <= self.now) {
            self.fabric.advance_to(self.ns());
            for (bit, number) in signal::DEDICATED[core].into_iter().enumerate() {
                let on = self.gpio.dedicated_out.1 >> bit & 1 != 0;
                self.gpio_drive(mem, number, on.then(|| Drive::from(levels >> bit & 1 != 0)));
            }
            self.pump(mem);
        }
        self.events.set(slot::GPIO, self.gpio.dedicated.front().map_or(NEVER, |(at, ..)| *at));
    }

    /// `EE.SET_BIT_GPIO_OUT` and its likes.
    pub(crate) fn gpio_dedicate(&mut self, core: usize, levels: u8, at: Ticks) {
        self.gpio.dedicated_out.0 = levels;
        // the two cores take turns, so one of them may be earlier than what the other has left here
        let place = self.gpio.dedicated.iter().rposition(|(before, ..)| *before <= at).map_or(0, |index| index + 1);
        self.gpio.dedicated.insert(place, (at, core, levels));
        self.events.set(slot::GPIO, self.gpio.dedicated.front().map_or(NEVER, |(at, ..)| *at));
    }
    /// The registers behind them belong to the cores and are zero after their reset. Only the ESP32-C3 has one that switches them on.
    pub(crate) fn gpio_dedicated_reset(&mut self, mem: &mut Memory, cores: [bool; 2]) {
        let on = self.chip.sources.is_none();
        self.gpio.dedicated_out = (0, if on { 0xFF } else { 0 });
        self.gpio.dedicated.retain(|(_, core, _)| !cores[*core]);
        for (numbers, _) in signal::DEDICATED.into_iter().zip(cores).filter(|(_, concerned)| *concerned) {
            for number in numbers {
                self.gpio_drive(mem, number, on.then_some(Drive::Low));
            }
        }
    }
    /// What was last written to the dedicated outputs, and which are on.
    pub(crate) fn gpio_dedicated_outputs(&self) -> (u8, u8) {
        self.gpio.dedicated_out
    }
    /// Switch them on and off, for a chip that can do that.
    pub(crate) fn gpio_dedicated_enable(&mut self, mem: &mut Memory, enabled: u8) {
        self.gpio.dedicated_out.1 = enabled;
        for (bit, number) in signal::DEDICATED[0].into_iter().enumerate() {
            let high = self.gpio.dedicated_out.0 >> bit & 1 != 0;
            self.gpio_drive(mem, number, (enabled >> bit & 1 != 0).then(|| Drive::from(high)));
        }
        self.pump(mem);
    }
    /// `EE.GET_GPIO_IN`
    pub(crate) fn gpio_dedicated_inputs(&self, core: usize) -> u8 {
        signal::DEDICATED[core].iter().enumerate().fold(0, |bits, (bit, number)| bits | u8::from(self.gpio.input(*number)) << bit)
    }
}
