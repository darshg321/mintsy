//! What is there or not: a contact, a battery on its wires, a coil that somebody can unplug.
use board::{Branch, Ctx};

/// Brings a branch in line with `closed`: with this resistance, and with a voltage in it if it is a source. Nothing happens without one, because
/// one of its ends is not connected.
pub fn set(ctx: &mut Ctx, branch: Option<Branch>, closed: bool, ohms: f64, volts: f64) {
    match branch {
        Some(branch) if closed => ctx.close_branch(branch, ohms, volts),
        Some(branch) => ctx.open_branch(branch),
        None => {}
    }
}
