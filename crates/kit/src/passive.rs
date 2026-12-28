//! Pads that are one piece of metal.
use board::{Ctx, PinId};

/// Pads or wires with the same role are one piece of metal inside the part, for current and for signals. Joins their nets
/// and returns the first one that is connected. Call in `Part::start`.
pub fn join_pads(ctx: &mut Ctx, name: &str) -> Option<PinId> {
    let first = ctx.soldered_pin(name).filter(|p| ctx.is_soldered(*p))?;
    let net = ctx.net_name(first);
    for pad in ctx.pins_named(name) {
        if ctx.is_soldered(pad) && ctx.net_name(pad) != net {
            let joint = ctx.branch(first, pad);
            ctx.close_branch(joint, 0.001, 0.0);
            ctx.join(first, pad);
        }
    }
    Some(first)
}
