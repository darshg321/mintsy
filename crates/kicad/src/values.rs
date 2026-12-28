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
                ("X322527MSB4SI", None),
                ("Crystal", None),
            ],
        );
    }

    #[test]
    fn free_text_needs_units() {
        assert_eq!(parse_explicit("Unpolarized capacitor 0402", Unit::Farad), None);
        assert_eq!(parse_explicit("50V 10uF X5R ±10% 1206", Unit::Farad), Some(10e-6));
    }
}
