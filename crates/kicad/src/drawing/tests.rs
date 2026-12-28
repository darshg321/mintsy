use super::*;
use crate::netlist::Netlist;

fn file(format: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files").join(format).join("board.kicad_pcb")
}

fn pen() -> Pen {
    Pen::new([10.0, 10.0], FINE)
}

fn points(list: &[(f64, f64)]) -> Vec<Point> {
    list.iter().map(|(x, y)| Point::new(*x, *y)).collect()
}

#[test]
fn paths_are_short() {
    let mut path = pen();
    path.line(points(&[(10.0, 10.5), (11.25, 10.5), (11.25, 9.0), (11.0, 9.5)]), false);
    path.line(points(&[(11.0, 9.5), (12.0, 10.0)]), true);
    path.line(points(&[(11.0, 9.5)]), false);
    assert_eq!(path.out, "M0 .5h1.25v-1.5l-.25 .5M1-.5l1 .5zM1-.5h0");
    assert_eq!(Pen::new([0.0; 2], COARSE).step(Point::new(1.006, -0.004)), (101, 0));
}

fn corners(points: &[(f64, f64)], radius: f64) -> String {
    let mut path = pen();
    path.swollen(&self::points(points), radius);
    path.out
}

#[test]
fn pads_have_round_corners() {
    assert_eq!(corners(&[(11.0, 11.0)], 0.5), "M.5 1a.5 .5 0 0 1 1 0a.5 .5 0 0 1-1 0z");
    let oval = "M1 .5h2a.5 .5 0 0 1 0 1h-2a.5 .5 0 0 1 0-1z";
    assert_eq!(corners(&[(11.0, 11.0), (13.0, 11.0)], 0.5), oval);
    assert_eq!(corners(&[(11.0, 11.0), (13.0, 11.0), (11.0, 11.0)], 0.5), oval, "a line back and forth");
    assert_eq!(corners(&[(11.0, 11.0), (12.0, 11.0), (12.0, 12.0)], 0.0), "M1 1h1v1z");
    let square = corners(&[(11.0, 11.0), (12.0, 11.0), (12.0, 12.0), (11.0, 12.0)], 0.25);
    assert_eq!(
        square,
        "M1 .75h1a.25 .25 0 0 1 .25 .25v1a.25 .25 0 0 1-.25 .25h-1a.25 .25 0 0 1-.25-.25v-1a.25 .25 0 0 1 .25-.25z"
    );
    assert_eq!(
        corners(&[(11.0, 12.0), (12.0, 12.0), (12.0, 11.0), (11.0, 11.0)], 0.25).matches("0 0 1").count(),
        4,
        "either way round"
    );
}

#[test]
fn lines_in_any_order_become_an_outline() {
    let line = |a: (f64, f64), b: (f64, f64)| points(&[a, b]);
    let square = vec![
        line((0.0, 0.0), (1.0, 0.0)),
        line((0.0, 1.0), (0.0, 0.005)),
        line((1.0, 1.0), (1.0, 0.0)),
        line((1.0, 1.0), (0.0, 1.0)),
    ];
    let chains = chained(square);
    assert_eq!((chains.len(), chains[0].len()), (1, 5));
    assert_eq!(chained(vec![line((0.0, 0.0), (1.0, 0.0)), line((3.0, 0.0), (2.0, 0.0))]).len(), 2);
}

/// The board of `tests/files` in the formats of `KiCad` 7 to 10. Places of pads are from the IPC-D-356 file that `KiCad`
/// 10.0.8 writes for it, in 1/10000 inch.
#[test]
fn every_format_is_the_same_drawing() {
    let drawings = ["kicad7", "kicad8", "kicad9", "kicad10"].map(|format| draw(&file(format)).unwrap());
    for drawing in &drawings[..] {
        assert_eq!(serde_json::to_string(drawing).unwrap(), serde_json::to_string(&drawings[3]).unwrap());
    }
    let board = &drawings[3];
    assert_eq!((board.width, board.height, board.origin), (20.0, 20.0, [100.0, 100.0]));
    assert_eq!(board.outline.matches('z').count(), 2, "the edge and a round hole in it: {}", board.outline);
    let ipc = |value: i32| (f64::from(value) * 0.00254 * 1000.0).round() / 1000.0;
    for (part, pad, x, y, net) in [
        ("R1", "1", 41339, 41535, "/A"),
        ("R1", "2", 41339, 41142, "GND"),
        ("J1", "1", 43701, 41339, "/A"),
        ("J1", "2", 44488, 41339, "GND"),
        ("U1", "1", 41732, 44094, "/CS{slash}X"),
        ("U1", "2", 40945, 44094, "GND"),
    ] {
        let of = board.parts.iter().find(|own| own.reference == part).unwrap();
        let own = of.pads.iter().find(|own| own.number == pad).unwrap();
        let near = (own.x + 100.0 - ipc(x)).abs() < 0.002 && (own.y + 100.0 - ipc(y)).abs() < 0.002;
        assert!(near, "{part}.{pad} at {} {}, not {} {}", own.x, own.y, ipc(x) - 100.0, ipc(y) - 100.0);
        assert_eq!(own.net.as_deref(), Some(net), "{part}.{pad}");
        assert_eq!((own.front, own.back), (part != "U1", part != "R1"), "{part}.{pad}");
    }
    let part = |name: &str| board.parts.iter().find(|part| part.reference == name).unwrap();
    assert_eq!(part("R1").bounds, [4.4, 4.0, 5.6, 6.0], "its courtyard, turned");
    assert_eq!(part("J1").bounds, [9.88, 2.88, 14.12, 7.12], "a box around its drawing and its pads");
    assert_eq!(part("U1").bounds, [3.48, 11.48, 6.52, 12.52], "a box around its pads");
    assert!(part("U1").back && part("J1").pads.len() == 2, "a hole without copper is no pad");
    assert_eq!(board.holes.matches('M').count(), 4, "a via, a round and a long hole, and one without copper");
    let widths = |copper: &NetCopper| copper.tracks.iter().map(|(width, _)| *width).collect::<Vec<_>>();
    let copper = |side: &Side| side.copper.iter().map(|own| (own.net.clone().unwrap(), widths(own))).collect::<Vec<_>>();
    assert_eq!(copper(&board.front), [("/A".to_owned(), vec![0.2]), ("GND".to_owned(), vec![0.2, 0.6])], "tracks and a via");
    assert_eq!(copper(&board.back), [("GND".to_owned(), vec![0.6])], "only the via");
    assert_eq!(board.back.copper[0].zones, "M1 1h18v3h-18z");
    let letters = |side: &Side| side.silk.iter().map(|(_, path)| path.matches('M').count()).sum::<usize>();
    // S m a l l and B are 1 3 2 1 1 1 strokes
    assert_eq!((letters(&board.front), letters(&board.back)), (9, 0));
    // references stand apart: R (2 strokes) and 1 (2), U1 on the back; that of J1 is hidden
    let marks = |name: &str| {
        part(name).marks.iter().map(|mark| (mark.back, mark.height, mark.d.matches('M').count())).collect::<Vec<_>>()
    };
    assert_eq!((marks("R1"), marks("U1"), marks("J1")), (vec![(false, 1.0, 2 + 2)], vec![(true, 1.0, 1 + 2)], vec![]));
    assert_eq!((board.front.mask_colour.as_deref(), part("J1").reach), (None, part("J1").bounds));
}

/// A radio module: its courtyard reaches far over the edge of the board, and its body is turned by 30 degrees.
#[test]
fn a_body_is_a_box_as_the_part_is_turned() {
    let line = |layer: &str, size: f64| {
        format!(r#"(fp_rect (start -{size} -1) (end {size} 1) (stroke (width 0.1)) (fill none) (layer "{layer}"))"#)
    };
    let part = format!(r#"(footprint "x" (layer "F.Cu") (at 10 10 30) {} {})"#, line("F.CrtYd", 20.0), line("F.Fab", 3.0));
    let edge = r#"(gr_rect (start 0 0) (end 20 20) (stroke (width 0.1)) (fill none) (layer "Edge.Cuts"))"#;
    let board = format!(r#"(kicad_pcb (version 20241229) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) {edge} {part})"#);
    let drawing = Drawing::parse(&board).unwrap();
    // half of the box is 3.12 by 1.12
    let (sin, cos) = 30_f64.to_radians().sin_cos();
    let (x, y) = (3.12 * cos + 1.12 * sin, 3.12 * sin + 1.12 * cos);
    let expected = [10.0 - x, 10.0 - y, 10.0 + x, 10.0 + y].map(rounded);
    assert_eq!(drawing.parts[0].bounds, expected);
    assert_eq!(drawing.parts[0].body.matches('l').count(), 3, "three sides and back: {}", drawing.parts[0].body);
}

#[test]
fn a_board_alone_has_parts_and_nets() {
    for format in ["kicad7", "kicad8", "kicad9", "kicad10"] {
        let Netlist { nets, components, notes } = crate::pcb::Pcb::load(&file(format)).unwrap().netlist();
        assert_eq!(nets, ["/A", "/CS{slash}X", "GND"], "{format}");
        let of = |part: &crate::Component| (part.reference.clone(), part.value.clone(), part.footprint.clone(), part.pins.len());
        let parts: Vec<_> = components.iter().map(of).collect();
        let part =
            |reference: &str, value: &str, footprint: &str| (reference.to_owned(), value.to_owned(), footprint.to_owned(), 2);
        assert_eq!(parts, [part("J1", "Header", "small:J"), part("R1", "10k", "small:R"), part("U1", "Chip", "small:U")]);
        assert_eq!(components[2].pins[0].function, "CS/X");
        assert_eq!(components[2].fitted, format == "kicad7", "version 7 could not say it");
        assert!(notes[0].contains("no schematic"));
    }
}

#[test]
fn damaged_boards_are_explained() {
    let whole = std::fs::read_to_string(file("kicad9")).unwrap();
    for (text, why) in [("", "empty"), ("(kicad_sch)", "not a KiCad board"), (&whole[..whole.len() / 2], "cut off")] {
        assert!(Drawing::parse(text).unwrap_err().to_string().contains(why), "{why}");
        assert!(crate::pcb::Pcb::parse(text).unwrap_err().to_string().contains(why), "{why}");
    }
    // numbers and words changed at random: no panic
    let mut state = 1_u64;
    let mut random = |limit: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) as usize % limit
    };
    let mut read_well = 0;
    for _ in 0..500 {
        let mut bytes = whole.clone().into_bytes();
        for _ in 0..random(40) {
            let at = random(bytes.len());
            if !matches!(bytes[at], b'(' | b')' | b'"') {
                bytes[at] = b"0123456789-. "[random(13)];
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        read_well += usize::from(Drawing::parse(&text).is_ok() && crate::pcb::Pcb::parse(&text).is_ok());
    }
    assert!(read_well > 100, "{read_well}");
}

#[test]
fn a_board_says_its_colours_and_how_far_its_parts_stand_out() {
    let board = Drawing::parse(
        r##"(kicad_pcb (version 20241229) (generator "pcbnew")
          (setup (stackup
            (layer "F.SilkS" (type "Top Silk Screen") (color "White")) (layer "F.Mask" (type "Top Solder Mask") (color "Purple") (thickness 0.01))
            (layer "B.Mask" (type "Bottom Solder Mask") (color "#102030FF"))))
          (gr_rect (start 0 0) (end 20 10) (stroke (width 0.1) (type default)) (fill no) (layer "Edge.Cuts"))
          (footprint "x:Display" (layer "F.Cu") (at 18 5)
            (property "Reference" "U1" (at 0 0 0) (layer "F.Fab"))
            (fp_rect (start -1 -3) (end 12 3) (stroke (width 0.1) (type default)) (fill no) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu"))))"##,
    )
    .unwrap();
    let colours = |side: &Side| (side.mask_colour.clone(), side.silk_colour.clone());
    assert_eq!(colours(&board.front), (Some("Purple".into()), Some("White".into())));
    assert_eq!(colours(&board.back), (Some("#102030FF".into()), None));
    // the board ends at 20 mm, the display goes on to 30
    assert_eq!((board.parts[0].bounds, board.parts[0].reach), ([17.38, 4.38, 18.62, 5.62], [17.0, 2.0, 30.0, 8.0]));
}

/// A module with a pad at each corner, counted down the left side and up the right one, on which an LED sits near pad 1 and a button
/// near pad 4. Wherever and however it lies, they are near these pads.
#[test]
fn parts_of_a_module_lie_with_it() {
    let board = |side: &str, degrees: f64, pads: [(f64, f64); 4]| {
        let pad = |(at, (x, y)): (usize, &(f64, f64))| {
            format!("(pad \"{}\" thru_hole circle (at {x} {y} {degrees}) (size 1.5 1.5) (drill 1) (layers \"*.Cu\"))", at + 1)
        };
        let pads: String = pads.iter().enumerate().map(pad).collect();
        format!(
            "(kicad_pcb (version 20240108) (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal)) (footprint \"a:module\" (layer \"{side}\") \
             (at 100 50 {degrees}) (property \"Reference\" \"U5\" (at 0 0) (layer \"F.SilkS\")) {pads}))"
        )
    };
    let inner = |name: &str, at: [f64; 2]| crate::Placed { reference: name.into(), at, size: [1.6, 0.8], ..Default::default() };
    let inner = [inner("U5/D2", [-4.0, -9.0]), inner("U5/SW1", [4.0, -9.0]), inner("U7/D2", [0.0, 0.0])];
    let upright = [(-5.0, -10.0), (-5.0, 10.0), (5.0, 10.0), (5.0, -10.0)];
    let lying = upright.map(|(x, y): (f64, f64)| (-y, x));
    let from_the_edge = upright.map(|(x, y)| (x + 5.0, y + 10.0));
    let behind = upright.map(|(x, y)| (x, -y));
    for (side, pads) in [("F.Cu", upright), ("F.Cu", lying), ("F.Cu", from_the_edge), ("B.Cu", behind)] {
        for degrees in [0.0, 90.0, 180.0, 30.0] {
            let mut drawing = Drawing::parse(&board(side, degrees, pads)).unwrap();
            drawing.add_inner(&inner);
            assert_eq!(drawing.parts.len(), 3, "the module and two of its parts");
            let pad = |number: &str| drawing.parts[0].pads.iter().find(|pad| pad.number == number).unwrap();
            for (part, near) in [(&drawing.parts[1], "1"), (&drawing.parts[2], "4")] {
                let (dx, dy) = (part.x - pad(near).x, part.y - pad(near).y);
                assert!(
                    (dx.hypot(dy) - 2.0_f64.sqrt()).abs() < 0.01,
                    "{side} {degrees}: {} at {dx} {dy} of {near}",
                    part.reference
                );
                assert_eq!(part.back, side == "B.Cu");
            }
            let [left, top, right, bottom] = drawing.parts[1].bounds;
            let is_lying = (pads == lying) != (degrees == 90.0);
            let size = [right - left, bottom - top];
            assert!(
                degrees == 30.0 || size.map(rounded) == if is_lying { [0.8, 1.6] } else { [1.6, 0.8] },
                "{side} {degrees}: {size:?}"
            );
        }
    }
}
