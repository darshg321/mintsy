//! A flash chip and the supply it is switched on with.
mod common;
use board::{Fabric, Kind};
use common::{board, pin};

/// Switched on with 4.3 V, and after 5 us, when other chips draw their current, the rail stands at `then`.
fn flash(then: f64) -> Fabric {
    let flash = "U1 W25Q128 VCC=/VCC GND=GND CS=/CS CLK=/CLK DI=/DI DO=/DO WP=/WP HOLD=/HOLD";
    let mut fabric = board(&["U4 MCU VSS=GND VCC=/VCC", flash]);
    let (ground, supply) = (pin(&fabric, "VSS"), pin(&fabric, "VCC"));
    fabric.drive(ground, 0.0, 0.05);
    fabric.drive(supply, 4.3, 0.05);
    fabric.advance_to(5_000);
    fabric.drive(supply, then, 0.05);
    fabric.advance_to(1_000_000);
    fabric
}
fn too_much(fabric: &Fabric) -> bool {
    fabric.findings().iter().any(|finding| finding.kind == Kind::Limits && finding.parts == ["U1"])
}

/// W25Q128JV datasheet: works up to 3.6 V (section 9.2), and may be used 20 us after its supply has come (tVSL, section 9.3).
#[test]
fn it_judges_its_supply_when_it_is_ready() {
    assert!(too_much(&flash(4.3)));
    let fine = flash(3.3);
    assert!(!too_much(&fine), "{:#?}", fine.findings());
}
