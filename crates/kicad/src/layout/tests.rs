use super::*;

/// Two layers, a stackup of two sheets, one part turned by 90 degrees with a slot, a hole and a text, a blind via.
const BOARD: &str = r#"(kicad_pcb (version 20241229)
  (general (thickness 1.2))
  (layers (0 "F.Cu" signal) (4 "In1.Cu" power) (2 "B.Cu" signal) (5 "F.SilkS" user) (25 "Edge.Cuts" user))
  (setup
    (stackup
      (layer "F.Mask" (type "Top Solder Mask") (thickness 0.01))
      (layer "F.Cu" (type "copper") (thickness 0.035))
      (layer "dielectric 1" (type "prepreg") (thickness 0.1) (material "FR4") (epsilon_r 4.1) (loss_tangent 0.02)
        addsublayer (thickness 0.2) (material "FR4") (epsilon_r 4.4) (loss_tangent 0.02))
      (layer "In1.Cu" (type "copper") (thickness 0.0152))
      (layer "dielectric 2" (type "core") (thickness 0.8))
      (layer "B.Cu" (type "copper"))
      (copper_finish "ENIG") (dielectric_constraints yes))
    (pad_to_mask_clearance 0.05) (tenting front))
  (net 0 "") (net 1 "GND") (net 2 "A")
  (footprint "Lib:Thing" (layer "F.Cu") (at 10 20 90)
    (property "Reference" "J1" (at 0 -2 90) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15))))
    (property "Value" "Plug" (at 0 0 0) (layer "F.Fab") (hide yes))
    (attr through_hole dnp)
    (fp_line (start -2 -1) (end 2 -1) (stroke (width 0.05) (type solid)) (layer "F.CrtYd"))
    (fp_line (start 2 1) (end 2 -1) (stroke (width 0.05) (type solid)) (layer "F.CrtYd"))
    (fp_line (start 2 1) (end -2 1) (stroke (width 0.05) (type solid)) (layer "F.CrtYd"))
    (fp_line (start -2 1) (end -2 -1) (stroke (width 0.05) (type solid)) (layer "F.CrtYd"))
    (pad "1" thru_hole oval (at 1 0 90) (size 2 1) (drill oval 1.4 0.6) (layers "*.Cu" "*.Mask") (net 1 "GND")
      (pinfunction "GND_1") (pintype "power_in"))
    (pad "" np_thru_hole circle (at -1 0 90) (size 0.8 0.8) (drill 0.8) (layers "*.Cu" "*.Mask"))
    (pad "2" smd rect (at 0 3 90) (size 1 0.5) (layers "F.Cu" "F.Paste" "F.Mask") (solder_mask_margin 0.1) (net 2 "A")))
  (segment (start 0 0) (end 3 4) (width 0.25) (layer "B.Cu") (net 2))
  (arc (start 1 0) (mid 0 1) (end -1 0) (width 0.2) (layer "In1.Cu") (net 1))
  (via blind (at 5 5) (size 0.6) (drill 0.3) (layers "F.Cu" "In1.Cu") (net 1))
  (via (at 6 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 7 "New") (tenting (front no) (back yes)))
  (zone (net 1) (net_name "GND") (layers "F&B.Cu") (priority 3) (connect_pads yes (clearance 0.2)) (min_thickness 0.25)
    (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.4))
    (polygon (pts (xy 0 0) (xy 4 0) (xy 4 4) (xy 0 4)))
    (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 4 0) (xy 4 4) (xy 0 4))))
  (gr_rect (start 0 0) (end 40 30) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))
  (gr_circle (center 20 15) (end 22 15) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))
  (gr_line (start 1 1) (end 2 2) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts")))"#;

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn everything_is_read_with_its_numbers() {
    let board = Layout::parse(BOARD).unwrap();
    assert_eq!(board.layers.iter().map(|layer| layer.name.as_str()).collect::<Vec<_>>(), ["F.Cu", "In1.Cu", "B.Cu"]);
    assert_eq!(board.layers[1].kind, "power");
    let dielectrics: Vec<_> = board.stackup.iter().filter(|layer| matches!(layer.kind, Stack::Prepreg | Stack::Core)).collect();
    assert_eq!(dielectrics.iter().map(|layer| layer.thickness).collect::<Vec<_>>(), [Some(0.1), Some(0.2), Some(0.8)]);
    assert_eq!(dielectrics.iter().map(|layer| layer.epsilon_r).collect::<Vec<_>>(), [Some(4.1), Some(4.4), None]);
    assert_eq!((board.copper_thickness(1), board.copper_thickness(2)), (Some(0.0152), None), "nothing is made up");
    assert_eq!((board.finish.as_deref(), board.impedance_controlled, board.thickness), (Some("ENIG"), Some(true), Some(1.2)));

    assert!(near(board.tracks[0].length(), 5.0) && board.tracks[0].layer == 2);
    assert!(near(board.tracks[1].length(), std::f64::consts::PI) && board.tracks[1].layer == 1);
    let [blind, open] = &board.vias[..] else { panic!("two vias") };
    assert_eq!((blind.kind, blind.from, blind.to, blind.tented), (ViaKind::Blind, 0, 1, [true, false]));
    assert_eq!((open.kind, open.layers(), open.tented), (ViaKind::Through, 0b111, [false, true]));
    assert!(near(open.ring(), 0.15));

    let part = &board.parts[0];
    assert_eq!((part.reference.as_str(), part.value.as_str(), part.is_fitted, part.is_through_hole), ("J1", "Plug", false, true));
    assert_eq!((part.courtyard[0].len(), part.courtyard[1].len()), (1, 0), "four lines in any order close");
    let [plated, bare, smd] = board.pads_of(0) else { panic!("three pads") };
    // turned by 90 degrees against the clock on the screen: x of the part points up
    assert!(near(plated.at.x, 10.0) && near(plated.at.y, 19.0));
    assert_eq!((board.net_name(plated.net), plated.function.as_str(), plated.pin_type.as_str()), ("GND", "GND", "power_in"));
    let slot = plated.hole.unwrap();
    assert!(slot.is_slot() && slot.plated && near(slot.width(), 0.6));
    let bounds = slot.shape().bounds;
    assert!(near(bounds.max.y - bounds.min.y, 1.4) && near(bounds.max.x - bounds.min.x, 0.6), "the slot turns with its part");
    assert_eq!((bare.layers, bare.hole.unwrap().plated, bare.copper_index), (0, false, None));
    assert_eq!((smd.mask, smd.paste, smd.layers, smd.copper_index), ([true, false], [true, false], 1, Some(1)));
    assert!(near(smd.mask_margin, 0.1) && near(plated.mask_margin, 0.05));

    let zone = &board.zones[0];
    assert_eq!((zone.layers, zone.priority, zone.joint, zone.filled.len(), zone.filled[0].0), (0b101, 3, ZoneJoint::Solid, 1, 2));
    assert!(near(zone.filled[0].1.area(), 16.0));
    assert_eq!((board.outline.len(), board.loose_edges.len()), (2, 1));
    let [reference] = &board.texts[..] else { panic!("the value is hidden") };
    assert_eq!((reference.what, reference.on, reference.text.as_str()), (TextKind::Reference, Sheet::Silk(0), "J1"));
}

/// A cutout with round corners as other programs export it: hundreds of lines of 7 µm, less than the gap that ends may have, and some of no
/// length at all (the badge of MCH2022).
#[test]
fn edges_of_tiny_lines() {
    let mut text = String::from("(kicad_pcb (version 20171130) (layers (0 F.Cu signal) (31 B.Cu signal)) ");
    let point = |step: usize| {
        let angle = step as f64 / 300.0 * std::f64::consts::TAU;
        (5.0 + angle.cos() / 3.0, 5.0 + angle.sin() / 3.0)
    };
    // not in the order in which they meet
    for step in (0..300).step_by(2).chain((1..300).step_by(2)) {
        let ((a, b), (c, d)) = (point(step), point(step + 1));
        text += &format!("(gr_line (start {a:.6} {b:.6}) (end {c:.6} {d:.6}) (layer Edge.Cuts) (width 0.1))");
    }
    text += "(gr_line (start 5.3 5.1) (end 5.3 5.1) (layer Edge.Cuts) (width 0.1)))";
    let board = Layout::parse(&text).unwrap();
    assert_eq!((board.outline.len(), board.nearly_closed, board.loose_edges.len()), (1, 0, 0));
    let area = Shape::polygon(board.outline[0].clone(), 0.0).area();
    assert!((area - std::f64::consts::PI / 9.0).abs() < 0.001, "{area}");
}

/// `KiCad` 5 wrote the centre, the start and the angle of an arc, and people leave small gaps.
#[test]
fn edges_with_old_arcs_and_small_gaps() {
    let edge = |lines: &str| {
        let text = format!(r"(kicad_pcb (version 20171130) (layers (0 F.Cu signal) (31 B.Cu signal)) {lines})");
        Layout::parse(&text).unwrap()
    };
    let line = |a: (f64, f64), b: (f64, f64)| {
        format!("(gr_line (start {} {}) (end {} {}) (layer Edge.Cuts) (width 0.1))", a.0, a.1, b.0, b.1)
    };
    // a square of 10 mm whose top right corner is round: centre 8 2, from 8 0 a quarter turn clockwise to 10 2
    let straight = [
        line((0.0, 0.0), (8.0, 0.0)),
        line((10.0, 2.0), (10.0, 10.0)),
        line((10.0, 10.0), (0.0, 10.0)),
        line((0.0, 10.0), (0.0, 0.0)),
    ];
    let round = "(gr_arc (start 8 2) (end 8 0) (angle 90) (layer Edge.Cuts) (width 0.1))";
    let board = edge(&(straight.concat() + round));
    assert_eq!((board.outline.len(), board.nearly_closed, board.loose_edges.len()), (1, 0, 0));
    let area = Shape::polygon(board.outline[0].clone(), 0.0).area();
    assert!((area - (100.0 - 4.0 + std::f64::consts::PI)).abs() < 0.01, "{area}");
    let missed = edge(&(straight.concat() + &line((8.0, 0.05), (9.9, 2.0))));
    assert_eq!((missed.outline.len(), missed.nearly_closed), (1, 1));
    assert_eq!(edge(&straight.concat()).loose_edges.len(), 1);
}

#[test]
fn gaps_between_shapes() {
    let line = |x: f64, y: f64, to_x: f64, to_y: f64, width: f64| {
        Shape::stroke(vec![Point::new(x, y), Point::new(to_x, to_y)], width / 2.0)
    };
    let (gap, at) = line(0.0, 0.0, 10.0, 0.0, 0.2).gap(&line(5.0, 0.5, 5.0, 3.0, 0.2), 1.0).unwrap();
    assert!(near(gap, 0.3) && near(at.x, 5.0) && near(at.y, 0.25));
    let (_, at) = line(0.0, 0.0, 10.0, 0.0, 2.0).gap(&line(5.0, 1.3, 5.0, 3.0, 0.2), 1.0).unwrap();
    assert!(near(at.y, 1.1), "between the edges of the copper, 1.0 and 1.2: {}", at.y);
    assert_eq!(line(0.0, 0.0, 10.0, 0.0, 0.2).gap(&line(0.0, 2.0, 9.0, 2.0, 0.2), 1.0), None, "further away than asked");
    let (gap, at) = line(0.0, 0.0, 10.0, 0.0, 0.2).gap(&line(3.0, -1.0, 3.0, 1.0, 0.2), 1.0).unwrap();
    assert!(gap == 0.0 && near(at.x, 3.0) && near(at.y, 0.0));
    let square = |x: f64| [(x, 0.0), (x + 1.0, 0.0), (x + 1.0, 1.0), (x, 1.0)].map(|(x, y)| Point::new(x, y)).to_vec();
    let inside = Shape::polygon(square(0.0), 0.0).gap(&line(0.4, 0.4, 0.6, 0.6, 0.01), 1.0);
    assert_eq!(inside.map(|(gap, _)| gap), Some(0.0));
    let apart = Shape::polygon(square(0.0), 0.0).gap(&Shape::polygon(square(1.13), 0.0), 0.2);
    assert!(near(apart.unwrap().0, 0.13));
}

/// The indexes of pads are those of the copper check, for a real board saved by every version of `KiCad`.
#[test]
fn pads_are_counted_as_in_the_copper_check() {
    let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    for format in ["kicad7", "kicad8", "kicad9", "kicad10"] {
        let board = files.join(format).join("board.kicad_pcb");
        let copper = crate::pcb::Pcb::load(&board).unwrap();
        let layout = Layout::load(&board).unwrap();
        let counted: Vec<_> = layout.pads.iter().filter_map(|pad| Some((pad.copper_index?, pad))).collect();
        assert!(!counted.is_empty() && counted.len() == copper.pads.len(), "{format}");
        for (index, pad) in counted {
            let other = &copper.pads[index];
            let own = (&layout.part_of(pad).reference, &pad.number, layout.net_name(pad.net));
            assert_eq!(own, (&other.reference, &other.number, other.net.as_deref().unwrap_or_default()));
        }
        let sizes: Vec<f64> = layout.outline.iter().map(|line| Shape::polygon(line.clone(), 0.0).area().round()).collect();
        assert_eq!(sizes, [399.0, 3.0], "{format}: the edge with a round corner, then the hole in it");
        assert!(layout.zones.iter().any(|zone| !zone.filled.is_empty()), "{format}");
    }
}

#[test]
fn how_deep_a_point_is_in_copper() {
    let square = [(0.0, 0.0), (4.0, 0.0), (4.0, 2.0), (0.0, 2.0)].map(|(x, y)| Point::new(x, y)).to_vec();
    let plate = Shape::polygon(square, 0.5);
    assert!(near(plate.depth(Point::new(2.0, 1.0)), 1.5) && near(plate.depth(Point::new(2.0, -0.3)), 0.2));
    assert!(near(plate.depth(Point::new(2.0, -0.8)), -0.3), "outside it is negative");
    let line = Shape::stroke(vec![Point::new(0.0, 0.0), Point::new(4.0, 0.0)], 0.5);
    assert!(near(line.depth(Point::new(1.0, 0.2)), 0.3) && near(line.depth(Point::new(5.0, 0.0)), -0.5));
}

#[test]
fn rules_of_a_project() {
    let project = r#"{"board": {"design_settings": {"rules": {"min_clearance": 0.1, "min_via_annular_width": 0.05},
        "rule_severities": {"silk_overlap": "ignore", "clearance": "error"}}},
        "net_settings": {"classes": [{"name": "Fast", "track_width": 0.3}, {"name": "Default", "clearance": 0.2}],
        "netclass_patterns": [{"netclass": "Fast", "pattern": "USB*"}], "netclass_assignments": {"CLK": ["Fast"]}}}"#;
    let rules = Rules::parse(project).unwrap();
    assert_eq!((rules.min_clearance, rules.min_ring, rules.min_track), (Some(0.1), Some(0.05), None));
    assert_eq!(rules.default_class().unwrap().clearance, Some(0.2));
    assert_eq!(rules.ignored, ["silk_overlap"]);
    let pair = |net: &str, class: &str| (net.to_owned(), class.to_owned());
    assert_eq!(rules.patterns, [pair("USB*", "Fast"), pair("CLK", "Fast")]);
    assert!(Rules::parse("{").is_err());
}

#[test]
fn rules_of_its_own() {
    let folder = std::env::temp_dir().join(format!("boardsim-dru-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let project = folder.join("a.kicad_pro");
    std::fs::write(&project, "{}").unwrap();
    let text = r#"(version 1)
# (rule "old" (constraint clearance (min 9mm)))
(rule "Tracks, outside"
    (layer outer)
    (condition "A.Type == 'track'") # why
    (constraint track_width (min 5mil))
    (constraint clearance (min 0.127mm)))
(rule all (constraint edge_clearance (min 0.3mm) (opt 0.5mm)) (constraint length (max 40mm)))"#;
    std::fs::write(folder.join("a.kicad_dru"), text.replace(" # why", "")).unwrap();
    let rules = Rules::load(&project).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    let least = |of: usize| rules.custom[of].least.iter().map(|(kind, mm)| format!("{kind} {mm:.3}")).collect::<Vec<_>>();
    assert_eq!(rules.custom.iter().map(|rule| rule.name.as_str()).collect::<Vec<_>>(), ["Tracks, outside", "all"]);
    assert_eq!(
        (least(0), least(1)),
        (vec!["track_width 0.127".into(), "clearance 0.127".into()], vec!["edge_clearance 0.300".to_owned()])
    );
    assert_eq!(
        (rules.custom[0].condition.as_str(), rules.custom[1].condition.as_str()),
        ("on layer outer, A.Type == 'track'", "")
    );
}
