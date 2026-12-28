//! Stepper drivers: steps come in on a pin, currents through two coils go out.
mod heat;
mod output;
mod registers;
mod stage;
mod step_dir;
mod tmc;
mod uart;

use board::Model;
use step_dir::StepDriver;
use tmc::Tmc22xx;

/// Pins as in table 2.2, with MS1 and MS2 for `MS1_AD0` and `MS2_AD1`.
pub const TMC22XX: Model = Model {
    name: "TMC22xx",
    roles: &[
        "VS", "VCC_IO", "GND", "STEP", "DIR", "ENN", "MS1", "MS2", "PDN_UART", "SPREAD", "STDBY", "VREF", "DIAG", "INDEX", "CLK",
        "5VOUT", "CPO", "CPI", "VCP", "OA1", "OA2", "OB1", "OB2", "BRA", "BRB", "NC",
    ],
    required: &["VS", "OA1", "OA2", "OB1", "OB2"],
    supplies: &[("VS", "GND"), ("VCC_IO", "GND")],
    outputs: &["DIAG", "INDEX"],
    needs: &[
        "motor_volts",
        "motor_volts_abs",
        "amps_peak",
        "rds_on_low",
        "rds_on_high",
        "loss_ohms",
        "kelvin_per_watt",
        "microsteps",
        "version",
    ],
    ..Model::CHIP
};

/// Drivers without registers: pins choose the microsteps, and a voltage the current. `VM` stands for all pins of the motor supply, `VDD`
/// for the logic supply if there is one, and the coils are `OUT1A` to `OUT1B` and `OUT2A` to `OUT2B`.
pub const STEP_DRIVER: Model = Model {
    name: "StepDriver",
    roles: &[
        "VM", "VDD", "GND", "STEP", "DIR", "ENABLE", "MS1", "MS2", "MS3", "RESET", "SLEEP", "VREF", "VREF2", "SENSE1", "SENSE2",
        "OUT1A", "OUT1B", "OUT2A", "OUT2B", "FAULT", "HOME", "DECAY", "ROSC", "VREG", "VCP", "CP1", "CP2", "NC",
    ],
    required: &["VM", "GND", "OUT1A", "OUT1B", "OUT2A", "OUT2B"],
    supplies: &[("VM", "GND")],
    needs: &[
        "motor_volts",
        "motor_volts_abs",
        "amps_peak",
        "rds_on_low",
        "rds_on_high",
        "loss_ohms",
        "kelvin_per_watt",
        "microsteps",
        "reference_gain",
    ],
    ..Model::CHIP
};

board::module! { parts: {
    &TMC22XX => |spec| Some(Box::new(Tmc22xx::new(spec))),
    &STEP_DRIVER => |spec| Some(Box::new(StepDriver::new(spec))),
} }
