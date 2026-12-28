//! A hot end at a supply, against the arithmetic of a heated block.
#![allow(clippy::unwrap_used)]
use board::Ns;
use serde_json::json;
use testbench::{Bench, near, part, register, resistor};

const S: Ns = 1_000_000_000;

fn hot_end() -> Bench {
    register(&heaters::MODULE);
    let figures = json!({
        "volts": 24, "watts": 40, "joules_per_k": 10, "watts_per_k": 0.1, "fan_watts_per_k": 0.1, "lag_s": 1.0,
        "sensor_ohms": 100_000, "sensor_beta": 4092, "fan_volts": 24, "fan_amps": 0.1, "fan_rpm": 6000,
    });
    let pins = [("HEAT1", "24V"), ("HEAT2", "HOT"), ("SENSE1", "SENSE"), ("SENSE2", "GND"), ("FAN+", "24V"), ("FAN-", "FAN")];
    let mut bench = Bench::new(vec![part("H1", "HotEnd", "", figures, &pins), resistor("R1", 4700.0, "SENSE", "3V3")]);
    let supply = bench.pin("24V");
    bench.fabric.drive(supply, 24.0, 0.01);
    bench.drive("3V3", 3.3);
    bench.wait(S / 10);
    bench
}
fn on(bench: &mut Bench, net: &str, on: bool) {
    let pin = bench.pin(net);
    if on { bench.fabric.drive(pin, 0.0, 0.01) } else { bench.release(net) }
}
fn celsius(bench: &Bench) -> f64 {
    bench.state("H1")["temperature_c"].as_f64().unwrap()
}

/// 40 W into 10 J/K with a loss of 0.1 W/K: a time constant of 100 s towards 400 K above the air.
#[test]
fn it_heats_up_and_cools_down_as_a_block_does() {
    let mut bench = hot_end();
    near(celsius(&bench), 25.0, 0.01);
    on(&mut bench, "HOT", true);
    for _ in 0..50 {
        bench.wait(S);
    }
    near(celsius(&bench), 25.0 + 400.0 * (1.0 - (-0.5_f64).exp()), 1.0);
    on(&mut bench, "HOT", false);
    let before = celsius(&bench);
    on(&mut bench, "FAN", true); // twice the loss, half the time
    for _ in 0..50 {
        bench.wait(S);
    }
    near(celsius(&bench), 25.0 + (before - 25.0) * (-1.0_f64).exp(), 2.0);
}

/// Half of the time on is half of the power, however it is chopped.
#[test]
fn slow_pulses_heat_by_their_share() {
    let mut bench = hot_end();
    for _ in 0..500 {
        on(&mut bench, "HOT", true);
        bench.wait(S / 20);
        on(&mut bench, "HOT", false);
        bench.wait(S / 20);
    }
    near(celsius(&bench), 25.0 + 200.0 * (1.0 - (-0.5_f64).exp()), 1.0);
}

/// Beta 4092 and 100 kOhm at 25 °C behind 4.7 kOhm at 3.3 V, one lag of 1 s later than the block.
#[test]
fn the_thermistor_moves_the_voltage_of_the_board() {
    let mut bench = hot_end();
    let volts = |bench: &Bench| bench.fabric.volts(bench.pin("SENSE")).unwrap();
    near(volts(&bench), 3.3 * 100.0 / 104.7, 0.002);
    bench.fabric.set("H1", "temperature_c", &json!(200.0)).unwrap();
    bench.wait(S / 10);
    let ohms = 100e3 * (4092.0 * (1.0 / 473.15 - 1.0 / 298.15_f64)).exp();
    assert!(volts(&bench) > 1.2 * 3.3 * ohms / (ohms + 4700.0), "the sensor is behind");
    // held at 200 °C from outside
    for _ in 0..60 {
        bench.fabric.set("H1", "temperature_c", &json!(200.0)).unwrap();
        bench.wait(S / 10);
    }
    near(volts(&bench), 3.3 * ohms / (ohms + 4700.0), 0.02);
}

#[test]
fn what_is_disconnected_is_open() {
    let mut bench = hot_end();
    on(&mut bench, "HOT", true);
    bench.fabric.set("H1", "heater_connected", &json!(false)).unwrap();
    bench.wait(S);
    near(celsius(&bench), 25.0, 0.6);
    bench.fabric.set("H1", "sensor_connected", &json!(false)).unwrap();
    bench.wait(S / 100);
    near(bench.fabric.volts(bench.pin("SENSE")).unwrap(), 3.3, 1e-3);
}

/// As most boards do it: on and off 500 times a second, here for a quarter, a half and three quarters of the time.
#[test]
fn a_fan_that_is_switched_fast_gets_the_average() {
    let mut bench = hot_end();
    for (on_us, share) in [(500, 0.0), (1000, 0.5), (1500, 0.75)] {
        for _ in 0..2000 {
            on(&mut bench, "FAN", true);
            bench.wait(on_us * 1000);
            on(&mut bench, "FAN", false);
            bench.wait((2000 - on_us) * 1000);
        }
        // a quarter of its voltage does not start it
        near(bench.state("H1")["fan_rpm"].as_f64().unwrap(), 6000.0 * share, 60.0);
    }
}
