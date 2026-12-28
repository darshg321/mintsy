//! Microphones, audio converters, amplifiers and speakers.
use super::{CHIP, Model};

pub(super) const MODELS: &[Model] = &[
    Model {
        name: "I2sDac",
        roles: &[
            "AVDD", "DVDD", "CPVDD", "AGND", "DGND", "CPGND", "BCK", "LRCK", "DIN", "SCK", "FMT", "FLT", "DEMP", "XSMT", "OUTL",
            "OUTR", "LDOO", "VNEG", "CAPP", "CAPM", "NC",
        ],
        required: &["AVDD", "AGND", "BCK", "LRCK", "DIN", "OUTL", "OUTR"],
        supplies: &[("AVDD", "AGND"), ("DVDD", "DGND"), ("CPVDD", "CPGND")],
        outputs: &["OUTL", "OUTR"],
        needs: &["supply", "supply_max", "full_scale_volts", "output_ohms", "sample_rate", "slots"],
        ..CHIP
    },
    Model {
        name: "I2sAmp",
        roles: &["VDD", "GND", "BCLK", "LRCLK", "DIN", "SD_MODE", "GAIN_SLOT", "OUTP", "OUTN", "NC", "EP"],
        required: &["VDD", "GND", "BCLK", "LRCLK", "DIN", "OUTP", "OUTN"],
        supplies: &[("VDD", "GND")],
        outputs: &["OUTP", "OUTN"],
        needs: &[
            "supply",
            "supply_max",
            "sample_rates",
            "slots",
            "reference_dbv",
            "gains",
            "gain_ohms",
            "mode_volts",
            "mode_pull_down",
            "rds_on",
        ],
        ..CHIP
    },
    Model {
        name: "SpeakerAmp",
        roles: &[
            "VDD", "PVDD", "GND", "PGND", "1IN+", "1IN-", "1OUT+", "1OUT-", "2IN+", "2IN-", "2OUT+", "2OUT-", "SHDN", "MUTE",
            "VREF", "NC", "EP",
        ],
        required: &["VDD", "GND", "1IN+", "1OUT+", "1OUT-"],
        supplies: &[("VDD", "GND"), ("PVDD", "PGND")],
        outputs: &["1OUT+", "1OUT-", "2OUT+", "2OUT-"],
        needs: &["supply", "supply_max", "input_volts", "gain", "input_ohms", "rest_share", "rds_on", "start_us"],
        ..CHIP
    },
    Model {
        name: "PdmMic",
        roles: &["VDD", "GND", "CLK", "DATA", "LR", "NC"],
        required: &["VDD", "GND", "CLK", "DATA"],
        supplies: &[("VDD", "GND")],
        outputs: &["DATA"],
        needs: &["supply", "supply_max", "input_levels", "clock_hz", "sleep_hz", "sensitivity_dbfs", "snr_db", "wake_us"],
        ..CHIP
    },
    Model {
        name: "I2sMic",
        roles: &["VDD", "GND", "SCK", "WS", "SD", "LR", "NC"],
        required: &["VDD", "GND", "SCK", "WS", "SD"],
        supplies: &[("VDD", "GND")],
        needs: &["supply", "supply_max", "input_levels", "sample_rate", "bits", "sensitivity_dbfs", "snr_db", "wake_us"],
        ..CHIP
    },
    Model { name: "Speaker", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
];
