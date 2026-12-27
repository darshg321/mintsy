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
/// Only needed by the extended L32R option, which this core lacks, but it is there.
pub const LITBASE: u8 = 5;
pub const WINDOWBASE: u8 = 72;
pub const WINDOWSTART: u8 = 73;
pub const MMID: u8 = 89;
pub const ERACCESS: u8 = 95;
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

/// Name of a special register as the assembler writes it, if the core has it. INTERRUPT is called `intset` when written.
pub fn name(number: u8) -> Option<&'static str> {
    Some(match number {
        LBEG => "lbeg",
        LEND => "lend",
        LCOUNT => "lcount",
        SAR => "sar",
        BR => "br",
        LITBASE => "litbase",
        SCOMPARE1 => "scompare1",
        ACCLO => "acclo",
        ACCHI => "acchi",
        32..=35 => ["m0", "m1", "m2", "m3"][usize::from(number - M0)],
        WINDOWBASE => "windowbase",
        WINDOWSTART => "windowstart",
        MMID => "mmid",
        ERACCESS => "eraccess",
        IBREAKENABLE => "ibreakenable",
        MEMCTL => "memctl",
        ATOMCTL => "atomctl",
        DDR => "ddr",
        128 => "ibreaka0",
        129 => "ibreaka1",
        144 => "dbreaka0",
        145 => "dbreaka1",
        160 => "dbreakc0",
        161 => "dbreakc1",
        CONFIGID0 => "configid0",
        177..=183 => ["epc1", "epc2", "epc3", "epc4", "epc5", "epc6", "epc7"][usize::from(number - EPC1)],
        DEPC => "depc",
        194..=199 => ["eps2", "eps3", "eps4", "eps5", "eps6", "eps7"][usize::from(number - EPS2)],
        CONFIGID1 => "configid1",
        209..=215 => {
            ["excsave1", "excsave2", "excsave3", "excsave4", "excsave5", "excsave6", "excsave7"][usize::from(number - EXCSAVE1)]
        }
        CPENABLE => "cpenable",
        INTERRUPT => "interrupt",
        INTCLEAR => "intclear",
        INTENABLE => "intenable",
        PS => "ps",
        VECBASE => "vecbase",
        EXCCAUSE => "exccause",
        DEBUGCAUSE => "debugcause",
        CCOUNT => "ccount",
        PRID => "prid",
        ICOUNT => "icount",
        ICOUNTLEVEL => "icountlevel",
        EXCVADDR => "excvaddr",
        240..=242 => ["ccompare0", "ccompare1", "ccompare2"][usize::from(number - CCOMPARE0)],
        244..=247 => ["misc0", "misc1", "misc2", "misc3"][usize::from(number - MISC0)],
        _ => return None,
    })
}

/// User registers (RUR, WUR), from `tie.h` of ESP-IDF. ACCX_0 and ACCX_1 are 0 and 1.
pub const ACCX_0: u8 = 0;
/// QACC_H_0 to QACC_H_4 are 2 to 6.
pub const QACC_H_0: u8 = 2;
/// QACC_L_0 to QACC_L_4 are 7 to 11.
pub const QACC_L_0: u8 = 7;
pub const GPIO_OUT: u8 = 12;
pub const SAR_BYTE: u8 = 13;
pub const FFT_BIT_WIDTH: u8 = 14;
/// UA_STATE_0 to UA_STATE_3 are 15 to 18.
pub const UA_STATE_0: u8 = 15;
pub const THREADPTR: u8 = 231;
pub const FCR: u8 = 232;
pub const FSR: u8 = 233;

/// Name of a user register.
pub fn user_name(number: u8) -> Option<&'static str> {
    Some(match number {
        0..=18 => {
            const NAMES: [&str; 19] = [
                "accx_0",
                "accx_1",
                "qacc_h_0",
                "qacc_h_1",
                "qacc_h_2",
                "qacc_h_3",
                "qacc_h_4",
                "qacc_l_0",
                "qacc_l_1",
                "qacc_l_2",
                "qacc_l_3",
                "qacc_l_4",
                "gpio_out",
                "sar_byte",
                "fft_bit_width",
                "ua_state_0",
                "ua_state_1",
                "ua_state_2",
                "ua_state_3",
            ];
            NAMES[usize::from(number)]
        }
        THREADPTR => "threadptr",
        FCR => "fcr",
        FSR => "fsr",
        _ => return None,
    })
}
