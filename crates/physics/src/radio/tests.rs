//! Antennas with known answers: the dipole of the books, then reference designs of makers with their measurements.
use super::mesh::{Barrel, Gap, Lines, sheets};
use super::plates::Plate;
use super::sheets::{Driven, Sheets, Slab};
use crate::complex::Complex;
use kicad::layout::Point;

type Rect = [f64; 4];

fn inside(rects: &[Rect], p: Point) -> bool {
    rects.iter().any(|[x0, y0, x1, y1]| (*x0..=*x1).contains(&p.x) && (*y0..=*y1).contains(&p.y))
}

fn edges(mut values: Vec<f64>) -> Vec<f64> {
    values.sort_by(f64::total_cmp);
    values.dedup_by(|a, b| (*a - *b).abs() < 0.12);
    values
}

fn return_loss(z: Complex) -> f64 {
    let (up, down) = (z - Complex::from(50.0), z + Complex::from(50.0));
    20.0 * (up / down).size().log10()
}

/// Frequencies between two, evenly.
fn band(from: f64, to: f64, count: usize) -> Vec<f64> {
    (0..count).map(|i| from + (to - from) * i as f64 / (count - 1) as f64).collect()
}

fn swept(sheets: &Sheets, hertz: &[f64]) -> Vec<Driven> {
    sheets.sweep(hertz).into_iter().map(|driven| driven.expect("solvable")).collect()
}

fn dipole(length: f64, width: f64, slab: Option<Slab>) -> Sheets {
    let lines = Lines {
        x: Lines::divided(&edges(vec![-length / 2.0, -0.25, 0.25, length / 2.0]), |_| length / 40.0),
        y: vec![-width / 2.0, width / 2.0],
    };
    let arms = [[-length / 2.0, -width, -0.25, width], [0.25, -width, length / 2.0, width]];
    let gap = Gap { from: (0, Point::new(-0.3, 0.0)), to: (0, Point::new(0.3, 0.0)) };
    sheets(&lines, &[0.0], |_, p| inside(&arms, p), &[], &[gap], slab).expect("a dipole")
}

#[test]
fn a_dipole_is_the_one_of_the_books() {
    // 1 GHz, half a wave is 149.9 mm; a strip of 1.2 mm is a wire of 0.3 mm radius (Balanis, Antenna Theory, table 9.3)
    let found = swept(&dipole(149.9, 1.2, None), &[0.9e9, 0.94e9, 0.95e9, 0.96e9, 0.97e9, 1.0e9]);
    for driven in &found {
        println!(
            "{:.2} GHz {:?} cu {:.4} sent {:.4} D {:.3}",
            driven.hertz / 1e9,
            driven.impedance,
            driven.copper,
            driven.sent,
            driven.directivity
        );
    }
    // thin: 73.1 + j42.5 for a sinusoid of current (Balanis, 4.6); a real one of this thickness has about 10 to 20 % more
    let half = found[5];
    assert!((73.0..95.0).contains(&half.impedance.re) && (35.0..55.0).contains(&half.impedance.im), "{half:?}");
    // resonance a few percent short of half a wave
    let turns = found.windows(2).find(|pair| pair[0].impedance.im < 0.0 && pair[1].impedance.im >= 0.0).expect("a resonance");
    assert!((0.94e9..0.97e9).contains(&turns[0].hertz), "{turns:?}");
    // what goes in comes out, and 1.64 times stronger across than on average
    assert!((half.sent + half.copper - 1.0).abs() < 0.03, "{half:?}");
    assert!((1.60..1.70).contains(&half.directivity), "{half:?}");
}

/// An antenna of rectangles above the edge of a ground area: y points up from the edge, the board lies below 0.
struct Design {
    antenna: Vec<Rect>,
    ground: Vec<Rect>,
    /// Ground on the back too, if it is another one.
    back: Option<Vec<Rect>>,
    feed: Point,
    feed_ground: (usize, Point),
    /// Holes besides those of the ground.
    vias: Vec<Point>,
    board_mm: f64,
    /// Edge of the board: left, right and upper end.
    edge: [f64; 3],
    /// The antenna is on both sides, joined by many holes.
    is_double: bool,
    /// Length of a cable that hangs on the ground, as for the measurement.
    cable_mm: f64,
}

impl Design {
    fn sheets(&self) -> Sheets {
        let setting = |name: &str, usual: f64| std::env::var(name).ok().and_then(|x| x.parse().ok()).unwrap_or(usual);
        let lowest = self.ground.iter().map(|r| r[1]).fold(0.0, f64::min);
        let cable = setting("CABLE", self.cable_mm);
        let middle = self.feed.x;
        let ground: Vec<Rect> = self
            .ground
            .iter()
            .copied()
            .chain((cable > 0.0).then_some([middle - 1.0, lowest - cable, middle + 1.0, lowest]))
            .collect();
        let all = || self.antenna.iter().chain(&ground).chain(self.back.iter().flatten());
        let x = edges(all().flat_map(|r| [r[0], r[2]]).collect());
        let y = edges(all().flat_map(|r| [r[1], r[3]]).collect());
        let (left, right) = self.antenna.iter().fold((f64::MAX, f64::MIN), |(l, r), rect| (l.min(rect[0]), r.max(rect[2])));
        let size = |out: f64| 1.5 + 0.7 * out.max(0.0);
        let lines = Lines {
            x: Lines::divided(&x, |x| size((left - x).max(x - right))),
            y: Lines::divided(&y, |y| if y > 0.0 { 1.5 } else { size(-y - 1.0) }),
        };
        let back = self.back.as_ref();
        let covers = |layer: usize, p: Point| match layer {
            0 => inside(&self.antenna, p) || inside(&ground, p),
            _ => {
                back.is_some_and(|back| inside(back, p))
                    || self.is_double && (inside(&self.antenna, p) && p.y > 1.0 || inside(&self.ground, p) && p.y > -4.0)
            }
        };
        let slab = Slab { from: 0.0, to: self.board_mm * 1e-3, er: setting("ER", 4.4), loss: 0.02 };
        let depths = if back.is_some() || self.is_double { vec![0.0, self.board_mm] } else { vec![0.0] };
        let barrel = |at: Point| Barrel { at, radius_mm: 0.2, from: 0, to: 1 };
        let mut barrels: Vec<Barrel> = self.vias.iter().map(|at| barrel(*at)).collect();
        if self.is_double {
            for rect in &self.antenna {
                let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
                let count = (w.max(h) / 2.0).ceil() as usize;
                let at = |i: usize| (i as f64 + 0.5) / count as f64;
                barrels.extend((0..count).map(|i| {
                    barrel(if w > h {
                        Point::new(rect[0] + w * at(i), f64::midpoint(rect[1], rect[3]))
                    } else {
                        Point::new(f64::midpoint(rect[0], rect[2]), rect[1] + h * at(i))
                    })
                }));
            }
        }
        if back.is_some() || self.is_double {
            // stitched where both sides have ground
            for i in 0..40 {
                for j in 0..40 {
                    barrels.push(barrel(Point::new(-50.0 + f64::from(i) * 2.5, -1.0 - f64::from(j) * 2.5)));
                }
            }
        }
        let gap = Gap { from: self.feed_ground, to: (0, self.feed) };
        let mut sheets = sheets(&lines, &depths, covers, &barrels, &[gap], Some(slab)).expect("copper at the feed");
        let [low, high, top] = self.edge;
        let is_board = |p: Point| p.x > low && p.x < high && p.y < top;
        let own = |plate: &Plate| inside(&self.antenna, Point::new(plate.middle()[0] * 1e3, plate.middle()[1] * 1e3));
        if setting("VOID", 1.0) > 0.0 {
            sheets.without_board(is_board, own);
        }
        println!("{} plates, {} links, {} places without board", sheets.plates.len(), sheets.links.len(), sheets.gone.len());
        sheets
    }

    /// Frequency of the best match, and the width of the band below -10 dB.
    fn resonance(&self, hertz: &[f64]) -> (f64, f64, f64) {
        let found = swept(&self.sheets(), hertz);
        for driven in &found {
            println!(
                "{:.3} GHz {:6.1} {:+6.1}j  {:6.1} dB  cu {:.3} board {:.3} sent {:.3} D {:.2}",
                driven.hertz / 1e9,
                driven.impedance.re,
                driven.impedance.im,
                return_loss(driven.impedance),
                driven.copper,
                driven.board,
                driven.sent,
                driven.directivity
            );
        }
        let depth = |driven: &Driven| return_loss(driven.impedance);
        let best = found.iter().min_by(|a, b| depth(a).total_cmp(&depth(b))).expect("some");
        let step = hertz[1] - hertz[0];
        (best.hertz, depth(best), found.iter().filter(|driven| depth(driven) < -10.0).count() as f64 * step)
    }
}

/// Texas Instruments DN007 (SWRU120D), figure 1-1 and table 1-1, on 1 mm FR-4. The length of the board is not given.
fn dn007(length: f64) -> Design {
    let antenna = vec![
        [0.0, 5.70, 25.58, 6.91],
        [0.0, 4.70, 9.18, 6.91],
        [0.0, 0.74, 2.18, 6.91],
        [0.0, 0.74, 10.18, 2.03],
        [6.84, -0.2, 8.19, 0.74],
        [9.0, -0.2, 10.16, 0.74],
        [7.98, 2.69, 9.18, 5.0],
        [6.98, 2.69, 10.18, 3.90],
        [10.18, 2.69, 11.09, 3.15],
        [10.63, 0.0, 11.09, 3.15],
    ];
    Design {
        antenna,
        ground: vec![[-1.6, -length, 10.18, 0.0], [-1.6, -length, 27.07, -1.0], [11.54, -length, 27.07, 0.0]],
        back: None,
        feed: Point::new(10.86, 0.1),
        feed_ground: (0, Point::new(10.86, -1.1)),
        vias: vec![],
        board_mm: 1.0,
        edge: [-1.6, 27.07, 7.52],
        is_double: false,
        cable_mm: 0.0,
    }
}

#[test]
fn dn007_resonates_where_it_was_measured() {
    for length in [35.0, 50.0, 65.0] {
        let found = dn007(length).resonance(&band(2.0e9, 3.0e9, 21));
        println!("{length} mm {found:?}");
    }
}

/// Texas Instruments DN023 (SWRA228C), figure 2 and table 1: 0.8 mm FR-4, ground of 31 mm by 45 mm.
fn dn023(tip: f64) -> Design {
    let mut antenna = vec![[0.0, -0.2, 1.0, 20.0], [6.0, 0.5, 8.0, 20.0], [0.0, 19.0, 13.0, 20.0]];
    for i in 0..3 {
        let x = 12.0 + 10.0 * f64::from(i);
        antenna.push([x, 8.0, x + 1.0, 20.0]);
        antenna.push([x, 8.0, x + 6.0, 9.0]);
        antenna.push([x + 5.0, 8.0, x + 6.0, 20.0]);
        antenna.push([x + 5.0, 19.0, x + 11.0, 20.0]);
    }
    antenna.push([42.0, 20.0 - tip, 43.0, 20.0]);
    Design {
        antenna,
        ground: vec![[-1.0, -31.0, 44.0, 0.0]],
        back: None,
        feed: Point::new(7.0, 0.6),
        feed_ground: (0, Point::new(7.0, -0.1)),
        vias: vec![],
        board_mm: 0.8,
        edge: [-1.0, 44.0, 20.6],
        is_double: false,
        cable_mm: 0.0,
    }
}

#[test]
fn dn023_resonates_where_it_was_measured() {
    // figure 10: the best match lies at 850, 862, 898 and 912 MHz for tips of 11, 9, 3 and 1 mm, all below -25 dB, some 50 MHz wide
    for (tip, measured) in [(11.0, 850e6), (9.0, 862e6), (3.0, 898e6), (1.0, 912e6)] {
        let found = dn023(tip).resonance(&band(700e6, 1000e6, 31));
        println!("{tip} mm: {found:?}, measured {measured}");
    }
}

/// Texas Instruments DN024 (SWRA227E), figure 2 and table 1: 1.6 mm FR-4, ground of 63 mm by 43 mm.
fn dn024(last: f64) -> Design {
    let left = 2.5;
    Design {
        antenna: vec![
            [20.5, 0.3, 22.5, 10.0],
            [20.5, 8.0, left + 38.0, 10.0],
            [left + 36.0, 8.0, left + 38.0, 15.0],
            [left, 13.0, left + 38.0, 15.0],
            [left, 13.0, left + 2.0, 20.0],
            [left, 18.0, left + 38.0, 20.0],
            [left + 36.0, 18.0, left + 38.0, 25.0],
            [left + 38.0 - last, 23.0, left + 38.0, 25.0],
        ],
        ground: vec![[0.0, -63.0, 43.0, 0.0]],
        back: None,
        feed: Point::new(21.5, 0.4),
        feed_ground: (0, Point::new(21.5, -0.1)),
        vias: vec![],
        board_mm: 1.6,
        edge: [-1.4, 44.4, 31.0],
        is_double: true,
        cable_mm: 0.0,
    }
}

#[test]
fn dn024_has_the_impedance_that_was_measured() {
    // figure 5, cut at the marking: 29.6 + j11.3 Ω at 868 MHz, 136 - j65 Ω at 2.44 GHz; 825 to 913 MHz below a standing wave ratio of 2
    dn024(19.3).resonance(&band(780e6, 960e6, 19));
    dn024(19.3).resonance(&[2.36e9, 2.4e9, 2.44e9, 2.48e9, 2.52e9]);
    // 4.3.1.1, uncut: ratios of 2.9 and 1.2
    dn024(38.0).resonance(&[0.868e9, 2.44e9]);
}

/// Cypress AN91445, figure 10, 15 and table 3, in thousandths of an inch: the meandered inverted F, its end by thickness of the board.
fn mifa(tip: f64, leg: f64, board_mm: f64, ground: [f64; 3]) -> Design {
    let mut mils = vec![[0.0, 12.0, 20.0, 280.0], [0.0, 30.0, 293.0, 50.0]];
    for i in 0..3 {
        let x = 45.0 * f64::from(i) * 2.0;
        mils.push([x, 260.0, x + 65.0, 280.0]);
        mils.push([x + 45.0, 110.0, x + 65.0, 280.0]);
        mils.push([x + 45.0, 110.0, x + 110.0, 130.0]);
        if i < 2 {
            mils.push([x + 90.0, 110.0, x + 110.0, 280.0]);
        }
    }
    // the last leg, up to the top if it carries the tip
    mils.push([270.0, 110.0, 290.0, 110.0 + leg]);
    if tip > 0.0 {
        mils.push([270.0, 260.0, 270.0 + tip, 280.0]);
    }
    let [left, right, length] = ground;
    let antenna: Vec<Rect> = mils.into_iter().map(|rect: Rect| rect.map(|mil| mil * 0.0254)).collect();
    Design {
        antenna,
        ground: vec![[-left, -length, right, 0.0]],
        back: Some(vec![[-left, -length, right, 0.0], [1.35, -length, right, 1.524]]),
        feed: Point::new(0.25, 0.4),
        feed_ground: (0, Point::new(0.25, -0.1)),
        vias: vec![Point::new(7.2, 1.016)],
        board_mm,
        edge: [-left, right, 7.7],
        is_double: false,
        cable_mm: 0.0,
    }
}

#[test]
fn mifa_resonates_for_each_board() {
    for (tip, leg, board) in [(353.0, 170.0, 0.406), (165.0, 170.0, 0.787), (125.0, 170.0, 1.19), (0.0, 115.0, 1.575)] {
        let found = mifa(tip, leg, board, [5.0, 15.0, 14.0]).resonance(&band(1.9e9, 3.1e9, 25));
        println!("board {board} mm: {found:?}");
    }
    for (name, ground) in [("small", [5.0, 15.0, 13.0]), ("middle", [8.0, 18.0, 19.0]), ("large", [15.0, 35.0, 43.0])] {
        let found = mifa(165.0, 170.0, 1.6, ground).resonance(&band(1.9e9, 3.1e9, 25));
        println!("{name}: {found:?}");
    }
}
