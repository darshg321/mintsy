//! A vector register as an array of numbers. The first element is in the lowest bits.

macro_rules! lanes {
    ($split:ident, $join:ident, $int:ty, $count:literal, $bytes:literal) => {
        #[inline(always)]
        pub(crate) fn $split(q: u128) -> [$int; $count] {
            let bytes = q.to_le_bytes();
            std::array::from_fn(|lane| <$int>::from_le_bytes(std::array::from_fn(|byte| bytes[lane * $bytes + byte])))
        }

        #[inline(always)]
        pub(crate) fn $join(lanes: [$int; $count]) -> u128 {
            let mut bytes = [0; 16];
            for (bytes, lane) in bytes.chunks_exact_mut($bytes).zip(lanes) {
                bytes.copy_from_slice(&lane.to_le_bytes());
            }
            u128::from_le_bytes(bytes)
        }
    };
}

lanes!(split8, join8, i8, 16, 1);
lanes!(split16, join16, i16, 8, 2);
lanes!(split32, join32, i32, 4, 4);

#[inline(always)]
pub(crate) fn zip_with<T: Copy, R, const N: usize>(x: [T; N], y: [T; N], f: impl Fn(T, T) -> R) -> [R; N] {
    std::array::from_fn(|lane| f(x[lane], y[lane]))
}

/// Elements of `bytes` bytes, taken in turn from the first and the second register. Returns the lower half first.
pub(crate) fn interleave((first, second): (u128, u128), bytes: usize) -> (u128, u128) {
    rearrange(first, second, |to| {
        let (lane, byte) = (to / bytes, to % bytes);
        lane / 2 * bytes + byte + if lane % 2 == 0 { 0 } else { 16 }
    })
}

/// The opposite: the even elements of both registers, and the odd ones.
pub(crate) fn separate((first, second): (u128, u128), bytes: usize) -> (u128, u128) {
    let lanes = 32 / bytes;
    rearrange(first, second, |to| {
        let (lane, byte) = (to / bytes, to % bytes);
        (lane * 2 % lanes + lane * 2 / lanes) * bytes + byte
    })
}

/// Move bytes about: `from` says where each byte of the result comes from. The second register has bytes 16 to 31.
fn rearrange(first: u128, second: u128, from: impl Fn(usize) -> usize) -> (u128, u128) {
    let (first, second) = (first.to_le_bytes(), second.to_le_bytes());
    let byte = |to: usize| {
        let from = from(to) % 32;
        if from < 16 { first[from] } else { second[from - 16] }
    };
    (u128::from_le_bytes(std::array::from_fn(byte)), u128::from_le_bytes(std::array::from_fn(|to| byte(to + 16))))
}
