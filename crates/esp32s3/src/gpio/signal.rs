//! Numbers of the peripheral signals in the GPIO matrix (TRM table 6.11-1, `soc/gpio_sig_map.h`) and the functions that
//! IO MUX puts on the pads without the matrix (TRM table 6.12-1, `soc/io_mux_reg.h`).
//!
//! Inputs and outputs are numbered separately; a pair such as `U0RXD` and `U0TXD` shares a number.

/// Signals of peripherals with several instances: add the instance times the step in the comment.
pub(crate) const UART_DATA: usize = 12; // 3: TXD out, RXD in
pub(crate) const UART_FLOW: usize = 13; // 3: RTS out, CTS in
pub(crate) const UART_MODEM: usize = 14; // 3: DTR out, DSR in
pub(crate) const PCNT_IN: usize = 33; // units: 4, in each: signal 0, signal 1, control 0, control 1
pub(crate) const LEDC_OUT: usize = 73;
pub(crate) const RMT: usize = 81;
pub(crate) const I2C_SCL: usize = 89; // 2
pub(crate) const I2C_SDA: usize = 90; // 2
pub(crate) const SIGMA_DELTA: usize = 93;
pub(crate) const TWAI: usize = 116;
/// I2S0 and I2S1: master clock; BCK, WS and data of the transmitter; BCK and WS, then data, of the receiver.
pub(crate) const I2S_MCLK: [usize; 2] = [23, 21];
pub(crate) const I2S_TX: [[usize; 3]; 2] = [[22, 24, 25], [28, 29, 30]];
pub(crate) const I2S_RX: [[usize; 2]; 2] = [[26, 27], [31, 32]];
pub(crate) const I2S_RX_SD: [usize; 2] = [25, 30];
/// Five signals that only pass through the chip from one pad to another.
pub(crate) const PASS: std::ops::Range<usize> = 208..213;

/// The eight wires that instructions of each core move and read directly ("dedicated GPIO", TRM 1.5.2).
pub(crate) const DEDICATED: [[usize; 8]; 2] = [[221, 222, 223, 224, 225, 226, 227, 228], [129, 130, 131, 252, 253, 254, 255, 54]];

/// Wires of SPI2 and SPI3.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SpiSignals {
    pub clock: usize,
    /// D, Q, WP, HD: data lines 0 to 3. D is MOSI, Q is MISO.
    pub data: [usize; 4],
    pub select: [usize; 6],
}
/// `GPIO_OUT_REG` drives the pad, not a peripheral.
pub(crate) const GPIO: usize = 256;
/// A function of the pad that has no model, or a select line the peripheral does not have.
pub(crate) const NONE: usize = 257;

pub(crate) const SPI: [SpiSignals; 2] = [
    SpiSignals { clock: 101, data: [103, 102, 105, 104], select: [110, 111, 112, 113, 114, 115] },
    SpiSignals { clock: 66, data: [68, 67, 70, 69], select: [71, 72, 127, NONE, NONE, NONE] },
];

/// Level an input has while nothing is routed to it: the "default value" column of table 6.11-1.
pub(crate) const fn idles_high(signal: usize) -> bool {
    matches!(signal, 89..=92 | 116 | 178..=187 | 213..=220)
}

/// Outputs whose peripheral decides when the pad is driven; the others are always on. Column "output enable signal".
pub(crate) const fn has_enable(signal: usize) -> bool {
    matches!(signal, 0..=11 | 66..=72 | 89..=92 | 101..=115 | 119..=127 | 155..=159 | 178..=187 | 213..=220)
}

/// What IO MUX connects to a pad for a value of `MCU_SEL`: `GPIO` for the matrix, or the number of the signal that
/// bypasses it, in and out alike. JTAG and the clock outputs have no model.
pub(crate) const fn function(pad: usize, select: u32) -> usize {
    match (select, pad) {
        (0, 26) => 6,
        (0, 27) => 2,
        (0, 28) => 3,
        (0, 29) => 5,
        (0, 30) => 4,
        (0, 31) => 0,
        (0, 32) => 1,
        (0, 39..=42 | 47 | 48) => NONE,
        (0, 43 | 44) => UART_DATA,
        (0 | 1, _) => GPIO,

        (2, 10..=13) => 96 + pad, // FSPIIO4 to 7
        (2, 14) => 126,
        (2, 15 | 16) => UART_FLOW,
        (2, 17 | 18) => UART_DATA + 3,
        (2, 19 | 20) => UART_FLOW + 3,
        (4, 9) | (2, 33) => 104,
        (4, 10) | (2, 34) => 110,
        (4, 11) | (2, 35) => 103,
        (4, 12) | (2, 36) => 101,
        (4, 13) | (2, 37) => 102,
        (4, 14) | (2, 38) => 105,

        (3, 8 | 39) => 125,
        (3, 9 | 33) => 122,
        (3, 10 | 34) => 124,
        (3, 11 | 35) => 121,
        (3, 12 | 36) => 119,
        (3, 13 | 37) => 120,
        (3, 14 | 38) => 123,
        (4, 33..=37) => pad - 26, // SPIIO4 to 7, SPIDQS
        _ => NONE,
    }
}

/// Whether the pad is the output or the input of a pair that IO MUX splits over two pads.
pub(crate) const fn direct_output(pad: usize) -> bool {
    !matches!(pad, 16 | 18 | 20 | 44)
}
pub(crate) const fn direct_input(pad: usize) -> bool {
    !matches!(pad, 15 | 17 | 19 | 43)
}

/// Output signals, by the names of the manual. For the pin map and for messages.
pub(crate) fn output_name(signal: usize) -> String {
    let nth = |base: usize, step: usize| ((signal - base) / step, (signal - base) % step);
    match signal {
        0..=11 => format!("SPI{}", ["Q", "D", "HD", "WP", "CLK", "CS0", "CS1", "IO4", "IO5", "IO6", "IO7", "DQS"][signal]),
        12..=20 => {
            let (n, wire) = nth(12, 3);
            format!("U{n}{}", ["TXD", "RTS", "DTR"][wire])
        }
        21 => "I2S1_MCLK".into(),
        22 => "I2S0O_BCK".into(),
        23 => "I2S0_MCLK".into(),
        24 => "I2S0O_WS".into(),
        25 => "I2S0O_SD".into(),
        26 => "I2S0I_BCK".into(),
        27 => "I2S0I_WS".into(),
        28 => "I2S1O_BCK".into(),
        29 => "I2S1O_WS".into(),
        30 => "I2S1O_SD".into(),
        31 => "I2S1I_BCK".into(),
        32 => "I2S1I_WS".into(),
        66..=71 => format!("SPI3_{}", ["CLK", "Q", "D", "HD", "WP", "CS0"][signal - 66]),
        72 => "SPI3_CS1".into(),
        73..=80 => format!("LEDC channel {}", signal - 73),
        81..=84 => format!("RMT channel {}", signal - 81),
        89..=92 => {
            let (n, wire) = nth(89, 2);
            format!("I2C{n}_{}", ["SCL", "SDA"][wire])
        }
        93..=100 => format!("sigma delta {}", signal - 93),
        101..=109 => format!("FSPI{}", ["CLK", "Q", "D", "HD", "WP", "IO4", "IO5", "IO6", "IO7"][signal - 101]),
        110..=115 => format!("FSPICS{}", signal - 110),
        116 => "TWAI_TX".into(),
        119..=125 => format!("SUBSPI{}", ["CLK", "Q", "D", "HD", "WP", "CS0", "CS1"][signal - 119]),
        127 => "SPI3_CS2".into(),
        128 => "I2S0O_SD1".into(),
        132 => "LCD_CS".into(),
        133..=148 => format!("LCD_DATA{}", signal - 133),
        149 => "CAM_CLK".into(),
        150..=152 => format!("LCD_{}", ["H_ENABLE", "H_SYNC", "V_SYNC"][signal - 150]),
        153 => "LCD_DC".into(),
        154 => "LCD_PCLK".into(),
        160..=171 => {
            let (n, out) = nth(160, 6);
            format!("PWM{n}_OUT{}{}", out / 2, ["A", "B"][out % 2])
        }
        172 | 173 => format!("SDHOST_CCLK_{}", signal - 171),
        178 | 179 => format!("SDHOST_CCMD_{}", signal - 177),
        180..=187 => format!("SDHOST_CDATA_1{}", signal - 180),
        213..=220 => format!("SDHOST_CDATA_2{}", signal - 213),
        208..=212 => format!("pass-through {signal}"),
        221..=228 => format!("PRO_ALONEGPIO{}", signal - 221),
        54 | 129..=131 | 252..=255 => "CORE1_GPIO".into(),
        GPIO => "GPIO".into(),
        _ => format!("signal {signal}"),
    }
}

/// Input signals, by the names of the manual where they differ from the output with the same number.
pub(crate) fn input_name(signal: usize) -> String {
    match signal {
        12..=20 => format!("U{}{}", (signal - 12) / 3, ["RXD", "CTS", "DSR"][(signal - 12) % 3]),
        25 => "I2S0I_SD".into(),
        30 => "I2S1I_SD".into(),
        33..=48 => format!("PCNT unit {}", (signal - 33) / 4),
        51..=53 => format!("I2S0I_SD{}", signal - 50),
        116 => "TWAI_RX".into(),
        133..=148 => format!("CAM_DATA{}", signal - 133),
        149 => "CAM_PCLK".into(),
        150..=152 => format!("CAM_{}", ["H_ENABLE", "H_SYNC", "V_SYNC"][signal - 150]),
        160..=162 | 169..=171 => format!("PWM{}_SYNC{}", (signal - 160) / 9, (signal - 160) % 9),
        163..=165 | 172..=174 => format!("PWM{}_F{}", (signal - 160) / 9, (signal - 163) % 9),
        166..=168 | 175..=177 => format!("PWM{}_CAP{}", (signal - 160) / 9, (signal - 166) % 9),
        _ => output_name(signal),
    }
}

/// Outputs that something here drives. Routing another one to a pad is reported: it stays low.
pub(crate) const fn is_simulated(signal: usize) -> bool {
    matches!(signal, 0..=6 | 12..=32 | 54 | 66..=84 | 89..=116 | 127 | 129..=131 | 160..=171 | 208..=212 | 221..=228 | 252..=GPIO)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Datasheet table 2-4 (IO MUX functions), a line from each group.
    #[test]
    fn io_mux_functions_match_the_datasheet() {
        for (pad, select, name) in [
            (43, 0, "U0TXD"),
            (17, 2, "U1TXD"),
            (19, 2, "U1RTS"),
            (15, 2, "U0RTS"),
            (12, 4, "FSPICLK"),
            (11, 4, "FSPID"),
            (13, 4, "FSPIQ"),
            (10, 4, "FSPICS0"),
            (9, 4, "FSPIHD"),
            (14, 4, "FSPIWP"),
            (36, 2, "FSPICLK"),
            (10, 2, "FSPIIO4"),
            (13, 2, "FSPIIO7"),
            (30, 0, "SPICLK"),
            (32, 0, "SPID"),
            (31, 0, "SPIQ"),
            (29, 0, "SPICS0"),
            (33, 4, "SPIIO4"),
            (37, 4, "SPIDQS"),
            (12, 3, "SUBSPICLK"),
            (39, 3, "SUBSPICS1"),
            (5, 1, "GPIO"),
            (5, 0, "GPIO"),
        ] {
            assert_eq!(output_name(function(pad, select)), name, "GPIO{pad} function {select}");
        }
    }
}
