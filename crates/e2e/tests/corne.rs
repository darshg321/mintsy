//! A Corne V4.1, two halves joined by a cable, runs QMK unchanged. The half with the USB cable finds out that it speaks for both, asks the
//! other one over a single wire, and types what is pressed on either. `tools/fetch-board.sh corne` and `tools/build-corne.sh` get what
//! this test needs.
//!
//! The keyboard stays inside this test on purpose: plugged into the kernel it would type into somebody's window.
#![allow(clippy::unwrap_used)]
use board::Ns;
use kicad::{Source, load_board};
use machine::Machine;
use serde_json::json;
use usb::{Computer, Transfer};

const MS: Ns = 1_000_000;

struct Keyboard {
    machine: Machine,
    computer: Computer,
    device: usize,
    endpoint: u8,
    packet: usize,
    asked: u64,
}

impl Keyboard {
    fn new() -> Option<Self> {
        if !e2e::is_here("corne") {
            return None;
        }
        let loaded = load_board(&e2e::board("corne"), Source::Schematic, &[]).unwrap();
        let mut machine = Machine::new(&loaded.spec, linked::model, &loaded.programs).unwrap();
        let mut computer = Computer::new(&mut machine, ["U1", "rU1"]);
        computer.run_for(&mut machine, 3_000 * MS).unwrap();
        let devices: Vec<_> = computer.devices().map(|(at, part, device)| (at, part.to_owned(), device.clone())).collect();
        let [(device, part, keyboard)] = &devices[..] else { panic!("{devices:?}: {:#}", machine.status()) };
        // of QMK: keyboards/crkbd/info.json and the version of the board
        assert_eq!(
            (part.as_str(), keyboard.vendor, keyboard.product, keyboard.name.as_str()),
            ("U1", 0x4653, 0x0004, "Corne v4")
        );
        // class 3, boot interface, keyboard (HID 1.11, 4.2 and 4.3)
        let interface = keyboard.interfaces.iter().find(|interface| interface.class == [3, 1, 1]).expect("a keyboard");
        let input = interface.endpoints.iter().find(|endpoint| endpoint.address & 0x80 != 0).unwrap();
        let (device, endpoint, packet) = (*device, input.address, input.packet);
        let mut keyboard = Self { machine, computer, device, endpoint, packet, asked: 0 };
        keyboard.ask();
        Some(keyboard)
    }
    /// What its driver does: always one transfer waiting.
    fn ask(&mut self) {
        self.asked += 1;
        assert!(self.computer.submit(
            self.device,
            self.asked,
            self.endpoint,
            Transfer::input(self.endpoint, self.packet, self.packet)
        ));
    }
    /// The keys that it reports down within this time, in the order in which they came. The eight modifiers have codes too, from E0h on (HID
    /// usage tables, chapter 10).
    fn typed(&mut self, ms: u64) -> Vec<u8> {
        let mut keys = Vec::new();
        for _ in 0..ms {
            self.computer.run_for(&mut self.machine, MS).unwrap();
            for (_, (_, report)) in self.computer.take_finished() {
                // modifiers, a reserved byte, six keys (HID 1.11, appendix B)
                let report = report.unwrap();
                assert_eq!(report.len(), 8, "{report:?}");
                keys.extend((0..8).filter(|bit| report[0] >> bit & 1 != 0).map(|bit| 0xE0 + bit));
                keys.extend(report[2..].iter().filter(|key| **key != 0));
                self.ask();
            }
        }
        keys
    }
    fn press(&mut self, switch: &str) -> Vec<u8> {
        self.machine.board().set(switch, "closed", &json!(true)).unwrap();
        let down = self.typed(40);
        self.machine.board().set(switch, "closed", &json!(false)).unwrap();
        assert_eq!(self.typed(40), Vec::<u8>::new(), "{switch} is let go");
        down
    }
}

#[test]
fn both_halves_type() {
    let Some(mut keyboard) = Keyboard::new() else { return };
    assert_eq!(keyboard.typed(100), Vec::<u8>::new(), "nobody has pressed anything");
    // the first layer of keyboards/crkbd/keymaps/default/keymap.c; the two keys that change the layer type nothing
    let letters = |text: &str| text.bytes().map(|letter| letter - b'a' + 4).collect::<Vec<_>>();
    let (tab, space, escape, enter, backspace) = (43, 44, 41, 40, 42);
    let (control, shift, command, right_alt) = (0xE0, 0xE1, 0xE3, 0xE6);
    let left = [letters("qwertasdfgzxcvb"), vec![tab, control, shift, command, space]].concat();
    // the last four are ; ' , . /
    let right = [letters("yuiophjklnm"), vec![backspace, escape, enter, right_alt, 51, 52, 54, 55, 56]].concat();
    for (half, mut wanted) in [("", left), ("r", right)] {
        let mut typed: Vec<u8> = (1..=21).flat_map(|number| keyboard.press(&format!("{half}SW{number}"))).collect();
        typed.sort_unstable();
        wanted.sort_unstable();
        assert_eq!(typed, wanted, "half {half:?}");
    }
}
