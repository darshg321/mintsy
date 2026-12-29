//! `UsbStick`: a memory stick. "BOT" is the USB Mass Storage Class Bulk-Only Transport specification, revision 1.0; the
//! commands are those of the SCSI transparent command set (SPC-2 and SBC).
use super::engine::{Function, Setup, configuration_descriptor, device_descriptor};
use super::gadget::Gadget;
use board::{Ctx, Kind, Ns, PartSpec, Setting, Severity};
use sd_card::{Store, fill_from_folder, home};
use serde_json::{Value, json};
use std::path::Path;

const PACKET: usize = 64;
const BLOCK: usize = 512;
pub(super) const MILLIAMPS: u16 = 200;
/// BOT 5.1 and 5.2
const COMMAND_SIGNATURE: [u8; 4] = *b"USBC";
const STATUS_SIGNATURE: [u8; 4] = *b"USBS";
/// Sense keys: not ready, illegal request.
const ILLEGAL_REQUEST: u8 = 5;

enum Stage {
    Command,
    /// Data to the host: what is buffered, blocks still to read, and bytes the host expects altogether.
    Send {
        data: Vec<u8>,
        at: usize,
        block: u64,
        blocks: u32,
    },
    Receive {
        block: u64,
        blocks: u32,
        data: Vec<u8>,
    },
    /// The host sends data that nobody wants.
    Discard,
    Status,
}

pub(super) struct Stick {
    store: Store,
    stage: Stage,
    tag: [u8; 4],
    /// Bytes the host asked for that have not moved.
    residue: u32,
    failed: bool,
    /// Sense key and additional code of the last failure.
    sense: (u8, u8),
    reads: u64,
    writes: u64,
    /// Where its contents come from, and what went wrong with that.
    source: String,
    trouble: Option<String>,
}

impl Stick {
    /// BOT figure 2: one command with its block.
    fn command(&mut self, wrapper: &[u8]) -> bool {
        if wrapper.len() != 31 || wrapper[..4] != COMMAND_SIGNATURE || wrapper[13] != 0 || !(1..=16).contains(&wrapper[14]) {
            return false; // BOT 6.6.1: the endpoints stall until a reset
        }
        self.tag.copy_from_slice(&wrapper[4..8]);
        let expected = u32::from_le_bytes([wrapper[8], wrapper[9], wrapper[10], wrapper[11]]);
        let inward = wrapper[12] & 0x80 != 0;
        let command = &wrapper[15..31];
        let word = |at: usize| u32::from_be_bytes([command[at], command[at + 1], command[at + 2], command[at + 3]]);
        let blocks = u32::from(u16::from_be_bytes([command[7], command[8]]));
        let last = (self.store.sectors() - 1).min(u64::from(u32::MAX)) as u32;
        (self.residue, self.failed) = (expected, false);
        let mut answer = None;
        match command[0] {
            // test unit ready, prevent removal, start and stop, verify, synchronize cache
            0x00 | 0x1E | 0x1B | 0x2F | 0x35 => self.sense = (0, 0),
            0x03 => {
                let mut sense = vec![0; 18];
                (sense[0], sense[2], sense[7], sense[12]) = (0x70, self.sense.0, 10, self.sense.1);
                self.sense = (0, 0);
                answer = Some(sense);
            }
            0x12 => {
                let mut inquiry = vec![0, 0x80, 4, 2, 31, 0, 0, 0]; // a removable disk
                inquiry.extend(b"BoardSimMemory Stick    0100");
                answer = Some(inquiry);
            }
            0x1A => answer = Some(vec![3, 0, 0, 0]),
            0x23 => {
                let mut formats = vec![0, 0, 0, 8];
                formats.extend((last.saturating_add(1)).to_be_bytes());
                formats.extend([2, 0, 2, 0]); // formatted, 512 bytes
                answer = Some(formats);
            }
            0x25 => {
                let mut capacity = last.to_be_bytes().to_vec();
                capacity.extend((BLOCK as u32).to_be_bytes());
                answer = Some(capacity);
            }
            0x28 | 0x2A => {
                let block = u64::from(word(2));
                if block + u64::from(blocks) > self.store.sectors() {
                    self.fail(0x21); // address out of range
                } else if blocks > 0 && command[0] == 0x28 {
                    self.stage = Stage::Send { data: Vec::new(), at: 0, block, blocks };
                    return true;
                } else if blocks > 0 {
                    self.stage = Stage::Receive { block, blocks, data: Vec::with_capacity(BLOCK) };
                    return true;
                }
            }
            _ => self.fail(0x20), // unknown command
        }
        self.stage = match answer {
            Some(mut data) if inward => {
                data.truncate(expected as usize);
                Stage::Send { data, at: 0, block: 0, blocks: 0 }
            }
            // BOT 6.7: when the host expects data and there are none, a short packet tells it
            _ if expected > 0 && inward => Stage::Send { data: Vec::new(), at: 0, block: 0, blocks: 0 },
            _ if expected > 0 => Stage::Discard,
            _ => Stage::Status,
        };
        true
    }
    fn fail(&mut self, code: u8) {
        (self.failed, self.sense) = (true, (ILLEGAL_REQUEST, code));
    }
}

impl Function for Stick {
    fn descriptor(&self, kind: u8, _interface: bool) -> Option<Vec<u8>> {
        // bulk-only transport of SCSI commands; endpoint 1 in, endpoint 2 out
        const INTERFACE: [u8; 23] = [9, 4, 0, 0, 2, 8, 6, 0x50, 0, 7, 5, 0x81, 2, 64, 0, 0, 7, 5, 0x02, 2, 64, 0, 0];
        match kind {
            1 => Some(device_descriptor(64, 3)),
            2 => Some(configuration_descriptor(MILLIAMPS, &INTERFACE)),
            _ => None,
        }
    }
    fn string(&self, index: u8) -> Option<String> {
        // BOT 4.1.1: at least twelve hexadecimal digits
        ["BoardSim", "Memory Stick", "000020261227"].get(usize::from(index) - 1).map(|text| (*text).to_owned())
    }
    fn reset(&mut self) {
        (self.stage, self.sense) = (Stage::Command, (0, 0));
    }
    fn request(&mut self, setup: Setup, _data: &[u8], _now: Ns) -> Option<Vec<u8>> {
        match (setup.kind, setup.request) {
            (0xA1, 0xFE) => Some(vec![0]), // one unit
            (0x21, 0xFF) => {
                self.reset();
                Some(Vec::new())
            }
            _ => None,
        }
    }
    fn offer(&mut self, _endpoint: u8, _now: Ns) -> Option<Vec<u8>> {
        match &mut self.stage {
            Stage::Send { data, at, block, blocks } => {
                if *at == data.len() && *blocks > 0 {
                    let mut sector = [0; BLOCK];
                    self.store.read(*block, &mut sector);
                    self.reads += 1;
                    (*data, *at, *block, *blocks) = (sector.to_vec(), 0, *block + 1, *blocks - 1);
                }
                let piece = data[*at..data.len().min(*at + PACKET)].to_vec();
                *at += piece.len();
                self.residue = self.residue.saturating_sub(piece.len() as u32);
                let more = *at < data.len() || *blocks > 0;
                // a full packet that is not all the host waits for needs a short one after it
                if self.residue == 0 || (!more && piece.len() < PACKET) {
                    self.stage = Stage::Status;
                }
                Some(piece)
            }
            Stage::Status => {
                let mut status = STATUS_SIGNATURE.to_vec();
                status.extend(self.tag);
                status.extend(self.residue.to_le_bytes());
                status.push(u8::from(self.failed));
                self.stage = Stage::Command;
                Some(status)
            }
            Stage::Command | Stage::Receive { .. } | Stage::Discard => None,
        }
    }
    fn accept(&mut self, _endpoint: u8, data: &[u8], _now: Ns) -> bool {
        match &mut self.stage {
            Stage::Command => return self.command(data),
            Stage::Receive { block, blocks, data: sector } => {
                self.residue = self.residue.saturating_sub(data.len() as u32);
                sector.extend(data);
                if sector.len() >= BLOCK {
                    if let Ok(whole) = <&[u8; BLOCK]>::try_from(&sector[..BLOCK]) {
                        self.store.write(*block, whole);
                        self.writes += 1;
                    }
                    sector.clear();
                    (*block, *blocks) = (*block + 1, *blocks - 1);
                }
                if *blocks == 0 || self.residue == 0 {
                    self.stage = Stage::Status;
                }
            }
            Stage::Discard => {
                self.residue = self.residue.saturating_sub(data.len() as u32);
                if self.residue == 0 || data.len() < PACKET {
                    self.stage = Stage::Status;
                }
            }
            Stage::Send { .. } | Stage::Status => return false,
        }
        true
    }
}

impl Stick {
    pub fn new(spec: &PartSpec) -> Self {
        let sectors = (spec.param_f64("size_mb", 1024.0).max(1.0) * 2048.0) as u64;
        let (image, folder) = (spec.param_str("image", ""), spec.param_str("folder", ""));
        let mut source = "blank".to_owned();
        let mut store = Store::blank(sectors);
        let filled = match (image, folder) {
            ("", "") => Ok(()),
            ("", folder) => fill_from_folder(&mut store, &home(Path::new(folder))).map(|_| folder.clone_into(&mut source)),
            (image, _) => Store::open(&home(Path::new(image)), sectors).map(|opened| {
                store = opened;
                image.clone_into(&mut source);
            }),
        };
        let (stage, sense) = (Stage::Command, (0, 0));
        Self { store, stage, tag: [0; 4], residue: 0, failed: false, sense, reads: 0, writes: 0, source, trouble: filled.err() }
    }
}

impl Gadget for Stick {
    fn start(&mut self, ctx: &mut Ctx) {
        if let Some(why) = &self.trouble {
            let name = ctx.reference();
            ctx.report(Severity::Error, Kind::Program, &[&name], || format!("{name} is blank: {why}"));
        }
    }
    fn describe(&self) -> Value {
        json!({
            "contents": self.source, "size_mb": self.store.sectors() / 2048, "blocks_read": self.reads, "blocks_written": self.writes,
            "leaves_out": "access times, suspend",
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::text("save", "Save its contents to a file")]
    }
    fn set(&mut self, _ctx: &mut Ctx, key: &str, value: &Value, _ready: bool) -> Result<(), String> {
        if key != "save" {
            return Err(format!("no setting named {key}"));
        }
        let path = value.as_str().filter(|path| !path.is_empty()).ok_or("save needs the name of a file")?;
        self.store.save(&home(Path::new(path)))
    }
}
