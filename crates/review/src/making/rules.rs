//! The design rules of the project against the limits of the maker: would `KiCad` notice before the maker does?
use super::{Check, with_unit, words};
use crate::maker::Of;
use crate::{Area, Remark, Verdict};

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
    let mut unseen = Vec::new();
    let mut count = 0;
    for (of, name, own, case) in compared {
        let Some(asked) = check.limit(of, &case).and_then(|limit| limit.least) else { continue };
        count += 1;
        if own < asked - 0.0005 {
            let is_here = |remark: &&Remark| remark.rule == words(of).rule && remark.verdict <= Verdict::Worth;
            unseen.extend(check.out.iter().find(is_here).map(|_| name));
            looser.push(format!("{name} {} instead of {}", with_unit(own, "mm"), with_unit(asked, "mm")));
        }
    }
    if count == 0 {
        return;
    }
    let maker = &check.maker.name;
    let source = "the .kicad_pro of the project, Board Setup > Design Rules";
    let remark = if looser.is_empty() {
        let why = format!("What KiCad's check (DRC) lets pass, {maker} can make.");
        Remark::new("kicad-rules", Area::Making, Verdict::Fine, "KiCad's rules fit the maker", why)
    } else {
        let mut why = format!("KiCad's check (DRC) stays silent about: {}.", looser.join("; "));
        if rules.has_custom_rules {
            why += " The project also has rules of its own (.kicad_dru), which are not read here and may be stricter.";
        }
        let verdict = if unseen.is_empty() { Verdict::Minor } else { Verdict::Worth };
        if !unseen.is_empty() {
            why = format!("On this board that hides real trouble: {}. {why}", unseen.join(", "));
        }
        let title = format!("KiCad's rules are looser than {maker} in {} of {count} points", looser.len());
        let remark = Remark::new("kicad-rules", Area::Making, verdict, title, why);
        remark.improve("Set the numbers of the maker in Board Setup, so that KiCad warns while you draw.")
    };
    let mut remark = remark.source(source);
    remark.count = looser.len();
    check.out.push(remark);
}
