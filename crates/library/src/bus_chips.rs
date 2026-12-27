//! Model table, continued: sensors, displays, expanders and memories on I2C and SPI (`parts::bus_chips`).
//!
//! Role names are the same for all of them: `SCL` and `SDA` also stand for the clock and data input of SPI on chips that
//! have both; `SCK` and `SDI` are for chips with SPI only.
use crate::models::{CHIP, Model};

const I2C: Model = Model {
    required: &["VDD", "GND", "SCL", "SDA"],
    supplies: &[("VDD", "GND")],
    needs: &["supply", "supply_max", "signal_headroom", "input_levels", "i2c_addresses", "start_up_us"],
    ..CHIP
};

pub(crate) const MODELS: &[Model] = &[
    Model {
        name: "SHT4x",
        roles: &["VDD", "GND", "SCL", "SDA", "EP"],
        needs: &[
            "supply",
            "supply_max",
            "signal_headroom",
            "input_levels",
            "i2c_addresses",
            "start_up_us",
            "measure_us",
            "heater_us",
            "heater_shares",
            "thermal_resistance",
        ],
        ..I2C
    },
    Model {
        name: "SGP4x",
        roles: &["VDD", "VDDH", "GND", "SCL", "SDA", "NC"],
        required: &["VDD", "VDDH", "GND", "SCL", "SDA"],
        supplies: &[("VDD", "GND"), ("VDDH", "GND")],
        needs: &[
            "supply",
            "supply_max",
            "signal_headroom",
            "input_levels",
            "i2c_addresses",
            "start_up_us",
            "measure_us",
            "self_test_us",
            "command_us",
            "feature_set",
            "voc_clean",
            "voc_per_doubling",
            "humidity_per_doubling",
        ],
        ..I2C
    },
    Model {
        name: "QMC6309",
        roles: &["VDD", "GND", "SCL", "SDA"],
        needs: &[
            "supply",
            "supply_max",
            "signal_headroom",
            "input_levels",
            "i2c_addresses",
            "start_up_us",
            "chip_id",
            "sensitivity",
            "continuous_hz",
            "self_test_us",
        ],
        ..I2C
    },
    Model {
        name: "TCS34xx",
        roles: &["VDD", "GND", "SCL", "SDA", "INT", "NC"],
        needs: &[
            "supply",
            "supply_max",
            "signal_max",
            "i2c_addresses",
            "chip_id",
            "step_us",
            "init_us",
            "gains",
            "responsivity",
            "color_shares",
        ],
        ..I2C
    },
    Model {
        name: "ST25DVxxKC",
        roles: &["VDD", "GND", "SCL", "SDA", "GPO", "V_EH", "AC0", "AC1", "EP"],
        needs: &[
            "supply",
            "supply_max",
            "signal_headroom",
            "input_levels",
            "i2c_addresses",
            "start_up_us",
            "bytes",
            "write_us",
            "ic_reference",
            "harvest_volts",
        ],
        ..I2C
    },
];
