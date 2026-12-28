//! Names of buses: `D[0..7]`, `USB{DP DM}`, and what is in them.
use super::text::{escape_net, unescape};
use std::collections::BTreeMap;

/// Longer ones are damaged files.
const MAX_MEMBERS: i64 = 4096;

/// Names for a list of members, by the name of the list.
pub type Aliases = BTreeMap<String, Vec<String>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// As a net on this sheet is called to be on this wire: "MEM.D3" in `MEM{D[0..7] CS}`.
    pub name: String,
    /// Without the name of the group: "D3". Groups are matched by it.
    pub local: String,
    /// Place in its vector. Vectors are matched by it.
    pub index: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bus {
    /// A plain `D[0..7]`, not a group.
    pub vector: bool,
    pub members: Vec<Member>,
}

impl Bus {
    /// `None` if this is the name of a single net.
    pub fn parse(label: &str, aliases: &Aliases) -> Option<Self> {
        if !label.contains(['[', '{']) {
            return None;
        }
        let plain = unescape(label);
        if let Some(names) = vector(&plain) {
            let member = |(index, name): (usize, String)| Member { local: name.clone(), name, index: Some(index) };
            return Some(Self { vector: true, members: names.into_iter().enumerate().map(member).collect() });
        }
        let (prefix, names) = group(&plain)?;
        let prefix = if prefix.is_empty() { prefix } else { prefix + "." };
        let mut members = Vec::new();
        for name in names {
            let several = aliases.get(&name).map(|names| names.iter().map(|name| escape_net(name)).collect());
            for name in several.unwrap_or_else(|| vec![name]) {
                let mut add = |local: String, index| members.push(Member { name: format!("{prefix}{local}"), local, index });
                match vector(&unescape(&name)) {
                    Some(names) => names.into_iter().enumerate().for_each(|(index, name)| add(name, Some(index))),
                    None => add(name, None),
                }
            }
        }
        Some(Self { vector: false, members })
    }

    /// The member that a member of another bus is joined with where the two buses are joined.
    pub fn find(&self, other: &Member) -> Option<usize> {
        if self.vector {
            return other.index.filter(|index| *index < self.members.len());
        }
        let same = self.members.iter().position(|member| member.local == other.local);
        same.or_else(|| other.index.filter(|index| *index < self.members.len()))
    }
}

/// Reads a name up to one of `ends`. Quotes and a backslash keep spaces in it, and `~{..}`, `_{..}`, `^{..}` belong to it.
/// Returns the name, how many of those brackets are open, and the rest.
fn name<'a>(text: &'a str, ends: &[char]) -> (String, usize, &'a str) {
    let mut name = String::new();
    let mut open = 0;
    let mut in_quotes = false;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        match c {
            '"' => in_quotes = !in_quotes,
            '\\' if next.is_some_and(|next| in_quotes || matches!(next, ' ' | '"')) => {
                name.extend(next);
                chars.next();
            }
            _ if in_quotes => name.push(c),
            '{' if name.ends_with(['~', '_', '^']) => {
                open += 1;
                name.push(c);
            }
            '}' if open > 0 => {
                open -= 1;
                name.push(c);
            }
            c if ends.contains(&c) => return (name, open, &text[at..]),
            c => name.push(c),
        }
    }
    (name, open, "")
}

/// "D[0..2]P" -> D0P, D1P, D2P
fn vector(text: &str) -> Option<Vec<String>> {
    let (mut prefix, mut open, rest) = name(text, &['[', ']', '{', '}', ' ']);
    let (range, tail) = rest.strip_prefix('[')?.split_once(']')?;
    let (first, last) = range.split_once("..")?;
    let number = |text: &str| -> Option<i64> { if text.bytes().all(|b| b.is_ascii_digit()) { text.parse().ok() } else { None } };
    let (first, last) = (number(first)?, number(last)?);
    // `D_{[0..2]}`: the markup is for the numbers and not in the names. `~{D[0..2]}`: it is
    let mut wraps_name = false;
    if open > 0 {
        let start = prefix.rfind('{')?;
        if start + 1 == prefix.len() {
            prefix.truncate(start - 1);
        } else {
            wraps_name = true;
        }
    }
    let mut suffix = String::new();
    for c in tail.chars() {
        match c {
            '}' if open > 0 => {
                open -= 1;
                if wraps_name {
                    suffix.push(c);
                }
            }
            '+' | '-' | 'P' | 'N' => suffix.push(c),
            _ => return None,
        }
    }
    let (low, high) = (first.min(last), first.max(last));
    if open > 0 || low == high || high - low >= MAX_MEMBERS {
        return None;
    }
    Some((low..=high).map(|number| format!("{prefix}{number}{suffix}")).collect())
}

/// "USB{DP DM}" -> USB, [DP, DM]
fn group(text: &str) -> Option<(String, Vec<String>)> {
    let (prefix, open, rest) = name(text, &['{', '[', ']', '}', ' ']);
    let mut rest = rest.strip_prefix('{').filter(|_| open == 0)?;
    let mut members = Vec::new();
    loop {
        let (member, _, tail) = name(rest, &['{', '}', ' ', ',']);
        if !member.is_empty() {
            members.push(escape_net(&member.replace(' ', "\\ ")));
        }
        match tail.chars().next()? {
            '}' => return Some((prefix, members)),
            '{' => return None,
            _ => rest = &tail[1..],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(label: &str) -> Vec<String> {
        let aliases = Aliases::from([("SPI".to_owned(), vec!["SCK".to_owned(), "CS[0..1]".to_owned()])]);
        Bus::parse(label, &aliases).map_or_else(Vec::new, |bus| bus.members.into_iter().map(|member| member.name).collect())
    }

    #[test]
    fn vectors_and_groups() {
        assert_eq!(names("D[1..3]"), ["D1", "D2", "D3"]);
        assert_eq!(names("D[3..1]P"), ["D1P", "D2P", "D3P"], "the direction does not matter");
        assert_eq!(names("D_{[1..2]}"), ["D1", "D2"]);
        assert_eq!(names("~{BE[0..1]}"), ["~{BE0}", "~{BE1}"]);
        assert_eq!(names("{A ~{B} C[0..1]}"), ["A", "~{B}", "C0", "C1"]);
        assert_eq!(names("MEM{SPI,X}"), ["MEM.SCK", "MEM.CS0", "MEM.CS1", "MEM.X"]);
        assert_eq!(names("B{IN{slash}OUT}"), ["B.IN{slash}OUT"]);
        for net in ["D3", "~{RESET}", "D[3]", "D[1..1]", "A{slash}B", "D[1..x]", "D[1..2]X", "X{A", "D[0..99999999]", "A B[0..1]"]
        {
            assert_eq!(Bus::parse(net, &Aliases::new()), None, "{net}");
        }
    }

    #[test]
    fn joined_buses_match_by_place_or_by_name() {
        let bus = |label: &str| Bus::parse(label, &Aliases::new()).unwrap();
        let (data, d) = (bus("DATA[8..15]"), bus("D[0..7]"));
        assert_eq!(data.find(&d.members[3]), Some(3));
        let (usb, plain) = (bus("USB{DP DM}"), bus("{DM DP}"));
        assert_eq!(usb.find(&plain.members[0]), Some(1));
        assert_eq!(usb.find(&d.members[1]), Some(1), "a vector against a group goes by place");
        assert_eq!(data.find(&plain.members[0]), None);
    }
}
