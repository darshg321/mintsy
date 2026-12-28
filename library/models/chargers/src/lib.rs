//! Chargers for lithium cells.
use board::Model;
mod cycle;
mod linear;
mod power_path;

pub const POWERPATHCHARGER: Model = Model {
    name: "PowerPathCharger",
    roles: &["IN", "OUT", "BAT", "GND", "TS", "CE", "EN1", "EN2", "ILIM", "ISET", "ITERM", "TMR", "TD", "SYSOFF", "PGOOD", "CHG"],
    required: &["IN", "OUT", "BAT", "GND", "ISET", "ILIM"],
    supplies: &[("IN", "GND")],
    outputs: &["OUT"],
    needs: &[
        "vin_min",
        "lockout_hysteresis",
        "detect_volts",
        "vin_max",
        "input_max",
        "input_dpm_volts",
        "input_ohms",
        "switch_ohms",
        "usb_amps",
        "limit_factor",
        "charge_factor",
        "precharge_factor",
        "done_share",
        "supply_amps",
        "timer_seconds",
        "timer_factor",
        "volts",
        "fast_from",
        "recharge_drop",
    ],
    ..Model::CHIP
};

pub const LINEARCHARGER: Model = Model {
    name: "LinearCharger",
    roles: &["VCC", "BAT", "GND", "PROG", "CE", "TEMP", "CHRG", "STDBY", "NC"],
    required: &["VCC", "BAT", "GND", "PROG"],
    supplies: &[("VCC", "GND")],
    needs: &[
        "vin_min",
        "lockout_hysteresis",
        "detect_volts",
        "input_max",
        "battery_max",
        "volts",
        "fast_from",
        "charge_factor",
        "amps_max",
        "precharge_share",
        "done_share",
        "recharge_drop",
        "switch_ohms",
    ],
    ..Model::CHIP
};

board::module! { parts: { &POWERPATHCHARGER => |spec| Some(Box::new(power_path::PowerPathCharger::new(spec))), &LINEARCHARGER => |spec| Some(Box::new(linear::LinearCharger::new(spec))) } }
