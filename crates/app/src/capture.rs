//! A short recording for the logic view in the page.
use crate::sim::Sim;
use crate::waveform::{Decoder, Edge, Note};
use board::{BoardSpec, Level, Ns};
use serde_json::{Value, json};
use std::sync::mpsc::Sender;

/// Longest recording, in simulated time.
pub const MAX_LENGTH: Ns = 1_000_000_000;
/// Edges kept per net. More would only make the page slow.
const MAX_EDGES: usize = 200_000;

pub type Reply = Sender<Result<Value, String>>;

pub struct Capture {
    decoder: Decoder,
    /// Index, name and starting level.
    nets: Vec<(usize, String, Level)>,
    start: Ns,
    end: Ns,
    reply: Reply,
}

impl Capture {
    /// Starts recording. `nets` are names; unknown ones are refused.
    pub fn start(sim: &mut dyn Sim, spec: &BoardSpec, nets: &[String], length: Ns, reply: Reply) -> Option<Self> {
        let levels = net_levels(spec, &sim.describe());
        let mut chosen = Vec::new();
        for name in nets {
            let Some(index) = spec.nets.iter().position(|n| n == name) else {
                let _ = reply.send(Err(format!("no net named {name}")));
                return None;
            };
            chosen.push((index, name.clone(), levels[index]));
        }
        sim.set_trace(true);
        let start = sim.now();
        Some(Self { decoder: Decoder::new(spec, levels), nets: chosen, start, end: start + length.min(MAX_LENGTH), reply })
    }

    /// Takes what the last slice recorded. Returns true when the recording is complete and sent.
    pub fn collect(&mut self, sim: &mut dyn Sim) -> bool {
        for event in sim.take_trace() {
            self.decoder.feed(&event);
        }
        if sim.now() < self.end {
            return false;
        }
        sim.set_trace(false);
        self.decoder.flush(Ns::MAX);
        let recording = self.draw();
        let _ = self.reply.send(Ok(recording)); // the page may have given up waiting
        true
    }

    pub fn cancel(self, reason: &str) {
        let _ = self.reply.send(Err(reason.to_owned()));
    }

    fn draw(&mut self) -> Value {
        let inside = |ns: Ns| (self.start..=self.end).contains(&ns);
        let waves = &mut self.decoder.waves;
        waves.edges.sort_by_key(|e| e.ns);
        waves.notes.sort_by_key(|n| n.start);
        let rows: Vec<Value> = self
            .nets
            .iter()
            .map(|(net, name, first)| {
                let (edges, cut) = changes(waves.edges.iter().filter(|e| e.net == *net && inside(e.ns)), *first, self.start);
                let notes: Vec<Value> =
                    waves.notes.iter().filter(|n| n.net == *net && inside(n.start)).map(|n| note(n, self.start)).collect();
                json!({ "net": name, "first": symbol(*first), "edges": edges, "notes": notes, "cut": cut })
            })
            .collect();
        json!({ "start": self.start, "length": self.end - self.start, "rows": rows })
    }
}

/// `[time, level]` pairs relative to the start, without repeats, and whether some were left out.
fn changes<'a>(edges: impl Iterator<Item = &'a Edge>, first: Level, start: Ns) -> (Vec<Value>, bool) {
    let mut last = first;
    let mut out: Vec<Value> = Vec::new();
    for edge in edges {
        if edge.level == last {
            continue;
        }
        if out.len() == MAX_EDGES {
            return (out, true);
        }
        last = edge.level;
        out.push(json!([edge.ns - start, symbol(edge.level)]));
    }
    (out, false)
}

fn note(note: &Note, start: Ns) -> Value {
    json!([note.start - start, note.end - start, note.text])
}

/// 0 low, 1 high, 2 floating.
fn symbol(level: Level) -> u8 {
    match level {
        Level::Low => 0,
        Level::High => 1,
        Level::Floating => 2,
    }
}

/// Logic level of every net from its voltage, with 3.3 V CMOS thresholds.
pub fn net_levels(spec: &BoardSpec, describe: &Value) -> Vec<Level> {
    spec.nets
        .iter()
        .map(|net| match describe["nets"][net.as_str()]["volts"].as_f64() {
            Some(volts) if volts <= 0.8 => Level::Low,
            Some(volts) if volts >= 2.0 => Level::High,
            _ => Level::Floating,
        })
        .collect()
}

/// Nets worth recording when the user names none: everything except supplies and loose pads.
pub fn signal_nets(spec: &BoardSpec) -> Vec<String> {
    let connected = |net: &String| spec.parts.iter().flat_map(|p| &p.pins).filter(|p| p.net.as_ref() == Some(net)).count() > 1;
    let supply = |net: &str| {
        let name = net.trim_start_matches('/');
        name == "GND" || name == "VBUS" || name.starts_with('+')
    };
    spec.nets.iter().filter(|net| !supply(net) && connected(net)).cloned().collect()
}
