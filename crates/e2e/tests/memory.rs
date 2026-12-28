//! A print lasts for hours. Nothing may pile up meanwhile: no steps, edges, timers, samples or findings.
//! In a program of its own, because the memory of all boards in a program is counted together.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]
use e2e::{Session, board, is_here};
use serde_json::json;

/// Megabytes that this program has in memory.
fn megabytes() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix("VmRSS:")).unwrap();
    line.split_whitespace().next().unwrap().parse::<f64>().unwrap() / 1024.0
}

/// Moves its axes to and fro for this many simulated seconds.
fn move_about(session: &Session, places: [&str; 2], seconds: u32) {
    let end = session.state()["time"].as_f64().unwrap() + f64::from(seconds);
    for place in places.iter().cycle() {
        if session.state()["time"].as_f64().unwrap() >= end {
            break;
        }
        for line in [*place, "M400", "M105"] {
            session.ask("serial write", &json!({ "text": line }));
            session.ask("serial read", &json!({ "until": "ok", "seconds": 20 }));
        }
    }
}

#[test]
fn a_moving_machine_takes_no_more_memory_with_time() {
    for (name, baud, start, places, seconds) in [
        (
            "ramps",
            250_000,
            vec!["M104 S200", "M140 S60", "M155 S1", "G28"],
            ["G1 X150 Y120 Z8 F6000", "G1 X10 Y10 Z4 F6000"],
            300,
        ),
        ("lumenpnp", 115_200, vec!["G28"], ["G1 X150 Y120 Z8 F9000", "G1 X10 Y10 Z30 F9000"], 40),
    ] {
        if !is_here(name) {
            continue;
        }
        let session = Session::load(&board(name), &[]);
        session.run(3.0);
        session.ask("serial open", &json!({ "baud": baud }));
        for line in start {
            session.ask("serial write", &json!({ "text": line }));
            session.ask("serial read", &json!({ "until": "ok", "seconds": 60 }));
        }
        move_about(&session, places, 10);
        let early = megabytes();
        move_about(&session, places, seconds);
        let late = megabytes();
        println!("{name}: {early:.1} MB, and {late:.1} MB {seconds} s later");
        // room for what a list takes when it reaches its full length, not for one that grows
        assert!(late - early < 3.0, "{name} takes {early:.1} MB, and {late:.1} MB {seconds} s later");
        session.stop();
    }
}
