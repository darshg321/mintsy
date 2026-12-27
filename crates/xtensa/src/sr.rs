//! Numbers of the special registers, for [`crate::Cpu::special`]. From `core-isa.h` and `specreg.h` of ESP-IDF.

pub const LBEG: u8 = 0;
pub const LEND: u8 = 1;
pub const LCOUNT: u8 = 2;
pub const SAR: u8 = 3;
pub const BR: u8 = 4;
pub const SCOMPARE1: u8 = 12;
pub const ACCLO: u8 = 16;
pub const ACCHI: u8 = 17;
/// M0 to M3 are 32 to 35.
pub const M0: u8 = 32;
pub const WINDOWBASE: u8 = 72;
pub const WINDOWSTART: u8 = 73;
pub const IBREAKENABLE: u8 = 96;
pub const MEMCTL: u8 = 97;
pub const ATOMCTL: u8 = 99;
pub const DDR: u8 = 104;
/// IBREAKA0 and IBREAKA1 are 128 and 129.
pub const IBREAKA0: u8 = 128;
pub const DBREAKA0: u8 = 144;
pub const DBREAKC0: u8 = 160;
pub const CONFIGID0: u8 = 176;
/// EPC1 to EPC7 are 177 to 183.
pub const EPC1: u8 = 177;
pub const DEPC: u8 = 192;
/// EPS2 to EPS7 are 194 to 199.
pub const EPS2: u8 = 194;
pub const CONFIGID1: u8 = 208;
/// EXCSAVE1 to EXCSAVE7 are 209 to 215.
pub const EXCSAVE1: u8 = 209;
pub const CPENABLE: u8 = 224;
/// Reading gives INTERRUPT, writing sets software interrupts (INTSET).
pub const INTERRUPT: u8 = 226;
pub const INTCLEAR: u8 = 227;
pub const INTENABLE: u8 = 228;
pub const PS: u8 = 230;
pub const VECBASE: u8 = 231;
pub const EXCCAUSE: u8 = 232;
pub const DEBUGCAUSE: u8 = 233;
pub const CCOUNT: u8 = 234;
pub const PRID: u8 = 235;
pub const ICOUNT: u8 = 236;
pub const ICOUNTLEVEL: u8 = 237;
pub const EXCVADDR: u8 = 238;
/// CCOMPARE0 to CCOMPARE2 are 240 to 242.
pub const CCOMPARE0: u8 = 240;
/// MISC0 to MISC3 are 244 to 247.
pub const MISC0: u8 = 244;
