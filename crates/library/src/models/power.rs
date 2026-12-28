//! Batteries, chargers and converters.
use super::{CHIP, Model, PLUG};

pub(super) const MODELS: &[Model] = &[
    Model {
        name: "Boost",
        roles: &["VIN", "SW", "VOUT", "FB", "EN", "GND", "NC"],
        required: &["SW", "GND"],
        supplies: &[("VIN", "GND")],
        needs: &["vin_min", "vin_max", "out_max", "switch_amps"],
        ..CHIP
    },
    Model {
        name: "PtcFuse",
        roles: &["1", "2"],
        required: &["1", "2"],
        needs: &["hold_amps", "trip_amps", "ohms_range", "test_amps", "test_seconds", "volts_max", "tripped_watts"],
        ..CHIP
    },
    Model { name: "LiPo", roles: &["POS", "NEG", "NTC"], supplies: &[("POS", "NEG")], ..PLUG },
];
