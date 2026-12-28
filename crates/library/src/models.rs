//! The model table of DESIGN.md: which models there are, their pin roles and the figures they need from an entry.

mod devices;
mod power;
mod sound;

#[derive(Debug, Clone, Copy)]
pub struct Model {
    pub name: &'static str,
    /// Role names; empty when pins are named by pad number.
    pub roles: &'static [&'static str],
    /// Without these the model cannot work, so a part lacking one is not identified as this model.
    pub required: &'static [&'static str],
    /// (supply, return) pairs that must be wired for the part to run.
    pub supplies: &'static [(&'static str, &'static str)],
    /// Pins that always drive their net.
    pub outputs: &'static [&'static str],
    /// (output, chip select): drives only while selected.
    pub shared_output: Option<(&'static str, &'static str)>,
    /// A plug-in module, wired by the harness.
    pub external: bool,
    /// Runs a program: listed in `BoardSpec::processors`, and simulated by a crate of its own instead of by `parts`.
    pub processor: bool,
    /// Pads without a role of their own are inputs and outputs, called after the pad number.
    pub numbered_io: bool,
    /// Figures an entry must have for this model.
    pub needs: &'static [&'static str],
}

pub(crate) const CHIP: Model = Model {
    name: "",
    roles: &[],
    required: &[],
    supplies: &[],
    outputs: &[],
    shared_output: None,
    external: false,
    processor: false,
    numbered_io: false,
    needs: &[],
};
const PLUG: Model = Model { external: true, ..CHIP };

/// Every pin name in `library/logic/`.
const LOGIC_PINS: &[&str] = &[
    "A", "B", "C", "D", "E", "F", "G", "H", "S", "W", "Y", "1A", "1B", "1C", "1D", "1G", "1Q", "1Y", "2A", "2B", "2C", "2D",
    "2G", "2Q", "2Y", "3A", "3B", "3C", "3D", "3Q", "3Y", "4A", "4B", "4D", "4Q", "4Y", "5A", "5D", "5Q", "5Y", "6A", "6D", "6Q",
    "6Y", "7D", "7Q", "8D", "8Q", "A1", "A2", "A3", "A4", "A5", "A6", "A7", "A8", "B1", "B2", "B3", "B4", "B5", "B6", "B7", "B8",
    "CO", "D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7", "G1", "LE", "NC", "OE", "Q0", "Q1", "Q2", "Q3", "Q4", "Q5", "Q6", "Q7",
    "Q8", "Q9", "QA", "QB", "QC", "QD", "QE", "QF", "QG", "QH", "QI", "QJ", "QK", "QL", "Y0", "Y1", "Y2", "Y3", "Y4", "Y5", "Y6",
    "Y7", "Y8", "1A1", "1A2", "1A3", "1A4", "1A5", "1A6", "1A7", "1A8", "1B1", "1B2", "1B3", "1B4", "1B5", "1B6", "1B7", "1B8",
    "1C0", "1C1", "1C2", "1C3", "1OE", "1QA", "1QB", "1QC", "1QD", "1QN", "1Y0", "1Y1", "1Y2", "1Y3", "1Y4", "2A1", "2A2", "2A3",
    "2A4", "2A5", "2A6", "2A7", "2A8", "2B1", "2B2", "2B3", "2B4", "2B5", "2B6", "2B7", "2B8", "2C0", "2C1", "2C2", "2C3", "2OE",
    "2QA", "2QB", "2QC", "2QD", "2QN", "2Y0", "2Y1", "2Y2", "2Y3", "2Y4", "3OE", "4OE", "CLK", "CLR", "DIR", "ENP", "ENT", "G2A",
    "G2B", "GND", "OE1", "OE2", "QHN", "QHS", "RCO", "SER", "VCC", "1CLK", "1CLR", "1DIR", "1PRE", "2CLK", "2CLR", "2DIR",
    "2PRE", "DIR1", "DIR2", "LOAD", "RCLK", "SHLD", "VCCA", "VCCB", "CLKEN", "SRCLK", "SRCLR", "CLKINH",
];

const AMPLIFIER_PINS: &[&str] =
    &["V+", "V-", "1IN+", "1IN-", "1OUT", "2IN+", "2IN-", "2OUT", "3IN+", "3IN-", "3OUT", "4IN+", "4IN-", "4OUT"];

/// ESP32-S3, in a module or alone. The pads called TXD0 and RXD0 on a module are GPIO43 and GPIO44, those of the flash
/// GPIO26 to GPIO32.
#[rustfmt::skip]
const ESP32S3_PINS: &[&str] = &[
    "3V3", "GND", "EN", "VDD3P3", "VDD3P3_RTC", "VDD3P3_CPU", "VDDA", "VDD_SPI", "LNA_IN", "XTAL_P", "XTAL_N", "NC",
    "GPIO0", "GPIO1", "GPIO2", "GPIO3", "GPIO4", "GPIO5", "GPIO6", "GPIO7", "GPIO8", "GPIO9", "GPIO10", "GPIO11", "GPIO12",
    "GPIO13", "GPIO14", "GPIO15", "GPIO16", "GPIO17", "GPIO18", "GPIO19", "GPIO20", "GPIO21", "GPIO26", "GPIO27", "GPIO28",
    "GPIO29", "GPIO30", "GPIO31", "GPIO32", "GPIO33", "GPIO34", "GPIO35", "GPIO36", "GPIO37", "GPIO38", "GPIO39", "GPIO40",
    "GPIO41", "GPIO42", "GPIO43", "GPIO44", "GPIO45", "GPIO46", "GPIO47", "GPIO48",
];

/// Figures a logic family must have.
pub const FAMILY_FIGURES: &[&str] = &["supply", "levels", "ohms"];

pub const MODELS: &[Model] = &[
    Model {
        name: "STM32F405",
        roles: &["BOOT0", "NRST", "VBAT", "VDD", "VDDA", "VSS", "VSSA", "VCAP_1", "VCAP_2"], // and PA0..PI15
        required: &["VDD", "VSS", "NRST", "BOOT0", "PA0"],
        supplies: &[("VDD", "VSS"), ("VDDA", "VSSA"), ("VBAT", "VSS")],
        processor: true,
        ..CHIP
    },
    Model {
        name: "ICE40",
        // I/O pads are called after the pad number, as in a .pcf file
        roles: &[
            "VCC", "VCCIO_0", "VCCIO_1", "VCCIO_2", "VCCIO_3", "SPI_VCC", "VCCPLL0", "VCCPLL1", "VPP_2V5", "VPP_FAST", "GND",
            "GNDPLL0", "GNDPLL1", "CDONE", "CRESET", "NC",
        ],
        required: &["VCC", "GND", "CDONE", "CRESET"],
        supplies: &[("VCC", "GND"), ("SPI_VCC", "GND"), ("VPP_2V5", "GND")],
        processor: true,
        numbered_io: true,
        needs: &["clear_us", "flash_mhz", "power_on_volts", "core_volts", "core_volts_max", "io_volts_max", "vpp_min"],
        ..CHIP
    },
    Model {
        name: "ESP32S3",
        roles: ESP32S3_PINS,
        required: &["GND", "EN", "GPIO0"],
        // a module has one supply pin, the bare chip several
        supplies: &[("3V3", "GND"), ("VDD3P3", "GND"), ("VDD3P3_RTC", "GND"), ("VDD3P3_CPU", "GND"), ("VDDA", "GND")],
        processor: true,
        needs: &["supply", "flash_mb", "psram_mb", "psram_lines", "current_ma", "radio_ma", "sleep_ua"],
        ..CHIP
    },
    Model {
        name: "ICM42688P",
        roles: &["VDD", "VDDIO", "GND", "CS", "SCLK", "SDI", "SDO", "INT1", "INT2", "RESV"],
        required: &["VDD", "VDDIO", "GND", "CS", "SCLK", "SDI", "SDO"],
        supplies: &[("VDD", "GND"), ("VDDIO", "GND")],
        shared_output: Some(("SDO", "CS")),
        needs: &[
            "supply",
            "supply_max",
            "signal_headroom",
            "input_levels",
            "spi_max_hz",
            "i2c_addresses",
            "reset_us",
            "gyro_start_us",
            "accel_start_us",
            "mode_settle_us",
            "gyro_min_on_us",
            "gyro_noise_dps",
            "accel_noise_g",
            "temperature_lsb",
        ],
        ..CHIP
    },
    Model {
        name: "BMP280",
        roles: &["VDD", "VDDIO", "GND", "CSB", "SCK", "SDI", "SDO"],
        required: &["VDD", "VDDIO", "GND", "CSB", "SCK", "SDI", "SDO"],
        supplies: &[("VDD", "GND"), ("VDDIO", "GND")],
        needs: &[
            "supply_vdd",
            "supply_vddio",
            "supply_max",
            "signal_headroom",
            "input_levels",
            "csb_pull_up",
            "spi_max_hz",
            "i2c_addresses",
            "start_up_us",
            "trim_copied_us",
            "chip_id",
        ],
        ..CHIP
    },
    Model {
        name: "W25Q128",
        roles: &["VCC", "GND", "CS", "CLK", "DI", "DO", "WP", "HOLD"],
        required: &["VCC", "GND", "CS", "CLK", "DI", "DO"],
        supplies: &[("VCC", "GND")],
        shared_output: Some(("DO", "CS")),
        needs: &[
            "supply",
            "supply_max",
            "signal_headroom",
            "input_levels",
            "max_hz",
            "max_hz_low_supply",
            "max_hz_read",
            "first_select_us",
            "first_write_us",
            "power_down_us",
            "wake_us",
            "suspend_us",
            "reset_us",
            "write_status_us",
            "page_program_us",
            "erase_4k_us",
            "erase_32k_us",
            "erase_64k_us",
            "erase_chip_us",
        ],
        ..CHIP
    },
    Model {
        name: "AT7456E",
        roles: &[
            "DVDD", "AVDD", "PVDD", "DGND", "AGND", "PGND", "CS", "SCLK", "SDIN", "SDOUT", "RESET", "VIN", "VOUT", "SAG", "LOS",
            "VSYNC", "HSYNC", "SYNC_IN", "CLKIN", "XFB", "CLKOUT", "EP", "NC",
        ],
        required: &["DVDD", "AVDD", "PVDD", "DGND", "AGND", "PGND", "CS", "SCLK", "SDIN", "SDOUT", "VIN", "VOUT", "CLKIN", "XFB"],
        supplies: &[("DVDD", "DGND"), ("AVDD", "AGND"), ("PVDD", "PGND")],
        outputs: &["VOUT", "CLKOUT"],
        shared_output: Some(("SDOUT", "CS")),
        needs: &[
            "supply",
            "supply_max",
            "signal_headroom",
            "input_volts",
            "spi_max_hz",
            "start_up_us",
            "soft_reset_us",
            "clear_us",
            "nvm_write_us",
            "nvm_read_us",
            "sync_us",
            "clock_hz",
        ],
        ..CHIP
    },
    Model {
        name: "Ldo",
        roles: &["IN", "OUT", "EN", "GND", "PG", "NC"],
        required: &["IN", "OUT", "GND"],
        supplies: &[("IN", "GND")],
        outputs: &["OUT"],
        needs: &["volts", "dropout", "vin_min", "vin_max"],
        ..CHIP
    },
    Model {
        name: "Buck",
        roles: &["VIN", "VOUT", "SW", "FB", "EN", "GND", "DNC"],
        required: &["VIN", "VOUT", "FB", "GND"],
        supplies: &[("VIN", "GND")],
        outputs: &["VOUT", "SW"],
        needs: &["vref", "vin_min", "vin_max"],
        ..CHIP
    },
    Model { name: "Resistor", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
    Model { name: "Capacitor", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
    Model { name: "Ferrite", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
    Model { name: "Diode", roles: &["A", "K"], required: &["A", "K"], ..CHIP },
    Model { name: "Led", roles: &["A", "K"], required: &["A", "K"], ..CHIP },
    Model { name: "PMosfet", roles: &["G", "S", "D"], required: &["G", "S", "D"], ..CHIP },
    Model { name: "NMosfet", roles: &["G", "S", "D"], required: &["G", "S", "D"], ..CHIP },
    Model { name: "Switch", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
    Model { name: "Crystal", roles: &["OSC1", "OSC2", "GND"], required: &["OSC1", "OSC2"], ..CHIP },
    Model {
        name: "UsbConnector",
        roles: &["VBUS", "DP", "DM", "CC1", "CC2", "GND", "SBU1", "SBU2", "SHIELD"],
        required: &["VBUS", "DP", "DM", "GND"],
        ..CHIP
    },
    Model { name: "Connector", ..CHIP },
    Model { name: "TestPoint", ..CHIP },
    Model { name: "Unmodelled", ..CHIP },
    Model {
        name: "Logic",
        roles: LOGIC_PINS,
        required: &["GND"],
        supplies: &[("VCC", "GND"), ("VCCA", "GND"), ("VCCB", "GND")],
        needs: &["cells"],
        ..CHIP
    },
    Model {
        name: "DiodeArray",
        roles: &["A", "K", "COM", "A1", "A2", "K1", "K2", "R", "G", "B", "IO1", "IO2", "IO3", "IO4", "VBUS", "GND", "NC"],
        ..CHIP
    },
    Model { name: "Npn", roles: &["B", "C", "E"], required: &["B", "C", "E"], ..CHIP },
    Model { name: "Pnp", roles: &["B", "C", "E"], required: &["B", "C", "E"], ..CHIP },
    Model {
        name: "BuckSw",
        roles: &["VIN", "SW", "FB", "EN", "GND", "NC"],
        required: &["VIN", "SW", "FB", "GND"],
        supplies: &[("VIN", "GND")],
        outputs: &["SW"],
        needs: &["vref", "vin_min", "vin_max"],
        ..CHIP
    },
    Model {
        name: "LoadSwitch",
        roles: &["IN", "OUT", "EN", "GND", "FAULT", "NC"],
        required: &["IN", "OUT", "EN", "GND"],
        supplies: &[("IN", "GND")],
        needs: &["rds_on", "volts_min", "volts_max", "enable_volts"],
        ..CHIP
    },
    Model {
        name: "Supervisor",
        roles: &["VDD", "GND", "RESET", "MR", "NC"],
        required: &["VDD", "GND", "RESET"],
        supplies: &[("VDD", "GND")],
        needs: &["volts", "delay_ms"],
        ..CHIP
    },
    Model {
        name: "OpAmp",
        roles: AMPLIFIER_PINS,
        required: &["V+", "V-", "1IN+", "1IN-", "1OUT"],
        supplies: &[("V+", "V-")],
        needs: &["volts_min", "volts_max", "drop_high", "drop_low", "headroom"],
        ..CHIP
    },
    Model {
        name: "Comparator",
        roles: AMPLIFIER_PINS,
        required: &["V+", "V-", "1IN+", "1IN-", "1OUT"],
        supplies: &[("V+", "V-")],
        needs: &["volts_min", "volts_max", "headroom"],
        ..CHIP
    },
    Model { name: "Thermistor", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
    Model { name: "Potentiometer", roles: &["1", "W", "3"], required: &["1", "W", "3"], ..CHIP },
    Model { name: "Selector", roles: &["COM", "T1", "T2", "T3", "T4"], required: &["COM", "T1"], ..CHIP },
    Model { name: "Relay", roles: &["COIL1", "COIL2", "COM", "NO", "NC"], required: &["COIL1", "COIL2", "COM"], ..CHIP },
    Model {
        name: "MAX3421E",
        roles: &[
            "VCC", "VL", "GND", "SS", "SCLK", "MOSI", "MISO", "INT", "GPX", "RES", "DP", "DM", "VBCOMP", "XI", "XO", "GPIN0",
            "GPIN1", "GPIN2", "GPIN3", "GPIN4", "GPIN5", "GPIN6", "GPIN7", "GPOUT0", "GPOUT1", "GPOUT2", "GPOUT3", "GPOUT4",
            "GPOUT5", "GPOUT6", "GPOUT7",
        ],
        required: &["VCC", "VL", "GND", "SS", "SCLK", "MOSI", "MISO", "XI", "XO"],
        supplies: &[("VCC", "GND"), ("VL", "GND")],
        shared_output: Some(("MISO", "SS")),
        needs: &[
            "supply",
            "supply_vl",
            "supply_max",
            "input_low_volts",
            "input_high_share",
            "spi_max_hz",
            "crystal_hz",
            "oscillator_start_us",
            "vbus_threshold",
            "revision",
            "supply_amps",
        ],
        ..CHIP
    },
    Model {
        name: "UsbSerial",
        roles: &[
            "VCCIO", "VCC", "VCORE", "VPHY", "VPLL", "VREGIN", "VREGOUT", "V3", "VBUS", "GND", "DP", "DM", "OSCI", "OSCO", "REF",
            "RESET", "TXD_A", "RXD_A", "RTS_A", "CTS_A", "DTR_A", "DSR_A", "DCD_A", "RI_A", "TXD_B", "RXD_B", "RTS_B", "CTS_B",
            "DTR_B", "DSR_B", "DCD_B", "RI_B", "NC",
        ],
        required: &["GND", "DP", "DM", "TXD_A", "RXD_A"],
        supplies: &[("VCCIO", "GND"), ("VCC", "GND"), ("VREGIN", "GND")],
        needs: &["rails", "usb_id", "product", "crystal_hz"],
        ..CHIP
    },
    Model {
        name: "Ftdi",
        roles: &[
            "VCCIO", "VCC", "VCORE", "VPHY", "VPLL", "VREGIN", "VREGOUT", "GND", "DP", "DM", "OSCI", "OSCO", "REF", "RESET",
            "PWREN", "SUSPEND", "TEST", "EECS", "EECLK", "EEDATA", "NC", "ADBUS0", "ADBUS1", "ADBUS2", "ADBUS3", "ADBUS4",
            "ADBUS5", "ADBUS6", "ADBUS7", "ACBUS0", "ACBUS1", "ACBUS2", "ACBUS3", "ACBUS4", "ACBUS5", "ACBUS6", "ACBUS7",
            "BDBUS0", "BDBUS1", "BDBUS2", "BDBUS3", "BDBUS4", "BDBUS5", "BDBUS6", "BDBUS7", "BCBUS0", "BCBUS1", "BCBUS2",
            "BCBUS3", "BCBUS4", "BCBUS5", "BCBUS6", "BCBUS7", "CDBUS0", "CDBUS1", "CDBUS2", "CDBUS3", "CDBUS4", "CDBUS5",
            "CDBUS6", "CDBUS7", "DDBUS0", "DDBUS1", "DDBUS2", "DDBUS3", "DDBUS4", "DDBUS5", "DDBUS6", "DDBUS7", "DBUS0", "DBUS1",
            "DBUS2", "DBUS3", "DBUS4", "DBUS5", "DBUS6", "DBUS7", "CBUS0", "CBUS1", "CBUS2", "CBUS3", "CBUS4",
        ],
        required: &["VCCIO", "GND", "DP", "DM"],
        supplies: &[("VCCIO", "GND"), ("VCC", "GND"), ("VCORE", "GND"), ("VPHY", "GND"), ("VPLL", "GND"), ("VREGIN", "GND")],
        needs: &[
            "rails",
            "usb_id",
            "release",
            "manufacturer",
            "product",
            "max_milliamps",
            "packet",
            "fifo_bytes",
            "mpsse_channels",
            "crystal_hz",
        ],
        ..CHIP
    },
    Model { name: "Battery", roles: &["POS", "NEG"], supplies: &[("POS", "NEG")], ..PLUG },
    Model { name: "UsbHost", roles: &["VBUS", "DP", "DM", "CC", "GND"], supplies: &[("VBUS", "GND")], ..PLUG },
    Model {
        name: "Esc4in1",
        roles: &["VBAT", "GND", "M1", "M2", "M3", "M4", "CURR"],
        supplies: &[("VBAT", "GND")],
        outputs: &["CURR"],
        ..PLUG
    },
    Model { name: "CrsfReceiver", roles: &["VCC", "GND", "TX", "RX"], supplies: &[("VCC", "GND")], outputs: &["TX"], ..PLUG },
    Model { name: "GpsUblox", roles: &["VCC", "GND", "TX", "RX"], supplies: &[("VCC", "GND")], outputs: &["TX"], ..PLUG },
    Model { name: "Qmc5883l", roles: &["VCC", "GND", "SCL", "SDA"], supplies: &[("VCC", "GND")], ..PLUG },
    Model {
        name: "AnalogCamera",
        roles: &["VCC", "GND", "VIDEO", "OSD"],
        supplies: &[("VCC", "GND")],
        outputs: &["VIDEO"],
        ..PLUG
    },
    Model { name: "VtxTramp", roles: &["VCC", "GND", "VIDEO", "DATA"], supplies: &[("VCC", "GND")], ..PLUG },
];

pub fn all() -> impl Iterator<Item = &'static Model> {
    MODELS.iter().chain(crate::bus_chips::MODELS).chain(power::MODELS).chain(devices::MODELS).chain(sound::MODELS)
}

pub fn find(name: &str) -> Option<&'static Model> {
    all().find(|model| model.name == name)
}

/// "PA0" from "PA0", "`PA0_WKUP`", "PC14-OSC32_IN" or "PB2/BOOT1".
pub fn gpio_name(function: &str) -> Option<String> {
    let bytes = function.as_bytes();
    let digits = bytes.get(2..)?.iter().take_while(|b| b.is_ascii_digit()).count();
    let is_port = bytes[0].eq_ignore_ascii_case(&b'P') && matches!(bytes[1].to_ascii_uppercase(), b'A'..=b'K');
    let ends = bytes.get(2 + digits).is_none_or(|b| !b.is_ascii_alphanumeric());
    (is_port && matches!(digits, 1 | 2) && ends).then(|| function[..2 + digits].to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpio_names() {
        assert_eq!(gpio_name("PA0_WKUP").as_deref(), Some("PA0"));
        assert_eq!(gpio_name("PC14-OSC32_IN").as_deref(), Some("PC14"));
        assert_eq!(gpio_name("PH0").as_deref(), Some("PH0"));
        for other in ["PG", "P1", "PAD", "VDD", "PB1X", ""] {
            assert_eq!(gpio_name(other), None, "{other}");
        }
    }

    #[test]
    fn table_is_consistent() {
        for model in all() {
            let known = |role: &&str| model.roles.contains(role) || gpio_name(role).is_some();
            assert!(model.required.iter().all(&known), "{}", model.name);
            assert!(model.supplies.iter().all(|(plus, minus)| known(plus) && known(minus)), "{}", model.name);
            assert!(model.outputs.iter().all(known), "{}", model.name);
        }
    }
}
