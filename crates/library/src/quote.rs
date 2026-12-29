//! Whether a quote is on a page, and whether it says what an entry says. No judgement: what cannot be told is said to be so.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// A quote may leave out words or columns in between, up to this many characters each time.
const GAP: &str = "...";
const GAP_LIMIT: usize = 400;

/// One way to write everything that PDF files write in many ways: spaces, dashes, quotation marks, ligatures, the micro sign.
pub(crate) fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{2010}'..='\u{2015}' | '\u{2212}' | '\u{f02d}' => plain.push('-'),
            '\u{2018}' | '\u{2019}' | '\u{2032}' => plain.push('\''),
            '\u{201c}' | '\u{201d}' | '\u{2033}' => plain.push('"'),
            '\u{b5}' | '\u{3bc}' | '\u{f06d}' => plain.push('u'),
            '\u{2126}' | '\u{3a9}' | '\u{f057}' => plain.push('\u{3a9}'),
            '\u{fb00}' => plain.push_str("ff"),
            '\u{fb01}' => plain.push_str("fi"),
            '\u{fb02}' => plain.push_str("fl"),
            '\u{2026}' => plain.push_str(GAP),
            '\u{ad}' | '\u{200b}' | '\u{feff}' => {}
            c if c.is_whitespace() || c.is_control() => {
                if !plain.ends_with(' ') && !plain.is_empty() {
                    plain.push(' ');
                }
            }
            c => plain.extend(c.to_lowercase()),
        }
    }
    plain.trim_end().to_owned()
}

/// `page` in the form of `plain`.
pub(crate) fn is_on(page: &str, quote: &str) -> bool {
    let quote = plain(quote);
    // a table may have "1s" where people write "1 s", and "0.7 * (V+)" where they write "0.7*(V+)"
    let dense = |text: &str| text.replace(' ', "");
    has(page, &quote) || has(&dense(page), &dense(&quote))
}

fn has(page: &str, quote: &str) -> bool {
    let parts: Vec<&str> = quote.split(GAP).map(str::trim).filter(|part| !part.is_empty()).collect();
    let Some((first, rest)) = parts.split_first() else { return false };
    page.match_indices(first).any(|(at, _)| {
        let mut end = at + first.len();
        rest.iter().all(|part| {
            let mut limit = page.len().min(end + GAP_LIMIT);
            while !page.is_char_boundary(limit) {
                limit -= 1;
            }
            let found = page[end..limit].find(part);
            end += found.map_or(0, |found| found + part.len());
            found.is_some()
        })
    })
}

/// What a comparison of a value with its quote gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Says {
    TheSame,
    /// Why it cannot be told.
    Unclear(String),
    SomethingElse(String),
}

struct Read {
    /// Every number as it may be meant: "10,000" is 10000 or 10.
    numbers: Vec<f64>,
    /// What the units in it stand for, "kHz" 1000.
    scales: Vec<f64>,
}

fn prefix(letter: char) -> Option<f64> {
    Some(match letter {
        'p' => 1e-12,
        'n' => 1e-9,
        'u' | '\u{b5}' | '\u{3bc}' => 1e-6,
        'm' => 1e-3,
        'k' | 'K' => 1e3,
        'M' => 1e6,
        'G' => 1e9,
        _ => return None,
    })
}

/// "kHz" -> 1000, "V" -> 1, `None` for a word that is no unit.
fn unit(word: &str) -> Option<f64> {
    const UNITS: &[&str] = &[
        "V", "A", "W", "F", "H", "s", "sec", "S", "Hz", "HZ", "hz", "\u{2126}", "\u{3a9}", "ohm", "ohms", "Ohm", "Ohms", "OHM",
        "Ah", "bps", "Bd", "baud", "bit/s", "SPS", "V/V", "Pa", "g", "dps", "lx", "T", "VDC", "Vdc", "ADC", "Adc", "Vrms", "Wh",
        "m",
    ];
    let word = word.trim_end_matches(['.', ')', ']', ';', ':']).trim_start_matches(['(', '[']);
    match word {
        "%" => return Some(0.01),
        "ppm" => return Some(1e-6),
        "C" | "\u{b0}C" | "bit" | "bits" | "byte" | "bytes" | "LSB" => return Some(1.0),
        "KB" | "kB" | "Kbyte" | "Kbytes" | "Kbit" | "K-bit" => return Some(1024.0),
        "MB" | "Mbyte" | "Mbytes" | "Mbit" | "M-bit" => return Some(1_048_576.0),
        _ => {}
    }
    if UNITS.contains(&word) {
        return Some(1.0);
    }
    let mut letters = word.chars();
    let scale = prefix(letters.next()?)?;
    let rest = letters.as_str();
    // "k" and "M" alone are used for resistors
    (UNITS.contains(&rest) || (rest.is_empty() && scale > 1.0)).then_some(scale)
}

fn read(quote: &str) -> Read {
    let mut read = Read { numbers: Vec::new(), scales: Vec::new() };
    // dashes and spaces as in `plain`, but upper and lower case as printed: mW is not MW
    let text: Vec<char> =
        quote.chars().map(|c| if matches!(c, '\u{2010}'..='\u{2015}' | '\u{2212}') { '-' } else { c }).collect();
    let digit = |at: usize| text.get(at).is_some_and(char::is_ascii_digit);
    let mut at = 0;
    while at < text.len() {
        if !digit(at) {
            // a word: a unit, or a number like 1Ah at its end
            let end = (at..text.len())
                .find(|i| text[*i].is_whitespace() || digit(*i) || matches!(text[*i], ',' | '='))
                .unwrap_or(text.len());
            let word: String = text[at..end].iter().collect();
            read.scales.extend(unit(&word));
            // "V/us" and "mV/A": the first one is that of the number
            read.scales.extend(word.split_once('/').and_then(|(first, _)| unit(first)));
            at = end.max(at + 1);
            continue;
        }
        let start = at;
        let rest: String = text[at..text.len().min(at + 40)].iter().collect();
        let hex = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")).map(|rest| (2, rest));
        if let Some((skipped, rest)) = hex {
            let digits: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
            read.numbers.extend(u64::from_str_radix(&digits, 16).ok().map(|n| n as f64));
            at += skipped + digits.len();
            continue;
        }
        let word: String = rest.chars().take_while(char::is_ascii_alphanumeric).collect();
        if let Some(digits) = word.strip_suffix(['h', 'H']).filter(|d| d.chars().all(|c| c.is_ascii_hexdigit())) {
            read.numbers.extend(u64::from_str_radix(digits, 16).ok().map(|n| n as f64));
            // it may be hours or henries after all
        }
        if let Some(digits) = word.strip_suffix(['b', 'B']).filter(|d| d.len() > 1 && d.chars().all(|c| "01".contains(c))) {
            read.numbers.extend(u64::from_str_radix(digits, 2).ok().map(|n| n as f64));
        }
        while digit(at) || (matches!(text.get(at), Some('.' | ',')) && digit(at + 1)) {
            at += 1;
        }
        let number: String = text[start..at].iter().collect();
        let readings = [number.replace(',', ""), number.replace(',', ".")];
        // "1.7-3.6" is a range, "-40" and "- 0.3" are below zero, and nobody can tell for sure
        let before: String = text[start.saturating_sub(2)..start].iter().collect();
        let signed = before.ends_with('-') || before == "- " || before.trim_end().ends_with('\u{b1}');
        for value in readings.iter().filter_map(|text| text.parse::<f64>().ok()) {
            read.numbers.push(value);
            if signed {
                read.numbers.push(-value);
            }
        }
    }
    read
}

/// The unit that the name of a figure asks for: `start_up_us` is in microseconds.
fn scale_of(name: &str) -> f64 {
    let ends = [
        ("_us", 1e-6),
        ("_uf", 1e-6),
        ("_ms", 1e-3),
        ("_ns", 1e-9),
        ("_khz", 1e3),
        ("_mhz", 1e6),
        ("_ma", 1e-3),
        ("_ua", 1e-6),
        ("_mah", 1e-3),
        ("_mv", 1e-3),
    ];
    let percent = name.ends_with("_percent") || name == "percent";
    if percent { 0.01 } else { ends.iter().find(|(end, _)| name.ends_with(end)).map_or(1.0, |(_, scale)| *scale) }
}

fn numbers_in(value: &Value, found: &mut Vec<f64>) -> bool {
    match value {
        Value::Number(number) => number.as_f64().map(|number| found.push(number)).is_some(),
        Value::Array(list) => list.iter().all(|value| numbers_in(value, found)),
        // a list of junctions: { a = "GND", k = "IO1", vf = 0.7 }. The names in it are for the eye
        // `from = 0`, below every line of the table, is not printed either.
        Value::Object(table) => table.iter().all(|(key, value)| {
            value.is_string() || value.is_boolean() || (key == "from" && value.as_f64() == Some(0.0)) || numbers_in(value, found)
        }),
        _ => false,
    }
}

/// `name` is that of the figure.
pub(crate) fn compare(name: &str, value: &Value, quotes: &[String]) -> Says {
    let quote = quotes.join("\n");
    if let Value::String(text) = value {
        return if plain(&quote).contains(&plain(text)) {
            Says::TheSame
        } else {
            Says::Unclear(format!("the quote does not have the words {text:?}"))
        };
    }
    let mut wanted = Vec::new();
    if !numbers_in(value, &mut wanted) || wanted.is_empty() {
        return Says::Unclear("the value is no number".to_owned());
    }
    let mut read = read(&quote);
    let own = scale_of(name);
    let near = |a: f64, b: f64| (a - b).abs() <= 1e-6 * b.abs().max(1e-15);
    let has_unit = !read.scales.is_empty();
    if !has_unit {
        read.scales.push(own);
    }
    let fits = |value: f64, scale: f64| read.numbers.iter().any(|number| near(number * scale, value * own));
    let lacking: Vec<f64> = wanted.into_iter().filter(|value| !read.scales.iter().any(|scale| fits(*value, *scale))).collect();
    let Some(first) = lacking.first() else { return Says::TheSame };
    let powers = [1e-12, 1e-9, 1e-6, 1e-3, 1e-2, 1.0, 1e3, 1e6, 1e9];
    if powers.iter().any(|power| lacking.iter().all(|value| fits(*value, power * own))) {
        return Says::Unclear(format!("the quote has the digits of {first}, but not the unit that would make it that"));
    }
    Says::SomethingElse(format!("the quote does not have the number {first}"))
}

/// Pads that the quotes do not name as the entry does, and pads that they call something else. `names`: whether a word is a name
/// for a role.
pub(crate) fn compare_pads(pads: &BTreeMap<String, String>, names: &dyn Fn(&str, &str) -> bool, quotes: &[String]) -> Says {
    let cut = |c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '/' | '=' | ':' | '|');
    let read = |text: &str| Line {
        pads: text
            .split(cut)
            // "1- Ground", "1. Ground"
            .map(|word| word.trim_end_matches(['-', '.']))
            .filter(|word| pads.contains_key(*word))
            .map(str::to_owned)
            .collect(),
        roles: pads.values().filter(|role| text.split(cut).any(|word| names(role, word))).cloned().collect(),
    };
    let mut lines = Vec::new();
    for quote in quotes {
        // "1 IN, 2 GND" says two things, "GND 2, 5, 8" one
        let pieces: Vec<Line> = quote.split([',', ';']).map(read).collect();
        let each = pieces.iter().all(|line| !line.pads.is_empty() && !line.roles.is_empty());
        if each { lines.extend(pieces) } else { lines.push(read(quote)) }
    }
    // several pads and several names in one line: nobody can tell which belongs to which
    lines.retain(|line| line.pads.len() == 1 || line.roles.len() == 1);
    let (mut other, mut unnamed) = (Vec::new(), Vec::new());
    for (pad, role) in pads {
        let mut own = lines.iter().filter(|line| line.pads.contains(pad) && !line.roles.is_empty()).peekable();
        match own.peek() {
            None => unnamed.push(pad.as_str()),
            Some(first) => {
                let name = first.roles.iter().next().cloned().unwrap_or_default();
                if !own.any(|line| line.roles.contains(role)) {
                    other.push(format!("pad {pad} is {role} here and {name} in the quote"));
                }
            }
        }
    }
    match (other.is_empty(), unnamed.is_empty()) {
        (false, _) => Says::SomethingElse(other.join("; ")),
        (true, false) => Says::Unclear(format!("the quote does not tell the names of pads {}", unnamed.join(", "))),
        (true, true) => Says::TheSame,
    }
}

/// What a line of a pinout table has of the pads and roles of the entry.
struct Line {
    pads: BTreeSet<String>,
    roles: BTreeSet<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_quote_is_found_however_the_file_writes_it() {
        let page = plain(
            "Supply  Voltage\n\u{2212}0.3 to 4.25\u{a0}V   Start\u{2011}up time   tstartup \u{2264}  2 ms  90 \u{b5}A con\u{fb01}g",
        );
        for quote in [
            "Supply Voltage -0.3 to 4.25 V",
            "start-up TIME ... 2 ms",
            "90 \u{3bc}A config",
            "Supply...4.25 V...2 ms",
            "4.25V",
            "Supply Voltage -0.3 to 4.25V",
        ] {
            assert!(is_on(&page, quote), "{quote}");
        }
        for quote in ["Supply Voltage 4.25", "2 ms ... Supply", "", "...", "0.3 to 4.26 V"] {
            assert!(!is_on(&page, quote), "{quote}");
        }
        let far = plain(&format!("one {} two", "x ".repeat(400)));
        assert!(!is_on(&far, "one ... two"));
    }

    #[test]
    fn values_and_quotes() {
        let says = |name: &str, value: Value, quote: &str| compare(name, &value, &[quote.to_owned()]);
        for (name, value, quote) in [
            ("supply_vdd", json!([1.71, 3.6]), "VDD ... 1.71 1.8 3.6 V"),
            ("supply_max", json!(4.25), "-0.3 to 4.25 V"),
            ("low", json!(-0.3), "\u{2212}0.3 to 4.25 V"),
            ("csb_pull_up", json!(120000), "70 120 190 k\u{3a9}"),
            ("spi_max_hz", json!(10_000_000), "SPI input clock 10 MHz"),
            ("start_up_us", json!(2000), "tstartup 2 ms"),
            ("start_up_ms", json!(2), "tstartup 2 ms"),
            ("input_levels", json!([0.2, 0.8]), "20 % VDDIO ... 80 % VDDIO"),
            ("chip_id", json!(88), "0xD0 id chip_id[7:0] 0x58"),
            ("chip_id", json!(88), "reads 58h"),
            ("i2c_addresses", json!([118, 119]), "1110110b (0x76) ... 1110111b"),
            ("ohms", json!(4700), "4.7K"),
            ("farads", json!(1e-7), "100nF"),
            ("amps", json!(0.0000027), "2.7 \u{b5}A"),
            ("bytes", json!(16_777_216), "16 MB"),
            ("count", json!(10000), "10,000 cycles"),
            ("part", json!("DIO5158"), "Marking: DIO5158 xx"),
        ] {
            assert_eq!(says(name, value.clone(), quote), Says::TheSame, "{name} {value} {quote}");
        }
        for (name, value, quote) in [
            ("supply_vdd", json!([1.71, 3.6]), "VDD ... 1.71 1.8 3.5 V"),
            ("start_up_us", json!(1900), "tstartup 2 ms"),
            ("low", json!(-0.3), "0.3 V"),
            ("amps", json!(5.0), "510 A"),
        ] {
            assert!(matches!(says(name, value.clone(), quote), Says::SomethingElse(_)), "{name} {value} {quote}");
        }
        for (name, value, quote) in [
            ("csb_pull_up", json!(120000), "70 120 190"),
            ("start_up_us", json!(2_000), "2"),
            // milliohms are no megohms
            ("ohms", json!(0.005), "5 M\u{3a9}"),
            ("open_drain", json!(true), "open drain"),
        ] {
            assert!(matches!(says(name, value.clone(), quote), Says::Unclear(_)), "{name} {value} {quote}");
        }
    }

    #[test]
    fn values_with_names_in_them() {
        let levels = serde_json::json!([{ "from": 0, "volts": [0.8, 2.0] }, { "from": 4.5, "volts": [1.35, 3.15] }]);
        let quotes = ["VIL 0.8 V", "VIH 2 V", "VCC = 4.5 V 1.35 V 3.15 V"].map(str::to_owned);
        assert!(matches!(compare("levels", &levels, &quotes), Says::TheSame));
        assert!(matches!(compare("levels", &levels, &quotes[..2]), Says::SomethingElse(_)));
        let junctions = serde_json::json!([{ "a": "GND", "k": "IO1", "vf": 0.7, "breakdown": true }]);
        assert!(matches!(compare("junctions", &junctions, &["VF 0.7 V".to_owned()]), Says::TheSame));
    }
    #[test]
    fn pads_and_quotes() {
        let pads: std::collections::BTreeMap<String, String> =
            [("1", "GND"), ("2", "CSB"), ("3", "SDI")].map(|(pad, role)| (pad.to_owned(), role.to_owned())).into();
        let names = |role: &str, word: &str| role == word || (role == "SDI" && word == "SDA");
        let says =
            |quotes: &[&str]| compare_pads(&pads, &names, &quotes.iter().map(|quote| (*quote).to_owned()).collect::<Vec<_>>());
        assert_eq!(says(&["1 GND Supply", "2 CSB In", "3 SDI/SDA"]), Says::TheSame);
        assert_eq!(says(&["1 GND Supply", "2 CSB In", "SDA 3"]), Says::TheSame);
        assert_eq!(says(&["1 GND, 2 CSB, 3 SDI"]), Says::TheSame);
        assert_eq!(says(&["1 GND", "2 CSB", "3 CSB"]), Says::SomethingElse("pad 3 is SDI here and CSB in the quote".into()));
        assert!(matches!(says(&["1 CSB, 2 GND, 3 SDI"]), Says::SomethingElse(_)));
        assert!(matches!(says(&["1 GND", "2 CSB", "3 MOSI"]), Says::Unclear(why) if why.contains("pads 3")));
        // which of them is which?
        assert!(matches!(says(&["1 2 3 CSB GND SDI"]), Says::Unclear(why) if why.contains("1, 2, 3")));
        let grounds: BTreeMap<String, String> = ["2", "5", "8"].map(|pad| (pad.to_owned(), "GND".to_owned())).into();
        assert_eq!(compare_pads(&grounds, &names, &["GND 2, 5, 8 Ground".to_owned()]), Says::TheSame);
        assert!(matches!(says(&["1 GND", "2 CSB"]), Says::Unclear(_)));
    }
}
