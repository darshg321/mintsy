//! Which crate simulates which processor. The names are those of the models with `processor: true` in the library.
use board::{Fabric, PartId, PartSpec, Processor};
use esp32s3::Esp32s3;
use ice40::Ice40;
use std::path::Path;
use stm32f4::{Firmware, Stm32f4};

/// The processor of a part, with the program that goes into its own memory. The netlist entry of the part tells its variant. `None` when nobody simulates it.
pub fn start(
    spec: &PartSpec,
    board: &mut Box<Fabric>,
    part: PartId,
    program: Option<&Path>,
) -> Result<Option<Box<dyn Processor>>, String> {
    Ok(Some(match spec.model.as_str() {
        "STM32F405" => {
            let firmware = program.map(Firmware::load).transpose()?;
            Box::new(Stm32f4::new(board, part, firmware.as_ref())?)
        }
        "ESP32S3" => {
            let firmware = program.map(esp32s3::Firmware::load).transpose()?;
            Box::new(Esp32s3::new(board, part, spec, firmware.as_ref())?)
        }
        // the program is what its one-time programmable memory holds; usually there is none, and it starts from a flash
        "ICE40" => Box::new(Ice40::new(board, part, spec, program.map(crate::read).transpose()?)?),
        _ => return Ok(None),
    }))
}
