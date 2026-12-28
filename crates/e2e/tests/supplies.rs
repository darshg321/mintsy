//! Supplies of real boards that run their own firmware: cables and batteries pulled out and put back, and the currents of every net.
//! Skipped where a project is missing.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Fabric};
use machine::Machine;
use std::path::Path;

const MS: u64 = 1_000_000;
/// The currents at a net add up to within this many amperes.
const CLOSE: f64 = 20e-6;

struct Bench {
    spec: BoardSpec,
    machine: Machine,
    /// Batteries and computers.
    sources: Vec<String>,
}

impl Bench {
    fn new(name: &str, project: &str) -> Option<Self> {
        if !std::env::home_dir()?.join("coding").join(project).is_file() {
            println!("skipped: {project} is missing");
            return None;
        }
        linked::register();
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards").join(name);
        let loaded = kicad::load_board(&folder, kicad::Source::Schematic, &[]).unwrap();
        let mut machine = Machine::new(&loaded.spec, linked::model, &loaded.programs).unwrap();
        circuit::lay(&loaded, machine.board());
        let is_source = |model: &str| ["UsbHost", "LiPo", "Battery"].contains(&model);
        let sources = loaded.spec.parts.iter().filter(|part| part.external && is_source(&part.model) && !part.pulled_out);
        let sources = sources.map(|part| part.reference.clone()).collect();
        Some(Self { spec: loaded.spec, machine, sources })
    }
    fn run(&mut self, ms: u64) {
        self.machine.run_for(ms * MS).unwrap();
    }
    fn plug(&mut self, source: &str, plugged: bool) {
        self.machine.board().plug(source, plugged).unwrap();
    }
    /// Voltages of the nets that `wanted` picks by their number of capacitors.
    fn volts(&mut self, wanted: impl Fn(usize) -> bool) -> Vec<(&str, f64)> {
        let mut capacitors = vec![0; self.spec.nets.len()];
        let mut volts = vec![0.0; self.spec.nets.len()];
        let meter = self.machine.board().meter();
        for part in &self.spec.parts {
            for pin in meter.read(&part.reference).unwrap().pins {
                if let Some(net) = self.spec.nets.iter().position(|net| Some(net) == pin.net.as_ref()) {
                    volts[net] = pin.volts.unwrap_or(0.0);
                    capacitors[net] += usize::from(part.model == "Capacitor");
                }
            }
        }
        let nets = self.spec.nets.iter().map(String::as_str).zip(volts).zip(capacitors);
        nets.filter(|(_, count)| wanted(*count)).map(|(net, _)| net).collect()
    }
    /// Each net with those whose voltage it may still have when nothing drives it: wires with a capacitor of their own, and what resistors join
    /// to them. No supply is among them.
    fn keepers(&self) -> Vec<Vec<String>> {
        let ends = |part: &board::PartSpec| part.pins.iter().filter_map(|pin| pin.net.clone()).collect::<Vec<_>>();
        let of = |model: &str| self.spec.parts.iter().filter(|part| part.model == model).map(ends).collect::<Vec<_>>();
        let (capacitors, resistors) = (of("Capacitor"), of("Resistor"));
        let count = |net: &String| capacitors.iter().filter(|ends| ends.contains(net)).count();
        let keepers = |net: &String| {
            let near = resistors.iter().filter(|ends| ends.contains(net) && count(net) < 2).flatten().chain([net]);
            near.filter(|near| count(near) == 1).cloned().collect()
        };
        self.spec.nets.iter().map(keepers).collect()
    }
    /// Those of the supplies: nets with two capacitors or more.
    fn rails(&mut self) -> Vec<(String, f64)> {
        self.volts(|capacitors| capacitors > 1).into_iter().map(|(net, volts)| (net.to_owned(), volts)).collect()
    }
    /// Sources and the biggest consumers: milliamperes at their highest voltage, averaged over a second.
    fn consumption(&mut self) -> String {
        let mut sums = vec![(0.0, 0.0); self.spec.parts.len()];
        for _ in 0..50 {
            self.run(20);
            let meter = self.machine.board().meter();
            for (part, sum) in self.spec.parts.iter().zip(&mut sums) {
                let reading = meter.read(&part.reference).unwrap();
                let top = reading.pins.iter().max_by(|a, b| a.volts.unwrap_or(0.0).total_cmp(&b.volts.unwrap_or(0.0)));
                *sum = (sum.0 + reading.watts * 20.0, sum.1 + top.map_or(0.0, |pin| pin.amps) * 20.0);
            }
        }
        let mut lines: Vec<_> = self.spec.parts.iter().zip(sums).collect();
        lines.sort_by(|a, b| b.1.0.abs().total_cmp(&a.1.0.abs()));
        let lines =
            lines.iter().take(14).map(|(part, (mw, ma))| format!("{} {} {mw:.1} mW {ma:.2} mA", part.reference, part.value));
        lines.collect::<Vec<_>>().join("; ")
    }
    fn restless(&mut self) -> Vec<String> {
        let findings = self.machine.board().findings();
        findings.iter().map(|finding| finding.message.clone()).filter(|message| message.contains("not settle")).collect()
    }
}

/// Kirchhoff's current law at every net, by the meter.
fn check_currents(spec: &BoardSpec, board: &Fabric, when: &str) {
    let mut sums = vec![0.0; spec.nets.len()];
    let meter = board.meter();
    for part in &spec.parts {
        for pin in meter.read(&part.reference).unwrap().pins {
            if let Some(net) = spec.nets.iter().position(|net| Some(net) == pin.net.as_ref()) {
                sums[net] += pin.amps;
            }
        }
    }
    let wrong: Vec<_> = spec.nets.iter().zip(sums).filter(|(_, sum)| sum.abs() > CLOSE).collect();
    assert!(wrong.is_empty(), "{when}: more flows into these nets than out of them: {wrong:?}");
}

/// Everything out, one source alone, all together again.
fn pull_and_put_back(name: &str, project: &str) {
    let Some(mut bench) = Bench::new(name, project) else { return };
    let (sources, keepers) = (bench.sources.clone(), bench.keepers());
    assert!(!sources.is_empty());
    bench.run(1500);
    check_currents(&bench.spec, bench.machine.board(), "running");
    let before = bench.rails();
    assert!(before.iter().filter(|(_, volts)| *volts > 1.0).count() > 1, "{before:?}");
    for alone in sources.iter().map(Some).chain([None]) {
        let had: std::collections::BTreeMap<String, f64> =
            bench.volts(|_| true).into_iter().map(|(net, volts)| (net.to_owned(), volts.abs())).collect();
        for source in &sources {
            bench.plug(source, false);
        }
        bench.run(50);
        let left = bench.volts(|_| true).into_iter().zip(&keepers).filter(|((_, volts), keepers)| {
            // what a capacitor on a signal wire keeps is some of what the wire had
            let kept = keepers.iter().map(|keeper| had[keeper]).fold(0.0, f64::max);
            volts.abs() > kept + 0.05
        });
        let left: Vec<_> = left.collect();
        assert!(left.is_empty(), "{name}: without any supply there are still {left:?}");
        assert_eq!(bench.restless(), Vec::<String>::new());
        for source in sources.iter().filter(|source| alone.is_none_or(|alone| alone == *source)) {
            bench.plug(source, true);
        }
        bench.run(1500);
        let what = alone.map_or("everything back".to_owned(), |alone| format!("{alone} alone"));
        check_currents(&bench.spec, bench.machine.board(), &what);
        println!("{name}, {what}: {:.3?}", bench.rails());
        println!("{}", bench.consumption());
        assert_eq!(bench.restless(), Vec::<String>::new());
    }
    for ((net, was), (_, is)) in before.iter().zip(bench.rails()) {
        assert!(
            (was - is).abs() < 0.01 + 0.02 * was.abs(),
            "{name}: {net} had {was} V, and has {is} V after everything was unplugged"
        );
    }
}

#[test]
fn icey() {
    pull_and_put_back("icey", "icey/PCB/Icey.kicad_sch");
}
#[test]
fn mini_air() {
    pull_and_put_back("mini-air", "mini-air/PCB/Mini-Air-FC.kicad_sch");
}
#[test]
fn ultisense() {
    pull_and_put_back("ultisense", "ultisense/Ultisense.kicad_sch");
}
