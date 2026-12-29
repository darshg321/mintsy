//! What differs from part to part and is the same in every run.

/// A number for the part called `reference`: FNV-1a.
pub fn hash(reference: &str) -> u64 {
    reference.bytes().fold(0xCBF2_9CE4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3))
}

/// What the memory of a display holds that nobody has written since it was switched on.
pub fn contents(reference: &str) -> impl FnMut() -> u32 {
    let mut state = reference.bytes().fold(0x9E37_79B9_u32, |state, byte| state.rotate_left(5) ^ u32::from(byte)) | 1;
    move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    }
}
