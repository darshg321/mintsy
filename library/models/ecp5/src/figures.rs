//! Numbers of the data sheet that the library entry may give. "DS" is Lattice FPGA-DS-02012, "TN" FPGA-TN-02039.
use board::{Ns, PartSpec};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Figures {
    /// From the power-on reset, or the end of PROGRAMN, until INITN goes high.
    pub clear: [Ns; 2],
    /// MCLK before the bitstream has said anything (TN section 4.6.4: 2.4 MHz).
    pub flash_hz: u32,
    /// The power-on reset is over at these voltages of VCC, VCCAUX and VCCIO8 (DS table 3.4), and back at the lower one of VCC.
    pub power_on: [f64; 3],
    pub power_off: f64,
    /// Range of the core supply and of VCCAUX (DS table 3.2).
    pub core: [f64; 2],
    pub aux: [f64; 2],
    /// Absolute maximum of VCC and of everything else (DS table 3.1).
    pub survives: [f64; 2],
}

impl Figures {
    pub fn of(part: &PartSpec) -> Self {
        fn list<const N: usize>(part: &PartSpec, key: &str, typical: [f64; N]) -> [f64; N] {
            let given = part.params.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64);
            let given: Vec<f64> = given.collect();
            std::array::from_fn(|i| given.get(i).copied().unwrap_or(typical[i]))
        }
        let time = |ms: f64| (ms.max(0.0) * 1e6) as Ns;
        let [first, again] = list(part, "clear_ms", [33.0, 1.0]);
        Self {
            clear: [time(first), time(again)],
            flash_hz: (part.param_f64("flash_mhz", 2.4).clamp(0.01, 62.0) * 1e6) as u32,
            power_on: list(part, "power_on_volts", [1.0, 2.2, 1.06]),
            power_off: part.param_f64("power_off_volts", 0.77),
            core: list(part, "core_volts", [1.045, 1.155]),
            aux: list(part, "aux_volts", [2.375, 2.625]),
            survives: [part.param_f64("core_volts_max", 1.32), part.param_f64("io_volts_max", 3.63)],
        }
    }
}
