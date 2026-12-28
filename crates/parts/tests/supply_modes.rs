//! A board with a power path in every state of its supplies: USB port, lithium cell, both, neither, and the changes between
//! them while it runs. Rails and status LEDs must follow. Wired as the data sheets of the chips ask for (SLUS810N figure
//! 10-1, SLVSF14B figure 8-1).
mod common;
use board::Fabric;
use common::{board, close, codes, state, volts};
use serde_json::json;

const MS: u64 = 1_000_000;
const BOARD: [&str; 19] = [
    "U4 MCU VSS=GND",
    "PC1 UsbHost VBUS=/VBUS DP=/DP DM=/DM CC=/CC GND=GND",
    "BT1 LiPo POS=/BAT NEG=GND level:50 capacity_mah:1000",
    // EN1 high, EN2 low: 500 mA from the port
    "U1 PowerPathCharger IN=/VBUS OUT=/SYS BAT=/BAT GND=GND TS=/TS CE=GND EN1=/VBUS EN2=GND ILIM=/ILIM ISET=/ISET TMR=/TMR \
     SYSOFF=GND PGOOD=/PG CHG=/CHG out_volts:5.5 dppm_volts:4.3",
    "R1 Resistor 1=/ISET 2=GND ohms:2967", // 890 / 2967 = 300 mA
    "R2 Resistor 1=/ILIM 2=GND ohms:1789",
    "TH1 Thermistor 1=/TS 2=GND ohms:10000 beta:3435",
    "R3 Resistor 1=/SYS 2=/A1 ohms:1000",
    "D1 Led A=/A1 K=/PG vf:2",
    "R4 Resistor 1=/SYS 2=/A2 ohms:1000",
    "D2 Led A=/A2 K=/CHG vf:2",
    "L1 Ferrite 1=/SYS 2=/SW ohms:0.05",
    "U2 Boost VIN=/SYS SW=/SW VOUT=/5V FB=/FB EN=/SYS GND=GND vref:0.595 vin_stop:0.4 pass_through:true",
    "R5 Resistor 1=/5V 2=/FB ohms:732000",
    "R6 Resistor 1=/FB 2=GND ohms:100000",
    "U3 Ldo IN=/5V OUT=/3V3 EN=/5V GND=GND volts:3.3 dropout:0.25 vin_min:2.5 vin_max:6",
    "R7 Resistor 1=/3V3 2=GND ohms:33", // the rest of the board, 100 mA
    "R8 Resistor 1=/3V3 2=/A3 ohms:470",
    "D3 Led A=/A3 K=GND vf:2",
];

struct Rig(Fabric);
impl Rig {
    fn new(usb: bool, cell: bool) -> Self {
        let mut rig = Self(board(&BOARD));
        rig.plug("PC1", usb);
        rig.plug("BT1", cell);
        rig.wait(1_500);
        rig
    }
    fn plug(&mut self, part: &str, connected: bool) {
        self.0.set(part, "connected", &json!(connected)).expect("setting");
    }
    fn wait(&mut self, ms: u64) {
        self.0.advance_to(self.0.now() + ms * MS);
    }
    fn lit(&self, led: &str) -> bool {
        state(&self.0, led)["lit"] == json!(true)
    }
    /// Power good, charging, 3.3 V.
    fn leds(&self) -> [bool; 3] {
        ["D1", "D2", "D3"].map(|led| self.lit(led))
    }
    fn number(&self, part: &str, key: &str) -> Option<f64> {
        state(&self.0, part)[key].as_f64()
    }
    fn assert_rails(&self, on: bool, when: &str) {
        let (five, three) = (volts(&self.0, "/5V"), volts(&self.0, "/3V3"));
        if on {
            // 0.595 V * 8.32
            assert!(close(five, 4.95, 0.08) && close(three, 3.3, 0.01), "{when}: {five:?} {three:?}");
        } else {
            assert!([five, three].iter().all(|volts| volts.is_none_or(|v| v < 0.05)), "{when}: {five:?} {three:?}");
        }
    }
    /// Lowest voltage on the 3.3 V rail during the next milliseconds, looking every 20 us.
    fn lowest(&mut self, ms: u64) -> f64 {
        let mut lowest = f64::INFINITY;
        for _ in 0..ms * 50 {
            self.0.advance_to(self.0.now() + MS / 50);
            lowest = lowest.min(volts(&self.0, "/3V3").unwrap_or(0.0));
        }
        lowest
    }
}

#[test]
fn both_supplies_run_the_board_and_charge_the_cell() {
    let rig = Rig::new(true, true);
    rig.assert_rails(true, "both");
    assert_eq!(rig.leds(), [true, true, true]);
    // The port gives what the board needs plus the charge current: 0.33 W and the LED behind an LDO at 4.95 V are 0.51 W,
    // a bit more for the boost converter, from 5 V.
    assert!(close(rig.number("U1", "charge_amps"), 0.3, 0.005), "{}", state(&rig.0, "U1"));
    let port = rig.number("PC1", "amps");
    assert!(close(port, 0.3 + 0.51 / 0.95 / 4.9, 0.02), "{port:?}");
    assert!(codes(&rig.0).is_empty(), "{:#?}", rig.0.findings());
}

#[test]
fn either_supply_alone_runs_the_board() {
    let rig = Rig::new(false, true);
    rig.assert_rails(true, "cell");
    assert_eq!(rig.leds(), [false, false, true], "no input, nothing to charge from");
    assert!(rig.number("BT1", "amps").is_some_and(|amps| amps > 0.12), "{}", state(&rig.0, "BT1"));
    let rig = Rig::new(true, false);
    rig.assert_rails(true, "USB");
    assert!(rig.lit("D1") && rig.lit("D3"));
    let rig = Rig::new(false, false);
    rig.assert_rails(false, "neither");
    assert_eq!(rig.leds(), [false; 3]);
}

#[test]
fn the_board_does_not_notice_when_one_supply_goes() {
    let mut rig = Rig::new(true, true);
    for round in 0..3 {
        rig.plug("PC1", false);
        assert!(rig.lowest(20) > 3.25, "USB pulled, round {round}");
        assert_eq!(rig.leds(), [false, false, true]);
        assert!(rig.number("BT1", "amps").is_some_and(|amps| amps > 0.12), "the cell has taken over");
        rig.plug("PC1", true);
        assert!(rig.lowest(20) > 3.25, "USB plugged, round {round}");
        assert_eq!(rig.leds(), [true, true, true]);
        assert!(close(rig.number("U1", "charge_amps"), 0.3, 0.005), "it charges again: {}", state(&rig.0, "U1"));
    }
    rig.plug("BT1", false);
    assert!(rig.lowest(20) > 3.25, "cell pulled");
    rig.plug("PC1", false);
    rig.wait(100);
    rig.assert_rails(false, "both pulled");
    assert_eq!(rig.leds(), [false; 3]);
    rig.plug("BT1", true);
    rig.wait(100);
    rig.assert_rails(true, "cell back");
}

#[test]
fn the_charge_light_goes_out_when_the_cell_is_full() {
    let mut rig = Rig::new(true, true);
    rig.0.set("BT1", "speed", &json!(3600)).expect("setting"); // an hour of charging per second
    let seconds = (1..=20).find(|_| {
        rig.wait(1_000);
        !rig.lit("D2")
    });
    // half of 1000 mAh at 300 mA are 1.7 h, plus the tail at constant voltage
    assert!(seconds.is_some_and(|s| (2..=6).contains(&s)), "{seconds:?}: {} {}", state(&rig.0, "U1"), state(&rig.0, "BT1"));
    assert!(rig.lit("D1"));
    assert!(rig.number("BT1", "level").is_some_and(|level| level > 90.0), "{}", state(&rig.0, "BT1"));
    rig.assert_rails(true, "full");
}

#[test]
fn an_empty_cell_ends_with_a_dead_board_until_usb_comes() {
    let mut rig = Rig::new(false, true);
    rig.0.set("BT1", "speed", &json!(3600)).expect("setting");
    let dead = (1..=20).find(|_| {
        rig.wait(1_000);
        !rig.lit("D3")
    });
    // 500 mAh at 0.17 A or so last three hours
    assert!(dead.is_some_and(|hours| (2..=5).contains(&hours)), "{dead:?}: {}", state(&rig.0, "BT1"));
    rig.0.set("BT1", "speed", &json!(1)).expect("setting");
    rig.plug("PC1", true);
    rig.wait(1_000);
    rig.assert_rails(true, "USB with an empty cell");
    assert_eq!(rig.leds(), [true, true, true]);
}
