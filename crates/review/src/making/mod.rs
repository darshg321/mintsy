//! Can this maker make the board, and what does it cost extra?
mod assembly;
mod copper;
mod holes;
mod mask;
mod parts;
mod rules;
mod whole;

pub use parts::{CHIPS, chip, place};

use crate::maker::{Case, Limit, Of, Standing};
use crate::{Area, Board, Maker, Place, Remark, Verdict};

pub fn look(board: &Board, maker: &Maker, out: &mut Vec<Remark>) {
    let mut check = Check { board, maker, out };
    whole::look(&mut check);
    copper::look(&mut check);
    holes::look(&mut check);
    mask::look(&mut check);
    assembly::look(&mut check);
    // last, because it compares with what the others have found
    rules::look(&mut check);
}

/// The checks of one board against one maker, and what they have found so far.
struct Check<'a> {
    board: &'a Board,
    maker: &'a Maker,
    out: &'a mut Vec<Remark>,
}

/// One place where something was measured.
struct Sample {
    value: f64,
    place: Place,
    case: Case,
    /// Both sides belong to one part, or the part is made to sit there: its maker has chosen the distance, and boards with it are
    /// made. Then nothing worse than a risk is said about it.
    is_given: bool,
}

impl Sample {
    fn new(value: f64, place: Place, case: Case) -> Self {
        Self { value, place, case, is_given: false }
    }
}

/// How to speak of what a maker limits.
struct Words {
    rule: &'static str,
    /// "tracks"
    many: &'static str,
    /// "narrowest track"
    extreme: &'static str,
    /// "narrower than"
    beyond: &'static str,
    unit: &'static str,
    /// What to do about it.
    improve: &'static str,
}

fn words(of: Of) -> Words {
    let mm = |rule, many, extreme, beyond, improve| Words { rule, many, extreme, beyond, unit: "mm", improve };
    match of {
        Of::Layers => Words {
            unit: "",
            ..mm("layers", "copper layers", "copper layers", "more than", "use fewer layers, or another maker")
        },
        Of::BoardSideShort => mm("board-size", "sides", "shorter side", "shorter than", "order it as a panel"),
        Of::BoardSideLong => mm("board-size-largest", "sides", "longer side", "longer than", "make the board smaller"),
        Of::Thickness => mm("board-thickness", "boards", "thickness", "other than", "choose a thickness that is offered"),
        Of::ThicknessForLayers => {
            mm("board-thickness-layers", "boards", "thickness", "thinner than", "choose a thicker board for this many layers")
        }
        Of::CopperOuter => Words {
            unit: "oz",
            ..mm("copper-weight-outside", "outer layers", "outer copper", "other than", "choose a weight that is offered")
        },
        Of::CopperInner => Words {
            unit: "oz",
            ..mm("copper-weight-inside", "inner layers", "inner copper", "other than", "choose a weight that is offered")
        },
        Of::Track => mm("track-width", "tracks", "narrowest track", "narrower than", "make them wider"),
        Of::Gap => mm("copper-gap", "gaps between nets", "narrowest gap between nets", "narrower than", "move the copper apart"),
        Of::SmdGap => mm("pad-gap", "gaps between pads", "narrowest gap between pads", "narrower than", "move the pads apart"),
        Of::Edge => mm(
            "copper-edge",
            "pieces of copper",
            "copper nearest to the edge",
            "nearer to the edge than",
            "move the copper inwards",
        ),
        Of::EdgeScored => {
            mm("copper-edge-scored", "pieces of copper", "copper nearest to the edge", "nearer to the edge than", "")
        }
        Of::Drill => mm("drill", "plated holes", "narrowest plated hole", "narrower than", "use a wider drill"),
        Of::DrillBare => mm("drill-bare", "bare holes", "narrowest bare hole", "narrower than", "use a wider drill"),
        Of::Via => mm("via-size", "vias", "smallest via", "smaller than", "use larger vias, or a drill of 0.3 mm"),
        Of::HoleRatio => Words {
            unit: "",
            ..mm(
                "hole-ratio",
                "holes",
                "depth over width of the narrowest hole",
                "more than",
                "use wider holes or a thinner board",
            )
        },
        Of::RingVia => mm("via-ring", "vias", "narrowest ring of a via", "narrower than", "use larger vias or a narrower drill"),
        Of::RingPad => mm("pad-ring", "pads with holes", "narrowest ring of a pad", "narrower than", "make the pads larger"),
        Of::RingBare => {
            mm("bare-hole-ring", "bare holes in copper", "copper around a bare hole", "narrower than", "leave the copper out")
        }
        Of::SlotPlated => mm("slot-plated", "plated slots", "narrowest plated slot", "narrower than", "make the slot wider"),
        Of::SlotBare => mm("slot-bare", "bare slots", "narrowest bare slot", "narrower than", "make the slot wider"),
        Of::SlotRatio => Words {
            unit: "",
            ..mm(
                "slot-length",
                "slots",
                "length over width of the shortest slot",
                "less than",
                "make the slot longer or a round hole",
            )
        },
        Of::HolesVia => {
            mm("via-hole-gap", "pairs of vias", "wall between the holes of vias", "narrower than", "move the vias apart")
        }
        Of::HolesPad => {
            mm("pad-hole-gap", "pairs of holes", "wall between holes of pads", "narrower than", "move the holes apart")
        }
        Of::HolesPerM2 => Words {
            unit: "/m²",
            ..mm("hole-count", "holes", "holes per square metre", "more than", "use fewer vias, if they are not needed")
        },
        Of::HoleCopperVia => mm(
            "via-hole-copper",
            "holes of vias",
            "hole of a via to copper of another net",
            "nearer to other copper than",
            "move the via",
        ),
        Of::HoleCopperPad => mm(
            "pad-hole-copper",
            "holes of pads",
            "hole of a pad to copper of another net",
            "nearer to other copper than",
            "move the copper away",
        ),
        Of::HoleCopperBare => {
            mm("bare-hole-copper", "bare holes", "bare hole to copper", "nearer to copper than", "move the copper away")
        }
        Of::CastellatedDrill => {
            mm("half-hole", "half holes", "narrowest half hole", "narrower than", "use a wider drill at the edge")
        }
        Of::CastellatedGap => mm("half-hole-gap", "half holes", "gap between half holes", "narrower than", "move them apart"),
        Of::MaskWeb => mm(
            "mask-web",
            "webs of mask",
            "narrowest web of mask between pads",
            "narrower than",
            "make the openings or the pads smaller",
        ),
        Of::MaskTrack => mm(
            "mask-copper",
            "openings in the mask",
            "opening in the mask to copper of another net",
            "nearer to other copper than",
            "make the openings smaller or move the copper away",
        ),
        Of::SilkLine => mm("silk-line", "lines of print", "thinnest line of print", "thinner than", "use thicker lines"),
        Of::SilkHeight => mm("silk-height", "texts", "smallest text", "smaller than", "use larger letters"),
        Of::SilkPad => mm("silk-pad", "texts", "text to a soldered pad", "nearer to a pad than", "move the print off the pads"),
        Of::BgaPad => mm("ball-pad", "pads of ball grids", "smallest pad of a ball grid", "smaller than", "use larger pads"),
    }
}

impl Check<'_> {
    /// The case for things that are on this layer.
    fn case(&self, layer: usize) -> Case {
        Case {
            layers: self.board.layers(),
            copper: self.board.ounces(layer),
            is_inner: !self.board.is_outer(layer),
            thickness: self.board.thickness(),
            drill: 0.0,
        }
    }

    fn limit(&self, of: Of, case: &Case) -> Option<&Limit> {
        self.maker.limit(of, case)
    }

    /// Up to this distance neighbours are worth measuring.
    fn reach(&self, of: Of, case: &Case) -> Option<f64> {
        self.limit(of, case).map(|limit| limit.is_fine_from() * 1.1 + 0.001)
    }

    /// Judges what was measured and makes one remark of it. `samples` may leave out what is fine anyway.
    fn judge(&mut self, of: Of, samples: Vec<Sample>) {
        let Some(limit) = samples.iter().find_map(|sample| self.maker.limit(of, &sample.case)) else { return };
        // the smallest is the worst, unless the limit is an upper one
        let is_upper = limit.least.is_none() && limit.normal.is_none() && limit.advised.is_none();
        let mut judged: Vec<(Standing, Option<f64>, Sample, &Limit)> = Vec::new();
        for sample in samples {
            if let Some(limit) = self.maker.limit(of, &sample.case) {
                let (standing, number) = limit.judge(sample.value);
                let standing = if sample.is_given { standing.min(Standing::Risky) } else { standing };
                judged.push((standing, number, sample, limit));
            }
        }
        judged.sort_by(|a, b| {
            let by_value = if is_upper { b.2.value.total_cmp(&a.2.value) } else { a.2.value.total_cmp(&b.2.value) };
            b.0.cmp(&a.0).then(by_value)
        });
        let Some((standing, number, worst, limit)) = judged.first() else { return };
        let words = words(of);
        let place = |sample: &Sample| Place { value: Some(round(sample.value)), ..sample.place.clone() };
        let beyond: Vec<Place> =
            judged.iter().filter(|(own, ..)| *own != Standing::Fine).map(|(.., sample, _)| place(sample)).collect();
        // of several standings the worst speaks. What is over the stated limit counts together: a pair of things is one place.
        let is_over = |own: Standing| own >= Standing::Risky;
        let same = judged.iter().filter(|(own, ..)| own == standing || is_over(*own) && is_over(*standing)).count();
        let far = judged.iter().filter(|(own, ..)| *own == Standing::Refused).count();
        let shown = |value: Option<f64>| value.map_or_else(String::new, |value| with_unit(value, words.unit));
        let maker = &self.maker.name;
        let (many, short) = (words.many, words.beyond);
        let note = if limit.note.is_empty() { String::new() } else { format!(" {}", limit.note) };
        let number_shown = shown(*number);
        // a remark about the whole board has one place, which is none
        let is_whole = worst.place.to_string().is_empty();
        let places = if is_whole {
            String::new()
        } else if *standing == Standing::Refused && far < same {
            format!(" Places on this board: {same}, {far} of them far beyond the limit.")
        } else {
            format!(" Places on this board: {same}.")
        };
        let reason = match standing {
            Standing::Refused => {
                format!("{maker} does not make {many} {short} {number_shown}.{places}{note}")
            }
            Standing::Risky => format!(
                "{maker} states {number_shown} as the limit for {many}. What is a little beyond it is often made all the same, but at your \
                 risk.{places}{note}"
            ),
            Standing::Poor => {
                format!("{maker} makes {many} {short} {number_shown}, but not well.{places}{note}")
            }
            Standing::Extra => format!("{many} {short} {number_shown} cost extra at {maker} or need a look first.{places}{note}"),
            Standing::Near if number.is_some_and(|number| worst.value >= number) => {
                format!("At the limit of {maker} for {many}, {number_shown}: made, but with no margin.{places}")
            }
            Standing::Near => {
                format!("{maker} makes them, but advises at least {number_shown}.{places}{note}")
            }
            Standing::Fine => format!("{maker} asks for {number_shown}."),
        };
        // advice without a limit behind it: every board with a usual USB socket goes against some of it
        let is_advice = *standing == Standing::Near && limit.least.is_none() && limit.normal.is_none();
        let verdict = if is_advice { Verdict::NotHere } else { verdict(*standing) };
        let mut remark = Remark::new(
            words.rule,
            Area::Making,
            verdict,
            format!("{}: {}", capital(words.extreme), with_unit(worst.value, words.unit)),
            capital(&reason),
        )
        .found(words.extreme, round(worst.value), words.unit)
        .source(format!("{}: \"{}\"", self.maker.source(&limit.page), limit.quote));
        if let Some(number) = number {
            remark = remark.counts(format!("limit of {maker}"), *number, words.unit);
        }
        if *standing == Standing::Fine {
            remark = remark.places(vec![place(worst)]);
            remark.count = 0;
        } else {
            remark = remark.places(beyond);
            if !words.improve.is_empty() {
                remark = remark.improve(capital(words.improve) + ".");
            }
        }
        remark.standing = Some(*standing);
        self.out.push(remark);
    }
}

fn verdict(standing: Standing) -> Verdict {
    match standing {
        Standing::Refused => Verdict::Serious,
        Standing::Risky => Verdict::Worth,
        Standing::Poor | Standing::Extra | Standing::Near => Verdict::Minor,
        Standing::Fine => Verdict::Fine,
    }
}

fn round(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn with_unit(value: f64, unit: &str) -> String {
    let value = if value >= 100.0 { value.round() } else { round(value) };
    if unit.is_empty() { format!("{value}") } else { format!("{value} {unit}") }
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}
