//! Supply, enable pin, strapping pins and the image loader: what decides whether an ESP32-S3 starts at all.
use crate::chip::Esp32s3;
use crate::firmware::Firmware;
use crate::rig::{models, part, resistors};
use board::{BoardSpec, Fabric, PartSpec, Processor};
use serde_json::json;

struct Bench {
    board: Box<Fabric>,
    chip: Esp32s3,
}

const PULL_UP: (&str, &str, f64) = ("3V3", "EN", 10e3);

/// A module with a supply, resistors, and 1 uF at EN.
fn module(resistor: &[(&str, &str, f64)], firmware: Option<&Firmware>) -> Bench {
    let nets = ["3V3", "GND", "EN", "GPIO0", "GPIO3", "GPIO45", "GPIO46"];
    let pins: Vec<(&str, &str)> = nets.iter().map(|n| (*n, *n)).collect();
    let mut parts = vec![
        part("U1", "ESP32S3", &pins, &json!({ "flash_mb": 4 })),
        part("PS1", "Supply", &[("OUT", "3V3"), ("GND", "GND")], &json!({})),
        part("C1", "Capacitor", &[("1", "EN"), ("2", "GND")], &json!({ "farads": 1e-6 })),
    ];
    parts.extend(resistors(resistor));
    let spec = BoardSpec {
        name: "module".into(),
        processors: vec!["U1".into()],
        nets: nets.map(String::from).to_vec(),
        parts,
        faults: Vec::new(),
    };
    let mut board = Box::new(Fabric::new(&spec, models).unwrap());
    let id = board.processors()[0];
    let chip = Esp32s3::new(&mut board, id, &spec.parts[0], firmware).unwrap();
    Bench { board, chip }
}

impl Bench {
    /// The state after some time, and the codes of what was found.
    fn after(&mut self, ms: u64) -> (String, Vec<&'static str>) {
        let until = self.chip.now() + ms * 1_000_000;
        let _ = self.chip.run_until(&mut self.board, until);
        let codes = self.board.findings().iter().map(|f| f.code).collect();
        (self.chip.status()["state"].as_str().unwrap().to_owned(), codes)
    }
}

#[test]
fn an_enable_pin_without_a_pull_up_keeps_the_chip_off() {
    let (state, codes) = module(&[], None).after(50);
    assert_eq!((state.as_str(), &codes[..]), ("enable pin floating", &["mcu-enable-floating"][..]));
}

#[test]
fn a_low_enable_pin_keeps_the_chip_off() {
    let (state, codes) = module(&[PULL_UP, ("EN", "GND", 100.0)], None).after(50);
    assert_eq!((state.as_str(), &codes[..]), ("held in reset", &["mcu-disabled"][..]));
}

/// 10 kOhm and 1 uF get to 0.75 of the supply after 13.9 ms.
#[test]
fn the_capacitor_at_the_enable_pin_delays_the_start() {
    let mut bench = module(&[PULL_UP], None);
    assert_eq!(bench.after(13).0, "starting");
    assert_eq!(bench.after(3), ("empty".to_owned(), vec!["mcu-empty"]));
}

#[test]
fn a_low_gpio0_is_reported_as_download_mode() {
    let firmware = Firmware::default();
    let (_, codes) = module(&[PULL_UP, ("GPIO0", "GND", 1e3)], Some(&firmware)).after(20);
    assert!(codes.contains(&"mcu-download-mode"), "{codes:?}");
    let (_, codes) = module(&[PULL_UP], Some(&firmware)).after(20); // its own pull-up is enough
    assert!(!codes.contains(&"mcu-download-mode"), "{codes:?}");
}

#[test]
fn a_high_gpio45_starves_the_flash() {
    let firmware = Firmware::default();
    let (_, codes) = module(&[PULL_UP, ("GPIO45", "3V3", 1e3)], Some(&firmware)).after(20);
    assert!(codes.contains(&"mcu-vdd-spi"), "{codes:?}");
}

#[test]
fn the_variant_comes_from_the_figures_of_the_part() {
    let mut spec = PartSpec::default();
    for (key, value) in [("flash_mb", 16.0), ("psram_mb", 8.0), ("psram_lines", 8.0)] {
        spec.params.insert(key.to_owned(), value.into());
    }
    let variant = crate::chip::Variant::of(&spec);
    assert_eq!((variant.flash_mb, variant.psram_mb, variant.octal_psram), (16, 8, true));
}
