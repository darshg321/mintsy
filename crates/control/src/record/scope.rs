//! An oscilloscope: voltages of some nets at regular times.
use board::{Fabric, Ns, PinId};
use serde_json::{Value, json};

pub struct Scope {
    /// Name, and a pin to look at it with.
    nets: Vec<(String, PinId)>,
    start: Ns,
    step: Ns,
    count: usize,
    samples: Vec<Vec<Option<f64>>>,
}

impl Scope {
    /// `count` looks spread over `length`, the first one now.
    pub fn new(nets: Vec<(String, PinId)>, start: Ns, length: Ns, count: usize) -> Self {
        let step = (length / count.max(1) as Ns).max(1);
        let samples = vec![Vec::with_capacity(count); nets.len()];
        Self { nets, start, step, count, samples }
    }
    fn taken(&self) -> usize {
        self.samples.first().map_or(self.count, Vec::len)
    }
    pub fn next_look(&self) -> Option<Ns> {
        (self.taken() < self.count).then(|| self.start + self.step * self.taken() as Ns)
    }
    pub fn look(&mut self, board: &Fabric, now: Ns) {
        while self.next_look().is_some_and(|at| at <= now) {
            for ((_, pin), samples) in self.nets.iter().zip(&mut self.samples) {
                samples.push(board.volts(*pin));
            }
        }
    }

    /// For a spreadsheet: a column for the time in seconds and one for each net. Nothing stands where it floats.
    pub fn table(&self) -> String {
        let names: Vec<String> = self.nets.iter().map(|(name, _)| format!("\"{}\"", name.replace('"', "\"\""))).collect();
        let mut text = format!("seconds,{}\n", names.join(","));
        for index in 0..self.samples.iter().map(Vec::len).max().unwrap_or(0) {
            let at = (self.start + index as Ns * self.step) as f64 / 1e9;
            let shown = |samples: &Vec<Option<f64>>| {
                samples.get(index).copied().flatten().map_or_else(String::new, |v| volts(v).to_string())
            };
            text += &format!("{at},{}\n", self.samples.iter().map(shown).collect::<Vec<_>>().join(","));
        }
        text
    }

    pub fn finish(&self, full: bool) -> Value {
        let row = |((name, _), samples): (&(String, PinId), &Vec<Option<f64>>)| {
            let known: Vec<f64> = samples.iter().flatten().copied().collect();
            let mean = (!known.is_empty()).then(|| known.iter().sum::<f64>() / known.len() as f64);
            let extreme = |pick: fn(f64, f64) -> f64| known.iter().copied().reduce(pick).map(volts);
            let mut row = json!({
                "net": name, "lowest": extreme(f64::min), "highest": extreme(f64::max), "mean": mean.map(volts),
                "floating": samples.len() - known.len(),
            });
            if full {
                row["volts"] = samples.iter().map(|v| v.map_or(Value::Null, |v| json!(volts(v)))).collect();
            }
            row
        };
        let rows: Vec<Value> = self.nets.iter().zip(&self.samples).map(row).collect();
        json!({ "start": self.start, "step_nanoseconds": self.step, "samples": self.count, "nets": rows })
    }
}

pub fn volts(volts: f64) -> f64 {
    // no "-0"
    (volts * 1e4).round() / 1e4 + 0.0
}
