//! One line for what is the same at many pins of a part: sixteen address lines of one chip that float have one cause, and nobody reads
//! sixteen lines about it.
use board::{Evidence, Finding};
use std::fmt::Write;

/// A sentence without what differs from pin to pin: its name, its net and the voltage there.
fn shape(finding: &Finding, net: Option<&str>) -> Option<String> {
    let [pin] = &finding.pins[..] else { return None };
    let without = finding.message.replace(pin.as_str(), "#");
    let without = net.map_or_else(|| without.clone(), |net| without.replace(net, "@"));
    Some(without.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect())
}

/// `net_of` tells the net of a pin like "U2 pin 5 (A3)".
pub fn together(all: &[Finding], net_of: impl Fn(&str) -> Option<String>) -> Vec<Finding> {
    let nets: Vec<Option<String>> = all.iter().map(|finding| net_of(finding.pins.first()?)).collect();
    let shapes: Vec<Option<String>> = all.iter().zip(&nets).map(|(finding, net)| shape(finding, net.as_deref())).collect();
    let is_same = |a: usize, b: usize| {
        let same = (all[a].kind, all[a].severity, all[a].is_open(), all[a].cause)
            == (all[b].kind, all[b].severity, all[b].is_open(), all[b].cause);
        same && shapes[a].is_some() && shapes[a] == shapes[b] && all[a].parts == all[b].parts && all[a].nets == all[b].nets
    };
    // the first of its kind stands for each
    let head: Vec<usize> = (0..all.len()).map(|at| (0..at).find(|before| is_same(*before, at)).unwrap_or(at)).collect();
    let heads: Vec<usize> = (0..all.len()).filter(|at| head[*at] == *at).collect();
    let place = |old: usize| heads.iter().position(|at| *at == *head.get(old).unwrap_or(&old));
    let one = |at: &usize| {
        let mut finding = Finding { cause: all[*at].cause.and_then(place), ..all[*at].clone() };
        let more: Vec<usize> = (at + 1..all.len()).filter(|other| head[*other] == *at).collect();
        if more.is_empty() {
            return finding;
        }
        let name = finding.parts.first().cloned().unwrap_or_default();
        let short = |pin: &String| pin.strip_prefix(&format!("{name} pin ")).unwrap_or(pin).to_owned();
        let pins: Vec<String> = more.iter().flat_map(|other| &all[*other].pins).map(short).collect();
        let _ = write!(finding.message, ". The same holds for {} more of its pins: {}", pins.len(), pins.join(", "));
        for (index, other) in std::iter::once(at).chain(&more).map(|index| (index, &all[*index])) {
            if let (Some(pin), Some(net)) = (other.pins.first(), &nets[*index]) {
                finding.evidence.push(Evidence { what: pin.clone(), shows: format!("on {net}"), curve: None });
            }
        }
        for other in more.iter().map(|other| &all[*other]) {
            finding.pins.extend(other.pins.iter().cloned());
            finding.evidence.extend(other.evidence.iter().cloned());
            finding.count += other.count;
            (finding.first_ns, finding.last_ns) = (finding.first_ns.min(other.first_ns), finding.last_ns.max(other.last_ns));
            finding.over_ns = finding.over_ns.max(other.over_ns);
        }
        finding
    };
    heads.iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use board::{Kind, Severity};

    fn floats(part: &str, number: u8, cause: Option<usize>) -> Finding {
        let pin = format!("{part} pin {number} (A{number})");
        let message = format!("{pin} floats (/ADDR{number}): the output it decides changes at random");
        let mut finding = Finding::new(Severity::Warning, Kind::Level, &[part], &[], message);
        (finding.pins, finding.cause, finding.first_ns) = (vec![pin], cause, u64::from(number));
        finding
    }

    #[test]
    fn many_pins_of_one_part_make_one_line() {
        let dead = Finding::new(Severity::Error, Kind::Power, &["U9"], &["+5V"], "no supply");
        let other = Finding { message: "U1 pin 7 (EN) is held in the middle".into(), ..floats("U1", 7, None) };
        // the cause of the last one stands behind those that become one
        let all = vec![
            floats("U1", 3, None),
            floats("U1", 2, None),
            floats("U2", 2, None),
            floats("U1", 4, None),
            other,
            dead,
            floats("U3", 1, Some(5)),
        ];
        let found = together(&all, |pin| Some(format!("/ADDR{}", pin.split(' ').nth(2)?)));
        assert_eq!(found.len(), 5, "{found:#?}");
        assert!(found[0].message.ends_with("The same holds for 2 more of its pins: 2 (A2), 4 (A4)"), "{}", found[0].message);
        assert_eq!((found[0].pins.len(), found[0].count, found[0].first_ns, found[0].evidence.len()), (3, 3, 2, 3));
        assert_eq!(found[1].parts, ["U2"]);
        assert_eq!((found[4].parts[0].as_str(), found[4].cause), ("U3", Some(3)));
    }
}
