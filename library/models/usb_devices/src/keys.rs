//! Keys of a US keyboard as usage numbers, HID Usage Tables 1.12, chapter 10.

/// Modifier bits, HID 1.11 section 8.3.
pub(crate) const SHIFT: u8 = 2;

/// Unshifted and shifted characters of the keys from usage 0x1E on.
const PAIRS: [(char, char); 26] = [
    ('1', '!'),
    ('2', '@'),
    ('3', '#'),
    ('4', '$'),
    ('5', '%'),
    ('6', '^'),
    ('7', '&'),
    ('8', '*'),
    ('9', '('),
    ('0', ')'),
    ('\n', '\n'),
    ('\u{1b}', '\u{1b}'),
    ('\u{8}', '\u{8}'),
    ('\t', '\t'),
    (' ', ' '),
    ('-', '_'),
    ('=', '+'),
    ('[', '{'),
    (']', '}'),
    ('\\', '|'),
    // 0x32 only exists on other keyboards
    ('\0', '\0'),
    (';', ':'),
    ('\'', '"'),
    ('`', '~'),
    (',', '<'),
    ('.', '>'),
];

/// Usage and modifiers for a character, `None` for those a US keyboard does not have.
pub(crate) fn for_character(letter: char) -> Option<(u8, u8)> {
    match letter {
        '\0' => None,
        'a'..='z' => Some((4 + (letter as u8 - b'a'), 0)),
        'A'..='Z' => Some((4 + (letter as u8 - b'A'), SHIFT)),
        '/' => Some((0x38, 0)),
        '?' => Some((0x38, SHIFT)),
        _ => PAIRS.iter().zip(0x1E..).find_map(|((plain, shifted), usage)| match letter {
            l if l == *plain => Some((usage, 0)),
            l if l == *shifted => Some((usage, SHIFT)),
            _ => None,
        }),
    }
}

/// A key by its name: "a", "enter", "f5", "left". The second value is a modifier bit for shift and its like.
pub(crate) fn by_name(name: &str) -> Option<(u8, u8)> {
    let name = name.to_ascii_lowercase();
    let mut letters = name.chars();
    if let (Some(letter), None) = (letters.next(), letters.next()) {
        return for_character(letter).map(|(usage, _)| (usage, 0));
    }
    if let Some(number) = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).filter(|n| (1..=12).contains(n)) {
        return Some((0x39 + number, 0));
    }
    let usage = match name.as_str() {
        "enter" | "return" => 0x28,
        "esc" | "escape" => 0x29,
        "backspace" => 0x2A,
        "tab" => 0x2B,
        "space" => 0x2C,
        "capslock" => 0x39,
        "printscreen" => 0x46,
        "scrolllock" => 0x47,
        "pause" => 0x48,
        "insert" => 0x49,
        "home" => 0x4A,
        "pageup" => 0x4B,
        "delete" => 0x4C,
        "end" => 0x4D,
        "pagedown" => 0x4E,
        "right" => 0x4F,
        "left" => 0x50,
        "down" => 0x51,
        "up" => 0x52,
        "numlock" => 0x53,
        _ => {
            let bit = ["ctrl", "shift", "alt", "gui", "rightctrl", "rightshift", "rightalt", "rightgui"];
            return bit.iter().position(|modifier| *modifier == name).map(|bit| (0, 1 << bit));
        }
    };
    Some((usage, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against the table of `hwtest.py`, which was used with a real keyboard.
    #[test]
    fn usages() {
        for (letter, usage) in
            [('a', 4), ('z', 29), ('1', 30), ('0', 39), ('\n', 40), ('-', 45), ('\\', 49), (';', 51), ('.', 55), ('/', 56)]
        {
            assert_eq!(for_character(letter), Some((usage, 0)), "{letter:?}");
        }
        assert_eq!((for_character('A'), for_character('?'), for_character('~')), (Some((4, 2)), Some((56, 2)), Some((53, 2))));
        assert_eq!((by_name("esc"), by_name("F12"), by_name("rightalt")), (Some((41, 0)), Some((0x45, 0)), Some((0, 0x40))));
        assert_eq!((for_character('ü'), by_name("any")), (None, None));
    }
}
