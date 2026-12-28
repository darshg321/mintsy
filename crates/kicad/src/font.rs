//! A plain stroke font for texts on the silkscreen, drawn for this program. It takes about the space of the one in `KiCad`.
//!
//! A letter is a list of strokes, a stroke a list of points, a point two digits: `x` from the left, and `y` from the bottom. The base
//! line is at 2, small letters end at 6 and capitals at 8.
use crate::geometry::Point;

const BASE: f64 = 2.0;
const CAPITAL: f64 = 6.0;
/// Free space after a letter.
const GAP: f64 = 2.0;
/// Between base lines, in heights of a capital.
const LINE: f64 = 1.6;
const SPACE: f64 = 4.0;
const UNKNOWN: &str = "0208484202";

const LETTERS: [(char, &str); 100] = [
    ('A', "0206284642 0545"),
    ('B', "02083847463505 3544433202"),
    ('C', "4738180703123243"),
    ('D', "02082846442202"),
    ('E', "48080242 0535"),
    ('F', "480802 0535"),
    ('G', "47381807031232434525"),
    ('H', "0802 4842 0545"),
    ('I', "0828 1812 0222"),
    ('J', "3833221203"),
    ('K', "0802 4804 1542"),
    ('L', "080242"),
    ('M', "0208254842"),
    ('N', "02084248"),
    ('O', "180703123243473818"),
    ('P', "02083847463505"),
    ('Q', "180703123243473818 2442"),
    ('R', "02083847463505 2542"),
    ('S', "473818070615354443321203"),
    ('T', "0848 2822"),
    ('U', "080312324348"),
    ('V', "082248"),
    ('W', "0812253248"),
    ('X', "0842 0248"),
    ('Y', "082548 2522"),
    ('Z', "08480242"),
    ('0', "180703123243473818 1337"),
    ('1', "062822 0242"),
    ('2', "07183847460242"),
    ('3', "084825354443321203"),
    ('4', "32380444"),
    ('5', "480805354443321203"),
    ('6', "38180703123243443505"),
    ('7', "084812"),
    ('8', "15060718384746351504031232434435"),
    ('9', "45150607183847433212"),
    ('a', "1636454212031444"),
    ('b', "08023243453606"),
    ('c', "461605031242"),
    ('d', "48421203051646"),
    ('e', "044445361605031242"),
    ('f', "38281712 0636"),
    ('g', "461605031242 46413000"),
    ('h', "0802 06364542"),
    ('i', "0602 0808"),
    ('j', "161100 1818"),
    ('k', "0802 3604 0432"),
    ('l', "080312"),
    ('m', "0206162522 25364542"),
    ('n', "0206364542"),
    ('o', "160503123243453616"),
    ('p', "00063645433202"),
    ('q', "40461605031242"),
    ('r', "0206 051636"),
    ('s', "4616051434433202"),
    ('t', "18132232 0636"),
    ('u', "06031242 4642"),
    ('v', "062246"),
    ('w', "0612253246"),
    ('x', "0642 0246"),
    ('y', "0623 4600"),
    ('z', "06460242"),
    ('.', "0202"),
    (',', "1201"),
    (':', "0303 0606"),
    (';', "0606 0301"),
    ('-', "0535"),
    ('_', "0141"),
    ('+', "0545 2723"),
    ('=', "0646 0444"),
    ('/', "0248"),
    ('\\', "0842"),
    ('|', "0901"),
    ('(', "18070312"),
    (')', "08171302"),
    ('[', "18080212"),
    (']', "08181202"),
    ('{', "28171605141322"),
    ('}', "08171625141302"),
    ('<', "370533"),
    ('>', "073503"),
    ('!', "0804 0202"),
    ('?', "07183847462524 2222"),
    ('#', "1218 3238 0444 0646"),
    ('%', "0248 0818170708 3343423233"),
    ('&', "42071828270403122244"),
    ('*', "2824 0745 0547"),
    ('@', "3616143436 344447381807031232"),
    ('$', "473818070615354443321203 2921"),
    ('"', "0806 2826"),
    ('\'', "0806"),
    ('^', "062846"),
    ('`', "0817"),
    ('~', "05163445"),
    ('µ', "0006 03123243 4642"),
    ('Ω', "021213040718384744333242"),
    ('°', "1807162718"),
    ('±', "0646 2824 0242"),
    ('×', "0347 0743"),
    ('–', "0545"),
];

fn strokes(letter: char) -> impl Iterator<Item = Vec<(f64, f64)>> {
    let letter = if letter == 'μ' { 'µ' } else { letter };
    let drawn = LETTERS.iter().find(|(own, _)| *own == letter).map_or(UNKNOWN, |(_, drawn)| *drawn);
    let digit = |byte: u8| f64::from(byte.saturating_sub(b'0'));
    drawn.split(' ').map(move |stroke| stroke.as_bytes().as_chunks::<2>().0.iter().map(|[x, y]| (digit(*x), digit(*y))).collect())
}

/// Left, middle and right, or top, middle and bottom: -1, 0 and 1.
pub type Side = i8;

/// A text around its place, not yet turned. `size` is width and height of a letter; y down.
pub fn write(text: &str, size: (f64, f64), (horizontal, vertical): (Side, Side)) -> Vec<Vec<Point>> {
    let (wide, high) = (size.0 / CAPITAL, size.1 / CAPITAL);
    let lines: Vec<&str> = text.lines().collect();
    // KiCad puts the middle of a text, and not its base line, on the place
    let whole = size.1 * (1.0 + LINE * (lines.len().max(1) - 1) as f64);
    let top = match vertical {
        ..0 => 0.0,
        0 => -whole / 2.0,
        1.. => -whole,
    };
    let mut all = Vec::new();
    for (row, line) in lines.iter().enumerate() {
        let base = top + size.1 * (1.0 + LINE * row as f64);
        let mut letters = Vec::new();
        let mut x = 0.0;
        for letter in line.chars() {
            if letter.is_whitespace() {
                x += SPACE;
                continue;
            }
            let mut width = 0.0_f64;
            for stroke in strokes(letter) {
                width = stroke.iter().fold(width, |width, point| width.max(point.0));
                letters.push(stroke.into_iter().map(|(dx, y)| (x + dx, y - BASE)).collect::<Vec<_>>());
            }
            x += width + GAP;
        }
        let width = (x - GAP).max(0.0);
        let left = match horizontal {
            ..0 => 0.0,
            0 => -width / 2.0,
            1.. => -width,
        };
        let place = |(x, y): (f64, f64)| Point::new((left + x) * wide, base - y * high);
        all.extend(letters.into_iter().map(|stroke| stroke.into_iter().map(place).collect()));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_letter_is_well_drawn() {
        for (letter, drawn) in LETTERS {
            let strokes: Vec<_> = strokes(letter).collect();
            assert!(strokes.iter().all(|stroke| stroke.len() >= 2), "{letter}: a stroke has two ends");
            assert!(drawn.bytes().all(|b| b == b' ' || b.is_ascii_digit()) && !drawn.contains("  "), "{letter}");
            assert!(strokes.iter().flatten().all(|(x, _)| *x <= 4.0), "{letter} is too wide");
        }
        let ascii = (33..127u8).map(char::from).filter(|c| !LETTERS.iter().any(|(own, _)| own == c)).collect::<String>();
        assert_eq!(ascii, "", "letters that are missing");
    }

    #[test]
    fn a_text_sits_where_it_should() {
        let extent = |justify| {
            let points = write("H H", (1.2, 1.2), justify).concat();
            let of = |f: fn(&Point) -> f64| (points.iter().map(f).fold(9.0, f64::min), points.iter().map(f).fold(-9.0, f64::max));
            let round = |(a, b): (f64, f64)| ((a * 100.0_f64).round() / 100.0, (b * 100.0_f64).round() / 100.0);
            (round(of(|p| p.x)), round(of(|p| p.y)))
        };
        // two letters of 4 and a space of 4 after a gap of 2: 14 units of 0.2 mm
        assert_eq!(extent((0, 0)), ((-1.4, 1.4), (-0.6, 0.6)));
        assert_eq!(extent((-1, -1)), ((0.0, 2.8), (0.0, 1.2)));
        assert_eq!(extent((1, 1)), ((-2.8, 0.0), (-1.2, 0.0)));
        assert_eq!(write("A\nB", (1.0, 1.0), (0, 0)).len(), 4, "two lines");
    }
}
