//! What a chip model sees: its pins, the clock and the outside world through `Ctx`.
use crate::paths::{Carries, Join};
use crate::solver::{Edge, NONE};
use crate::state::{Command, Core, Rail};
use crate::{
    Clock, I2sFrame, I2sPins, Kind, Level, Mount, Ns, PartId, PinId, Screen, SerialByte, SerialPort, Setting, Severity, Sound,
    Story, Stream, UsbDevice, UsbFunction, UsbPacket, UsbReply, VideoSignal, Wave,
};
use serde_json::{Map, Value};
use std::rc::Rc;

/// A chip, connector plug-in or passive. All methods have empty defaults; implement what the part does.
///
/// Callbacks never nest: anything a part does through `Ctx` is queued and carried out after the callback
/// returns, so a model never sees itself re-entered.
pub trait Part {
    /// Pins and nets exist. Declare supply rails with `ctx.require_power` and drive always-on outputs.
    fn start(&mut self, _ctx: &mut Ctx) {}
    /// Supply came up (`on`: do a power-on reset) or went away (`!on`: the fabric already released the pins).
    fn on_power(&mut self, _ctx: &mut Ctx, _on: bool) {}
    /// A net settled at a different logic level at this pin.
    fn on_level(&mut self, _ctx: &mut Ctx, _pin: PinId, _level: Level) {}
    /// A timer requested with `ctx.after` expired.
    fn on_timer(&mut self, _ctx: &mut Ctx, _token: u32) {}
    fn on_serial(&mut self, _ctx: &mut Ctx, _pin: PinId, _byte: SerialByte) {}
    fn on_wave(&mut self, _ctx: &mut Ctx, _pin: PinId, _wave: &Rc<Wave>) {}
    /// Bits of a fast link, for a pin that asked for them with `ctx.take_stream`. Another sender may still make edges.
    fn on_stream(&mut self, _ctx: &mut Ctx, _pin: PinId, _bits: &Rc<Stream>) {}
    /// The byte that came back for `ctx.send_spi`.
    fn on_spi(&mut self, _ctx: &mut Ctx, _answer: u8) {}
    /// A clock that runs by itself arrived at this pin, changed, or ended (`None`); also right after `on_power` for those that
    /// run already. Its edges do not come through
    /// `on_level`, unless the part asked for them with `ctx.want_edges`.
    fn on_clock(&mut self, _ctx: &mut Ctx, _pin: PinId, _clock: Option<&Clock>) {}
    /// The video signal at this pin appeared, changed or vanished. Read it with `ctx.video(pin)`.
    fn on_video(&mut self, _ctx: &mut Ctx, _pin: PinId) {}
    fn on_sound(&mut self, _ctx: &mut Ctx, _pin: PinId, _sound: &Sound) {}
    /// Whether the next byte that an SPI master clocks into this pin may come through `on_bits`. Only for parts that would otherwise hear
    /// its sixteen edges (`want_edges`). Adds its own pins that may change with every bit.
    fn takes_bits(&mut self, _ctx: &mut Ctx, _clock: PinId, _mode: u8, _moving: &mut Vec<PinId>) -> bool {
        false
    }
    /// A byte that an SPI master clocks over the wires of this part, all at once. `data` has the bits, highest first, at every pin of the
    /// part that gets any; all others keep their level. The part adds to `out` what came out of its own pins meanwhile, as they were just
    /// before the edge at which everybody takes a bit.
    fn on_bits(&mut self, _ctx: &mut Ctx, _clock: PinId, _data: &[(PinId, u8)], _mode: u8, _out: &mut Vec<(PinId, u8)>) {}
    /// The voltage at a pin watched with `ctx.watch_volts` changed. Once per settled change of the board, so when pins move
    /// together `ctx.volts` gives the new voltage of all of them. Not while the part has no power, if it ever asked for some.
    fn on_volts(&mut self, _ctx: &mut Ctx, _pin: PinId, _volts: Option<f64>) {}
    /// Somebody used `usb` or `serial`: get to work on what they queued.
    fn on_usb(&mut self, _ctx: &mut Ctx) {}
    /// Electrical parts only (regulators, diodes, switches). Called on every solver pass while unpowered or
    /// powered alike; read voltages and drive pins until nothing changes.
    fn settle(&mut self, _ctx: &mut Ctx) {}
    /// Electrical parts only: voltages are final. Look for abuse and report it, do not change anything.
    fn check(&mut self, _ctx: &mut Ctx) {}
    /// True if `settle` must be called. Keeps the solver from visiting every chip.
    fn is_electrical(&self) -> bool {
        false
    }
    /// Electrical parts that can pass a supply on and do not: the pin that keeps them from it, a gate or an enable pin.
    fn held_off_by(&self) -> Option<PinId> {
        None
    }

    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        None
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        None
    }
    fn i2s(&mut self) -> Option<&mut dyn I2sTarget> {
        None
    }
    fn pdm(&mut self) -> Option<&mut dyn PdmTarget> {
        None
    }
    /// Its USB device port. Whoever uses it calls `on_usb` afterwards (`Fabric::usb` does).
    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        None
    }
    /// Serial ports a computer gets from this part, counted from 0 until `None`.
    fn serial(&mut self, _index: usize) -> Option<&mut dyn SerialPort> {
        None
    }
    /// A USB device that a host on this board can talk to: a keyboard in its port.
    fn usb_device(&mut self) -> Option<&mut dyn UsbDevice> {
        None
    }
    /// The answer to `ctx.usb_packet`. It is known at once; on the wire the transaction takes until `took` from now.
    fn on_usb_reply(&mut self, _ctx: &mut Ctx, _took: Ns, _reply: UsbReply) {}
    /// The picture on a display or monitor.
    fn screen(&mut self) -> Option<&Screen> {
        None
    }
    /// How the display lies on its module. `None` if it is not one that everybody knows.
    fn mount(&self) -> Option<Mount> {
        None
    }
    /// The sound a speaker made since the last call, or the picture of what a recorder got.
    fn take_sound(&mut self) -> Vec<Sound> {
        Vec::new()
    }
    /// Contents of a memory chip or card, as long as the memory is big, to be filled before power-on and saved afterwards.
    fn contents(&mut self) -> Option<&mut Vec<u8>> {
        None
    }

    /// Live state for the UI and tests, e.g. `{"gyro_dps":[0,0,0]}`.
    fn describe(&self) -> Value {
        Value::Object(Map::new())
    }
    /// The settings worth a control on a page. `describe` shows their present values under the same keys.
    fn settings(&self) -> Vec<Setting> {
        Vec::new()
    }
    /// Change something from outside: a stick, a gyro rate, a switch position.
    fn set(&mut self, _ctx: &mut Ctx, key: &str, _value: &Value) -> Result<(), String> {
        Err(format!("no setting named {key}"))
    }
}

/// The byte-level side of an SPI slave. The fabric calls `exchange` only while the chip is powered, its CS is
/// low and its clock pin is really on the master's clock net.
pub trait SpiTarget {
    /// CS, SCK, data in (MOSI), data out (MISO). A chip that never answers names its data input twice.
    fn pins(&self) -> [PinId; 4];
    fn max_hz(&self) -> u32;
    fn supports_mode(&self, mode: u8) -> bool;
    fn select(&mut self, ctx: &mut Ctx, selected: bool);
    /// Full duplex: returns the byte shifted out during the same eight clocks.
    fn exchange(&mut self, ctx: &mut Ctx, mosi: u8) -> u8;
    /// The byte that the next `exchange` will return. Changes nothing: it may never be clocked out. A master that wiggles
    /// its pins reads it bit by bit before the chip has seen the whole byte that comes in, so it can only depend on earlier
    /// bytes.
    fn next_out(&self, _ctx: &Ctx) -> u8 {
        0xFF
    }
    /// The last selection, made again, would get the same answers and change nothing, until something else happens on the board: a memory that
    /// was asked for its state. Programs ask that thousands of times while they wait, and a processor may leave out what is alike.
    fn is_same_again(&self) -> bool {
        false
    }
    /// How the next byte travels. Only chips with dual or quad modes need it.
    fn lanes(&self) -> Lanes {
        Lanes::default()
    }
    /// The third and fourth data line (WP/IO2, HOLD/IO3) of a chip with quad modes.
    fn quad_pins(&self) -> Option<[PinId; 2]> {
        None
    }
}

/// Data lines in use, 1, 2 or 4. With more than one the byte goes one way only: in when `reads`, else out. One line that
/// does not read is a half duplex chip that answers on its data input pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lanes {
    pub count: u8,
    /// The chip takes the byte in.
    pub reads: bool,
}

impl Default for Lanes {
    fn default() -> Self {
        Self { count: 1, reads: true }
    }
}

/// An I2S chip. The fabric calls `frame` only while the chip is powered and its clock, select and data pins are on the
/// wires of the bus.
pub trait I2sTarget {
    fn pins(&self) -> I2sPins;
    /// Frames pass, all in the format of the first, the last of which ends now. A chip that sends puts its left and right
    /// samples into `answers`, as long as `frames`, and leaves `None` in the half in which it lets go of the line.
    fn frames(&mut self, ctx: &mut Ctx, frames: &[I2sFrame], answers: &mut [[Option<i32>; 2]]);
}

/// A chip with a one-bit pulse density output: a digital microphone.
pub trait PdmTarget {
    /// Clock, data.
    fn pins(&self) -> [PinId; 2];
    /// Sends on the rising edge of the clock, as most do with their L/R pin high, instead of the falling one.
    fn rising(&self) -> bool;
    /// The `out.len() * 8` bits up to now at this clock, most significant first.
    fn bits(&mut self, ctx: &mut Ctx, clock_hz: u32, out: &mut [u8]);
}

pub trait I2cTarget {
    /// SCL, SDA.
    fn pins(&self) -> [PinId; 2];
    /// True = ACK.
    fn start(&mut self, ctx: &mut Ctx, address: u8, read: bool) -> bool;
    fn write(&mut self, ctx: &mut Ctx, value: u8) -> bool;
    fn read(&mut self, ctx: &mut Ctx) -> u8;
    fn stop(&mut self, ctx: &mut Ctx);
    /// For a chip that connects its bus with others: clock and data of those that hear and answer now as if they were this one.
    fn passes(&self, _to: &mut Vec<[PinId; 2]>) {}
}

/// A switchable connection between two pins, made with `Ctx::branch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Branch(pub(crate) u32);

/// Changes of current that `Ctx::is_worth` lets through, usually and when the fabric catches up with the small ones.
const WORTH_AMPS: f64 = 1e-3;
const WORTH_AMPS_EXACT: f64 = 1e-6;
/// How often a part may react to small changes each time.
const REACTIONS_EXACT: u32 = 200;

/// Handed to every callback. Reads are immediate, actions are queued.
pub struct Ctx<'a> {
    pub(crate) core: &'a mut Core,
    pub(crate) part: PartId,
}

impl Ctx<'_> {
    pub fn now(&self) -> Ns {
        self.core.now
    }
    /// When what is being told now really happened. Earlier than `now` when a processor did it that is catching up with
    /// another one: use it to measure the distance between edges.
    pub fn at(&self) -> Ns {
        self.core.at
    }
    pub fn powered(&self) -> bool {
        self.core.part_info[self.part.0 as usize].powered
    }

    /// First pin with this role name. Use in `start`, keep the id.
    pub fn pin(&self, name: &str) -> Option<PinId> {
        self.core.find_pin(self.part, name)
    }
    pub fn pins_named(&self, name: &str) -> Vec<PinId> {
        self.core.pins_named(self.part, name).collect()
    }
    /// First pin with this role that is soldered to something, else any pin with it. For roles with several pads.
    pub fn soldered_pin(&self, name: &str) -> Option<PinId> {
        self.core.pins_named(self.part, name).find(|p| self.is_soldered(*p)).or_else(|| self.pin(name))
    }
    pub fn is_soldered(&self, pin: PinId) -> bool {
        self.core.net(pin) != NONE
    }
    /// Other pins, of any part, on the net of this pin.
    pub fn pins_connected(&self, pin: PinId) -> usize {
        self.core.solver.net_pins.of(self.core.net(pin)).len().saturating_sub(1)
    }
    /// The two pins are on one wire, perhaps through a coil, a ferrite or small resistors. Not in `start`, where the
    /// board is still being put together.
    pub fn joined(&self, a: PinId, b: PinId) -> bool {
        let signal = self.core.signal(a);
        signal != NONE && signal == self.core.signal(b)
    }
    /// This part's own reference, e.g. "U2".
    pub fn reference(&self) -> String {
        self.core.part_info[self.part.0 as usize].reference.clone()
    }
    /// "U2 pin 13 (SCLK)", for messages.
    pub fn pin_label(&self, pin: PinId) -> String {
        self.core.label(pin)
    }
    /// Name of the net at a pin, "unconnected" when there is none.
    pub fn net_name(&self, pin: PinId) -> String {
        self.core.net_name(self.core.net(pin)).to_string()
    }

    /// The pin `to` of a part of this model whose pin `from` is on the net of `pin`: the cathode of the rectifier at the
    /// switch pin of a boost converter, for example. Only in `start`.
    pub fn behind(&self, pin: PinId, model: &str, from: &str, to: &str) -> Option<PinId> {
        self.core.behind(pin, model, from, to)
    }

    /// The pin is on the net that all voltages are measured from. Not in `start`.
    pub fn is_ground(&self, pin: PinId) -> bool {
        self.core.solver.is_ground(self.core.net(pin))
    }
    /// An output on the net of this pin holds it, with less than 1 kOhm: not only a pull-up, a bias or a resistor to another net.
    pub fn is_driven(&self, pin: PinId) -> bool {
        let solver = &self.core.solver;
        solver.net_pins.of(self.core.net(pin)).iter().any(|pin| solver.drives[*pin as usize].siemens > 1e-3)
    }
    /// Sum of the capacitors directly between this pin's net and ground, in farads.
    pub fn capacitance_to_ground(&self, pin: PinId) -> f64 {
        self.core.capacitance_to_ground(pin)
    }
    /// Frequency of the crystal between this pin and another pin of this part, or of the clock that another part sends to this pin.
    /// `None` if there is neither. A clock module needs some milliseconds to start; `on_clock` tells when it does.
    pub fn crystal_hz(&self, pin: PinId) -> Option<f64> {
        self.core.crystal_hz(pin)
    }

    pub fn level(&self, pin: PinId) -> Level {
        self.core.level(pin)
    }
    /// `None` when the net floats or the pad is unconnected.
    pub fn volts(&self, pin: PinId) -> Option<f64> {
        self.core.volts(pin)
    }

    /// For which share of the time the wire at this pin is high, if a processor sends a PWM there, perhaps through resistors, that is
    /// so fast that only its average is on the wire. An LED conducts in just that share of the time.
    pub fn pwm_share(&self, pin: PinId) -> Option<f64> {
        self.core.pwm_share(pin)
    }

    /// Hear about every change of the voltage at this pin, through `on_volts`. Only for parts that need more than the level,
    /// such as the input of a monitor or of an ADC: a wire that is not watched costs nothing. Call it in `start`.
    pub fn watch_volts(&mut self, pin: PinId) {
        self.core.pins[pin.0 as usize].watched = true;
        let net = self.core.net(pin);
        if let Some(net) = self.core.nets.get_mut(net as usize) {
            net.watched = true;
        }
    }

    /// Drive a voltage behind a resistance.
    pub fn drive(&mut self, pin: PinId, volts: f64, ohms: f64) {
        self.core.queue.push_back(Command::Drive { pin, volts, ohms });
    }
    /// Push-pull output at this part's I/O voltage (see `set_io`).
    pub fn drive_logic(&mut self, pin: PinId, high: bool) {
        let volts = if high { self.core.part_info[self.part.0 as usize].io_volts } else { 0.0 };
        self.drive(pin, volts, 30.0);
    }
    pub fn release(&mut self, pin: PinId) {
        self.core.queue.push_back(Command::Release { pin });
    }

    /// Lets go of every pin, as a dead chip does.
    pub(crate) fn let_go(&mut self) {
        for pin in self.core.part_info[self.part.0 as usize].pins.clone() {
            self.release(pin);
            self.load(pin, 0.0);
        }
    }

    /// Output-high voltage and input thresholds. Defaults: 3.3 V, 0.8 V, 2.0 V.
    pub fn set_io(&mut self, io_volts: f64, vil_max: f64, vih_min: f64) {
        let info = &mut self.core.part_info[self.part.0 as usize];
        info.io_volts = io_volts;
        for pin in info.pins.clone() {
            self.core.solver.set_full(pin.0 as usize, io_volts);
            self.core.set_thresholds(pin, vil_max, vih_min);
        }
    }
    /// Input thresholds of one pin, for parts whose sides run from different supplies.
    pub fn set_thresholds(&mut self, pin: PinId, vil_max: f64, vih_min: f64) {
        self.core.set_thresholds(pin, vil_max, vih_min);
    }
    /// The part is powered only while every declared rail is inside its range. A part without rails is always on.
    /// Call it in `start`.
    pub fn require_power(&mut self, supply: PinId, ground: PinId, min_volts: f64, max_volts: f64) {
        let rail = Rail { supply, ground, min: min_volts, max: max_volts };
        self.core.part_info[self.part.0 as usize].rails.push(rail);
    }

    /// Absolute maximum ratings of a pin against ground; exceeding them is reported. Call it again when they change,
    /// e.g. in `on_power` for inputs rated for the I/O supply plus 0.3 V. Without it a chip's supply pins take ten
    /// percent more than the rail range and its other pins 0.5 V more.
    pub fn limit_volts(&mut self, pin: PinId, min: f64, max: f64) {
        self.core.limit_volts(pin, min, max);
    }
    /// Current this pin's driver may source or sink before it counts as a conflict or short. Defaults: 20 mA,
    /// or 5 A for a driver of an ohm or less.
    pub fn limit_amps(&mut self, pin: PinId, amps: f64) {
        self.core.pins[pin.0 as usize].amps_max = amps;
    }

    /// Logic passes between two pins in both directions, as in a TXS0102 or PCA9306 translator: bytes, characters
    /// and bursts on one side are heard on the other. Levels stay up to the part. Only in `start`.
    pub fn join(&mut self, a: PinId, b: PinId) {
        let (a, b) = (self.core.net(a), self.core.net(b));
        self.core.joins.push(Join { a, b, part: self.part, carries: Carries::Logic, ohms: 0.0 });
    }

    /// `settle` has nothing to do with the voltage at this pin: only its level counts, and `on_level` tells that. It keeps an electrical
    /// part from being asked at every edge of a fast signal. Only in `start`.
    pub fn logic_only(&mut self, pin: PinId) {
        self.core.pins[pin.0 as usize].logic_only = true;
    }

    // ---- for power parts ---------------------------------------------------------------------------------
    /// Make an open connection between two pins. Only in `start`: the solver plans with it.
    pub fn branch(&mut self, a: PinId, b: PinId) -> Branch {
        let (a, b) = (self.core.net(a), self.core.net(b));
        let edges = &mut self.core.solver.edges;
        edges.push(Edge { switched: true, ..Edge::new(a, b, 0.0, self.part) });
        Branch(edges.len() as u32 - 1)
    }
    /// The same for the charge of a capacitor on a signal wire, which does not move supplies.
    pub(crate) fn charge_branch(&mut self, a: PinId, b: PinId) -> Branch {
        let branch = self.branch(a, b);
        self.core.solver.edges[branch.0 as usize].keeps = true;
        branch
    }
    /// The pull-up (or pull-down) inside a chip: a resistor between a supply pin and a signal pin, there with and without
    /// power. A pull-up made with `drive` is a source of its own: with the pin tied to the rail it would feed the chip
    /// that it belongs to. Only in `start`.
    pub fn pull(&mut self, pin: PinId, supply: PinId, ohms: f64) {
        let branch = self.branch(supply, pin);
        self.close_branch(branch, ohms, 0.0);
    }
    /// What this pin drives high comes from the supply at `supply`, and so does its current. Only in `start`.
    pub fn feed(&mut self, pin: PinId, supply: PinId) {
        self.core.feed(pin, supply);
    }
    /// The same for every signal pin without a supply of its own. Goes without saying for a chip whose rails are all on one net.
    /// Only in `start`.
    pub fn feed_rest(&mut self, supply: PinId) {
        self.core.part_info[self.part.0 as usize].io_supply = Some(supply);
    }
    /// This output is a source of its own even if the chip has only one supply: the part tells that with `load` what it takes. For outputs
    /// that stand for an average, such as those of a motor driver. Only in `start`.
    pub fn feeds_itself(&mut self, pin: PinId) {
        self.core.pins[pin.0 as usize].own_source = true;
    }
    /// Close a branch with a resistance and the voltage `volts(a) - volts(b)` it has at zero current.
    pub fn close_branch(&mut self, branch: Branch, ohms: f64, volts: f64) {
        self.core.queue.push_back(Command::Branch { edge: branch.0, state: Some((ohms, volts)) });
    }
    pub fn open_branch(&mut self, branch: Branch) {
        self.core.queue.push_back(Command::Branch { edge: branch.0, state: None });
    }
    /// Current from `a` to `b` through a branch.
    pub fn branch_amps(&self, branch: Branch) -> f64 {
        self.core.solver.edge_amps(branch.0 as usize)
    }
    /// Current this pin pushes into its net (negative: it draws).
    pub fn amps(&self, pin: PinId) -> f64 {
        self.core.solver.pin_amps(pin.0 as usize)
    }
    /// Draw a supply current at a pin, on top of whatever it drives.
    pub fn load(&mut self, pin: PinId, amps: f64) {
        self.core.queue.push_back(Command::Load { pin, amps });
    }
    /// Whether a change of current is worth being passed on at once, from the output of a regulator to its input for example.
    /// When it is not, `settle` is called again soon, and then it is: small changes come with every edge of a signal.
    pub fn is_worth(&mut self, amps: f64) -> bool {
        if self.core.solver.exact {
            let reactions = &mut self.core.reactions[self.part.0 as usize];
            *reactions += 1;
            return amps.abs() > if *reactions <= REACTIONS_EXACT { WORTH_AMPS_EXACT } else { WORTH_AMPS };
        }
        if amps.abs() > WORTH_AMPS_EXACT && amps.abs() <= WORTH_AMPS {
            self.core.solver.leftover = true;
            if !self.core.later.contains(&self.part.0) {
                self.core.later.push(self.part.0);
            }
        }
        amps.abs() > WORTH_AMPS
    }
    /// What a converter or switch takes at its input for what it gives at its output: `load`, if the change is worth it.
    pub fn pass_on(&mut self, input: PinId, amps: f64) {
        let more = amps + self.amps(input);
        if self.is_worth(more) {
            // Behind a weak source each step overshoots, back and forth forever. Smaller and smaller ones get there.
            let steps = if self.core.solver.exact { self.core.reactions[self.part.0 as usize] / 16 } else { 0 };
            self.load(input, amps - more + more / f64::from(1 + steps));
        }
    }
    /// Force a current into the net instead of driving a voltage: a regulator in current limit.
    pub fn inject(&mut self, pin: PinId, amps: f64) {
        self.core.queue.push_back(Command::Inject { pin, amps });
    }
    /// ", through R99 into GND": the biggest other consumer at a pin, to finish a sentence about a short.
    pub fn where_current_goes(&self, pin: PinId) -> String {
        self.core.where_current_goes(self.core.net(pin), pin)
    }

    /// Call `on_timer(token)` once, `delay` ns from now. Re-arm inside the callback for a periodic timer.
    pub fn after(&mut self, delay: Ns, token: u32) {
        let at = self.core.now.saturating_add(delay);
        self.core.schedule(at, self.part, token);
    }
    /// Drop every pending timer of this part with this token.
    pub fn cancel(&mut self, token: u32) {
        self.core.cancel(self.part, token);
    }

    /// The UART behind this pin is set to this speed. Characters sent differently arrive garbled or not at all,
    /// and the mismatch is reported. Characters made of single edges (an FPGA, bit-banging) are heard too.
    pub fn listen(&mut self, pin: PinId, baud: u32, inverted: bool) {
        self.core.listen(pin, Some((baud, inverted)));
    }
    /// Hear the bytes of SPI and I2C masters at this pin bit by bit, through `on_level`, for a part that is no target on that
    /// bus. Clocks, characters and bursts still come in one piece.
    pub fn want_bits(&mut self, pin: PinId, on: bool) {
        self.core.queue.push_back(Command::WantBits { pin, on });
    }
    pub fn send_serial(&mut self, pin: PinId, byte: SerialByte) {
        self.core.queue.push_back(Command::Serial { pin, byte });
    }
    /// One byte as the master of an SPI bus, most significant bit first. `wires` are SCK, MOSI and MISO; the chips on
    /// them must be selected already. It is over at once, so call this when its last clock is due. `on_spi` gets the
    /// answer.
    pub fn send_spi(&mut self, wires: [Option<PinId>; 3], value: u8, hz: u32, mode: u8) {
        self.core.queue.push_back(Command::Spi { part: self.part, wires, value, hz, mode });
    }
    /// This pin takes the bits of a fast link in pieces, see `on_stream`.
    pub fn take_stream(&mut self, pin: PinId, on: bool) {
        self.core.queue.push_back(Command::TakeStream { pin, on });
    }
    pub fn send_wave(&mut self, pin: PinId, wave: Wave) {
        self.core.queue.push_back(Command::Wave { pin, wave: Rc::new(wave) });
    }
    /// As a USB host: send a token to whatever is on these two lines, D+ and D-. `on_usb_reply` gets the answer.
    pub fn usb_packet(&mut self, lines: [PinId; 2], packet: UsbPacket) {
        self.core.queue.push_back(Command::UsbPacket { lines, packet });
    }
    /// As a USB host: the bus reset on these two lines is over.
    pub fn usb_reset(&mut self, lines: [PinId; 2]) {
        self.core.queue.push_back(Command::UsbReset { lines });
    }
    pub fn set_video(&mut self, pin: PinId, signal: Option<VideoSignal>) {
        self.core.queue.push_back(Command::Video { pin, signal });
    }
    /// Play a stretch of sound on a pin. Everybody it reaches gets `on_sound` at once, so send it when it is over.
    pub fn send_sound(&mut self, pin: PinId, sound: Sound) {
        self.core.queue.push_back(Command::Sound { pin, sound });
    }
    pub fn video(&self, pin: PinId) -> Option<VideoSignal> {
        self.core.video_at(pin)
    }

    /// Something is wrong. Told once per kind and `refs` (the parts, pins or nets it is about), counted afterwards. The
    /// story is a sentence, or a `Story` that also shows what was measured.
    pub fn report<S: Into<Story>>(&mut self, severity: Severity, kind: Kind, refs: &[&str], story: impl FnOnce() -> S) {
        self.core.report(severity, kind, refs, story);
    }
}
