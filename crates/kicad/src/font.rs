//! A plain stroke font for the texts of boards and schematics, drawn for this program.
//!
//! The one of `KiCad` may not be copied, but labels, pin names and values only fit where they stand if every letter takes the
//! same space. So the widths are those of `KiCad` (measured on its plots), and the letters are our own.
//!
//! A letter is drawn on a grid: 21 steps are the height of a capital, 14 that of a small letter, `y` points up from the foot of a letter.
//! `4,0 4,21` is a line, `|` begins another one. `h9,14` goes to 9,14 in a quarter of an ellipse that starts horizontally, `v9,14`
//! in one that starts vertically.
use crate::geometry::Point;
use std::collections::HashMap;
use std::sync::LazyLock;

/// Grid steps in the height of a capital.
const GRID: f64 = 21.0;
const SPACE: i32 = 16;
/// Letters stand a step below the base line.
const FOOT: f64 = -1.0;
/// Part of a letter's width that is only distance to the next one, in heights.
const GAP: f64 = 0.2;
/// What a tab ends at a multiple of, in heights.
const TAB: f64 = 2.4;
/// Between base lines, in heights.
pub const LINE: f64 = 1.62;
/// How far to the right the top of a slanted letter is, in heights.
const SLANT: f64 = 1.0 / 8.0;
/// Height of a line over a text and what it leaves free at both ends, in heights.
const BAR: f64 = 1.23;
const BAR_TRIM: f64 = 0.1;
/// Letters that are set higher or lower: size, and distance from the base line, in heights.
const SMALL: f64 = 0.8;
const RAISED: f64 = 0.35;
const LOWERED: f64 = 0.15;
/// Nobody nests them deeper, a damaged file might.
const MAX_DEPTH: usize = 8;

const LETTERS: &[(char, i32, &str)] = &[
    ('A', 18, "1,0 9,21 17,0|4,7 14,7"),
    ('B', 21, "4,11 13,11 h18,6 18,5 v13,0 4,0 4,21 12,21 h17,17 17,15 v12,11"),
    ('C', 21, "18,16 v12,21 11,21 h3,13 3,8 v11,0 12,0 h18,5"),
    ('D', 21, "4,0 4,21 10,21 h18,13 18,8 v10,0 4,0"),
    ('E', 19, "16,21 4,21 4,0 16,0|4,11 13,11"),
    ('F', 18, "16,21 4,21 4,0|4,11 13,11"),
    ('G', 21, "18,16 v12,21 11,21 h3,13 3,8 v11,0 12,0 h18,5 18,9 12,9"),
    ('H', 22, "4,0 4,21|18,0 18,21|4,11 18,11"),
    ('I', 10, "5,0 5,21"),
    ('J', 16, "12,21 12,5 v7,0 h2,5"),
    ('K', 21, "4,0 4,21|18,21 4,7|9,12 18,0"),
    ('L', 17, "4,21 4,0 16,0"),
    ('M', 24, "4,0 4,21 12,6 20,21 20,0"),
    ('N', 22, "4,0 4,21 18,0 18,21"),
    ('O', 22, "11,21 h3,13 3,8 v11,0 h19,8 19,13 v11,21"),
    ('P', 21, "4,0 4,21 13,21 h18,17 18,14 v13,10 4,10"),
    ('Q', 22, "11,21 h3,13 3,8 v11,0 h19,8 19,13 v11,21|13,6 19,-2"),
    ('R', 21, "4,0 4,21 13,21 h18,17 18,14 v13,10 4,10|11,10 18,0"),
    ('S', 20, "17,17 v11,21 9,21 h3,16 v8,11 12,10 h17,5 v11,0 9,0 h3,4"),
    ('T', 16, "1,21 15,21|8,21 8,0"),
    ('U', 22, "4,21 4,7 v11,0 h18,7 18,21"),
    ('V', 18, "1,21 9,0 17,21"),
    ('W', 24, "2,21 7,0 12,16 17,0 22,21"),
    ('X', 20, "3,21 17,0|17,21 3,0"),
    ('Y', 18, "1,21 9,10 17,21|9,10 9,0"),
    ('Z', 20, "3,21 17,21 3,0 17,0"),
    ('0', 20, "10,21 h3,13 3,8 v10,0 h17,8 17,13 v10,21"),
    ('1', 20, "4,17 10,21 10,0|4,0 16,0"),
    ('2', 20, "3,17 v9,21 11,21 h17,16 17,15 16,12 3,0 17,0"),
    ('3', 20, "3,21 17,21 9,13 11,13 h17,8 17,5 v11,0 8,0 h3,3"),
    ('4', 20, "14,0 14,21 3,6 18,6"),
    ('5', 20, "16,21 5,21 4,11 6,13 11,13 h17,8 17,5 v11,0 8,0 h3,3"),
    ('6', 20, "15,21 11,21 h3,12 3,6 v9,0 11,0 h17,5 17,8 v11,13 9,13 h3,8"),
    ('7', 20, "3,21 17,21 8,0"),
    ('8', 20, "9,12 h4,16 4,17 v9,21 11,21 h16,17 16,16 v11,12 9,12 h3,7 3,5 v9,0 11,0 h17,5 17,7 v11,12"),
    ('9', 20, "5,0 9,0 h17,9 17,15 v11,21 9,21 h3,16 3,13 v9,8 11,8 h17,13"),
    ('a', 19, "4,12 v8,14 10,14 h15,10 15,0|15,8 8,8 h3,4 v8,0 h15,4"),
    ('b', 19, "4,0 4,21|4,9 v10,14 h16,8 16,6 v10,0 h4,5"),
    ('c', 18, "15,12 v10,14 h3,8 3,6 v10,0 h15,2"),
    ('d', 19, "15,0 15,21|15,9 v9,14 h3,8 3,6 v9,0 h15,5"),
    ('e', 18, "3,7 15,7 15,9 v9,14 h3,8 3,5 v9,0 11,0 h15,2"),
    ('f', 12, "11,21 h5,16 5,0|1,14 10,14"),
    ('g', 19, "15,14 15,-2 v10,-7 8,-7 4,-6|15,9 v9,14 h3,8 3,6 v9,0 h15,5"),
    ('h', 19, "4,0 4,21|4,9 v10,14 h15,9 15,0"),
    ('i', 10, "5,0 5,14|5,20 5,21"),
    ('j', 10, "5,14 5,-3 v1,-7|5,20 5,21"),
    ('k', 17, "4,0 4,21|14,14 4,5|8,9 15,0"),
    ('l', 11, "5,21 5,3 v8,0"),
    ('m', 28, "4,0 4,14|4,9 v9,14 h14,9 14,0|14,9 v19,14 h24,9 24,0"),
    ('n', 19, "4,0 4,14|4,9 v10,14 h15,9 15,0"),
    ('o', 19, "9,14 h3,8 3,6 v9,0 10,0 h16,6 16,8 v10,14 9,14"),
    ('p', 19, "4,14 4,-7|4,9 v10,14 h16,8 16,6 v10,0 h4,5"),
    ('q', 19, "15,14 15,-7|15,9 v9,14 h3,8 3,6 v9,0 h15,5"),
    ('r', 13, "4,0 4,14|4,8 v11,14 12,14"),
    ('s', 17, "14,12 v9,14 8,14 h3,11 v7,8 10,6 h14,3 v9,0 8,0 h3,2"),
    ('t', 12, "5,20 5,4 v9,0 10,0|1,14 10,14"),
    ('u', 19, "4,14 4,5 v9,0 h15,5|15,14 15,0"),
    ('v', 16, "2,14 8,0 14,14"),
    ('w', 22, "2,14 6,0 11,11 16,0 20,14"),
    ('x', 17, "3,14 14,0|14,14 3,0"),
    ('y', 16, "2,14 8,0|14,14 6,-5 3,-7 1,-7"),
    ('z', 17, "3,14 14,14 3,0 14,0"),
    ('.', 10, "5,1 5,0"),
    (',', 10, "5,1 5,0 3,-4"),
    (':', 10, "5,13 5,12|5,1 5,0"),
    (';', 10, "5,13 5,12|5,1 5,0 3,-4"),
    ('!', 10, "5,21 5,7|5,1 5,0"),
    ('?', 18, "3,17 v8,21 10,21 h15,17 15,15 9,9 9,6|9,1 9,0"),
    ('-', 26, "5,8 21,8"),
    ('_', 16, "0,-2 16,-2"),
    ('+', 26, "5,8 21,8|13,16 13,0"),
    ('=', 26, "5,11 21,11|5,5 21,5"),
    ('/', 22, "20,22 2,-5"),
    ('\\', 14, "2,22 12,-5"),
    ('|', 20, "10,25 10,-7"),
    ('(', 14, "10,25 7,21 5,15 5,3 7,-3 10,-7"),
    (')', 14, "4,25 7,21 9,15 9,3 7,-3 4,-7"),
    ('[', 14, "10,25 5,25 5,-7 10,-7"),
    (']', 14, "4,25 9,25 9,-7 4,-7"),
    ('{', 14, "10,25 h7,22 7,12 v4,9 h7,6 7,-4 v10,-7"),
    ('}', 14, "4,25 h7,22 7,12 v10,9 h7,6 7,-4 v4,-7"),
    ('<', 26, "21,14 5,8 21,2"),
    ('>', 26, "5,14 21,8 5,2"),
    ('#', 21, "9,23 6,-2|16,23 13,-2|3,14 19,14|2,7 18,7"),
    ('%', 24, "4,0 20,21|7,21 h3,17 v7,13 h11,17 v7,21|17,8 h13,4 v17,0 h21,4 v17,8"),
    ('&', 26, "23,0 7,16 7,17 v11,21 h15,17 15,16 6,9 4,6 4,5 v10,0 11,0 17,3 21,11"),
    ('*', 16, "8,21 8,15|2,17 8,15 14,17|4,10 8,15 12,10"),
    ('@', 27, "19,11 v14,15 13,15 h8,11 8,9 v13,5 h19,10|19,15 19,7 v21,5 h25,10 25,11 v15,21 13,21 h2,11 2,9 v13,-2 15,-2 20,0"),
    ('$', 20, "17,17 v11,21 9,21 h3,16 v8,11 12,10 h17,5 v11,0 9,0 h3,4|10,24 10,-3"),
    ('"', 16, "5,21 5,17|11,21 11,17"),
    ('\'', 10, "5,21 5,17"),
    ('^', 12, "2,17 6,21 10,17"),
    ('`', 8, "2,22 6,18"),
    ('~', 15, "2,7 v5,10 10,7 h13,10"),
    ('¢', 18, "15,12 v10,14 h3,8 3,6 v10,0 h15,2|10,18 10,-4"),
    ('£', 19, "16,17 v11,21 h6,16 6,7 v3,0 16,0|3,10 12,10"),
    ('¥', 24, "4,21 12,10 20,21|12,10 12,0|6,10 18,10|6,5 18,5"),
    ('§', 18, "14,19 v9,21 h4,17 5,14 13,9 14,6 v9,3|9,18 h14,13 v9,-4 h4,-1"),
    ('©', 36, "18,21 h7,10 v18,-1 h29,10 v18,21|23,13 v18,16 h13,10 v18,4 h23,7"),
    ('®', 36, "18,21 h7,10 v18,-1 h29,10 v18,21|14,4 14,16 19,16 h22,13 v19,10 14,10|18,10 22,4"),
    ('°', 16, "8,21 h4,17 v8,13 h12,17 v8,21"),
    ('±', 26, "5,10 21,10|13,18 13,2|5,-1 21,-1"),
    ('²', 16, "4,19 v8,21 h12,18 4,9 12,9"),
    ('³', 16, "4,21 12,21 7,16 8,16 h12,12 v8,9 h4,10"),
    ('¹', 16, "5,19 8,21 8,9|5,9 11,9"),
    ('µ', 22, "4,14 4,-7|4,5 v9,0 h15,5|15,14 15,3 v18,0"),
    ('·', 16, "8,9 8,8"),
    ('¼', 22, "4,-1 18,22|3,19 6,21 6,11|17,0 17,10 12,3 19,3"),
    ('½', 22, "4,-1 18,22|3,19 6,21 6,11|12,8 v16,10 h19,7 12,0 19,0"),
    ('¾', 22, "4,-1 18,22|2,21 8,21 5,17 h8,14 v5,11 2,12|17,0 17,10 12,3 19,3"),
    ('«', 20, "9,12 3,7 9,2|16,12 10,7 16,2"),
    ('»', 20, "4,12 10,7 4,2|11,12 17,7 11,2"),
    ('¬', 26, "5,11 21,11 21,5"),
    ('¿', 18, "15,-3 v10,-7 8,-7 h3,-3 3,-1 9,5 9,8|9,13 9,14"),
    ('¡', 10, "5,-7 5,7|5,13 5,14"),
    ('Æ', 26, "1,0 12,21 23,21|12,21 12,0 23,0|5,7 12,7|12,11 20,11"),
    ('æ', 28, "4,12 v8,14 9,14 h14,10 14,4 v19,0 20,0 h25,2|14,8 8,8 h3,4 v8,0 h14,4|14,7 25,7 25,9 v19,14 h14,9"),
    ('Ø', 22, "11,21 h3,13 3,8 v11,0 h19,8 19,13 v11,21|3,-2 19,23"),
    ('ø', 19, "9,14 h3,8 3,6 v9,0 10,0 h16,6 16,8 v10,14 9,14|3,-1 16,15"),
    ('ß', 23, "4,0 4,16 v10,21 h16,17 16,15 v11,12 13,11 h18,5 v12,0 9,0"),
    ('Ð', 21, "4,0 4,21 10,21 h18,13 18,8 v10,0 4,0|1,11 10,11"),
    ('đ', 19, "15,0 15,21|15,9 v9,14 h3,8 3,6 v9,0 h15,5|9,18 18,18"),
    ('Ł', 17, "4,21 4,0 16,0|1,8 10,14"),
    ('ł', 11, "5,21 5,3 v8,0|1,9 9,14"),
    ('ı', 10, "5,0 5,14"),
    ('Γ', 18, "4,0 4,21 16,21"),
    ('Δ', 18, "1,0 9,21 17,0 1,0"),
    ('Θ', 24, "12,21 h4,13 4,8 v12,0 h20,8 20,13 v12,21|9,11 15,11"),
    ('Λ', 18, "1,0 9,21 17,0"),
    ('Ξ', 19, "3,21 16,21|5,11 14,11|3,0 16,0"),
    ('Π', 22, "4,0 4,21 18,21 18,0"),
    ('Σ', 19, "16,21 3,21 11,11 3,0 16,0"),
    ('Φ', 22, "11,21 11,0|11,17 h3,11 3,10 v11,4 h19,10 19,11 v11,17"),
    ('Ψ', 22, "11,21 11,0|3,21 3,13 v11,6 h19,13 19,21"),
    ('Ω', 24, "3,0 9,0 9,3 v4,12 h12,21 h20,12 v15,3 15,0 21,0"),
    ('α', 21, "18,14 v12,0 9,0 h3,6 3,8 v9,14 10,14 h15,5 v18,0"),
    ('β', 19, "4,-7 4,16 v9,21 h15,17 v10,12 h16,7 16,5 v10,0 h4,4|8,12 10,12"),
    ('γ', 16, "1,14 v4,14 8,1 8,-7|14,14 8,1"),
    ('δ', 19, "14,19 v10,21 h5,18 13,12 16,8 16,6 v9,0 h3,6 3,8 v9,13"),
    ('ε', 17, "14,12 v9,14 h4,11 v8,7 11,7|8,7 h3,3 v8,0 h14,2"),
    ('η', 19, "4,0 4,14|4,9 v10,14 h15,9 15,-7"),
    ('θ', 19, "9,21 h3,13 3,8 v9,0 h15,8 15,13 v9,21|3,11 15,11"),
    ('λ', 16, "2,21 v5,18 14,0|2,0 8,11"),
    ('π', 23, "3,14 20,14|7,14 7,4 v5,0|16,14 16,3 v19,0"),
    ('ρ', 20, "4,-7 4,8 v10,14 h16,8 16,6 v10,0 h4,5"),
    ('σ', 20, "18,14 9,14 h3,8 3,6 v9,0 h16,6 16,8 v11,14"),
    ('τ', 20, "3,14 17,14|10,14 10,3 v14,0"),
    ('φ', 22, "8,14 h3,8 v11,0 h19,8 v14,14 h11,10 11,-7"),
    ('ω', 22, "6,14 h2,7 2,4 v7,0 h11,4 11,8|11,4 v15,0 h20,4 20,7 v16,14"),
    ('Б', 21, "16,21 4,21 4,0 13,0 h18,5 18,7 v13,12 4,12"),
    ('Д', 24, "2,-4 2,0 22,0 22,-4|5,0 v9,21 19,21 19,0"),
    ('Ж', 32, "16,0 16,21|3,21 13,11 3,0|13,11 19,11|29,21 19,11 29,0"),
    ('З', 20, "3,18 v9,21 h16,16 v10,11 7,11|10,11 h17,5 v9,0 h3,3"),
    ('И', 22, "4,21 4,0 18,21 18,0"),
    ('Л', 22, "2,0 v6,3 8,21 18,21 18,0"),
    ('У', 20, "3,21 10,7|17,21 9,3 v5,0 3,0"),
    ('Ц', 22, "4,21 4,0 20,0 20,-4|17,0 17,21"),
    ('Ч', 20, "4,21 4,14 v9,9 16,9|16,21 16,0"),
    ('Ш', 30, "4,21 4,0 26,0 26,21|15,0 15,21"),
    ('Щ', 30, "4,21 4,0 28,0 28,-4|26,0 26,21|15,0 15,21"),
    ('Ъ', 23, "1,21 7,21 7,0 15,0 h20,5 20,7 v15,12 7,12"),
    ('Ы', 29, "4,21 4,0 12,0 h17,5 17,7 v12,12 4,12|25,0 25,21"),
    ('Ь', 21, "4,21 4,0 13,0 h18,5 18,7 v13,12 4,12"),
    ('Э', 21, "3,17 v9,21 10,21 h18,13 18,8 v10,0 9,0 h3,4|8,11 18,11"),
    ('Ю', 30, "4,0 4,21|4,11 11,11|19,21 h11,13 11,8 v19,0 h27,8 27,13 v19,21"),
    ('Я', 21, "17,0 17,21 8,21 h3,17 3,14 v8,10 17,10|10,10 3,0"),
    ('б', 19, "15,21 h4,14 3,8 3,6 v9,0 h16,6 16,8 v9,14 h3,8"),
    ('в', 18, "4,7 11,7 h15,4 v11,0 4,0 4,14 10,14 h14,11 v10,7"),
    ('г', 15, "4,0 4,14 13,14"),
    ('д', 19, "2,-4 2,0 17,0 17,-4|4,0 v7,14 14,14 14,0"),
    ('ж', 24, "12,0 12,14|2,14 9,7 2,0|9,7 15,7|22,14 15,7 22,0"),
    ('з', 16, "3,12 v7,14 h12,10 v8,7 6,7|8,7 h13,3 v7,0 h2,2"),
    ('и', 20, "4,14 4,0 15,14 15,0"),
    ('к', 17, "4,0 4,14|14,14 6,7 15,0|4,7 6,7"),
    ('л', 18, "2,0 v5,2 6,14 14,14 14,0"),
    ('м', 22, "4,0 4,14 11,3 18,14 18,0"),
    ('н', 19, "4,0 4,14|15,0 15,14|4,7 15,7"),
    ('п', 19, "4,0 4,14 15,14 15,0"),
    ('т', 14, "1,14 13,14|7,14 7,0"),
    ('ф', 22, "11,21 11,-7|11,14 h3,8 3,6 v11,0 h19,6 19,8 v11,14"),
    ('ц', 19, "4,14 4,0 17,0 17,-4|15,0 15,14"),
    ('ч', 18, "4,14 4,10 v8,6 14,6|14,14 14,0"),
    ('ш', 24, "4,14 4,0 20,0 20,14|12,0 12,14"),
    ('щ', 24, "4,14 4,0 22,0 22,-4|20,0 20,14|12,0 12,14"),
    ('ъ', 18, "1,14 5,14 5,0 11,0 h15,4 v11,8 5,8"),
    ('ы', 24, "4,14 4,0 10,0 h14,4 v10,8 4,8|20,0 20,14"),
    ('ь', 17, "4,14 4,0 10,0 h14,4 v10,8 4,8"),
    ('э', 18, "3,12 v8,14 h15,8 15,6 v8,0 h3,2|7,7 15,7"),
    ('ю', 26, "4,0 4,14|4,7 9,7|16,14 h9,8 9,6 v16,0 h23,6 23,8 v16,14"),
    ('я', 18, "14,0 14,14 7,14 h3,11 v7,7 14,7|8,7 3,0"),
    ('–', 12, "0,8 12,8"),
    ('—', 24, "0,8 24,8"),
    ('‘', 10, "6,21 4,18 4,17"),
    ('’', 10, "5,21 5,20 4,17"),
    ('“', 16, "7,21 5,18 5,17|12,21 10,18 10,17"),
    ('”', 16, "6,21 6,20 5,17|11,21 11,20 10,17"),
    ('„', 16, "6,1 6,0 5,-3|11,1 11,0 10,-3"),
    ('•', 26, "13,11 h10,8 v13,5 h16,8 v13,11"),
    ('…', 30, "5,1 5,0|15,1 15,0|25,1 25,0"),
    ('€', 21, "18,17 v12,21 h5,13 5,8 v12,0 h18,4|2,13 14,13|2,8 13,8"),
    ('™', 24, "2,21 10,21|6,21 6,11|13,11 13,21 17,15 21,21 21,11"),
    ('←', 26, "21,8 5,8|10,13 5,8 10,3"),
    ('→', 26, "5,8 21,8|16,13 21,8 16,3"),
    ('↑', 26, "13,0 13,16|8,11 13,16 18,11"),
    ('↓', 26, "13,16 13,0|8,5 13,0 18,5"),
    ('↔', 26, "5,8 21,8|9,12 5,8 9,4|17,12 21,8 17,4"),
    ('∞', 26, "13,8 v8,12 h4,8 v8,4 h13,8 v18,12 h22,8 v18,4 h13,8"),
    ('√', 25, "3,9 6,9 11,0 19,24 24,24"),
    ('≈', 26, "5,10 v9,13 17,10 h21,13|5,4 v9,7 17,4 h21,7"),
    ('≠', 26, "5,11 21,11|5,5 21,5|18,15 8,1"),
    ('≤', 26, "21,16 5,11 21,6|5,1 21,1"),
    ('≥', 26, "5,16 21,11 5,6|5,1 21,1"),
    ('×', 26, "7,14 19,2|19,14 7,2"),
    ('÷', 26, "5,8 21,8|13,15 13,14|13,2 13,1"),
    ('⌀', 26, "13,16 h5,8 v13,0 h21,8 v13,16|5,-1 21,17"),
    ('℃', 28, "5,21 h2,18 v5,15 h8,18 v5,21|26,16 v20,21 19,21 h12,13 12,8 v19,0 20,0 h26,5"),
];

/// Letters that look like others.
const TWINS: &[(&str, &str)] = &[
    ("ΑΒΕΖΗΙΚΜΝΟΡΤΥΧ", "ABEZHIKMNOPTYX"),
    ("АВЕКМНОРСТХІЈЅ", "ABEKMHOPCTXIJS"),
    ("ГПФ", "ΓΠΦ"),
    ("аеорсухіјѕ", "aeopcyxijs"),
    ("ĸκ", "кк"),
    ("μοινυχ∅∆−‐‑∙∑", "µoıvuxøΔ---·Σ"),
];

/// Letters with a mark on them: the letter, the plain one, the mark.
const MARKED: &str = "ÀA`ÁA´ÂA^ÃA~ÄA¨ÅA°ÇC¸ÈE`ÉE´ÊE^ËE¨ÌI`ÍI´ÎI^ÏI¨ÑN~ÒO`ÓO´ÔO^ÕO~ÖO¨ÙU`ÚU´ÛU^ÜU¨ÝY´àa`áa´âa^ãa~äa¨åa°çc¸èe`ée´êe^ëe¨ìı`íı´îı^ïı¨ñn~\
òo`óo´ôo^õo~öo¨ùu`úu´ûu^üu¨ýy´ÿy¨ĀA¯āa¯ĂAˇăaˇĄA˛ąa˛ĆC´ćc´ĊC˙ċc˙ČCˇčcˇĎDˇďdˇĒE¯ēe¯ĖE˙ėe˙ĘE˛ęe˛ĚEˇěeˇĞGˇğgˇĠG˙ġg˙ĪI¯īı¯ĮI˛įi˛İI˙ŃN´ńn´ŇNˇňnˇŌO¯ōo¯\
ŐO¨őo¨ŔR´ŕr´ŘRˇřrˇŚS´śs´ŞS¸şs¸ŠSˇšsˇŢT¸ţt¸ŤTˇťtˇŪU¯ūu¯ŮU°ůu°ŰU¨űu¨ŲU˛ųu˛ŸY¨ŹZ´źz´ŻZ˙żz˙ŽZˇžzˇάα´έε´ήη´ίı´όo´ύu´ώω´ЁE¨ёe¨ЇI¨їı¨ЙИˇйиˇ";

/// Marks over a small letter, from the middle of the letter. Capitals have them 7 steps higher.
const MARKS: &[(char, &str)] = &[
    ('`', "-3,22 1,18"),
    ('´', "3,22 -1,18"),
    ('^', "-4,18 0,22 4,18"),
    ('~', "-5,18 v-2,21 2,18 h5,21"),
    ('¨', "-3,20 -3,19|3,20 3,19"),
    ('°', "0,24 h-3,21 v0,18 h3,21 v0,24"),
    ('¯', "-4,19 4,19"),
    ('ˇ', "-4,22 0,18 4,22"),
    ('˙', "0,20 0,19"),
    ('¸', "0,0 1,-3 v-3,-6"),
    ('˛', "3,0 h1,-4 v5,-6"),
];

/// Shown for a letter that is not there.
const UNKNOWN: (i32, &str) = (26, "5,0 5,16 21,16 21,0 5,0");

type Stroke = Vec<(f64, f64)>;

#[derive(Debug, Clone, Default)]
struct Letter {
    /// In steps of the grid, with the distance to the next one.
    width: f64,
    strokes: Vec<Stroke>,
}

/// Straight pieces a quarter of an ellipse is made of.
const PIECES: usize = 4;

fn strokes(drawn: &str) -> Vec<Stroke> {
    let stroke = |drawn: &str| {
        let mut points: Stroke = Vec::new();
        for word in drawn.split(' ') {
            let bent = word.starts_with(['h', 'v']);
            let place = if bent { &word[1..] } else { word };
            let Some((x, y)) = place.split_once(',').and_then(|(x, y)| Some((x.parse::<f64>().ok()?, y.parse::<f64>().ok()?)))
            else {
                continue;
            };
            if let Some((from_x, from_y)) = points.last().copied().filter(|_| bent) {
                for piece in 1..PIECES {
                    let (sin, cos) = (std::f64::consts::FRAC_PI_2 * piece as f64 / PIECES as f64).sin_cos();
                    let (along_x, along_y) = if word.starts_with('h') { (sin, 1.0 - cos) } else { (1.0 - cos, sin) };
                    points.push((from_x + (x - from_x) * along_x, from_y + (y - from_y) * along_y));
                }
            }
            points.push((x, y));
        }
        points
    };
    drawn.split('|').map(stroke).collect()
}

/// The space beside a letter, 5 steps on either side of a stem. The table above has 4, which would look crowded.
fn spaced(name: char, width: f64, mut strokes: Vec<Stroke>) -> Letter {
    if name.is_alphanumeric() || "%&@?*$".contains(name) {
        let narrower = ((width - 10.0) / (width - 8.0)).max(0.8);
        strokes.iter_mut().flatten().for_each(|(x, _)| *x = width / 2.0 + (*x - width / 2.0) * narrower);
    }
    Letter { width, strokes }
}

static FONT: LazyLock<HashMap<char, Letter>> = LazyLock::new(|| {
    let letter = |(name, width, drawn): &(char, i32, &str)| (*name, spaced(*name, f64::from(*width), strokes(drawn)));
    let mut font: HashMap<char, Letter> = LETTERS.iter().map(letter).collect();
    font.insert('□', Letter { width: f64::from(UNKNOWN.0), strokes: strokes(UNKNOWN.1) });
    for (names, twins) in TWINS {
        for (name, twin) in names.chars().zip(twins.chars()) {
            if let Some(letter) = font.get(&twin).cloned() {
                font.insert(name, letter);
            }
        }
    }
    let marked: Vec<char> = MARKED.chars().collect();
    for [name, plain, mark] in marked.as_chunks::<3>().0 {
        let drawn = MARKS.iter().find(|(own, _)| own == mark).map_or("", |(_, drawn)| *drawn);
        let Some(mut letter) = font.get(plain).cloned() else { continue };
        let is_above = !matches!(mark, '¸' | '˛');
        let up = if is_above && (plain.is_uppercase() || matches!(plain, 'd' | 't')) { 6.0 } else { 0.0 };
        // tall letters have it beside them
        let middle = if matches!(plain, 'd' | 't') { letter.width } else { (letter.width / 2.0).floor() };
        letter
            .strokes
            .extend(strokes(drawn).into_iter().map(|stroke| stroke.into_iter().map(|(x, y)| (x + middle, y + up)).collect()));
        font.insert(*name, letter);
    }
    font
});

/// Whether every letter of the text is there. Chinese ones, for example, are not.
#[cfg(test)]
fn knows(text: &str) -> bool {
    text.chars().all(|letter| letter.is_whitespace() || letter.is_control() || FONT.contains_key(&letter))
}

/// One line of a text that is being set: from its start on the base line, in heights of a capital, y up.
#[derive(Debug, Default)]
struct Line {
    x: f64,
    strokes: Vec<Stroke>,
}

impl Line {
    /// `size` and `up` are of letters in `_{...}` and `^{...}`.
    fn set(&mut self, text: &str, size: f64, up: f64, depth: usize) {
        let mut rest = text;
        while let Some(letter) = rest.chars().next() {
            if depth < MAX_DEPTH
                && let Some((mark, inner, after)) = marked(rest)
            {
                let start = self.x;
                match mark {
                    '~' => {
                        self.set(inner, size, up, depth + 1);
                        let height = up + size * BAR;
                        // the last letter brings its distance to the next one
                        let (from, to) = (start + size * BAR_TRIM, self.x - size * BAR_TRIM);
                        if to > from {
                            self.strokes.push(vec![(from, height), (to, height)]);
                        }
                    }
                    '^' => self.set(inner, size * SMALL, up + size * RAISED, depth + 1),
                    _ => self.set(inner, size * SMALL, up - size * LOWERED, depth + 1),
                }
                rest = after;
                continue;
            }
            rest = &rest[letter.len_utf8()..];
            if letter == '\t' {
                self.x = ((self.x / TAB).floor() + 1.0) * TAB;
            } else if letter.is_whitespace() {
                self.x += f64::from(SPACE) / GRID * size;
            } else if !letter.is_control() {
                let known = FONT.get(&letter).or_else(|| FONT.get(&'□'));
                let Some(known) = known else { continue };
                let scale = size / GRID;
                let at = |(x, y): &(f64, f64)| (self.x + x * scale, up + (y + FOOT) * scale);
                self.strokes.extend(known.strokes.iter().map(|stroke| stroke.iter().map(at).collect()));
                self.x += known.width * scale;
            }
        }
    }
}

/// The mark, what is in its brackets, and what follows, if the text starts with `~{`, `_{` or `^{`.
pub fn marked(text: &str) -> Option<(char, &str, &str)> {
    let mark = text.chars().next().filter(|mark| matches!(mark, '~' | '_' | '^'))?;
    let inner = text[1..].strip_prefix('{')?;
    let mut depth = 1;
    for (at, letter) in inner.char_indices() {
        depth += i32::from(letter == '{') - i32::from(letter == '}');
        if depth == 0 {
            return Some((mark, &inner[..at], &inner[at + 1..]));
        }
    }
    None
}

/// Width of one line in heights of a capital, as `KiCad` counts it.
pub fn width(line: &str) -> f64 {
    let mut own = Line::default();
    own.set(line, 1.0, 0.0, 0);
    (own.x - GAP).max(0.0)
}

/// Left, middle and right, or top, middle and bottom: -1, 0 and 1.
pub type Side = i8;

/// How a text stands at its place.
#[derive(Debug, Clone, Copy)]
pub struct Style {
    /// Width and height of a capital.
    pub size: (f64, f64),
    /// Which part of the text is at its place.
    pub side: (Side, Side),
    pub italic: bool,
    /// Of the lines it is drawn with.
    pub pen: f64,
}

/// A text around its place, not yet turned; y down.
pub fn write(text: &str, style: Style) -> Vec<Vec<Point>> {
    let (wide, high) = style.size;
    let lines: Vec<&str> = text.split('\n').collect();
    // these are the places KiCad gives them: letters stand a little higher than the middle of their line
    let whole = high * (1.17 + LINE * (lines.len() - 1) as f64);
    let top = match style.side.1 {
        ..0 => 0.0,
        0 => -whole / 2.0,
        1.. => -whole,
    };
    let edge = style.pen / 1.52;
    let mut all = Vec::new();
    for (row, text) in lines.iter().enumerate() {
        let mut line = Line::default();
        line.set(text.trim_end_matches('\r'), 1.0, 0.0, 0);
        let width = line.x * wide;
        let left = match style.side.0 {
            ..0 => edge,
            0 => -width / 2.0,
            1.. => -width - edge,
        };
        let base = top + high * (1.0 + LINE * row as f64) - style.pen * 0.052;
        let slant = if style.italic { SLANT * high } else { 0.0 };
        let place = |(x, y): (f64, f64)| Point::new(left + x * wide + y * slant, base - y * high);
        all.extend(line.strokes.into_iter().map(|stroke| stroke.into_iter().map(place).collect()));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_letter_is_well_drawn() {
        for (name, letter) in FONT.iter() {
            assert!(!letter.strokes.is_empty(), "{name} is empty");
            assert!(letter.strokes.iter().all(|stroke| stroke.len() >= 2), "{name}: a stroke has two ends");
            for (x, y) in letter.strokes.iter().flatten() {
                assert!((-1.0..=letter.width + 6.0).contains(x) && (-8.0..=31.0).contains(y), "{name} reaches {x},{y}");
            }
        }
        let missing: String = (33..127u8).map(char::from).filter(|c| !FONT.contains_key(c)).collect();
        assert_eq!(missing, "", "letters that are missing");
        for word in ["Größe", "µΩ±°×", "Αθήνα", "Łódź", "Привет", "≤≥™®", "Δ"] {
            assert!(knows(word), "{word}");
        }
        assert!(!knows("温度"));
    }

    fn style(side: (Side, Side)) -> Style {
        Style { size: (2.1, 2.1), side, italic: false, pen: 0.0 }
    }

    fn extent(text: &str, style: Style) -> [f64; 4] {
        let points = write(text, style).concat();
        let of = |f: fn(&Point) -> f64| {
            let low = points.iter().map(f).fold(f64::MAX, f64::min);
            let high = points.iter().map(f).fold(f64::MIN, f64::max);
            [low, high].map(|value| (value * 100.0).round() / 100.0)
        };
        let ([left, right], [top, bottom]) = (of(|p| p.x), of(|p| p.y));
        [left, top, right, bottom]
    }

    #[test]
    fn a_text_sits_where_it_should() {
        // widths of KiCad's letters in 21sts of their height, from its plots: H 22, space 16, + 26
        for (text, steps) in [("H", 22), ("H H", 60), ("H+", 48), ("~{H}", 22)] {
            assert!((width(text) - (f64::from(steps) / 21.0 - 0.2)).abs() < 1e-9, "{text}");
        }
        // at this size a step is 0.1 mm; an H is drawn from 5 to 17
        assert_eq!(extent("H H", style((-1, -1))), [0.5, 0.1, 5.5, 2.2]);
        assert_eq!(extent("H H", style((1, 1))), [-5.5, -2.36, -0.5, -0.26]);
        assert_eq!(extent("H H", style((0, 0))), [-2.5, -1.13, 2.5, 0.97]);
        assert_eq!(write("A\nB", style((0, 0))).len(), 3, "two lines");
    }

    #[test]
    fn marks_do_not_show() {
        assert_eq!(marked("~{A{b}}c"), Some(('~', "A{b}", "c")));
        assert_eq!(marked("~{A"), None);
        assert_eq!(marked("_x"), None);
        let bar = write("~{H}", style((-1, -1)));
        assert_eq!(bar.len(), 4, "three lines of the H and the bar");
        assert!(width("V_{CC}") < width("VCC"), "low letters are smaller");
        assert_eq!(extent("~{H}", style((-1, -1)))[1], -0.48, "the bar is above");
    }
}
