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
            "measure_max_us",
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
            "measure_max_us",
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
    Model {
        name: "ICM456xx",
        roles: &["VDD", "VDDIO", "GND", "CS", "SCL", "SDA", "SDO", "INT1", "INT2", "RESV"],
        required: &["VDD", "VDDIO", "GND", "CS", "SCL", "SDA", "SDO"],
        supplies: &[("VDD", "GND"), ("VDDIO", "GND")],
        shared_output: Some(("SDO", "CS")),
        needs: &[
            "supply",
            "supply_vddio",
            "supply_max",
            "signal_headroom",
            "input_levels",
            "i2c_addresses",
            "spi_max_hz",
            "start_up_us",
            "chip_id",
            "gyro_start_us",
            "accel_start_us",
            "gyro_noise_dps",
            "accel_noise_g",
        ],
        ..I2C
    },
    Model {
        name: "SSD1306",
        roles: &[
            "VDD", "GND", "SCL", "SDA", "CS", "DC", "RES", "BS0", "BS1", "BS2", "VPANEL", "VBAT", "VCOMH", "VBREF", "IREF",
            "C1P", "C1N", "C2P", "C2N", "D2", "D3", "D4", "D5", "D6", "D7", "RD", "WR", "NC",
        ],
        needs: &[
            "supply",
            "supply_max",
            "signal_headroom",
            "input_levels",
            "i2c_addresses",
            "spi_max_hz",
            "start_up_us",
            "height",
            "oscillator_hz",
            "panel_volts",
            "pump_volts",
        ],
        ..I2C
    },
    Model {
        name: "MCP23xxx",
        roles: &[
            "VDD", "GND", "SCL", "SDA", "CS", "SDO", "A0", "A1", "A2", "RESET", "INTA", "INTB", "GPA0", "GPA1", "GPA2", "GPA3",
            "GPA4", "GPA5", "GPA6", "GPA7", "GPB0", "GPB1", "GPB2", "GPB3", "GPB4", "GPB5", "GPB6", "GPB7", "NC", "EP",
        ],
        required: &["VDD", "GND", "SCL", "SDA", "A0", "A1", "RESET"],
        needs: &["supply", "supply_max", "signal_headroom", "input_levels", "pins", "output_ohms", "pull_up_ohms_gpio"],
        ..I2C
    },
];
