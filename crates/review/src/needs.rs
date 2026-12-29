//! Capacitors that data sheets ask for at the pins of regulators, converters, charge pumps and processors: whether they are there, how much is
//! left of them under voltage, and how far away they are. Without its capacitor a regulator may oscillate, whatever its load does.
use crate::circuit::{Class, Role};
use crate::numbers::Numbers;
use crate::{Area, Basis, Place, Remark, Sure, Verdict, few};
use board::needs::{Asked, Has, Without, readable};
use kicad::layout::NetId;
use physics::capacitor::{Case, Dielectric, under_voltage};
use std::collections::BTreeSet;

/// Where a data sheet says "close" without a number, a capacitor farther away than this is not the one it means.
const FAR_MM: f64 = 25.0;
/// So much of its value left is what the example of a data sheet has too.
const USUAL_LEFT: f64 = 0.35;

/// More than the series resistance of any ceramic capacitor of a microfarad and more, in ohms.
const CERAMIC_OHMS: f64 = 0.05;

/// What is wrong with one of them, the worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Lack {
    Missing,
    TooFar,
    TooSmall,
    LosesTooMuch,
    TooLarge,
    /// The data sheet counts on a resistance that ceramic capacitors do not have.
    NoResistance,
}

struct Point {
    verdict: Verdict,
    lack: Lack,
    says: String,
    /// Microfarads that count, and those that are asked for.
    has: f64,
    wants: f64,
    place: Place,
}

/// What the rules about supplies have to know: no good word about a supply whose regulator may not work.
#[derive(Default)]
pub struct Held {
    /// Parts that lack something, and those of which nobody knows what they need.
    pub lacking: BTreeSet<usize>,
    pub unknown: BTreeSet<usize>,
    /// For each of `Board::asked` the part, if the board has it, and what is wrong.
    judged: Vec<Option<(usize, Option<Point>)>>,
}

/// The chip that holds a supply at its voltage: over beads, coils and shunts that stand between.
fn holder(numbers: &Numbers, net: NetId) -> Option<usize> {
    let layout = &numbers.board.layout;
    let mut net = net;
    for _ in 0..4 {
        let source = numbers.source(net)?;
        let part = layout.pads[source].part;
        if numbers.board.circuit.classes[part] == Class::Chip {
            return Some(part);
        }
        let fed = numbers.fed_through(net).as_ref()?;
        let part = layout.pads[*fed.pads.first()?].part;
        if numbers.board.circuit.classes[part] == Class::Chip {
            return Some(part);
        }
        net = fed.net;
    }
    None
}

impl Numbers<'_, '_> {
    /// Whether the regulator of a supply has what it needs. A supply from outside has none on this board.
    pub fn is_held(&self, net: NetId) -> bool {
        let held = self.held();
        holder(self, net).is_none_or(|part| !held.lacking.contains(&part) && !held.unknown.contains(&part))
    }

    /// The regulator of a supply, if it lacks something.
    pub fn lacking_at(&self, net: NetId) -> Option<usize> {
        holder(self, net).filter(|part| self.held().lacking.contains(part))
    }

    pub fn held(&self) -> &Held {
        self.shared.held.get_or_init(|| {
            let board = self.board;
            let judged = kicad::each(&board.asked, |asked| {
                let part = board.layout.parts.iter().position(|part| part.reference == asked.part)?;
                Some((part, judge(self, part, asked)))
            });
            let mut held = Held::default();
            for (asked, (part, point)) in board.asked.iter().zip(&judged).filter_map(|(asked, own)| Some((asked, own.as_ref()?)))
            {
                if point.as_ref().is_some_and(|point| point.verdict < Verdict::Minor) || asked.has() == Has::Unclear {
                    held.lacking.insert(*part);
                }
            }
            held.judged = judged;
            for net in (0..board.circuit.nets.len()).filter(|net| board.circuit.nets[*net].role == Role::Supply) {
                let Some(part) = holder(self, net) else { continue };
                let known = board.circuit.known.get(&board.layout.parts[part].reference);
                if !known.is_some_and(|known| known.params.contains_key(board::needs::PARAM)) {
                    held.unknown.insert(part);
                }
            }
            held
        })
    }
}

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    let mut points: Vec<&Point> = Vec::new();
    let mut good: Vec<Place> = Vec::new();
    for (asked, own) in board.asked.iter().zip(&numbers.held().judged) {
        let Some((part, point)) = own.as_ref().filter(|(part, _)| board.layout.parts[*part].is_fitted) else { continue };
        match point {
            Some(point) => points.push(point),
            None if asked.has() == Has::Unclear => {
                let there = few(asked.unclear.clone());
                let text = format!(
                    "whether {} has the capacitor that it needs at {}: {there} does not say how large it is",
                    asked.part, asked.net
                );
                numbers.leave_open(text);
            }
            None if asked.need.uf > 0.0 => {
                if let Some(text) = resistance(numbers, asked) {
                    numbers.leave_open(text);
                }
                good.push(place(numbers, *part, asked));
            }
            None => {}
        }
    }
    let unknown: Vec<String> = numbers.held().unknown.iter().map(|part| board.part_name(&board.layout.parts[*part])).collect();
    if !unknown.is_empty() {
        let text = format!(
            "which capacitors these need to hold their supplies, because the library has nothing about it: {}. Their data sheets say it",
            few(unknown.clone())
        );
        numbers.leave_open(text);
    }
    points.sort_by_key(|point| (point.verdict, point.lack));
    for verdict in [Verdict::Serious, Verdict::Worth, Verdict::Minor] {
        let own: Vec<&Point> = points.iter().copied().filter(|point| point.verdict == verdict).collect();
        out.extend(remark(verdict, &own));
    }
    if points.is_empty() && !good.is_empty() {
        good.dedup_by(|a, b| a.parts == b.parts);
        let title = if unknown.is_empty() {
            "The capacitors that data sheets ask for are there"
        } else {
            "The capacitors that data sheets ask for are there, at the parts that the library knows"
        };
        let why = "Regulators, converters and charge pumps need capacitors of a certain size near their pins, or they oscillate or fail. Their \
                   values under voltage and their places were compared with what the data sheets say.";
        out.push(
            Remark::new("needed-capacitors", Area::Supplies, Verdict::Fine, title, why)
                .sure(Sure::Likely, Basis::Datasheet)
                .places(good),
        );
    }
}

/// Electrolytic and tantalum capacitors have a series resistance that only their own data sheet tells.
fn resistance(numbers: &Numbers, asked: &Asked) -> Option<String> {
    let [_, most] = asked.need.ohms?;
    let layout = &numbers.board.layout;
    let is_wet = |(name, _): &(String, f64)| {
        let part = layout.parts.iter().find(|part| part.reference == *name)?;
        let text = part.footprint.to_uppercase();
        ["CP_", "ELEC", "TANTAL", "RADIAL"].iter().any(|word| text.contains(word)).then(|| name.clone())
    };
    let wet: Vec<String> = asked.there.iter().filter_map(is_wet).collect();
    (!wet.is_empty() && wet.len() == asked.there.len())
        .then(|| format!("whether {} has less than {most} Ω in series, which {} needs at {}", few(wet), asked.part, asked.net))
}

fn place(numbers: &Numbers, part: usize, asked: &Asked) -> Place {
    let layout = &numbers.board.layout;
    let pad = layout.parts[part].pad_range().find(|pad| asked.pads.contains(&layout.pads[*pad].number));
    let at = pad.map_or(layout.parts[part].at, |pad| layout.pads[pad].at);
    Place {
        parts: vec![format!("{}.{}", asked.part, asked.pads.first().map_or("", String::as_str))],
        nets: Some(asked.net.clone()).filter(|net| !net.is_empty()).into_iter().collect(),
        ..Place::at(at)
    }
}

/// A capacitor with what is left of it, as a range in microfarads, and how far it is from the pin that needs it.
struct Real {
    nominal: f64,
    low: f64,
    high: f64,
    mm: f64,
    is_ceramic: bool,
}

fn reals(numbers: &Numbers, part: usize, asked: &Asked) -> Vec<Real> {
    let (board, layout) = (numbers.board, &numbers.board.layout);
    let net = layout.nets.iter().position(|net| *net == asked.net);
    let own: Vec<usize> = layout.parts[part].pad_range().filter(|pad| asked.pads.contains(&layout.pads[*pad].number)).collect();
    // between two pins of a charge pump the voltage is not known; between a pin and the ground it is that of the net
    let volts = net.filter(|_| asked.to.is_none()).and_then(|net| board.circuit.nets[net].volts).unwrap_or(0.0);
    let real = |(name, farads): &(String, f64)| {
        let nominal = farads * 1e6;
        let Some(index) = layout.parts.iter().position(|part| part.reference == *name) else {
            // the board file does not have it: the comparison of both says so
            return Real { nominal, low: nominal, high: nominal, mm: 0.0, is_ceramic: false };
        };
        let near = |pad: &usize| {
            let straight = |own: &usize| layout.pads[*own].at.distance(layout.pads[*pad].at);
            let nearest = own.iter().min_by(|a, b| straight(a).total_cmp(&straight(b)))?;
            // areas have no length of their own, so the way is at least the straight line
            let along =
                net.filter(|net| layout.pads[*pad].net == Some(*net)).and_then(|net| numbers.lines.way(net, *nearest, *pad));
            Some(along.map_or(0.0, |way| way.length_mm).max(straight(nearest)))
        };
        let pads = layout.parts[index].pad_range().filter(|pad| layout.pads[*pad].net != numbers.ground || asked.to.is_some());
        let mm = pads.filter_map(|pad| near(&pad)).fold(f64::INFINITY, f64::min);
        // whether a ceramic one loses much follows from its body; others lose nothing
        let case = crate::making::chip(&layout.parts[index]).and_then(|size| Case::imperial(crate::making::CHIPS[size]));
        let left = case.filter(|_| *farads > 2e-9).map(|case| under_voltage(*farads, volts, Dielectric::Ferroelectric, case));
        let (low, high) = left.map_or((nominal, nominal), |left| (left.low * 1e6, left.high * 1e6));
        Real { nominal, low, high, mm: if mm.is_finite() { mm } else { 0.0 }, is_ceramic: case.is_some() }
    };
    asked.there.iter().map(real).collect()
}

fn judge(numbers: &Numbers, part: usize, asked: &Asked) -> Option<Point> {
    let need = &asked.need;
    let reach = need.mm.unwrap_or(FAR_MM);
    let all = reals(numbers, part, asked);
    let near: Vec<&Real> = all.iter().filter(|own| own.mm <= reach).collect();
    let sum = |of: &dyn Fn(&Real) -> f64| near.iter().fold(0.0, |sum, own| sum + of(own));
    let (nominal, low, high) = (sum(&|own| own.nominal), sum(&|own| own.low), sum(&|own| own.high));
    let mut counted = asked.clone();
    counted.there = vec![(String::new(), nominal * 1e-6)];
    let asks = need.without > Without::Worse;
    let (hard, soft) = if asks { (Verdict::Serious, Verdict::Worth) } else { (Verdict::Worth, Verdict::Minor) };
    let name = if asked.value.is_empty() { asked.part.clone() } else { format!("{} ({})", asked.part, asked.value) };
    let at = if asked.net.is_empty() { format!("its pin {}", asked.pads.join(", ")) } else { asked.net.clone() };
    let point = |verdict, lack, has: f64, wants: f64, says: String| {
        let place = Place { value: Some((has * 1000.0).round() / 1000.0), ..place(numbers, part, asked) };
        Some(Point { verdict, lack, says, has, wants, place })
    };
    let wants = asked.wants();
    match (asked.has(), counted.has()) {
        (Has::Unclear, _) | (_, Has::Unclear) => None,
        (Has::Nothing, _) => {
            let there = if all.is_empty() {
                "there is none".to_owned()
            } else {
                format!("there are only {}", readable(asked.microfarads()))
            };
            point(hard, Lack::Missing, asked.microfarads(), need.uf, format!("{name} at {at}: {wants}; {there}"))
        }
        (_, Has::Nothing) => {
            // where most of what there is stands
            let most = all.iter().filter(|own| own.mm > reach).max_by(|a, b| a.nominal.total_cmp(&b.nominal));
            let (size, away) = most.map_or((0.0, 0.0), |own| (own.nominal, own.mm));
            let limit =
                if need.close.is_some() { "close to the pin".to_owned() } else { format!("looked for within {reach:.0} mm") };
            let says = format!(
                "{name} at {at}: {wants}, {limit}; {} there, and the {} are {away:.0} mm of copper away",
                readable(nominal),
                readable(size)
            );
            // many sheets do not say a word about where it has to be
            let verdict = if need.mm.is_some() || need.close.is_some() { soft } else { Verdict::Minor };
            point(verdict, Lack::TooFar, nominal, need.uf, says)
        }
        (_, Has::Less) => {
            let verdict = if need.smaller { Verdict::Minor } else { soft };
            point(verdict, Lack::TooSmall, nominal, need.uf, format!("{name} at {at}: {wants}; there are {}", readable(nominal)))
        }
        // more than allowed even after what the voltage takes
        (Has::TooMuch, _) | (_, Has::TooMuch) if need.uf_max.is_some_and(|most| low > most) => {
            let most = need.uf_max.unwrap_or_default();
            let says = format!("{name} at {at}: at most {}; there are {}", readable(most), readable(nominal));
            point(soft, Lack::TooLarge, nominal, most, says)
        }
        _ => {
            let least = need.ohms.map_or(0.0, |[least, _]| least);
            if least > CERAMIC_OHMS && !near.is_empty() && near.iter().all(|own| own.is_ceramic) {
                let says = format!(
                    "{name} at {at}: at least {least} Ω in series with its capacitor; ceramic ones have some thousandths"
                );
                return point(Verdict::Minor, Lack::NoResistance, nominal, need.uf, says);
            }
            let left = need.left_uf.filter(|left| high < *left);
            let much = (left.is_none() && need.uf > 0.0 && high < need.uf * USUAL_LEFT).then_some(need.uf);
            let wants = left.or(much)?;
            let verdict = if left.is_some() { soft } else { Verdict::Minor };
            let says = format!(
                "{name} at {at}: {} under voltage; of {} at most {} are left",
                readable(wants),
                readable(nominal),
                readable(high)
            );
            point(verdict, Lack::LosesTooMuch, high, wants, says)
        }
    }
}

fn remark(verdict: Verdict, points: &[&Point]) -> Option<Remark> {
    let first = points.first()?;
    let same = points.iter().all(|point| point.lack == first.lack);
    let title = match first.lack {
        _ if !same => "Capacitors that data sheets ask for are missing, too small or too far away",
        Lack::Missing => "Capacitors that data sheets ask for are missing",
        Lack::TooFar => "Capacitors that data sheets ask for are too far away",
        Lack::TooSmall => "Capacitors are smaller than data sheets ask for",
        Lack::LosesTooMuch => "Capacitors that data sheets ask for lose too much at their voltage",
        Lack::TooLarge => "Capacitors are larger than data sheets allow",
        Lack::NoResistance => "Ceramic capacitors where data sheets count on some resistance",
    };
    let list = few(points.iter().map(|point| point.says.clone()).collect());
    let why = match verdict {
        Verdict::Minor => format!("It works as a rule, but not with the figures of the data sheet. {list}."),
        _ => format!(
            "A regulator holds its output by a loop that counts on its capacitors: without them it can oscillate or drop out. {list}."
        ),
    };
    let how = "Place what the data sheet asks for beside the pin, with short, wide copper to it and to the ground.";
    let how = match first.lack {
        Lack::TooLarge => "Take less, or a part that allows it.",
        Lack::NoResistance => {
            "Take a tantalum capacitor or a small resistor in series there, or a regulator made for ceramic ones."
        }
        _ => how,
    };
    Some(
        Remark::new("needed-capacitors", Area::Supplies, verdict, format!("{title}: {}", points.len()), why)
            .found("there", first.has, "µF")
            .counts(if first.lack == Lack::TooLarge { "allowed" } else { "asked for" }, first.wants, "µF")
            .improve(how)
            .sure(Sure::Likely, Basis::Datasheet)
            .source("the data sheets of these parts; page and words stand in the library")
            .places(points.iter().map(|point| point.place.clone()).collect()),
    )
}
