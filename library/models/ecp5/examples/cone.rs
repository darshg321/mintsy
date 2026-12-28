//! Prints what an output pad hangs on: `cone top.bit row column letter`
use ecp5::{bitstream::Image, circuit::Circuit};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let image = Image::read(&std::fs::read(&args[1]).unwrap()).unwrap();
    let circuit = Circuit::new(&image).unwrap();
    let place: Vec<u8> = args[2..5].iter().map(|a| a.parse().unwrap()).collect();
    let pad = circuit.pads.iter().find(|p| [p.pio.row, p.pio.column, p.pio.letter] == place[..]).unwrap();
    println!("{pad:?}");
    let mut open = vec![(pad.output, 0)];
    let mut seen = std::collections::BTreeSet::new();
    while let Some((signal, depth)) = open.pop() {
        let pre = "  ".repeat(depth);
        if signal < 2 { println!("{pre}{signal}"); continue; }
        if !seen.insert(signal) { println!("{pre}{signal} (above)"); continue; }
        if let Some(gate) = circuit.logic.gates.iter().find(|g| g.out == signal) {
            println!("{pre}{signal} = gate {:?} {:0width$b}", gate.inputs, gate.table, width = 1 << gate.inputs.len());
            if depth < 7 { open.extend(gate.inputs.iter().rev().map(|i| (*i, depth + 1))); }
        } else if let Some(ff) = circuit.logic.ffs.iter().find(|f| f.q == signal) {
            println!("{pre}{signal} = {ff:?} {:?}", circuit.ffs.iter().find(|f| f.1 == signal).map(|f| f.0));
            if depth < 7 { open.extend([ff.reset, ff.enable, ff.d].map(|i| (i, depth + 1))); }
        } else if let Some(pad) = circuit.pads.iter().find(|p| p.input == signal) {
            println!("{pre}{signal} = pad {:?}", pad.pio);
        } else { println!("{pre}{signal} = block or nothing"); }
    }
}
