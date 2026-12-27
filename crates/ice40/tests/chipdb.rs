//! The packed chip database against the text files of Project `IceStorm` it was made from: every wire of every tile, every
//! option of every switch, and the sections about pads and special cells.
#![allow(clippy::unwrap_used)]
use ice40::chipdb::{self, Device};
use std::collections::HashMap;

const FOLDER: &str = "/usr/share/fpga-icestorm/chipdb";

fn bit(text: &str) -> u16 {
    let (row, column) = text[1..].trim_end_matches(']').split_once('[').unwrap();
    row.parse::<u16>().unwrap() * 64 + column.parse::<u16>().unwrap()
}

/// Their net numbers and ours must map one to one.
#[derive(Default)]
struct Pairing {
    ours: HashMap<u32, u32>,
    theirs: HashMap<u32, u32>,
}

impl Pairing {
    fn check(&mut self, theirs: u32, ours: u32) {
        assert_eq!(*self.ours.entry(theirs).or_insert(ours), ours, "net {theirs} is split");
        assert_eq!(*self.theirs.entry(ours).or_insert(theirs), theirs, "net {theirs} is joined with another");
    }
}

fn compare(text: &str, device: &Device) {
    let mut pairs = Pairing::default();
    let (mut wires, mut options, mut cells) = (0, 0, 0);
    // destination and bits of the switch whose options are being read
    let mut switch: Option<(u8, u8, u32, Vec<u16>)> = None;
    let mut section = Vec::new();
    // `.net` comes before the switches in the file, so the pairing is complete when they need it
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f[0].starts_with('.') {
            section.clone_from(&f);
            match f[0] {
                ".device" => {
                    assert_eq!((f[2], f[3]), (&*device.width.to_string(), &*device.height.to_string()));
                    assert_eq!(f[4], device.net_count.to_string());
                }
                ".buffer" | ".routing" => {
                    let bits = f[4..].iter().map(|b| bit(b)).collect();
                    let dst = pairs.ours[&f[3].parse().unwrap()];
                    switch = Some((f[1].parse().unwrap(), f[2].parse().unwrap(), dst, bits));
                }
                ".extra_cell" => cells += 1,
                _ => {}
            }
            continue;
        }
        let number = |i: usize| f[i].parse::<u8>().unwrap();
        match section[0] {
            ".net" => {
                let ours = device.net(number(0), number(1), f[2]).unwrap_or_else(|| panic!("no wire {line}"));
                pairs.check(section[1].parse().unwrap(), ours);
                wires += 1;
            }
            ".buffer" | ".routing" => {
                let (x, y, dst, bits) = switch.as_ref().unwrap();
                let nets = device.tile_nets(*x, *y);
                let ours = device.kind(*x, *y).unwrap().switches.iter().find(|s| s.bits == *bits).unwrap();
                assert_eq!(nets[usize::from(ours.dst)], *dst, "{section:?}");
                let pattern = u8::from_str_radix(f[0], 2).unwrap();
                let src = ours.options.iter().find(|o| o.0 == pattern).unwrap().1;
                assert_eq!(nets[usize::from(src)], pairs.ours[&f[1].parse().unwrap()], "{section:?} {line}");
                options += 1;
            }
            ".pins" => {
                let pin = device.package(section[1]).unwrap().iter().find(|p| p.0 == f[0]).unwrap().1;
                assert_eq!([pin.x, pin.y, pin.z], [number(1), number(2), number(3)]);
            }
            ".extra_cell" if f[0] != "LOCKED" => {
                let port = device.cells[cells - 1].port(f[0]).unwrap();
                assert_eq!((port.x, port.y, port.at), (number(1), number(2), f[3]));
            }
            _ => {}
        }
    }
    let tiles = || device.coordinates();
    assert_eq!(wires, tiles().map(|(x, y)| device.tile_nets(x, y).len()).sum::<usize>());
    let ours = tiles().flat_map(|(x, y)| &device.kind(x, y).unwrap().switches).map(|s| s.options.len()).sum::<usize>();
    assert_eq!(options, ours);
    assert_eq!(cells, device.cells.len());
    assert!(options > 10_000 && cells > 0, "the text file was not read");
}

#[test]
fn packed_database_equals_the_text_files() {
    assert_eq!(chipdb::devices().len(), 6);
    for device in chipdb::devices() {
        let path = format!("{FOLDER}/chipdb-{}.txt", device.name);
        match std::fs::read_to_string(&path) {
            Ok(text) => compare(&text, device),
            Err(_) => eprintln!("SKIPPED: {path} is not installed, the packed chip database was not checked"),
        }
    }
}
