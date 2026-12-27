//! Part number patterns: `*` is any text, `{name}` captures a number ("AMS1117-{volts}*"). Case is ignored.

pub type Captures = Vec<(String, serde_json::Value)>;

pub fn matches(pattern: &str, text: &str) -> Option<Captures> {
    let mut captures = Vec::new();
    walk(pattern.as_bytes(), text.as_bytes(), &mut captures).then_some(captures)
}

fn walk(pattern: &[u8], text: &[u8], captures: &mut Captures) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some(b'*') => (0..=text.len()).any(|skip| walk(&pattern[1..], &text[skip..], captures)),
        Some(b'{') => {
            let Some(end) = pattern.iter().position(|b| *b == b'}') else { return false };
            let name = String::from_utf8_lossy(&pattern[1..end]).into_owned();
            let longest = text.iter().take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b'V' | b'v')).count();
            // longest first, so "33" is not read as "3"
            for length in (1..=longest).rev() {
                let Some(number) = number(&name, &text[..length]) else { continue };
                captures.push((name.clone(), number.into()));
                if walk(&pattern[end + 1..], &text[length..], captures) {
                    return true;
                }
                captures.pop();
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
        assert!(matches("", "").is_some());
    }

    #[test]
    fn captures_numbers() {
        let volts = |pattern, text| matches(pattern, text).and_then(|captures| captures.first().and_then(|c| c.1.as_f64()));
        assert_eq!(volts("AMS1117-{volts}*", "AMS1117-3.3_C347218"), Some(3.3));
        assert_eq!(volts("AMS1117-{volts}", "AMS1117-33"), Some(3.3));
        assert_eq!(volts("ME6211C{volts}*", "ME6211C33M5G"), Some(3.3));
        assert_eq!(volts("LP5912-{volts}*", "LP5912-1V8"), Some(1.8));
        assert_eq!(volts("LD1117*{volts}*", "LD1117V33"), Some(3.3));
        assert_eq!(volts("X3225{mhz}M*", "X322527MSB4SI"), Some(27.0));
        assert_eq!(volts("AMS1117-{volts}", "AMS1117-ADJ"), None);
    }
}
