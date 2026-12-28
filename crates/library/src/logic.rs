//! Logic chips: their part numbers and function tables.
//!
//! "SN74LVC1G08DBVR" is function "1G08" of the "LVC" family. A pattern with `*` cannot find that out: it would take
//! the 4008 in "74HC4008" for an 08.
use crate::pattern::Captures;

/// Families are entries of their own in `library/logic/families/`. A name must be listed here to be recognised. "TTL"
/// stands for the original parts without letters, "4000" for the CD4000 series.
pub const FAMILIES: &[&str] = &[
    "TTL", "LS", "ALS", "F", "HC", "HCT", "AHC", "AHCT", "AC", "ACT", "LV", "LVC", "LVC1G", "LVCH", "LVTH", "AUP", "AVC", "AXC",
    "LXCH", "4000",
];

/// Prefixes of the 7400 series without letters for a family.
const TTL_MAKERS: &[&str] = &["", "SN", "DM", "MC", "N", "HD"];

/// True for any of `functions`, with the family and function as params, and what to call the chip.
pub fn matches(functions: &[String], text: &str) -> Option<Captures> {
    let (family, function) = parse(text)?;
    let function = functions.iter().find(|wanted| wanted.eq_ignore_ascii_case(&function))?;
    Some(captures(family, function))
}

fn captures(family: &str, function: &str) -> Captures {
    let chip = if family == "4000" { format!("CD{function}") } else { format!("74{}{function}", family.replace("TTL", "")) };
    // the small LVC gates run on 5 V, the big ones do not
    let family = if family == "LVC" && function.contains(['G', 'T']) { "LVC1G" } else { family };
    [("chip", chip.as_str()), ("family", family), ("function", function)].map(|(key, text)| (key.to_owned(), text.into())).into()
}

/// What was read in the name of a symbol, with the family that the value of the part has: a 74LVC8245 that is drawn as a
/// 74AVC8T245 has the levels and the supply of an LVC chip.
pub fn in_family_of(value: &str, read: &Captures) -> Captures {
    let function = read.iter().find(|(key, _)| key == "function").and_then(|(_, text)| text.as_str());
    match (function, parse(value)) {
        (Some(function), Some((family, _))) => captures(family, function),
        _ => read.clone(),
    }
}

/// Family and function in a part number.
pub fn parse(text: &str) -> Option<(&'static str, String)> {
    let text = text.trim().to_ascii_uppercase();
    let letters = |text: &str| text.bytes().take_while(u8::is_ascii_uppercase).count();
    // the maker's prefix: SN, CD, MC, NLV...
    let (maker, rest) = text.split_at(letters(&text));
    let (family, rest) = if let Some(rest) = rest.strip_prefix("74") {
        let (name, rest) = rest.split_at(letters(rest));
        // without a family it must be one of those that made the original parts: a MAX7400 is a filter
        if name.is_empty() && !TTL_MAKERS.contains(&maker) {
            return None;
        }
        let name = if name.is_empty() { "TTL" } else { name };
        (*FAMILIES.iter().find(|family| **family == name)?, rest)
    } else if ["CD4", "HEF4", "HCF4"].iter().any(|prefix| text.starts_with(prefix)) {
        ("4000", rest)
    } else {
        return None;
    };
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let count = digits(rest);
    // one, two or three gates in a small package (1G, 2G) or a translating gate (1T, 8T)
    let small = match rest[count..].bytes().next() {
        Some(b'G' | b'T') => digits(&rest[count + 1..]),
        _ => 0,
    };
    let length = if small >= 2 { count + 1 + small } else { count };
    (count > 0).then(|| (family, rest[..length].to_owned()))
}

/// What a row of a function table makes of an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    Low,
    High,
    /// High impedance.
    Open,
    Keep,
    Toggle,
    /// The level of the input marked `D` in this row, or its opposite.
    Copy,
    Inverse,
}

/// One line of a function table, as bit masks over the inputs of the cell.
///
/// Inputs are L, H, X (either), ^ (rising edge), v (falling edge) or D (data, used on the right); outputs L, H,
/// Z (high impedance), = (stays), ! (toggles), D (the data input) or d (its opposite). Blanks do not count.
#[derive(Debug, Clone)]
pub struct Row {
    care: u32,
    value: u32,
    pub rising: u32,
    pub falling: u32,
    pub data: u32,
    pub outputs: Vec<Out>,
}

impl Row {
    /// "L ^ D : D" for three inputs and one output.
    pub fn parse(text: &str, inputs: usize, outputs: usize) -> Result<Self, String> {
        let wrong = || format!("row '{text}' does not fit {inputs} inputs and {outputs} outputs");
        let (left, right) = text.split_once(':').ok_or_else(wrong)?;
        let mut row = Self { care: 0, value: 0, rising: 0, falling: 0, data: 0, outputs: Vec::new() };
        let mut count = 0;
        for symbol in left.chars().filter(|c| !c.is_whitespace()) {
            let bit = 1 << count.min(31);
            match symbol {
                'X' => {}
                'L' => row.care |= bit,
                'H' => (row.care, row.value) = (row.care | bit, row.value | bit),
                '^' => row.rising |= bit,
                'v' => row.falling |= bit,
                'D' if row.data == 0 => row.data = bit,
                _ => return Err(format!("row '{text}': '{symbol}' cannot stand for an input here")),
            }
            count += 1;
        }
        for symbol in right.chars().filter(|c| !c.is_whitespace()) {
            row.outputs.push(match symbol {
                'L' => Out::Low,
                'H' => Out::High,
                'Z' => Out::Open,
                '=' => Out::Keep,
                '!' => Out::Toggle,
                'D' if row.data != 0 => Out::Copy,
                'd' if row.data != 0 => Out::Inverse,
                _ => return Err(format!("row '{text}': '{symbol}' cannot stand for an output here")),
            });
        }
        if count != inputs || row.outputs.len() != outputs || inputs > 32 { Err(wrong()) } else { Ok(row) }
    }
    pub fn fits(&self, now: u32, before: u32) -> bool {
        now & self.care == self.value
            && now & !before & self.rising == self.rising
            && before & !now & self.falling == self.falling
    }
}

/// At rest, some row must apply whatever the inputs are; a clocked cell needs a row without an edge.
pub fn check(rows: &[Row], inputs: usize) -> Result<(), String> {
    if inputs > 16 {
        return Ok(()); // too many to try them all
    }
    match (0..1_u32 << inputs).find(|levels| !rows.iter().any(|row| row.fits(*levels, *levels))) {
        Some(levels) => {
            let text: String = (0..inputs).map(|at| if levels >> at & 1 == 1 { 'H' } else { 'L' }).collect();
            Err(format!("no row applies when the inputs rest at {text}"))
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_numbers() {
        for (text, family, function) in [
            ("SN74LVC1G08DBVR", "LVC", "1G08"),
            ("74HC595", "HC", "595"),
            ("74HC4008", "HC", "4008"),
            ("SN74LV595ARGYR", "LV", "595"),
            ("SN74LVTH125RGY", "LVTH", "125"),
            ("SN74LVC1T45DCKT", "LVC", "1T45"),
            ("SN74LVCH16T245DGG", "LVCH", "16T245"),
            ("SN74LXCH8T245PWR", "LXCH", "8T245"),
            ("SN74AXC8T245_UQFN", "AXC", "8T245"),
            ("SN74AVC4T245PWR", "AVC", "4T245"),
            ("74HC00TPW", "HC", "00"),
            ("7400", "TTL", "00"),
            ("CD4051BE", "4000", "4051"),
        ] {
            assert_eq!(parse(text), Some((family, function.to_owned())), "{text}");
        }
        for text in ["MAX7400CSA", "TPL7407LA", "SN74VMEH22501DGGR", "74xx", "LM7805", "CD74", "BC847", "", "é74HC00"] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn rows_explain_what_is_wrong() {
        let row = Row::parse("H ^ D : D", 3, 1).unwrap_or_else(|why| panic!("{why}"));
        assert!(row.fits(0b111, 0b101) && !row.fits(0b111, 0b111) && !row.fits(0b110, 0b100));
        assert!(Row::parse("HL:H", 3, 1).is_err_and(|why| why.contains("3 inputs")));
        assert!(Row::parse("HQ:H", 2, 1).is_err_and(|why| why.contains("'Q'")));
        assert!(Row::parse("HL:D", 2, 1).is_err_and(|why| why.contains("output")));
        let rows: Vec<Row> = ["HD:D"].iter().filter_map(|row| Row::parse(row, 2, 1).ok()).collect();
        assert_eq!(check(&rows, 2), Err("no row applies when the inputs rest at LL".to_owned()));
    }
}
