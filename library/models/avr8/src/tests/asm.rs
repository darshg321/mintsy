//! The few instructions that the test programs are made of, by the encodings of DS40002198.
pub(crate) const NOP: u16 = 0;
pub(crate) const SEI: u16 = 0x9478;
pub(crate) const RETI: u16 = 0x9518;
pub(crate) const SLEEP: u16 = 0x9588;
pub(crate) const WDR: u16 = 0x95A8;
pub(crate) const SPM: u16 = 0x95E8;

pub(crate) fn ldi(d: u16, k: u8) -> u16 {
    let k = u16::from(k);
    0xE000 | (k & 0xF0) << 4 | (d - 16) << 4 | k & 15
}
pub(crate) fn sts(address: u16, r: u16) -> [u16; 2] {
    [0x9200 | r << 4, address]
}
pub(crate) fn lds(r: u16, address: u16) -> [u16; 2] {
    [0x9000 | r << 4, address]
}
/// `address` as in the data space.
pub(crate) fn input(r: u16, address: u16) -> u16 {
    let a = address - 0x20;
    0xB000 | (a & 0x30) << 5 | r << 4 | a & 15
}
pub(crate) fn output(address: u16, r: u16) -> u16 {
    input(r, address) | 0x0800
}
pub(crate) fn sbi(address: u16, bit: u16) -> u16 {
    0x9A00 | (address - 0x20) << 3 | bit
}
pub(crate) fn cbi(address: u16, bit: u16) -> u16 {
    0x9800 | (address - 0x20) << 3 | bit
}
/// Skips the next instruction if the bit is set.
pub(crate) fn sbrs(r: u16, bit: u16) -> u16 {
    0xFE00 | r << 4 | bit
}
/// Back by so many words, counted from this instruction; 0 is a loop on the spot.
pub(crate) fn back(words: u16) -> u16 {
    0xC000 | (0xFFF - words) & 0xFFF
}
/// Writes a constant to a register, through R16. Four cycles in three words.
pub(crate) fn set(address: u16, value: u8) -> Vec<u16> {
    let [a, b] = sts(address, 16);
    vec![ldi(16, value), a, b]
}
/// Waits until a bit of a register is set, through R17.
pub(crate) fn wait_for(address: u16, bit: u16) -> Vec<u16> {
    let [a, b] = lds(17, address);
    vec![a, b, sbrs(17, bit), back(3)]
}
/// The parts one after the other, and a loop on the spot at the end.
pub(crate) fn program(parts: &[Vec<u16>]) -> Vec<u16> {
    let mut words = parts.concat();
    words.push(back(0));
    words
}
/// A program for the ATmega328P with a handler for one interrupt: RJMP over the vectors, the handler behind them.
pub(crate) fn with_handler(number: usize, handler: &[u16], main: &[Vec<u16>]) -> Vec<u16> {
    let mut words = vec![NOP; 26 * 2];
    let jump = |from: usize, to: usize| 0xC000 | (to - from - 1) as u16;
    let start = words.len() + handler.len();
    words[0] = jump(0, start);
    words[number * 2] = jump(number * 2, 52);
    words.extend(handler);
    words.extend(program(main));
    words
}
