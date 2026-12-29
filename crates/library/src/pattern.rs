//! Part number patterns: `*` is any text, `{name}` captures a number ("AMS1117-{volts}*", "X3225{mhz}M*", "ECS-{mhz_tenths}-*"), `{name<limit}` only one below the
//! limit, for data sheets with other figures for the versions with a low output ("LP5912-{volts<3.3}*"). Case is ignored.

pub type Captures = Vec<(String, serde_json::Value)>;

const LESS: char = '<';

pub fn matches(pattern: &str, text: &str) -> Option<Captures> {
    let mut captures = Vec::new();
    walk(pattern.as_bytes(), text.as_bytes(), &mut captures).then_some(captures)
}

fn walk(pattern: &[u8], text: &[u8], captures: &mut Captures) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some(b'*') => match &pattern[1..] {
            [] => true,
            rest @ [b'*' | b'{', ..] => (0..=text.len()).any(|skip| walk(rest, &text[skip..], captures)),
            // nearly all patterns go on with a letter, and nearly no text has it
            [next, rest @ ..] => {
                let mut places = text.iter().enumerate().filter(|(_, byte)| byte.eq_ignore_ascii_case(next));
                places.any(|(at, _)| walk(rest, &text[at + 1..], captures))
            }
        },
        Some(b'{') => {
            let Some(end) = pattern.iter().position(|b| *b == b'}') else { return false };
            let inside = String::from_utf8_lossy(&pattern[1..end]).into_owned();
            let (name, limit) = inside.split_once(LESS).unwrap_or((&inside, ""));
            let limit = limit.trim().parse().unwrap_or(f64::INFINITY);
            let longest = text.iter().take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b'V' | b'v')).count();
            // longest first, so "33" is not read as "3"
            for length in (1..=longest).rev() {
                let Some(number) = number(name, &text[..length]) else { continue };
                let before = captures.len();
                captures.push((name.to_owned(), number.into()));
                let fits = walk(&pattern[end + 1..], &text[length..], captures);
                if fits && number < limit {
                    return true;
                }
                captures.truncate(before);
                if fits {
                    break; // "3.3" is not read as "3" to get below a limit
                }
            }
            false
        }
        Some(byte) => text.first().is_some_and(|b| b.eq_ignore_ascii_case(byte)) && walk(&pattern[1..], &text[1..], captures),
    }
}

/// Regulators are named "3.3", "3V3" or "33" for 3.3 V.
fn number(name: &str, digits: &[u8]) -> Option<f64> {
    let text = std::str::from_utf8(digits).ok()?.to_ascii_lowercase();
    if !text.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if name == "volts" && text.len() == 2 && text.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse::<f64>().ok().map(|tenths| tenths / 10.0);
    }
    text.replace('v', ".").parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_ignore_case() {
        assert!(matches("STM32F405?G*", "stm32f405?gt6").is_some());
        assert!(matches("*LGA-14*", "easyeda2kicad:LGA-14_L3.0").is_some());
        assert!(matches("BMP280", "BMP280X").is_none());
        assert!(matches("*a*bc", "xabbc").is_some() && matches("*a*bc", "xabcb").is_none());
        assert!(matches("a**", "a").is_some() && matches("*", "").is_some() && matches("*a", "").is_none());
        assert!(matches("", "").is_some());
    }

    #[test]
    fn captures_numbers() {
        let volts = |pattern, text| matches(pattern, text).and_then(|captures| captures.first().and_then(|c| c.1.as_f64()));
        assert_eq!(volts("AMS1117-{volts}*", "AMS1117-3.3_C347218"), Some(3.3));
        assert_eq!(volts("LP5912-{volts<3.3}*", "LP5912-1.8DRVR"), Some(1.8));
        assert_eq!(volts("LP5912-{volts<3.3}*", "LP5912-3.3DRVR"), None);
        assert_eq!(volts("MCP1700T-{volts<2.5}02*", "MCP1700T-1802E/TT"), Some(1.8));
        assert_eq!(volts("NCP718ASN{volts}0T*", "NCP718ASN330T1G"), Some(3.3));
        assert_eq!(volts("AMS1117-{volts}", "AMS1117-33"), Some(3.3));
        assert_eq!(volts("ME6211C{volts}*", "ME6211C33M5G"), Some(3.3));
        assert_eq!(volts("LP5912-{volts}*", "LP5912-1V8"), Some(1.8));
        assert_eq!(volts("LD1117*{volts}*", "LD1117V33"), Some(3.3));
        assert_eq!(volts("X3225{mhz}M*", "X322527MSB4SI"), Some(27.0));
        assert_eq!(volts("AMS1117-{volts}", "AMS1117-ADJ"), None);
    }
}
