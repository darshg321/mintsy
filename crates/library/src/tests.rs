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
        ("\"Ldo\"", "\"Lod\"", "library/test/xy1/part.toml:4: model: there is no model Lod. There are: "),
        (
            "dropout = { value = 0.2, source = \"7.5\" }\n",
            "",
            "library/test/xy1/part.toml:4: model: model Ldo needs the figure dropout",
        ),
        ("source = \"7.5\" }\ndropout", "source = \"\" }\ndropout", "library/test/xy1/part.toml:11: rules.volts"),
        (
            "value = 3.3,",
            "value = 3.3, datasheet = \"DS2\",",
            "library/test/xy1/part.toml:11: rules.volts.datasheet: is no title",
        ),
        ("title = \"DS1\"\n", "title = \"DS1\"\nfile = \"../x.pdf\"\n", "library/test/xy1/part.toml:8: datasheet[0].file"),
        ("\"Ldo\"", "\"?\"", "library/test/xy1/part.toml:4: model: is still to be filled in"),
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

/// Somebody tries a part before he has looked up where each figure stands. Nobody may rely on it then, so it is not more than assumed.
#[test]
fn a_part_of_ones_own_can_be_tried_without_sources() {
    let folder = Folder::new("tries");
    let bare = GOOD.replace("volts = { value = 3.3, source = \"7.5\" }", "volts = 3.3");
    assert!(bare.contains("volts = 3.3"), "{bare}");
    folder.write("xy1/part.toml", &bare.replace("\"tested\"", "\"assumed\""), 10);
    folder.write("xy2/part.toml", &bare.replace("XY1", "XY2"), 10);
    let library = folder.open();
    let problem = |id: &str| library.head(id).unwrap().problem.as_ref().map(ToString::to_string);
    assert_eq!(problem("xy1"), None);
    assert_eq!(library.entry("xy1").unwrap().rules["volts"].value, 3.3);
    assert!(problem("xy2").unwrap().contains("needs a source"), "{:?}", problem("xy2"));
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

/// `parts new` leaves question marks, and `parts check` has to name every one of them, once.
#[test]
fn all_open_places_are_named_at_once() {
    let text = GOOD
        .replace("\"Ldo\"", "\"?\"")
        .replace("value = 3.3, source = \"7.5\"", "value = \"?\", source = \"?\", page = 0, quote = \"?\"")
        .replace("3 = \"OUT\"", "3 = \"?\"")
        .replace("https://example.com/ds1.pdf", "?");
    let mut entry: Entry = toml::from_str(&text).unwrap();
    entry.id = "xy1".into();
    let found = problems(&entry, &text);
    let open: Vec<_> =
        found.iter().filter(|p| p.message == "is still to be filled in").map(|p| (p.line, p.field.as_str())).collect();
    assert_eq!(open, [(8, "datasheet[0].url"), (4, "model"), (18, "package[0].pads.3"), (11, "rules.volts")]);
    assert_eq!(found.len(), open.len(), "{found:?}");
}

/// A PDF with one line of text on each page, made here: enough for `pdftotext`.
fn pdf(pages: &[&str]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len()).map(|n| format!("{} 0 R", 4 + 2 * n)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for (n, text) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>",
            5 + 2 * n
        ));
        let stream = format!("BT /F1 12 Tf 50 700 Td ({text}) Tj ET");
        objects.push(format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()));
    }
    let (mut file, mut places) = ("%PDF-1.4\n".to_owned(), Vec::new());
    for (n, object) in objects.iter().enumerate() {
        places.push(file.len());
        file.push_str(&format!("{} 0 obj\n{object}\nendobj\n", n + 1));
    }
    let start = file.len();
    file.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    places.iter().for_each(|place| file.push_str(&format!("{place:010} 00000 n \n")));
    file.push_str(&format!("trailer << /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n", objects.len() + 1));
    file.into_bytes()
}

#[test]
fn an_entry_is_compared_with_its_document() {
    let folder = Folder::new("verify");
    let root = &folder.0.folder;
    let document = pdf(&["Pinout: 1 IN, 2 GND, 3 OUT", "VOUT 3.234 3.3 3.366 V   Dropout 200 250 mV   VIN 2 6 V"]);
    std::fs::create_dir_all(root.join("datasheets")).unwrap();
    std::fs::write(root.join("datasheets/DS1.pdf"), &document).unwrap();
    let cited = GOOD
        .replace("ds1.pdf\"\n", &format!("ds1.pdf\"\nsha256 = \"{}\"\n", sha256::hex(&document)))
        .replace("source = \"7.5\" }\ndropout", "source = \"7.5\", page = 2, quote = \"VOUT ... 3.3 ... V\" }\ndropout")
        .replace("value = 0.2, source = \"7.5\"", "value = 0.2, source = \"7.5\", page = 2, quote = \"Dropout 200 ... mV\"")
        .replace("value = 2.0, source = \"7.3\"", "value = 2.0, source = \"7.3\", page = 2, quote = \"VIN 2 6 V\"")
        .replace("value = 6.0, source = \"7.3\"", "value = 6.0, source = \"7.3\", page = 2, quote = \"VIN 2 6 V\"")
        .replace("footprint = [", "page = 1\nquote = \"1 IN, 2 GND, 3 OUT\"\nfootprint = [");
    let verify = |text: &str| {
        folder.write("a/xy1/part.toml", text, 10);
        let library = folder.open();
        let entry = library.entry("xy1").unwrap_or_else(|| panic!("{:?}", library.problems().collect::<Vec<_>>()));
        Verifier::default().verify(entry, std::slice::from_ref(root))
    };
    let verdict = |found: &Verified, what: &str| {
        found.facts.iter().find(|fact| fact.what == what).map(|fact| (fact.verdict, fact.why.clone())).unwrap()
    };
    if std::process::Command::new("pdftotext").arg("-v").output().is_err() {
        // without it nothing may pass
        assert_eq!(verify(&cited).count(Verdict::ByEye), 5);
        return;
    }
    let good = verify(&cited);
    assert!(good.passed() && good.count(Verdict::Agrees) == 5, "{good:#?}");
    // each mistake is found, and only that
    for (from, to, what, verdict_wanted, why) in [
        ("value = 3.3,", "value = 5.0,", "rules.volts", Verdict::Wrong, "does not have the number 5"),
        ("page = 2, quote = \"VOUT", "page = 1, quote = \"VOUT", "rules.volts", Verdict::Wrong, "page 1 of DS1 does not have"),
        ("page = 2, quote = \"VOUT", "page = 9, quote = \"VOUT", "rules.volts", Verdict::Wrong, "no page 9"),
        ("page = 2, quote = \"VOUT ... 3.3 ... V\"", "page = 0, quote = \"?\"", "rules.volts", Verdict::NotCited, "missing"),
        ("value = 0.2,", "value = 0.19, derived = \"a little less\",", "rules.dropout", Verdict::ByEye, "a little less"),
        ("1 = \"IN\", 2 = \"GND\"", "1 = \"GND\", 2 = \"IN\"", "package[0]", Verdict::Wrong, "pad 1 is GND here and IN"),
        ("quote = \"1 IN, 2 GND, 3 OUT\"", "quote = [\"1 IN\", \"3 OUT\"]", "package[0]", Verdict::ByEye, "pads 2"),
    ] {
        assert!(cited.contains(from), "{from}");
        let found = verify(&cited.replacen(from, to, 1));
        let (is, says) = verdict(&found, what);
        assert!(is == verdict_wanted && says.contains(why), "{to}: {is:?} {says}");
        assert_eq!(found.count(Verdict::Agrees), 4, "{to}");
    }
    // another file under the same name, and none
    std::fs::write(root.join("datasheets/DS1.pdf"), pdf(&["something else"])).unwrap();
    let other = verify(&cited);
    assert!(!other.passed() && other.documents[0].contains("not the file") && other.count(Verdict::Agrees) == 0, "{other:#?}");
    std::fs::remove_file(root.join("datasheets/DS1.pdf")).unwrap();
    assert!(verify(&cited).documents[0].contains("parts fetch xy1"));
}

/// What `fetch` takes and what it refuses; from files, because tests use no network.
#[test]
fn a_document_is_taken_only_if_it_is_the_right_one() {
    let folder = Folder::new("fetch");
    std::fs::create_dir_all(&folder.0.folder).unwrap();
    let (from, to) = (folder.0.folder.join("from"), folder.0.folder.join("datasheets/to.pdf"));
    let sheet = |sha256: String| Datasheet {
        title: "Datasheet XY1 (rev. 2)".into(),
        url: "https://example.com".into(),
        sha256,
        ..Datasheet::default()
    };
    assert_eq!(sheet(String::new()).file_name(), "Datasheet-XY1-rev.-2.pdf");
    let document = pdf(&["one"]);
    let hash = sha256::hex(&document);
    std::fs::write(&from, "<html>Sorry</html>").unwrap();
    assert!(sheet(hash.clone()).accept(&from, &to).unwrap_err().contains("no PDF"));
    std::fs::write(&from, pdf(&["two"])).unwrap();
    assert!(sheet(hash.clone()).accept(&from, &to).unwrap_err().contains("not the one"));
    assert!(!to.exists());
    std::fs::write(&from, &document).unwrap();
    assert_eq!(sheet(hash.clone()).accept(&from, &to), Ok(hash.clone()));
    assert_eq!(sheet(hash.clone()).state(&to), State::Right);
    assert_eq!(sheet(String::new()).accept(&from, &to), Ok(hash));
}

/// Whatever makes a supply says which capacitors it needs, or why nobody knows.
#[test]
fn regulators_say_which_capacitors_they_need() {
    /// Their data sheets show capacitors in pictures only, without a word about the size.
    const SILENT: [&str; 1] = ["tp4056"];
    const MAKE_SUPPLIES: [&str; 6] = ["Ldo", "Buck", "BuckSw", "Boost", "LinearCharger", "PowerPathCharger"];
    linked::register();
    let library = Library::built_in().unwrap_or_else(|why| panic!("{why}"));
    let mut known = 0;
    for head in library.heads().filter(|head| !head.generic) {
        let entry = library.entry(&head.id).unwrap();
        if !MAKE_SUPPLIES.contains(&entry.model.as_str()) {
            continue;
        }
        let own = entry.defaults().contains_key(board::needs::PARAM);
        assert_eq!(own, !SILENT.contains(&head.id.as_str()), "{}: `[[capacitor]]`", head.id);
        known += usize::from(own);
        // the output is what oscillates; one that needs none there says 0
        let is_output = |at: &str| ["OUT", "VOUT", "BAT", board::needs::BEHIND_COIL].contains(&at);
        let is_told = entry.capacitor.iter().any(|own| is_output(&own.at));
        // TI computes that of these four from ripple and load steps, and the TP4054 is stable with the battery alone
        let is_computed = ["tps5430", "tps54331", "tps54560", "tpsm84209", "tp4054"].contains(&head.id.as_str());
        assert!(is_told || !own || is_computed, "{} says nothing about its output", head.id);
    }
    assert!(known >= 37, "{known}");
}

#[test]
fn capacitors_of_an_entry_are_checked() {
    let with = |lines: &str| GOOD.replacen("[[package]]", &format!("[[capacitor]]\n{lines}\nsource = \"7.1\"\n\n[[package]]"), 1);
    let entry = read_text(&with("at = \"OUT\"\nuf = 1\nleft_uf = 0.47\nwithout = \"oscillates\"")).unwrap();
    let params = entry.defaults();
    let need: board::needs::Need = serde_json::from_value(params["capacitors"][0].clone()).unwrap();
    assert_eq!(
        (need.at.as_str(), need.uf, need.left_uf, need.without),
        ("OUT", 1.0, Some(0.47), board::needs::Without::Oscillates)
    );
    for (lines, says) in [
        ("at = \"VCAP\"\nuf = 1", "has no pin VCAP"),
        ("at = \"coil\"\nuf = 1", "has no pin coil"),
        ("at = \"OUT\"\nuf = -1", "capacitance"),
        ("at = \"OUT\"\nuf = 1\nleft_uf = 2", "capacitance"),
        ("at = \"OUT\"\nuf = 1\nwithout = \"explodes\"", "explodes"),
    ] {
        let why = read_text(&with(lines)).err().unwrap_or_else(|| panic!("{lines} was accepted"));
        assert!(why.contains(says), "{lines}: {why}");
    }
}

#[test]
fn a_dead_link_is_said_and_leads_to_the_archive() {
    let sheet = |gone: &str| Datasheet {
        title: "DS1".into(),
        url: "https://maker.example/ds1.pdf".into(),
        gone: gone.into(),
        ..Datasheet::default()
    };
    assert_eq!((sheet("").link(), sheet("").remark()), ("https://maker.example/ds1.pdf".into(), None));
    let dead = sheet("2026-12-28");
    assert_eq!(dead.link(), "https://web.archive.org/web/2024/https://maker.example/ds1.pdf");
    let remark = dead.remark().unwrap();
    assert!(remark.contains("dead on 2026-12-28 (https://maker.example/ds1.pdf)") && remark.contains("saved"), "{remark}");

    let marked = |day: &str| format!("title = \"DS1\"\ngone = \"{day}\"");
    assert!(read_text(&GOOD.replace("title = \"DS1\"", &marked("2026-12-28"))).is_ok());
    let text = complaint("title = \"DS1\"", &marked("last week"));
    assert!(text.contains("datasheet[0].gone: is not a day"), "{text}");
}

/// Where the documents are on this computer, no entry quotes what does not stand there. An entry whose document is missing is left out.
#[test]
fn every_quote_stands_in_its_datasheet() {
    linked::register();
    let library = Library::built_in().unwrap_or_else(|why| panic!("{why}"));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../library");
    if !root.join("datasheets").is_dir() || std::process::Command::new("pdftotext").arg("-v").output().is_err() {
        println!("skipped: no datasheets here, or nothing to read them with");
        return;
    }
    let ids: Vec<String> = library.heads().filter(|head| !head.user).map(|head| head.id.clone()).collect();
    let wrong = |ids: &[String]| -> Vec<String> {
        let mut verifier = verify::Verifier::default();
        let mut found = Vec::new();
        for id in ids {
            let verified = verifier.verify(library.entry(id).unwrap(), std::slice::from_ref(&root));
            let bad = verified.facts.iter().filter(|fact| fact.verdict == verify::Verdict::Wrong);
            found.extend(bad.map(|fact| format!("{id} {}: {}", fact.what, fact.why)));
        }
        found
    };
    // most of the time goes to a program that reads the pages, so several do it at once
    let parts: Vec<&[String]> = ids.chunks(ids.len().div_ceil(8)).collect();
    let wrong: Vec<String> = std::thread::scope(|scope| {
        let threads: Vec<_> = parts.into_iter().map(|part| scope.spawn(move || wrong(part))).collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap()).collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
