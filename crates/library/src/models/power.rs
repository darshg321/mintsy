//! Batteries, chargers and converters.
use super::{CHIP, Model, PLUG};

pub(super) const MODELS: &[Model] = &[
    Model {
        name: "PowerPathCharger",
        roles: &[
            "IN", "OUT", "BAT", "GND", "TS", "CE", "EN1", "EN2", "ILIM", "ISET", "ITERM", "TMR", "TD", "SYSOFF", "PGOOD", "CHG",
        ],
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
        ..CHIP
    },
    Model {
        name: "Boost",
        roles: &["VIN", "SW", "VOUT", "FB", "EN", "GND", "NC"],
        required: &["SW", "GND"],
        supplies: &[("VIN", "GND")],
        needs: &["vin_min", "vin_max", "out_max", "switch_amps"],
        ..CHIP
    },
    Model { name: "LiPo", roles: &["POS", "NEG", "NTC"], supplies: &[("POS", "NEG")], ..PLUG },
];
