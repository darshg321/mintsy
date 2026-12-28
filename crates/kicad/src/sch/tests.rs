//! The same small project in the formats of `KiCad` 7, 8, 9 and 10, in `tests/files`. Next to each is what `KiCad` 10.0.8 says
//! about it: parts and nets of its own export. It has units and body styles, turned and mirrored symbols, a changed symbol,
//! old and new supply pins, buses, a page that is used twice, and in the last format what is new there.
use super::*;

const FORMATS: [&str; 4] = ["kicad7", "kicad8", "kicad9", "kicad10"];

fn file(format: &str, name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files").join(format).join(name)
}

fn ours(format: &str) -> Netlist {
    read(&file(format, "small.kicad_sch"), None).unwrap()
}

fn part<'a>(netlist: &'a Netlist, reference: &str) -> &'a Component {
    netlist.components.iter().find(|part| part.reference == reference).unwrap()
}

fn net<'a>(netlist: &'a Netlist, reference: &str, pad: &str) -> &'a str {
    part(netlist, reference).pins.iter().find(|pin| pin.number == pad).unwrap().net.as_deref().unwrap_or("-")
}

#[test]
fn every_format_gives_the_netlist_of_kicad() {
    for format in FORMATS {
        let ours = ours(format);
        let theirs = Netlist::parse(&std::fs::read_to_string(file(format, "small.net")).unwrap()).unwrap();
        assert_eq!(ours.nets, theirs.nets, "{format}: names, and their order");
        assert_eq!(ours.components.len(), theirs.components.len(), "{format}");
        for (own, part) in ours.components.iter().zip(&theirs.components) {
            let texts = |part: &Component| {
                let Component { reference, value, footprint, description, fields, fitted, .. } = part.clone();
                (reference, value, footprint, description, fields, fitted)
            };
            assert_eq!(texts(own), texts(part), "{format}");
            // KiCad drops the library of a symbol that was changed on its page
            assert!(own.symbol == part.symbol || part.symbol == ":R_1" && own.symbol == "Device:R", "{format}: {}", own.symbol);
            let pin = |pin: &Pin| {
                // one drawn pin that is several pads: KiCad gives those without a name their number
                let function = if pin.function == pin.number { String::new() } else { pin.function.clone() };
                (pin.number.clone(), function, pin.kind.clone(), pin.net.clone())
            };
            let pins = |part: &Component| part.pins.iter().map(pin).collect::<Vec<_>>();
            assert_eq!(pins(own), pins(part), "{format}: {}", own.reference);
        }
        assert!(ours.notes.is_empty(), "{format}: {:?}", ours.notes);
    }
}

/// The file above could be wrong in the same way as the reader. These are read off the drawing.
#[test]
fn the_small_project_is_what_was_drawn() {
    for format in FORMATS {
        let netlist = ours(format);
        assert_eq!((part(&netlist, "R1").value.as_str(), part(&netlist, "R14").value.as_str()), ("4k7", "Left 2"), "variables");
        assert_eq!(part(&netlist, "R24").value, "Right 3");
        assert!(!part(&netlist, "R2").fitted && part(&netlist, "R1").fitted);
        assert!(!netlist.components.iter().any(|part| part.reference == "OFF1" || part.reference.starts_with('#')));
        assert_eq!(net(&netlist, "U1", "1"), net(&netlist, "R3", "2"), "a global label, and a resistor that is turned");
        assert_eq!(net(&netlist, "U1", "2"), "Net-(U1A-OUT)");
        assert_eq!(net(&netlist, "U1", "4"), net(&netlist, "U1", "2"), "a mirrored unit in its other body style");
        assert_eq!((net(&netlist, "U1", "8"), net(&netlist, "U2", "5")), ("GND", "+3V3"), "hidden pins");
        assert_eq!(part(&netlist, "U2").pins[0].function, "SCK", "another function of the pin was chosen");
        assert_ne!(net(&netlist, "R4", "1"), net(&netlist, "U2", "1"), "wires that cross are not joined");
        assert_eq!(net(&netlist, "U2", "4"), "-", "a pin that has to stay open");
        assert_eq!(net(&netlist, "J1", "1"), net(&netlist, "R10", "1"), "through a bus into a page ...");
        assert_eq!(net(&netlist, "J1", "1"), net(&netlist, "R20", "1"), "... that is there twice");
        assert_ne!(net(&netlist, "R10", "2"), net(&netlist, "R20", "2"));
        assert_eq!(net(&netlist, "J1", "3"), net(&netlist, "R31", "2"), "a group of nets with an alias");
        if format == "kicad10" {
            assert_eq!(net(&netlist, "JP1", "3"), net(&netlist, "R6", "2"), "pins that are joined inside the part");
            assert_eq!(net(&netlist, "J2", "S4"), "/SHELL", "one pin for several pads");
            assert_eq!(net(&netlist, "R6", "1"), "/VLOCAL", "a supply of one sheet");
            assert!(!part(&netlist, "R7").fitted, "in an area that is not populated");
        }
    }
}

#[test]
fn a_design_variant_changes_parts() {
    let path = file("kicad10", "small.kicad_sch");
    let part_of = |variant| part(&read(&path, variant).unwrap(), "R8").clone();
    let (drawn, cheap) = (part_of(None), part_of(Some("Cheap")));
    assert_eq!((drawn.value.as_str(), drawn.fitted), ("8k", true));
    assert_eq!((cheap.value.as_str(), cheap.fitted), ("9k", false));
    let why = read(&path, Some("Chaep")).unwrap_err().to_string();
    assert_eq!(why, "the schematic has no variant 'Chaep'; it has Cheap");
}

/// A folder for one test, gone afterwards.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("boardsim-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn read(&self, pages: &[(&str, &str)]) -> Result<Netlist> {
        for (name, text) in pages {
            std::fs::write(self.0.join(name), text).unwrap();
        }
        read(&self.0.join(pages[0].0), None)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn what_is_missing_is_said_and_the_rest_is_read() {
    let folder = Folder::new("missing");
    let sheet = |name: &str, file: &str| {
        format!(r#"(sheet (at 0 0) (size 1 1) (uuid "{name}") (property "Sheetname" "{name}") (property "Sheetfile" "{file}"))"#)
    };
    let symbol = r#"(symbol (lib_id "x:Gone") (at 0 0 0) (uuid "s") (property "Reference" "U7") (property "Value" "x"))"#;
    let page = format!(
        r#"(kicad_sch (version 20990101) (generator_version "19.0") (uuid "u") (lib_symbols) {symbol} (new_thing (at 1 1)) {} {})"#,
        sheet("Gone", "gone.kicad_sch"),
        sheet("Itself", "a.kicad_sch")
    );
    let notes = folder.read(&[("a.kicad_sch", &page)]).unwrap().notes.join("\n");
    for part in
        ["KiCad 19.0", "'Gone' is empty: there is no /", "'Itself' shows the page it is drawn on", "U7 is left out", "x:Gone"]
    {
        assert!(notes.contains(part), "{part}: {notes}");
    }
}

#[test]
fn damaged_files_are_explained_with_file_and_line() {
    let folder = Folder::new("damaged");
    let page = |body: &str| format!("(kicad_sch (version 20250114)\n(uuid \"u\")\n{body})");
    for (text, why) in [
        (String::new(), "the file is empty"),
        ("PK\u{3}\u{4}".to_owned(), "line 1: expected '('"),
        ("(kicad_pcb (version 1))".to_owned(), "not a KiCad schematic (it starts with 'kicad_pcb')"),
        (page("(wire (pts (xy 1 2) (xy 3"), "cut off"),
        (page("(wire (pts))"), "line 3: 'wire' without ends"),
        (page("(junction (at 1 x))"), "line 3: 'at' needs numbers"),
        (page("(symbol (at 1 2 0))"), "line 3: 'symbol' without 'lib_id'"),
        (page("(symbol (lib_id \"a\") (at 1 2 45))"), "turned by 45 degrees"),
        (page("(sheet (at 1 2))"), "without the name of its file"),
        (page("(lib_symbols (symbol \"a\"\n(symbol \"a_x\")))"), "line 4: 'a_x' is no unit"),
    ] {
        let error = format!("{:#}", folder.read(&[("a.kicad_sch", &text)]).unwrap_err());
        assert!(error.contains("a.kicad_sch: ") && error.contains(why), "{error}");
        assert!(!error.contains('\n'), "one sentence: {error}");
    }
}

/// Cut off anywhere, and with bytes changed at random: an answer or a sentence, but no panic and no endless work.
#[test]
fn no_damage_makes_it_panic() {
    let folder = Folder::new("fuzz");
    let mut state = 1u64;
    let mut random = |limit: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) as usize % limit
    };
    let pages = ["small.kicad_sch", "part.kicad_sch", "link.kicad_sch", "small.kicad_pro"];
    let texts = pages.map(|name| std::fs::read(file("kicad10", name)).unwrap());
    let alphabet = b"()\"\\ \n0123456789-.[]{}$@~/xyz\xff";
    let mut read_well = 0;
    for round in 0..400 {
        // brackets and quotes end most files early; without them the damage gets further
        let alphabet = if round % 2 == 0 { &alphabet[..] } else { &b"0123456789-.xyz@~/"[..] };
        for (name, text) in pages.iter().zip(&texts) {
            let mut text = text.clone();
            if round % 4 == 0 {
                text.truncate(random(text.len()));
            }
            for _ in 0..if round % 2 == 0 { random(30) } else { random(4) } {
                let at = random(text.len().max(1));
                match if round % 2 == 0 { random(3) } else { 2 } {
                    0 => text.insert(at.min(text.len()), alphabet[random(alphabet.len())]),
                    1 => text.truncate(text.len().max(1) - 1),
                    _ => text.iter_mut().skip(at).take(1).for_each(|byte| *byte = alphabet[random(alphabet.len())]),
                }
            }
            std::fs::write(folder.0.join(name), text).unwrap();
        }
        read_well += usize::from(read(&folder.0.join(pages[0]), None).is_ok());
    }
    assert!((20..380).contains(&read_well), "{read_well} of 400 were readable: the damage is too heavy or too light");
}
