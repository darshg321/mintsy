//! Timings that monitors know by heart: VESA DMT 1.0 rev. 13, and 720x400 from the established timings of EDID 1.4
//! (table 3.18). The numbers are those of `drm_dmt_modes` and `edid_est_modes` in Linux `drivers/gpu/drm/drm_edid.c` (MIT).

/// Pixels of a line, or lines of a frame, counted from the start of the sync pulse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Span {
    pub active: u32,
    pub sync: u32,
    pub back_porch: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mode {
    pub line: Span,
    pub frame: Span,
    pub pixel_khz: u32,
    /// Sync pulses go up: horizontal, vertical.
    pub positive: [bool; 2],
}

const fn span([active, sync, back_porch, total]: [u32; 4]) -> Span {
    Span { active, sync, back_porch, total }
}
const fn mode(line: [u32; 4], frame: [u32; 4], pixel_khz: u32, positive: [bool; 2]) -> Mode {
    Mode { line: span(line), frame: span(frame), pixel_khz, positive }
}

pub(super) const MODES: &[Mode] = &[
    mode([640, 96, 48, 800], [480, 2, 33, 525], 25175, [false, false]),
    mode([640, 64, 96, 864], [480, 3, 39, 525], 30240, [false, false]),
    mode([640, 40, 128, 832], [480, 3, 28, 520], 31500, [false, false]),
    mode([640, 64, 120, 840], [480, 3, 16, 500], 31500, [false, false]),
    mode([720, 108, 54, 900], [400, 2, 35, 449], 28320, [false, true]),
    mode([800, 72, 128, 1024], [600, 2, 22, 625], 36000, [true, true]),
    mode([800, 128, 88, 1056], [600, 4, 23, 628], 40000, [true, true]),
    mode([800, 120, 64, 1040], [600, 6, 23, 666], 50000, [true, true]),
    mode([800, 80, 160, 1056], [600, 3, 21, 625], 49500, [true, true]),
    mode([848, 112, 112, 1088], [480, 8, 23, 517], 33750, [true, true]),
    mode([1024, 136, 160, 1344], [768, 6, 29, 806], 65000, [false, false]),
    mode([1024, 136, 144, 1328], [768, 6, 29, 806], 75000, [false, false]),
    mode([1024, 96, 176, 1312], [768, 3, 28, 800], 78750, [true, true]),
    mode([1152, 128, 256, 1600], [864, 3, 32, 900], 108_000, [true, true]),
    mode([1280, 40, 220, 1650], [720, 5, 20, 750], 74250, [true, true]),
    mode([1280, 32, 80, 1440], [768, 7, 12, 790], 68250, [true, false]),
    mode([1280, 32, 80, 1440], [800, 6, 14, 823], 71000, [true, false]),
    mode([1280, 128, 200, 1680], [800, 6, 22, 831], 83500, [false, true]),
    mode([1280, 112, 312, 1800], [960, 3, 36, 1000], 108_000, [true, true]),
    mode([1280, 112, 248, 1688], [1024, 3, 38, 1066], 108_000, [true, true]),
    mode([1280, 144, 248, 1688], [1024, 3, 38, 1066], 135_000, [true, true]),
    mode([1360, 112, 256, 1792], [768, 6, 18, 795], 85500, [true, true]),
    mode([1366, 143, 213, 1792], [768, 3, 24, 798], 85500, [true, true]),
    mode([1440, 32, 80, 1600], [900, 6, 17, 926], 88750, [true, false]),
    mode([1440, 152, 232, 1904], [900, 6, 25, 934], 106_500, [false, true]),
    mode([1600, 192, 304, 2160], [1200, 3, 46, 1250], 162_000, [true, true]),
    mode([1680, 32, 80, 1840], [1050, 6, 21, 1080], 119_000, [true, false]),
    mode([1680, 176, 280, 2240], [1050, 6, 30, 1089], 146_250, [false, true]),
    mode([1920, 44, 148, 2200], [1080, 5, 36, 1125], 148_500, [true, true]),
];

/// How far a signal may be off a timing and still be taken for it: lines per frame, and line rate.
const LINES_OFF: f64 = 0.02;
const RATE_OFF: f64 = 0.05;
/// Weight of a wrong polarity against the above: it decides between timings that are nearly the same.
const POLARITY_OFF: f64 = 0.01;

impl Mode {
    pub fn line_khz(&self) -> f64 {
        f64::from(self.pixel_khz) / f64::from(self.line.total)
    }
    /// The timing a monitor takes a signal for.
    pub fn find(lines: u32, line_khz: f64, positive: [bool; 2]) -> Option<&'static Self> {
        let distance = |mode: &Self| {
            let lines_off = (f64::from(lines) / f64::from(mode.frame.total) - 1.0).abs();
            let rate_off = (line_khz / mode.line_khz() - 1.0).abs();
            let polarity = mode.positive.iter().zip(positive).filter(|(wanted, seen)| **wanted != *seen).count();
            (lines_off <= LINES_OFF && rate_off <= RATE_OFF).then_some(lines_off + rate_off + POLARITY_OFF * polarity as f64)
        };
        let near = MODES.iter().filter_map(|mode| Some((distance(mode)?, mode)));
        near.min_by(|(a, _), (b, _)| a.total_cmp(b)).map(|(_, mode)| mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spans_add_up() {
        for mode in MODES {
            for span in [mode.line, mode.frame] {
                assert!(span.active + span.sync + span.back_porch <= span.total, "{mode:?}");
            }
        }
    }

    /// A signal with exact figures is always taken for its own timing.
    #[test]
    fn every_timing_finds_itself() {
        for mode in MODES {
            assert_eq!(Mode::find(mode.frame.total, mode.line_khz(), mode.positive), Some(mode));
        }
    }

    #[test]
    fn near_signals_are_recognised_and_far_ones_are_not() {
        let size = |lines, khz, positive| Mode::find(lines, khz, positive).map(|m| (m.line.active, m.frame.active));
        // a pixel clock from an RC oscillator, and a design that counts one line less
        assert_eq!(size(525, 31.32, [false; 2]), Some((640, 480)));
        assert_eq!(size(524, 30.6, [false; 2]), Some((640, 480)));
        // 517 lines at 31 kHz are close to it; the polarity settles it
        assert_eq!(size(517, 31.0, [true; 2]), Some((848, 480)));
        assert_eq!(size(262, 15.7, [false; 2]), None);
        assert_eq!(size(560, 33.0, [false; 2]), None);
    }
}
