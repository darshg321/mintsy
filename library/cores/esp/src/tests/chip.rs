//! Supply, enable pin, strapping pins and the image loader: what decides whether an ESP32-S3 starts at all.
use xtensa::Cpu;

type Esp32s3 = crate::chip::Esp<Cpu>;
use crate::firmware::Firmware;
use crate::rig::{models, part, resistors};
use board::{BoardSpec, Fabric, Kind, PartSpec, PinId, Processor};
use serde_json::json;

struct Bench {
    board: Box<Fabric>,
    chip: Esp32s3,
}

const PULL_UP: (&str, &str, f64) = ("3V3", "EN", 10e3);

/// A module with a supply, resistors, and 1 uF at EN.
fn module(resistor: &[(&str, &str, f64)], firmware: Option<&Firmware>) -> Bench {
    with(resistor, firmware, &[], vec![])
}
/// At the other end of a cable to the USB pads.
fn computer() -> PartSpec {
    part("PC1", "UsbHost", &[("DP", "GPIO20"), ("DM", "GPIO19"), ("GND", "GND")], &json!({}))
}
/// The same with more pads and parts on it.
fn with(resistor: &[(&str, &str, f64)], firmware: Option<&Firmware>, pads: &[&str], more: Vec<PartSpec>) -> Bench {
    let nets = [&["3V3", "GND", "EN", "GPIO0", "GPIO3", "GPIO45", "GPIO46"], pads].concat();
    let pins: Vec<(&str, &str)> = nets.iter().map(|n| (*n, *n)).collect();
    let mut parts = vec![
        part("U1", "ESP32S3", &pins, &json!({ "flash_mb": 4, "current_ma": [[40, 13.2, 16.2, 18.7]], "sleep_ua": [240, 8, 1] })),
        part("PS1", "Supply", &[("OUT", "3V3"), ("GND", "GND")], &json!({})),
        part("C1", "Capacitor", &[("1", "EN"), ("2", "GND")], &json!({ "farads": 1e-6 })),
    ];
    parts.extend(resistors(resistor));
    parts.extend(more);
    let spec = BoardSpec {
        name: "module".into(),
        processors: vec!["U1".into()],
        nets: nets.iter().map(|net| (*net).to_owned()).collect(),
        parts,
        faults: Vec::new(),
    };
    let mut board = Box::new(Fabric::new(&spec, models).unwrap());
    let id = board.processors()[0];
    let chip = Esp32s3::new(&crate::S3, vec![Cpu::new(0), Cpu::new(1)], &mut board, id, &spec.parts[0], firmware).unwrap();
    Bench { board, chip }
}

impl Bench {
    /// The state after some time, and the codes of what was found.
    fn after(&mut self, ms: u64) -> (String, Vec<&'static str>) {
        let until = self.chip.now() + ms * 1_000_000;
        let _ = self.chip.run_until(&mut self.board, until);
        let codes = self.board.findings().iter().map(|f| f.kind.name()).collect();
        (self.chip.status()["state"].as_str().unwrap().to_owned(), codes)
    }
}

#[test]
fn an_enable_pin_without_a_pull_up_keeps_the_chip_off() {
    let (state, codes) = module(&[], None).after(50);
    assert_eq!((state.as_str(), &codes[..]), ("enable pin floating", &["level"][..]));
}

#[test]
fn a_low_enable_pin_keeps_the_chip_off() {
    let mut bench = module(&[PULL_UP, ("EN", "GND", 100.0)], None);
    // it might be a finger on the button, or a large capacitor
    assert_eq!(bench.after(50), ("held in reset".to_owned(), vec![]));
    assert_eq!(bench.after(500), ("held in reset".to_owned(), vec!["silent"]));
    // 10 k against 10 k is neither on nor off
    let (state, codes) = module(&[PULL_UP, ("EN", "GND", 10e3)], None).after(600);
    assert_eq!((state.as_str(), &codes[..]), ("held in reset", &["level"][..]));
}

/// 10 kOhm and 1 uF get to 0.75 of the supply after 13.9 ms.
#[test]
fn the_capacitor_at_the_enable_pin_delays_the_start() {
    let mut bench = module(&[PULL_UP], None);
    assert_eq!(bench.after(13).0, "held in reset");
    assert_eq!(bench.after(3), ("empty".to_owned(), vec!["program"]));
}

/// Datasheet tables 5-9 and 5-10: 1 uA switched off, 13.2 mA with idle cores and the crystal as clock.
#[test]
fn the_supply_current_follows_the_enable_pin() {
    let mut bench = module(&[PULL_UP], None);
    let amps = |bench: &Bench| bench.chip.status()["supply_amps"].as_f64().unwrap();
    bench.after(50);
    assert!((amps(&bench) - 0.0132).abs() < 1e-6, "{}", amps(&bench));
    let mut off = module(&[PULL_UP, ("EN", "GND", 100.0)], None);
    off.after(50);
    assert!((amps(&off) - 1e-6).abs() < 1e-9, "{}", amps(&off));
}

#[test]
fn a_low_gpio0_is_reported_as_download_mode() {
    let firmware = Firmware::default();
    let (_, codes) = module(&[PULL_UP, ("GPIO0", "GND", 1e3)], Some(&firmware)).after(20);
    assert!(codes.contains(&"program"), "{codes:?}");
    let (_, codes) = module(&[PULL_UP], Some(&firmware)).after(20); // its own pull-up is enough
    assert!(!codes.contains(&"program"), "{codes:?}");
}

#[test]
fn a_high_gpio45_starves_the_flash() {
    let firmware = Firmware::default();
    let (_, codes) = module(&[PULL_UP, ("GPIO45", "3V3", 1e3)], Some(&firmware)).after(20);
    assert!(codes.contains(&"program"), "{codes:?}");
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

/// A bare chip with a W25Q128 at the pads of SPI0/1, all nets named after the pads of the chip.
fn bare_chip(flash_data: [&str; 2]) -> (crate::soc::Soc, crate::memory::Memory) {
    let pins =
        [("VCC", "3V3"), ("GND", "GND"), ("CS", "GPIO29"), ("CLK", "GPIO30"), ("DO", flash_data[0]), ("DI", flash_data[1])];
    let pins: Vec<_> = pins.into_iter().chain([("WP", "GPIO28"), ("HOLD", "GPIO27")]).collect();
    let parts = [part("PS1", "Supply", &[("OUT", "3V3"), ("GND", "GND")], &json!({})), part("U2", "W25Q128", &pins, &json!({}))];
    let factory: board::ModelFactory = |spec| if spec.model == "W25Q128" { linked::model(spec) } else { models(spec) };
    let (mut soc, mut mem) = crate::bench::with(&parts, factory);
    soc.memories.outside = Some(crate::outside::Outside::new(soc.blocks.flash, 0x10_0000));
    soc.fabric.contents("U2").unwrap()[0x2_0004] = 0x42;
    soc.reset(&mut mem, crate::reset::ResetCause::Chip, [true; 2]);
    let settled = soc.now + crate::clock::TICK_HZ / 100; // tPUW of the flash
    soc.run_events(&mut mem, settled);
    (soc, mem)
}

/// SPI1: write enable, a page of four bytes, and SPI0 with the cache: page 1 shows flash from 0x20000.
#[test]
fn a_flash_chip_on_the_board_is_read_by_the_cache_and_programmed_by_commands() {
    const SPI1: u32 = 0x6000_2000;
    let (mut soc, mut mem) = bare_chip(["GPIO31", "GPIO32"]);
    let run = |soc: &mut crate::soc::Soc, mem: &mut crate::memory::Memory, writes: &[(u32, u32)]| {
        for (address, value) in writes {
            soc.write_word(mem, *address, *value).unwrap();
        }
        let later = soc.now + crate::clock::TICK_HZ / 1000 * 5;
        soc.run_events(mem, later);
    };
    let on = [(0x600C_5004, 2), (0x600C_4000, 1)];
    run(&mut soc, &mut mem, &on);
    assert_eq!(mem.read_u8(0x3C01_0004), Ok(0x42));
    run(&mut soc, &mut mem, &[(0x600C_4000, 0), (SPI1, 1 << 30)]);
    run(&mut soc, &mut mem, &[(SPI1 + 4, 4 << 24 | 0x2_0000), (SPI1 + 0x58, 0x1234_5678), (SPI1, 1 << 25)]);
    assert_eq!(soc.fabric.contents("U2").unwrap()[0x2_0000..0x2_0005], [0x78, 0x56, 0x34, 0x12, 0x42]);
    run(&mut soc, &mut mem, &[(0x600C_4000, 1)]);
    assert_eq!(mem.read_u32(0x3C01_0000), Ok(0x1234_5678));
}

#[test]
fn crossed_data_lines_leave_the_flash_silent() {
    let (mut soc, mut mem) = bare_chip(["GPIO32", "GPIO31"]);
    soc.write_word(&mut mem, 0x600C_5004, 2).unwrap();
    soc.write_word(&mut mem, 0x600C_4000, 1).unwrap();
    assert_eq!(mem.read_u8(0x3C01_0004), Ok(0xFF));
}

/// esptool over the chip's own USB port: a reset into download mode with DTR and RTS. The watchdog that guards the start from
/// flash must stay out of it, or it ends a download after a second or two.
#[test]
fn a_download_over_usb_may_take_its_time() {
    let mut bench = with(&[PULL_UP], Some(&Firmware::default()), &["GPIO19", "GPIO20"], vec![computer()]);
    bench.after(200);
    let reset = |bench: &mut Bench, lines: &[(bool, bool)]| {
        for (dtr, rts) in lines {
            bench.chip.serial(0).unwrap().configure(board::Line { baud: 115_200, dtr: *dtr, rts: *rts });
            bench.after(1);
        }
    };
    reset(&mut bench, &[(false, false), (true, false), (true, true), (false, true)]);
    assert_eq!(bench.after(4_000).0, "waiting for a download");
    let resets = bench.chip.status()["resets"].clone();
    assert_eq!(resets, json!({ "Chip": 1, "UsbUart": 1 }));
    // and without DTR it starts from flash again
    reset(&mut bench, &[(false, false), (false, true)]);
    assert_eq!(bench.after(5).0, "running");
}

/// `esptool` resets into download mode with DTR and RTS (TRM table 33.4-3) and works there for minutes: the watchdogs that
/// guard booting from flash have to be off (TRM 13.2.2.4). The other reset starts them again.
#[test]
fn download_mode_lasts_and_ends_with_a_reset() {
    let mut bench = with(&[PULL_UP], Some(&Firmware::default()), &["GPIO19", "GPIO20"], vec![computer()]);
    bench.after(200);
    let lines = |bench: &mut Bench, value: u8| {
        let usb = bench.chip.usb().unwrap();
        assert!(usb.attached());
        usb.control([0x21, 0x22, value, 0, 0, 0, 0, 0], &[]);
        bench.after(5);
    };
    bench.chip.usb().unwrap().control([0x00, 9, 1, 0, 0, 0, 0, 0], &[]);
    for value in [0, 1, 2, 0] {
        lines(&mut bench, value); // DTR sets the flag, RTS resets
    }
    let started = bench.chip.status()["resets"].clone();
    assert_eq!(bench.after(10_000).0, "waiting for a download");
    assert_eq!(bench.chip.status()["resets"], started, "nothing bites");
    for value in [0, 2, 0] {
        lines(&mut bench, value);
    }
    assert_eq!(bench.after(1).0, "running");
}

/// Whatever is wrong in here, the board comes back from the chip.
#[test]
fn a_bug_in_the_chip_leaves_the_board_alone() {
    let Bench { mut board, .. } = module(&[PULL_UP], None);
    let part = board.processors()[0];
    let spec = PartSpec { reference: "U1".into(), ..PartSpec::default() };
    let new: board::NewProcessor = |spec, board, part, _| {
        let mut chip = Esp32s3::new(&crate::S3, vec![Cpu::new(0), Cpu::new(1)], board, part, spec, None)?;
        chip.supplies = vec![PinId(u32::MAX)];
        Ok(Box::new(chip))
    };
    let mut chip = board::guarded_processor(&spec, &mut board, part, None, new).unwrap();
    let until = board.now() + 5_000_000;
    assert!(chip.run_until(&mut board, until).unwrap_err().contains("index out of bounds"));
    assert_eq!(chip.status()["state"], "broken");
    assert_eq!(board.part_name(part), "U1", "the real board");
    assert!(board.findings().iter().any(|finding| finding.kind == Kind::Program && finding.text().contains("out of bounds")));
}

/// A finger on the button at EN while a program runs: the pads let go, and nothing in the chip goes on, not even the watchdogs, which
/// nobody feeds now. (The flash is empty, so the ROM looks for a program over and over.)
#[test]
fn a_chip_that_is_off_is_quiet() {
    let button = part("T1", "Terminal", &[("TX", "EN"), ("RX", "GPIO43")], &json!({}));
    let mut bench = with(&[PULL_UP], Some(&Firmware::default()), &["GPIO5", "GPIO43"], vec![button]);
    bench.after(50);
    bench.chip.with(&mut bench.board, |chip| {
        for register in [0x6000_4008, 0x6000_4024] {
            chip.soc.write_word(&mut chip.mem, register, 1 << 5).unwrap(); // GPIO_OUT_W1TS, GPIO_ENABLE_W1TS
        }
    });
    let look = |bench: &mut Bench, ms: u64| {
        let (state, codes) = bench.after(ms);
        let volts = bench.board.volts(bench.chip.soc.gpio.pin(5).unwrap());
        (state, volts.is_some_and(|volts| volts > 3.0), bench.chip.status()["resets"].clone(), codes)
    };
    let (state, drives, resets, mut codes) = look(&mut bench, 1);
    assert_eq!((state.as_str(), drives), ("running", true));
    bench.board.set("T1", "low", &json!(true)).unwrap();
    codes.push("silent");
    assert_eq!(look(&mut bench, 30_000), ("held in reset".to_owned(), false, resets, codes));
    bench.board.set("T1", "low", &json!(false)).unwrap();
    assert_eq!(look(&mut bench, 50).0, "running");
}

/// USB lines that are the wrong way round are the worse trouble, and say nothing about the enable pin that is held low later.
#[test]
fn an_enable_pin_and_usb_lines_are_two_troubles() {
    let button = part("T1", "Terminal", &[("TX", "EN"), ("RX", "GPIO43")], &json!({}));
    let crossed = part("PC1", "UsbHost", &[("DP", "GPIO19"), ("DM", "GPIO20"), ("GND", "GND")], &json!({}));
    let pads = ["GPIO19", "GPIO20", "GPIO43"];
    let mut bench = with(&[PULL_UP], Some(&Firmware::default()), &pads, vec![button, crossed]);
    bench.after(200);
    bench.board.set("T1", "low", &json!(true)).unwrap();
    bench.after(1_000);
    let told: Vec<_> = bench.board.findings().iter().map(|finding| finding.brief()).collect();
    assert!(["silent U1 USB", "silent U1 EN"].iter().all(|one| told.iter().any(|own| own == one)), "{told:?}");
}
