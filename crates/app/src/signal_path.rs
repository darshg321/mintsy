//! Follows the video signal from the camera to the transmitter through the netlist, and says where it stops.
use board::{BoardSpec, PartSpec, PinSpec};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};

/// Largest series resistor and smallest coupling capacitor that still pass video, as in the board crate.
const MAX_OHMS: f64 = 1000.0;
const MIN_FARADS: f64 = 50e-9;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct VideoPath {
    /// References in signal order, from the camera to the transmitter.
    pub hops: Vec<String>,
    /// The signal gets as far as this hop. `None` when it arrives.
    pub stops_at: Option<usize>,
    pub reason: Option<String>,
}

/// One part the signal passes, and the pins it uses.
#[derive(Clone, Copy)]
struct Hop<'a> {
    part: &'a PartSpec,
    enters: Option<&'a PinSpec>,
    leaves: Option<&'a PinSpec>,
}

impl Hop<'_> {
    fn pin(&self, pin: Option<&PinSpec>) -> String {
        pin.map_or_else(|| self.part.reference.clone(), |p| format!("{}.{}", self.part.reference, p.name))
    }
}

/// `None` when the board has no camera or no transmitter.
pub fn wired_path(spec: &BoardSpec) -> Option<VideoPath> {
    let find = |model: &str| spec.parts.iter().find(|p| p.model == model);
    let (camera, vtx) = (find("AnalogCamera")?, find("VtxTramp")?);
    let video = |part: &'_ PartSpec| part.pins.iter().position(|p| p.name == "VIDEO");
    let (source, sink) = (&camera.pins[video(camera)?], &vtx.pins[video(vtx)?]);
    let first = Hop { part: camera, enters: None, leaves: Some(source) };
    let last = Hop { part: vtx, enters: Some(sink), leaves: None };
    let names = |hops: &[Hop]| hops.iter().map(|h| h.part.reference.clone()).collect::<Vec<_>>();

    let mut forward = vec![first];
    let reached = source.net.as_deref().map_or_default(|net| spread(spec, net, true));
    if let Some(chain) = sink.net.as_deref().and_then(|net| reached.get(net)) {
        forward.extend(chain);
        forward.push(last);
        return Some(VideoPath { hops: names(&forward), stops_at: None, reason: None });
    }
    // Not connected: show what both ends still reach, and the gap between them.
    forward.extend(longest(&reached));
    let mut backward = vec![last];
    backward.extend(longest(&sink.net.as_deref().map_or_default(|net| spread(spec, net, false))));
    backward.reverse();
    let (from, to) = (forward[forward.len() - 1], backward[0]);
    let reason = format!("{} is not connected to {}", from.pin(from.leaves), to.pin(to.enters));
    let stops_at = Some(forward.len() - 1);
    // A part cut in the middle is found from both sides.
    backward.retain(|hop| forward.iter().all(|f| f.part.reference != hop.part.reference));
    forward.extend(backward);
    Some(VideoPath { hops: names(&forward), stops_at, reason: Some(reason) })
}

/// The wired path, corrected by what the simulated parts say. `source` is the part whose picture the
/// transmitter gets, if any: without a camera signal the OSD chip still makes a plain one.
pub fn live_path(spec: &BoardSpec, describe: &Value, source: Option<&str>) -> Option<VideoPath> {
    let mut path = wired_path(spec)?;
    if source.is_some() && source == path.hops.first().map(String::as_str) {
        return Some(VideoPath { stops_at: None, reason: None, ..path });
    }
    let powered = |name: &String| describe["parts"][name.as_str()]["powered"].as_bool().unwrap_or(true);
    let limit = path.stops_at.map_or(path.hops.len(), |at| at + 1);
    if let Some(dead) = path.hops[..limit].iter().position(|name| !powered(name)) {
        path.reason = Some(format!("{} has no power", path.hops[dead]));
        path.stops_at = Some(dead);
    } else if path.stops_at.is_none() {
        // Wired and powered, but no picture arrives: blame the last chip before the transmitter.
        let chip = path.hops.iter().rposition(|name| spec.parts.iter().any(|p| p.reference == *name && p.model == "AT7456E"));
        let at = chip.unwrap_or(0);
        path.reason = Some(format!("{} does not pass the picture on", path.hops[at]));
        path.stops_at = Some(at);
    }
    if let (Some(reason), Some(chip)) = (&mut path.reason, source) {
        *reason = format!("{reason}; only the picture {chip} makes itself gets through");
    }
    Some(path)
}

/// Every net video reaches from `start`, with the parts passed on the way.
fn spread<'a>(spec: &'a BoardSpec, start: &'a str, forward: bool) -> HashMap<&'a str, Vec<Hop<'a>>> {
    let mut found: HashMap<&str, Vec<Hop>> = HashMap::from([(start, Vec::new())]);
    let mut queue = VecDeque::from([start]);
    while let Some(net) = queue.pop_front() {
        for part in &spec.parts {
            for (a, b) in links(part) {
                let (near, far) = if forward { (a, b) } else { (b, a) };
                let (Some(near_net), Some(far_net)) = (near.net.as_deref(), far.net.as_deref()) else {
                    // An open end is still worth showing: it is where the signal stops.
                    if near.net.as_deref() == Some(net) {
                        let mut chain = found[net].clone();
                        chain.push(hop(part, a, b));
                        found.entry(&part.reference).or_insert(chain);
                    }
                    continue;
                };
                if near_net != net || found.contains_key(far_net) || is_side_branch(spec, far_net) {
                    continue;
                }
                let mut chain = found[net].clone();
                chain.push(hop(part, a, b));
                found.insert(far_net, chain);
                queue.push_back(far_net);
            }
        }
    }
    found
}

fn hop<'a>(part: &'a PartSpec, enters: &'a PinSpec, leaves: &'a PinSpec) -> Hop<'a> {
    Hop { part, enters: Some(enters), leaves: Some(leaves) }
}

/// Ways through a part, in signal direction.
fn links(part: &PartSpec) -> Vec<(&PinSpec, &PinSpec)> {
    match (part.model.as_str(), &part.pins[..]) {
        ("Resistor", [a, b]) if part.param_f64("ohms", 0.0) <= MAX_OHMS => vec![(a, b), (b, a)],
        ("Capacitor", [a, b]) if part.param_f64("farads", 0.0) >= MIN_FARADS => vec![(a, b), (b, a)],
        ("Ferrite", [a, b]) => vec![(a, b), (b, a)],
        ("AT7456E", pins) => {
            let find = |name: &str| pins.iter().find(|p| p.name == name);
            find("VIN").zip(find("VOUT")).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

/// Supplies, and helper pins of the OSD chip such as SAG.
fn is_side_branch(spec: &BoardSpec, net: &str) -> bool {
    let name = net.trim_start_matches('/');
    let supply = name == "GND" || name == "VBUS" || name.starts_with('+');
    let helper = |p: &PinSpec| p.net.as_deref() == Some(net) && !matches!(p.name.as_str(), "VIN" | "VOUT");
    supply || spec.parts.iter().filter(|p| p.model == "AT7456E").flat_map(|p| &p.pins).any(helper)
}

fn longest<'a>(chains: &HashMap<&str, Vec<Hop<'a>>>) -> Vec<Hop<'a>> {
    // Compare names too: the order of a hash map must not decide what the user sees.
    let key = |chain: &&Vec<Hop>| (chain.len(), chain.iter().map(|h| h.part.reference.clone()).collect::<Vec<_>>());
    chains.values().max_by_key(key).cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn part(reference: &str, model: &str, value: f64, pins: &[(&str, &str)]) -> PartSpec {
        let pins = pins.iter().enumerate().map(|(i, (name, net))| PinSpec {
            number: (i + 1).to_string(),
            name: (*name).into(),
            net: (!net.is_empty()).then(|| (*net).into()),
        });
        let mut part = PartSpec { reference: reference.into(), model: model.into(), pins: pins.collect(), ..PartSpec::default() };
        part.params.insert("ohms".into(), json!(value));
        part.params.insert("farads".into(), json!(value));
        part
    }

    /// The Mini-Air video path, with its termination resistor and SAG capacitor.
    fn board() -> BoardSpec {
        BoardSpec {
            parts: vec![
                part("CAM1", "AnalogCamera", 0.0, &[("VIDEO", "/CAM_VID")]),
                part("R9", "Resistor", 75.0, &[("1", "/CAM_VID"), ("2", "GND")]),
                part("C17", "Capacitor", 1e-7, &[("1", "/CAM_VID"), ("2", "VIN")]),
                part("U6", "AT7456E", 0.0, &[("VIN", "VIN"), ("VOUT", "VOUT"), ("SAG", "SAG")]),
                part("C15", "Capacitor", 47e-6, &[("1", "VOUT"), ("2", "SAG")]),
                part("C16", "Capacitor", 47e-6, &[("1", "VOUT"), ("2", "X")]),
                part("R10", "Resistor", 75.0, &[("1", "X"), ("2", "/OSD_VID")]),
                part("VTX1", "VtxTramp", 0.0, &[("VIDEO", "/OSD_VID")]),
            ],
            ..BoardSpec::default()
        }
    }
    const HOPS: [&str; 6] = ["CAM1", "C17", "U6", "C16", "R10", "VTX1"];

    fn cut(reference: &str, pin: &str) -> VideoPath {
        let mut spec = board();
        let part = spec.parts.iter_mut().find(|p| p.reference == reference).unwrap();
        part.pins.iter_mut().find(|p| p.name == pin).unwrap().net = None;
        wired_path(&spec).unwrap()
    }

    #[test]
    fn finds_the_whole_path() {
        assert_eq!(
            wired_path(&board()).unwrap(),
            VideoPath { hops: HOPS.map(String::from).to_vec(), stops_at: None, reason: None }
        );
    }

    #[test]
    fn says_where_a_cut_stops_it() {
        for (reference, pin, stops_at, reason) in [
            ("CAM1", "VIDEO", 0, "CAM1.VIDEO is not connected to C17.1"),
            ("U6", "VOUT", 2, "U6.VOUT is not connected to C16.1"),
            ("C16", "2", 3, "C16.2 is not connected to R10.1"),
            ("R10", "1", 3, "C16.2 is not connected to R10.1"),
            ("VTX1", "VIDEO", 4, "R10.2 is not connected to VTX1.VIDEO"),
        ] {
            let path = cut(reference, pin);
            assert_eq!(path.hops, HOPS, "{reference}.{pin}");
            assert_eq!((path.stops_at, path.reason.as_deref()), (Some(stops_at), Some(reason)), "{reference}.{pin}");
        }
    }

    #[test]
    fn a_chip_without_power_passes_nothing() {
        let describe = json!({ "parts": { "U6": { "powered": false } } });
        let path = live_path(&board(), &describe, None).unwrap();
        assert_eq!((path.stops_at, path.reason.as_deref()), (Some(2), Some("U6 has no power")));
    }

    #[test]
    fn a_picture_from_the_osd_chip_is_not_the_camera() {
        let describe = json!({ "parts": { "CAM1": { "powered": false } } });
        assert_eq!(live_path(&board(), &json!({}), Some("CAM1")).unwrap().stops_at, None);
        let path = live_path(&board(), &describe, Some("U6")).unwrap();
        assert_eq!(
            (path.stops_at, path.reason.as_deref()),
            (Some(0), Some("CAM1 has no power; only the picture U6 makes itself gets through"))
        );
    }

    #[test]
    fn no_camera_no_path() {
        let mut spec = board();
        spec.parts.remove(0);
        assert_eq!(wired_path(&spec), None);
    }
}
