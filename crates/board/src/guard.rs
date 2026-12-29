//! Keeps a bug in one model from taking the program with it. A panic is caught here, inside the module, because only the
//! copy of std that raised it can catch it. The part is dead from then on, and the board goes on.
use crate::media::{I2sFrame, I2sPins, Mount, Screen, Sound};
use crate::part::{Ctx, I2cTarget, I2sTarget, Lanes, Part, PdmTarget, SpiTarget};
use crate::{
    Clock, Kind, Level, NewPart, Ns, PartSpec, PinId, SerialByte, SerialPort, Setting, Severity, Stream, UsbDevice, UsbFunction,
    UsbPacket, UsbReply, Wave,
};
use serde_json::{Value, json};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

pub(crate) fn words(panic: &(dyn Any + Send)) -> String {
    let text = panic.downcast_ref::<&str>().map(ToString::to_string).or_else(|| panic.downcast_ref::<String>().cloned());
    text.unwrap_or_else(|| "it gave no reason".into())
}

struct Guard {
    /// In a cell because a part hands out its side of a bus only for an exclusive reference, also for a mere question.
    inner: RefCell<Box<dyn Part>>,
    /// What the model said when it broke down.
    broken: RefCell<Option<String>>,
    dead: Cell<bool>,
    told: Cell<bool>,
    /// Which buses it is on, in the order of `Side`. Asked for once after the start, because the board asks for every byte.
    sides: [Cell<Option<bool>>; 5],
}

#[derive(Clone, Copy)]
enum Side {
    Spi,
    I2c,
    I2s,
    Pdm,
    Usb,
}

/// Stands in for a model that did not even start.
struct Nothing;
impl Part for Nothing {}

/// Makes a part whose panics stay in this module.
pub fn part(spec: &PartSpec, new: NewPart) -> Option<Box<dyn Part>> {
    let (inner, broken) = match catch_unwind(|| new(spec)) {
        Ok(part) => (part?, None),
        Err(panic) => (Box::new(Nothing) as Box<dyn Part>, Some(words(panic.as_ref()))),
    };
    let dead = Cell::new(broken.is_some());
    Some(Box::new(Guard {
        inner: RefCell::new(inner),
        broken: RefCell::new(broken),
        dead,
        told: Cell::new(false),
        sides: Default::default(),
    }))
}

impl Guard {
    fn works(&self) -> bool {
        !self.dead.get()
    }
    fn is_on(&self, side: Side, look: impl FnOnce(&mut dyn Part) -> bool) -> bool {
        let known = &self.sides[side as usize];
        self.works()
            && known.get().unwrap_or_else(|| {
                let found = self.ask(look).unwrap_or(false);
                known.set(Some(found));
                found
            })
    }
    /// One call of the model. `None` once it is broken.
    fn ask<R>(&self, action: impl FnOnce(&mut dyn Part) -> R) -> Option<R> {
        if !self.works() {
            return None;
        }
        let mut inner = self.inner.borrow_mut();
        match catch_unwind(AssertUnwindSafe(|| action(inner.as_mut()))) {
            Ok(result) => Some(result),
            Err(panic) => {
                *self.broken.borrow_mut() = Some(words(panic.as_ref()));
                self.dead.set(true);
                None
            }
        }
    }
    /// The same with the board at hand, which then hears about it.
    fn call<R>(&self, ctx: &mut Ctx, action: impl FnOnce(&mut dyn Part, &mut Ctx) -> R) -> Option<R> {
        let result = self.ask(|part| action(part, ctx));
        if result.is_none() {
            self.tell(ctx);
        }
        result
    }
    #[cold]
    fn tell(&self, ctx: &mut Ctx) {
        if self.told.replace(true) {
            return;
        }
        ctx.let_go();
        let (name, why) = (ctx.reference(), self.broken.borrow().clone().unwrap_or_default());
        ctx.report(Severity::Error, Kind::Program, &[&name, "model"], || {
            format!(
                "the model of {name} has a bug and stopped: {why}. {name} is dead from here on, the rest of the board goes on"
            )
        });
    }
}

/// Calls that a part gets with the board at hand and answers with nothing.
macro_rules! forward {
    ($($name:ident($($arg:ident: $type:ty),*);)*) => {
        $(fn $name(&mut self, ctx: &mut Ctx $(, $arg: $type)*) {
            self.call(ctx, |part, ctx| part.$name(ctx $(, $arg)*));
        })*
    };
}

impl Part for Guard {
    fn start(&mut self, ctx: &mut Ctx) {
        self.call(ctx, |part, ctx| part.start(ctx));
        self.sides = Default::default(); // it knows its pins now
    }
    forward! {
        on_power(on: bool);
        on_level(pin: PinId, level: Level);
        on_timer(token: u32);
        on_serial(pin: PinId, byte: SerialByte);
        on_wave(pin: PinId, wave: &Rc<Wave>);
        on_stream(pin: PinId, bits: &Rc<Stream>);
        on_spi(answer: u8);
        on_clock(pin: PinId, clock: Option<&Clock>);
        on_video(pin: PinId);
        on_sound(pin: PinId, sound: &Sound);
        on_volts(pin: PinId, volts: Option<f64>);
        on_usb();
        on_usb_reply(took: Ns, reply: UsbReply);
        settle();
        check();
    }
    fn takes_bits(&mut self, ctx: &mut Ctx, clock: PinId, mode: u8, moving: &mut Vec<PinId>) -> bool {
        let mut takes = false;
        self.call(ctx, |part, ctx| takes = part.takes_bits(ctx, clock, mode, moving));
        takes
    }
    fn on_bits(&mut self, ctx: &mut Ctx, clock: PinId, data: &[(PinId, u8)], mode: u8, out: &mut Vec<(PinId, u8)>) {
        self.call(ctx, |part, ctx| part.on_bits(ctx, clock, data, mode, out));
    }
    fn is_electrical(&self) -> bool {
        self.ask(|part| part.is_electrical()).unwrap_or(false)
    }
    fn held_off_by(&self) -> Option<PinId> {
        self.ask(|part| part.held_off_by()).flatten()
    }
    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        self.is_on(Side::Spi, |part| part.spi().is_some()).then_some(self as &mut dyn SpiTarget)
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        self.is_on(Side::I2c, |part| part.i2c().is_some()).then_some(self as &mut dyn I2cTarget)
    }
    fn i2s(&mut self) -> Option<&mut dyn I2sTarget> {
        self.is_on(Side::I2s, |part| part.i2s().is_some()).then_some(self as &mut dyn I2sTarget)
    }
    fn pdm(&mut self) -> Option<&mut dyn PdmTarget> {
        self.is_on(Side::Pdm, |part| part.pdm().is_some()).then_some(self as &mut dyn PdmTarget)
    }
    fn usb_device(&mut self) -> Option<&mut dyn UsbDevice> {
        self.is_on(Side::Usb, |part| part.usb_device().is_some()).then_some(self as &mut dyn UsbDevice)
    }
    // The computer's side of a port, pictures and memories are lent out as they are. A panic in there ends the program, after
    // std has printed its message and the line of the model.
    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        if self.works() { self.inner.get_mut().usb() } else { None }
    }
    fn serial(&mut self, index: usize) -> Option<&mut dyn SerialPort> {
        if self.works() { self.inner.get_mut().serial(index) } else { None }
    }
    fn screen(&mut self) -> Option<&Screen> {
        if self.works() { self.inner.get_mut().screen() } else { None }
    }
    fn mount(&self) -> Option<Mount> {
        if self.works() { self.inner.borrow().mount() } else { None }
    }
    fn contents(&mut self) -> Option<&mut Vec<u8>> {
        if self.works() { self.inner.get_mut().contents() } else { None }
    }
    fn take_sound(&mut self) -> Vec<Sound> {
        self.ask(|part| part.take_sound()).unwrap_or_default()
    }
    fn describe(&self) -> Value {
        self.ask(|part| part.describe()).unwrap_or_else(|| json!({ "broken": *self.broken.borrow() }))
    }
    fn settings(&self) -> Vec<Setting> {
        self.ask(|part| part.settings()).unwrap_or_default()
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        self.call(ctx, |part, ctx| part.set(ctx, key, value)).unwrap_or_else(|| Err("its model is broken".into()))
    }
}

/// No pin: what a part answers that broke down between two questions.
const NOWHERE: PinId = PinId(u32::MAX);

impl SpiTarget for Guard {
    fn pins(&self) -> [PinId; 4] {
        self.ask(|part| part.spi().map(|spi| spi.pins())).flatten().unwrap_or([NOWHERE; 4])
    }
    fn max_hz(&self) -> u32 {
        self.ask(|part| part.spi().map(|spi| spi.max_hz())).flatten().unwrap_or(u32::MAX)
    }
    fn supports_mode(&self, mode: u8) -> bool {
        self.ask(|part| part.spi().map(|spi| spi.supports_mode(mode))).flatten().unwrap_or(true)
    }
    fn select(&mut self, ctx: &mut Ctx, selected: bool) {
        self.call(ctx, |part, ctx| part.spi().map(|spi| spi.select(ctx, selected)));
    }
    fn exchange(&mut self, ctx: &mut Ctx, mosi: u8) -> u8 {
        self.call(ctx, |part, ctx| part.spi().map(|spi| spi.exchange(ctx, mosi))).flatten().unwrap_or(0xFF)
    }
    fn next_out(&self, ctx: &Ctx) -> u8 {
        self.ask(|part| part.spi().map(|spi| spi.next_out(ctx))).flatten().unwrap_or(0xFF)
    }
    fn is_same_again(&self) -> bool {
        self.ask(|part| part.spi().map(|spi| spi.is_same_again())).flatten().unwrap_or(false)
    }
    fn lanes(&self) -> Lanes {
        self.ask(|part| part.spi().map(|spi| spi.lanes())).flatten().unwrap_or_default()
    }
    fn quad_pins(&self) -> Option<[PinId; 2]> {
        self.ask(|part| part.spi().and_then(|spi| spi.quad_pins())).flatten()
    }
}
impl I2cTarget for Guard {
    fn pins(&self) -> [PinId; 2] {
        self.ask(|part| part.i2c().map(|i2c| i2c.pins())).flatten().unwrap_or([NOWHERE; 2])
    }
    fn start(&mut self, ctx: &mut Ctx, address: u8, read: bool) -> bool {
        self.call(ctx, |part, ctx| part.i2c().is_some_and(|i2c| i2c.start(ctx, address, read))).unwrap_or(false)
    }
    fn write(&mut self, ctx: &mut Ctx, value: u8) -> bool {
        self.call(ctx, |part, ctx| part.i2c().is_some_and(|i2c| i2c.write(ctx, value))).unwrap_or(false)
    }
    fn read(&mut self, ctx: &mut Ctx) -> u8 {
        self.call(ctx, |part, ctx| part.i2c().map(|i2c| i2c.read(ctx))).flatten().unwrap_or(0xFF)
    }
    fn stop(&mut self, ctx: &mut Ctx) {
        self.call(ctx, |part, ctx| part.i2c().map(|i2c| i2c.stop(ctx)));
    }
    fn passes(&self, to: &mut Vec<[PinId; 2]>) {
        self.ask(|part| part.i2c().map(|i2c| i2c.passes(to)));
    }
}
impl I2sTarget for Guard {
    fn pins(&self) -> I2sPins {
        let nowhere = I2sPins { clock: NOWHERE, select: NOWHERE, data: NOWHERE, sends: false };
        self.ask(|part| part.i2s().map(|i2s| i2s.pins())).flatten().unwrap_or(nowhere)
    }
    fn frames(&mut self, ctx: &mut Ctx, frames: &[I2sFrame], answers: &mut [[Option<i32>; 2]]) {
        self.call(ctx, |part, ctx| part.i2s().map(|i2s| i2s.frames(ctx, frames, answers)));
    }
}
impl PdmTarget for Guard {
    fn pins(&self) -> [PinId; 2] {
        self.ask(|part| part.pdm().map(|pdm| pdm.pins())).flatten().unwrap_or([NOWHERE; 2])
    }
    fn rising(&self) -> bool {
        self.ask(|part| part.pdm().is_some_and(|pdm| pdm.rising())).unwrap_or(false)
    }
    fn bits(&mut self, ctx: &mut Ctx, clock_hz: u32, out: &mut [u8]) {
        self.call(ctx, |part, ctx| part.pdm().map(|pdm| pdm.bits(ctx, clock_hz, out)));
    }
}
impl UsbDevice for Guard {
    fn lines(&self) -> [PinId; 2] {
        self.ask(|part| part.usb_device().map(|usb| usb.lines())).flatten().unwrap_or([NOWHERE; 2])
    }
    fn bus_reset(&mut self, ctx: &mut Ctx) {
        self.call(ctx, |part, ctx| part.usb_device().map(|usb| usb.bus_reset(ctx)));
    }
    fn transaction(&mut self, ctx: &mut Ctx, packet: &UsbPacket) -> UsbReply {
        let reply = self.call(ctx, |part, ctx| part.usb_device().map(|usb| usb.transaction(ctx, packet)));
        reply.flatten().unwrap_or(UsbReply::Silence)
    }
}
