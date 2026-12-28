//! What people call a part when they look for one: the library may say "translator" where somebody asks for a level shifter.

/// Names of the same thing. One word of a group stands for all of it.
const SAME: &[&[&str]] = &[
    &["level shifter", "level translator", "voltage translator", "translating transceiver", "translat"],
    &["ldo", "linear regulator", "low dropout"],
    &["buck", "step-down", "step down"],
    &["boost", "step-up", "step up"],
    &["dc-dc", "dcdc", "switching regulator", "buck", "boost"],
    &["battery charger", "charger", "power path"],
    &["eeprom", "flash", "memory"],
    &["imu", "accelerometer", "gyroscope", "gyro", "motion"],
    &["barometer", "air pressure", "pressure"],
    &["compass", "magnetometer", "magnetic"],
    &["hygrometer", "humidity"],
    &["io expander", "i/o expander", "gpio expander", "port expander"],
    &["opamp", "op amp", "op-amp", "operational amplifier"],
    &["usb uart", "usb serial", "usb to serial", "serial bridge", "usb to uart"],
    &["microphone", "mic"],
    &["loudspeaker", "speaker"],
    &["display", "screen", "oled", "lcd"],
    &["esd", "tvs", "surge protection"],
    &["button", "switch"],
    &["socket", "receptacle", "connector", "jack"],
    &["microcontroller", "mcu", "processor"],
    &["crystal", "resonator", "oscillator"],
    &["mosfet", "fet"],
    &["light sensor", "colour sensor", "color sensor", "ambient light"],
];

/// What was asked, and the same with other names. Each is a list of words that all have to be there.
pub fn asked(text: &str) -> Vec<Vec<String>> {
    let text = text.to_lowercase();
    let split = |text: &str| text.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    let mut all = vec![split(&text)];
    for group in SAME {
        for name in group.iter().filter(|name| has_word(&text, name)) {
            all.extend(group.iter().filter(|other| *other != name).map(|other| split(&text.replace(name, other))));
        }
    }
    all
}
/// The name stands there by itself, not inside of another word.
fn has_word(text: &str, name: &str) -> bool {
    let is_edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    text.match_indices(name)
        .any(|(at, _)| is_edge(text[..at].chars().next_back()) && is_edge(text[at + name.len()..].chars().next()))
}
/// Whether an entry that says this is one of those that were asked for.
pub fn fit(asked: &[Vec<String>], says: &str) -> bool {
    asked.iter().any(|words| words.iter().all(|word| says.contains(word.as_str())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_names_find_the_same() {
        let says = "translating-transceiver translating transceivers 1t45, 8t245: a supply for each side logic";
        for (text, found) in [
            ("level shifter", true),
            ("Level Shifter 8", true),
            ("transceiver side", true),
            ("level shifter 3", false),
            ("ldo", false),
        ] {
            assert_eq!(fit(&asked(text), says), found, "{text}");
        }
        assert!(fit(&asked("i2c eeprom"), "24c02 i2c memory"));
        // "mic" is not a part of "microcontroller"
        assert!(!fit(&asked("microcontroller"), "msm261 pdm mic"));
    }
}
