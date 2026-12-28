//! Value change dump, the format `PulseView` and `GTKWave` open.
use super::waveform::Edge;
use board::{Level, Ns};
use std::io::{self, Write};

pub struct VcdWriter<W: Write> {
    out: W,
    /// Identifier code and last written level by net, `None` for nets that are not recorded.
    signals: Vec<Option<(String, Level)>>,
    waiting: Vec<Edge>,
    time: Option<Ns>,
}

impl<W: Write> VcdWriter<W> {
    /// `nets`: index, name and level at the start.
    pub fn new(mut out: W, board: &str, nets: &[(usize, String, Level)]) -> io::Result<Self> {
        writeln!(out, "$comment boardsim, {board} $end\n$timescale 1 ns $end\n$scope module board $end")?;
        let mut signals = Vec::new();
        for (order, (net, name, level)) in nets.iter().enumerate() {
            let code = code(order);
            writeln!(out, "$var wire 1 {code} {} $end", clean(name))?;
            if signals.len() <= *net {
                signals.resize(*net + 1, None);
            }
            signals[*net] = Some((code, *level));
        }
        writeln!(out, "$upscope $end\n$enddefinitions $end\n$dumpvars")?;
        for (code, level) in signals.iter().flatten() {
            writeln!(out, "{}{code}", symbol(*level))?;
        }
        writeln!(out, "$end")?;
        Ok(Self { out, signals, waiting: Vec::new(), time: None })
    }

    pub fn add(&mut self, edges: impl IntoIterator<Item = Edge>) {
        self.waiting.extend(edges);
    }

    /// Writes everything up to `until`. Later edges wait, because the next slice may add earlier ones.
    pub fn write_until(&mut self, until: Ns) -> io::Result<()> {
        self.waiting.sort_by_key(|e| e.ns); // stable: edges at the same time keep their order
        let ready = self.waiting.partition_point(|e| e.ns <= until);
        for edge in self.waiting.drain(..ready) {
            let Some(Some((code, level))) = self.signals.get_mut(edge.net) else { continue };
            if *level == edge.level {
                continue;
            }
            *level = edge.level;
            // Time never runs backwards in a VCD file.
            let ns = self.time.map_or(edge.ns, |t| t.max(edge.ns));
            if self.time != Some(ns) {
                writeln!(self.out, "#{ns}")?;
                self.time = Some(ns);
            }
            writeln!(self.out, "{}{code}", symbol(edge.level))?;
        }
        Ok(())
    }

    pub fn finish(mut self, end: Ns) -> io::Result<()> {
        self.write_until(end)?;
        if self.time.is_none_or(|t| t < end) {
            writeln!(self.out, "#{end}")?;
        }
        self.out.flush()
    }
}

fn symbol(level: Level) -> char {
    match level {
        Level::Low => '0',
        Level::High => '1',
        Level::Floating => 'z',
    }
}

/// Short printable identifiers: "!", "\"", ... "~", "!!", ...
fn code(mut index: usize) -> String {
    let mut code = String::new();
    loop {
        code.push((b'!' + (index % 94) as u8) as char);
        index /= 94;
        if index == 0 {
            return code;
        }
        index -= 1;
    }
}

fn clean(name: &str) -> String {
    name.trim_start_matches('/').chars().map(|c| if c.is_whitespace() { '_' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn writes_sorted_changes_only() {
        let mut out = Vec::new();
        let nets = [(0, "/SCL".to_owned(), Level::High), (3, "Net-(U6 VIN)".to_owned(), Level::Floating)];
        let mut vcd = VcdWriter::new(&mut out, "Mini-Air", &nets).unwrap();
        let edge = |ns, net, level| Edge { ns, net, level };
        vcd.add([edge(50, 0, Level::Low), edge(20, 3, Level::High), edge(30, 3, Level::High), edge(40, 1, Level::Low)]);
        vcd.write_until(35).unwrap();
        vcd.add([edge(45, 3, Level::Low), edge(50, 0, Level::High)]);
        vcd.finish(100).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("$var wire 1 ! SCL $end\n$var wire 1 \" Net-(U6_VIN) $end"));
        assert!(text.contains("$dumpvars\n1!\nz\"\n$end\n"));
        assert!(text.ends_with("#20\n1\"\n#45\n0\"\n#50\n0!\n1!\n#100\n"), "{text}");
    }

    #[test]
    fn codes_are_unique() {
        let codes: HashSet<String> = (0..10_000).map(code).collect();
        assert_eq!(codes.len(), 10_000);
    }
}
