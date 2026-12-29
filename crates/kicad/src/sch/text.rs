//! Texts of a schematic: escapes, variables like `${VALUE}`, and the order `KiCad` sorts names in.
use std::cmp::Ordering;
use std::fmt::Write;

/// How often a text may contain variables that contain variables.
const MAX_DEPTH: u32 = 20;
/// No text of a drawing is as long; one that contains itself twice would be.
const LONGEST: usize = 100_000;

const ESCAPES: [(&str, &str); 14] = [
    ("slash", "/"),
    ("backslash", "\\"),
    ("quote", "'"),
    ("dblquote", "\""),
    ("lt", "<"),
    ("gt", ">"),
    ("bar", "|"),
    ("comma", ","),
    ("colon", ":"),
    ("space", " "),
    ("dollar", "$"),
    ("tab", "\t"),
    ("return", "\n"),
    ("brace", "{"),
];

/// "a{slash}b" -> "a/b". Brackets that mean something else stay: `${VARIABLE}`, `~{overbar}`, `_{low}`, `^{high}`.
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let (before, tail) = rest.split_at(open);
        out.push_str(before);
        let Some(close) = closing(tail) else {
            out.push('{');
            out.push_str(&unescape(&tail[1..]));
            return out;
        };
        let inner = &tail[1..close];
        let markup = before.ends_with(['$', '~', '^', '_']);
        match ESCAPES.iter().find(|(name, _)| *name == inner).filter(|_| !markup) {
            Some((_, plain)) => out.push_str(plain),
            None => {
                let _ = write!(out, "{{{}}}", unescape(inner));
            }
        }
        rest = &tail[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Place of the bracket that closes the one `text` starts with.
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0;
    text.bytes().position(|byte| {
        depth += i32::from(byte == b'{') - i32::from(byte == b'}');
        depth == 0
    })
}

/// As it stands in a net name, where "/" separates sheets.
pub fn escape_net(text: &str) -> String {
    text.replace('/', "{slash}").replace(['\n', '\r'], "")
}

/// Replaces `${NAME}` with what `lookup` knows, and works out `@{1+2}`. What is not known stays as it is.
pub fn expand(text: &str, lookup: &mut dyn FnMut(&str) -> Option<String>) -> String {
    let mut text = text.to_owned();
    for _ in 0..MAX_DEPTH {
        if !text.contains("${") && !text.contains("@{") {
            break;
        }
        let next = expand_once(&text, lookup, 0);
        if next == text || next.len() > LONGEST {
            break;
        }
        text = next;
    }
    text
}

fn expand_once(text: &str, lookup: &mut dyn FnMut(&str) -> Option<String>, depth: u32) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['$', '@']).filter(|_| out.len() <= LONGEST) {
        let is_variable = rest[at..].starts_with('$');
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let Some(close) = closing(tail).filter(|_| tail.starts_with('{') && depth < MAX_DEPTH) else {
            out.push_str(&rest[at..=at]);
            rest = tail;
            continue;
        };
        // the inner ones first: ${U1:${FIELD}}
        let inner = expand_once(&tail[1..close], lookup, depth + 1);
        let known = if is_variable { lookup(&inner) } else { calculate(&inner) };
        match known {
            Some(value) => out.push_str(&value),
            None => {
                let _ = write!(out, "{}{{{inner}}}", if is_variable { '$' } else { '@' });
            }
        }
        rest = &tail[close + 1..];
    }
    out.push_str(rest);
    out
}

/// A sum as people number the channels of a repeated sheet: `(2-1)*8+3`. Functions and texts are not worked out.
fn calculate(text: &str) -> Option<String> {
    let mut sum = Sum { rest: text, depth: 0 };
    let value = sum.terms()?;
    if !sum.rest.trim_start().is_empty() || !value.is_finite() {
        return None;
    }
    Some(format!("{value}"))
}

struct Sum<'a> {
    rest: &'a str,
    depth: u32,
}

impl Sum<'_> {
    fn sign(&mut self, signs: &[char]) -> Option<char> {
        let rest = self.rest.trim_start();
        let sign = rest.chars().next().filter(|c| signs.contains(c))?;
        self.rest = &rest[sign.len_utf8()..];
        Some(sign)
    }

    fn terms(&mut self) -> Option<f64> {
        let mut value = self.factors()?;
        while let Some(sign) = self.sign(&['+', '-']) {
            let next = self.factors()?;
            value += if sign == '+' { next } else { -next };
        }
        Some(value)
    }

    fn factors(&mut self) -> Option<f64> {
        let mut value = self.factor()?;
        while let Some(sign) = self.sign(&['*', '/', '%']) {
            let next = self.factor()?;
            match sign {
                '*' => value *= next,
                '/' => value /= next,
                _ => value %= next,
            }
        }
        Some(value)
    }

    fn factor(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > 1000 {
            return None;
        }
        if let Some(sign) = self.sign(&['-', '+', '(']) {
            return match sign {
                '-' => Some(-self.factor()?),
                '+' => self.factor(),
                _ => {
                    let value = self.terms()?;
                    self.sign(&[')'])?;
                    Some(value)
                }
            };
        }
        let rest = self.rest.trim_start();
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let value = rest[..end].parse().ok()?;
        self.rest = &rest[end..];
        Some(value)
    }
}

/// Numbers in names count as numbers: "D2" before "D10".
pub fn compare(a: &str, b: &str, ignore_case: bool) -> Ordering {
    let fold = |c: char| if ignore_case { c.to_uppercase().next().unwrap_or(c) } else { c };
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    let number = |chars: &mut std::iter::Peekable<std::str::Chars>| {
        let mut value = 0u64;
        while let Some(digit) = chars.next_if(char::is_ascii_digit) {
            value = value.saturating_mul(10).saturating_add(u64::from(digit) - u64::from('0'));
        }
        value
    };
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let order = number(&mut a).cmp(&number(&mut b));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = fold(x).cmp(&fold(y));
                if order != Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
            (x, y) => return x.is_some().cmp(&y.is_some()),
        }
    }
}

/// Pads of a pin that stands for several: "[1,3-5]" -> 1, 3, 4, 5. Any other number is one pad.
pub fn pads(number: &str) -> Vec<String> {
    stacked(number).filter(|pads| !pads.is_empty()).unwrap_or_else(|| vec![number.to_owned()])
}

fn stacked(number: &str) -> Option<Vec<String>> {
    let inner = number.strip_prefix('[')?.strip_suffix(']')?;
    let mut pads = Vec::new();
    for part in inner.split(',').map(str::trim).filter(|part| !part.is_empty()) {
        let Some((first, last)) = part.split_once('-') else {
            pads.push(part.to_owned());
            continue;
        };
        let split = |text: &str| -> Option<(String, u32)> {
            let text = text.trim();
            let digits = text.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            Some((text[..digits].to_owned(), text[digits..].parse().ok()?))
        };
        let ((prefix, first), (other, last)) = (split(first)?, split(last)?);
        // no package has more pads; a damaged file may ask for billions
        if prefix != other || first > last || last - first > 10_000 {
            return None;
        }
        pads.extend((first..=last).map(|number| format!("{prefix}{number}")));
    }
    Some(pads)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_go_both_ways() {
        assert_eq!(unescape("CS{slash}D3 {colon} ~{RESET{slash}X} {x"), "CS/D3 : ~{RESET/X} {x");
        assert_eq!(unescape("D{[0..3]} ${slash} {unknown}"), "D{[0..3]} ${slash} {unknown}");
        assert_eq!(escape_net("CS/D3\n"), "CS{slash}D3");
    }

    #[test]
    fn variables_and_sums() {
        let mut lookup = |name: &str| match name {
            "#" => Some("3".to_owned()),
            "FIELD" => Some("Value".to_owned()),
            "U1:Value" => Some("${FIELD}!".to_owned()),
            "SELF" => Some("${SELF}".to_owned()),
            _ => None,
        };
        for (text, expanded) in [
            ("D@{(${#}-2)*8+0}", "D8"),
            ("D@{ -(1 + 2) * 1.5 % 4 }", "D-0.5"),
            ("${U1:${FIELD}}", "Value!"),
            ("${SELF} ${NONE} $5 @home {x}", "${SELF} ${NONE} $5 @home {x}"),
            ("@{1/0} @{(1} @{upper(a)} ${open", "@{1/0} @{(1} @{upper(a)} ${open"),
        ] {
            assert_eq!(expand(text, &mut lookup), expanded, "{text}");
        }
        // ten of itself in each: a damaged file must not take all of the memory
        let mut twins = |_: &str| Some("${TWIN}".repeat(10));
        assert!(expand("${TWIN}", &mut twins).len() <= LONGEST);
    }

    #[test]
    fn numbers_in_names_sort_as_numbers() {
        let mut names = ["/D10", "/D2", "/d2", "/D", "/D02A", "+5V", "GND"];
        names.sort_by(|a, b| compare(a, b, false));
        assert_eq!(names, ["+5V", "/D", "/D2", "/D02A", "/D10", "/d2", "GND"]);
        assert_eq!(compare("r1", "R1", true), Ordering::Equal);
    }

    #[test]
    fn one_pin_may_be_several_pads() {
        assert_eq!(pads("[A1, B3-B5]"), ["A1", "B3", "B4", "B5"]);
        for plain in ["7", "[1", "[]", "[3-1]", "[A1-B2]", "[0-4000000000]", ""] {
            assert_eq!(pads(plain), [plain]);
        }
    }
}
