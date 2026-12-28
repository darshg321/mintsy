//! Component values as people write them: "4k7", "0.1u", "600Ω@100MHz", "DSX321G 8MHz".

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Ohm,
    Farad,
    Hertz,
    Volt,
}

/// The first quantity of this unit in the text. A bare number counts only if nothing in the text names the unit.
pub fn parse(text: &str, unit: Unit) -> Option<f64> {
    let tokens = tokens(text);
    explicit(&tokens, unit).or_else(|| tokens.iter().find_map(|token| bare(token, unit)))
}

/// Like `parse`, but only a number with a multiplier or unit counts. For free text such as descriptions.
pub fn parse_explicit(text: &str, unit: Unit) -> Option<f64> {
    explicit(&tokens(text), unit)
}

/// The frequency in the part number of a crystal or oscillator. Makers write it with its unit, "ABM3-12.000MHZ-D2Y-T", with an M
/// for the point, "CSTNE16M0V53" and "445C25D12M00000", or without a unit but with all its decimals, "SIT8008BC-23-33E-12.000000G".
/// Of several the one with the most decimals counts; a range like that of a programmable oscillator says nothing.
pub fn frequency_in(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let digits = |from: usize| bytes[from..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    // decimals and frequency; none if two are written alike
    let mut best: Option<(usize, Option<f64>)> = None;
    let mut at = 0;
    while at < bytes.len() {
        let whole = digits(at);
        if whole == 0 {
            // ".327" in the middle of a word is no number of its own
            at += 1;
            continue;
        }
        let point = bytes.get(at + whole) == Some(&b'.');
        let decimals = if point { digits(at + whole + 1) } else { 0 };
        let end = at + whole + if decimals > 0 { 1 + decimals } else { 0 };
        let rest = text.get(end..).unwrap_or_default();
        let unit = rest.trim_start().get(..3).map_or_default(str::to_ascii_lowercase);
        let after_m = if rest.starts_with(['M', 'm']) { digits(end + 1) } else { 0 };
        let number =
            |exponent: &str| text[at..end].parse().ok().and_then(|_: f64| format!("{}e{exponent}", &text[at..end]).parse().ok());
        let hertz: Option<f64> = match unit.as_str() {
            "mhz" => number("6"),
            "khz" => number("3"),
            _ if whole > 3 => None,
            _ if decimals == 0 && after_m > 0 => format!("{}.{}e6", &text[at..end], &text[end + 1..=end + after_m]).parse().ok(),
            _ if decimals > 1 && rest.starts_with(['M', 'm']) || decimals >= FULL => number("6"),
            _ => None,
        };
        if let Some(hertz) = hertz {
            let exact = decimals + after_m;
            best = match best {
                Some((other, _)) if other > exact => best,
                Some((other, known)) if other == exact => Some((exact, known.filter(|known| *known == hertz))),
                _ => Some((exact, Some(hertz))),
            };
        }
        at = end + after_m.max(1);
    }
    best.and_then(|(_, hertz)| hertz).filter(|hertz| (10e3..=2e9).contains(hertz))
}

/// The output voltage in the part number of a regulator: "3.3", "3V3" or "33" behind a letter or a dash.
pub fn volts_of(number: &str) -> Option<f64> {
    let mut words = number.split(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | 'V' | 'v'))).filter(|word| !word.is_empty());
    // the first number is that of the part itself
    words.next()?;
    words.find_map(|word| {
        let text = word.trim_matches(['V', 'v', '.']).replace(['V', 'v'], ".");
        let volts: f64 = text.parse().ok()?;
        let volts = if text.contains('.') { volts } else { volts / 10.0 };
        (text.len() > 1 && (0.6..=9.9).contains(&volts)).then_some(volts)
    })
}

/// So many decimals has only a frequency, "12.000000": sizes and voltages in part numbers have one or two.
const FULL: usize = 4;

fn tokens(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let digit = |at: Option<&char>| at.is_some_and(char::is_ascii_digit);
    let mut plain = String::with_capacity(text.len());
    for (at, c) in chars.iter().enumerate() {
        match c {
            'µ' | 'μ' => plain.push('u'),
            'Ω' | '\u{2126}' => plain.push_str("ohm"),
            // decimal comma
            ',' if at > 0 && digit(chars.get(at - 1)) && digit(chars.get(at + 1)) => plain.push('.'),
            ',' | ';' | '/' | '@' | '(' | ')' | '_' | '|' | '±' => plain.push(' '),
            c => plain.push(*c),
        }
    }
    // a tolerance is no part of the value: "20m 1%"
    let plain: Vec<&str> = plain.split_whitespace().filter(|word| !word.ends_with('%')).collect();
    let plain = plain.join(" ");
    plain.split_whitespace().map(str::to_owned).collect()
}

fn explicit(tokens: &[String], unit: Unit) -> Option<f64> {
    tokens.iter().enumerate().find_map(|(at, token)| {
        quantity(token, unit).or_else(|| {
            // "100 nF"
            let next = tokens.get(at + 1)?;
            let apart = token.parse::<f64>().is_ok() && next.starts_with(|c: char| c.is_ascii_alphabetic());
            if apart { quantity(&format!("{token}{next}"), unit) } else { None }
        })
    })
}

/// A number with a multiplier, a unit or both: "4k7", "2R2", "R010", "100nF", "8MHz".
fn quantity(token: &str, unit: Unit) -> Option<f64> {
    let split = token.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(token.len());
    let (mantissa, rest) = token.split_at(split);
    if rest.is_empty() || (mantissa.is_empty() && !(unit == Unit::Ohm && rest.starts_with(['R', 'r']))) {
        return None;
    }
    let first = rest.chars().next()?;
    let (exponent, after) = match multiplier(first, unit) {
        Some(exponent) => (exponent, &rest[first.len_utf8()..]),
        None => (0, rest),
    };
    let (exponent, after) = match after.get(..2) {
        // "2.2meg", as SPICE writes it, because there "m" is milli
        Some(tail) if first.eq_ignore_ascii_case(&'m') && tail.eq_ignore_ascii_case("eg") => (6, &after[2..]),
        _ => (exponent, after),
    };
    // "4k7": the multiplier stands in for the decimal point
    let end = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
    let (fraction, suffix) = after.split_at(end);
    // Parsed in one go with its exponent, so "10u" is exactly 1e-5 and not 9.999...e-6
    let number: f64 = if fraction.is_empty() {
        format!("{mantissa}e{exponent}").parse().ok()?
    } else if mantissa.contains('.') || after.len() == rest.len() {
        return None;
    } else {
        format!("0{mantissa}.{fraction}e{exponent}").parse().ok()?
    };
    let suffix = suffix.to_ascii_lowercase();
    let known = match unit {
        Unit::Ohm => matches!(suffix.as_str(), "" | "r" | "ohm" | "ohms"),
        Unit::Farad => matches!(suffix.as_str(), "" | "f" | "farad"),
        Unit::Hertz => matches!(suffix.as_str(), "" | "hz"),
        Unit::Volt => matches!(suffix.as_str(), "v" | "vdc"),
    };
    known.then_some(number)
}

/// Power of ten.
fn multiplier(letter: char, unit: Unit) -> Option<i32> {
    Some(match (letter, unit) {
        ('R' | 'r' | 'E', Unit::Ohm) => 0,
        ('p', Unit::Farad) => -12,
        ('n', Unit::Farad) => -9,
        ('u' | 'U', Unit::Farad) => -6,
        ('m', Unit::Farad | Unit::Ohm) => -3,
        ('k' | 'K', Unit::Ohm | Unit::Hertz | Unit::Volt) => 3,
        ('M', Unit::Ohm) | ('M' | 'm', Unit::Hertz) => 6,
        ('G', Unit::Ohm | Unit::Hertz) => 9,
        _ => return None,
    })
}

fn bare(token: &str, unit: Unit) -> Option<f64> {
    let number: f64 = token.parse().ok().filter(|n: &f64| n.is_finite() && *n >= 0.0)?;
    match unit {
        Unit::Ohm => Some(number),
        // "104" is the code printed on parts: 10 followed by 4 zeros, in pF. "0.1" alone means µF.
        Unit::Farad if token.len() == 3 && token.bytes().all(|b| b.is_ascii_digit()) && number >= 100.0 => {
            format!("{}e{}", &token[..2], i32::from(token.as_bytes()[2] - b'0') - 12).parse().ok()
        }
        Unit::Farad if number > 0.0 && number < 1.0 => format!("{token}e-6").parse().ok(),
        Unit::Hertz if number >= 10_000.0 => Some(number),
        // of all crystals only the one of clocks is called by its kHz alone
        Unit::Hertz if token == "32.768" => Some(32_768.0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(unit: Unit, cases: &[(&str, Option<f64>)]) {
        for (text, expected) in cases {
            let got = parse(text, unit);
            assert_eq!(got, *expected, "{text:?} as {unit:?}");
        }
    }

    #[test]
    fn resistances() {
        check(
            Unit::Ohm,
            &[
                ("5.1K", Some(5100.0)),
                ("4k7", Some(4700.0)),
                ("20m 1%", Some(0.02)),
                ("0.02±1%", Some(0.02)),
                ("1% 10k", Some(10_000.0)),
                ("2R2", Some(2.2)),
                ("0", Some(0.0)),
                ("0R", Some(0.0)),
                ("R010", Some(0.01)),
                ("10mR", Some(0.01)),
                ("1.37K", Some(1370.0)),
                ("220", Some(220.0)),
                ("1M", Some(1e6)),
                ("2.2meg", Some(2.2e6)),
                ("600Ω@100MHz", Some(600.0)),
                ("600@100MHz", Some(600.0)),
                ("10k 1%", Some(10_000.0)),
                ("10K/0402", Some(10_000.0)),
                ("0402 10k", Some(10_000.0)),
                ("4,7k", Some(4700.0)),
                ("NTC 10K", Some(10_000.0)),
                ("33 ohm", Some(33.0)),
                ("DNP", None),
                ("0402WGF1002TCE", None),
                ("", None),
            ],
        );
    }

    #[test]
    fn capacitances_and_ratings() {
        check(
            Unit::Farad,
            &[
                ("100nF", Some(100e-9)),
                ("0.1u", Some(0.1e-6)),
                ("18pF", Some(18e-12)),
                ("2.2uF", Some(2.2e-6)),
                ("4u7", Some(4.7e-6)),
                ("10µF 25V", Some(10e-6)),
                ("100 nF", Some(100e-9)),
                ("22u/6.3V", Some(22e-6)),
                ("104", Some(100e-9)),
                ("0.1", Some(0.1e-6)),
                ("3n3", Some(3.3e-9)),
                ("C", None),
            ],
        );
        check(Unit::Volt, &[("10µF 25V", Some(25.0)), ("22u/6.3V", Some(6.3)), ("100nF", None), ("104", None)]);
    }

    #[test]
    fn frequencies() {
        check(
            Unit::Hertz,
            &[
                ("DSX321G 8MHz", Some(8e6)),
                ("600Ω@100MHz", Some(100e6)),
                ("32.768kHz", Some(32_768.0)),
                ("16M", Some(16e6)),
                ("12.000 MHz", Some(12e6)),
                ("32.768", Some(32_768.0)),
                ("X322527MSB4SI", None),
                ("Crystal", None),
            ],
        );
    }

    #[test]
    fn voltages_in_part_numbers() {
        for (text, volts) in [
            ("CL9293A33L5M", Some(3.3)),
            ("CL9293A12L5M", Some(1.2)),
            ("TLV77525DRL", None),
            ("AP7361C", None),
            ("AP2112K-3.3TRG1", Some(3.3)),
            ("XC6206P332MR", None),
            ("LP5912-1V8", Some(1.8)),
        ] {
            assert_eq!(volts_of(text), volts, "{text}");
        }
    }

    /// Order numbers of Abracon, CTS, NDK, Murata, TXC, `SiTime` and Epson.
    #[test]
    fn frequencies_in_part_numbers() {
        for (text, hertz) in [
            ("ABM3-12.000MHZ-D2Y-T", Some(12e6)),
            ("ABS07-32.768KHZ-T", Some(32_768.0)),
            ("445C25D12M00000", Some(12e6)),
            ("NX3225GA-16.000M-STD-CRG-1", Some(16e6)),
            ("CSTNE16M0V530000R0", Some(16e6)),
            ("CSTCE8M00G52-R0", Some(8e6)),
            ("XRCGB25M000F3M00R0", Some(25e6)),
            ("7M-12.000MAAJ-T", Some(12e6)),
            ("SIT8008BC-23-33E-12.000000G", Some(12e6)),
            ("SG-8018CG 50.000000MHz", Some(50e6)),
            ("Osc60MHz", Some(60e6)),
            ("CRYSTAL 12.0000MHZ 8PF SMD", Some(12e6)),
            ("programmable oscillator, 1MHz to 110MHz, 2.5x2.0mm", None),
            ("ASE-xxxMHz", None),
            ("Crystal_SMD_3225-4Pin_3.2x2.5mm", None),
            ("X1E0000210128", None),
            ("FNETHE025", None),
            ("12µ", None),
        ] {
            assert_eq!(frequency_in(text), hertz, "{text}");
        }
    }

    #[test]
    fn free_text_needs_units() {
        assert_eq!(parse_explicit("Unpolarized capacitor 0402", Unit::Farad), None);
        assert_eq!(parse_explicit("50V 10uF X5R ±10% 1206", Unit::Farad), Some(10e-6));
    }
}
