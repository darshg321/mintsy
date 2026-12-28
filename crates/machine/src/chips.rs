//! Who simulates which processor: a module of the library, found by the name of the part's model.
use board::{Fabric, NewProcessor, PartId, PartSpec, Processor};
use ice40::Ice40;
use loader::Make;
use std::path::Path;

/// What makes a processor of this model, or why there is nothing that does.
pub fn find(model: &str) -> Result<NewProcessor, String> {
    if model == "ICE40" {
        return Ok(ice40);
    }
    match loader::find(model)? {
        Some((_, Make::Processor(new))) => Ok(new),
        _ => Err(format!("BoardSim has no CPU for {model}")),
    }
}

/// The program is what its one-time programmable memory holds; usually there is none, and it starts from a flash.
fn ice40(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    Ok(Box::new(Ice40::new(board, part, spec, program.map(crate::read).transpose()?)?))
}
