//! What the app says about a board in a few words.
use crate::live::{Board, Now, Plug};

/// Nets of the top sheet start with a slash, which says nothing to a reader.
pub fn plain(net: &str) -> &str {
    net.strip_prefix('/').unwrap_or(net)
}
/// Names of commands and keys in a text. The marks that a command line has around them are accents in the letters here, and stick to the letter before them.
pub fn quoted(text: &str) -> String {
    text.replace('`', "\"")
}
/// What the commands say in the middle of a line stands alone here, so it begins with a capital: unless it begins with a name.
pub fn sentence(text: &str) -> String {
    let text = &quoted(text);
    let first = text.split([' ', ':', ',']).next().unwrap_or_default();
    if first.is_empty() || !first.chars().all(|c| c.is_ascii_lowercase()) {
        return text.to_owned();
    }
    text[..1].to_ascii_uppercase() + &text[1..]
}
/// Whatever it begins with.
pub fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}
pub fn count(number: usize, one: &str) -> String {
    if number == 1 { format!("1 {one}") } else { format!("{number} {one}s") }
}

pub fn volts(value: Option<f32>) -> String {
    let Some(value) = value else { return "floating".into() };
    let size = value.abs();
    if size < 0.0005 {
        "0.00 V".into() // and never "-0.00"
    } else if size < 0.01 {
        format!("{:.1} mV", value * 1000.0)
    } else if size < 0.1 {
        format!("{:.0} mV", value * 1000.0)
    } else {
        format!("{value:.2} V")
    }
}
/// A number without zeros at the end that say nothing.
pub fn trimmed(text: &str) -> &str {
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { text }
}
/// Three digits that say something: 1230, 12.3, 0.0123.
pub fn three(value: f64) -> String {
    let digits = if value == 0.0 { 0 } else { (2 - value.abs().log10().floor() as i32).clamp(0, 9) as usize };
    trimmed(&format!("{value:.digits$}")).to_owned()
}
fn small(value: f64, unit: &str) -> String {
    let size = value.abs();
    let (factor, prefix) = match size {
        _ if size < 1e-6 => return format!("0 {unit}"), // below what a bench meter shows
        _ if size >= 1.0 => (1.0, ""),
        _ if size >= 1e-3 => (1e3, "m"),
        _ => (1e6, "µ"),
    };
    format!("{} {prefix}{unit}", three(value * factor))
}
pub fn amps(value: f64) -> String {
    small(value, "A")
}
pub fn watts(value: f64) -> String {
    small(value, "W")
}
/// "0:07", "12:30", "2:05:00": what has passed on the board. While it stands still, to the microsecond.
pub fn clock(ns: u64, running: bool) -> String {
    let seconds = ns / 1_000_000_000;
    let (hours, minutes, rest) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let part = if running { String::new() } else { format!(".{:06}", ns / 1000 % 1_000_000) };
    if hours > 0 { format!("{hours}:{minutes:02}:{rest:02}{part}") } else { format!("{minutes}:{rest:02}{part}") }
}

pub fn is_supply(board: &Board, net: usize) -> bool {
    let name = plain(board.net_name(net)).to_ascii_uppercase();
    board.supplies.contains(&net) || ["GND", "AGND", "DGND", "PGND", "VSS", "0V"].contains(&name.as_str())
}
/// "high", "low" or between, and nothing for a supply or where there is no logic. CMOS inputs change at 30 to 70 % of their
/// supply; that is the lowest one of the parts on the net.
pub fn level(board: &Board, now: &Now, net: usize) -> &'static str {
    let Some(value) = now.volts(net).filter(|_| !is_supply(board, net)) else { return "" };
    let supplies = board.pins_on(net).flat_map(|(part, _)| &part.pins).filter_map(|pin| board.net(pin.net.as_ref()?));
    let volts = supplies.filter(|net| board.supplies.contains(net)).filter_map(|net| now.volts(net)).filter(|volts| *volts > 0.5);
    let supply = volts.fold(f32::MAX, f32::min);
    if supply == f32::MAX {
        ""
    } else if value >= 0.7 * supply {
        "high"
    } else if value <= 0.3 * supply {
        "low"
    } else {
        "between low and high"
    }
}

/// Nothing on the board gets a voltage.
pub fn is_off(board: &Board, now: &Now) -> bool {
    !board.supplies.is_empty() && !board.supplies.iter().any(|net| now.volts(*net).unwrap_or(0.0).abs() > 0.5)
}
/// How it is, in a few words.
pub fn state(board: &Board, now: &Now) -> &'static str {
    match () {
        () if now.trouble.is_some() => "Stopped",
        () if !now.running => "Paused",
        () if is_off(board, now) => "No power",
        () => "Running",
    }
}

/// "USB-C cable to a computer" is a USB-C cable: what fits on a small sign.
pub fn short_name(name: &str, longest: usize) -> String {
    let ends = [",", " to ", " with ", " for ", "("].iter().filter_map(|end| name.find(end)).min();
    let start = name[..ends.unwrap_or(name.len())].trim();
    if start.chars().count() <= longest {
        return start.to_owned();
    }
    let cut: String = start.chars().take(longest - 1).collect();
    format!("{}…", cut.trim_end())
}
/// What somebody at a bench calls it, by words in the names of its model and of the thing itself.
const KINDS: [(&str, &str); 19] = [
    ("usbhost", "USB cable"),
    ("keyboard", "Keyboard"),
    ("mouse", "Mouse"),
    ("stick", "USB stick"),
    ("monitor", "Monitor"),
    ("compass", "Compass"),
    ("gps", "GPS"),
    ("microsd", "microSD card"),
    ("card", "Memory card"),
    ("lipo", "Battery"),
    ("battery", "Battery"),
    ("supply", "Power supply"),
    ("receiver", "Receiver"),
    ("camera", "Camera"),
    ("vtx", "Video transmitter"),
    ("esc", "Speed controller"),
    ("speaker", "Speaker"),
    ("motor", "Motor"),
    ("phone", "Phone"),
];
/// What a plug is, then which product: ("Battery", "CNHL `MiniStar` HV 2S 450 mAh").
pub fn plug_name(plug: &Plug) -> (String, String) {
    let kind_in = |text: &str| KINDS.iter().find(|(word, _)| text.to_lowercase().contains(word));
    let start = short_name(&plug.is, 60);
    // what somebody called it says more than its model: a supply on the bench is simulated like a battery
    let Some((word, kind)) = kind_in(&plug.is).or_else(|| kind_in(&plug.model)) else { return (start, String::new()) };
    // "USB-C cable to a computer" is no product, and "compass" is said already
    let is_general = plug.is.to_lowercase().split([' ', '-']).any(|own| own == "cable") || start.eq_ignore_ascii_case(kind);
    let words = start.split_whitespace().filter(|own| !own.eq_ignore_ascii_case(word) && !own.eq_ignore_ascii_case(kind));
    let product = words.collect::<Vec<_>>().join(" ");
    let has_name = product.chars().any(|c| c.is_ascii_digit()) || product.split(' ').count() > 1;
    ((*kind).to_owned(), if is_general || !has_name { String::new() } else { product })
}
/// The same for the button in the bar that pulls the plug.
pub fn main_plug_name(plug: &Plug, several: bool) -> String {
    match plug.model.as_str() {
        "UsbHost" if several => format!("USB {}", plug.name),
        "UsbHost" => "USB".into(),
        _ => plug_name(plug).0,
    }
}

/// What a hand would call it: "SW2 RESET", by the signal it is on, or else by its value.
pub fn hand_name(board: &Board, part: &str) -> String {
    let Some(spec) = board.part(part) else { return part.to_owned() };
    let is_named = |net: &&str| {
        let nameless = ["Net-(", "unconnected-("].iter().any(|start| plain(net).starts_with(start));
        !nameless && board.net(net).is_none_or(|net| !is_supply(board, net))
    };
    let signal = spec.pins.iter().filter_map(|pin| pin.net.as_deref()).find(is_named);
    let is_word = |value: &str| {
        value.len() > 1
            && value.starts_with(|c: char| c.is_ascii_uppercase())
            && value[1..].bytes().all(|b| b.is_ascii_lowercase())
    };
    match signal {
        Some(net) => format!("{part} {}", plain(net).rsplit('/').next().unwrap_or_default()),
        None if is_word(&spec.value) => format!("{part} {}", spec.value),
        None => part.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sentence_begins_with_a_capital_and_a_name_stays_as_it_is() {
        let says = ["nothing powers this board: plug", "esp32 has no program", "/SCL is low", "U2 sees 3 clocks", "no: why"]
            .map(sentence);
        assert_eq!(
            says,
            ["Nothing powers this board: plug", "esp32 has no program", "/SCL is low", "U2 sees 3 clocks", "No: why"]
        );
    }

    #[test]
    fn numbers_as_on_a_meter() {
        assert_eq!(
            [Some(3.3), Some(0.0), Some(-0.0002), Some(0.0421), Some(0.0042), None].map(volts),
            ["3.30 V", "0.00 V", "0.00 V", "42 mV", "4.2 mV", "floating"]
        );
        assert_eq!([1.234, 0.00904, 0.000_012, 0.0, -0.5].map(amps), ["1.23 A", "9.04 mA", "12 µA", "0 A", "-500 mA"]);
        assert_eq!((clock(7_900_000_000, true), clock(3_725_000_001_000, false)), ("0:07".into(), "1:02:05.000001".into()));
    }

    #[test]
    fn names_that_fit_on_a_sign() {
        assert_eq!(short_name("USB-C cable to a computer", 20), "USB-C cable");
        assert_eq!(short_name("SoloGood M10-180C compass", 20), "SoloGood M10-180C c…");
        let name = |is: &str, model: &str| {
            let (kind, product) =
                plug_name(&Plug { name: "X1".into(), is: is.into(), model: model.into(), at: Vec::new(), is_removable: false });
            format!("{kind}|{product}")
        };
        assert_eq!(name("USB-C cable to a computer", "UsbHost"), "USB cable|");
        assert_eq!(name("SoloGood M10-180C compass", "Anything"), "Compass|SoloGood M10-180C");
        assert_eq!(name("LiPo cell, 1000 mAh", "LiPo"), "Battery|");
        assert_eq!(name("CNHL MiniStar HV 2S 450 mAh", "Battery"), "Battery|CNHL MiniStar HV 2S 450 mAh");
        assert_eq!(name("microSD card", "SdCard"), "microSD card|");
        assert_eq!(name("Something new", "Thing"), "Something new|");
    }
}
