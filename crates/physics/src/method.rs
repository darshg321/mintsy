//! Every method that produces numbers here: its source, where it holds, and how far it is known to be off.
use serde::Serialize;

macro_rules! methods {
    ($($name:ident { title: $title:literal, source: $source:literal, limits: $limits:literal, error: ($low:literal, $high:literal) })*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        pub enum Method { $($name),* }

        impl Method {
            pub const ALL: &'static [Self] = &[$(Self::$name),*];

            pub fn title(self) -> &'static str {
                match self { $(Self::$name => $title),* }
            }

            /// Paper, standard or book, with the place in it.
            pub fn source(self) -> &'static str {
                match self { $(Self::$name => $source),* }
            }

            /// Where it holds.
            pub fn limits(self) -> &'static str {
                match self { $(Self::$name => $limits),* }
            }

            /// Factors on a result that hold the truth in about nine cases of ten, for exact input.
            pub fn error(self) -> (f64, f64) {
                match self { $(Self::$name => ($low, $high)),* }
            }
        }
    };
}

methods! {
    Geometry {
        title: "measured on the board file",
        source: "the copper as it is drawn",
        limits: "a line comes out of the etching up to about 20 % or 0.03 mm narrower or wider than drawn",
        error: (1.0, 1.0)
    }
    SheetMesh {
        title: "sheet resistance on a mesh",
        source: "Ohm's law in thin sheets by finite volumes; resistivity of copper 1.724e-8 Ω·m at 20 °C, +0.393 % per kelvin (IEC 60028:1925)",
        limits: "direct current; copper at 20 °C; a pad counts as one potential; areas are drawn in cells of 0.05 to 0.2 mm, which matters for a few milliohms between small pads",
        error: (0.85, 1.20)
    }
    TraceHeat {
        title: "temperature rise of a trace",
        source: "Brooks and Adam, Trace Currents and Temperatures Revisited (2015), eq. 3-2 and appendix 6, fitted to the curves of IPC-2152 (2009)",
        limits: "a single long trace of 0.13 to 12.7 mm (5 to 500 mil) on a bare board of 1.6 to 1.8 mm in still air, rise of 1 to 100 K",
        error: (0.75, 1.30)
    }
    BoardHeat {
        title: "temperature rise of a trace with the copper around it",
        source: "the curves of IPC-2152 by Brooks and Adam (2015), times the effect of planes, board and length by the heat equation of a fin (Incropera and DeWitt, Fundamentals of Heat and Mass Transfer, 3.6)",
        limits: "still air, one trace at a time; other warm parts are not counted",
        error: (0.65, 1.45)
    }
    PadHeat {
        title: "heat from a pad through the board into the air",
        source: "heat equation in rings around the pad with the copper of the board (Incropera and DeWitt, 3.6.4), 11 W/(m²·K) on each side as in Adam and Brooks (2015)",
        limits: "still air, one warm part alone on the board, a board that hangs free; a case makes it worse, a fan better",
        error: (0.65, 1.5)
    }
    ViaHeat {
        title: "temperature of a via above the board around it",
        source: "heat flow from a cylinder into the board (Incropera and DeWitt, Fundamentals of Heat and Mass Transfer, 3.3); 20 µm on the wall (IPC-6012, class 2)",
        limits: "one via alone; the board around it is warm by itself, from everything that is on it",
        error: (0.4, 1.8)
    }
    Fusing {
        title: "current that melts a trace",
        source: "Onderdonk's equation, as derived by Adam and Brooks, In Search of Preece and Onderdonk (2015)",
        limits: "no cooling at all, so only for pulses below about a second",
        error: (0.8, 1.4)
    }
    FieldSolver {
        title: "2D field solver",
        source: "method of moments with total charge on conductors and dielectric boundaries: Wei, Harrington, Mautz and Sarkar, IEEE Trans. MTT-32 (1984) 439",
        limits: "lines that stay equal over a length of several heights; without dispersion, so below about 10 GHz at 0.2 mm above the plane and 2 GHz at 1.5 mm",
        error: (0.985, 1.015)
    }
    LoopInductance {
        title: "inductance of a loop through copper and vias",
        source: "planes as sheets of µ₀·d per square (parallel plates), vias as pairs of wires (Paul, Inductance: Loop and Partial, 2010, 4.4), traces by the 2D field solver",
        limits: "above some 10 MHz, where the current takes the way of the least inductance; the return via of each via is taken to be the nearest one",
        error: (0.65, 1.5)
    }
    RailModel {
        title: "supply as a linear network",
        source: "circuit theory: source, copper, capacitors and chips as resistances, inductances and capacitances, solved by modes",
        limits: "as good as what is known of the capacitors and of the capacitance inside the chips; regulators answer in a straight line",
        error: (0.6, 1.6)
    }
    CapacitorBias {
        title: "capacitance under voltage",
        source: "field in the layers of a ceramic capacitor, fitted to the measurements of Fortunato, Maxim tutorial 5527 (2012), table 2",
        limits: "ceramic capacitors of class 2 of usual size for their value; at room temperature, without ageing; parts of the same name differ by half",
        error: (0.85, 1.15)
    }
    CapacitorBody {
        title: "inductance of a chip capacitor",
        source: "Cain, Parasitic Inductance of Multilayer Ceramic Capacitors (AVX), eq. 6",
        limits: "0402 to 1210, standard bodies; measured in a fixture, so rather high for a part that lies flat over a plane",
        error: (0.4, 1.15)
    }
    CapacitorLoss {
        title: "series resistance of a ceramic capacitor",
        source: "straight line through common values of makers' curves; not a measurement of this part",
        limits: "class 2, near the resonance",
        error: (0.4, 2.5)
    }
    LoopRadiation {
        title: "field of the current loops of traces",
        source: "small loop over a reflecting floor (Ott, Electromagnetic Compatibility Engineering, 2009, eq. 12-2), currents from the simulated edges",
        limits: "no shield, no case; loops shorter than a sixth of a wave, above that it is the upper end; within ten decibels at best",
        error: (0.316, 3.16)
    }
    Slot {
        title: "inductance of a gap in a plane",
        source: "way of the return current around the gap on the board, 5 nH/inch·D·ln(D/W) (Johnson and Graham, High-Speed Digital Design, 5.3)",
        limits: "gaps that end somewhere; other layers of the same net that help over vias are not seen, so rather high",
        error: (0.4, 1.4)
    }
    SlotRadiation {
        title: "field of a gap in a plane",
        source: "slot antenna in a wide plane (Balanis, Antenna Theory, 12.5) over a reflecting floor",
        limits: "slots shorter than half a wave; a small board is no wide plane; within ten decibels at best",
        error: (0.2, 3.16)
    }
    CableRadiation {
        title: "field of a cable driven by the board",
        source: "imbalance of trace and plane (Su and Hubing, IEEE Trans. EMC 53 (2011) 150), antenna of cable and board (Ott, eq. 12-7, and the half-wave dipole)",
        limits: "the worst position of the cable and any resonance it can have, so mostly less; no ferrite, no filter at the connector",
        error: (0.1, 3.16)
    }
    ViaLine {
        title: "via as a piece of line",
        source: "Johnson and Graham, High-Speed Digital Design, eq. 7.6 (capacitance) and 7.10 (inductance)",
        limits: "a return via about a millimetre away, clearance of 0.2 mm in the planes",
        error: (0.6, 1.6)
    }
    LineLoss {
        title: "loss of a line",
        source: "currents of the 2D field solver with the skin effect (Wheeler 1942), roughness by Hammerstad and Jensen (1980), loss tangent of the dielectric",
        limits: "1 MHz to 10 GHz; the roughness of the foil is assumed",
        error: (0.75, 1.35)
    }
}
