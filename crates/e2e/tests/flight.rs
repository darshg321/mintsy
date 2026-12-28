//! A short flight with Mini-Air and its real firmware, as somebody with a radio, a computer and goggles would do it: everything
//! goes through the commands.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board, is_here};
use serde_json::json;

/// Types a line into the command line of the firmware and returns the answer.
fn type_in(session: &Session, line: &str) -> String {
    session.ask("serial write", &json!({ "text": line }));
    session.ask("serial read", &json!({ "seconds": 0.3 }))["text"].as_str().unwrap().to_owned()
}

#[test]
fn arm_fly_and_land() {
    if !is_here("mini-air") {
        return;
    }
    let session = Session::load(&board("mini-air"), &[]);
    session.run(3.0);
    assert!(type_in(&session, "#").contains("CLI Mode"));
    // the switch that arms, the OSD chip of the board, and the battery voltage in its picture at column 2, row 1
    for line in [
        "aux 0 0 0 1700 2100 0 0",
        "set osd_displayport_device = MAX7456",
        "set vcd_video_system = AUTO",
        "set osd_vbat_pos = 2082",
    ] {
        let answer = type_in(&session, line);
        assert!(!answer.to_lowercase().contains("invalid"), "{answer}");
    }
    session.ask("serial write", &json!({ "text": "save" }));
    session.run(6.0);

    let part = |part: &str| session.ask("part", &json!({ "part": part }))["state"].clone();
    let turns = || -> Vec<f64> {
        part("ESC1")["motors"].as_array().unwrap().iter().map(|motor| motor["rpm"].as_f64().unwrap()).collect()
    };
    let white = |x: std::ops::Range<usize>, y: std::ops::Range<usize>| {
        let screen = session.screen("U6");
        y.flat_map(|y| x.clone().map(move |x| (x, y))).filter(|(x, y)| screen.rgb[(y * 360 + x) * 3] == 255).count()
    };
    // characters have 12 x 18 pixels: the voltage stands in the second row, and nothing in the middle
    assert!(white(24..96, 18..36) > 50 && white(144..216, 108..126) == 0);
    assert_eq!(turns(), [0.0; 4], "disarmed");
    let logged = |session: &Session| session.ask("part", &json!({ "part": "U7" }))["state"]["used_bytes"].as_u64().unwrap();
    let before = logged(&session);

    session.set("RX1", "aux1", &json!(true));
    session.run(0.4);
    assert!(white(144..228, 108..126) > 50, "the goggles say ARMED");
    session.set("RX1", "throttle", &json!(0.4));
    session.run(1.5);
    // 7000 turns per minute and volt, at 8 V and a little less than half throttle
    let turning = turns();
    assert!(turning.iter().all(|rpm| (10_000.0..30_000.0).contains(rpm)), "{turning:?}");
    assert!(part("ESC1")["amps"].as_f64().unwrap() > 1.0);
    let telemetry = part("RX1")["telemetry"].clone();
    assert!((telemetry["battery"]["volts"].as_f64().unwrap() - session.volts("+BATT")).abs() < 0.15, "{telemetry}");

    session.set("RX1", "throttle", &json!(0.0));
    session.set("RX1", "aux1", &json!(false));
    session.run(1.0);
    assert_eq!(turns(), [0.0; 4], "landed");
    // the log of the flight is in the flash chip
    assert!(logged(&session) > before + 20_000, "{} after {before}", logged(&session));
    let start = session.ask("memory", &json!({ "part": "U7", "offset": 0, "length": 64 }));
    assert!(start["contents"][0].as_str().unwrap().contains("H Product:Blackb"), "{start}");
}
