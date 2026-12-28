//! In the place of `exec`: programs of the computer are out of reach for a browser.
use super::Answer;
use crate::args::Args;
use crate::world::World;
use serde_json::Value;

const WHY: &str = "a browser cannot start programs of this computer; the installed BoardSim can";

pub fn run(_: &Args) -> Result<Value, String> {
    Err(WHY.into())
}
pub fn on_board(_: &mut World, _: &Args) -> Result<Answer, String> {
    Err(WHY.into())
}
pub fn read(_: &mut World, _: &Args) -> Result<Answer, String> {
    Err(WHY.into())
}
pub fn stop(_: &mut World, _: &Args) -> Result<Answer, String> {
    Err(WHY.into())
}
