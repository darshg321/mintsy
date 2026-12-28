//! The small project in the formats of `KiCad` 7 to 10, and `tests/files/look`: a sheet with one of everything that can be drawn. Beside
//! that is what `KiCad` 10.0.8 plots for it: `T` texts with the box around their strokes, `L` straight lines, `C` circles.
use super::*;
use crate::drawing::{arc_ends, straight_pieces};
use crate::netlist::Netlist;
use std::collections::BTreeMap;

fn file(folder: &str, name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files").join(folder).join(name)
}

fn look() -> Schematic {
    draw_schematic(&file("look", "look.kicad_sch"), None).unwrap()
}

/// Everything on a sheet but its frame.
fn inks(sheet: &SheetDrawing) -> impl Iterator<Item = &Ink> {
    let symbols =
        sheet.symbols.iter().flat_map(|symbol| std::iter::once(&symbol.ink).chain(symbol.pins.iter().map(|pin| &pin.ink)));
    let boxes = sheet.boxes.iter().flat_map(|own| std::iter::once(&own.ink).chain(own.pins.iter().map(|pin| &pin.ink)));
    symbols.chain(boxes).chain(sheet.labels.iter().map(|label| &label.ink)).chain([&sheet.notes])
}

fn paints(sheet: &SheetDrawing) -> Vec<&Paint> {
    let wires = sheet.wires.iter().flat_map(|wire| &wire.paints).chain(&sheet.no_connects);
    inks(sheet).flat_map(|ink| &ink.paints).chain(wires).collect()
}

fn numbers<const N: usize>(line: &str) -> ([f64; N], &str) {
    let mut words = line.splitn(N + 2, ' ').skip(1);
    let numbers = std::array::from_fn(|_| words.next().unwrap().parse().unwrap());
    (numbers, words.next().unwrap_or_default())
}

fn is_on([from, to]: [Point; 2], place: Point) -> bool {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let along = (((place.x - from.x) * dx + (place.y - from.y) * dy) / (dx * dx + dy * dy).max(1e-12)).clamp(0.0, 1.0);
    (from.x + along * dx - place.x).hypot(from.y + along * dy - place.y) < 0.02
}

/// Whether some lines cover another one: at its ends and between them.
fn cover(lines: &[[Point; 2]], [a, b]: [Point; 2]) -> bool {
    (0..=8).all(|step| {
        let part = f64::from(step) / 8.0;
        let p = Point::new(a.x + (b.x - a.x) * part, a.y + (b.y - a.y) * part);
        lines.iter().any(|line| is_on(*line, p))
    })
}

#[test]
fn a_sheet_looks_as_in_kicad() {
    let plot = std::fs::read_to_string(file("look", "look.txt")).unwrap();
    let schematic = look();
    let sheet = &schematic.sheets[0];
    let kind = |name: char| plot.lines().filter(move |line| line.starts_with(name));

    let ends = |line: &str| {
        let [a, b, c, d] = numbers::<4>(line).0;
        [Point::new(a, b), Point::new(c, d)]
    };
    let mut theirs: Vec<[Point; 2]> = kind('L').map(ends).collect();
    let paints = paints(sheet);
    let lines = paints.iter().filter(|paint| paint.width > 0.0);
    let ours: Vec<[Point; 2]> = lines.flat_map(|paint| straight_pieces(&paint.d)).collect();
    assert!(theirs.len() > 800 && ours.len() > 800);
    let missing: Vec<_> = theirs.iter().filter(|line| !cover(&ours, **line)).collect();
    assert!(missing.is_empty(), "{} lines are missing: {:?}", missing.len(), &missing[..missing.len().min(5)]);
    theirs.extend(kind('D').map(ends));
    let more: Vec<_> = ours.iter().filter(|line| !cover(&theirs, **line)).collect();
    assert!(more.is_empty(), "{} lines too many: {:?}", more.len(), &more[..more.len().min(5)]);

    // texts: content, place and size, but not the shape of letters
    let mut boxes: BTreeMap<&str, Vec<[f64; 4]>> = BTreeMap::new();
    for line in kind('T') {
        let (room, text) = numbers::<4>(line);
        boxes.entry(text).or_default().push(room);
    }
    let count: usize = boxes.values().map(Vec::len).sum();
    let mut found = 0;
    for text in inks(sheet).flat_map(|ink| &ink.texts).filter(|text| !text.text.contains('\n')) {
        let own = around(text.strokes().iter().flatten().map(|[x, y]| Point::new(*x, *y))).unwrap();
        let theirs = boxes.get_mut(text.text.trim()).unwrap_or_else(|| panic!("KiCad has no '{}'", text.text));
        let is_same = |room: &[f64; 4]| room.iter().zip(own).all(|(a, b)| (a - b).abs() < text.high * 0.09);
        let place =
            theirs.iter().position(is_same).unwrap_or_else(|| panic!("'{}' at {own:.2?}, not at {theirs:.2?}", text.text));
        theirs.swap_remove(place);
        found += 1;
    }
    // KiCad plots the lines of a text one by one
    let rest: Vec<&str> = boxes.iter().filter(|(_, rooms)| !rooms.is_empty()).map(|(text, _)| *text).collect();
    let several = inks(sheet).flat_map(|ink| &ink.texts).filter(|text| text.text.contains('\n'));
    let lines: usize = several.map(|text| text.text.lines().count()).sum();
    assert!(count > 400 && found + lines == count, "{found} and {lines} of {count}");
    for text in rest {
        let mut all = inks(sheet).flat_map(|ink| &ink.texts);
        assert!(all.any(|own| own.text.contains('\n') && own.text.contains(text)), "'{text}' is missing");
    }

    let circles = kind('C').map(|line| numbers::<3>(line).0);
    for [x, y, radius] in circles {
        let is_there = |paint: &&&Paint| {
            // both halves of it end on it, opposite to each other
            let ends: Vec<Point> = arc_ends(&paint.d).filter(|p| ((p.x - x).hypot(p.y - y) - radius).abs() < 0.01).collect();
            ends.iter().any(|p| ends.iter().any(|q| ((p.x - q.x).hypot(p.y - q.y) - 2.0 * radius).abs() < 0.02))
        };
        assert!(paints.iter().any(|paint| is_there(&paint)), "a circle at {x} {y} is missing");
    }
}

#[test]
fn a_click_finds_the_net_of_the_netlist() {
    for (folder, name) in ["kicad7", "kicad8", "kicad9", "kicad10"]
        .map(|format| (format, "small.kicad_sch"))
        .into_iter()
        .chain([("look", "look.kicad_sch")])
    {
        let drawn = draw_schematic(&file(folder, name), None).unwrap();
        let netlist = Netlist::load(&file(folder, name)).unwrap();
        let mut nets: BTreeMap<(&str, &str), Option<&str>> = BTreeMap::new();
        for sheet in &drawn.sheets {
            for symbol in sheet.symbols.iter().filter(|symbol| !symbol.power) {
                for pin in &symbol.pins {
                    for pad in &pin.pads {
                        nets.insert((&symbol.reference, pad), pin.net.map(|net| drawn.nets[net].as_str()));
                    }
                }
            }
        }
        let mut count = 0;
        for part in &netlist.components {
            for pin in &part.pins {
                count += 1;
                let own = nets.get(&(part.reference.as_str(), pin.number.as_str())).copied().flatten();
                // the netlist leaves out the names of pins that are open on purpose
                let own = own.filter(|name| pin.net.is_some() || !name.starts_with("unconnected-("));
                assert_eq!(own, pin.net.as_deref(), "{folder}: {} {}", part.reference, pin.number);
            }
        }
        assert!(count > 30, "{folder}: {count}");
        // a net that a label names is found at the label and at its wire
        for sheet in &drawn.sheets {
            let on_wires: BTreeSet<usize> = sheet.wires.iter().filter_map(|wire| wire.net).collect();
            assert!(sheet.labels.iter().filter(|label| label.kind != LabelKind::Directive).all(|label| label.net.is_some()));
            assert!(
                sheet.symbols.iter().flat_map(|symbol| &symbol.pins).filter_map(|pin| pin.net).count() > 0 || on_wires.is_empty()
            );
        }
    }
}

#[test]
fn a_page_that_is_used_twice_is_two_sheets() {
    let drawn = draw_schematic(&file("kicad10", "small.kicad_sch"), None).unwrap();
    let paths: Vec<&str> = drawn.sheets.iter().map(|sheet| sheet.path.as_str()).collect();
    assert_eq!(paths[0], "/");
    let twins: Vec<&SheetDrawing> =
        drawn.sheets.iter().filter(|sheet| ["Left", "Right"].contains(&sheet.name.as_str())).collect();
    assert_eq!(twins.len(), 2, "{paths:?}");
    let references =
        |sheet: &SheetDrawing| -> Vec<String> { sheet.symbols.iter().map(|symbol| symbol.reference.clone()).collect() };
    assert_ne!(references(twins[0]), references(twins[1]));
    // what a reference is also stands on the sheet
    for sheet in twins {
        for symbol in sheet.symbols.iter().filter(|symbol| !symbol.power) {
            let texts = &symbol.ink.texts;
            let expected = format!("{}{}", symbol.reference, symbol.unit);
            assert!(texts.iter().any(|text| text.role == Role::Reference && text.text == expected), "{expected}");
        }
        let parent = &drawn.sheets[sheet.parent.unwrap()];
        assert!(parent.boxes.iter().any(|own| own.sheet.is_some_and(|below| drawn.sheets[below].path == sheet.path)));
    }
}

#[test]
fn places_for_values_cover_nothing() {
    let drawn = look();
    let sheet = &drawn.sheets[0];
    let mut places: Vec<[f64; 4]> = Vec::new();
    for spot in &sheet.spots {
        let (x, y) = if spot.upright { (spot.height, spot.width) } else { (spot.width, spot.height) };
        places.push([spot.x - x / 2.0, spot.y - y / 2.0, spot.x + x / 2.0, spot.y + y / 2.0]);
    }
    for spot in sheet.symbols.iter().filter_map(|symbol| symbol.spot.as_ref()) {
        places.push([
            spot.x - spot.width / 2.0,
            spot.y - spot.height / 2.0,
            spot.x + spot.width / 2.0,
            spot.y + spot.height / 2.0,
        ]);
    }
    assert!(places.len() > 150, "{}", places.len());
    let is_in = |room: &[f64; 4], x: f64, y: f64| room[0] < x && x < room[2] && room[1] < y && y < room[3];
    for text in inks(sheet).chain([&sheet.frame]).flat_map(|ink| &ink.texts) {
        for [x, y] in text.strokes().concat() {
            assert!(!places.iter().any(|room| is_in(room, x, y)), "a value would stand on '{}'", text.text);
        }
    }
    for paint in paints(sheet).into_iter().filter(|paint| paint.width > 0.0) {
        for [a, b] in straight_pieces(&paint.d) {
            let middle = (f64::midpoint(a.x, b.x), f64::midpoint(a.y, b.y));
            assert!(!places.iter().any(|room| is_in(room, middle.0, middle.1)), "a value would stand on a line at {middle:?}");
        }
    }
}

#[test]
fn what_a_text_says_and_where_it_is() {
    let text = |text: &str, side: [i8; 2], upright: bool| Text {
        text: text.to_owned(),
        role: Role::Note,
        colour: None,
        x: 10.0,
        y: 20.0,
        high: 2.1,
        wide: 2.1,
        upright,
        side,
        bold: false,
        italic: false,
        pen: 0.0,
    };
    assert_eq!(text("~{CS}/D^{3}", [0, 0], false).plain(), "CS/D3");
    // an H is 12 steps of 0.1 mm wide, 5 from its place; a text that is read upwards has its top at the left
    let around_strokes = |text: Text| {
        let strokes = text.strokes().concat();
        shortened(around(strokes.iter().map(|[x, y]| Point::new(*x, *y))).unwrap())
    };
    assert_eq!(around_strokes(text("H", [-1, 1], false)), [10.5, 17.643, 11.7, 19.743]);
    assert_eq!(around_strokes(text("H", [-1, 1], true)), [7.643, 18.3, 9.743, 19.5]);
    for (side, upright) in [([-1, 1], false), ([1, -1], true), ([0, 0], true)] {
        let text = text("Hope\nfor all", side, upright);
        let (room, strokes) = (text.bounds(), around_strokes(text));
        let near = room.iter().zip(strokes).all(|(a, b)| (a - b).abs() < 1.3);
        assert!(near, "{room:?} {strokes:?}");
    }
    assert!(text("Ωµ", [0, 0], false).has_strokes() && !text("电", [0, 0], false).has_strokes());
}

#[test]
fn damaged_files_are_explained() {
    let folder = std::env::temp_dir().join(format!("boardsim-sheets-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("odd.kicad_sch");
    let of = |content: &str| {
        std::fs::write(&path, format!("(kicad_sch (version 20260306) (uuid \"a\") {content})")).unwrap();
        draw_schematic(&path, None)
    };
    // things without a place, a picture that is none, a symbol that is not there, sizes that make no sense
    let odd = of(
        r#"(paper "User" 1e9 -3) (lib_symbols (symbol "A:B" (symbol "B_1_1" (pin input line (at 0 0 0)) (polyline (pts (xy 1 1))) (arc (start 0 0)) (circle (center 0 0)))))
        (text "x") (text_box "y" (at 0 0 0)) (table) (image (at 1 1) (data "AAAA")) (rectangle) (rule_area (polyline (pts (xy 0 0) (xy 1 0))))
        (symbol (lib_id "A:B") (at 5 5 0) (property "Reference" "U1") (instances)) (symbol (lib_id "No:Such") (at 5 5 90) (mirror x))
        (polyline (pts (xy 0 0) (xy 1e8 0)) (stroke (width 0.0001) (type dash)) (fill (type hatch)))
        (circle (center 10 10) (radius 0) (stroke (width 0) (type dot)) (fill (type none)))"#,
    );
    let odd = odd.unwrap();
    assert_eq!((odd.sheets[0].width.round(), odd.sheets[0].symbols.len()), (297.0, 2));
    assert!(odd.notes.iter().any(|note| note.contains("picture")), "{:?}", odd.notes);
    assert!(of(r#"(label "x")"#).is_err(), "a label without a place");
    std::fs::remove_dir_all(&folder).unwrap();
}
