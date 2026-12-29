//! Fast signals: pairs, long lines, and whether their impedance and length matter at the edges that they have.
use crate::circuit::{Class, Role, plain};
use crate::numbers::Numbers;
use crate::{Area, Basis, Place, Remark, Sure, Verdict};
use kicad::layout::NetId;
use physics::Unit;
use physics::way::Way;
use physics::wiring::{Pin, Wiring};

/// Part of an edge that may come back before a receiver has less margin than its maker counts on.
const REFLECTED: f64 = 0.1;
const SURELY: f64 = 1.3;
/// Difference in arrival, as part of the edge, from which a pair works as two single lines for a while.
const APART: f64 = 0.2;
/// Swing, and the levels between which a 3.3 V input may decide (JESD8C: 0.8 and 2.0 V).
pub const SWING: f64 = 3.3;
const LEVELS: (f64, f64) = (0.8, 2.0);
/// Output resistance of a usual pin at full strength, and what an input adds.
pub const DRIVER: f64 = 30.0;
pub const INPUT: f64 = 4e-12;

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    let pairs = pairs(numbers);
    let mut own: Vec<Remark> = pairs.iter().filter_map(|pair| impedance(numbers, pair)).collect();
    own.extend(pairs.iter().map(|pair| skew(numbers, pair)));
    out.extend(together(own));
    clocks(numbers, out);
}

/// Boards with many pairs get one remark for all that are alike: the worst speaks, the others are places of it.
fn together(mut remarks: Vec<Remark>) -> Vec<Remark> {
    let number = |remark: &Remark| remark.found.as_ref().map_or(0.0, |own| own.value);
    remarks.sort_by(|a, b| (a.rule, a.verdict).cmp(&(b.rule, b.verdict)).then(number(b).total_cmp(&number(a))));
    let mut all: Vec<Remark> = Vec::new();
    for remark in remarks {
        // pairs of another kind may lie between them
        let is_like = |own: &&mut Remark| (own.rule, own.verdict, &own.source) == (remark.rule, remark.verdict, &remark.source);
        match all.iter_mut().find(is_like) {
            Some(worst) => {
                worst.count += remark.count;
                worst.places.extend(remark.places);
                worst.places.truncate(crate::PLACES);
            }
            None => all.push(remark),
        }
    }
    for own in all.iter_mut().filter(|own| own.count > 1) {
        own.title = format!("{}, the worst of {} pairs", own.title, own.count);
    }
    all
}

/// What a pair is asked to be.
struct Kind {
    name: &'static str,
    ohms: f64,
    /// Time from 0 to 100 % of its fastest edge, in seconds.
    edge: f64,
    source: &'static str,
    /// Nothing says what it is for.
    is_guess: bool,
}

impl Kind {
    /// A guess stops nobody from ordering.
    fn worst(&self) -> Verdict {
        if self.is_guess { Verdict::Minor } else { Verdict::Worth }
    }
}

pub struct Pair {
    pub nets: [NetId; 2],
    kind: Kind,
    /// Of the contacts that differ most.
    ways: [Way; 2],
    /// By how many millimetres the lines differ with the plug the other way round, for a socket that has the pair twice.
    turned: Option<f64>,
}

/// What the other line of a pair may be called: "D+" goes with "D-", "DP" with "DM" or "DN", and the like.
fn partners(name: &str) -> impl Iterator<Item = String> {
    let ends = [("+", "-"), ("DP", "DM"), ("D_P", "D_M"), ("P", "N")];
    ends.into_iter().filter_map(move |(end, other)| Some(format!("{}{other}", name.strip_suffix(end)?)))
}

fn kind(numbers: &Numbers, net: NetId) -> Kind {
    let board = numbers.board;
    let name = plain(&board.layout.nets[net]).to_uppercase();
    let parts = || board.circuit.nets[net].pads.iter().map(|pad| board.layout.part_of(&board.layout.pads[*pad]));
    let words: Vec<&str> = parts().flat_map(|part| [part.value.as_str(), part.description.as_str()]).collect();
    let words = words.join(" ").to_uppercase();
    let is = |list: &[&str]| list.iter().any(|word| name.contains(word));
    if is(&["TMDS", "HDMI", "DVI"]) {
        return Kind {
            name: "HDMI",
            ohms: 100.0,
            edge: 150e-12,
            source: "HDMI 1.4, 4.2: 100 ohm, edges from 75 ps on",
            is_guess: false,
        };
    }
    if is(&["PCIE", "PER", "PET", "SSTX", "SSRX", "SATA", "SERDES"]) {
        return Kind {
            name: "gigabit",
            ohms: 90.0,
            edge: 80e-12,
            source: "USB 3.2 and PCI Express: 85 to 100 ohm",
            is_guess: false,
        };
    }
    let usb = is(&["USB", "D+", "D-", "DP", "DM"]) || parts().any(|part| part.footprint.to_uppercase().contains("USB"));
    if usb {
        let is_high =
            ["HIGH-SPEED", "HIGH SPEED", "480", "FT2232H", "FT232H", "FT4232H", "USB33", "USB25", "CY7C68", "FE1.1", "USB2514"]
                .iter()
                .any(|word| words.contains(word));
        return if is_high {
            Kind {
                name: "USB high speed",
                ohms: 90.0,
                edge: 500e-12,
                source: "USB 2.0, 7.1: 90 ohm; edges of 500 ps and more at 480 Mbit/s",
                is_guess: false,
            }
        } else {
            Kind {
                name: "USB full speed",
                ohms: 90.0,
                edge: 4e-9,
                source: "USB 2.0, 7.1: 90 ohm; edges of 4 to 20 ns at 12 Mbit/s",
                is_guess: false,
            }
        };
    }
    if is(&["CAN", "485", "422"]) {
        return Kind { name: "bus", ohms: 120.0, edge: 25e-9, source: "ISO 11898-2 and TIA-485: 120 ohm", is_guess: false };
    }
    if is(&["ETH", "MDI", "TX", "RX", "TD", "RD"]) {
        return Kind {
            name: "Ethernet",
            ohms: 100.0,
            edge: 3e-9,
            source: "IEEE 802.3, 100BASE-TX: 100 ohm, edges of 3 to 5 ns",
            is_guess: false,
        };
    }
    Kind { name: "pair", ohms: 100.0, edge: 300e-12, source: "taken as LVDS: 100 ohm, edges of 0.3 ns (TIA-644)", is_guess: true }
}

fn pairs(numbers: &Numbers) -> Vec<Pair> {
    let layout = &numbers.board.layout;
    let mut found = Vec::new();
    for (id, name) in layout.nets.iter().enumerate() {
        let other = partners(name).find_map(|other| layout.nets.iter().position(|own| *own == other));
        let Some(other) = other.filter(|_| numbers.board.circuit.nets[id].role == Role::Signal) else { continue };
        // each contact of one line with the contact of the other that carries the pair with it
        let ways = together_at(numbers, id, other);
        // two names that look alike and never run beside each other are no pair
        let skews = ways.into_iter().map(|ways| (numbers.lines.skew(&ways[0], &ways[1]), ways));
        let mut skews: Vec<_> =
            skews.filter(|(own, ways)| own.coupled_mm > 0.3 * ways[0].length_mm.min(ways[1].length_mm)).collect();
        skews.sort_by(|a, b| b.0.length_mm.abs().total_cmp(&a.0.length_mm.abs()));
        let turned = skews.get(1).map(|(own, _)| own.length_mm.abs());
        if let Some((_, ways)) = skews.into_iter().next() {
            found.push(Pair { nets: [id, other], kind: kind(numbers, id), ways, turned });
        }
    }
    found
}

/// The ways of both lines from part to part. A USB-C socket has the pair twice, one for each way round of the plug: A6 goes with A7 and B6
/// with B7, though A6 is as near to B7.
fn together_at(numbers: &Numbers, net: NetId, other: NetId) -> Vec<[Way; 2]> {
    let layout = &numbers.board.layout;
    let Some((one, two)) = farthest(numbers, net) else { return Vec::new() };
    let row = |pad: usize| layout.pads[pad].number.chars().take_while(char::is_ascii_alphabetic).collect::<String>();
    let contacts = |part: usize, net: NetId| -> Vec<usize> {
        numbers.board.circuit.nets[net].pads.iter().copied().filter(|pad| layout.pads[*pad].part == part).collect()
    };
    let beside = |pad: usize| {
        let far = |own: &usize| (row(*own) != row(pad), layout.pads[*own].at.distance(layout.pads[pad].at));
        let others = contacts(layout.pads[pad].part, other).into_iter();
        others.min_by(|a, b| far(a).0.cmp(&far(b).0).then(far(a).1.total_cmp(&far(b).1)))
    };
    let mut ways = Vec::new();
    for from in contacts(layout.pads[one].part, net) {
        for to in contacts(layout.pads[two].part, net) {
            let own = numbers.lines.way(net, from, to);
            let theirs = beside(from).zip(beside(to)).and_then(|(from, to)| numbers.lines.way(other, from, to));
            ways.extend(own.zip(theirs).map(|(a, b)| [a, b]));
        }
    }
    ways
}

/// The two pads of a net that are farthest apart, of the parts that send or receive.
fn farthest(numbers: &Numbers, net: NetId) -> Option<(usize, usize)> {
    let layout = &numbers.board.layout;
    let pads: Vec<usize> = numbers.board.circuit.nets[net]
        .pads
        .iter()
        .copied()
        .filter(|pad| !matches!(numbers.class(*pad), Class::Protector | Class::TestPoint | Class::Capacitor))
        .collect();
    let far = |one: usize, other: usize| layout.pads[one].at.distance(layout.pads[other].at);
    let ends = pads.iter().flat_map(|one| pads.iter().map(move |other| (*one, *other))).filter(|(one, other)| one < other);
    ends.max_by(|a, b| far(a.0, a.1).total_cmp(&far(b.0, b.1)))
}

/// The way between them.
fn longest(numbers: &Numbers, net: NetId) -> Option<Way> {
    let (one, other) = farthest(numbers, net)?;
    numbers.lines.way(net, one, other)
}

fn place(numbers: &Numbers, pair: &Pair) -> Place {
    let layout = &numbers.board.layout;
    let at =
        numbers.board.circuit.nets[pair.nets[0]].pads.first().map_or(kicad::layout::Point::default(), |pad| layout.pads[*pad].at);
    Place { nets: pair.nets.iter().map(|net| layout.nets[*net].clone()).collect(), ..Place::at(at) }
}

fn shared_name(numbers: &Numbers, pair: &Pair) -> String {
    plain(&numbers.board.layout.nets[pair.nets[0]]).to_owned()
}

fn impedance(numbers: &Numbers, pair: &Pair) -> Option<Remark> {
    let way = &pair.ways[0];
    // reflections of all pieces, each as long as it lasts against the edge
    let (mut weighted, mut delay, mut back) = (0.0, 0.0, 0.0_f64);
    // of neighbouring pieces that are off to the same side, and the largest one of them
    let (mut run, mut most) = (0.0_f64, 0.0_f64);
    for part in &way.parts {
        let physics::copper::Kind::Track(track) = part.kind else { continue };
        let Some(around) = &part.around else { continue };
        let coupled = numbers.lines.pair(track, around, pair.nets[1]).map(|own| own.differential.value);
        // apart from each other both lines count for themselves
        let ohms = coupled.or_else(|| numbers.lines.of(track, around).map(|own| 2.0 * own.z0.value));
        let Some(ohms) = ohms else { continue };
        weighted += ohms * part.delay.value;
        delay += part.delay.value;
        let miss = (ohms - pair.kind.ohms) / (ohms + pair.kind.ohms);
        if miss * run < 0.0 {
            (run, most) = (0.0, 0.0);
        }
        run += miss * part.delay.value;
        most = most.max(miss.abs());
        back = back.max((2.0 * run.abs() / pair.kind.edge).min(most));
    }
    if delay <= 0.0 {
        return None;
    }
    let ohms = weighted / delay;
    let (name, wanted) = (shared_name(numbers, pair), pair.kind.ohms);
    let off = (ohms - wanted).abs() / wanted;
    let (verdict, title) = if back > REFLECTED {
        // the edge is a figure of the standard and the copper is known to some percent: a little more than the room is no fault yet
        let verdict = if back > SURELY * REFLECTED { pair.kind.worst() } else { Verdict::Minor };
        (verdict, format!("Pair {name} is {ohms:.0} ohm instead of {wanted:.0}"))
    } else if off > 0.15 {
        (Verdict::NotHere, format!("Pair {name} is {ohms:.0} ohm instead of {wanted:.0}"))
    } else {
        (Verdict::Fine, format!("Pair {name} has its impedance ({ohms:.0} ohm)"))
    };
    let why = format!(
        "It is {:.0} mm long, which is {} against edges of {} ({}), so {:.1} % of an edge comes back.",
        way.length_mm,
        physics::readable(delay, Unit::Second),
        physics::readable(pair.kind.edge, Unit::Second),
        pair.kind.name,
        back * 100.0
    );
    let mut remark = Remark::new("pair-impedance", Area::Signals, verdict, title, why)
        .found("reflected of an edge", (back * 1000.0).round() / 10.0, "%")
        .counts("a receiver has room for", REFLECTED * 100.0, "%")
        .sure(Sure::Likely, Basis::Computed)
        .source(pair.kind.source)
        .places(vec![place(numbers, pair)]);
    if verdict <= Verdict::Minor {
        remark = remark.improve("Change width and gap to fit the layers of the maker, and keep ground without gaps below.");
    }
    Some(remark)
}

fn skew(numbers: &Numbers, pair: &Pair) -> Remark {
    let skew = numbers.lines.skew(&pair.ways[0], &pair.ways[1]);
    let (late, longer) = (skew.delay.value.abs(), skew.length_mm.abs());
    let share = late / pair.kind.edge;
    let name = shared_name(numbers, pair);
    let verdict = if share > APART {
        pair.kind.worst()
    } else if longer > 0.5 {
        Verdict::NotHere
    } else {
        Verdict::Fine
    };
    let title = if verdict == Verdict::Fine {
        format!("The lines of pair {name} are equally long")
    } else {
        format!("The lines of pair {name} differ by {longer:.1} mm")
    };
    let turned = pair.turned.filter(|turned| longer - turned > 0.5);
    let turned = turned.map_or_else(String::new, |mm| format!(" With the plug the other way round they differ by {mm:.1} mm."));
    let why = format!(
        "One arrives {} later, {:.1} % of an edge of {} ({}).{turned}",
        physics::readable(late, Unit::Second),
        share * 100.0,
        physics::readable(pair.kind.edge, Unit::Second),
        pair.kind.name
    );
    let mut remark = Remark::new("pair-length", Area::Signals, verdict, title, why)
        .found("later, as part of the edge", (share * 1000.0).round() / 10.0, "%")
        .counts("matters from", APART * 100.0, "%")
        .sure(Sure::Likely, Basis::Computed)
        .source(pair.kind.source)
        .places(vec![place(numbers, pair)]);
    if verdict <= Verdict::Minor {
        remark = remark.improve("Add the missing length to the shorter line, near the end where they differ.");
    }
    remark
}

/// Words in the names of clock lines and pins.
const WORDS: [&str; 8] = ["CLK", "SCK", "SCLK", "MCLK", "BCLK", "XCLK", "PCLK", "SCKL"];

/// Whether a line carries a clock: each edge counts there, so ringing can count twice.
pub fn is_clock(numbers: &Numbers, net: NetId) -> bool {
    let board = numbers.board;
    let name = &board.layout.nets[net];
    if board.run.as_ref().is_some_and(|run| run.clocks.contains_key(name)) {
        return true;
    }
    let has = |text: &str| {
        let text = text.to_uppercase();
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| WORDS.iter().any(|clock| word.ends_with(clock) || word.starts_with(clock)))
    };
    // one end may have a name for another use of the pin; a latch pulse is no clock
    let ends = board.circuit.nets[net].pads.iter().filter(|pad| has(&board.layout.pads[**pad].function)).count();
    has(plain(name)) || ends > 1 && !plain(name).to_uppercase().contains("LATCH")
}

/// Clocks that only run while somebody has a debugger connected.
pub fn is_debug(numbers: &Numbers, net: NetId) -> bool {
    let name = plain(&numbers.board.layout.nets[net]).to_uppercase();
    ["SWCLK", "SWDCLK", "TCK", "JTCK"].iter().any(|word| name.contains(word))
}

/// Clock lines as circuits: do they ring so much that a receiver sees an edge twice?
fn clocks(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    let is_active = |pad: &usize| numbers.class(*pad).is_chip();
    let nets: Vec<NetId> = (0..board.circuit.nets.len())
        .filter(|net| board.circuit.nets[*net].role == Role::Signal && is_clock(numbers, *net))
        .filter(|net| board.circuit.nets[*net].pads.iter().filter(|pad| is_active(pad)).count() > 1)
        // crystals are no lines with edges
        .filter(|net| !board.circuit.nets[*net].pads.iter().any(|pad| numbers.class(*pad) == Class::Crystal))
        .collect();
    if nets.is_empty() {
        return;
    }
    let pins = nets.iter().flat_map(|net| &board.circuit.nets[*net].pads).map(|pad| Pin { pad: *pad, farad: INPUT, ohms: None });
    let pins: Vec<Pin> = pins.collect();
    let wiring = Wiring::new(numbers.lines, &nets, &pins, &[]);
    let mut doubled: Vec<Place> = Vec::new();
    let mut highest = (0.0_f64, None);
    let mut longest_mm = 0.0_f64;
    for net in &nets {
        let pads = &board.circuit.nets[*net].pads;
        let sends = |pad: &&usize| matches!(board.layout.pads[**pad].pin_type.as_str(), "output" | "tri_state");
        let driver = pads.iter().find(sends).or_else(|| pads.iter().find(|pad| numbers.class(**pad) == Class::Processor));
        let Some(driver) = driver.or_else(|| pads.iter().find(|pad| is_active(pad))) else { continue };
        let Some(answer) = wiring.answer(*driver, DRIVER, numbers.edge(*net), &[]) else { continue };
        longest_mm = longest_mm.max(longest(numbers, *net).map_or(0.0, |way| way.length_mm));
        for pad in pads.iter().filter(|pad| *pad != driver && is_active(pad)) {
            let Some(seen) = answer.crossings(*pad, 0.0, SWING, LEVELS.0, LEVELS.1) else { continue };
            let own = &board.layout.pads[*pad];
            let place =
                Place { nets: vec![board.layout.nets[*net].clone()], parts: vec![board.pad_name(own)], ..Place::at(own.at) };
            if seen.highest > highest.0 {
                highest = (seen.highest, Some(place.clone()));
            }
            if seen.count > 1 {
                doubled.push(place);
            }
        }
    }
    let Some(spot) = highest.1 else { return };
    let over = (highest.0 / SWING - 1.0).max(0.0) * 100.0;
    let edge = physics::readable(crate::folklore::FAST_EDGE, Unit::Second);
    let remark = if doubled.is_empty() {
        let why = format!(
            "None of the {} clock lines (up to {longest_mm:.0} mm) needs 50 ohm or a resistor in series: with a strong pin and edges of {edge} the \
             worst one overshoots by {over:.0} %, and no input sees an edge twice. Other lines have time to settle before they are read.",
            nets.len()
        );
        Remark::new("line-impedance", Area::Signals, Verdict::NotHere, "Lines without a set impedance or termination", why)
            .places(vec![spot])
    } else {
        let why = format!(
            "With a strong pin and edges of {edge} the line rings back through the threshold, so the receiver can count one edge twice; the \
             worst overshoots by {over:.0} %."
        );
        let title = format!("Clock inputs that can see an edge twice: {}", doubled.len());
        Remark::new("line-impedance", Area::Signals, Verdict::Worth, title, why)
            .improve("Set the pin to a lower drive strength, or put 22 to 47 ohm in series right at the pin that sends.")
            .places(doubled)
    };
    out.push(
        remark
            .found("overshoot at the worst input", over.round(), "%")
            .sure(Sure::Rough, Basis::Computed)
            .source("the drawn copper as lines; a pin of 30 ohm, inputs of 4 pF, thresholds of 0.8 and 2.0 V (JESD8C)"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_other_line_of_a_pair() {
        for (one, other) in
            [("D+", "D-"), ("USB_DP", "USB_DM"), ("USB_DP", "USB_DN"), ("D_P", "D_N"), ("D_P", "D_M"), ("CK.P", "CK.N")]
        {
            assert!(partners(one).any(|name| name == other), "{one} {other}");
        }
        assert_eq!(partners("RESET").count(), 0);
    }

    #[test]
    fn pairs_of_one_kind_are_told_together() {
        let pair = |found: f64, source: &str| {
            let remark = Remark::new("pair-length", Area::Signals, Verdict::NotHere, format!("{found}"), "").source(source);
            remark.found("", found, "%").places(vec![Place::default()])
        };
        let all = together(vec![pair(1.0, "USB"), pair(2.0, "HDMI"), pair(3.0, "USB")]);
        let told: Vec<_> = all.iter().map(|own| (own.title.as_str(), own.count)).collect();
        assert_eq!(told, [("3, the worst of 2 pairs", 2), ("2", 1)]);
    }
}
