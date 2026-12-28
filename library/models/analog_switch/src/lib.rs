//! Analog switches and multiplexers: a decoder that connects one of several channels with a common pin, for voltages and signals in
//! both directions. 74HC4051, 4052, 4053, 4066, 4067 and their relatives; the entry says which pins belong together (`groups`).
use board::{Branch, Ctx, Figures, Kind, Level, Model, Ns, Part, PartSpec, PinId, Severity};
use kit::electrical::{Consumer, wired};
use serde_json::{Value, json};

/// Time to look at the inputs. The firmware has to set up its pins first.
const INSPECT: u32 = 0;
const PATIENCE: Ns = 1_000_000_000;

/// One common pin with its channels.
struct Group {
    names: Vec<String>,
    /// Channel number and the way through the transistors, for each that is connected.
    channels: Vec<(usize, Branch)>,
    /// The lowest bit first.
    selects: Vec<Option<PinId>>,
    enable: Option<PinId>,
    closed: Option<usize>,
    common: String,
}

struct AnalogSwitch {
    supply_range: [f64; 2],
    supply_max: f64,
    levels: [f64; 2],
    ohms: f64,
    idle_amps: f64,
    /// The level that switches the channels on.
    enabled_by: Level,
    layout: Vec<Value>,
    groups: Vec<Group>,
    supply: Option<(PinId, PinId)>,
    consumer: Consumer,
    is_on: bool,
    waits: bool,
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    Some(Box::new(AnalogSwitch {
        supply_range: figures.range("supply"),
        supply_max: figures.number("supply_max"),
        levels: figures.range("input_levels"),
        ohms: figures.number("ohms").max(0.01),
        idle_amps: figures.number("idle_ua") / 1e6,
        enabled_by: if figures.number("enabled_high") == 1.0 { Level::High } else { Level::Low },
        layout: figures.value("groups").and_then(Value::as_array).cloned().unwrap_or_default(),
        groups: Vec::new(),
        supply: None,
        consumer: Consumer::default(),
        is_on: false,
        waits: false,
    }))
}

impl AnalogSwitch {
    fn wire(&self, ctx: &mut Ctx, group: &Value) -> Option<Group> {
        let names = |key: &str| -> Vec<String> {
            group[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
        };
        let common = group["common"].as_str()?.to_owned();
        let through = wired(ctx, &common);
        let (names, selects) = (names("channels"), names("selects"));
        let mut channels = Vec::new();
        for (index, name) in names.iter().enumerate() {
            if let (Some(common), Some(channel)) = (through, wired(ctx, name)) {
                channels.push((index, ctx.branch(common, channel)));
            }
        }
        let selects = selects.iter().map(|name| ctx.soldered_pin(name)).collect();
        let enable = group["enable"].as_str().and_then(|name| ctx.soldered_pin(name));
        Some(Group { names, channels, selects, enable, closed: None, common })
    }

    /// What the inputs choose now. An input between the levels that the maker promises counts by the middle of the supply, where such
    /// a chip switches; one that floats reads as low here and at random in the chip, which `inspect` says.
    fn chosen(&self, ctx: &Ctx, group: &Group) -> Option<usize> {
        if !self.is_on || group.enable.is_some_and(|pin| (ctx.level(pin) == Level::High) != (self.enabled_by == Level::High)) {
            return None;
        }
        let high = |pin: &Option<PinId>| pin.is_some_and(|pin| ctx.level(pin) == Level::High);
        Some(group.selects.iter().enumerate().map(|(bit, pin)| usize::from(high(pin)) << bit).sum())
    }

    fn settle(&mut self, ctx: &mut Ctx) {
        let mut groups = std::mem::take(&mut self.groups);
        for group in &mut groups {
            let chosen = self.chosen(ctx, group);
            if chosen == group.closed {
                continue;
            }
            // it breaks before it makes
            for (_, branch) in group.channels.iter().filter(|(channel, _)| Some(*channel) == group.closed) {
                ctx.open_branch(*branch);
            }
            for (_, branch) in group.channels.iter().filter(|(channel, _)| Some(*channel) == chosen) {
                ctx.close_branch(*branch, self.ohms, 0.0);
            }
            group.closed = chosen;
        }
        self.groups = groups;
    }

    fn inputs(&self) -> Vec<PinId> {
        let of_group = |group: &Group| group.selects.iter().copied().chain([group.enable]).flatten().collect::<Vec<_>>();
        let mut all: Vec<PinId> = self.groups.iter().flat_map(of_group).collect();
        all.sort_unstable_by_key(|pin| pin.0);
        all.dedup();
        all
    }

    fn inspect_later(&mut self, ctx: &mut Ctx) {
        if !std::mem::replace(&mut self.waits, true) {
            ctx.after(PATIENCE, INSPECT);
        }
    }
    fn inspect(&self, ctx: &mut Ctx) {
        let Some((supply, ground)) = self.supply else { return };
        let ground = ctx.volts(ground).unwrap_or(0.0);
        let supply = ctx.volts(supply).unwrap_or(0.0) - ground;
        let [low, high] = self.levels.map(|share| share * supply);
        for pin in self.inputs() {
            let (name, label, net) = (ctx.reference(), ctx.pin_label(pin), ctx.net_name(pin));
            match ctx.volts(pin).map(|volts| volts - ground) {
                None => ctx.report(Severity::Warning, Kind::Level, &[&name, &label], || {
                    format!("{label} of {name} floats ({net}): which of its channels is connected changes at random")
                }),
                Some(volts) if volts > low + 0.02 && volts < high - 0.02 => {
                    ctx.report(Severity::Warning, Kind::Level, &[&name, &label], || {
                        format!(
                            "{net} is at {volts:.2} V, but {name} at {supply:.1} V promises to take only {high:.2} V and more for high and \
                             {low:.2} V and less for low: {label} works with most of these chips and not with all"
                        )
                    });
                }
                Some(_) => {}
            }
        }
    }
}

impl Part for AnalogSwitch {
    fn start(&mut self, ctx: &mut Ctx) {
        let (Some(supply), Some(ground)) = (ctx.soldered_pin("VCC"), ctx.soldered_pin("GND")) else { return };
        ctx.require_power(supply, ground, self.supply_range[0], self.supply_max);
        ctx.limit_volts(supply, -0.5, self.supply_max);
        self.supply = Some((supply, ground));
        self.consumer = Consumer::new(Some(supply));
        self.groups = self.layout.iter().filter_map(|group| self.wire(ctx, group)).collect();
        for pin in self.inputs() {
            ctx.want_edges(pin, true);
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.is_on = on;
        self.consumer.forget();
        if let (true, Some((supply, ground))) = (on, self.supply) {
            let volts = ctx.volts(supply).unwrap_or(0.0) - ctx.volts(ground).unwrap_or(0.0);
            ctx.set_io(volts, 0.499 * volts, 0.501 * volts);
            self.consumer.set(ctx, self.idle_amps);
            self.inspect_later(ctx);
        }
        self.settle(ctx);
    }
    fn on_level(&mut self, ctx: &mut Ctx, _pin: PinId, _level: Level) {
        if self.is_on {
            self.settle(ctx);
            self.inspect_later(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.waits = false;
        if self.is_on {
            self.inspect(ctx);
        }
    }
    fn describe(&self) -> Value {
        let connected = |group: &Group| Some((group.common.clone(), json!(group.names.get(group.closed?)?)));
        json!({ "connected": self.groups.iter().filter_map(connected).collect::<serde_json::Map<_, _>>() })
    }
}

pub const ANALOG_SWITCH: Model = Model {
    name: "AnalogSwitch",
    roles: &[
        "VCC", "GND", "VEE", "EN", "EN1", "EN2", "EN3", "EN4", "S0", "S1", "S2", "S3", "COM", "COM1", "COM2", "COM3", "COM4",
        "Y0", "Y1", "Y2", "Y3", "Y4", "Y5", "Y6", "Y7", "Y8", "Y9", "Y10", "Y11", "Y12", "Y13", "Y14", "Y15", "1Y0", "1Y1",
        "1Y2", "1Y3", "2Y0", "2Y1", "2Y2", "2Y3", "3Y0", "3Y1", "4Y0", "NC",
    ],
    required: &["VCC", "GND"],
    supplies: &[("VCC", "GND")],
    needs: &["supply", "supply_max", "input_levels", "ohms"],
    ..Model::CHIP
};

board::module! { parts: { &ANALOG_SWITCH => new } }
