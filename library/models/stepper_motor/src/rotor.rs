//! The turning part: a magnet with many poles that follows the field of two coils, with its inertia, friction and load.
use std::f64::consts::TAU;

/// Longest step of the calculation. The fastest swinging of a bare motor has a period of a few milliseconds.
const STEP_S: f64 = 100e-6;
/// Share of the holding torque with which a motor without current keeps its place, and the damping of its swinging. "A few
/// percent of their nominal torque": TMC2209 data sheet, 3.6.1.
const DETENT: f64 = 0.04;
const DAMPING: f64 = 0.15;
/// The damping comes from currents that the swinging makes, and is no brake for a rotor that has lost the field.
const DAMPING_MOST: f64 = 0.1;

/// What a motor is made of.
#[derive(Debug, Clone, Copy)]
pub struct Build {
    pub steps: f64,
    pub ohms: f64,
    pub henry: f64,
    /// Rated current of a coil, with both on.
    pub amps: f64,
    pub holding_nm: f64,
    /// Inertia of rotor and load together, in kg m².
    pub inertia: f64,
    pub friction_nm: f64,
}

impl Build {
    /// Pole pairs: four full steps are one turn of the field.
    pub fn poles(&self) -> f64 {
        self.steps / 4.0
    }
    /// Torque of one coil for each ampere, which is also volts for each radian per second. The rated torque is that of both.
    pub fn constant(&self) -> f64 {
        self.holding_nm / (std::f64::consts::SQRT_2 * self.amps)
    }
}

/// Everything in turns of the field: 2 pi are four full steps.
#[derive(Debug, Clone, Copy, Default)]
pub struct Rotor {
    pub angle: f64,
    pub speed: f64,
    /// The field, followed through its turns, and how fast it turns.
    pub field: f64,
    pub field_speed: f64,
    amps: [f64; 2],
}

/// What keeps it from turning.
#[derive(Debug, Clone, Copy, Default)]
pub struct Hold {
    pub blocked: bool,
    /// Steady torque of a load, positive when it turns the rotor forward.
    pub load_nm: f64,
    /// Ends of its way.
    pub range: Option<[f64; 2]>,
}

fn wrap(angle: f64) -> f64 {
    angle - (angle / TAU).round() * TAU
}

impl Rotor {
    /// Time passes with these currents at its end. True while something still moves.
    pub fn turn(&mut self, build: &Build, hold: &Hold, amps: [f64; 2], seconds: f64) -> bool {
        let before = std::mem::replace(&mut self.amps, amps);
        self.follow(before, amps, seconds, build);
        let count = (seconds / STEP_S).ceil().max(1.0);
        let step = seconds / count;
        let to_speed = build.poles() / build.inertia * step;
        let constant = build.constant();
        // stiffness of the magnetic spring at rated current, in 1/s²
        let spring = build.poles() * build.holding_nm / build.inertia;
        let damping = 2.0 * DAMPING * spring.sqrt();
        let size = amps[0].hypot(amps[1]) / (std::f64::consts::SQRT_2 * build.amps);
        for n in 1..=count as u32 {
            let share = f64::from(n) / count;
            let [a, b] = [0, 1].map(|coil: usize| before[coil] + (amps[coil] - before[coil]) * share);
            let (sine, cosine) = self.angle.sin_cos();
            // sin(4x) by the double angle, twice
            let fourth = 4.0 * sine * cosine * (cosine * cosine - sine * sine);
            let torque = constant * (b * cosine - a * sine) - DETENT * build.holding_nm * fourth + hold.load_nm;
            let most = DAMPING_MOST * spring * step * size;
            let damped = (damping * size * (self.field_speed - self.speed) * step).clamp(-most, most);
            let speed = self.speed + torque * to_speed + damped;
            let friction = build.friction_nm * to_speed;
            self.speed = if speed.abs() <= friction { 0.0 } else { speed - friction * speed.signum() };
            if hold.blocked {
                self.speed = 0.0;
            }
            self.angle += self.speed * step;
            if let Some([low, high]) = hold.range.filter(|[low, high]| self.angle < *low || self.angle > *high) {
                (self.angle, self.speed) = (self.angle.clamp(low, high), 0.0);
            }
        }
        self.speed != 0.0 || (0..2).any(|coil| (amps[coil] - before[coil]).abs() > 1e-3)
    }

    /// The field turns by less than half a circle between two looks at it.
    fn follow(&mut self, before: [f64; 2], amps: [f64; 2], seconds: f64, build: &Build) {
        let least = 0.02 * build.amps;
        if amps[0].hypot(amps[1]) < least {
            self.field_speed = 0.0;
            return;
        }
        let now = amps[1].atan2(amps[0]);
        if before[0].hypot(before[1]) < least {
            // a field that appears pulls the rotor into the nearest place
            (self.field, self.field_speed) = (self.angle + wrap(now - self.angle), 0.0);
            return;
        }
        let turned = wrap(now - self.field);
        self.field += turned;
        // over some steps, because a field that steps would make a jerky speed
        self.field_speed += (turned / seconds - self.field_speed) * (seconds / 1e-3).min(1.0);
    }

    /// Full steps by which the rotor has fallen behind, in fours: that far it slips when the load is too much.
    pub fn lost_steps(&self) -> f64 {
        ((self.field - self.angle) / TAU).round() * 4.0
    }
    pub fn amps(&self) -> [f64; 2] {
        self.amps
    }
    /// A hand puts it somewhere else, and it stays in the same place of the field if there is one.
    pub fn move_to(&mut self, angle: f64) {
        self.field += ((angle - self.field) / TAU).round() * TAU;
        (self.angle, self.speed) = (angle, 0.0);
    }
    /// Voltage that each coil makes against its current: the turning magnet, and the inductance with a field that turns.
    pub fn counter_volts(&self, build: &Build) -> [f64; 2] {
        let magnet = build.constant() * self.speed / build.poles();
        let (sine, cosine) = self.angle.sin_cos();
        let coil = build.henry * self.field_speed;
        [-magnet * sine - coil * self.amps[1], magnet * cosine + coil * self.amps[0]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEMA17: Build =
        Build { steps: 200.0, ohms: 2.0, henry: 3e-3, amps: 1.5, holding_nm: 0.4, inertia: 1.5e-5, friction_nm: 0.01 };

    /// Drives it with a field of `amps` that turns at `hz` full steps per second, brought up to that speed within 0.1 s.
    fn drive(rotor: &mut Rotor, hold: &Hold, amps: f64, hz: f64, seconds: f64) {
        let (step, mut time, mut field) = (100e-6, 0.0, rotor.field);
        while time < seconds {
            time += step;
            field += hz * (time / 0.1).min(1.0) * TAU / 4.0 * step;
            rotor.turn(&NEMA17, hold, [amps * field.cos(), amps * field.sin()], step);
        }
    }

    #[test]
    fn it_follows_the_field_and_stays_where_that_stops() {
        let mut rotor = Rotor::default();
        drive(&mut rotor, &Hold::default(), 1.5, 1000.0, 1.0);
        let field = rotor.field;
        for _ in 0..3000 {
            rotor.turn(&NEMA17, &Hold::default(), [1.5 * field.cos(), 1.5 * field.sin()], 100e-6);
        }
        assert_eq!(rotor.speed, 0.0, "at rest");
        assert!((rotor.angle - field).abs() < 0.1 && field > 1000.0, "{} of {field}", rotor.angle);
        assert_eq!(rotor.lost_steps(), 0.0);
    }

    /// Half the torque needs an angle of 30 degrees of the field, and more than all of it none can hold.
    #[test]
    fn a_load_pushes_it_behind_until_it_slips() {
        // 1.5 A peak is a phase current of 1.06 A, so 0.707 of the rated torque
        let (torque, mut rotor) = (0.4 / 2.0_f64.sqrt(), Rotor::default());
        let load = |share: f64| Hold { load_nm: -share * torque, ..Hold::default() };
        drive(&mut rotor, &load(0.5), 1.5, 0.0, 0.5);
        let lag = (rotor.field - rotor.angle).to_degrees();
        assert!((25.0..36.0).contains(&lag), "{lag} degrees");
        drive(&mut rotor, &load(1.3), 1.5, 0.0, 0.1);
        assert!(rotor.lost_steps() >= 4.0, "{}", rotor.lost_steps());
    }

    #[test]
    fn a_blocked_one_loses_all_steps_in_fours() {
        let mut rotor = Rotor::default();
        let blocked = Hold { blocked: true, ..Hold::default() };
        drive(&mut rotor, &blocked, 1.5, 400.0, 1.05);
        assert_eq!(rotor.angle, 0.0);
        // 400 Hz for a second, less what the start took
        assert_eq!(rotor.lost_steps(), 400.0);
    }

    /// Energy is kept: the voltage against the current takes the power that the torque gives.
    #[test]
    fn what_turns_it_back_is_what_it_gives_as_torque() {
        let mut rotor = Rotor { speed: 500.0, ..Rotor::default() };
        rotor.amps = [0.0, 1.0];
        let volts = rotor.counter_volts(&NEMA17);
        let (power, torque) = (volts[1] * 1.0, NEMA17.constant() * 1.0);
        assert!((power - torque * 500.0 / 50.0).abs() < 1e-9);
    }
}
