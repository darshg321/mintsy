//! A board for a window that is not in the same program: orders, answers and `Live` as bytes. In a browser the simulation runs
//! in a worker, which shares nothing with the page.
use crate::serial::Terminal;
use crate::session::{Drawn, Live};
use board::{BoardSpec, Screen};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// A message: words as JSON, and what would be too large for that as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Parcel {
    pub head: Value,
    pub blobs: Vec<Vec<u8>>,
}

const TORN: &str = "a message between the window and the board is not complete";

impl Parcel {
    pub fn new(head: Value) -> Self {
        Self { head, blobs: Vec::new() }
    }
    /// Adds something large. Returns its place, for the head.
    pub fn add(&mut self, blob: Vec<u8>) -> usize {
        self.blobs.push(blob);
        self.blobs.len() - 1
    }
    /// Takes it out again.
    pub fn take(&mut self, place: &Value) -> Option<Vec<u8>> {
        place.as_u64().and_then(|place| self.blobs.get_mut(place as usize)).map(std::mem::take)
    }

    /// Lengths as 32 bits each: how many blobs, the head, each blob; then all of them one after the other.
    pub fn pack(&self) -> Vec<u8> {
        let head = self.head.to_string().into_bytes();
        let parts: Vec<&[u8]> = std::iter::once(&head[..]).chain(self.blobs.iter().map(|blob| &blob[..])).collect();
        let mut bytes = Vec::with_capacity(4 + parts.iter().map(|part| part.len() + 4).sum::<usize>());
        bytes.extend((self.blobs.len() as u32).to_le_bytes());
        bytes.extend(parts.iter().flat_map(|part| (part.len() as u32).to_le_bytes()));
        for part in parts {
            bytes.extend_from_slice(part);
        }
        bytes
    }
    pub fn unpack(bytes: &[u8]) -> Result<Self, String> {
        fn length(bytes: &mut &[u8]) -> Result<usize, String> {
            let (number, rest) = bytes.split_first_chunk().ok_or(TORN)?;
            *bytes = rest;
            Ok(u32::from_le_bytes(*number) as usize)
        }
        let mut rest = bytes;
        let count = length(&mut rest)?;
        let lengths = (0..=count).map(|_| length(&mut rest)).collect::<Result<Vec<usize>, String>>()?;
        let mut parts = Vec::with_capacity(count + 1);
        for length in lengths {
            let (part, after) = rest.split_at_checked(length).ok_or(TORN)?;
            parts.push(part);
            rest = after;
        }
        let (head, blobs) = parts.split_first().ok_or(TORN)?;
        let head = serde_json::from_slice(head).map_err(|error| format!("{TORN}: {error}"))?;
        Ok(Self { head, blobs: blobs.iter().map(|blob| blob.to_vec()).collect() })
    }
}

/// Writes down a board that changes all the time: what the other side has already is left out.
#[derive(Debug, Default)]
pub struct Teller {
    generation: Option<u64>,
    screens: BTreeMap<String, u64>,
    received: Vec<u64>,
}
impl Teller {
    pub fn tell(&mut self, live: &Live) -> Parcel {
        let mut parcel = Parcel::new(json!({
            "sequence": live.sequence, "generation": live.generation, "now": live.now, "running": live.running, "speed": live.speed,
            "ratio": live.ratio, "trouble": live.trouble, "kept_out": live.kept_out, "describe": live.describe, "status": live.status, "ended": live.ended,
            "laid": live.laid, "in_computer": live.in_computer, "unsaved": live.unsaved,
        }));
        if self.generation != Some(live.generation) {
            *self = Self { generation: Some(live.generation), ..Self::default() };
            parcel.head["spec"] = json!(*live.spec);
            parcel.head["drawn"] = json!(*live.drawn);
        }
        let mut screens = Map::new();
        for (part, screen) in &live.screens {
            let is_known = self.screens.insert(part.clone(), screen.version) == Some(screen.version);
            let rgb = (!is_known).then(|| parcel.add(screen.rgb.clone()));
            let about = json!({ "width": screen.width, "height": screen.height, "version": screen.version, "rgb": rgb });
            screens.insert(part.clone(), about);
        }
        parcel.head["screens"] = screens.into();
        self.received.resize(live.terminals.len(), u64::MAX);
        let ports = live.terminals.iter().zip(&mut self.received).map(|(port, received)| {
            let is_known = std::mem::replace(received, port.received) == port.received;
            json!({
                "name": port.name, "path": port.path, "own": port.own, "ready": port.ready, "baud": port.baud, "taken": port.taken,
                "trouble": port.trouble, "received": port.received, "tail": (!is_known).then(|| parcel.add(port.tail.to_vec())),
            })
        });
        let ports: Vec<Value> = ports.collect();
        parcel.head["terminals"] = ports.into();
        parcel
    }
}

/// Puts it together again on the other side.
#[derive(Debug, Default)]
pub struct Listener {
    last: Arc<Live>,
}
impl Listener {
    pub fn hear(&mut self, mut parcel: Parcel) -> Result<Arc<Live>, String> {
        let mut head = parcel.head.take();
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let mut read = |key: &str| head[key].take();
        let spec = match read("spec") {
            Value::Null => self.last.spec.clone(),
            spec => Arc::new(serde_json::from_value::<BoardSpec>(spec).map_err(|error| error.to_string())?),
        };
        let drawn = match read("drawn") {
            Value::Null => self.last.drawn.clone(),
            drawn => Arc::new(serde_json::from_value::<Drawn>(drawn).map_err(|error| error.to_string())?),
        };
        let mut screens = BTreeMap::new();
        for (part, about) in read("screens").as_object().into_iter().flatten() {
            let number = |key: &str| about[key].as_u64().unwrap_or_default();
            let new = parcel.take(&about["rgb"]).map(|rgb| {
                let (width, height) = (number("width") as u32, number("height") as u32);
                Arc::new(Screen { width, height, rgb, version: number("version") })
            });
            if let Some(screen) = new.or_else(|| self.last.screens.get(part).cloned()) {
                screens.insert(part.clone(), screen);
            }
        }
        let mut terminals = Vec::new();
        for (index, port) in read("terminals").as_array().into_iter().flatten().enumerate() {
            let tail = parcel.take(&port["tail"]).map(Arc::from);
            terminals.push(Terminal {
                name: text(&port["name"]).unwrap_or_default(),
                path: text(&port["path"]),
                own: port["own"] == true,
                ready: port["ready"] == true,
                baud: port["baud"].as_u64().map(|baud| baud as u32),
                taken: port["taken"] == true,
                trouble: text(&port["trouble"]),
                received: port["received"].as_u64().unwrap_or_default(),
                tail: tail.or_else(|| Some(self.last.terminals.get(index)?.tail.clone())).unwrap_or_default(),
            });
        }
        let live = Live {
            sequence: read("sequence").as_u64().unwrap_or_default(),
            generation: read("generation").as_u64().unwrap_or_default(),
            now: read("now").as_u64().unwrap_or_default(),
            running: read("running") == true,
            speed: read("speed").as_f64(),
            ratio: read("ratio").as_f64().unwrap_or_default(),
            trouble: text(&read("trouble")),
            kept_out: text(&read("kept_out")),
            describe: read("describe"),
            status: read("status"),
            ended: read("ended") == true,
            laid: read("laid") == true,
            in_computer: read("in_computer") == true,
            unsaved: text(&read("unsaved")),
            spec,
            drawn,
            terminals,
            screens,
        };
        self.last = Arc::new(live);
        Ok(self.last.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use board::PartSpec;

    #[test]
    fn a_message_arrives_as_it_was_or_not_at_all() {
        let mut parcel = Parcel::new(json!({ "a": [1, "ü"] }));
        assert_eq!((parcel.add(vec![1, 2, 3]), parcel.add(Vec::new())), (0, 1));
        let bytes = parcel.pack();
        assert_eq!(Parcel::unpack(&bytes).unwrap(), parcel);
        for end in 0..bytes.len() {
            assert!(Parcel::unpack(&bytes[..end]).is_err(), "cut at {end}");
        }
    }

    #[test]
    fn a_board_is_the_same_on_the_other_side_and_large_things_travel_once() {
        let spec =
            BoardSpec { name: "x".into(), nets: vec!["GND".into()], parts: vec![PartSpec::default()], ..BoardSpec::default() };
        let screen = Arc::new(Screen { width: 2, height: 1, rgb: vec![1, 2, 3, 4, 5, 6], version: 7 });
        let port = Terminal { name: "U1".into(), baud: Some(9600), received: 3, tail: Arc::from(*b"abc"), ..Terminal::default() };
        let mut live = Live {
            sequence: 1,
            generation: 4,
            now: 5_000_000_000,
            speed: Some(0.5),
            spec: Arc::new(spec),
            describe: json!({ "nets": { "GND": { "volts": 0.1 } } }),
            terminals: vec![port],
            screens: BTreeMap::from([("U2".to_owned(), screen)]),
            laid: true,
            unsaved: Some("the disk is full".into()),
            ..Live::default()
        };
        let (mut teller, mut listener) = (Teller::default(), Listener::default());
        let mut send = |live: &Live| {
            let parcel = teller.tell(live);
            let blobs = parcel.blobs.len();
            let heard = listener.hear(Parcel::unpack(&parcel.pack()).unwrap()).unwrap();
            assert_eq!(format!("{heard:?}"), format!("{live:?}"));
            blobs
        };
        assert_eq!(send(&live), 2);
        live.sequence = 2;
        live.running = true;
        assert_eq!(send(&live), 0, "nothing large is new");
        live.terminals[0].received = 4;
        live.terminals[0].tail = Arc::from(*b"abcd");
        assert_eq!(send(&live), 1);
        live.generation = 5;
        live.spec = Arc::default();
        assert_eq!(send(&live), 2, "a board that was built again is told from the start");
    }
}
