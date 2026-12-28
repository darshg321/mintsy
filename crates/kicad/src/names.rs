//! The texts of a part that may say what it is, and which of them counts.
//!
//! The value is what the part is called and the order number what is bought, but the symbol is often that of a relative with the
//! same pins: a W25Q16 is drawn as a W25Q128. So the value comes first, then the order number, then the symbol.
use crate::netlist::Component;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Says {
    Value,
    /// A field for whoever buys the part.
    Order,
    Symbol,
    /// Any other field.
    Other,
}

/// Names of fields that hold the number of a part, in small letters.
const ORDER: &[&str] = &["mpn", "part", "lcsc", "jlc", "mouser", "digikey", "digi-key", "dk", "farnell", "order", "manuf"];
/// ... but not of the part that is meant.
const ANOTHER: &[&str] = &["alt", "subst", "second", "original", "link", "url", "description"];
/// Letters and digits of the shortest part number.
const LEAST: usize = 4;

/// Best first.
pub fn texts(component: &Component) -> Vec<(Says, &str)> {
    let symbol = component.symbol.split_once(':').map_or("", |(_, name)| name);
    let mut texts = vec![(Says::Value, component.value.as_str()), (Says::Symbol, symbol)];
    for (name, text) in &component.fields {
        if matches!(name.as_str(), "Datasheet" | "Description" | "Footprint")
            || name.starts_with("Sim.")
            || name.starts_with("ki_")
        {
            continue;
        }
        let name = name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
        texts.push((if has(ORDER) && !has(ANOTHER) { Says::Order } else { Says::Other }, text));
    }
    texts.sort_by_key(|(says, text)| match says {
        Says::Value => (1, *says),
        _ if goes_on(&component.value, text) => (0, *says),
        _ => (2, *says),
    });
    texts
}

/// Whether `text` begins with the value and says more: "AMS1117-3.3" for "AMS1117", but not "LM3580" for "LM358".
fn goes_on(value: &str, text: &str) -> bool {
    let begins = text.get(..value.len()).is_some_and(|start| start.eq_ignore_ascii_case(value));
    let is_digit = |byte: Option<u8>| byte.is_some_and(|byte| byte.is_ascii_digit());
    let same_number = is_digit(value.bytes().last()) && is_digit(text.as_bytes().get(value.len()).copied());
    looks_like_a_number(value) && begins && text.len() > value.len() && !same_number
}

/// Whether a text can be the number of a part: "W25Q16" is, "10k", "LED" and "USB C 16P" are not.
fn looks_like_a_number(text: &str) -> bool {
    let count = |is: fn(&u8) -> bool| text.bytes().filter(is).count();
    text.len() >= LEAST
        && !text.contains(char::is_whitespace)
        && count(u8::is_ascii_digit) >= 2
        && count(u8::is_ascii_alphabetic) >= 1
}

/// Whether the value is a part number of its own, and none of these names with a bit more or less at its ends.
pub fn is_another(value: &str, names: &[&str]) -> bool {
    let plain =
        |text: &str| -> String { text.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase() };
    let one = plain(value);
    looks_like_a_number(value) && !names.iter().map(|name| plain(name)).any(|other| one.contains(&other) || other.contains(&one))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(value: &str, symbol: &str, fields: &[(&str, &str)]) -> Vec<String> {
        let fields = fields.iter().map(|(name, text)| ((*name).to_owned(), (*text).to_owned())).collect();
        let component = Component { value: value.into(), symbol: format!("x:{symbol}"), fields, ..Component::default() };
        texts(&component).into_iter().map(|(_, text)| text.to_owned()).collect()
    }

    #[test]
    fn the_value_comes_first_unless_another_text_goes_on_from_it() {
        assert_eq!(order("W25Q16JV", "W25Q128JVS", &[("MPN", "W25Q16JVUXIQ")]), ["W25Q16JVUXIQ", "W25Q16JV", "W25Q128JVS"]);
        assert_eq!(order("AMS1117", "AMS1117-3.3", &[]), ["AMS1117-3.3", "AMS1117"]);
        assert_eq!(order("LM358", "LM3580", &[]), ["LM358", "LM3580"]);
        assert_eq!(order("Flash", "W25Q128JVS", &[("LCSC Part #", "C1"), ("Notes", "n")]), ["Flash", "C1", "W25Q128JVS", "n"]);
        // what may be soldered instead is not what is meant
        assert_eq!(order("X1", "LM358", &[("Substitution", "TL072"), ("Alt MPN", "NE5532")])[1], "LM358");
    }

    #[test]
    fn a_value_with_a_bit_more_is_no_other_part() {
        assert!(is_another("74LVC8245", &["SN74AVC8T245PW"]));
        assert!(!is_another("LMV321IDBVR", &["LMV321"]));
        assert!(!is_another("TPS2051C", &["TPS2051CDBV"]));
        assert!(!is_another("flash", &["W25Q16"]));
        assert!(!is_another("ECP5-CABGA256", &["LFE5U-25F-6BG256x", "ecp5"]));
    }
}
