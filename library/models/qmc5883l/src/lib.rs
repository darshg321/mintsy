//! QMC5883L magnetometer on a breakout board, as found next to the GPS on a mast.
use board::{Ctx, I2cTarget, Model, Ns, Part, PartSpec, PinId, Setting};
use kit::uart::supply_range;
use serde_json::{Value, json};

const ADDRESS: u8 = 0x0D;
/// Datasheet 9.1, table 13; the bits of the registers in 9.2.
const STATUS: usize = 0x06;
const CONTROL_1: usize = 0x09;
const CONTROL_2: usize = 0x0A;
const CHIP_ID: usize = 0x0D;
const DATA_READY: u8 = 0x01;
const OVERFLOW: u8 = 0x02;
/// DOR: a sample was replaced before anybody had read it.
const SKIPPED: u8 = 0x04;
const SOFT_RESET: u8 = 0x80;
const ROLL_POINTER: u8 = 0x40;

#[derive(Default)]
pub(crate) struct Qmc5883l {
    supply_range: (f64, f64),
    bus: Option<[PinId; 2]>,
    registers: [u8; 14],
    pointer: usize,
    /// The next byte written is the register address.
    addressing: bool,
    /// Field in the sensor's own axes, microtesla.
    field: [f64; 3],
    heading: Option<f64>,
    started: Ns,
    /// Number of the last sample put into the data registers.
    sample: u64,
    noise: u32,
    reads: u64,
}

/// Mid-latitude field: 20 uT along the ground, 45 uT into it.
const HORIZONTAL: f64 = 20.0;
const VERTICAL: f64 = 45.0;

/// Level sensor with X forward, Y left and Z up, pointing `degrees` clockwise from north.
fn field_at(degrees: f64) -> [f64; 3] {
    let (sin, cos) = degrees.to_radians().sin_cos();
    [HORIZONTAL * cos, HORIZONTAL * sin, -VERTICAL]
}

impl Qmc5883l {
    pub fn new(spec: &PartSpec) -> Self {
        let heading = spec.param_f64("heading", 0.0);
        // the breakout has its own 3.3 V regulator and level shifters
        let supply_range = supply_range(spec, 3.0, 5.5);
        Self { supply_range, heading: Some(heading), field: field_at(heading), noise: 0x2A5F_1E37, ..Self::default() }
    }
    fn reset(&mut self) {
        self.registers = [0; 14];
        self.registers[CHIP_ID] = 0xFF;
        (self.pointer, self.addressing, self.sample) = (0, false, 0);
    }

    /// Take the samples that came due since the last access.
    fn update(&mut self, now: Ns) {
        let control = self.registers[CONTROL_1];
        if control & 3 != 1 {
            return; // standby
        }
        let rate = [10, 50, 100, 200][usize::from(control >> 2 & 3)];
        let sample = (now - self.started) * rate / 1_000_000_000;
        if sample == self.sample {
            return;
        }
        let skipped = sample > self.sample + 1 || self.registers[STATUS] & DATA_READY != 0;
        self.sample = sample;
        // 12000 counts per gauss (100 uT) in the 2 G range, 3000 in the 8 G range
        let scale = if control & 0x30 == 0 { 120.0 } else { 30.0 };
        let mut overflow = false;
        for axis in 0..3 {
            self.noise ^= self.noise << 13;
            self.noise ^= self.noise >> 17;
            self.noise ^= self.noise << 5;
            let counts = self.field[axis] * scale + f64::from(self.noise % 7) - 3.0;
            overflow |= counts.abs() > 32767.0;
            let bytes = (counts.round().clamp(-32768.0, 32767.0) as i16).to_le_bytes();
            self.registers[axis * 2..axis * 2 + 2].copy_from_slice(&bytes);
        }
        self.registers[STATUS] = DATA_READY | if overflow { OVERFLOW } else { 0 } | if skipped { SKIPPED } else { 0 };
    }
}

impl Part for Qmc5883l {
    fn start(&mut self, ctx: &mut Ctx) {
        self.bus = ctx.pin("SCL").zip(ctx.pin("SDA")).map(|(scl, sda)| [scl, sda]);
        if let (Some(supply), Some(ground)) = (ctx.pin("VCC"), ctx.pin("GND")) {
            ctx.require_power(supply, ground, self.supply_range.0, self.supply_range.1);
        }
    }
    fn on_power(&mut self, _ctx: &mut Ctx, _on: bool) {
        self.reset();
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        self.bus.is_some().then_some(self as &mut dyn I2cTarget)
    }
    fn describe(&self) -> Value {
        json!({
            "heading": self.heading, "field_ut": self.field, "measuring": self.registers[CONTROL_1] & 3 == 1, "reads": self.reads,
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::number("heading", "Heading", [0.0, 360.0], 1.0, "°")]
    }
    /// `heading`: degrees clockwise from north, level. `field`: three microtesla values in the sensor's axes.
    fn set(&mut self, _ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let list = || value.as_array()?.iter().map(Value::as_f64).collect::<Option<Vec<f64>>>();
        match key {
            "heading" => {
                let heading = value.as_f64().ok_or("heading is a number of degrees")?;
                (self.heading, self.field) = (Some(heading), field_at(heading));
            }
            "field" => {
                let field =
                    list().and_then(|l| <[f64; 3]>::try_from(l).ok()).ok_or("field is a list of three microtesla values")?;
                (self.heading, self.field) = (None, field);
            }
            _ => return Err(format!("no setting named {key}")),
        }
        Ok(())
    }
}

impl I2cTarget for Qmc5883l {
    fn pins(&self) -> [PinId; 2] {
        self.bus.unwrap_or([PinId(0), PinId(0)]) // never asked for without a bus, see `i2c`
    }
    fn start(&mut self, ctx: &mut Ctx, address: u8, read: bool) -> bool {
        if address != ADDRESS {
            return false;
        }
        self.update(ctx.now());
        self.addressing = !read;
        true
    }
    fn write(&mut self, ctx: &mut Ctx, value: u8) -> bool {
        if std::mem::take(&mut self.addressing) {
            self.pointer = usize::from(value);
            return true;
        }
        match self.pointer {
            CONTROL_2 if value & SOFT_RESET != 0 => self.reset(),
            CONTROL_1 | CONTROL_2 | 0x0B => {
                if self.pointer == CONTROL_1 {
                    (self.started, self.sample) = (ctx.now(), 0);
                    self.registers[STATUS] = 0;
                }
                self.registers[self.pointer] = value;
            }
            _ => {}
        }
        self.pointer += 1;
        true
    }
    fn read(&mut self, _ctx: &mut Ctx) -> u8 {
        let value = self.registers.get(self.pointer).copied().unwrap_or(0);
        if self.pointer < STATUS {
            self.registers[STATUS] &= !(DATA_READY | SKIPPED); // cleared by reading any data register
            self.reads += u64::from(self.pointer == 0);
        }
        // with the roll-over bit the pointer goes round the data and status registers
        self.pointer = if self.registers[CONTROL_2] & ROLL_POINTER != 0 && self.pointer == STATUS { 0 } else { self.pointer + 1 };
        value
    }
    fn stop(&mut self, _ctx: &mut Ctx) {}
}

pub const QMC5883L: Model =
    Model { name: "Qmc5883l", roles: &["VCC", "GND", "SCL", "SDA"], supplies: &[("VCC", "GND")], ..Model::PLUG };

board::module! { parts: { &QMC5883L => |spec| Some(Box::new(Qmc5883l::new(spec))) } }
