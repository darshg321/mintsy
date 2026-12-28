//! Who simulates which processor: a module of the library, found by the name of the part's model.
use board::{Fabric, NewProcessor, PartId, PartSpec, Processor};
use esp32s3::Esp32s3;
use ice40::Ice40;
use loader::Make;
use std::path::Path;

/// What makes a processor of this model, or why there is nothing that does.
pub fn find(model: &str) -> Result<NewProcessor, String> {
    match model {
        "ESP32S3" => return Ok(esp32s3),
        "ICE40" => return Ok(ice40),
        _ => {}
    }
    match loader::find(model)? {
        Some((_, Make::Processor(new))) => Ok(new),
        _ => Err(format!("BoardSim has no CPU for {model}")),
    }
}

fn esp32s3(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    let firmware = program.map(esp32s3::Firmware::load).transpose()?;
    Ok(Box::new(Esp32s3::new(board, part, spec, firmware.as_ref())?))
}

/// The program is what its one-time programmable memory holds; usually there is none, and it starts from a flash.
fn ice40(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    Ok(Box::new(Ice40::new(board, part, spec, program.map(crate::read).transpose()?)?))
}
