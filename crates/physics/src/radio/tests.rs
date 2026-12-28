//! Antennas with known answers: the dipole of the books, then reference designs of makers with their measurements.
use super::mesh::{Barrel, Gap, Lines, sheets};
use super::plates::Plate;
use super::response::Response;
use super::sheets::{Driven, Sheets, Slab};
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
}

impl Design {
    fn sheets(&self) -> Sheets {
        let ground = &self.ground;
        let all = || self.antenna.iter().chain(ground).chain(self.back.iter().flatten());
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
            0 => inside(&self.antenna, p) || inside(ground, p),
            _ => {
                back.is_some_and(|back| inside(back, p))
                    || self.is_double && (inside(&self.antenna, p) && p.y > 1.0 || inside(&self.ground, p) && p.y > -4.0)
            }
        };
        let slab = Slab { from: 0.0, to: self.board_mm * 1e-3, er: 4.4, loss: 0.02 };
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
        sheets.without_board(is_board, own);
        sheets
    }

    fn response(&self, hertz: &[f64]) -> Response {
        Response::of(&self.sheets(), hertz).expect("solvable")
    }

    /// Frequency of the best match.
    fn best(&self, hertz: &[f64]) -> f64 {
        self.response(hertz).resonance(50.0).expect("a resonance").value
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
    }
}

#[test]
fn dn007_matches_where_it_was_measured() {
    // figure 2-8: best at 2.42 GHz, below -10 dB from 2.25 to 2.63 GHz. The length of the board is unknown and moves the match
    for length in [35.0, 65.0] {
        let best = dn007(length).best(&band(2.1e9, 3.0e9, 13));
        assert!((2.25e9..2.75e9).contains(&best), "{length} mm: {best}");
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
    }
}

#[test]
fn dn023_resonates_where_it_was_measured() {
    // figure 10: the best match lies at 850 and 912 MHz for tips of 11 and 1 mm. How deep it is cannot be compared: the cable of the measurement
    // is longer than the board and sends too
    for (tip, measured) in [(11.0, 850e6), (1.0, 912e6)] {
        let best = dn023(tip).best(&band(760e6, 1000e6, 13));
        assert!((best / measured - 1.0).abs() < 0.03, "{tip} mm: {best}");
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
    }
}

#[test]
fn dn024_has_the_impedance_that_was_measured() {
    // figure 5, cut at the marking: 29.6 + j11.3 Ω at 868 MHz, 136 - j65 Ω at 2.44 GHz
    let response = dn024(19.3).response(&[780e6, 830e6, 868e6, 910e6, 960e6, 2.3e9, 2.44e9, 2.6e9]);
    let low = response.impedance(868e6);
    assert!((17.0..35.0).contains(&low.re) && (-10.0..20.0).contains(&low.im), "{low:?}");
    let high = response.impedance(2.44e9);
    assert!((90.0..200.0).contains(&high.re) && (-150.0..-30.0).contains(&high.im), "{high:?}");
    // table 4: an efficiency of 97.7 % at 868 MHz; a gain of 3.35 dBi at 2.44 GHz for the uncut one
    assert!(response.efficiency(868e6).holds(0.977), "{:?}", response.efficiency(868e6));
    let uncut = dn024(38.0).response(&[2.3e9, 2.44e9, 2.6e9]);
    assert!(uncut.gain(2.44e9).holds(3.35), "{:?}", uncut.gain(2.44e9));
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
    }
}

#[test]
fn mifa_answers_to_board_and_ground() {
    // table 3: the thicker the board, the shorter the end for the same 2.44 GHz. The size of the ground is not given
    let hertz = band(1.9e9, 3.0e9, 12);
    for (tip, leg, board) in [(165.0, 170.0, 0.787), (0.0, 115.0, 1.575)] {
        let best = mifa(tip, leg, board, [5.0, 15.0, 14.0]).best(&hertz);
        assert!((best / 2.44e9 - 1.0).abs() < 0.07, "{board} mm: {best}");
    }
    // figure 25: about 2.2 GHz with -15 dB on a board of 50 mm by 50 mm
    let large = mifa(165.0, 170.0, 1.6, [15.0, 35.0, 43.0]).response(&hertz);
    let best = large.resonance(50.0).expect("a resonance").value;
    assert!((best / 2.2e9 - 1.0).abs() < 0.05, "{best}");
    assert!((10.0..25.0).contains(&large.return_loss(best, 50.0).value));
}
