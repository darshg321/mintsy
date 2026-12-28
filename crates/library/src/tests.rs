use super::*;

const GOOD: &str = r#"name = "XY1"
description = "A test part"
status = "tested"
model = "Ldo"

[[datasheet]]
title = "DS1"
url = "https://example.com/ds1.pdf"

[rules]
volts = { value = 3.3, source = "7.5" }
dropout = { value = 0.2, source = "7.5" }
vin_min = { value = 2.0, source = "7.3" }
vin_max = { value = 6.0, source = "7.3" }

[[package]]
footprint = ["*SOT-23*"]
pads = { 1 = "IN", 2 = "GND", 3 = "OUT" }

[[match]]
when = [{ id = ["XY1*"] }]
"#;

fn read_text(text: &str) -> Result<Entry, String> {
    read("test/xy1", "library/test/xy1/part.toml", text, false).map_err(|head| head.problem.expect("a reason").to_string())
}
/// The complaint about `GOOD` with one thing changed.
fn complaint(from: &str, to: &str) -> String {
    assert!(GOOD.contains(from), "{from}");
    read_text(&GOOD.replacen(from, to, 1)).err().unwrap_or_else(|| panic!("{to:?} was accepted"))
}

#[test]
fn every_built_in_entry_is_complete() {
    linked::register();
    let library = Library::built_in().unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(library.problems().next(), None);
    assert!(library.heads().count() > 100);
    for entry in library.entries() {
        let file = &entry.file;
        assert!(
            !entry.description.is_empty() && (!entry.leaves_out.is_empty() || entry.generic),
            "{file}: what does it leave out?"
        );
        let module = models::find(&entry.model).is_some_and(|model| model.external);
        if entry.generic || module {
            assert_eq!(entry.status, Trust::Assumed, "{file}");
            continue;
        }
        assert!(!entry.datasheet.is_empty() && !entry.manufacturer.is_empty(), "{file}");
        for sheet in &entry.datasheet {
            assert_eq!(sheet.sha256.len(), 64, "{file}: {}", sheet.title);
        }
        // what people would type finds it
        for part in &entry.parts {
            assert!(library.search(part).iter().any(|found| found.id == entry.id), "{file}: {part} is not found");
        }
    }
    // each family that can be recognised has an entry
    for family in logic::FAMILIES {
        assert!(library.family(family).is_some(), "no entry for the {family} family");
    }
}

/// The part numbers an entry claims must be recognised by its own match, not by an earlier entry. Entries that also ask
/// for a pin count or footprint (a module named like its chip) do not take the number from others.
#[test]
fn part_numbers_lead_to_their_entry() {
    let library = Library::built_in().unwrap_or_else(|why| panic!("{why}"));
    for entry in library.entries().filter(|entry| !entry.generic) {
        for part in &entry.parts {
            let fits = |(found, rule): &(&Entry, &Rule)| {
                let own = found.id == entry.id;
                let mut by_number = rule.when.iter().filter(|c| own || (c.pins.is_none() && c.footprint.is_empty()));
                by_number
                    .any(|c| c.id.iter().any(|p| pattern::matches(p, part).is_some()) || logic::matches(&c.logic, part).is_some())
            };
            let first = library.rules().find(fits).map(|(found, _)| &found.id);
            assert_eq!(first, Some(&entry.id), "{part}");
        }
    }
}

/// The shortcut must give what trying everything gives.
#[test]
fn no_way_is_overlooked() {
    let library = Library::built_in().unwrap();
    let mut texts: Vec<&str> = library.heads().flat_map(|head| &head.parts).map(String::as_str).collect();
    texts.extend([
        "",
        "?",
        "10k",
        "Crystal_16MHz",
        "OLED 128x64",
        "sn74hc595pw",
        "74LVC1G08",
        "CD4017",
        "x",
        "SSD1306",
        "ams1117-3.3",
    ]);
    let fits = |way: &Way, text: &str| {
        library.when(way).iter().any(|c| {
            let by_logic = logic::matches(&c.logic, text).is_some();
            by_logic || c.logic.is_empty() && (c.id.is_empty() || c.id.iter().any(|p| pattern::matches(p, text).is_some()))
        })
    };
    let mut tried = 0;
    for text in &texts {
        let ways: Vec<_> = library.ways([*text].into_iter()).map(|way| (way.item, way.number)).collect();
        let all = library.ways.iter().filter(|way| fits(way, text)).map(|way| (way.item, way.number));
        let short = library.ways([*text].into_iter()).filter(|way| fits(way, text)).map(|way| (way.item, way.number));
        assert_eq!(short.collect::<Vec<_>>(), all.collect::<Vec<_>>(), "{text}");
        tried += ways.len();
    }
    assert!(tried < texts.len() * library.ways.len() / 3, "{tried} of {}", texts.len() * library.ways.len());
}

#[test]
fn mistakes_are_explained_with_file_line_and_field() {
    assert!(read_text(GOOD).is_ok());
    for (from, to, wanted) in [
        (
            "3 = \"OUT\"",
            "3 = \"VOUT\"",
            "library/test/xy1/part.toml:18: package[0].pads.3: model Ldo has no pin VOUT. It has: IN, OUT",
        ),
        ("\"Ldo\"", "\"Lod\"", "library/test/xy1/part.toml:4: model: there is no model Lod. There are: STM32F405"),
        (
            "dropout = { value = 0.2, source = \"7.5\" }\n",
            "",
            "library/test/xy1/part.toml:4: model: model Ldo needs the figure dropout",
        ),
        ("source = \"7.5\" }\ndropout", "source = \"\" }\ndropout", "library/test/xy1/part.toml:11: rules.volts"),
        ("https://", "", "library/test/xy1/part.toml:8: datasheet[0].url: is no web address"),
        ("{ id = [\"XY1*\"] }", "{ pins = 3 }", "library/test/xy1/part.toml:21: match[0].when[0]: would match every part"),
        ("[[match]]\nwhen = [{ id = [\"XY1*\"] }]\n", "", "match: is missing"),
        (
            "[[datasheet]]\ntitle = \"DS1\"\nurl = \"https://example.com/ds1.pdf\"\n",
            "",
            "Without one the status can only be \"assumed\"",
        ),
    ] {
        let text = complaint(from, to);
        assert!(text.contains(wanted), "{to:?} gives: {text}");
    }
    // toml's own errors show the place too
    let text = complaint("volts = {", "volts = [");
    assert!(text.starts_with("library/test/xy1/part.toml:11: "), "{text}");
    let text = complaint("status =", "statsu =");
    assert!(text.contains(":3: ") && text.contains("statsu"), "{text}");
}

/// A library folder of a user, gone at the end of the test.
struct Folder(Shelf);
impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("boardsim-library-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        Self(Shelf { folder, user: true, index: true })
    }
    /// Written ten seconds ago, unless another time is wanted.
    fn write(&self, name: &str, text: &str, seconds_ago: u64) {
        let path = self.0.folder.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(seconds_ago)).unwrap();
    }
    fn open(&self) -> Library {
        Library::open(std::slice::from_ref(&self.0)).unwrap_or_else(|why| panic!("{why}"))
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0.folder);
    }
}

#[test]
fn a_users_folder_adds_and_replaces() {
    let folder = Folder::new("adds");
    folder.write("regulators/xy1/part.toml", GOOD, 10);
    // the same id as an entry of the program, with another figure
    folder.write("ams1117/part.toml", &GOOD.replace("XY1*", "AMS1117-3.3*").replace("value = 0.2", "value = 0.9"), 10);
    let library = folder.open();
    assert_eq!(library.heads().count(), Library::built_in().unwrap().heads().count() + 1);
    let added = library.entry("xy1").unwrap();
    assert!(added.user && added.category == "regulators");
    assert_eq!(library.entry("ams1117").unwrap().rules["dropout"].value, serde_json::json!(0.9));
}

/// One bad file must not keep every board from loading, and its part must not be taken for something else.
#[test]
fn a_mistake_is_kept_with_its_entry() {
    let folder = Folder::new("mistakes");
    folder.write("a/bad/part.toml", "name = 3", 10);
    folder.write("a/ams1117/part.toml", &GOOD.replace("3 = \"OUT\"", "3 = \"VOUT\"").replace("XY1*", "AMS1117-3.3*"), 10);
    folder.write("a/xy1/part.toml", GOOD, 10);
    folder.write("b/xy1/part.toml", GOOD, 10);
    folder.write("b/loose.toml", GOOD, 10);
    // twice, because an index is there the second time
    for _ in 0..2 {
        let library = folder.open();
        let problem = |id: &str| library.head(id).unwrap().problem.clone().unwrap();
        assert_eq!((problem("bad").line, library.entry("bad").is_none()), (1, true));
        assert_eq!((problem("ams1117").line, problem("ams1117").field.as_str()), (18, "package[0].pads.3"));
        assert!(problem("xy1").message.contains("b/xy1/part.toml"), "{}", problem("xy1"));
        assert!(problem("loose").message.contains("b/loose/part.toml"), "{}", problem("loose"));
        assert_eq!(library.problems().count(), 4);
        // it still says which part it is for
        let way = library.ways(["AMS1117-3.3"].into_iter()).find(|way| library.head_of(way).id == "ams1117").unwrap();
        assert_eq!(library.when(way)[0].id, ["AMS1117-3.3*"]);
        assert!(library.rule(way).is_err());
    }
}

/// Tests and people must not take a missing library for a board without known parts.
#[test]
fn a_library_that_is_not_there_is_an_error() {
    let folder = Folder::new("empty");
    std::fs::create_dir_all(folder.0.folder.join("models")).unwrap();
    let old = Folder::new("old");
    // as entries were once: none of them is read
    old.write("regulators/xy1.toml", GOOD, 10);
    for (own, wanted) in [
        (None, "is not there"),
        (Some(folder.0.folder.clone()), "has no entry"),
        (Some(old.0.folder.clone()), "Move the file to regulators/xy1/part.toml"),
        (Some(folder.0.folder.join("nowhere")), "cannot read the library folder"),
    ] {
        let why = Library::open_from(own, &[]).err().unwrap();
        // "does not exist" is what tests skip a board for
        assert!(why.contains(wanted) && !why.contains("does not exist"), "{why}");
    }
}

#[test]
fn the_index_is_used_and_never_out_of_date() {
    let folder = Folder::new("index");
    let index = folder.0.folder.join(".index.json");
    let description = || folder.open().head("xy1").map(|head| head.description.clone());
    folder.write("a/xy1/part.toml", GOOD, 10);
    assert_eq!(description().as_deref(), Some("A test part"));
    // what it says is believed as long as the file is the same
    let forged = std::fs::read_to_string(&index).unwrap().replace("A test part", "An old part");
    std::fs::write(&index, forged).unwrap();
    assert_eq!(description().as_deref(), Some("An old part"));
    // the same size and another time, then a time so recent that a second change could have the same one
    folder.write("a/xy1/part.toml", &GOOD.replace("A test part", "A next part"), 9);
    assert_eq!(description().as_deref(), Some("A next part"));
    folder.write("a/xy1/part.toml", &GOOD.replace("A test part", "A last part"), 0);
    let time = std::fs::metadata(folder.0.folder.join("a/xy1/part.toml")).unwrap().modified().unwrap();
    assert_eq!(description().as_deref(), Some("A last part"));
    std::fs::write(folder.0.folder.join("a/xy1/part.toml"), GOOD).unwrap();
    std::fs::File::options().write(true).open(folder.0.folder.join("a/xy1/part.toml")).unwrap().set_modified(time).unwrap();
    assert_eq!(description().as_deref(), Some("A test part"));
    // a damaged index, one of another program, and entries that are gone
    std::fs::write(&index, "{").unwrap();
    assert_eq!(description().as_deref(), Some("A test part"));
    let other = std::fs::read_to_string(&index).unwrap().replace("A test part", "Foreign").replace(board::FINGERPRINT, "0");
    std::fs::write(&index, other).unwrap();
    assert_eq!(description().as_deref(), Some("A test part"));
    std::fs::remove_dir_all(folder.0.folder.join("a")).unwrap();
    assert_eq!(description(), None);
    assert!(!std::fs::read_to_string(&index).unwrap().contains("xy1"));
    // a folder beside a board gets no index
    std::fs::remove_file(&index).unwrap();
    folder.write("a/xy1/part.toml", GOOD, 10);
    assert!(Library::open(&[Shelf { index: false, ..folder.0.clone() }]).unwrap().entry("xy1").is_some());
    assert!(!index.exists());
}

#[test]
fn searching() {
    let library = Library::built_in().unwrap_or_else(|why| panic!("{why}"));
    let ids = |text: &str| library.search(text).iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>();
    assert_eq!(ids("bmp280"), ["bmp280"]);
    assert_eq!(ids("SN74HC595PW"), ["shift-register-out"]);
    assert_eq!(ids("AMS1117-5.0"), ["ams1117"]);
    assert_eq!(ids("C97521"), ["w25q128"]);
    assert_eq!(ids("hct"), ["hct"]);
    assert!(ids("barometric").contains(&"bmp280"));
    assert!(ids("").is_empty() && ids("nothing like this").is_empty());
}

#[test]
fn figures_come_from_params_first() {
    let mut params = serde_json::Map::new();
    let figure = |params: &serde_json::Map<_, _>| Figures::of("BMP280", params).number("spi_max_hz");
    assert_eq!(figure(&params), 10e6);
    params.insert("spi_max_hz".into(), 5e6.into());
    assert_eq!(figure(&params), 5e6);
    assert_eq!(Figures::of("BMP280", &params).range("supply_vdd"), [1.71, 3.6]);
}
