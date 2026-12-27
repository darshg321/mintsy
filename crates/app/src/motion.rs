//! How the aircraft moves: turns stick-like input into the rates and forces the gyro chip feels, and keeps the
//! attitude the camera sees.
use crate::video::Attitude;
use board::{BoardSpec, Ns};
use kicad::Layout;
use serde::Deserialize;

type Vector = [f64; 3];

/// Degrees and degrees per second. Fields left out stay as they are.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct Steer {
    /// Lean towards this roll and pitch, and hold it.
    pub tilt: Option<[f64; 2]>,
    /// Turn at these roll, pitch and yaw rates until told otherwise.
    pub rates: Option<Vector>,
}

/// Fastest lean towards a new tilt. Well inside the gyro's 2000 degrees per second.
const MAX_TILT_RATE: f64 = 180.0;
/// Share of the remaining lean covered per second; makes the end of the movement gentle.
const TILT_GAIN: f64 = 8.0;

#[derive(Debug)]
pub struct Motion {
    /// Aircraft to world, as a quaternion (w, x, y, z). Axes: forward, right, down and north, east, down.
    orientation: [f64; 4],
    tilt: Option<[f64; 2]>,
    rates: Vector,
}

/// What the aircraft feels, along its forward, right and down axes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Felt {
    pub gyro_dps: Vector,
    pub accel_g: Vector,
}

impl Default for Motion {
    fn default() -> Self {
        Self { orientation: [1.0, 0.0, 0.0, 0.0], tilt: Some([0.0, 0.0]), rates: [0.0; 3] }
    }
}

impl Motion {
    pub fn steer(&mut self, steer: Steer) {
        if let Some(rates) = steer.rates {
            self.rates = rates.map(|r| r.clamp(-2000.0, 2000.0));
            self.tilt = None;
        }
        if let Some([roll, pitch]) = steer.tilt {
            self.tilt = Some([roll.clamp(-180.0, 180.0), pitch.clamp(-85.0, 85.0)]);
            self.rates = [0.0, 0.0, self.rates[2]];
        }
    }

    pub fn advance(&mut self, time: Ns) -> Felt {
        let seconds = time as f64 / 1e9;
        let rates = self.body_rates();
        // Rotation by a small angle around the aircraft's own axes.
        let half = rates.map(|r| r.to_radians() * seconds / 2.0);
        self.orientation = normalized(multiply(self.orientation, [1.0, half[0], half[1], half[2]]));
        // At rest an accelerometer shows the push of the ground, which points up.
        let down = self.down();
        Felt { gyro_dps: rates, accel_g: down.map(|d| -d) }
    }

    fn body_rates(&self) -> Vector {
        let Some([roll, pitch]) = self.tilt else { return self.rates };
        let now = self.attitude();
        let toward = |target: f64, angle: f64| ((target - angle.to_degrees()) * TILT_GAIN).clamp(-MAX_TILT_RATE, MAX_TILT_RATE);
        let (roll_rate, pitch_rate, yaw_rate) = (toward(roll, now.roll), toward(pitch, now.pitch), self.rates[2]);
        // Euler angle rates to rates around the aircraft's axes.
        let ((sr, cr), (sp, cp)) = (now.roll.sin_cos(), now.pitch.sin_cos());
        [roll_rate - yaw_rate * sp, pitch_rate * cr + yaw_rate * cp * sr, -pitch_rate * sr + yaw_rate * cp * cr]
    }

    pub fn attitude(&self) -> Attitude {
        let [w, x, y, z] = self.orientation;
        Attitude {
            roll: (2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y)),
            pitch: (2.0 * (w * y - z * x)).clamp(-1.0, 1.0).asin(),
            yaw: (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z)),
        }
    }

    /// Direction of gravity along the aircraft's axes.
    fn down(&self) -> Vector {
        let [w, x, y, z] = self.orientation;
        [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y)]
    }
}

fn multiply(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

fn normalized(q: [f64; 4]) -> [f64; 4] {
    let length = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    q.map(|v| v / length)
}

/// How a motion chip sits on the board: where its X axis points, as (forward, right) parts of a unit vector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mount {
    pub forward: f64,
    pub right: f64,
}

impl Default for Mount {
    fn default() -> Self {
        Self { forward: 1.0, right: 0.0 }
    }
}

impl Mount {
    /// Reads the chip's direction from the layout. The front of the aircraft is taken to be the board edge with
    /// the camera connector.
    pub fn find(layout: &Layout, spec: &BoardSpec) -> Option<Self> {
        let chip = spec.parts.iter().find(|p| p.model == "ICM42688P")?;
        let video =
            spec.parts.iter().find(|p| p.model == "AnalogCamera")?.pins.iter().find(|p| p.name == "VIDEO")?.net.as_ref()?;
        let plug = spec
            .parts
            .iter()
            .find(|p| p.model == "Connector" && !p.external && p.pins.iter().any(|q| q.net.as_ref() == Some(video)))?;
        let plug = layout.footprints.iter().find(|f| f.reference == plug.reference)?;
        let [left, top, right, bottom] = layout.extent()?;
        let edges = [
            (plug.x - left, (-1.0, 0.0)),
            (right - plug.x, (1.0, 0.0)),
            (plug.y - top, (0.0, -1.0)),
            (bottom - plug.y, (0.0, 1.0)),
        ];
        let front = edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?.1;
        // ICM-42688-P datasheet, figure 15: seen from above with pin 1 top left, X points right and Y up. Pins 1
        // to 4 run down the left side, so Y points from pin 4 to pin 1.
        let (one, four) = (layout.pad(&chip.reference, "1")?, layout.pad(&chip.reference, "4")?);
        let y_axis = (one.x - four.x, one.y - four.y);
        let x_axis = (-y_axis.1, y_axis.0); // a quarter turn clockwise; the board's y runs down
        let length = x_axis.0.hypot(x_axis.1);
        let to_right = (-front.1, front.0);
        let along = |axis: (f64, f64)| (x_axis.0 * axis.0 + x_axis.1 * axis.1) / length;
        (length > 0.0).then(|| Self { forward: along(front), right: along(to_right) })
    }

    /// Aircraft axes (forward, right, down) to chip axes (X, Y, up).
    pub fn to_chip(self, [forward, right, down]: Vector) -> Vector {
        // Y lies a quarter turn counter-clockwise from X.
        [forward * self.forward + right * self.right, forward * self.right - right * self.forward, -down]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(motion: &mut Motion, seconds: f64) -> Felt {
        let mut felt = motion.advance(0);
        for _ in 0..(seconds * 200.0) as usize {
            felt = motion.advance(5_000_000);
        }
        felt
    }
    fn close(a: Vector, b: Vector) -> bool {
        a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 0.02)
    }

    #[test]
    fn at_rest_gravity_only() {
        let felt = run(&mut Motion::default(), 0.1);
        assert_eq!(felt, Felt { gyro_dps: [0.0; 3], accel_g: [0.0, 0.0, -1.0] });
        assert_eq!(Mount::default().to_chip(felt.accel_g), [0.0, 0.0, 1.0], "a flat chip shows +1 g on Z");
    }

    #[test]
    fn leans_to_the_tilt_and_stops() {
        let mut motion = Motion::default();
        motion.steer(Steer { tilt: Some([30.0, -20.0]), rates: None });
        assert!(motion.advance(5_000_000).gyro_dps[0] > 100.0);
        let felt = run(&mut motion, 3.0);
        let now = motion.attitude();
        assert!((now.roll.to_degrees() - 30.0).abs() < 0.1 && (now.pitch.to_degrees() + 20.0).abs() < 0.1, "{now:?}");
        assert!(close(felt.gyro_dps, [0.0; 3]));
        // Right wing down: the ground pushes from the left.
        assert!(felt.accel_g[1] < -0.4, "{felt:?}");
        // Nose down: the push has a part towards the tail.
        assert!(felt.accel_g[0] < -0.3, "{felt:?}");
    }

    #[test]
    fn rates_add_up() {
        let mut motion = Motion::default();
        motion.steer(Steer { rates: Some([0.0, 0.0, 90.0]), tilt: None });
        run(&mut motion, 0.5);
        assert!((motion.attitude().yaw.to_degrees() - 45.0).abs() < 0.1);
    }

    #[test]
    fn mount_follows_the_layout() {
        use crate::geometry::tests::{footprint, pad, square};
        use board::{PartSpec, PinSpec};
        let part = |reference: &str, model: &str, pin: &str| PartSpec {
            reference: reference.into(),
            model: model.into(),
            pins: vec![PinSpec { number: "1".into(), name: pin.into(), net: Some("/CAM_VID".into()) }],
            ..PartSpec::default()
        };
        let spec = BoardSpec {
            parts: vec![part("U2", "ICM42688P", "RESV"), part("CAM1", "AnalogCamera", "VIDEO"), part("J8", "Connector", "1")],
            ..BoardSpec::default()
        };
        // As on Mini-Air: camera connector on the left edge, chip with pin 1 top left.
        let layout = Layout {
            footprints: vec![footprint("U2", 25.0, 40.0, 0.0), footprint("J8", 11.0, 40.0, 0.0)],
            pads: vec![pad("U2", "1", 24.0, 39.0), pad("U2", "4", 24.0, 41.0)],
            outline: square(40.0),
        };
        assert_eq!(Mount::find(&layout, &spec), Some(Mount { forward: -1.0, right: 0.0 }));
    }

    #[test]
    fn mount_turns_the_axes() {
        // X towards the tail, as on Mini-Air: forward shows up as -X, right as +Y.
        let backwards = Mount { forward: -1.0, right: 0.0 };
        assert_eq!(backwards.to_chip([1.0, 0.0, 0.0]), [-1.0, 0.0, 0.0]);
        assert_eq!(backwards.to_chip([0.0, 1.0, 0.0]), [0.0, 1.0, 0.0]);
        // X to the right: Y points forward.
        let sideways = Mount { forward: 0.0, right: 1.0 };
        assert_eq!(sideways.to_chip([1.0, 0.0, 0.0]), [0.0, 1.0, 0.0]);
    }
}
