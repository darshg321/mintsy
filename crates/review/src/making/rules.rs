//! The design rules of the project against the limits of the maker: would `KiCad` notice before the maker does?
use super::{Check, with_unit, words};
use crate::maker::Of;
use crate::{Area, Remark, Verdict};
use std::fmt::Write;

/// The word for the same thing in a rule of a project.
fn word(of: Of) -> &'static str {
    match of {
        Of::Track => "track_width",
        Of::Gap => "clearance",
        Of::Drill => "hole_size",
        Of::RingVia => "annular_width",
        Of::HolesVia => "hole_to_hole",
        Of::HoleCopperVia => "hole_clearance",
        Of::Edge => "edge_clearance",
        Of::SilkHeight => "text_height",
        Of::SilkLine => "text_thickness",
        Of::SilkPad => "silk_clearance",
        _ => "",
    }
}

pub fn look(check: &mut Check) {
    let rules = &check.board.layout.rules;
    if !rules.is_known {
        return;
    }
    let case = check.case(0);
    let inner = check.case(usize::from(check.board.layers() > 2));
    let smallest = |of: fn(&kicad::layout::NetClass) -> Option<f64>| rules.classes.iter().filter_map(of).reduce(f64::min);
    // KiCad takes the larger of the rule for the board and the one of the net class
    let clearance = rules.min_clearance.unwrap_or(0.0).max(smallest(|class| class.clearance).unwrap_or(0.0));
    let least = |rule: Option<f64>| rule.unwrap_or(0.0);
    let compared = [
        (Of::Track, "width of tracks", least(rules.min_track), case),
        (Of::Gap, "gap between nets", clearance, inner),
        (Of::Drill, "drill", least(rules.min_drill), case),
        (Of::RingVia, "ring of vias", least(rules.min_ring), case),
        (Of::HolesVia, "wall between holes", least(rules.hole_to_hole), case),
        (Of::HoleCopperVia, "hole to copper", least(rules.hole_clearance), inner),
        (Of::Edge, "copper to the edge", least(rules.edge_clearance), case),
        (Of::SilkHeight, "height of print", least(rules.min_text_height), case),
        (Of::SilkLine, "line width of print", least(rules.min_text_thickness), case),
        (Of::SilkPad, "print to pads", least(rules.silk_clearance), case),
    ];
    let mut looser = Vec::new();
    let mut count = 0;
    for (of, name, own, case) in compared {
        let Some(asked) = check.limit(of, &case).and_then(|limit| limit.least) else { continue };
        count += 1;
        // rules of its own come before those of the board; one with a condition holds for some things only
        let custom =
            || rules.custom.iter().filter_map(|rule| Some((rule, rule.least.iter().find(|(kind, _)| kind == word(of))?.1)));
        let always = custom().filter(|(rule, _)| rule.condition.is_empty()).map(|(_, mm)| mm);
        let own = always.fold(own, f64::max);
        if own >= asked - 0.0005 {
            continue;
        }
        looser.push(format!("{name} {} instead of {}", with_unit(own, "mm"), with_unit(asked, "mm")));
        let is_here = |remark: &&mut Remark| remark.rule == words(of).rule && remark.verdict <= Verdict::Worth;
        if let Some(remark) = check.out.iter_mut().find(is_here) {
            let _ = write!(remark.reason, " KiCad does not show it, because this project allows {}.", with_unit(own, "mm"));
            for (rule, mm) in custom().filter(|(rule, mm)| !rule.condition.is_empty() && *mm > own) {
                let _ = write!(
                    remark.reason,
                    " Its own rule \"{}\" asks for {}, but only where {}.",
                    rule.name,
                    with_unit(mm, "mm"),
                    rule.condition
                );
            }
        }
    }
    if count == 0 {
        return;
    }
    let maker = &check.maker.name;
    let source = "Design Rules in Board Setup (.kicad_pro) and the project's own rules (.kicad_dru)";
    let remark = if looser.is_empty() {
        let why = format!("What KiCad's check (DRC) lets pass, {maker} can make.");
        Remark::new("kicad-rules", Area::Making, Verdict::Fine, "KiCad's rules fit the maker", why)
    } else {
        let why = format!("KiCad's check (DRC) stays silent about: {}.", looser.join("; "));
        let title = format!("KiCad's rules are looser than {maker} in {} of {count} points", looser.len());
        let remark = Remark::new("kicad-rules", Area::Making, Verdict::Minor, title, why);
        remark.improve("Set the numbers of the maker in Board Setup, so that KiCad warns while you draw.")
    };
    check.out.push(remark.source(source));
}
