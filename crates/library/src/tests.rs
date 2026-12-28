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
    read("test/xy1.toml", "library/test/xy1.toml", text, false)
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
    assert!(library.entries().len() > 100, "{}", library.entries().len());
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
    for entry in library.entries().iter().filter(|entry| !entry.generic) {
        for part in &entry.parts {
            let fits = |rule: &&Rule| {
                let own = library.entries()[rule.entry].id == entry.id;
                let mut by_number = rule.when.iter().filter(|c| own || (c.pins.is_none() && c.footprint.is_empty()));
                by_number
                    .any(|c| c.id.iter().any(|p| pattern::matches(p, part).is_some()) || logic::matches(&c.logic, part).is_some())
            };
            let first = library.rules().iter().find(fits).map(|rule| &library.entries()[rule.entry].id);
            assert_eq!(first, Some(&entry.id), "{part}");
        }
    }
}

#[test]
fn mistakes_are_explained_with_file_line_and_field() {
    assert!(read_text(GOOD).is_ok());
    for (from, to, wanted) in [
        (
            "3 = \"OUT\"",
            "3 = \"VOUT\"",
            "library/test/xy1.toml:18: package[0].pads.3: model Ldo has no pin VOUT. It has: IN, OUT",
        ),
        ("\"Ldo\"", "\"Lod\"", "library/test/xy1.toml:4: model: there is no model Lod. There are: STM32F405"),
        (
            "dropout = { value = 0.2, source = \"7.5\" }\n",
            "",
            "library/test/xy1.toml:4: model: model Ldo needs the figure dropout",
        ),
        ("source = \"7.5\" }\ndropout", "source = \"\" }\ndropout", "library/test/xy1.toml:11: rules.volts"),
        ("https://", "", "library/test/xy1.toml:8: datasheet[0].url: is no web address"),
        ("{ id = [\"XY1*\"] }", "{ pins = 3 }", "library/test/xy1.toml:21: match[0].when[0]: would match every part"),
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
    assert!(text.starts_with("library/test/xy1.toml: TOML parse error at line 11"), "{text}");
    let text = complaint("status =", "statsu =");
    assert!(text.contains("line 3") && text.contains("statsu"), "{text}");
}

#[test]
fn a_users_folder_adds_and_replaces() {
    let folder = std::env::temp_dir().join(format!("boardsim-library-{}", std::process::id()));
    let write = |name: &str, text: &str| {
        let path = folder.join(name);
        std::fs::create_dir_all(path.parent().unwrap_or(&folder))
            .and_then(|()| std::fs::write(&path, text))
            .unwrap_or_else(|e| panic!("{e}"));
    };
    write("regulators/xy1.toml", GOOD);
    // the same id as a built-in entry, with another figure
    write("ams1117.toml", &GOOD.replace("XY1*", "AMS1117-3.3*").replace("value = 0.2", "value = 0.9"));
    let opened = Library::open(std::slice::from_ref(&folder));
    write("broken.toml", "name = 3");
    let broken = Library::open(std::slice::from_ref(&folder));
    std::fs::remove_dir_all(&folder).unwrap_or_else(|e| panic!("{e}"));

    let library = opened.unwrap_or_else(|why| panic!("{why}"));
    let built_in = Library::built_in().unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(library.entries().len(), built_in.entries().len() + 1);
    let added = library.entry("xy1").unwrap_or_else(|| panic!("not added"));
    assert!(added.user && added.category == "regulators");
    let replaced = library.entry("ams1117").unwrap_or_else(|| panic!("gone"));
    assert_eq!(replaced.rules["dropout"].value, serde_json::json!(0.9));
    assert!(broken.is_err_and(|why| why.contains("broken.toml") && why.contains("line 1")));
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
