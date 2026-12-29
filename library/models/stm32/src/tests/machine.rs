use super::rig::{models, part};
use crate::{Firmware, Stm32};
use board::{BoardSpec, Fabric, Kind, ModelFactory, Ns, PartSpec, PinId, Processor};
use serde_json::json;

/// The chip and the board it is on.
struct Machine {
    chip: Stm32,
    board: Box<Fabric>,
}

impl Machine {
    fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        let until = self.chip.now() + ns;
        self.chip.run_until(&mut self.board, until)
    }
    fn board(&mut self) -> &mut Fabric {
        &mut self.board
    }
}

impl std::ops::Deref for Machine {
    type Target = Stm32;
    fn deref(&self) -> &Stm32 {
        &self.chip
    }
}

/// Registers r0 = `address`, r1 = `value`; store; wait forever.
fn store_once(address: u32, value: u32) -> Vec<u8> {
    let mut code = Vec::new();
    for half in [0x4801_u16, 0x4902, 0x6001, 0xE7FE] {
        code.extend(half.to_le_bytes());
    }
    code.extend(address.to_le_bytes());
    code.extend(value.to_le_bytes());
    code
}

fn firmware(code: &[u8]) -> Firmware {
    let mut image = Vec::new();
    image.extend(0x2000_1000_u32.to_le_bytes());
    image.extend(0x0800_0009_u32.to_le_bytes());
    image.extend(code);
    Firmware { name: "test".into(), segments: vec![(0x0800_0000, image)], ..Firmware::default() }
}

/// A step of a hand-made start-up routine.
enum Step {
    Store(u32, u32),
    /// Two-instruction loop, this many times.
    Wait(u32),
}

/// Assembles `steps` followed by an endless loop. Each step takes four instructions, literals come last.
fn routine(steps: &[Step]) -> Vec<u8> {
    let mut literals = Vec::new();
    let mut code = Vec::new();
    let end = steps.len() * 8 + 4;
    let mut load = |at: usize, register: u16, value: u32| {
        // the code starts at offset 8 of the image, so alignment is the same with and without it
        let place = end + literals.len() * 4;
        literals.push(value);
        0x4800 | register << 8 | ((place - ((at + 4) & !3)) / 4) as u16
    };
    for (n, step) in steps.iter().enumerate() {
        let at = n * 8;
        code.extend(match step {
            Step::Store(address, value) => [load(at, 0, *address), load(at + 2, 1, *value), 0x6001, 0xBF00],
            Step::Wait(loops) => [load(at, 2, *loops), 0x3A01, 0xD1FD, 0xBF00],
        });
    }
    code.extend([0xE7FE_u16, 0xBF00]);
    code.iter().flat_map(|half| half.to_le_bytes()).chain(literals.iter().flat_map(|word| word.to_le_bytes())).collect()
}

fn machine(code: &[u8], boot0: &str) -> Machine {
    let mcu =
        [("VDD", "+3V3"), ("VDD", "+3V3"), ("VDDA", "+3V3"), ("VSS", "GND"), ("BOOT0", boot0), ("NRST", "NRST"), ("PB2", "GND")];
    build(code, &mcu, Vec::new())
}

fn build(code: &[u8], mcu: &[(&str, &str)], more: Vec<PartSpec>) -> Machine {
    let mut parts = vec![
        part("PWR", "Wire", &json!({}), &[("W", "+3V3")]),
        part("U1", "STM32", &json!({}), mcu),
        part("PS1", "Supply", &json!({}), &[("GND", "GND")]),
        part("BTN", "Wire", &json!({}), &[("W", "NRST")]),
    ];
    parts.extend(more);
    let mut nets: Vec<String> = parts.iter().flat_map(|p| p.pins.iter().filter_map(|p| p.net.clone())).collect();
    nets.sort();
    nets.dedup();
    let spec = BoardSpec { name: "t".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
    let mut board = Box::new(Fabric::new(&spec, models as ModelFactory).expect("board builds"));
    let part = board.processors()[0];
    let chip = Stm32::<cortexm::V7em>::new(
        super::rig::chip("stm32f40x"),
        &mut board,
        part,
        (!code.is_empty()).then_some(&firmware(code)),
    )
    .expect("fits");
    let mut machine = Machine { chip, board };
    machine.run_for(1_000_000).expect("nothing runs yet");
    assert_eq!(machine.status()["state"], "no power");
    machine.board().set("PWR", "volts", &json!(3.3)).expect("supply");
    machine
}

fn found(machine: &mut Machine, code: &str) -> bool {
    machine.board().findings().iter().any(|f| f.kind.name() == code)
}

#[test]
fn runs_from_flash_once_the_supply_is_good() {
    let mut machine = machine(&store_once(0x2000_0010, 0x1234_5678), "GND");
    machine.run_for(10_000_000).expect("runs");
    assert_eq!(machine.status()["state"], "running");
    assert_eq!(machine.memory().read_u32(0x2000_0010), Ok(0x1234_5678));
    assert!(machine.now().abs_diff(11_000_000) < 1_000);
    assert_eq!(machine.resets(), 0);

    machine.board().set("PWR", "volts", &json!(1.0)).expect("supply");
    machine.run_for(2_000_000).expect("off");
    assert_eq!(machine.status()["state"], "no power");
    machine.board().set("PWR", "volts", &json!(5.0)).expect("supply");
    machine.run_for(2_000_000).expect("off");
    assert!(found(&mut machine, "limits"));
}

#[test]
fn boot0_high_does_not_start_the_firmware() {
    let mut machine = machine(&store_once(0x2000_0010, 1), "+3V3");
    machine.run_for(10_000_000).expect("stands still");
    assert_eq!(machine.status()["boot"], "system");
    assert_eq!(machine.cpu().instructions(), 0);
    assert!(found(&mut machine, "program"));
}

#[test]
fn reset_pin_holds_the_chip() {
    let mut machine = machine(&store_once(0x2000_0010, 1), "GND");
    machine.run_for(5_000_000).expect("runs");
    machine.board().set("BTN", "volts", &json!(0.0)).expect("button");
    machine.run_for(1_000_000).expect("held");
    assert_eq!(machine.status()["state"], "held in reset");
    let before = machine.cpu().instructions();
    machine.run_for(5_000_000).expect("held");
    assert_eq!(machine.cpu().instructions(), before);
    machine.board().set("BTN", "volts", &json!(null)).expect("button");
    machine.run_for(1_000_000).expect("runs");
    assert_eq!(machine.status()["state"], "running");
    assert!(machine.now().abs_diff(13_000_000) < 1_000);
    assert!(!found(&mut machine, "silent"), "short enough for a button");
}

/// A line that is on ground from the start keeps the chip from running as one does that falls later, and either is reported.
#[test]
fn a_reset_that_does_not_end_is_a_finding() {
    for from_the_start in [true, false] {
        let mut machine = machine(&store_once(0x2000_0010, 1), "GND");
        if !from_the_start {
            machine.run_for(5_000_000).expect("runs");
        }
        machine.board().set("BTN", "volts", &json!(0.0)).expect("button");
        machine.run_for(400_000_000).expect("held");
        assert_eq!(machine.status()["state"], "held in reset");
        assert!(!found(&mut machine, "silent"));
        machine.run_for(200_000_000).expect("held");
        assert!(machine.board().findings().iter().any(|finding| finding.message.contains("NRST is low")));
        // the time counts from the last time that the supply came
        let mut board = self::machine(&store_once(0x2000_0010, 1), "GND");
        board.board().set("BTN", "volts", &json!(0.0)).expect("button");
        for volts in [0.0, 3.3, 0.0, 3.3] {
            board.run_for(400_000_000).expect("held");
            board.board().set("PWR", "volts", &json!(volts)).expect("supply");
        }
        assert!(!found(&mut board, "silent"));
    }
}

#[test]
fn software_reset_and_watchdog_restart_the_firmware() {
    let mut machine = machine(&store_once(0xE000_ED0C, 0x05FA_0004), "GND");
    machine.run_for(3_000_000).expect("runs");
    assert!(machine.resets() > 10);

    let mut machine = self::machine(&store_once(0x4000_3000, 0xCCCC), "GND");
    // 4096 counts of 125 us
    machine.run_for(500_000_000).expect("runs");
    assert_eq!(machine.resets(), 0);
    machine.run_for(20_000_000).expect("runs");
    assert_eq!(machine.status()["resets"]["IndependentWatchdog"], 1);
}

#[test]
fn a_lockup_is_reported_in_words() {
    let mut machine = machine(&[0xFF; 4], "GND"); // the reset vector leads into blank flash
    let result = machine.run_for(10_000_000);
    let reason = result.expect_err("locks up");
    assert!(reason.contains("locked up at 0x"), "{reason}");
    assert!(found(&mut machine, "program"));
    assert_eq!(machine.run_for(1_000), Err(reason));
    machine.board().set("PWR", "volts", &json!(0.0)).expect("supply");
    assert_eq!(machine.run_for(1_000_000), Ok(()), "switched off");
    machine.board().set("PWR", "volts", &json!(3.3)).expect("supply");
    assert_eq!(machine.run_for(1_000_000), Ok(()), "still starting");
    machine.run_for(10_000_000).expect_err("locks up again");
}

#[test]
fn an_empty_chip_does_nothing_and_says_so() {
    let mut machine = machine(&[], "GND");
    machine.run_for(10_000_000).expect("the board runs");
    assert_eq!((&machine.status()["state"], machine.cpu().instructions()), (&json!("empty"), 0));
    assert!(found(&mut machine, "program"));
}

const POWER: [(&str, &str); 6] =
    [("VDD", "+3V3"), ("VDDA", "+3V3"), ("VSS", "GND"), ("BOOT0", "GND"), ("NRST", "NRST"), ("PB2", "GND")];

#[test]
fn usb_connects_only_while_it_is_plugged_in() {
    use Step::{Store, Wait};
    let start = routine(&[
        Store(0x4002_3C00, 5),
        Store(0x4002_3800, 1 << 16 | 1),
        Wait(10_000),
        Store(0x4002_3804, 8 | 336 << 6 | 1 << 22 | 7 << 24),
        Store(0x4002_3800, 1 << 24 | 1 << 16 | 1),
        Wait(10_000),
        Store(0x4002_3808, 2 | 5 << 10 | 4 << 13),
        Store(0x4002_3830, 1),
        Store(0x4002_3834, 1 << 7),
        Store(0x4002_0024, 0xAA << 12),
        Store(0x4002_0000, 0b1010 << 22),
    ]);
    let mut mcu = POWER.to_vec();
    mcu.extend([("PH0", "OSC_IN"), ("PH1", "OSC_OUT"), ("PA11", "DM"), ("PA12", "DP")]);
    let crystal = part("X1", "Crystal", &json!({ "hz": 8e6 }), &[("OSC1", "OSC_IN"), ("OSC2", "OSC_OUT")]);
    let host = part("USB1", "UsbHost", &json!({}), &[("DP", "DP"), ("DM", "DM")]);
    let mut machine = build(&start, &mcu, vec![crystal, host]);
    let cable = |m: &Machine| m.status()["usb"]["cable"].clone();
    machine.run_for(20_000_000).expect("runs");
    assert_eq!((machine.status()["hclk_hz"].clone(), cable(&machine)), (json!(168_000_000), json!(true)));
    machine.board().set("USB1", "connected", &json!(false)).expect("unplugged");
    machine.run_for(2_000_000).expect("runs");
    assert_eq!(cable(&machine), false);
}

#[test]
fn the_core_regulator_needs_its_capacitors() {
    let mut mcu = POWER.to_vec();
    mcu.extend([("VCAP_1", "VCAP1"), ("VCAP_2", "VCAP2")]);
    let capacitor = |reference: &str, farads: f64, net: &str| {
        part(reference, "Capacitor", &json!({ "farads": farads }), &[("1", net), ("2", "GND")])
    };
    let mut good = build(&routine(&[]), &mcu, vec![capacitor("C1", 2.2e-6, "VCAP1"), capacitor("C2", 2.2e-6, "VCAP2")]);
    good.run_for(10_000_000).expect("runs");
    assert_eq!(good.status()["state"], "running");
    assert!(!found(&mut good, "power"));
    let mut bad = build(&routine(&[]), &mcu, vec![capacitor("C1", 2.2e-6, "VCAP1")]);
    bad.run_for(10_000_000).expect("stands still");
    assert_eq!(bad.status()["state"], "no core voltage");
    assert!(found(&mut bad, "power"));
}

/// DS8626 table 11, before the chip has run at all.
#[test]
fn pads_have_their_ratings_from_the_start() {
    let mut mcu = POWER.to_vec();
    mcu.extend([("PC5", "SENSE"), ("PB0", "WIRE")]);
    let more = vec![
        part("BAT", "Wire", &json!({}), &[("W", "BATT")]),
        part("DIR", "Wire", &json!({}), &[("W", "WIRE")]),
        part("R1", "Resistor", &json!({ "ohms": 10e3 }), &[("1", "BATT"), ("2", "SENSE")]),
    ];
    let mut machine = build(&[], &mcu, more);
    machine.board().set("DIR", "volts", &json!(5.4)).expect("5 V tolerant");
    assert!(!found(&mut machine, "limits"));
    machine.board().set("DIR", "volts", &json!(5.6)).expect("too much");
    machine.board().set("BAT", "volts", &json!(-8.0)).expect("reversed");
    assert!(found(&mut machine, "limits") && found(&mut machine, "limits"));
}

#[test]
fn a_restart_loop_is_reported() {
    let mut machine = machine(&store_once(0xE000_ED0C, 0x05FA_0004), "GND");
    machine.run_for(5_000_000).expect("runs");
    assert!(found(&mut machine, "program"));
}

/// Whatever is wrong in here, the board comes back from the chip.
#[test]
fn a_bug_in_the_chip_leaves_the_board_alone() {
    let Machine { mut board, .. } = machine(&store_once(0x2000_0010, 1), "GND");
    let part = board.processors()[0];
    let spec = PartSpec { reference: "U1".into(), ..PartSpec::default() };
    let mut chip = board::guarded_processor(&spec, &mut board, part, None, |_, board, part, _| {
        let mut chip = Stm32::<cortexm::V7em>::new(super::rig::chip("stm32f40x"), board, part, None)?;
        chip.supplies = vec![PinId(u32::MAX)];
        Ok(Box::new(chip))
    })
    .expect("the bug comes later");
    let until = board.now() + 5_000_000;
    assert!(chip.run_until(&mut board, until).is_err_and(|why| why.contains("index out of bounds")));
    assert_eq!(chip.status()["state"], "broken");
    assert_eq!(board.part_name(part), "U1", "the real board");
    assert!(board.findings().iter().any(|finding| finding.kind == Kind::Program && finding.text().contains("out of bounds")));
}
