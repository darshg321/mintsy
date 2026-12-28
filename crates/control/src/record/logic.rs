//! A logic analyser: edges of some nets, and the bytes they carry.
use super::vcd::VcdWriter;
use super::waveform::{Decoder, Edge, Note};
use board::{BoardSpec, Level, Ns, TraceEvent};
use serde_json::{Value, json};
use host::fs::File;
use std::io::BufWriter;
use std::path::Path;

/// Edges kept per net in a complete result, which would otherwise be too large to send around.
const MOST_EDGES: usize = 200_000;
/// Bytes shown per net in a short result.
const MOST_BYTES: usize = 40;

pub struct Logic {
    decoder: Decoder,
    board: String,
    /// Index, name and level at the start.
    nets: Vec<(usize, String, Level)>,
    start: Ns,
    end: Ns,
}

impl Logic {
    /// `levels`: of every net of the board, now.
    pub fn new(spec: &BoardSpec, levels: Vec<Level>, nets: &[String], start: Ns, length: Ns) -> Self {
        let nets = nets.iter().filter_map(|name| {
            let index = spec.nets.iter().position(|net| net == name)?;
            Some((index, name.clone(), levels[index]))
        });
        let nets = nets.collect();
        Self { decoder: Decoder::new(spec, levels), board: spec.name.clone(), nets, start, end: start + length }
    }

    pub fn feed(&mut self, events: &[TraceEvent]) {
        for event in events {
            self.decoder.feed(event);
        }
    }

    /// Ends the recording. `full` adds every edge and byte.
    /// The result as it was asked for, and all of it.
    pub fn finish(mut self, full: bool, file: Option<&Path>) -> Result<(Value, Value), String> {
        self.decoder.flush(Ns::MAX);
        let waves = &mut self.decoder.waves;
        waves.edges.sort_by_key(|edge| edge.ns); // stable: edges at the same time keep their order
        waves.notes.sort_by_key(|note| note.start);
        if let Some(path) = file {
            self.write(path).map_err(|error| format!("{}: {error}", path.display()))?;
        }
        let result = |full: bool| {
            let rows: Vec<Value> = self.nets.iter().map(|(net, name, first)| self.row(*net, name, *first, full)).collect();
            let mut result = json!({ "start": self.start, "nanoseconds": self.end - self.start, "nets": rows });
            if let Some(path) = file {
                result["file"] = json!(path);
            }
            result
        };
        Ok((result(full), result(true)))
    }

    fn write(&self, path: &Path) -> std::io::Result<()> {
        let mut vcd = VcdWriter::new(BufWriter::new(File::create(path)?), &self.board, &self.nets)?;
        vcd.add(self.decoder.waves.edges.iter().filter(|edge| (self.start..=self.end).contains(&edge.ns)).copied());
        vcd.finish(self.end)
    }

    fn row(&self, net: usize, name: &str, first: Level, full: bool) -> Value {
        let inside = |ns: Ns| (self.start..=self.end).contains(&ns);
        let edges = changes(self.decoder.waves.edges.iter().filter(|edge| edge.net == net && inside(edge.ns)), first);
        let notes: Vec<&Note> = self.decoder.waves.notes.iter().filter(|note| note.net == net && inside(note.start)).collect();
        // how long it was high, and how regular its rises are
        let (mut high, mut since, mut level) = (0, self.start, first);
        for (ns, next) in &edges {
            high += if level == Level::High { ns - since } else { 0 };
            (since, level) = (*ns, *next);
        }
        high += if level == Level::High { self.end - since } else { 0 };
        let rises: Vec<Ns> = edges.iter().filter(|(_, level)| *level == Level::High).map(|(ns, _)| *ns).collect();
        let hertz = match (rises.first(), rises.last()) {
            (Some(first), Some(last)) if rises.len() > 2 => Some((rises.len() - 1) as f64 * 1e9 / (last - first).max(1) as f64),
            _ => None,
        };
        let bytes: Vec<&str> = notes.iter().map(|note| note.text.as_str()).collect();
        let mut row = json!({
            "net": name, "starts": word(first), "edges": edges.len(), "high_share": round(high as f64 / (self.end - self.start).max(1) as f64),
            "rises_per_second": hertz.map(f64::round),
        });
        if !bytes.is_empty() {
            let more = if bytes.len() > MOST_BYTES { format!(" and {} more", bytes.len() - MOST_BYTES) } else { String::new() };
            row["bytes"] = json!(format!("{}{more}", bytes[..bytes.len().min(MOST_BYTES)].join(", ")));
        }
        if full {
            let list = |(ns, level): &(Ns, Level)| json!([ns - self.start, symbol(*level)]);
            row["cut"] = json!(edges.len() > MOST_EDGES);
            row["edge_list"] = edges.iter().take(MOST_EDGES).map(list).collect();
            let note = |note: &&Note| json!([note.start - self.start, note.end - self.start, note.text]);
            row["byte_list"] = notes.iter().map(note).collect();
        }
        row
    }
}

fn round(share: f64) -> f64 {
    (share * 1000.0).round() / 1000.0
}

/// Time and new level, without repeats.
fn changes<'a>(edges: impl Iterator<Item = &'a Edge>, first: Level) -> Vec<(Ns, Level)> {
    let mut last = first;
    let changed = edges.filter(|edge| std::mem::replace(&mut last, edge.level) != edge.level);
    changed.map(|edge| (edge.ns, edge.level)).collect()
}

/// 0 low, 1 high, 2 floating.
fn symbol(level: Level) -> u8 {
    match level {
        Level::Low => 0,
        Level::High => 1,
        Level::Floating => 2,
    }
}
fn word(level: Level) -> &'static str {
    match level {
        Level::Low => "low",
        Level::High => "high",
        Level::Floating => "floating",
    }
}
