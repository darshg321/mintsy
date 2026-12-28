//! Cross-sections of lines in two dimensions: capacitance and inductance per metre of any set of conductors in layered
//! dielectrics above a plane, between two planes, or without one.
mod moment;
mod section;

pub use section::{Conductor, Dielectric, Mask, Section};

use crate::dense::Matrix;
use crate::matter::{COPPER, EPS_0, LIGHT, MU_0};
use moment::Charges;
use std::f64::consts::PI;

/// Per metre, for the conductors that are not ground, as matrices in the Maxwell form: the current into `i` for
/// voltages against ground, and the flux of `i` for currents that return in the ground.
#[derive(Debug, Clone)]
pub struct Solved {
    pub capacitance: Vec<Vec<f64>>,
    pub inductance: Vec<Vec<f64>>,
    /// Part of the capacitance that loses energy: conductance per metre is this times 2πf.
    pub lossy: Vec<Vec<f64>>,
    /// Resistance per metre of a line with its return, divided by the surface resistance √(πfµρ): 1/m.
    pub crowding: Vec<f64>,
}

impl Section {
    /// `None` if there is nothing to solve: no signal conductor, no ground, or shapes without size.
    pub fn solve(&self) -> Option<Solved> {
        /// Loss tangents are small, so a tenth of them is a small enough step for a slope.
        const STEP: f64 = 0.1;
        let signals = self.conductors.iter().filter(|conductor| !conductor.ground).count();
        if signals == 0 || !self.is_sound() {
            return None;
        }
        let mesh = self.mesh();
        let bare = mesh.emptied();
        let (full, empty) = Charges::both(&mesh, &bare)?;
        let capacitance = full.capacitance();
        // a dielectric with the loss tangent d has ε(1 - jd): the slope of C along ε·d is the lossy part of C
        let lossy = match self.main_dielectric() {
            None => Matrix::new(signals),
            Some((er, loss)) if self.fineness < 0 => {
                // as if there were only one dielectric beside air: the share of the energy in it (Pozar, Microwave Engineering, eq. 3.198)
                let effective = capacitance.row(0)[0] / empty.capacitance().row(0)[0];
                let share = er * (effective - 1.0) / (effective * (er - 1.0));
                capacitance.clone().scaled(loss * share.clamp(0.0, 1.0))
            }
            Some(_) => Charges::solve(&mesh, STEP)?.capacitance().minus(&capacitance).scaled(1.0 / STEP),
        };
        // in the empty line waves travel at the speed of light, which gives the inductance from the capacitance
        let points = if self.fineness < 0 { 60 } else { 200 };
        let inductance = empty.capacitance().inverse()?.scaled(1.0 / (LIGHT * LIGHT));
        let crowding = (0..signals).map(|line| empty.crowding(line, points)).collect();
        let rows = |matrix: &Matrix| (0..signals).map(|row| matrix.row(row).to_vec()).collect::<Vec<_>>();
        Some(Solved { capacitance: rows(&capacitance), inductance: rows(&inductance), lossy: rows(&lossy), crowding })
    }
}

/// What a wave on a single line sees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wave {
    /// Ω
    pub z0: f64,
    /// s/m
    pub delay: f64,
    /// F/m
    pub capacitance: f64,
    /// H/m
    pub inductance: f64,
    /// F/m, see `Solved::lossy`.
    pub lossy: f64,
    /// 1/m, see `Solved::crowding`.
    pub crowding: f64,
}

impl Wave {
    fn new(capacitance: f64, inductance: f64, lossy: f64, crowding: f64) -> Self {
        let (z0, delay) = ((inductance / capacitance).sqrt(), (inductance * capacitance).sqrt());
        Self { z0, delay, capacitance, inductance, lossy, crowding }
    }

    /// Effective permittivity.
    pub fn permittivity(&self) -> f64 {
        (self.delay * LIGHT).powi(2)
    }

    /// Loss in dB/m at a frequency. `direct` is the resistance per metre for direct current, `roughness_m` that of the foil (RMS).
    pub fn loss(&self, hertz: f64, direct: f64, roughness_m: f64) -> f64 {
        const DECIBELS_PER_NEPER: f64 = 8.685_889_638;
        let skin = (COPPER / (PI * hertz * MU_0)).sqrt();
        // Hammerstad and Jensen 1980, eq. 18
        let rough = 1.0 + (1.4 * (roughness_m / skin).powi(2)).atan() * 2.0 / PI;
        let resistance = direct.hypot(COPPER / skin * self.crowding * rough);
        let conductance = 2.0 * PI * hertz * self.lossy;
        DECIBELS_PER_NEPER * (resistance / self.z0 + conductance * self.z0) / 2.0
    }
}

impl Solved {
    /// The line `index` with every other one held at ground.
    pub fn line(&self, index: usize) -> Wave {
        let (c, l) = (self.capacitance[index][index], self.inductance[index][index]);
        Wave::new(c, l, self.lossy[index][index], self.crowding[index])
    }

    /// Two lines driven against each other. For lines that differ this is the mean of both.
    pub fn odd(&self) -> Wave {
        self.mode(-1.0)
    }

    /// Two lines driven together.
    pub fn even(&self) -> Wave {
        self.mode(1.0)
    }

    fn mode(&self, sign: f64) -> Wave {
        let mean =
            |matrix: &[Vec<f64>]| f64::midpoint(matrix[0][0], matrix[1][1]) + sign * f64::midpoint(matrix[0][1], matrix[1][0]);
        let crowding = f64::midpoint(self.crowding[0], self.crowding[1]);
        Wave::new(mean(&self.capacitance), mean(&self.inductance), mean(&self.lossy), crowding)
    }

    /// Mutual capacitance over capacitance and mutual inductance over inductance, of two lines.
    pub fn coupling(&self, from: usize, to: usize) -> (f64, f64) {
        let share = |matrix: &[Vec<f64>]| matrix[from][to].abs() / (matrix[from][from] * matrix[to][to]).sqrt();
        (share(&self.capacitance), share(&self.inductance))
    }
}

/// Turns the integrals of the solver into volts.
const TWO_PI_EPS: f64 = 2.0 * PI * EPS_0;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
