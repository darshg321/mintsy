//! Whole programs against an independent simulator: when does every edge at the pins come? `AVR_PROGRAM` is the program, `AVR_EDGES`
//! what `.spike/avr/edges.c` (simavr) says about it: lines of cycle, pad and level. Without them there is nothing to do.
use super::rig::Rig;
use board::PinEvent;
use std::fmt::Write as _;
use std::path::Path;

#[test]
fn edges_come_when_the_reference_says() {
    let (Ok(program), Ok(edges)) = (std::env::var("AVR_PROGRAM"), std::env::var("AVR_EDGES")) else { return };
    let text = std::fs::read_to_string(edges).unwrap();
    let mut wanted: std::collections::BTreeMap<&str, Vec<(u64, bool)>> = std::collections::BTreeMap::new();
    for line in text.lines() {
        let [cycle, pad, level] = line.split(' ').collect::<Vec<_>>()[..] else { continue };
        wanted.entry(pad).or_default().push((cycle.parse().unwrap(), level == "1"));
    }
    let last = wanted.values().flatten().map(|(cycle, _)| *cycle).max().unwrap();
    let mut rig = Rig::load("ATmega328P", 16_000_000, "FF DE FD", Path::new(&program), vec![]);
    rig.run(last * 125 / 2 + 100_000_000);
    let events = rig.events();
    let mut report = String::new();
    for (pad, list) in wanted {
        let wire = rig.pin(pad);
        let own: Vec<(u64, bool)> = events
            .iter()
            .filter_map(|event| match event {
                PinEvent::Level { at, pin, level } if *pin == wire => Some(((at + 31) * 2 / 125, *level == board::Level::High)),
                _ => None,
            })
            .collect();
        let start = own.iter().position(|(_, level)| *level == list[0].1).unwrap_or(0);
        let own = &own[start.min(own.len())..];
        let Some(first) = own.first() else {
            writeln!(report, "{pad}: no edges at all, {} wanted", list.len()).unwrap();
            continue;
        };
        let shift = first.0 - list[0].0;
        let differs = list.iter().zip(own).position(|(a, b)| (a.0 + shift).abs_diff(b.0) > 1 || a.1 != b.1);
        match differs {
            Some(n) => {
                let show = |list: &[(u64, bool)]| {
                    list[n.saturating_sub(2)..(n + 5).min(list.len())]
                        .iter()
                        .map(|(at, level)| format!("{at}{}", if *level { '+' } else { '-' }))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                writeln!(
                    report,
                    "{pad}: edge {n} of {} differs, shift {shift}\n   wanted {}\n   got    {}",
                    list.len(),
                    show(&list),
                    show(own)
                )
                .unwrap();
            }
            None if own.len() < list.len() => writeln!(report, "{pad}: only {} of {} edges", own.len(), list.len()).unwrap(),
            None => println!("{pad}: {} edges agree, shift {shift}", list.len()),
        }
    }
    println!("{report}");
    assert!(report.is_empty(), "{report}");
}

/// A tool, not a test: where is a program (`AVR_PROGRAM`) when a finding appears that has `AVR_FINDING` in it?
#[test]
fn says_where_a_finding_comes_from() {
    let (Ok(program), Ok(text)) = (std::env::var("AVR_PROGRAM"), std::env::var("AVR_FINDING")) else { return };
    let mut rig = Rig::load("ATmega328P", 16_000_000, "FF DE FD", Path::new(&program), vec![]);
    rig.run(65_000_000);
    let mut trail = std::collections::VecDeque::new();
    while !rig.found(&text) {
        let status = rig.status();
        assert!(status["time_ns"].as_u64() < Some(3_000_000_000), "nothing in 3 s");
        trail.push_back(status["pc"].as_u64().unwrap_or(0));
        if trail.len() > 12 {
            trail.pop_front();
        }
        rig.run(63);
    }
    println!("{:X?} {}", trail, rig.status()["registers"]);
}
