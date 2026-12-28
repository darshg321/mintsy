//! What it costs that models are files: one chip linked into this program and the same chip loaded, read over SPI.
use board::{BoardSpec, Fabric, NewPart, Part, PartSpec, PinId, PinSpec};
use std::time::Instant;

fn bench(new: NewPart) -> Fabric {
    let entry = library::Library::built_in().expect("library").of_model("BMP280").expect("entry");
    let pin = |(name, net): (&str, &str)| PinSpec { number: name.into(), name: name.into(), net: Some(net.into()) };
    let part = |reference: &str, model: &str, pins: &[(&str, &str)]| PartSpec {
        reference: reference.into(),
        model: model.into(),
        params: if model == "BMP280" { entry.defaults() } else { serde_json::Map::new() },
        pins: pins.iter().copied().map(pin).collect(),
        ..PartSpec::default()
    };
    let parts = vec![
        part("U1", "MCU", &[("CK", "CK"), ("DO", "DO"), ("DI", "DI"), ("CS", "CS"), ("V", "VCC"), ("G", "GND")]),
        part(
            "U2",
            "BMP280",
            &[("VDD", "VCC"), ("VDDIO", "VCC"), ("GND", "GND"), ("CSB", "CS"), ("SCK", "CK"), ("SDI", "DO"), ("SDO", "DI")],
        ),
    ];
    let nets = ["CK", "DO", "DI", "CS", "VCC", "GND"].map(String::from).to_vec();
    let spec = BoardSpec { name: "spike".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
    thread_local!(static NEW: std::cell::Cell<Option<NewPart>> = const { std::cell::Cell::new(None) });
    NEW.set(Some(new));
    let models = |spec: &PartSpec| -> Option<Box<dyn Part>> { (spec.model == "BMP280").then(|| NEW.get()?(spec))? };
    let mut fabric = Fabric::new(&spec, models).expect("board");
    for (name, volts) in [("G", 0.0), ("V", 3.3), ("CS", 3.3), ("CK", 0.0), ("DO", 0.0)] {
        let pin = pin_of(&fabric, name);
        fabric.drive(pin, volts, 0.1);
    }
    fabric.advance_to(100_000_000);
    fabric
}
fn pin_of(fabric: &Fabric, name: &str) -> PinId {
    fabric.pin_of(fabric.processors()[0], name).expect("pin")
}

/// Reads all registers over and over. Returns nanoseconds per byte and a checksum of what came back.
fn run(fabric: &mut Fabric, rounds: u32) -> (f64, u64) {
    let [clock, out, input, select] = ["CK", "DO", "DI", "CS"].map(|name| pin_of(fabric, name));
    let (start, mut sum, mut bytes) = (Instant::now(), 0_u64, 0_u32);
    for round in 0..rounds {
        fabric.advance_to(fabric.now() + 100_000);
        fabric.drive(select, 0.0, 30.0);
        // write ctrl_meas now and then, so that it measures and timers run
        let first = if round % 64 == 0 { [0x74, 0x27] } else { [0x88, 0xFF] };
        for value in first.into_iter().chain([0xFF; 126]) {
            let back = fabric.spi_transfer(Some(clock), Some(out), Some(input), value, 8_000_000, 0);
            sum = sum.wrapping_mul(31).wrapping_add(u64::from(back));
            bytes += 1;
        }
        fabric.drive(select, 3.3, 30.0);
    }
    (start.elapsed().as_nanos() as f64 / f64::from(bytes), sum)
}

fn plain(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(bmp280::new(spec))
}

fn main() {
    let start = Instant::now();
    let library = library::Library::built_in().expect("library").heads().count();
    println!("{library} entries read in {:?}", start.elapsed());
    loader::build(&loader::all_sources(), &mut |_| {});
    loader::refresh(None);
    let start = Instant::now();
    let sources = loader::all_sources();
    println!("{} crates with models found in {:?}", sources.len(), start.elapsed());
    let start = Instant::now();
    let files = sources.iter().filter(|source| source.file().is_file()).count();
    println!("files that belong to their sources: {files}, found in {:?}", start.elapsed());
    let start = Instant::now();
    let loaded = sources.iter().flat_map(|source| &source.models).filter(|model| loader::find(model).is_ok()).count();
    println!("{loaded} models loaded in {:?}", start.elapsed());
    let start = Instant::now();
    let found = loader::find("BMP280");
    println!("found and loaded in {:?}", start.elapsed());
    let Ok(Some((_, loader::Make::Part(loaded)))) = found else { panic!("no model: {:?}", found.err()) };
    let mut boards = [plain as NewPart, bmp280::MODULE.parts()[0].1, loaded].map(bench);
    let names = ["linked, no guard", "linked, guarded", "loaded, guarded"];
    let mut best = [f64::INFINITY; 3];
    for _ in 0..12 {
        let results = boards.each_mut().map(|board| run(board, 20_000));
        assert!(results.iter().all(|(_, sum)| *sum == results[0].1), "the same bytes");
        for (best, (ns, _)) in best.iter_mut().zip(results) {
            *best = best.min(ns);
        }
    }
    for (name, ns) in names.iter().zip(best) {
        println!("{name}: {ns:.1} ns per SPI byte (best of 12)");
    }
    assert_eq!(boards[0].describe(), boards[2].describe(), "the same state");
}
