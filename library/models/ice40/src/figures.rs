//! What one member of the family has different from the next, from its library entry.
use board::{Ns, PartSpec};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Figures {
    /// From the end of the reset until the memory is cleared (`tCR_SCK`, tMCLK).
    pub clear: Ns,
    /// Clock of the SPI master at the low, medium and high setting of the bitstream.
    pub flash_hz: [u32; 3],
    /// The power-on reset is over at these voltages of VCC, `SPI_VCC`, `VPP_2V5` and, if it counts, `VCCIO_2`.
    pub power_on: Vec<f64>,
    /// Range of the core supply.
    pub core: [f64; 2],
    /// `VPP_2V5` for the flash, the oscillators and the LED drivers.
    pub vpp_min: f64,
    /// What the core takes when nothing in it moves. What a design takes on top is in no datasheet.
    pub static_amps: f64,
    /// Absolute maximum of the core supply, and of everything else.
    pub survives: [f64; 2],
    /// The oscillators, fast and slow. They vary by ten percent from chip to chip.
    pub oscillator_hz: [u64; 2],
}

impl Figures {
    /// What an entry leaves out is as on the `UltraPlus` (FPGA-DS-02008).
    pub fn of(part: &PartSpec) -> Self {
        let list = |key: &str, typical: &[f64]| -> Vec<f64> {
            let given = part.params.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64);
            let given: Vec<f64> = given.collect();
            if given.len() >= typical.len() { given } else { typical.to_vec() }
        };
        let flash = list("flash_mhz", &[12.0, 33.0, 53.0]);
        let core = list("core_volts", &[1.14, 1.26]);
        let hertz = |key: &str, typical: f64| part.param_f64(key, typical).clamp(1.0, 1e9) as u64;
        Self {
            clear: (part.param_f64("clear_us", 1200.0).max(0.0) * 1e3) as Ns,
            flash_hz: [0, 1, 2].map(|i| (flash[i].clamp(0.001, 1000.0) * 1e6) as u32),
            power_on: list("power_on_volts", &[0.92, 1.50, 1.53]),
            core: [core[0], core[1]],
            vpp_min: part.param_f64("vpp_min", 2.3),
            static_amps: part.param_f64("static_ua", 0.0) / 1e6,
            survives: [part.param_f64("core_volts_max", 1.42), part.param_f64("io_volts_max", 3.6)],
            oscillator_hz: [hertz("hfosc_hz", 48e6), hertz("lfosc_hz", 10e3)],
        }
    }
}
