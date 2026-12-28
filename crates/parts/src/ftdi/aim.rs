//! Programming tools drive fixed pads of the chip: clock and data are given, but the select line is wherever the author of
//! the tool had it. On a board that has it somewhere else such a tool fails without a hint. This says what is wrong.
use super::pads::Pads;
use board::{Ctx, Level, PinId, Severity};

/// Clock, data out and data in belong to the shifter.
const SHIFTER: usize = 3;
/// Some tools send a byte or two with nothing selected, to wake a chip up.
const PATIENCE: u32 = 4 * 8;

#[derive(Debug, Default)]
pub(super) struct Aim {
    /// Select pins of the chips on the bus, once data was sent.
    selects: Option<Vec<PinId>>,
    /// Bits in a row that no chip was selected for.
    unheard: u32,
    done: bool,
}

impl Aim {
    /// The program shifts this many bits from now on.
    pub fn shift(&mut self, ctx: &mut Ctx, pads: &Pads, bits: u32) {
        if self.done {
            return;
        }
        let selects = self.selects.get_or_insert_with(|| pads.pin(0).map_or_else(Vec::new, |clock| ctx.spi_selects(clock)));
        let outputs = || (SHIFTER..16).filter(|bit| pads.is_output(*bit));
        let is_driven = |select: &PinId| outputs().filter_map(|bit| pads.pin(bit)).any(|output| ctx.joined(output, *select));
        // no SPI bus, or the program knows this board
        if selects.is_empty() || selects.iter().any(is_driven) {
            self.done = true;
            return;
        }
        // tied low, or somebody else selects: it is heard all the same
        if selects.iter().any(|select| ctx.level(*select) == Level::Low) {
            self.unheard = 0;
            return;
        }
        self.unheard = self.unheard.saturating_add(bits);
        if self.unheard >= PATIENCE {
            self.done = true;
            let selects = std::mem::take(selects);
            report(ctx, pads, &selects, &outputs().collect::<Vec<usize>>());
        }
    }
}

fn report(ctx: &mut Ctx, pads: &Pads, selects: &[PinId], outputs: &[usize]) {
    let chip = ctx.reference();
    let list = |words: Vec<String>| match words.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    let place = |select: &PinId| {
        let label = ctx.pin_label(*select);
        match (0..16).find(|bit| pads.pin(*bit).is_some_and(|pad| ctx.joined(pad, *select))) {
            Some(bit) => format!("{label} is on {}, which the program leaves alone", pads.label(ctx, bit)),
            None => format!("{label} is not connected to {chip} at all"),
        }
    };
    let end = |bit: &usize| {
        let chips = pads.pin(*bit).map_or_else(Vec::new, |pin| ctx.chips_on(pin));
        let chips: Vec<String> = chips.into_iter().map(|pin| ctx.pin_label(pin)).collect();
        let pad = pads.label(ctx, *bit);
        if chips.is_empty() { format!("{pad}, which leads to no chip") } else { format!("{pad}, which is on {}", list(chips)) }
    };
    let wanted = selects.iter().map(place).collect::<Vec<String>>().join("; ");
    let driven = if outputs.is_empty() {
        "It drives no other pin".to_owned()
    } else {
        format!("Instead it drives {}", list(outputs.iter().map(end).collect()))
    };
    ctx.report(Severity::Error, "programmer-pins", &[&chip], || {
        format!(
            "the program on the computer sends data through {chip}, but selects no chip, so nobody listens: {wanted}. {driven}. \
             The program expects other connections than this board has, and cannot work with it"
        )
    });
}
