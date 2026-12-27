//! MAC16: 16-bit multiply and accumulate with a 40-bit accumulator and four registers of its own.

/// An instruction word, taken apart. `decode` has checked it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fields {
    /// 0 to 3: UMUL, MUL, MULA, MULS
    pub operation: u32,
    /// Take the high half of the first and second factor.
    pub high: [bool; 2],
    pub factors: Option<[Factor; 2]>,
    /// Load M`0` from the address in A`1`, after moving that by this many bytes.
    pub load: Option<(u32, u32, i32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Factor {
    Core(u32),
    /// M0 to M3
    Mac(u32),
}

pub(crate) const fn fields(word: u32) -> Fields {
    let (t, s, r) = ((word >> 4) & 15, (word >> 8) & 15, (word >> 12) & 15);
    let (op1, op2) = ((word >> 16) & 15, (word >> 20) & 15);
    let (mx, my) = (Factor::Mac(r >> 2), Factor::Mac(2 + (t >> 2)));
    let (factors, step) = match op2 {
        0 => (Some([mx, my]), 4),
        1 => (Some([mx, my]), -4),
        2 => (Some([mx, my]), 0),
        3 => (Some([Factor::Core(s), my]), 0),
        4 => (Some([mx, Factor::Core(t)]), 4),
        5 => (Some([mx, Factor::Core(t)]), -4),
        6 => (Some([mx, Factor::Core(t)]), 0),
        7 => (Some([Factor::Core(s), Factor::Core(t)]), 0),
        8 => (None, 4),
        _ => (None, -4),
    };
    let load = if step == 0 { None } else { Some((r & 3, s, step)) };
    Fields { operation: op1 >> 2, high: [op1 & 1 != 0, op1 & 2 != 0], factors, load }
}

/// Core registers read and written, as bit masks.
pub(crate) fn registers(word: u32) -> (u32, u32) {
    let fields = fields(word);
    let base = fields.load.map_or(0, |(_, base, _)| 1 << base);
    let factor = |factor: Factor| if let Factor::Core(index) = factor { 1 << index } else { 0 };
    (fields.factors.map_or(0, |[x, y]| factor(x) | factor(y)) | base, base)
}

pub(crate) fn text(word: u32) -> String {
    let fields = fields(word);
    let step = fields.load.map_or("", |(_, _, step)| if step > 0 { "ldinc" } else { "lddec" });
    let load = fields.load.map(|(to, base, _)| format!("m{to}, a{base}"));
    let Some(factors) = fields.factors else { return format!("{step} {}", load.unwrap_or_default()) };
    let letter = |factor| if matches!(factor, Factor::Core(_)) { "a" } else { "d" };
    let half = |high| if high { "h" } else { "l" };
    let [x, y] = factors.map(|factor| match factor {
        Factor::Core(index) => format!("a{index}"),
        Factor::Mac(index) => format!("m{index}"),
    });
    format!(
        "{}.{}{}.{}{}{}{step} {}{}{x}, {y}",
        ["umul", "mul", "mula", "muls"][fields.operation as usize],
        letter(factors[0]),
        letter(factors[1]),
        half(fields.high[0]),
        half(fields.high[1]),
        if step.is_empty() { "" } else { "." },
        load.as_deref().unwrap_or_default(),
        if load.is_some() { ", " } else { "" },
    )
}
