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
        limits: "direct current; copper at 20 °C; a pad counts as one potential",
        error: (0.93, 1.10)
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
    LineLoss {
        title: "loss of a line",
        source: "currents of the 2D field solver with the skin effect (Wheeler 1942), roughness by Hammerstad and Jensen (1980), loss tangent of the dielectric",
        limits: "1 MHz to 10 GHz; the roughness of the foil is assumed",
        error: (0.75, 1.35)
    }
}
